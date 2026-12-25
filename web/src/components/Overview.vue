<script setup lang="ts">
import { computed, onBeforeUnmount, onMounted, ref } from 'vue'
import NavIcon from './NavIcon.vue'
import {
  getControlStatus,
  listDevices,
  listEvents,
  type ControlStatus,
  type ControlEvent,
} from '../api'
const emit = defineEmits<{ navigate: [page: string] }>()
const status = ref<ControlStatus | null>(null),
  devices = ref<string[] | null>(null),
  events = ref<ControlEvent[]>([])
const loading = ref(false),
  errors = ref<string[]>([]),
  updated = ref('')
const online = computed(
  () => status.value?.units.filter((u) => u.health === 0).length ?? 0,
)
const stateNames = ['已停机', '启动中', '运行中', '停机中', '故障']
const levelNames = { info: '信息', warn: '警告', alarm: '告警' }
async function refresh() {
  if (loading.value) return
  loading.value = true
  errors.value = []
  const results = await Promise.allSettled([
    getControlStatus(),
    listDevices(),
    listEvents({ limit: 5 }),
  ])
  const [s, d, e] = results
  status.value = s.status === 'fulfilled' ? s.value : null
  devices.value = d.status === 'fulfilled' ? d.value : null
  events.value = e.status === 'fulfilled' ? e.value.data : []
  results.forEach((r, i) => {
    if (r.status === 'rejected')
      errors.value.push(
        `${['站点状态', '设备列表', '最近事件'][i]}：${r.reason instanceof Error ? r.reason.message : '读取失败'}`,
      )
  })
  updated.value = new Date().toLocaleTimeString()
  loading.value = false
}
const runTone = computed(() => {
  const s = status.value
  if (!s) return ''
  if (s.protect_latched || s.estop_active || s.run_state === 4) return 'bad'
  if (s.run_state === 2) return 'good'
  return 'warn'
})
/** 有功功率相对额定值的占比，用于进度条；充电为负。 */
const pRatio = computed(() => {
  const s = status.value
  if (!s?.rated_p_kw || s.station_p == null) return 0
  return Math.max(-1, Math.min(1, s.station_p / s.rated_p_kw))
})
const functions = computed(() => {
  const s = status.value
  if (!s) return []
  return [
    { label: '防逆流', on: s.antireflux_enable },
    { label: '一次调频', on: s.pfr_enable },
    { label: 'AGC', on: s.agc_enable },
    { label: 'AVC', on: s.avc_enable },
    { label: '自动待机', on: s.standby_enable },
  ]
})
const unitStats = computed(() => {
  const units = status.value?.units ?? []
  const count = (h: number) => units.filter((u) => u.health === h).length
  return [
    { label: '在线', value: count(0), tone: 'good' },
    { label: '离线', value: count(1), tone: 'muted' },
    { label: '故障', value: count(2), tone: 'bad' },
    { label: '未绑定', value: count(3), tone: 'muted' },
  ]
})
const fmt = (v: number | null | undefined, digits = 1) =>
  v == null ? '—' : v.toFixed(digits)
const shortcuts = [
  { id: 'monitor', icon: 'monitor', title: '点位监控', desc: '设备与实时点位' },
  { id: 'control', icon: 'status', title: '站级控制', desc: '模式、启停与给定' },
  { id: 'curves', icon: 'curves', title: '计划曲线', desc: '按日功率计划' },
  { id: 'alarms', icon: 'alarms', title: '告警历史', desc: '设备告警记录' },
]
let timer: ReturnType<typeof setInterval> | undefined
onMounted(() => {
  refresh()
  timer = setInterval(() => {
    if (document.visibilityState === 'visible') refresh()
  }, 10000)
})
onBeforeUnmount(() => clearInterval(timer))
</script>
<template>
  <div class="overview">
    <div class="overview-toolbar">
      <span class="live-dot" :class="{ on: status?.ready }"></span>
      <span class="muted">{{
        updated ? `每 10 秒自动刷新 · 最近 ${updated}` : '正在连接站点…'
      }}</span>
      <button
        class="btn btn-ghost"
        :disabled="loading"
        title="立即刷新"
        @click="refresh"
      >
        <NavIcon name="refresh" :size="15" :class="{ spinning: loading }" />
        刷新
      </button>
    </div>
    <div v-if="errors.length" class="error-banner" role="alert">
      <strong>部分数据暂不可用</strong>
      <div v-for="error in errors" :key="error">{{ error }}</div>
    </div>

    <section class="metric-grid" aria-label="站点关键指标">
      <article class="metric-card">
        <div class="metric-label">
          站点有功功率<NavIcon name="power" :size="18" />
        </div>
        <div class="metric-value">
          {{ fmt(status?.station_p) }}<small>kW</small>
        </div>
        <div class="meter bipolar" aria-hidden="true">
          <span
            :class="pRatio < 0 ? 'charge' : 'discharge'"
            :style="{
              width: `${Math.abs(pRatio) * 50}%`,
              [pRatio < 0 ? 'right' : 'left']: '50%',
            }"
          ></span>
        </div>
        <div class="metric-foot">
          <span>目标 {{ fmt(status?.target_p) }} kW</span
          ><span>额定 {{ status?.rated_p_kw ?? '—' }} kW</span>
        </div>
      </article>
      <article class="metric-card">
        <div class="metric-label">
          储能荷电状态<NavIcon name="battery" :size="18" />
        </div>
        <div class="metric-value">{{ fmt(status?.soc) }}<small>%</small></div>
        <div class="meter" aria-hidden="true">
          <span :style="{ width: `${status?.soc ?? 0}%` }"></span>
          <i
            v-if="status"
            class="limit"
            :style="{ left: `${status.soc_min}%` }"
          ></i
          ><i
            v-if="status"
            class="limit"
            :style="{ left: `${status.soc_max}%` }"
          ></i>
        </div>
        <div class="metric-foot">
          <span>下限 {{ status?.soc_min ?? '—' }}%</span
          ><span>上限 {{ status?.soc_max ?? '—' }}%</span>
        </div>
      </article>
      <article class="metric-card">
        <div class="metric-label">
          站点无功功率<NavIcon name="monitor" :size="18" />
        </div>
        <div class="metric-value">
          {{ fmt(status?.station_q) }}<small>kvar</small>
        </div>
        <div class="metric-foot">
          <span>目标 {{ fmt(status?.target_q) }} kvar</span>
        </div>
      </article>
      <article class="metric-card">
        <div class="metric-label">
          控制单元<NavIcon name="units" :size="18" />
        </div>
        <div class="metric-value">
          {{ status ? online : '—'
          }}<small>/ {{ status?.units.length ?? '—' }} 在线</small>
        </div>
        <div class="metric-foot">
          <span>采集设备 {{ devices?.length ?? '—' }} 台</span>
        </div>
      </article>
    </section>

    <div class="overview-grid">
      <section class="surface">
        <div class="section-heading">
          <h2>站点运行状态</h2>
          <span class="state-pill" :class="runTone">{{
            status ? (stateNames[status.run_state] ?? '未知') : '等待数据'
          }}</span>
        </div>
        <dl class="kv-grid">
          <div>
            <dt>控制模式</dt>
            <dd>
              {{ status ? (status.mode === 1 ? '自动调度' : '手动控制') : '—' }}
            </dd>
          </div>
          <div>
            <dt>控制权限</dt>
            <dd>{{ status ? (status.authority === 1 ? '远程' : '就地') : '—' }}</dd>
          </div>
          <div>
            <dt>并离网</dt>
            <dd>
              {{
                status?.off_grid == null ? '—' : status.off_grid ? '离网' : '并网'
              }}
            </dd>
          </div>
          <div>
            <dt>保护状态</dt>
            <dd :class="{ danger: status?.protect_latched || status?.estop_active }">
              {{
                !status
                  ? '—'
                  : status.estop_active
                    ? '急停中'
                    : status.protect_latched
                      ? '保护已锁存'
                      : '正常'
              }}
            </dd>
          </div>
          <div>
            <dt>配置版本</dt>
            <dd class="mono">{{ status?.config_version ?? '—' }}</dd>
          </div>
          <div>
            <dt>控制服务</dt>
            <dd :class="{ danger: status && !status.ready }">
              {{ status ? (status.ready ? '就绪' : '未就绪') : '—' }}
            </dd>
          </div>
        </dl>
        <div v-if="functions.length" class="chip-row" aria-label="功能投退">
          <span
            v-for="f in functions"
            :key="f.label"
            class="chip"
            :class="{ on: f.on }"
            >{{ f.label }}<small>{{ f.on ? '投入' : '退出' }}</small></span
          >
        </div>
        <div class="section-bottom">
          <div class="unit-stats">
            <span v-for="u in unitStats" :key="u.label" :class="u.tone"
              ><b>{{ status ? u.value : '—' }}</b>{{ u.label }}</span
            >
          </div>
          <button class="btn" @click="emit('navigate', 'control')">
            进入站级控制
          </button>
        </div>
      </section>
      <section class="surface">
        <div class="section-heading">
          <h2>快捷入口</h2>
        </div>
        <div class="quick-grid">
          <button
            v-for="q in shortcuts"
            :key="q.id"
            @click="emit('navigate', q.id)"
          >
            <NavIcon :name="q.icon" :size="20" /><strong>{{ q.title }}</strong
            ><small>{{ q.desc }}</small>
          </button>
        </div>
      </section>
    </div>

    <section class="surface recent-events">
      <div class="section-heading">
        <h2>最近事件</h2>
        <button class="btn btn-ghost" @click="emit('navigate', 'events')">
          查看全部<NavIcon name="chevron" :size="14" />
        </button>
      </div>
      <ul v-if="events.length" class="event-list">
        <li v-for="event in events" :key="event.id">
          <span class="event-level" :class="event.level">{{
            levelNames[event.level]
          }}</span>
          <span class="event-msg">{{ event.message }}</span>
          <time class="mono">{{ event.at }}</time>
        </li>
      </ul>
      <p v-else class="empty-state">
        {{
          loading
            ? '正在读取事件…'
            : errors.some((e) => e.startsWith('最近事件'))
              ? '事件数据暂不可用'
              : '暂无运行事件'
        }}
      </p>
    </section>
  </div>
</template>

<style scoped>
.overview-toolbar {
  display: flex;
  align-items: center;
  gap: 10px;
  margin-bottom: 16px;
  font-size: 12px;
}
.overview-toolbar .btn {
  margin-left: auto;
}
.live-dot {
  width: 8px;
  height: 8px;
  border-radius: 50%;
  background: #536780;
}
.live-dot.on {
  background: var(--ok);
  box-shadow: 0 0 0 4px var(--ok-glow);
}
.spinning {
  animation: spin 0.8s linear infinite;
}
.metric-label {
  color: var(--text-dim);
}
.metric-label :deep(svg) {
  color: var(--accent);
}
.metric-foot {
  display: flex;
  justify-content: space-between;
  gap: 8px;
}
.meter {
  position: relative;
  height: 6px;
  margin: 4px 0 10px;
  border-radius: 3px;
  background: #ffffff0d;
}
.meter > span {
  position: absolute;
  left: 0;
  top: 0;
  bottom: 0;
  border-radius: 3px;
  background: var(--accent);
  transition: width 0.4s ease;
}
.meter.bipolar:before {
  content: '';
  position: absolute;
  left: 50%;
  top: -3px;
  bottom: -3px;
  width: 1px;
  background: #536780;
}
.meter > span.charge {
  left: auto;
  background: #6fa8ff;
}
.meter .limit {
  position: absolute;
  top: -3px;
  bottom: -3px;
  width: 2px;
  margin-left: -1px;
  border-radius: 1px;
  background: #f3c66f;
}
.state-pill {
  display: inline-flex;
  align-items: center;
  gap: 6px;
  padding: 3px 10px;
  border-radius: 999px;
  font-size: 12px;
  color: var(--text-dim);
  background: #ffffff0a;
}
.state-pill:before {
  content: '';
  width: 6px;
  height: 6px;
  border-radius: 50%;
  background: currentColor;
}
.state-pill.good {
  color: var(--ok);
  background: var(--ok-glow);
}
.state-pill.warn {
  color: #f3c66f;
  background: #f3c66f1a;
}
.state-pill.bad {
  color: var(--warn);
  background: var(--warn-glow);
}
.kv-grid {
  display: grid;
  grid-template-columns: repeat(3, minmax(0, 1fr));
  gap: 1px;
  margin: 0 0 18px;
  border: 1px solid var(--border);
  border-radius: 8px;
  overflow: hidden;
  background: var(--border);
}
.kv-grid > div {
  padding: 12px 14px;
  background: var(--bg-alt);
}
.kv-grid dt {
  color: var(--text-dim);
  font-size: 12px;
  margin-bottom: 4px;
}
.kv-grid dd {
  margin: 0;
  font-size: 14px;
  font-weight: 500;
}
.chip-row {
  display: flex;
  flex-wrap: wrap;
  gap: 8px;
  margin-bottom: 18px;
}
.chip {
  display: inline-flex;
  align-items: center;
  gap: 6px;
  padding: 4px 10px;
  border: 1px solid var(--border);
  border-radius: 999px;
  font-size: 12px;
  color: var(--text-dim);
}
.chip small {
  font-size: 11px;
  opacity: 0.8;
}
.chip.on {
  color: var(--accent);
  border-color: #38d5c540;
  background: var(--accent-dim);
}
.unit-stats {
  display: flex;
  flex-wrap: wrap;
  gap: 16px;
  color: var(--text-dim);
}
.unit-stats b {
  margin-right: 4px;
  font-size: 15px;
  font-variant-numeric: tabular-nums;
  color: var(--text);
}
.unit-stats .good b {
  color: var(--ok);
}
.unit-stats .bad b {
  color: var(--warn);
}
.quick-grid button :deep(svg) {
  color: var(--accent);
  margin-bottom: 10px;
}
.event-list {
  list-style: none;
  margin: 0;
  padding: 0;
}
.event-list li {
  display: flex;
  align-items: center;
  gap: 12px;
  padding: 11px 4px;
  border-bottom: 1px solid var(--border);
  font-size: 14px;
}
.event-list li:last-child {
  border-bottom: 0;
}
.event-level {
  flex-shrink: 0;
  width: 44px;
  padding: 2px 0;
  border-radius: 5px;
  font-size: 12px;
  text-align: center;
  color: var(--text-dim);
  background: #ffffff0a;
}
.event-level.warn {
  color: #f3c66f;
  background: #f3c66f14;
}
.event-level.alarm {
  color: var(--warn);
  background: var(--warn-glow);
}
.event-msg {
  flex: 1;
  min-width: 0;
  overflow: hidden;
  text-overflow: ellipsis;
  white-space: nowrap;
}
.event-list time {
  flex-shrink: 0;
  color: var(--text-dim);
  font-size: 12px;
}
@media (max-width: 700px) {
  .kv-grid {
    grid-template-columns: repeat(2, minmax(0, 1fr));
  }
  .event-list li {
    flex-wrap: wrap;
    gap: 6px 10px;
  }
  .event-msg {
    white-space: normal;
    flex-basis: calc(100% - 60px);
  }
  .event-list time {
    width: 100%;
    padding-left: 54px;
  }
}
</style>
