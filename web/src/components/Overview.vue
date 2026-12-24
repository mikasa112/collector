<script setup lang="ts">
import { computed, onMounted, ref } from 'vue'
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
onMounted(refresh)
</script>
<template>
  <div class="overview-toolbar">
    <span class="muted">{{
      updated ? `最近请求 ${updated}` : '正在连接站点…'
    }}</span
    ><button class="btn" :disabled="loading" @click="refresh">
      {{ loading ? '刷新中…' : '刷新数据' }}
    </button>
  </div>
  <div v-if="errors.length" class="error-banner" role="alert">
    <strong>部分数据暂不可用</strong>
    <div v-for="error in errors" :key="error">{{ error }}</div>
  </div>
  <section class="metric-grid" aria-label="站点关键指标">
    <article class="metric-card">
      <div class="metric-label">采集设备 <span>◇</span></div>
      <div class="metric-value">
        {{ devices?.length ?? '—' }}<small>台</small>
      </div>
      <div class="metric-foot">已配置的数据采集终端</div>
    </article>
    <article class="metric-card">
      <div class="metric-label">站点有功功率 <span>ϟ</span></div>
      <div class="metric-value">
        {{ status?.station_p?.toFixed(1) ?? '—' }}<small>kW</small>
      </div>
      <div class="metric-foot">
        目标 {{ status?.target_p?.toFixed(1) ?? '—' }} kW
      </div>
    </article>
    <article class="metric-card">
      <div class="metric-label">储能荷电状态 <span>▱</span></div>
      <div class="metric-value">
        {{ status?.soc?.toFixed(1) ?? '—' }}<small>%</small>
      </div>
      <div class="metric-foot">站点当前 SOC</div>
    </article>
    <article class="metric-card">
      <div class="metric-label">控制单元 <span>▦</span></div>
      <div class="metric-value">
        {{ status ? online : '—'
        }}<small>/ {{ status?.units.length ?? '—' }}</small>
      </div>
      <div class="metric-foot">在线单元 / 全部单元</div>
    </article>
  </section>
  <div class="overview-grid">
    <section class="surface station-card">
      <div class="section-heading">
        <h2>站点运行状态</h2>
        <span class="badge">{{
          status ? (stateNames[status.run_state] ?? '未知') : '等待数据'
        }}</span>
      </div>
      <div class="station-visual">
        <div class="station-ring">
          <span>{{ status?.soc?.toFixed(0) ?? '—' }}<small>% SOC</small></span>
        </div>
        <div class="station-details">
          <div>
            <span>控制模式</span
            ><strong>{{
              status ? (status.mode === 1 ? '自动调度' : '手动控制') : '—'
            }}</strong>
          </div>
          <div>
            <span>控制权限</span
            ><strong>{{
              status ? (status.authority === 1 ? '远程' : '就地') : '—'
            }}</strong>
          </div>
          <div>
            <span>无功功率</span
            ><strong>{{ status?.station_q?.toFixed(1) ?? '—' }} kvar</strong>
          </div>
          <div>
            <span>保护状态</span
            ><strong :class="{ danger: status?.protect_latched }">{{
              status ? (status.protect_latched ? '保护已锁定' : '未锁定') : '—'
            }}</strong>
          </div>
        </div>
      </div>
      <div class="section-bottom">
        <span class="muted">{{
          status?.ready ? '控制服务就绪' : '控制服务未就绪或状态未知'
        }}</span
        ><button class="btn" @click="emit('navigate', 'control')">
          进入站级控制
        </button>
      </div>
    </section>
    <section class="surface">
      <div class="section-heading">
        <h2>快捷操作</h2>
        <span class="muted">工作空间</span>
      </div>
      <div class="quick-grid">
        <button @click="emit('navigate', 'monitor')">
          <span>⌁</span><strong>实时监控</strong
          ><small>查看设备与点位</small></button
        ><button @click="emit('navigate', 'fields')">
          <span>⇄</span><strong>字段映射</strong
          ><small>配置数据绑定</small></button
        ><button @click="emit('navigate', 'scripts')">
          <span>⌘</span><strong>策略脚本</strong
          ><small>编辑运行逻辑</small></button
        ><button @click="emit('navigate', 'system')">
          <span>⚙</span><strong>系统配置</strong><small>维护设备与服务</small>
        </button>
      </div>
    </section>
  </div>
  <section class="surface recent-events">
    <div class="section-heading">
      <h2>最近事件</h2>
      <button class="btn" @click="emit('navigate', 'events')">全部事件</button>
    </div>
    <div class="table-scroll">
      <table>
        <thead>
          <tr>
            <th>事件时间</th>
            <th>级别</th>
            <th>事件内容</th>
          </tr>
        </thead>
        <tbody>
          <tr v-for="event in events" :key="event.id">
            <td class="mono">{{ event.at }}</td>
            <td>
              <span class="badge" :class="event.level">{{
                levelNames[event.level]
              }}</span>
            </td>
            <td>{{ event.message }}</td>
          </tr>
          <tr v-if="!events.length">
            <td colspan="3" class="empty-state">
              {{
                loading
                  ? '正在读取事件…'
                  : errors.some((e) => e.startsWith('最近事件'))
                    ? '事件数据暂不可用'
                    : '暂无运行事件'
              }}
            </td>
          </tr>
        </tbody>
      </table>
    </div>
  </section>
</template>
