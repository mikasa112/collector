<script setup lang="ts">
import { computed, nextTick, onBeforeUnmount, onMounted, ref, watch } from 'vue'
import {
  ApiError,
  isAdmin,
  listDevices,
  listDevicePoints,
  setPoints,
} from '../api'

import type { PointDefinition } from '../api'

import { mayLeave, useEditorGuard } from '../composables/interaction'

interface Word {
  zh: string
  en: string
}

interface Point {
  id: number
  key: string
  name: string
  value?: number | number[]
  words?: Record<string, Word>
  quality?: string
  unit?: string
  kind?: PointDefinition['kind']
  writable?: boolean
}

const devices = ref<string[]>([])
const selectedDev = ref('')
const language = ref<'zh' | 'en'>('zh')
const qualityLabels: Record<string, string> = {
  good: '正常',
  out_of_range: '超量程',
  invalid: '无效',
  no_comm: '通信中断',
}
const points = ref<Point[]>([])
const filter = ref('')
const connected = ref(false)
const devicesLoading = ref(false)
const deviceError = ref('')
const lastUpdate = ref<number | null>(null)
const stale = ref(true)
const initialValue = ref('')

type Category = 'all' | PointDefinition['kind']
const category = ref<Category>('all')
const categories: {
  id: PointDefinition['kind']
  title: string
  subtitle: string
  code: string
}[] = [
  { id: 'yc', title: '遥测', subtitle: '电压、电流等测量值', code: 'YC' },
  { id: 'yx', title: '遥信', subtitle: '设备状态与信号', code: 'YX' },
  { id: 'yk', title: '遥控', subtitle: '开关与动作命令', code: 'YK' },
  { id: 'yt', title: '遥调', subtitle: '参数与目标值设定', code: 'YT' },
]
const catalog = ref<PointDefinition[]>([])
const catalogLoading = ref(false)
const catalogError = ref('')
let catalogRequest = 0
async function loadCatalog() {
  const request = ++catalogRequest
  const dev = selectedDev.value
  catalog.value = []
  catalogError.value = ''
  catalogLoading.value = !!dev
  if (!dev) return
  try {
    const result = await listDevicePoints(dev)
    if (request === catalogRequest) catalog.value = result
  } catch (err) {
    if (request === catalogRequest)
      catalogError.value =
        err instanceof ApiError ? err.message : '分类目录加载失败'
  } finally {
    if (request === catalogRequest) catalogLoading.value = false
  }
}
const allPoints = computed<Point[]>(() => {
  const merged = new Map<number, Point>()
  for (const p of catalog.value)
    merged.set(p.id, {
      ...p,
      name: language.value === 'en' ? p.name_en || p.name : p.name,
      unit: p.unit ?? undefined,
      words: p.words ?? undefined,
    })
  for (const p of points.value) {
    const definition = merged.get(p.id)
    merged.set(p.id, {
      ...definition,
      ...p,
      kind: definition?.kind ?? (p.id === 65535 ? 'yx' : 'other'),
      writable: definition?.writable ?? false,
    })
  }
  return [...merged.values()].sort((a, b) => a.id - b.id)
})
const counts = computed(() => {
  const result = {
    all: allPoints.value.length,
    yc: 0,
    yx: 0,
    yk: 0,
    yt: 0,
    other: 0,
  }
  for (const p of allPoints.value) result[p.kind ?? 'other']++
  return result
})
const abnormalOnly = ref(false)
const favoritesOnly = ref(false)
const view = ref<'table' | 'cards'>('table')
const favorites = ref<string[]>(readFavorites())
function readFavorites(): string[] {
  try {
    const value = JSON.parse(
      localStorage.getItem('collector.monitor.favorites') || '[]',
    )
    return Array.isArray(value)
      ? value.filter((v) => typeof v === 'string')
      : []
  } catch {
    return []
  }
}
function favoriteKey(p: Point) {
  return JSON.stringify([selectedDev.value, p.id, p.key])
}
function isFavorite(p: Point) {
  return favorites.value.includes(favoriteKey(p))
}
function toggleFavorite(p: Point) {
  const key = favoriteKey(p)
  favorites.value = isFavorite(p)
    ? favorites.value.filter((v) => v !== key)
    : [...favorites.value, key]
  try {
    localStorage.setItem(
      'collector.monitor.favorites',
      JSON.stringify(favorites.value),
    )
  } catch {
    /* Storage may be disabled. */
  }
}
function abnormal(p: Point) {
  return p.quality && p.quality !== 'good'
}
const abnormalCount = computed(() => allPoints.value.filter(abnormal).length)
const favoriteCount = computed(() => allPoints.value.filter(isFavorite).length)
const deviceOffline = computed(() =>
  points.value.some((p) => p.id === 65535 && p.value === 1),
)
const canCommand = computed(
  () => connected.value && !stale.value && !deviceOffline.value,
)
function kindName(p: Point) {
  return categories.find((c) => c.id === p.kind)?.title ?? '其他'
}
function qualityText(p: Point) {
  if (p.value === undefined) return p.writable ? '无回读值' : '等待采集'
  return qualityLabels[p.quality ?? 'good'] ?? p.quality
}
function resetFilters() {
  filter.value = ''
  abnormalOnly.value = false
  favoritesOnly.value = false
}

let socket: WebSocket | null = null
let reconnectTimer: ReturnType<typeof setTimeout> | null = null

function wsUrl(dev: string): string {
  const protocol = location.protocol === 'https:' ? 'wss:' : 'ws:'
  return `${protocol}//${location.host}/v1/ws/data?dev=${encodeURIComponent(dev)}&lang=${language.value}`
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
    if (!devices.value.includes(selectedDev.value))
      selectedDev.value = devices.value[0] ?? ''
  } catch (err) {
    deviceError.value =
      err instanceof ApiError ? err.message : '设备列表加载失败，请重试'
  } finally {
    devicesLoading.value = false
  }
}

watch([selectedDev, language], ([dev]) => {
  cancelEdit()
  points.value = []
  lastUpdate.value = null
  stale.value = true
  message.value = null
  connect(dev)
})
watch(selectedDev, loadCatalog)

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
    .map(([value, w]) => ({ value, label: `${w[language.value]}(${value})` }))
}

async function startEdit(p: Point) {
  if (saving.value || !canCommand.value || !isAdmin() || !p.writable) return
  editingPoint.value = {
    ...p,
    value: Array.isArray(p.value) ? [...p.value] : p.value,
  }
  editError.value = ''
  editValue.value = Array.isArray(p.value)
    ? p.value.join(', ')
    : p.value === undefined
      ? ''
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
  if (!p || saving.value || !isAdmin() || !p.writable) return false
  if (!canCommand.value) {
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
onBeforeUnmount(() => {
  catalogRequest++
  closeSocket()
})

const filteredPoints = computed(() => {
  const keyword = filter.value.trim().toLowerCase()
  return allPoints.value.filter(
    (p) =>
      (category.value === 'all' || p.kind === category.value) &&
      (!abnormalOnly.value || abnormal(p)) &&
      (!favoritesOnly.value || isFavorite(p)) &&
      (!keyword ||
        `${p.id} ${p.key} ${p.name}`.toLowerCase().includes(keyword)),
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
watch(
  [filter, selectedDev, pageSize, category, abnormalOnly, favoritesOnly],
  () => {
    page.value = 1
  },
)
watch(pageCount, (count) => {
  page.value = Math.min(page.value, count)
})

function displayValue(point: Point): string {
  if (point.value === undefined) return '—'
  if (Array.isArray(point.value)) {
    return `[${point.value.join(', ')}]`
  }
  const word = point.words?.[String(point.value)]
  if (word) {
    return `${word[language.value]}(${point.value})`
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
  <div class="page monitor-page">
    <header class="monitor-header">
      <div>
        <span class="eyebrow">LIVE TELEMETRY</span>
        <h1>点位监控</h1>
        <p class="subtitle">按四遥查看数据与操作，快速找到需要关注的点位。</p>
      </div>
      <span class="status" :class="{ ok: connected && !stale }">{{
        connected ? (stale ? '等待数据' : '实时订阅中') : '未连接 / 重连中'
      }}</span>
    </header>
    <section class="device-bar" aria-label="设备与连接">
      <label
        >当前设备<select
          aria-label="选择设备"
          v-model="selectedDev"
          :disabled="devicesLoading || saving"
        >
          <option v-if="!devices.length" value="" disabled>
            {{ devicesLoading ? '加载中…' : '暂无设备' }}
          </option>
          <option v-for="dev in devices" :key="dev" :value="dev">
            {{ dev }}
          </option>
        </select></label
      >
      <label
        >点位语言<select v-model="language" :disabled="saving">
          <option value="zh">中文</option>
          <option value="en">English</option>
        </select></label
      >
      <div class="stream-info">
        <span>{{ counts.all }} 个点位 · {{ abnormalCount }} 个质量异常</span
        ><small
          >{{
            lastUpdate
              ? `最近数据更新 ${new Date(lastUpdate).toLocaleTimeString()}`
              : '等待首帧数据'
          }}{{ stale && lastUpdate ? ' · 当前为断线前数据' : '' }}</small
        >
      </div>
      <button class="btn" :disabled="devicesLoading" @click="loadDevices">
        刷新设备
      </button>
    </section>
    <p v-if="deviceError" class="msg err" role="alert">{{ deviceError }}</p>
    <p v-if="catalogError" class="msg err" role="alert">
      {{ catalogError }}，未分类数据仍可查看。<button
        class="btn"
        @click="loadCatalog"
      >
        重试分类
      </button>
    </p>
    <p v-if="deviceOffline" class="msg err" role="status">
      设备报告通信中断，暂不可下发命令。
    </p>
    <nav class="remote-categories" aria-label="四遥分类">
      <button
        v-for="item in categories"
        :key="item.id"
        :class="['category-card', item.id, { selected: category === item.id }]"
        :aria-pressed="category === item.id"
        @click="category = item.id"
      >
        <span class="category-top"
          ><span class="category-code">{{ item.code }}</span
          ><strong>{{ counts[item.id] }}</strong></span
        >
        <span class="category-title"
          >{{ item.title
          }}<span v-if="category === item.id" aria-hidden="true">↗</span></span
        ><small>{{ item.subtitle }}</small>
      </button>
    </nav>
    <section class="monitor-workspace" aria-label="点位数据">
      <div class="monitor-tools">
        <div class="scope-buttons">
          <button
            class="btn"
            :class="{ active: category === 'all' }"
            :aria-pressed="category === 'all'"
            @click="category = 'all'"
          >
            全部 {{ counts.all }}
          </button>
          <button
            class="btn"
            :class="{ active: category === 'other' }"
            :aria-pressed="category === 'other'"
            @click="category = 'other'"
          >
            其他 {{ counts.other }}
          </button>
        </div>
        <input
          class="point-search"
          aria-label="搜索点位"
          v-model="filter"
          type="search"
          placeholder="搜索名称、Key 或 ID"
        />
        <label class="filter-check"
          ><input type="checkbox" v-model="favoritesOnly" />常用
          {{ favoriteCount }}</label
        >
        <label class="filter-check"
          ><input type="checkbox" v-model="abnormalOnly" />仅质量异常</label
        >
        <div class="scope-buttons" aria-label="展示方式">
          <button
            class="btn"
            :class="{ active: view === 'table' }"
            :aria-pressed="view === 'table'"
            @click="view = 'table'"
          >
            列表
          </button>
          <button
            class="btn"
            :class="{ active: view === 'cards' }"
            :aria-pressed="view === 'cards'"
            @click="view = 'cards'"
          >
            卡片
          </button>
        </div>
      </div>
      <div class="view-caption">
        <span
          >{{
            category === 'all'
              ? '全部点位'
              : category === 'other'
                ? '其他 / 未分类'
                : categories.find((c) => c.id === category)?.title
          }}<b>{{ filteredPoints.length }}</b></span
        ><small>{{
          catalogLoading
            ? '分类目录加载中…'
            : category === 'other'
              ? '未声明四遥类型的点位保留在此；站级命令可在站级控制或批量下发中操作。'
              : category === 'yk' || category === 'yt'
                ? '下发前确认目标设备与数值；无回读值的命令点也会显示。'
                : '分类来自运行时点表；点击星标收藏常用点位。'
        }}</small>
      </div>
      <div v-if="view === 'table'" class="table-wrap">
        <table>
          <thead>
            <tr>
              <th class="favorite-col">常用</th>
              <th>点位名称</th>
              <th>Key / ID</th>
              <th>类型</th>
              <th>当前值</th>
              <th>数据质量</th>
              <th v-if="isAdmin()" class="ops">操作</th>
            </tr>
          </thead>
          <tbody>
            <tr
              v-for="p in pagedPoints"
              :key="p.id"
              :class="{ 'abnormal-row': abnormal(p) }"
            >
              <td>
                <button
                  class="star-btn"
                  :class="{ starred: isFavorite(p) }"
                  :aria-label="`${isFavorite(p) ? '取消收藏' : '收藏'} ${p.name || p.key}`"
                  :aria-pressed="isFavorite(p)"
                  @click="toggleFavorite(p)"
                >
                  {{ isFavorite(p) ? '★' : '☆' }}
                </button>
              </td>
              <td class="point-name">{{ p.name || '未命名点位' }}</td>
              <td>
                <span class="point-key mono">{{ p.key }}</span
                ><small class="point-id">#{{ p.id }}</small>
              </td>
              <td>
                <span :class="['kind-tag', p.kind]">{{ kindName(p) }}</span>
              </td>
              <td class="val">
                <span :class="{ 'signal-value': p.kind === 'yx' }">{{
                  displayValue(p)
                }}</span
                ><span class="unit">{{ displayUnit(p) }}</span>
              </td>
              <td>
                <span
                  class="badge"
                  :class="
                    abnormal(p) ? 'alarm' : p.value === undefined ? '' : 'info'
                  "
                  >{{ qualityText(p) }}</span
                >
              </td>
              <td v-if="isAdmin()" class="ops">
                <button
                  v-if="p.writable"
                  class="btn"
                  :disabled="saving || !canCommand"
                  @click="startEdit(p)"
                >
                  {{ p.kind === 'yk' ? '执行' : '设定' }}</button
                ><span v-else class="readonly-label">只读</span>
              </td>
            </tr>
          </tbody>
        </table>
      </div>
      <div v-else class="point-cards">
        <article
          v-for="p in pagedPoints"
          :key="p.id"
          class="point-card"
          :class="{ 'abnormal-card': abnormal(p) }"
        >
          <div class="point-card-head">
            <span :class="['kind-tag', p.kind]">{{ kindName(p) }}</span
            ><button
              class="star-btn"
              :class="{ starred: isFavorite(p) }"
              :aria-label="`${isFavorite(p) ? '取消收藏' : '收藏'} ${p.name || p.key}`"
              :aria-pressed="isFavorite(p)"
              @click="toggleFavorite(p)"
            >
              {{ isFavorite(p) ? '★' : '☆' }}
            </button>
          </div>
          <h3>{{ p.name || p.key }}</h3>
          <span class="point-key mono">{{ p.key }} · #{{ p.id }}</span>
          <div class="card-value">
            {{ displayValue(p) }}<span class="unit">{{ displayUnit(p) }}</span>
          </div>
          <div class="point-card-foot">
            <span
              class="badge"
              :class="
                abnormal(p) ? 'alarm' : p.value === undefined ? '' : 'info'
              "
              >{{ qualityText(p) }}</span
            ><button
              v-if="isAdmin() && p.writable"
              class="btn"
              :disabled="saving || !canCommand"
              @click="startEdit(p)"
            >
              {{ p.kind === 'yk' ? '执行' : '设定' }}
            </button>
          </div>
        </article>
      </div>
      <div v-if="!filteredPoints.length" class="monitor-empty">
        <strong>{{
          filter || favoritesOnly || abnormalOnly
            ? '没有符合条件的点位'
            : catalogLoading || (selectedDev && !lastUpdate)
              ? '正在加载点位…'
              : '此分类暂无点位'
        }}</strong>
        <p>
          {{
            favoritesOnly
              ? '点击点位旁的星标，即可加入常用。'
              : '可切换四遥分类、选择其他设备或调整筛选条件。'
          }}
        </p>
        <button
          v-if="filter || favoritesOnly || abnormalOnly"
          class="btn"
          @click="resetFilters"
        >
          清除筛选
        </button>
      </div>
      <nav class="pagination" aria-label="点位分页">
        <span>共 {{ filteredPoints.length }} 条</span
        ><select v-model.number="pageSize" aria-label="每页条数">
          <option :value="25">25 条 / 页</option>
          <option :value="50">50 条 / 页</option>
          <option :value="100">100 条 / 页</option></select
        ><button class="btn" :disabled="page <= 1" @click="page--">
          上一页</button
        ><span>{{ page }} / {{ pageCount }}</span
        ><button class="btn" :disabled="page >= pageCount" @click="page++">
          下一页
        </button>
      </nav>
    </section>
    <p v-if="message" class="msg" :class="message.type" role="status">
      {{ message.text }}
    </p>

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
            <h2 id="edit-title">
              {{ editingPoint.kind === 'yk' ? '遥控执行' : '遥调设定' }}
            </h2>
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
            <dt>当前采集值</dt>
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
            {{ editValue || '请选择下发值' }}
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
        <p class="edit-help">
          命令被接受不代表设备已执行，请核对设备状态或对应回读点。
        </p>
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
.monitor-page {
  max-width: 1440px;
  margin: 0 auto;
}
.monitor-header {
  display: flex;
  align-items: center;
  justify-content: space-between;
  gap: 16px;
  margin-bottom: 24px;
}
.eyebrow {
  color: var(--accent);
  font-size: 11px;
  letter-spacing: 0.18em;
}
h1 {
  margin: 4px 0;
  font-size: 26px;
}
.subtitle {
  color: var(--text-dim);
  margin: 4px 0 0;
  font-size: 13px;
}
.status {
  flex-shrink: 0;
  color: var(--warn);
  font-size: 12px;
  border: 1px solid currentColor;
  border-radius: 20px;
  padding: 4px 12px;
}
.status.ok {
  color: var(--ok);
}
.status::before {
  content: '';
  display: inline-block;
  width: 6px;
  height: 6px;
  margin-right: 7px;
  border-radius: 50%;
  background: currentColor;
}
.device-bar {
  display: flex;
  align-items: center;
  flex-wrap: wrap;
  gap: 18px;
  padding: 18px;
  border: 1px solid var(--border);
  border-radius: 10px;
  background: var(--bg-alt);
  margin-bottom: 18px;
}
.device-bar label {
  display: grid;
  gap: 6px;
  color: var(--text-dim);
  font-size: 12px;
}
.device-bar select {
  min-width: 140px;
}
.stream-info {
  display: grid;
  gap: 5px;
  margin-left: auto;
  font-size: 13px;
}
.stream-info small {
  color: var(--text-dim);
}
.remote-categories {
  display: grid;
  grid-template-columns: repeat(4, minmax(0, 1fr));
  gap: 14px;
  margin-bottom: 22px;
}
.category-card {
  text-align: left;
  color: var(--text);
  background: linear-gradient(135deg, var(--bg-alt), var(--bg));
  border: 1px solid var(--border);
  border-radius: 10px;
  padding: 16px 20px;
  transition:
    border-color 0.15s,
    background 0.15s;
}
.category-card.yc {
  --category-color: #38d5c5;
}
.category-card.yx {
  --category-color: #86afff;
}
.category-card.yk {
  --category-color: #e6b775;
}
.category-card.yt {
  --category-color: #bb9eff;
}
.category-card:hover,
.category-card.selected {
  border-color: var(--category-color);
  background: var(--bg-elevated);
}
.category-card.selected {
  box-shadow: inset 0 3px var(--category-color);
}
.category-top,
.category-title {
  display: flex;
  justify-content: space-between;
  align-items: center;
}
.category-code {
  color: var(--category-color);
  font:
    12px ui-monospace,
    monospace;
  letter-spacing: 0.1em;
}
.category-top strong {
  font-size: 26px;
  font-weight: 600;
  font-variant-numeric: tabular-nums;
}
.category-title {
  font-size: 16px;
  font-weight: 600;
  margin: 12px 0 3px;
}
.category-card small {
  color: var(--text-dim);
  font-size: 12px;
}
.monitor-workspace {
  border: 1px solid var(--border);
  border-radius: 12px;
  overflow: hidden;
  background: var(--bg-alt);
}
.monitor-tools {
  display: flex;
  flex-wrap: wrap;
  align-items: center;
  gap: 14px;
  padding: 18px;
}
.scope-buttons {
  display: flex;
  gap: 5px;
}
.scope-buttons .active {
  background: var(--accent-dim);
  color: var(--accent);
  border-color: var(--accent);
}
.point-search {
  flex: 1;
  min-width: 190px;
}
.filter-check {
  display: flex;
  align-items: center;
  gap: 6px;
  white-space: nowrap;
  font-size: 12px;
  color: var(--text-dim);
}
.filter-check input {
  width: 14px;
  height: 14px;
  padding: 0;
  margin: 0;
}
.view-caption {
  display: flex;
  flex-wrap: wrap;
  justify-content: space-between;
  align-items: center;
  gap: 8px;
  padding: 0 18px 16px;
  font-size: 13px;
}
.view-caption b {
  margin-left: 8px;
  color: var(--text-dim);
  font-size: 12px;
}
.view-caption small {
  color: var(--text-dim);
}
.table-wrap {
  overflow: auto;
  max-height: 65vh;
}
table {
  width: 100%;
  border-collapse: collapse;
  font-size: 13px;
}
th,
td {
  padding: 12px 16px;
  text-align: left;
  border-bottom: 1px solid var(--border);
}
th {
  background: var(--bg-elevated);
  position: sticky;
  top: 0;
  z-index: 1;
  white-space: nowrap;
  color: var(--text-dim);
  font-size: 11px;
  font-weight: 500;
}
tbody tr:hover {
  background: var(--accent-dim);
}
.abnormal-row td:first-child {
  box-shadow: inset 2px 0 var(--warn);
}
.favorite-col {
  width: 42px;
}
.star-btn {
  background: none;
  border: 0;
  color: var(--text-dim);
  font-size: 21px;
  line-height: 1;
  padding: 7px;
  border-radius: 5px;
}
.star-btn.starred {
  color: #e6b775;
}
.point-name {
  min-width: 110px;
  font-weight: 500;
}
.point-key {
  display: block;
  font-size: 12px;
  overflow-wrap: anywhere;
}
.point-id {
  display: block;
  color: var(--text-dim);
  font-size: 10px;
  margin-top: 4px;
}
.kind-tag {
  display: inline-block;
  color: var(--text-dim);
  font-size: 11px;
  white-space: nowrap;
}
.kind-tag.yc {
  color: #38d5c5;
}
.kind-tag.yx {
  color: #86afff;
}
.kind-tag.yk {
  color: #e6b775;
}
.kind-tag.yt {
  color: #bb9eff;
}
.signal-value {
  color: #b4ceff;
}
.readonly-label {
  color: var(--text-dim);
  font-size: 11px;
}
.pagination {
  padding: 14px 18px;
  margin: 0;
}
.point-cards {
  display: grid;
  grid-template-columns: repeat(auto-fill, minmax(230px, 1fr));
  gap: 14px;
  padding: 0 18px 18px;
}
.point-card {
  min-width: 0;
  padding: 16px;
  border: 1px solid var(--border);
  border-radius: 8px;
  background: var(--bg);
}
.point-card.abnormal-card {
  border-color: var(--warn);
}
.point-card-head,
.point-card-foot {
  display: flex;
  align-items: center;
  justify-content: space-between;
  gap: 8px;
}
.point-card h3 {
  font-size: 14px;
  margin: 8px 0 4px;
  overflow-wrap: anywhere;
}
.card-value {
  font-size: 24px;
  font-variant-numeric: tabular-nums;
  padding: 20px 0;
  overflow-wrap: anywhere;
}
.monitor-empty {
  text-align: center;
  color: var(--text-dim);
  padding: 44px 18px;
  font-size: 13px;
}
.monitor-empty strong {
  color: var(--text);
  font-size: 16px;
}
@media (max-width: 800px) {
  .remote-categories {
    grid-template-columns: repeat(2, minmax(0, 1fr));
    gap: 10px;
  }
  .monitor-header {
    align-items: flex-start;
    flex-direction: column;
    gap: 10px;
  }
  .category-card {
    padding: 12px 14px;
  }
  .stream-info {
    margin-left: 0;
    flex: 1 1 100%;
  }
  .point-search {
    flex-basis: 100%;
    order: -1;
  }
  .device-bar {
    gap: 12px;
  }
  .device-bar label {
    flex: 1;
  }
  .device-bar select {
    min-width: 0;
    width: 100%;
  }
  .monitor-tools {
    gap: 12px;
  }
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
