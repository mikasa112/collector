<script setup lang="ts">
import { computed, defineAsyncComponent, onMounted, onBeforeUnmount, ref } from 'vue'
import {
  ApiError,
  getConfig,
  getConfigState,
  type ConfigState,
  getStatus,
  listBackups,
  putConfig,
  restart,
  restoreBackup,
  type BackupInfo,
} from '../api'

import { confirmAction, mayLeave, notifySuccess, reloadAfterRestart, useEditorGuard } from '../composables/interaction'

const ServiceStatus = defineAsyncComponent(() => import('./ServiceStatus.vue'))

const configText = ref('')
const loadedContent = ref('')
const configState = ref<ConfigState | null>(null)
const configError = ref('')
const configSaving = ref(false)
const configLoaded = ref(false)
const savedSnapshot = ref('')
const restoring = ref(false)
const busy = computed(() => configSaving.value || restarting.value || restoring.value)
function snapshot() {
  if (viewMode.value === 'form' && configObj.value) return JSON.stringify(buildSaveObject())
  try { return JSON.stringify(JSON.parse(configText.value)) } catch { return configText.value }
}
const dirty = computed(() => configLoaded.value && snapshot() !== savedSnapshot.value)
const viewMode = ref<'form' | 'json'>('form')

interface DeviceForm {
  original: Record<string, any>
  id: string
  desc: string
  config: {
    type: string
    com_type: string
    register_file: string
    interval: number | string
    timeout: number | string
    request_interval: number | string
    max_gap: number | string
    ip: string
    port: number | string
    slave: number | string
    serial_tty: string
    baud_rate: number | string
    data_bits: number | string
    parity: string
    stop_bits: number | string
    interface: string
    desc: string
  }
}

const COM_TYPES = [
  { value: 'ModbusTCP', label: 'Modbus TCP' },
  { value: 'ModbusRTU', label: 'Modbus RTU（串口）' },
  { value: 'CAN', label: 'CAN' },
  { value: 'IEC104', label: 'IEC 60870-5-104' },
  { value: 'IEC61850', label: 'IEC 61850' },
  { value: 'GPIO', label: 'GPIO' },
]

// configObj 保留了原始 JSON 解析结果，未在表单中出现的字段
// 只会被原样透传，不会在保存时丢失。
const configObj = ref<any>(null)
const deviceList = ref<DeviceForm[]>([])
const parseError = ref('')

function applyDefaults(parsed: any) {
  parsed.product_type = parsed.product_type ?? ''
  parsed.project = parsed.project ?? ''
  parsed.program = parsed.program ?? {}
  const p = parsed.program
  p.http = p.http ?? {}
  p.http.enable = p.http.enable ?? true
  p.http.ip = p.http.ip ?? '0.0.0.0'
  p.http.port = p.http.port ?? 9091
  p.mod = p.mod ?? {}
  p.mod.enable = p.mod.enable ?? true
  p.mod.path = p.mod.path ?? 'lua_scripts'
  p.modbus_server = p.modbus_server ?? {}
  p.modbus_server.enable = p.modbus_server.enable ?? false
  p.modbus_server.host = p.modbus_server.host ?? '0.0.0.0'
  p.modbus_server.port = p.modbus_server.port ?? 9092
  p.modbus_server.conf_path = p.modbus_server.conf_path ?? ''
  p.iec104_server = p.iec104_server ?? {}
  p.iec104_server.enable = p.iec104_server.enable ?? false
  p.iec104_server.host = p.iec104_server.host ?? '0.0.0.0'
  p.iec104_server.port = p.iec104_server.port ?? 2404
  p.iec104_server.conf_path = p.iec104_server.conf_path ?? ''
  parsed.devices = parsed.devices ?? {}
  return parsed
}

function toDeviceForm(key: string, dev: any): DeviceForm {
  const c = dev?.config ?? {}
  return {
    original: dev ?? {},
    id: dev?.id ?? key,
    desc: dev?.desc ?? '',
    config: {
      type: c.type ?? dev?.type ?? '',
      com_type: c.com_type ?? 'ModbusTCP',
      register_file: c.register_file ?? '',
      interval: c.interval ?? 2000,
      timeout: c.timeout ?? 2000,
      request_interval: c.request_interval ?? '',
      max_gap: c.max_gap ?? '',
      ip: c.ip ?? '',
      port: c.port ?? '',
      slave: c.slave ?? '',
      serial_tty: c.serial_tty ?? '',
      baud_rate: c.baud_rate ?? '',
      data_bits: c.data_bits ?? 8,
      parity: c.parity ?? 'N',
      stop_bits: c.stop_bits ?? 1,
      interface: c.interface ?? '',
      desc: c.desc ?? '',
    },
  }
}

function loadDeviceList(devicesMap: Record<string, any>) {
  deviceList.value = Object.entries(devicesMap ?? {}).map(([key, dev]) => toDeviceForm(key, dev))
}

/** 展开编辑的设备（按对象引用，删除或重新加载后自然失效）。 */
const openDevices = ref(new Set<DeviceForm>())
function toggleDevice(dev: DeviceForm) {
  const next = new Set(openDevices.value)
  if (next.has(dev)) next.delete(dev)
  else next.add(dev)
  openDevices.value = next
}
function deviceAddress(dev: DeviceForm) {
  const c = dev.config
  if (c.com_type === 'ModbusRTU') return `${c.serial_tty || '—'} · ${c.baud_rate || '—'}`
  if (showsNetwork(c.com_type)) return `${c.ip || '—'}:${c.port || '—'}`
  if (showsInterface(c.com_type)) return c.interface || '—'
  return ''
}
const comLabel = (v: string) => COM_TYPES.find((t) => t.value === v)?.label ?? (v || '未选择')

function addDevice() {
  let n = deviceList.value.length + 1
  let id = `device_${n}`
  while (deviceList.value.some((d) => d.id === id)) {
    n += 1
    id = `device_${n}`
  }
  const dev = toDeviceForm(id, { id })
  deviceList.value.push(dev)
  openDevices.value = new Set([...openDevices.value, deviceList.value.at(-1)!])
}

async function removeDevice(index: number) {
  const dev = deviceList.value[index]
  if (!await confirmAction(`确认从配置中删除设备 ${dev.id}？保存配置后生效。`, '确认删除', '删除设备')) return
  deviceList.value.splice(index, 1)
}

function showsNetwork(com: string) {
  return com === 'ModbusTCP' || com === 'IEC104' || com === 'IEC61850'
}
function showsSlave(com: string) {
  return com === 'ModbusTCP' || com === 'ModbusRTU'
}
function showsInterface(com: string) {
  return com === 'CAN'
}
function showsBaudRate(com: string) {
  return com === 'ModbusRTU' || com === 'CAN'
}
function baudRateLabel(com: string) {
  return com === 'CAN' ? '比特率（可选）' : '波特率'
}
function showsRegisterFile(com: string) {
  return com === 'ModbusTCP' || com === 'ModbusRTU' || com === 'CAN' || com === 'GPIO'
}
function showsRequestGap(com: string) {
  return com === 'ModbusTCP' || com === 'ModbusRTU'
}

function toNumOrNull(v: any): number | null {
  if (v === '' || v === null || v === undefined) return null
  const n = Number(v)
  return Number.isFinite(n) ? n : null
}
function toStrOrNull(v: any): string | null {
  if (v === '' || v === null || v === undefined) return null
  return v
}

function validateDeviceIds(): string {
  const seen = new Set<string>()
  for (const dev of deviceList.value) {
    const id = dev.id.trim()
    if (!id) return '设备标识不能为空'
    if (seen.has(id)) return `设备标识重复: ${id}`
    seen.add(id)
  }
  return ''
}

function buildDevicesMap(): Record<string, any> {
  const map: Record<string, any> = {}
  for (const dev of deviceList.value) {
    const id = dev.id.trim()
    const c = dev.config
    map[id] = {
      ...dev.original,
      id,
      type: toStrOrNull(c.type),
      desc: toStrOrNull(dev.desc),
      config: {
        ...dev.original.config,
        type: toStrOrNull(c.type),
        com_type: c.com_type || null,
        register_file: toStrOrNull(c.register_file),
        interval: toNumOrNull(c.interval),
        timeout: toNumOrNull(c.timeout),
        request_interval: toNumOrNull(c.request_interval),
        max_gap: toNumOrNull(c.max_gap),
        ip: toStrOrNull(c.ip),
        port: toNumOrNull(c.port),
        slave: toNumOrNull(c.slave),
        serial_tty: toStrOrNull(c.serial_tty),
        baud_rate: toNumOrNull(c.baud_rate),
        data_bits: toNumOrNull(c.data_bits),
        parity: toStrOrNull(c.parity),
        stop_bits: toNumOrNull(c.stop_bits),
        interface: toStrOrNull(c.interface),
        desc: toStrOrNull(c.desc),
      },
    }
  }
  return map
}

function buildSaveObject(): any {
  const base = JSON.parse(JSON.stringify(configObj.value))
  const p = configObj.value.program
  base.product_type = configObj.value.product_type || null
  base.project = configObj.value.project || null
  base.program = {
    ...p,
    http: {
      enable: !!p.http.enable,
      ip: p.http.ip || '0.0.0.0',
      port: toNumOrNull(p.http.port) ?? 9091,
    },
    mod: {
      enable: !!p.mod.enable,
      path: p.mod.path || 'lua_scripts',
    },
    iec104_server: {
      ...p.iec104_server,
      enable: !!p.iec104_server.enable,
      host: p.iec104_server.host || '0.0.0.0',
      port: toNumOrNull(p.iec104_server.port) ?? 2404,
      conf_path: p.iec104_server.conf_path || '',
    },
    modbus_server: {
      enable: !!p.modbus_server.enable,
      host: p.modbus_server.host || '0.0.0.0',
      port: toNumOrNull(p.modbus_server.port) ?? 9092,
      conf_path: p.modbus_server.conf_path || '',
    },
  }
  base.devices = buildDevicesMap()
  return base
}

function switchToJson() {
  if (viewMode.value === 'json') return
  configText.value = JSON.stringify(buildSaveObject(), null, 2)
  viewMode.value = 'json'
}

function switchToForm() {
  if (viewMode.value === 'form') return
  try {
    configObj.value = applyDefaults(JSON.parse(configText.value))
    loadDeviceList(configObj.value.devices)
    parseError.value = ''
    viewMode.value = 'form'
  } catch (err) {
    configError.value = '当前 JSON 内容不合法，无法切换到表单模式，请先修正格式'
  }
}

async function loadConfig() {
  configError.value = ''
  try {
    configText.value = await getConfig()
    loadedContent.value = configText.value
    configState.value = await getConfigState()
    configLoaded.value = true
    try {
      configObj.value = applyDefaults(JSON.parse(configText.value))
      loadDeviceList(configObj.value.devices)
      parseError.value = ''
      viewMode.value = 'form'
    } catch {
      parseError.value = '配置文件不是合法 JSON，已切换为原始 JSON 模式'
      viewMode.value = 'json'
    }
    savedSnapshot.value = snapshot()
  } catch (err) {
    configError.value = err instanceof ApiError ? err.message : '加载配置失败'
  }
}

async function loadBackups() {
  backupError.value = ''
  try {
    backups.value = await listBackups()
  } catch (err) {
    backupError.value = err instanceof ApiError ? err.message : '加载备份列表失败'
  }
}

async function saveConfig(): Promise<boolean> {
  if (busy.value || !configLoaded.value) return false
  configError.value = ''
  if (viewMode.value === 'form') {
    const idError = validateDeviceIds()
    if (idError) {
      configError.value = idError
      return false
    }
    configText.value = JSON.stringify(buildSaveObject(), null, 2)
  }
  try { JSON.parse(configText.value) } catch {
    configError.value = '配置 JSON 格式不正确，请修正后保存'
    return false
  }
  const submittedSnapshot = snapshot()
  const submittedContent = configText.value
  configSaving.value = true
  try {
    await putConfig(submittedContent, loadedContent.value)
    loadedContent.value = submittedContent
    if (configState.value) configState.value.restart_required = true
    savedSnapshot.value = submittedSnapshot
    notifySuccess('配置已保存，重启后生效')
    await loadBackups()
    return true
  } catch (err) {
    configError.value = err instanceof ApiError ? err.message : '保存失败'
    return false
  } finally {
    configSaving.value = false
  }
}

const backups = ref<BackupInfo[]>([])
const backupError = ref('')

const restarting = ref(false)
const restartMessage = ref('')
let pollTimer: ReturnType<typeof setInterval> | null = null
let pollElapsed = 0

function stopPolling() {
  if (pollTimer) {
    clearInterval(pollTimer)
    pollTimer = null
  }
}

async function doRestart() {
  if (busy.value || !await mayLeave()) return
  if (!await confirmAction('重启期间设备会短暂断线，确认重启采集服务？', '确认重启', '重启采集服务')) return
  restarting.value = true
  restartMessage.value = '正在触发重启…'
  try {
    await restart()
  } catch (err) {
    restarting.value = false
    restartMessage.value = err instanceof ApiError ? `触发重启失败: ${err.message}` : '触发重启失败'
    return
  }
  restarting.value = true
  restartMessage.value = '重启中，等待服务恢复…'
  pollElapsed = 0
  stopPolling()
  pollTimer = setInterval(async () => {
    pollElapsed += 2
    try {
      const status = await getStatus()
      if (status.active_state === 'active') {
        stopPolling()
        restartMessage.value = '服务已恢复，正在刷新…'
        reloadAfterRestart()
        return
      }
    } catch {
      // 服务重启期间连接不上是预期情况，继续轮询
    }
    if (pollElapsed >= 60) {
      stopPolling()
      restarting.value = false
      restartMessage.value = '等待超时，请手动确认服务状态'
    }
  }, 2000)
}

async function doRestore(name: string) {
  if (busy.value) return
  if (!await confirmAction(`确认回滚到备份 ${name}？当前配置会先自动备份，再被覆盖；页面未保存的修改会被丢弃。`, '确认回滚', '回滚配置')) return
  restoring.value = true
  backupError.value = ''
  try {
    await restoreBackup(name, loadedContent.value)
    await Promise.all([loadConfig(), loadBackups()])
    notifySuccess('配置已回滚')
  } catch (err) {
    backupError.value = err instanceof ApiError ? err.message : '回滚失败'
  } finally {
    restoring.value = false
  }
}

useEditorGuard({ dirty, busy, save: saveConfig })

onMounted(() => {
  loadConfig()
  loadBackups()
})

onBeforeUnmount(stopPolling)
</script>

<template>
  <ServiceStatus />
  <p v-if="configState" class="config-path" :class="{ pending: configState.restart_required }">
    <span>配置文件 <code>{{ configState.config_path }}</code></span>
    <span>脚本目录 <code>{{ configState.active_script_dir }}</code></span>
    <span class="state">{{ configState.restart_required ? '磁盘配置与启动配置不同，需重启生效' : '磁盘配置与启动配置一致' }}</span>
  </p>
  <div class="panel">
    <fieldset class="operation-group" :disabled="busy" :aria-busy="busy">
    <section class="config">
        <div class="config-header">
          <h2>配置编辑 <span v-if="dirty" class="unsaved">未保存</span></h2>
          <div class="mode-toggle segmented">
            <button class="btn" type="button" :class="{ active: viewMode === 'form' }" @click="switchToForm">表单模式</button>
            <button class="btn" type="button" :class="{ active: viewMode === 'json' }" @click="switchToJson">原始 JSON</button>
          </div>
        </div>
        <p v-if="configError" class="error">{{ configError }}</p>
        <p v-if="parseError" class="error">{{ parseError }}</p>

        <div v-if="viewMode === 'form' && configObj" class="form-view">
          <div class="card">
            <h3>基本信息</h3>
            <div class="grid-2">
              <label class="field">
                <span>产品类型</span>
                <input v-model="configObj.product_type" type="text" />
              </label>
              <label class="field">
                <span>项目名称</span>
                <input v-model="configObj.project" type="text" />
              </label>
            </div>
          </div>

          <div class="card">
            <h3>HTTP 服务</h3>
            <label class="checkbox-row">
              <input v-model="configObj.program.http.enable" type="checkbox" />
              <span>启用</span>
            </label>
            <div class="grid-2">
              <label class="field">
                <span>监听 IP</span>
                <input v-model="configObj.program.http.ip" type="text" />
              </label>
              <label class="field">
                <span>端口</span>
                <input v-model.number="configObj.program.http.port" type="number" min="1" max="65535" />
              </label>
            </div>
          </div>

          <div class="card">
            <h3>Lua 脚本模块</h3>
            <label class="checkbox-row">
              <input v-model="configObj.program.mod.enable" type="checkbox" />
              <span>启用</span>
            </label>
            <label class="field">
              <span>脚本目录</span>
              <input v-model="configObj.program.mod.path" type="text" />
            </label>
          </div>

          <div class="card">
            <h3>北向 Modbus</h3>
            <label class="checkbox-row">
              <input v-model="configObj.program.modbus_server.enable" type="checkbox" />
              <span>启用</span>
            </label>
            <div class="grid-2">
              <label class="field">
                <span>监听 IP</span>
                <input v-model="configObj.program.modbus_server.host" type="text" />
              </label>
              <label class="field">
                <span>端口</span>
                <input
                  v-model.number="configObj.program.modbus_server.port"
                  type="number"
                  min="0"
                  max="65535"
                />
              </label>
            </div>
            <label class="field">
              <span>点表文件</span>
              <input v-model="configObj.program.modbus_server.conf_path" type="text" class="mono" />
            </label>
          </div>

          <div class="card">
            <h3>IEC104 服务</h3>
            <label class="checkbox-row">
              <input v-model="configObj.program.iec104_server.enable" type="checkbox" />
              <span>启用</span>
            </label>
            <div class="grid-2">
              <label class="field">
                <span>监听 IP</span>
                <input v-model="configObj.program.iec104_server.host" type="text" />
              </label>
              <label class="field">
                <span>端口</span>
                <input
                  v-model.number="configObj.program.iec104_server.port"
                  type="number"
                  min="0"
                  max="65535"
                />
              </label>
            </div>
            <label class="field">
              <span>点表文件</span>
              <input v-model="configObj.program.iec104_server.conf_path" type="text" class="mono" />
            </label>
          </div>

          <div class="card devices">
            <div class="config-header">
              <h3>设备列表 <span class="count">{{ deviceList.length }}</span></h3>
              <button class="btn btn-primary" type="button" @click="addDevice">+ 添加设备</button>
            </div>

            <div v-for="(dev, index) in deviceList" :key="index" class="device-card" :class="{ open: openDevices.has(dev) }">
              <div class="device-summary">
                <button class="device-toggle" type="button" :aria-expanded="openDevices.has(dev)" @click="toggleDevice(dev)">
                  <span class="caret" aria-hidden="true">›</span>
                  <span class="device-id mono">{{ dev.id || '未命名' }}</span>
                  <span class="device-desc">{{ dev.desc || dev.config.type || '—' }}</span>
                  <span class="device-proto">{{ comLabel(dev.config.com_type) }}</span>
                  <span class="device-addr mono">{{ deviceAddress(dev) }}</span>
                </button>
                <button class="btn btn-danger btn-sm" type="button" @click="removeDevice(index)">删除</button>
              </div>
              <div v-if="openDevices.has(dev)" class="device-body">
              <div class="grid-2">
                <label class="field">
                  <span>设备标识</span>
                  <input v-model="dev.id" type="text" class="mono" />
                </label>
                <label class="field">
                  <span>设备类型</span>
                  <input v-model="dev.config.type" type="text" placeholder="如 PCS / BMS" />
                </label>
                <label class="field">
                  <span>设备描述</span>
                  <input v-model="dev.desc" type="text" />
                </label>
                <label class="field">
                  <span>通信协议</span>
                  <select v-model="dev.config.com_type">
                    <option v-for="t in COM_TYPES" :key="t.value" :value="t.value">{{ t.label }}</option>
                  </select>
                </label>
              </div>

              <div v-if="showsRegisterFile(dev.config.com_type)" class="field">
                <span>点表文件</span>
                <input v-model="dev.config.register_file" type="text" class="mono" />
              </div>

              <div class="grid-2">
                <label class="field">
                  <span>采集间隔 (ms)</span>
                  <input v-model.number="dev.config.interval" type="number" min="0" />
                </label>
                <label class="field">
                  <span>超时时间 (ms)</span>
                  <input v-model.number="dev.config.timeout" type="number" min="0" />
                </label>
                <template v-if="showsRequestGap(dev.config.com_type)">
                  <label class="field">
                    <span>请求间隔 (ms，可选)</span>
                    <input v-model.number="dev.config.request_interval" type="number" min="0" />
                  </label>
                  <label class="field">
                    <span>寄存器合并最大间隙（可选）</span>
                    <input v-model.number="dev.config.max_gap" type="number" min="0" />
                  </label>
                </template>
              </div>

              <div v-if="showsNetwork(dev.config.com_type)" class="grid-2">
                <label class="field">
                  <span>IP 地址</span>
                  <input v-model="dev.config.ip" type="text" />
                </label>
                <label class="field">
                  <span>端口</span>
                  <input v-model.number="dev.config.port" type="number" min="1" max="65535" />
                </label>
              </div>

              <div v-if="showsSlave(dev.config.com_type)" class="field">
                <span>从站地址</span>
                <input v-model.number="dev.config.slave" type="number" min="0" max="255" />
              </div>

              <div v-if="showsInterface(dev.config.com_type)" class="field">
                <span>CAN 接口</span>
                <input v-model="dev.config.interface" type="text" placeholder="如 can0" />
              </div>

              <template v-if="dev.config.com_type === 'ModbusRTU'">
                <div class="grid-2">
                  <label class="field">
                    <span>串口设备</span>
                    <input v-model="dev.config.serial_tty" type="text" placeholder="如 /dev/ttyUSB0" />
                  </label>
                  <label class="field">
                    <span>{{ baudRateLabel(dev.config.com_type) }}</span>
                    <input v-model.number="dev.config.baud_rate" type="number" min="0" />
                  </label>
                  <label class="field">
                    <span>数据位</span>
                    <select v-model.number="dev.config.data_bits">
                      <option :value="5">5</option>
                      <option :value="6">6</option>
                      <option :value="7">7</option>
                      <option :value="8">8</option>
                    </select>
                  </label>
                  <label class="field">
                    <span>校验位</span>
                    <select v-model="dev.config.parity">
                      <option value="N">无 (N)</option>
                      <option value="E">偶校验 (E)</option>
                      <option value="O">奇校验 (O)</option>
                    </select>
                  </label>
                  <label class="field">
                    <span>停止位</span>
                    <select v-model.number="dev.config.stop_bits">
                      <option :value="1">1</option>
                      <option :value="2">2</option>
                    </select>
                  </label>
                </div>
              </template>

              <template v-else-if="showsBaudRate(dev.config.com_type)">
                <label class="field">
                  <span>{{ baudRateLabel(dev.config.com_type) }}</span>
                  <input v-model.number="dev.config.baud_rate" type="number" min="0" />
                </label>
              </template>

              <label class="field">
                <span>备注（可选）</span>
                <input v-model="dev.config.desc" type="text" />
              </label>
              </div>
            </div>

            <p v-if="deviceList.length === 0" class="empty">暂无设备，点击“添加设备”创建一个</p>
          </div>
        </div>

        <textarea
          v-else
          v-model="configText"
          class="mono"
          rows="20"
          :disabled="!configLoaded"
        ></textarea>

        <div class="actions sticky-actions" :class="{ dirty }">
          <span class="save-state">{{ dirty ? '有未保存的修改' : '配置已保存' }}</span>
          <button class="btn btn-primary" :disabled="configSaving || !configLoaded" @click="saveConfig">{{ configSaving ? '保存中…' : '保存配置' }}</button>
          <button class="btn btn-danger" :disabled="restarting" @click="doRestart">{{ restarting ? '重启中…' : '重启采集服务' }}</button>
        </div>
        <p v-if="restartMessage">{{ restartMessage }}</p>
      </section>

      <section class="backups card">
        <h2>配置备份</h2>
        <p v-if="backupError" class="error">{{ backupError }}</p>
        <table>
          <thead>
            <tr>
              <th>文件名</th>
              <th>时间</th>
              <th>大小</th>
              <th></th>
            </tr>
          </thead>
          <tbody>
            <tr v-for="b in backups" :key="b.name">
              <td class="mono">{{ b.name }}</td>
              <td>{{ b.created_at }}</td>
              <td>{{ b.size }} B</td>
              <td><button class="btn btn-danger" @click="doRestore(b.name)">{{ restoring ? '回滚中…' : '回滚' }}</button></td>
            </tr>
            <tr v-if="backups.length === 0">
              <td colspan="4" class="empty">暂无备份</td>
            </tr>
          </tbody>
        </table>
      </section>
    </fieldset>
  </div>
</template>

<style scoped>
.config-path {
  display: flex;
  flex-wrap: wrap;
  gap: 6px 20px;
  margin: 0 0 20px;
  font-size: 13px;
  color: var(--text-dim);
}
.config-path code {
  margin-left: 6px;
  color: var(--text);
  font-size: 12px;
}
.config-path .state {
  color: var(--ok);
}
.config-path.pending .state {
  color: #f3c66f;
}
.config-header {
  display: flex;
  align-items: center;
  justify-content: space-between;
  gap: 10px;
  margin-bottom: 14px;
}
.config-header h2,
.config-header h3 {
  margin: 0;
}
.segmented {
  display: inline-flex;
  padding: 3px;
  gap: 2px;
  border: 1px solid var(--border);
  border-radius: 8px;
  background: var(--bg);
}
.segmented .btn {
  min-height: 30px;
  border-color: transparent;
  background: transparent;
}
.main-content .form-view > .card.devices {
  grid-column: 1 / -1;
}
.grid-2 {
  display: grid;
  grid-template-columns: repeat(2, minmax(0, 1fr));
  gap: 0 16px;
}
.field {
  display: flex;
  flex-direction: column;
  gap: 6px;
  font-size: 13px;
  margin-top: 12px;
}
.field > span {
  color: var(--text-dim);
}
.field input,
.field select {
  width: 100%;
}
.checkbox-row {
  display: inline-flex;
  align-items: center;
  gap: 8px;
  font-size: 13px;
}
.checkbox-row input {
  width: auto;
  padding: 0;
}
textarea {
  width: 100%;
  min-height: 480px;
  resize: vertical;
  font-family: ui-monospace, Consolas, monospace;
  font-size: 13px;
  line-height: 1.7;
}
.count {
  margin-left: 6px;
  font-weight: 400;
}
.device-card {
  margin-top: 8px;
  border: 1px solid var(--border);
  border-radius: 8px;
  background: var(--bg);
  transition: border-color 0.15s;
}
.device-card.open {
  border-color: #38d5c540;
}
.device-summary {
  display: flex;
  align-items: center;
  gap: 10px;
  padding: 6px 10px 6px 4px;
}
.device-toggle {
  flex: 1;
  min-width: 0;
  display: grid;
  grid-template-columns: 20px minmax(80px, 1fr) minmax(100px, 1.4fr) minmax(110px, 1fr) minmax(140px, 1.2fr);
  align-items: center;
  gap: 12px;
  padding: 8px;
  border: 0;
  border-radius: 6px;
  background: transparent;
  color: var(--text);
  font-size: 14px;
  text-align: left;
}
.device-toggle:hover {
  background: #ffffff06;
}
.device-toggle > span {
  min-width: 0;
  overflow: hidden;
  text-overflow: ellipsis;
  white-space: nowrap;
}
.caret {
  color: var(--text-dim);
  font-size: 18px;
  line-height: 1;
  text-align: center;
  transition: transform 0.2s;
}
.device-card.open .caret {
  transform: rotate(90deg);
  color: var(--accent);
}
.device-id {
  color: var(--accent);
}
.device-desc,
.device-addr {
  color: var(--text-dim);
}
.device-proto {
  justify-self: start;
  padding: 1px 8px;
  border: 1px solid var(--border);
  border-radius: 5px;
  font-size: 12px;
  color: var(--text-dim);
}
.btn-sm {
  min-height: 30px;
  padding: 4px 12px;
  font-size: 13px;
}
.device-body {
  padding: 4px 18px 18px 44px;
  border-top: 1px solid var(--border);
}
.empty {
  color: var(--text-dim);
  text-align: center;
}
.sticky-actions {
  position: sticky;
  bottom: 0;
  z-index: 5;
  display: flex;
  align-items: center;
  gap: 10px;
  margin: 18px 0;
  padding: 12px 16px;
  border: 1px solid var(--border);
  border-radius: 10px;
  background: #111b29f2;
  backdrop-filter: blur(6px);
}
.sticky-actions.dirty {
  border-color: #f3c66f55;
}
.save-state {
  margin-right: auto;
  font-size: 13px;
  color: var(--text-dim);
}
.sticky-actions.dirty .save-state {
  color: #f3c66f;
}
.backups h2 {
  margin-bottom: 14px;
}
@media (max-width: 800px) {
  .device-toggle {
    grid-template-columns: 20px minmax(0, 1fr) auto;
  }
  .device-desc,
  .device-addr {
    display: none;
  }
  .device-body {
    padding: 4px 14px 14px;
  }
  .grid-2 {
    grid-template-columns: 1fr;
  }
}
</style>
