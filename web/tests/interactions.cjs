const { test } = require('node:test')
const assert = require('node:assert/strict')
const fs = require('node:fs')
const path = require('node:path')
const ts = require('typescript')
const { parse, compileScript } = require('vue/compiler-sfc')
const vue = require('vue')

function evaluate(source, imports = {}) {
  const output = ts.transpileModule(source, { compilerOptions: { module: ts.ModuleKind.CommonJS, target: ts.ScriptTarget.ES2022 } }).outputText
  const module = { exports: {} }
  new Function('require', 'module', 'exports', output)(name => imports[name] ?? require(name), module, module.exports)
  return module.exports
}
function deferred() {
  let resolve, reject
  const promise = new Promise((yes, no) => { resolve = yes; reject = no })
  return { promise, resolve, reject }
}
const renderer = vue.createRenderer({
  createElement: () => ({}), createText: () => ({}), createComment: () => ({}),
  insert() {}, remove() {}, setText() {}, setElementText() {}, patchProp() {},
  parentNode: () => null, nextSibling: () => null,
})
function fixture(name, overrides = {}) {
  const interaction = evaluate(fs.readFileSync(path.join(__dirname, '../src/composables/interaction.ts'), 'utf8'))
  // Avoid toast timers in these logic tests.
  interaction.notifySuccess = () => {}
  const api = {
    ApiError: class extends Error {}, listScripts: async () => [], listDevices: async () => [],
    listFieldBindings: async () => ({ data: [] }), getConfig: async () => '{"devices":{}}',
    listBackups: async () => [], getConfigState: async () => ({ config_path: 'test.json', active_script_dir: 'scripts', restart_required: false }), ...overrides,
  }
  const filename = path.join(__dirname, `../src/components/${name}.vue`)
  const { descriptor } = parse(fs.readFileSync(filename, 'utf8'))
  const compiled = compileScript(descriptor, { id: name })
  const component = evaluate(compiled.content, {
    '../api': api, '../composables/interaction': interaction, 'monaco-editor-vue3': {},
  }).default
  component.render = () => null
  const app = renderer.createApp(component)
  const vm = app.mount({})
  return { state: vm.$.setupState, interaction, close: () => app.unmount() }
}
const flush = async () => { await new Promise(resolve => setImmediate(resolve)) }

test('saving a script preserves edits made while the request is pending', async () => {
  const request = deferred()
  let submitted
  const f = fixture('ScriptEditor', { saveScript: (file, value, expected) => { submitted = [file, value, expected]; return request.promise } })
  try {
    Object.assign(f.state, { selectedPath: 'a.lua', content: 'first', originalContent: 'old' })
    const saving = f.state.saveCurrent()
    f.state.content = 'second'
    request.resolve()
    assert.equal(await saving, true)
    assert.deepEqual(submitted, ['a.lua', 'first', 'old'])
    assert.equal(f.state.originalContent, 'first')
    assert.equal(f.state.dirty, true)
  } finally { f.close() }
})

test('late file responses cannot overwrite the newest selection', async () => {
  const a = deferred(), b = deferred()
  const f = fixture('ScriptEditor', { getScript: file => file === 'a.lua' ? a.promise : b.promise })
  try {
    const first = f.state.openFile({ path: 'a.lua' })
    const second = f.state.openFile({ path: 'b.lua' })
    await flush()
    b.resolve('B'); await second
    a.resolve('A'); await first
    assert.equal(f.state.selectedPath, 'b.lua')
    assert.equal(f.state.content, 'B')
  } finally { f.close() }
})

test('failed save keeps the editor open and retains the draft', async () => {
  const f = fixture('ScriptEditor', { saveScript: async () => { throw new Error('offline') } })
  try {
    Object.assign(f.state, { selectedPath: 'a.lua', content: 'draft', originalContent: 'old' })
    const leave = f.interaction.mayLeave()
    assert.equal(f.interaction.prompt.value.allowDiscard, true)
    f.interaction.answer('confirm')
    assert.equal(await leave, false)
    assert.equal(f.state.content, 'draft')
    assert.equal(f.state.dirty, true)
    assert.ok(f.state.fileError)
  } finally { f.close() }
})

test('new empty scripts are protected; cancel and discard are distinct', async () => {
  const f = fixture('ScriptEditor')
  try {
    Object.assign(f.state, { selectedPath: 'new.lua', isNewFile: true })
    assert.equal(f.state.dirty, true)
    const cancel = f.interaction.mayLeave()
    f.interaction.answer('cancel')
    assert.equal(await cancel, false)
    const discard = f.interaction.mayLeave()
    f.interaction.answer('discard')
    assert.equal(await discard, true)
  } finally { f.close() }
})

test('config tracks drafts across modes and clears dirty state after saving', async () => {
  const f = fixture('SystemPanel', { putConfig: async () => {} })
  try {
    await flush()
    assert.equal(f.state.dirty, false)
    f.state.switchToJson()
    assert.equal(f.state.dirty, false)
    f.state.switchToForm()
    f.state.configObj.project = 'changed'
    assert.equal(f.state.dirty, true)
    assert.equal(await f.state.saveConfig(), true)
    assert.equal(f.state.dirty, false)
  } finally { f.close() }
})

test('config conflicts retain draft and original compare-and-write baseline', async () => {
  let expected
  const f = fixture('SystemPanel', { putConfig: async (_, baseline) => {
    expected = baseline
    throw new Error('文件已被修改，请重新加载后合并')
  } })
  try {
    await flush()
    const baseline = f.state.loadedContent
    f.state.configObj.project = 'my draft'
    assert.equal(await f.state.saveConfig(), false)
    assert.equal(expected, baseline)
    assert.equal(f.state.loadedContent, baseline)
    assert.equal(f.state.configObj.project, 'my draft')
    assert.equal(f.state.dirty, true)
  } finally { f.close() }
})

test('field save errors preserve the open editor and draft', async () => {
  const row = { field_key: 'soc', dev_id: 'dev', point_kind: 'Id', point_value: '1' }
  const f = fixture('FieldBinding', {
    listFieldBindings: async () => ({ data: [row] }),
    setFieldBinding: async () => { throw new Error('offline') },
  })
  try {
    await flush()
    await f.state.startEdit(row)
    f.state.form.point_value = '2'
    assert.equal(await f.state.saveEdit(), false)
    assert.equal(f.state.editingKey, 'soc')
    assert.equal(f.state.form.point_value, '2')
    assert.equal(f.state.dirty, true)
  } finally { f.close() }
})

test('busy saves reject duplicate submissions and block navigation', async () => {
  const request = deferred()
  let calls = 0
  const f = fixture('ScriptEditor', { saveScript: () => { calls++; return request.promise } })
  try {
    Object.assign(f.state, { selectedPath: 'a.lua', content: 'draft', originalContent: 'old' })
    const save = f.state.saveCurrent()
    assert.equal(await f.state.saveCurrent(), false)
    const leave = f.interaction.mayLeave()
    f.interaction.answer('confirm')
    assert.equal(await leave, false)
    assert.equal(calls, 1)
    request.resolve()
    await save
  } finally { f.close() }
})

test('device switches clear old data; disconnect marks data stale', async () => {
  const previousSocket = global.WebSocket, previousLocation = global.location
  const sockets = []
  global.location = { protocol: 'http:', host: 'localhost' }
  global.WebSocket = class {
    constructor() { sockets.push(this) }
    close() {}
  }
  const f = fixture('Monitor', { listDevices: async () => ['a', 'b'] })
  try {
    await flush()
    const a = sockets[0]
    a.onopen()
    a.onmessage({ data: JSON.stringify([{ id: 1, key: 'a', name: 'A', value: 10 }]) })
    assert.equal(f.state.points.length, 1)
    assert.equal(f.state.stale, false)
    f.state.selectedDev = 'b'
    await vue.nextTick()
    assert.equal(f.state.points.length, 0)
    assert.equal(f.state.lastUpdate, null)
    const b = sockets[1]
    b.onopen()
    b.onmessage({ data: JSON.stringify([{ id: 2, key: 'b', name: 'B', value: 20 }]) })
    b.onclose()
    assert.equal(f.state.stale, true)
    assert.equal(f.state.connected, false)
    assert.equal(f.state.points[0].value, 20)
  } finally {
    f.close()
    global.WebSocket = previousSocket
    global.location = previousLocation
  }
})


test('config form roundtrip retains IEC104 options and device extensions', async () => {
  const config = JSON.parse(fs.readFileSync(path.join(__dirname, '../../config/config.json'), 'utf8'))
  config.program.iec104_server.require_select = true
  config.program.iec104_server.select_timeout_ms = 12345
  config.devices.pcs.config.iso = { remote_tsel: '00 01' }
  const f = fixture('SystemPanel', { getConfig: async () => JSON.stringify(config) })
  try {
    await flush()
    f.state.deviceList[0].id = 'renamed'
    f.state.configObj.program.modbus_server.port = 1502
    f.state.switchToJson()
    const saved = JSON.parse(f.state.configText)
    assert.deepEqual(saved.program.iec104_server, config.program.iec104_server)
    assert.equal(saved.program.modbus_server.port, 1502)
    assert.equal(saved.devices.renamed.type, 'PCS')
    assert.deepEqual(saved.devices.renamed.config.iso, { remote_tsel: '00 01' })
    assert.equal(saved.devices.pcs, undefined)
    assert.equal(saved.program.north_modbus, undefined)
  } finally { f.close() }
})
