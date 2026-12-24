<script setup lang="ts">
import { computed, nextTick, onBeforeUnmount, onMounted, ref, watch } from 'vue'
import { ApiError, isAdmin, listDevices, setPoints } from '../api'

import { mayLeave, useEditorGuard } from '../composables/interaction'

interface Word {
  zh: string
  en: string
}

interface Point {
  id: number
  key: string
  name: string
  value: number | number[]
  words?: Record<string, Word>
  unit?: string
}

const devices = ref<string[]>([])
const selectedDev = ref('')
const points = ref<Point[]>([])
const filter = ref('')
const connected = ref(false)
const devicesLoading = ref(false)
const deviceError = ref('')
const lastUpdate = ref<number | null>(null)
const stale = ref(true)
const initialValue = ref('')

let socket: WebSocket | null = null
let reconnectTimer: ReturnType<typeof setTimeout> | null = null

function wsUrl(dev: string): string {
  const protocol = location.protocol === 'https:' ? 'wss:' : 'ws:'
  return `${protocol}//${location.host}/v1/ws/data?dev=${encodeURIComponent(dev)}&lang=zh`
}

function closeSocket() {
  if (reconnectTimer) {
    clearTimeout(reconnectTimer)
    reconnectTimer = null
  }
  if (socket) {
    socket.onopen = null
    socket.onmessage = null
    socket.onclose = null
    socket.onerror = null
    socket.close()
    socket = null
  }
  connected.value = false
}

function connect(dev: string) {
  closeSocket()
  if (!dev) {
    points.value = []
    return
  }

  const ws = new WebSocket(wsUrl(dev))
  socket = ws

  ws.onopen = () => {
    connected.value = true
  }
  ws.onmessage = (evt) => {
    try {
      const data = JSON.parse(evt.data)
      if (!Array.isArray(data)) throw new Error('点位数据格式错误')
      points.value = data
      lastUpdate.value = Date.now()
      stale.value = false
    } catch (err) {
      console.error('解析点位数据失败', err)
    }
  }
  ws.onclose = () => {
    connected.value = false
    stale.value = true
    if (socket === ws) {
      reconnectTimer = setTimeout(() => connect(dev), 2000)
    }
  }
  ws.onerror = () => {
    ws.close()
  }
}

async function loadDevices() {
  if (devicesLoading.value) return
  devicesLoading.value = true
  deviceError.value = ''
  try {
    devices.value = await listDevices()
    if (!selectedDev.value && devices.value.length > 0)
      selectedDev.value = devices.value[0]
  } catch (err) {
    deviceError.value =
      err instanceof ApiError ? err.message : '设备列表加载失败，请重试'
  } finally {
    devicesLoading.value = false
  }
}

watch(selectedDev, (dev) => {
  cancelEdit()
  points.value = []
  lastUpdate.value = null
  stale.value = true
  message.value = null
  connect(dev)
})

// 编辑状态独立于 points：WebSocket 会周期性整体替换 points，编辑中的输入不能被覆盖
const editingPoint = ref<Point | null>(null)
const editDialog = ref<HTMLDialogElement | null>(null)
const editError = ref('')
const editValue = ref('')
const saving = ref(false)
const message = ref<{ type: 'ok' | 'err'; text: string } | null>(null)

// 带枚举且为标量的点位用下拉选择；words 的 key 即点位值
function enumOptions(p: Point): { value: string; label: string }[] | null {
  if (Array.isArray(p.value) || !p.words) return null
  const entries = Object.entries(p.words)
  if (entries.length === 0) return null
  return entries
    .sort(([a], [b]) => Number(a) - Number(b))
    .map(([value, w]) => ({ value, label: `${w.zh}(${value})` }))
}

async function startEdit(p: Point) {
  if (saving.value || stale.value || !connected.value) return
  editingPoint.value = {
    ...p,
    value: Array.isArray(p.value) ? [...p.value] : p.value,
  }
  editError.value = ''
  editValue.value = Array.isArray(p.value)
    ? p.value.join(', ')
    : String(p.value)
  initialValue.value = editValue.value
  message.value = null
  await nextTick()
  editDialog.value?.showModal()
}

function cancelEdit() {
  editDialog.value?.close()
  editingPoint.value = null
  editError.value = ''
  editValue.value = ''
}

// 支持单个数字，或用逗号/空格分隔（可带方括号）的数字数组
function parseValue(text: string): number | number[] | null {
  const raw = text
    .trim()
    .replace(/^\[|\]$/g, '')
    .trim()
  if (!raw) return null
  const parts = raw.split(/[\s,]+/)
  const nums = parts.map(Number)
  if (nums.some((n) => !Number.isFinite(n))) return null
  const isList = Array.isArray(editingPoint.value?.value)
  return isList ? nums : nums.length === 1 ? nums[0] : null
}

async function saveEdit(): Promise<boolean> {
  const p = editingPoint.value
  if (!p || saving.value) return false
  if (!connected.value || stale.value) {
    editError.value = '设备数据连接尚未恢复，请稍后重试'
    return false
  }
  editError.value = ''
  const value = parseValue(editValue.value)
  if (value === null) {
    editError.value = '值格式不正确，请输入数字（数组点位用逗号分隔）'
    return false
  }
  saving.value = true
  try {
    await setPoints([{ dev_id: selectedDev.value, point_id: p.id, value }])
    message.value = {
      type: 'ok',
      text: `命令已接受（等待设备执行） ${p.key} = ${Array.isArray(value) ? `[${value.join(', ')}]` : value}`,
    }
    cancelEdit()
    return true
  } catch (err) {
    editError.value = err instanceof ApiError ? err.message : '下发失败'
    return false
  } finally {
    saving.value = false
  }
}

const dirty = computed(
  () => !!editingPoint.value && editValue.value !== initialValue.value,
)
useEditorGuard({ dirty, busy: saving, save: saveEdit })
async function requestCancel() {
  if (await mayLeave()) cancelEdit()
}
onMounted(loadDevices)
onBeforeUnmount(closeSocket)

const filteredPoints = computed(() => {
  const keyword = filter.value.trim().toLowerCase()
  if (!keyword) return points.value
  return points.value.filter(
    (p) =>
      p.key.toLowerCase().includes(keyword) ||
      p.name.toLowerCase().includes(keyword),
  )
})

const page = ref(1)
const pageSize = ref(25)
const pageCount = computed(() =>
  Math.max(1, Math.ceil(filteredPoints.value.length / pageSize.value)),
)
const pagedPoints = computed(() =>
  filteredPoints.value.slice(
    (page.value - 1) * pageSize.value,
    page.value * pageSize.value,
  ),
)
watch([filter, selectedDev, pageSize], () => {
  page.value = 1
})
watch(pageCount, (count) => {
  page.value = Math.min(page.value, count)
})

function displayValue(point: Point): string {
  if (Array.isArray(point.value)) {
    return `[${point.value.join(', ')}]`
  }
  const word = point.words?.[String(point.value)]
  if (word) {
    return `${word.zh}(${point.value})`
  }
  return String(point.value)
}

// 枚举点位不带单位；数值点位单独展示单位
function displayUnit(point: Point): string {
  if (Array.isArray(point.value) || point.words?.[String(point.value)])
    return ''
  return point.unit ?? ''
}
</script>

<template>
  <div class="page">
    <header>
      <div class="title-row">
        <h1>点位监控</h1>
        <span class="status" :class="{ ok: connected }">{{
          connected ? (stale ? '等待数据' : '已连接') : '未连接 / 重连中'
        }}</span>
      </div>
      <div class="toolbar">
        <select
          aria-label="选择设备"
          v-model="selectedDev"
          :disabled="devicesLoading || saving"
        >
          <option v-if="devices.length === 0" value="" disabled>
            暂无设备
          </option>
          <option v-for="dev in devices" :key="dev" :value="dev">
            {{ dev }}
          </option>
        </select>
        <input
          aria-label="搜索点位"
          v-model="filter"
          type="text"
          placeholder="按 key / name 过滤"
        />
        <span class="count"
          >{{ filteredPoints.length }} / {{ points.length }} 点</span
        >
      </div>
    </header>

    <p v-if="devicesLoading" class="count" role="status">正在加载设备…</p>
    <div v-if="deviceError" class="msg err" role="alert">
      {{ deviceError }} <button class="btn" @click="loadDevices">重试</button>
    </div>
    <p v-if="selectedDev" class="count" role="status">
      {{
        lastUpdate
          ? `最后更新：${new Date(lastUpdate).toLocaleTimeString()}`
          : '等待设备数据…'
      }}
      <span v-if="stale && lastUpdate" class="stale-label"
        >数据已过期，正在等待新数据</span
      >
    </p>
    <p v-if="message" class="msg" :class="message.type">{{ message.text }}</p>

    <div class="card" :class="{ stale: stale && lastUpdate }">
      <table>
        <thead>
          <tr>
            <th>ID</th>
            <th>Key</th>
            <th>名称</th>
            <th>值</th>
            <th v-if="isAdmin()" class="ops">操作</th>
          </tr>
        </thead>
        <tbody>
          <tr v-for="p in pagedPoints" :key="p.id">
            <td class="mono">{{ p.id }}</td>
            <td class="mono">{{ p.key }}</td>
            <td>{{ p.name }}</td>
            <td class="val">
              {{ displayValue(p)
              }}<span v-if="displayUnit(p)" class="unit">{{
                displayUnit(p)
              }}</span>
            </td>
            <td v-if="isAdmin()" class="ops">
              <button
                type="button"
                class="btn"
                :disabled="saving || stale || !connected"
                @click="startEdit(p)"
              >
                修改
              </button>
            </td>
          </tr>
          <tr v-if="filteredPoints.length === 0">
            <td :colspan="isAdmin() ? 5 : 4" class="empty">
              {{
                points.length === 0
                  ? selectedDev && !lastUpdate
                    ? '正在等待点位数据…'
                    : '暂无点位数据'
                  : '没有匹配的点位'
              }}
            </td>
          </tr>
        </tbody>
      </table>
    </div>

    <nav class="pagination" aria-label="点位分页">
      <span>共 {{ filteredPoints.length }} 条</span
      ><select v-model.number="pageSize" aria-label="每页条数">
        <option :value="25">25 条 / 页</option>
        <option :value="50">50 条 / 页</option>
        <option :value="100">100 条 / 页</option></select
      ><button class="btn" :disabled="page <= 1" @click="page--">上一页</button
      ><span>{{ page }} / {{ pageCount }}</span
      ><button class="btn" :disabled="page >= pageCount" @click="page++">
        下一页
      </button>
    </nav>

    <dialog
      ref="editDialog"
      class="edit-dialog"
      aria-labelledby="edit-title"
      @cancel.prevent="requestCancel"
    >
      <form
        v-if="editingPoint"
        class="edit-form"
        :aria-busy="saving"
        @submit.prevent="saveEdit"
      >
        <div class="dialog-header">
          <div>
            <h2 id="edit-title">修改点位值</h2>
            <p>输入新值并确认下发到设备</p>
          </div>
          <button
            type="button"
            class="btn btn-icon"
            aria-label="关闭弹窗"
            :disabled="saving"
            @click="requestCancel"
          >
            ×
          </button>
        </div>
        <dl class="point-details">
          <div>
            <dt>设备</dt>
            <dd>{{ selectedDev }}</dd>
          </div>
          <div>
            <dt>点位</dt>
            <dd>{{ editingPoint.name || editingPoint.key }}</dd>
          </div>
          <div>
            <dt>Key / ID</dt>
            <dd class="mono">{{ editingPoint.key }} / {{ editingPoint.id }}</dd>
          </div>
          <div>
            <dt>原值</dt>
            <dd class="val">
              {{ displayValue(editingPoint)
              }}<span class="unit">{{ displayUnit(editingPoint) }}</span>
            </dd>
          </div>
        </dl>
        <label for="point-edit-value" class="value-label"
          >新值<span v-if="displayUnit(editingPoint)" class="unit"
            >（{{ displayUnit(editingPoint) }}）</span
          ></label
        >
        <select
          v-if="enumOptions(editingPoint)"
          id="point-edit-value"
          v-model="editValue"
          class="edit"
          autofocus
          :disabled="saving"
          :aria-invalid="!!editError"
          aria-describedby="edit-help edit-error"
        >
          <option v-if="!editingPoint.words?.[editValue]" :value="editValue">
            {{ editValue }}
          </option>
          <option
            v-for="opt in enumOptions(editingPoint)"
            :key="opt.value"
            :value="opt.value"
          >
            {{ opt.label }}
          </option>
        </select>
        <input
          v-else
          id="point-edit-value"
          v-model="editValue"
          class="edit"
          type="text"
          autofocus
          autocomplete="off"
          :disabled="saving"
          :aria-invalid="!!editError"
          aria-describedby="edit-help edit-error"
        />
        <p id="edit-help" class="edit-help">
          {{
            Array.isArray(editingPoint.value)
              ? '多个数值用逗号或空格分隔，例如：1, 2, 3'
              : enumOptions(editingPoint)
                ? '请选择需要下发的值。'
                : '请输入需要下发的数字。'
          }}
        </p>
        <p v-show="editError" id="edit-error" class="msg err" role="alert">
          {{ editError }}
        </p>
        <div class="dialog-actions">
          <button
            type="button"
            class="btn"
            :disabled="saving"
            @click="requestCancel"
          >
            取消
          </button>
          <button type="submit" class="btn btn-primary" :disabled="saving">
            {{ saving ? '下发中…' : '确认下发' }}
          </button>
        </div>
      </form>
    </dialog>
  </div>
</template>

<style scoped>
.page {
  max-width: 960px;
  margin: 0 auto;
  padding: 20px 20px 40px;
}

.title-row {
  display: flex;
  align-items: center;
  justify-content: space-between;
  margin-bottom: 16px;
}

h1 {
  font-size: 20px;
  margin: 0;
  text-transform: uppercase;
  letter-spacing: 0.1em;
  color: var(--accent);
  text-shadow: 0 0 10px var(--accent-glow);
}

.toolbar {
  display: flex;
  align-items: center;
  flex-wrap: wrap;
  gap: 12px;
  margin-bottom: 16px;
}

select,
input {
  font: inherit;
  padding: 7px 12px;
  border: 1px solid var(--border);
  border-radius: 6px;
  background: var(--bg-alt);
  color: var(--text);
}

input {
  flex: 1;
  min-width: 180px;
}

.status {
  position: relative;
  padding: 3px 12px 3px 26px;
  border: 1px solid var(--warn);
  border-radius: 999px;
  color: var(--warn);
  font-size: 12px;
  background: rgba(255, 77, 109, 0.08);
}

.status::before {
  content: '';
  position: absolute;
  left: 11px;
  top: 50%;
  width: 7px;
  height: 7px;
  margin-top: -3.5px;
  border-radius: 50%;
  background: var(--warn);
  box-shadow: 0 0 8px var(--warn-glow);
}

.status.ok {
  color: var(--ok);
  border-color: var(--ok);
  background: rgba(0, 255, 178, 0.08);
}

.status.ok::before {
  background: var(--ok);
  box-shadow: 0 0 8px var(--ok-glow);
}

.count {
  color: var(--text-dim);
  font-size: 12px;
  white-space: nowrap;
}

.card {
  border: 1px solid var(--border);
  border-radius: 10px;
  background: var(--bg-elevated);
  overflow-x: auto;
  box-shadow: 0 4px 24px rgba(0, 0, 0, 0.35);
}

table {
  width: 100%;
  border-collapse: collapse;
  font-size: 13px;
}

th,
td {
  text-align: left;
  padding: 9px 14px;
  border-bottom: 1px solid var(--border);
}

tbody tr:last-child td {
  border-bottom: none;
}

thead th {
  position: sticky;
  top: 0;
  background: var(--bg-alt);
  border-bottom: 1px solid var(--accent);
}

tbody tr {
  transition: background 0.12s ease;
}

tbody tr:nth-child(even) {
  background: rgba(255, 255, 255, 0.015);
}

tbody tr:hover {
  background: var(--accent-dim);
}

.val {
  font-family: ui-monospace, Consolas, monospace;
  font-weight: 600;
  font-variant-numeric: tabular-nums;
}

.unit {
  margin-left: 4px;
  font-weight: 400;
  font-size: 12px;
  color: var(--text-dim);
}

.empty {
  padding: 32px 0;
  text-align: center;
  color: var(--text-dim);
}

.msg {
  margin: 0 0 12px;
  padding: 8px 12px;
  border: 1px solid;
  border-radius: 6px;
  font-size: 13px;
}

.msg.ok {
  color: var(--ok);
  border-color: var(--ok);
  background: rgba(0, 255, 178, 0.08);
}

.msg.err {
  color: var(--warn);
  border-color: var(--warn);
  background: rgba(255, 77, 109, 0.08);
}

input.edit,
select.edit {
  width: 100%;
  box-sizing: border-box;
  padding: 10px 12px;
  min-width: 0;
}

.ops {
  white-space: nowrap;
  text-align: right;
  width: 1%;
}

.mono {
  font-family: ui-monospace, Consolas, monospace;
  color: var(--accent);
}

.edit-dialog {
  width: min(480px, calc(100vw - 32px));
  max-height: calc(100dvh - 48px);
  box-sizing: border-box;
  padding: 0;
  border: 1px solid var(--border);
  border-radius: 14px;
  background: var(--bg-elevated);
  color: var(--text);
  box-shadow: 0 24px 80px rgba(0, 0, 0, 0.5);
}

.edit-dialog::backdrop {
  background: rgba(3, 8, 18, 0.72);
  backdrop-filter: blur(4px);
}

.edit-form {
  padding: 24px;
}
.dialog-header {
  display: flex;
  align-items: flex-start;
  justify-content: space-between;
  gap: 16px;
}
.dialog-header h2 {
  margin: 0;
  font-size: 19px;
}
.dialog-header p,
.edit-help {
  color: var(--text-dim);
  font-size: 12px;
  margin: 8px 0 0;
}
.point-details {
  margin: 20px 0;
  padding: 14px;
  border: 1px solid var(--border);
  border-radius: 8px;
  background: var(--bg-alt);
}
.point-details > div {
  display: grid;
  grid-template-columns: 64px minmax(0, 1fr);
  gap: 12px;
  margin-bottom: 10px;
}
.point-details > div:last-child {
  margin-bottom: 0;
}
.point-details dt {
  color: var(--text-dim);
}
.point-details dd {
  margin: 0;
  overflow-wrap: anywhere;
}
.value-label {
  display: block;
  margin-bottom: 8px;
  font-weight: 600;
}
.edit-help {
  margin-bottom: 16px;
}
.dialog-actions {
  display: flex;
  justify-content: flex-end;
  gap: 10px;
  padding-top: 18px;
  border-top: 1px solid var(--border);
}
</style>
