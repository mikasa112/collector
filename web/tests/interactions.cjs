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
function fixture(name, overrides = {}, imports = {}) {
  const interaction = evaluate(fs.readFileSync(path.join(__dirname, '../src/composables/interaction.ts'), 'utf8'))
  // Avoid toast timers in these logic tests.
  interaction.notifySuccess = () => {}
  const api = {
    ApiError: class extends Error {}, listScripts: async () => [], listDevices: async () => [], listDevicePoints: async () => [], isAdmin: () => true,
    listFieldBindings: async () => ({ data: [] }), getConfig: async () => '{"devices":{}}',
    listBackups: async () => [], getConfigState: async () => ({ config_path: 'test.json', active_script_dir: 'scripts', restart_required: false }), ...overrides,
  }
  const filename = path.join(__dirname, `../src/components/${name}.vue`)
  const { descriptor } = parse(fs.readFileSync(filename, 'utf8'))
  const compiled = compileScript(descriptor, { id: name })
  const component = evaluate(compiled.content, {
    '../api': api, '../composables/interaction': interaction, ...imports,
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

// ---------------------------------------------------------------- 站级控制

test('tariff save sends empty prices as null and clears dirty state', async () => {
  let saved
  const f = fixture('TariffEditor', {
    isAdmin: () => true,
    getTariff: async () => ({ periods: [{ start: '00:00', end: '24:00', period_type: 'flat' }], prices: { sharp: null, peak: 1.2, flat: null, valley: null } }),
    putTariff: async (t) => { saved = t },
  })
  try {
    await flush()
    assert.equal(f.state.dirty, false)
    f.state.tariff.prices.peak = ''
    f.state.addPeriod()
    assert.equal(f.state.tariff.periods[1].start, '24:00', '新时段接在上一段之后')
    assert.equal(f.state.dirty, true)
    assert.equal(await f.state.save(), true)
    assert.equal(saved.prices.peak, null)
    assert.equal(f.state.dirty, false)
  } finally { f.close() }
})

test('tariff validation errors from the server keep the draft', async () => {
  const f = fixture('TariffEditor', {
    isAdmin: () => true,
    getTariff: async () => ({ periods: [], prices: { sharp: null, peak: null, flat: null, valley: null } }),
    putTariff: async () => { throw new (class extends Error {})('时段 08:00-24:00 未配置') },
  })
  try {
    await flush()
    f.state.addPeriod()
    assert.equal(await f.state.save(), false)
    assert.equal(f.state.dirty, true, '保存失败保留草稿')
  } finally { f.close() }
})

test('curve form splits dates, creates without id and updates with id', async () => {
  const calls = []
  const f = fixture('CurveEditor', {
    isAdmin: () => true,
    listCurves: async () => ({ data: [{ id: 7, name: 'a', enabled: true, rule: { kind: 'weekdays', days: [1] }, segments: [{ start: '00:00', end: '24:00', p_kw: 5 }] }] }),
    createCurve: async (c) => { calls.push(['create', c]); return { id: 8 } },
    updateCurve: async (c) => { calls.push(['update', c]) },
  })
  try {
    await flush()
    await f.state.startEdit()
    f.state.editing.name = '节假日'
    f.state.setRuleKind('dates')
    f.state.datesText = '2026-12-31, 2027-01-01\n2027-01-02'
    f.state.editing.segments[0].p_kw = '-30'
    assert.equal(await f.state.save(), true)
    const [kind, body] = calls[0]
    assert.equal(kind, 'create')
    assert.equal('id' in body, false, '新建不带 id')
    assert.deepEqual(body.rule, { kind: 'dates', dates: ['2026-12-31', '2027-01-01', '2027-01-02'] })
    assert.equal(body.segments[0].p_kw, -30, '数值字段转为数字')
    assert.equal(f.state.editing, null)

    await f.state.startEdit(f.state.curves[0])
    f.state.toggleDay(3)
    assert.equal(await f.state.save(), true)
    assert.equal(calls[1][0], 'update')
    assert.deepEqual(calls[1][1].rule.days, [1, 3])
  } finally { f.close() }
})

test('event log appends older pages using the last id and resets on filter change', async () => {
  const queries = []
  const page = (from) => Array.from({ length: 100 }, (_, i) => ({ id: from - i, at: '', kind: 'mode', level: 'info', message: '' }))
  const f = fixture('EventLog', {
    listEvents: async (q) => { queries.push(q); return { data: q.before ? page(q.before - 1).slice(0, 10) : page(500) } },
  })
  try {
    await flush()
    assert.equal(f.state.events.length, 100)
    assert.equal(f.state.exhausted, false)
    await f.state.load(true)
    assert.equal(queries[1].before, 401, '下一页从本页最小 id 之前开始')
    assert.equal(f.state.events.length, 110)
    assert.equal(f.state.exhausted, true, '不足一页即到底')
    f.state.kind = 'protect'
    await f.state.load()
    assert.equal(queries[2].kind, 'protect')
    assert.equal(queries[2].before, undefined)
    assert.equal(f.state.events.length, 100)
  } finally { f.close() }
})

test('dangerous control actions need confirmation; cancel sends nothing', async () => {
  const writes = []
  const f = fixture('ControlStatus', {
    isAdmin: () => true,
    getControlStatus: async () => ({ ready: true, units: [], auto_blockers: [], mode: 0, p_set: 0, rated_p_kw: 100 }),
    writeEmu: async (p, v) => { writes.push([p, v]) },
  })
  try {
    await flush()
    const estop = f.state.send(5003, 1, '急停', true)
    await flush()
    f.interaction.answer('cancel')
    assert.equal(await estop, false)
    assert.equal(writes.length, 0, '取消后不下发')
    const again = f.state.send(5003, 1, '急停', true)
    await flush()
    f.interaction.answer('confirm')
    assert.equal(await again, true)
    assert.deepEqual(writes, [[5003, 1]])
    f.state.pSet = 42
    await f.state.sendPSet()
    assert.deepEqual(writes[1], [4005, 42])
  } finally { f.close() }
})

test('monitor pagination resets on filtering and clamps when incoming data shrinks', async () => {
  const f = fixture('Monitor')
  try {
    f.state.points = Array.from({ length: 61 }, (_, id) => ({ id, key: `point_${id}`, name: `Point ${id}`, value: id }))
    await vue.nextTick()
    assert.equal(f.state.pageCount, 3)
    f.state.page = 3
    assert.equal(f.state.pagedPoints.length, 11)
    f.state.filter = 'point_60'
    await vue.nextTick()
    assert.equal(f.state.page, 1)
    assert.equal(f.state.pagedPoints[0].id, 60)
    f.state.filter = ''
    await vue.nextTick()
    f.state.page = 3
    f.state.points = f.state.points.slice(0, 10)
    await vue.nextTick()
    assert.equal(f.state.page, 1)
    assert.equal(f.state.pagedPoints.length, 10)
  } finally { f.close() }
})

test('user editing respects role limits and retains failed password updates', async () => {
  let update
  const f = fixture('UserManagement', { isAdmin: () => true, currentRole: vue.ref('admin'), listUsers: async () => ({data: []}), updateUser: async (id, body) => { update = [id, body]; throw new Error('conflict') } })
  try {
    await flush()
    await f.state.edit({id: 1, account: 'root', role: 'super_admin'})
    assert.equal(f.state.editing, null)
    await f.state.edit({id: 2, account: 'reader', role: 'user'})
    f.state.draft.name = 'New name'
    assert.equal(await f.state.save(), false)
    assert.equal('password' in update[1], false, 'blank password must not erase existing password')
    assert.equal(f.state.editing, 2)
    assert.equal(f.state.dirty, true)
  } finally { f.close() }
})

test('batch commands preserve mixed receipts and never resend automatically', async () => {
  let submitted, calls = 0
  const f = fixture('BatchCommands', { isAdmin: () => true, submitPoints: async points => { submitted = points; calls++; return {items: [{index:0,id:7,device:'pcs',status:'accepted',error:null},{index:1,id:0,device:'bms',status:'rejected',error:'read only'}]} } })
  try {
    f.state.rows = [{device:'pcs',kind:'Id',point:'4',value:'12'},{device:'bms',kind:'Key',point:'power',value:'[1,2]'}]
    const cancelled = f.state.send(); f.interaction.answer('cancel'); assert.equal(await cancelled, false); assert.equal(calls,0)
    const sending = f.state.send(); f.interaction.answer('confirm'); assert.equal(await sending, true)
    assert.deepEqual(submitted, [{dev_id:'pcs',point_id:4,value:12},{dev_id:'bms',point_key:'power',value:[1,2]}])
    assert.equal(f.state.receipt.items[1].status,'rejected')
    assert.equal(await f.state.send(),false); assert.equal(calls,1)
    assert.equal(f.state.dirty,false)
  } finally { f.close() }
})

test('network changes require explicit confirmation and survive uncertain responses', async () => {
  const previous = global.sessionStorage, stored = new Map()
  global.sessionStorage = { getItem: k => stored.get(k), setItem: (k,v) => stored.set(k,v), removeItem: k => stored.delete(k) }
  let applies = 0, confirms = 0
  const f = fixture('NetworkSettings', { isAdmin: () => true, listEthernet: async () => ({data:[]}), applyEthernet: async () => { applies++; throw new Error('connection lost') }, confirmEthernet: async () => { confirms++ } })
  try {
    await flush()
    await f.state.edit({name:'eth0',configured:{method:'auto',addresses:[],gateway:null,dns:[]}})
    f.state.form.method = 'manual'; f.state.form.address = '192.168.1.22'
    const cancel = f.state.apply(); f.interaction.answer('cancel'); assert.equal(await cancel,false); assert.equal(applies,0)
    const apply = f.state.apply(); f.interaction.answer('confirm'); assert.equal(await apply,false)
    assert.ok(stored.has('collector_network_pending'),'lost response must retain recovery prompt')
    assert.equal(f.state.pending.address,'192.168.1.22')
    f.state.clock = Date.now() + 600000
    assert.equal(f.state.remaining,0); assert.equal(confirms,0,'timeout never confirms the configuration')
    const confirm = f.state.confirm(); f.interaction.answer('confirm'); await confirm
    assert.equal(confirms,1); assert.equal(f.state.pending,null); assert.equal(stored.size,0)
  } finally { f.close(); global.sessionStorage = previous }
})

test('alarm pagination uses applied filters and keeps failure visible', async () => {
  const queries = []
  const f = fixture('AlarmHistory', { listAlarms: async q => { queries.push(q); if(q.page === 3) throw new Error('offline'); return {data:[{id:1}],total:80} } })
  try {
    await flush()
    f.state.device = 'pcs'; await f.state.load(1,true)
    f.state.device = 'bcu'; await f.state.load(2)
    assert.equal(queries.at(-1).alarm_dev,'pcs','unsubmitted form must not change paging filters')
    await f.state.load(3)
    assert.equal(f.state.page,2); assert.equal(f.state.alarms.length,0); assert.equal(f.state.error,'offline')
  } finally { f.close() }
})

test('project save retains logo after failed upload and skips unchanged metadata on retry', async () => {
  let updates = 0, uploads = 0
  const info = {name:'old',title:'title',version:'1',rated_power_kw:100,rated_energy_kwh:200,software_version:'1',logo_url:null}
  const project = { projectInfo: vue.ref(info), refreshProjectInfo: async () => info }
  const f = fixture('ProjectSettings', { isAdmin: () => true, updateProjectInfo: async body => { updates++; Object.assign(info,body) }, uploadProjectLogo: async () => { uploads++; if(uploads===1) throw new Error('upload failed') } }, {'../composables/project':project})
  try {
    await flush(); f.state.form.title='new title'; f.state.file={name:'logo.png'}
    assert.equal(await f.state.save(),false)
    assert.equal(f.state.file.name,'logo.png'); assert.equal(f.state.dirty,true)
    assert.equal(updates,1)
    assert.equal(await f.state.save(),true)
    assert.equal(updates,1,'successful metadata update must not be repeated after logo failure')
    assert.equal(uploads,2); assert.equal(f.state.dirty,false)
  } finally { f.close() }
})

test('four-remote monitor merges command-only definitions without fabricating values or writable live points', async () => {
  const f = fixture('Monitor')
  try {
    f.state.catalog = [
      { id: 1, key: 'power', name: '功率', name_en: 'Power', kind: 'yc', writable: false, unit: 'kW' },
      { id: 3, key: 'run', name: '启停', kind: 'yk', writable: true },
      { id: 4, key: 'target', name: '目标', kind: 'yt', writable: true },
    ]
    f.state.points = [
      { id: 1, key: 'power', name: '功率', value: 12, quality: 'invalid' },
      { id: 9, key: 'unknown', name: '未分类', value: 1, writable: true },
      { id: 65535, key: 'communicationStatus', name: '通信', value: 0 },
    ]
    assert.deepEqual(f.state.counts, { all: 5, yc: 1, yx: 1, yk: 1, yt: 1, other: 1 })
    f.state.category = 'yk'
    assert.equal(f.state.filteredPoints.length, 1)
    assert.equal(f.state.filteredPoints[0].value, undefined)
    assert.equal(f.state.qualityText(f.state.filteredPoints[0]), '无回读值')
    assert.equal(f.state.allPoints.find(p => p.id === 9).writable, false)
    f.state.category = 'all'
    f.state.abnormalOnly = true
    assert.deepEqual(f.state.filteredPoints.map(p => p.id), [1])
    f.state.resetFilters()
    f.state.toggleFavorite(f.state.allPoints[1])
    f.state.favoritesOnly = true
    assert.deepEqual(f.state.filteredPoints.map(p => p.id), [3])
    f.state.resetFilters()
    f.state.filter = '65535'
    assert.equal(f.state.filteredPoints[0].id, 65535)
  } finally { f.close() }
})

test('monitor command drafts survive rejection; disconnect and read-only points cannot send', async () => {
  let writes = 0
  const f = fixture('Monitor', { setPoints: async () => { writes++; throw new Error('rejected') } })
  try {
    f.state.connected = true
    f.state.stale = false
    await f.state.startEdit({ id: 1, key: 'read', name: '只读', value: 10, writable: false })
    assert.equal(f.state.editingPoint, null)
    await f.state.startEdit({ id: 2, key: 'run', name: '启停', kind: 'yk', writable: true })
    assert.equal(f.state.editValue, '')
    assert.equal(await f.state.saveEdit(), false)
    assert.equal(writes, 0)
    f.state.editValue = '1'
    assert.equal(await f.state.saveEdit(), false)
    assert.equal(writes, 1)
    assert.equal(f.state.editValue, '1')
    assert.equal(f.state.editingPoint.value, undefined)
    f.state.connected = false
    assert.equal(await f.state.saveEdit(), false)
    assert.equal(writes, 1)
    f.state.connected = true
    f.state.points = [{ id: 65535, value: 1 }]
    assert.equal(await f.state.saveEdit(), false)
    assert.equal(writes, 1)
  } finally { f.close() }
})

test('late point catalogs cannot cross device boundaries', async () => {
  const oldSocket = global.WebSocket, oldLocation = global.location
  global.location = { protocol: 'http:', host: 'localhost' }
  global.WebSocket = class { close() {} }
  const a = deferred(), b = deferred()
  const f = fixture('Monitor', { listDevicePoints: dev => dev === 'a' ? a.promise : b.promise })
  try {
    f.state.selectedDev = 'a'
    await vue.nextTick()
    f.state.selectedDev = 'b'
    await vue.nextTick()
    b.resolve([{ id: 2, key: 'b', kind: 'yt', writable: true }])
    await flush()
    a.resolve([{ id: 1, key: 'a', kind: 'yk', writable: true }])
    await flush()
    assert.equal(f.state.catalog[0].key, 'b')
    assert.equal(f.state.catalogLoading, false)
  } finally { f.close(); global.WebSocket = oldSocket; global.location = oldLocation }
})
