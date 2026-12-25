<script setup lang="ts">
import { computed, onBeforeUnmount, onMounted, ref } from 'vue'
import { ApiError, getControlStatus, isAdmin, writeEmu, type ControlStatus } from '../api'
import { confirmAction, notifySuccess } from '../composables/interaction'

const POLL_MS = 2000

const status = ref<ControlStatus | null>(null)
const loadError = ref('')
const actionError = ref('')
const busy = ref(false)
const pSet = ref<number | null>(null)
let timer: ReturnType<typeof setInterval> | undefined

const HEALTH = ['在线', '离线', '故障', '未绑定']
const RUN = ['停机', '启动中', '运行', '停机中', '故障']
const SWITCH = ['空闲', '切换中', '成功', '失败']
const CMD = ['无', '执行中', '已确认', '失败', '部分成功', '结果未知']
const STRATEGIES = [
  { value: 0, label: '无' },
  { value: 1, label: '计划曲线' },
  { value: 2, label: '削峰填谷' },
  { value: 3, label: '需量控制' },
]
const ERRORS: Record<number, string> = {
  1: '参数无效', 2: '权限拒绝', 3: '下发失败', 4: '回读确认超时', 5: '执行超时',
  6: '功能未实现', 7: '执行前状态已变化', 8: '新配置无效',
}
const POINT_NAMES: Record<number, string> = {
  4001: '远程就地切换', 4005: '并网有功给定', 4006: '并网无功给定', 4101: '控制模式', 4102: '自动策略',
  5001: '启停', 5002: '故障复归', 5003: '急停', 5004: 'EMU 重启', 5005: '并离网切换',
}

async function refresh() {
  try {
    status.value = await getControlStatus()
    loadError.value = ''
  } catch (err) {
    loadError.value = err instanceof ApiError ? err.message : '读取站状态失败'
  }
}

/** 写 emu 点位；dangerous 时先确认。回执只表示已接受，结果在“最近命令”中查看。 */
async function send(point: number, value: number, label: string, dangerous = false): Promise<boolean> {
  if (busy.value) return false
  if (dangerous && !await confirmAction(`确认执行「${label}」？`, '执行', label)) return false
  busy.value = true
  actionError.value = ''
  try {
    await writeEmu(point, value)
    notifySuccess(`${label}：已接受`)
    await refresh()
    return true
  } catch (err) {
    actionError.value = err instanceof ApiError ? err.message : `${label}失败`
    return false
  } finally {
    busy.value = false
  }
}

async function sendPSet() {
  if (pSet.value === null || !Number.isFinite(pSet.value)) {
    actionError.value = '请输入有功给定'
    return
  }
  await send(4005, pSet.value, `并网有功给定 ${pSet.value} kW`)
}

const fmt = (v: number | null | undefined, unit = '', digits = 1) =>
  v === null || v === undefined ? '—' : `${v.toFixed(digits)}${unit ? ` ${unit}` : ''}`

const planSource = computed(() => {
  const s = status.value?.plan_source ?? 0
  if (s === 0) return '无'
  if (s >= 10000) return `计划曲线 #${s - 10000}`
  if (s === 3000) return '需量控制'
  if (s >= 2001 && s <= 2004) return `电价时段：${['尖', '峰', '平', '谷'][s - 2001]}`
  return String(s)
})

const gridMode = computed(() => {
  const g = status.value?.off_grid
  if (g === null || g === undefined) return '未知'
  return g ? '离网' : '并网'
})

const alarms = computed(() => {
  const s = status.value
  if (!s) return []
  const out: string[] = []
  if (!s.ready) out.push('站级控制未就绪')
  if (s.estop_active) out.push('急停锁存中，需故障复归')
  else if (s.protect_latched) out.push('保护锁存中，需故障复归')
  if (s.safe_zero_active) out.push(`安全清零中，${s.safe_zero_remaining_s} 秒后停机`)
  if (s.grid_mode_mismatch) out.push('各单元并离网状态不一致')
  for (const u of s.units) {
    if (u.chg_blocked || u.dis_blocked) out.push(`单元 ${u.id} ${blockName(u)}：${u.block_reasons.join('；')}`)
  }
  return out
})

function blockName(u: { chg_blocked: boolean; dis_blocked: boolean }) {
  return u.chg_blocked && u.dis_blocked ? '禁充禁放' : u.chg_blocked ? '禁充' : u.dis_blocked ? '禁放' : '正常'
}
const hasBms = computed(() => status.value?.units.some((u) => u.bms_available !== null) ?? false)

const lastCommand = computed(() => {
  const s = status.value
  if (!s || s.cmd_last_id === 0) return '—'
  const name = POINT_NAMES[s.cmd_last_point] ?? `点 ${s.cmd_last_point}`
  const err = s.cmd_last_error ? `（${ERRORS[s.cmd_last_error] ?? `错误码 ${s.cmd_last_error}`}）` : ''
  return `#${s.cmd_last_id} ${name}：${CMD[s.cmd_last_status] ?? s.cmd_last_status}${err}`
})

onMounted(() => {
  refresh()
  timer = setInterval(refresh, POLL_MS)
})
onBeforeUnmount(() => clearInterval(timer))

defineExpose({ send, sendPSet, refresh })
</script>

<template>
  <p v-if="loadError" class="error-banner" role="alert">{{ loadError }}</p>
  <template v-if="status">
    <ul v-if="alarms.length" class="alarms" role="alert">
      <li v-for="a in alarms" :key="a">{{ a }}</li>
    </ul>

    <section class="card">
      <div class="card-header">
        <h2>站状态</h2>
        <span class="dim">每 {{ POLL_MS / 1000 }} 秒刷新</span>
      </div>
      <div class="kv-groups">
        <div class="kv-group">
          <div class="kv"><span>运行状态</span><b>{{ RUN[status.run_state] ?? status.run_state }}</b></div>
          <div class="kv"><span>控制权</span><b>{{ status.authority ? '远程' : '就地' }}</b></div>
          <div class="kv"><span>控制模式</span><b>{{ status.mode ? '自动' : '手动' }}</b></div>
          <div class="kv"><span>规划来源</span><b>{{ status.mode ? planSource : '—' }}</b></div>
        </div>
        <div class="kv-group">
          <div class="kv"><span>站有功目标</span><b>{{ fmt(status.target_p, 'kW') }}</b></div>
          <div class="kv"><span>站实际有功</span><b class="num">{{ fmt(status.station_p, 'kW') }}</b></div>
          <div class="kv"><span>站实际无功</span><b class="num">{{ fmt(status.station_q, 'kvar') }}</b></div>
          <div class="kv"><span>SOC / 区间</span><b>{{ fmt(status.soc, '%') }} <small class="dim">{{ status.soc_min }}–{{ status.soc_max }} %</small></b></div>
        </div>
        <div class="kv-group">
          <div class="kv"><span>并离网</span><b>{{ gridMode }}</b></div>
          <div class="kv"><span>并离网切换</span><b>{{ SWITCH[status.grid_switch_state] }}</b></div>
          <div class="kv"><span>自动待机</span><b>{{ status.standby_enable ? `开（${status.standby_units} 台）` : '关' }}</b></div>
          <div class="kv"><span>最近命令</span><b class="cmd" :title="lastCommand">{{ lastCommand }}</b></div>
        </div>
      </div>

      <p v-if="!status.has_grid_meter" class="note">
        未配置关口电表：防逆流、一次调频、需量控制不可用，并网点数据失效也不会触发安全清零。
      </p>
      <p v-if="!status.auto_permitted" class="note warn">
        接入检查未通过，不能切到自动或投入 AGC/AVC：{{ status.auto_blockers.join('；') || '未知' }}
      </p>
    </section>

    <section class="card">
      <div class="card-header">
        <h2>控制单元</h2>
        <span class="dim">{{ status.units.filter((u) => u.health === 0).length }} / {{ status.units.length }} 在线</span>
      </div>
      <div class="table-scroll">
        <table>
          <thead>
            <tr><th>单元</th><th>状态</th><th class="r">有功 kW</th><th class="r">分配 kW</th><th class="r">无功 kvar</th><th class="r">SOC %</th><th>运行</th><th>并离网</th><th>充放闭锁</th><th>告警</th><template v-if="hasBms"><th class="r">单体电压 V</th><th class="r">最高温度 ℃</th></template></tr>
          </thead>
          <tbody>
            <tr v-for="u in status.units" :key="u.id">
              <td class="mono">{{ u.id }}</td>
              <td :title="u.reason ?? ''"><span class="health" :class="`h${u.health}`">{{ HEALTH[u.health] ?? u.health }}</span></td>
              <td class="r num">{{ fmt(u.p) }}</td>
              <td class="r num">{{ fmt(u.p_alloc) }}</td>
              <td class="r num">{{ fmt(u.q) }}</td>
              <td class="r num">{{ u.no_battery_data ? '无数据' : fmt(u.soc) }}</td>
              <td>{{ u.running === null ? '—' : u.running ? '是' : '否' }}</td>
              <td>{{ u.off_grid === null ? '—' : u.off_grid ? '离网' : '并网' }}</td>
              <td :title="u.block_reasons.join('；')"><span :class="{ bad: u.chg_blocked || u.dis_blocked }">{{ blockName(u) }}</span></td>
              <td :title="u.alarms.join('、')"><span v-if="u.alarm_level" class="lvl" :class="`l${u.alarm_level}`">{{ u.alarm_level }} 级 · {{ u.alarms.length }} 项</span><span v-else class="dim">—</span></td>
              <template v-if="hasBms">
                <td class="r num">{{ u.bms_available === false ? '不可用' : u.cell_v_min == null ? '—' : `${u.cell_v_min.toFixed(3)} / ${u.cell_v_max?.toFixed(3) ?? '—'}` }}</td>
                <td class="r num">{{ fmt(u.cell_t_max) }}</td>
              </template>
            </tr>
          </tbody>
        </table>
      </div>
    </section>
  </template>

  <section v-if="status && isAdmin()" class="card">
    <h2>操作</h2>
    <p class="hint">操作与北向、Lua 共用同一套权限规则（例如远程控制权下本地不能写有功给定）。“已接受”只表示进入执行，结果看上方“最近命令”。</p>
    <fieldset class="ops" :disabled="busy">
      <div class="op-group">
        <h3>运行</h3>
        <div class="row">
          <button class="btn btn-primary" type="button" @click="send(5001, 1, '启动')">启动</button>
          <button class="btn" type="button" @click="send(5001, 0, '停机', true)">停机</button>
          <button class="btn" type="button" @click="send(5002, 1, '故障复归')">故障复归</button>
          <button class="btn btn-danger estop" type="button" @click="send(5003, 1, '急停', true)">急停</button>
        </div>
      </div>
      <div class="op-group">
        <h3>控制权与模式</h3>
        <div class="row">
          <div class="segmented" role="group" aria-label="控制权">
            <button class="btn" :class="{ active: status.authority === 0 }" type="button" @click="send(4001, 0, '切到就地')">就地</button>
            <button class="btn" :class="{ active: status.authority === 1 }" type="button" @click="send(4001, 1, '切到远程', true)">远程</button>
          </div>
          <div class="segmented" role="group" aria-label="控制模式">
            <button class="btn" :class="{ active: status.mode === 0 }" type="button" @click="send(4101, 0, '切到手动')">手动</button>
            <button class="btn" :class="{ active: status.mode === 1 }" type="button" @click="send(4101, 1, '切到自动')">自动</button>
          </div>
          <select :value="status.auto_strategy" aria-label="自动策略" @change="send(4102, Number(($event.target as HTMLSelectElement).value), '设置自动策略')">
            <option v-for="s in STRATEGIES" :key="s.value" :value="s.value" :disabled="s.value === 3 && !status.has_grid_meter">{{ s.label }}{{ s.value === 3 && !status.has_grid_meter ? '（需关口电表）' : '' }}</option>
          </select>
        </div>
      </div>
      <form class="op-group" @submit.prevent="sendPSet">
        <h3>有功给定</h3>
        <div class="row">
          <div class="input-unit">
            <input v-model.number="pSet" type="number" step="any" :placeholder="`当前 ${status.p_set}`" :disabled="status.mode === 1" />
            <span>kW</span>
          </div>
          <button class="btn btn-primary" type="submit" :disabled="status.mode === 1">下发</button>
        </div>
        <p class="dim">放电为正，范围 ±{{ status.rated_p_kw }} kW{{ status.mode === 1 ? '；自动模式下不可手动给定' : '' }}</p>
      </form>
      <div class="op-group">
        <h3>功能投退</h3>
        <div class="row">
          <button class="btn toggle" :class="{ active: status.antireflux_enable }" type="button" :disabled="!status.has_grid_meter && !status.antireflux_enable" :title="status.has_grid_meter ? '' : '未配置关口电表'" @click="send(5101, status.antireflux_enable ? 0 : 1, status.antireflux_enable ? '退出防逆流' : '投入防逆流')">防逆流</button>
          <button class="btn toggle" :class="{ active: status.pfr_enable }" type="button" :disabled="!status.has_grid_meter && !status.pfr_enable" :title="status.has_grid_meter ? '' : '未配置关口电表'" @click="send(5102, status.pfr_enable ? 0 : 1, status.pfr_enable ? '退出一次调频' : '投入一次调频')">一次调频</button>
          <button class="btn toggle" :class="{ active: status.agc_enable }" type="button" @click="send(5103, status.agc_enable ? 0 : 1, status.agc_enable ? '退出 AGC' : '投入 AGC')">AGC</button>
          <button class="btn toggle" :class="{ active: status.avc_enable }" type="button" @click="send(5104, status.avc_enable ? 0 : 1, status.avc_enable ? '退出 AVC' : '投入 AVC')">AVC</button>
          <button class="btn toggle" :class="{ active: status.standby_enable }" type="button" @click="send(4020, status.standby_enable ? 0 : 1, status.standby_enable ? '关闭自动待机' : '开启自动待机')">自动待机</button>
        </div>
      </div>
      <div class="op-group">
        <h3>系统</h3>
        <div class="row">
          <button class="btn" type="button" @click="send(5005, 0, '切换到并网', true)">并网</button>
          <button class="btn" type="button" @click="send(5005, 1, '切换到离网', true)">离网</button>
          <button class="btn btn-danger" type="button" @click="send(5004, 1, 'EMU 重启（重新加载控制配置）', true)">EMU 重启</button>
        </div>
      </div>
    </fieldset>
    <p v-if="actionError" class="error" role="alert">{{ actionError }}</p>
  </section>
</template>

<style scoped>
.card { border: 1px solid var(--border); border-radius: 10px; padding: 18px 20px; background: var(--bg-alt); margin-bottom: 18px; }
.card-header { display: flex; align-items: center; justify-content: space-between; margin-bottom: 14px; }
h2 { font-size: 16px; font-weight: 600; margin: 0 0 10px; }
.card-header h2 { margin: 0; }
h3 { margin: 0 0 10px; font-size: 13px; font-weight: 500; color: var(--text-dim); }
.kv-groups { display: grid; grid-template-columns: repeat(3, minmax(0, 1fr)); gap: 1px; border: 1px solid var(--border); border-radius: 8px; overflow: hidden; background: var(--border); }
.kv-group { display: grid; grid-template-columns: repeat(2, minmax(0, 1fr)); gap: 14px 16px; padding: 14px 16px; background: var(--bg-alt); }
.kv { display: flex; flex-direction: column; gap: 3px; min-width: 0; }
.kv span { font-size: 12px; color: var(--text-dim); }
.kv b { font-weight: 500; font-size: 15px; }
.kv b.cmd { font-size: 13px; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
.num { font-variant-numeric: tabular-nums; }
.note { margin: 12px 0 0; padding: 8px 12px; border-radius: 6px; background: #ffffff06; color: var(--text-dim); font-size: 13px; }
.note.warn { color: #f3c66f; background: #f3c66f10; }
.alarms { margin: 0 0 18px; padding: 10px 14px 10px 32px; border: 1px solid #ff829560; border-radius: 8px; color: var(--warn); background: #ff82950d; font-size: 14px; }
table { width: 100%; border-collapse: collapse; }
th, td { text-align: left; padding: 10px 12px; border-bottom: 1px solid var(--border); white-space: nowrap; }
th.r, td.r { text-align: right; }
.health { display: inline-flex; align-items: center; gap: 6px; font-size: 13px; }
.health:before { content: ''; width: 7px; height: 7px; border-radius: 50%; background: #536780; }
.health.h0 { color: var(--ok); } .health.h0:before { background: var(--ok); }
.health.h2 { color: var(--warn); } .health.h2:before { background: var(--warn); }
.health.h1, .health.h3 { color: var(--text-dim); }
.bad { color: var(--warn); }
.lvl { padding: 1px 8px; border-radius: 5px; font-size: 12px; }
.lvl.l1 { color: #f3c66f; background: #f3c66f14; }
.lvl.l2, .lvl.l3 { color: var(--warn); background: var(--warn-glow); }
.ops { border: 0; padding: 0; margin: 0; display: grid; grid-template-columns: repeat(2, minmax(0, 1fr)); gap: 14px; }
.op-group { margin: 0; padding: 14px 16px; border: 1px solid var(--border); border-radius: 8px; background: var(--bg); }
.op-group .dim { margin: 8px 0 0; }
.row { display: flex; align-items: center; gap: 8px; flex-wrap: wrap; }
.segmented { display: inline-flex; padding: 2px; gap: 2px; border: 1px solid var(--border); border-radius: 8px; }
.segmented .btn { min-height: 30px; border-color: transparent; background: transparent; }
.segmented .btn.active { background: var(--accent-dim); border-color: #38d5c555; }
.toggle.active:before { content: ''; width: 6px; height: 6px; border-radius: 50%; background: var(--accent); }
.estop { margin-left: auto; font-weight: 600; }
.input-unit { display: inline-flex; align-items: center; border: 1px solid var(--border); border-radius: 6px; background: var(--bg-alt); }
.input-unit input { width: 140px; border: 0; background: transparent; }
.input-unit span { padding: 0 10px; color: var(--text-dim); font-size: 13px; }
select { font: inherit; padding: 6px 8px; border: 1px solid var(--border); border-radius: 6px; background: var(--bg); color: var(--text); }
.mono { font-family: ui-monospace, monospace; }
.dim, .hint { color: var(--text-dim); font-size: 12px; }
.hint { margin: 0 0 14px; }
.error { color: var(--warn); font-size: 13px; }
@media (max-width: 1100px) {
  .kv-groups { grid-template-columns: 1fr; }
}
@media (max-width: 800px) {
  .ops { grid-template-columns: 1fr; }
}
</style>
