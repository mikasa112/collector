<script setup lang="ts">
import { computed, nextTick, onMounted, ref, watch } from 'vue'
import {
  ApiError,
  createCurve,
  deleteCurve,
  isAdmin,
  listCurves,
  updateCurve,
  type PlanCurve,
} from '../api'
import { confirmAction, mayLeave, notifySuccess, useEditorGuard } from '../composables/interaction'

const WEEKDAYS = ['一', '二', '三', '四', '五', '六', '日']

const curves = ref<PlanCurve[]>([])
const listError = ref('')
const loading = ref(false)

/** 编辑中的曲线；id 为 0 表示新建。日期规则在表单里用逗号/换行分隔的文本编辑。 */
const editing = ref<PlanCurve | null>(null)
const datesText = ref('')
const original = ref('')
const formError = ref('')
const saving = ref(false)
const deletingId = ref(0)
const dialog = ref<HTMLDialogElement | null>(null)

async function load() {
  loading.value = true
  listError.value = ''
  try {
    curves.value = (await listCurves()).data
  } catch (err) {
    listError.value = err instanceof ApiError ? err.message : '读取计划曲线失败'
  } finally {
    loading.value = false
  }
}

function describeRule(c: PlanCurve) {
  return c.rule.kind === 'weekdays'
    ? `每周${c.rule.days.map((d) => WEEKDAYS[d - 1]).join('、')}`
    : `日期 ${c.rule.dates.join('、')}`
}

function snapshot() {
  return JSON.stringify([editing.value, datesText.value])
}

async function startEdit(c?: PlanCurve) {
  if (!await mayLeave()) return
  formError.value = ''
  editing.value = c
    ? JSON.parse(JSON.stringify(c))
    : {
        id: 0,
        name: '',
        enabled: true,
        rule: { kind: 'weekdays', days: [1, 2, 3, 4, 5] },
        segments: [{ start: '00:00', end: '24:00', p_kw: 0 }],
      }
  datesText.value = editing.value!.rule.kind === 'dates' ? editing.value!.rule.dates.join('\n') : ''
  original.value = snapshot()
}

function setRuleKind(kind: 'weekdays' | 'dates') {
  if (!editing.value) return
  editing.value.rule = kind === 'weekdays' ? { kind, days: [1, 2, 3, 4, 5] } : { kind, dates: [] }
  datesText.value = ''
}

function toggleDay(d: number) {
  const r = editing.value?.rule
  if (r?.kind !== 'weekdays') return
  r.days = r.days.includes(d) ? r.days.filter((x) => x !== d) : [...r.days, d].sort()
}

function addSegment() {
  const segs = editing.value!.segments
  segs.push({ start: segs.at(-1)?.end ?? '00:00', end: '24:00', p_kw: 0 })
}

/** 表单 → 提交体。日期文本拆成数组。 */
function payload(): PlanCurve {
  const c: PlanCurve = JSON.parse(JSON.stringify(editing.value))
  if (c.rule.kind === 'dates') {
    c.rule.dates = datesText.value.split(/[\s,，]+/).filter(Boolean)
  }
  c.segments = c.segments.map((s) => ({ ...s, p_kw: Number(s.p_kw) }))
  return c
}

async function save(): Promise<boolean> {
  if (saving.value || !editing.value) return false
  formError.value = ''
  saving.value = true
  try {
    const c = payload()
    if (c.id === 0) {
      const { id: _drop, ...body } = c
      await createCurve(body)
    } else {
      await updateCurve(c)
    }
    editing.value = null
    notifySuccess('计划曲线已保存，立即生效')
    await load()
    return true
  } catch (err) {
    formError.value = err instanceof ApiError ? err.message : '保存计划曲线失败'
    return false
  } finally {
    saving.value = false
  }
}

async function remove(c: PlanCurve) {
  if (deletingId.value || !await confirmAction(`确认删除计划曲线「${c.name}」？`, '删除', '删除计划曲线')) return
  deletingId.value = c.id
  listError.value = ''
  try {
    await deleteCurve(c.id)
    notifySuccess('计划曲线已删除')
    await load()
  } catch (err) {
    listError.value = err instanceof ApiError ? err.message : '删除失败'
  } finally {
    deletingId.value = 0
  }
}

async function requestCancel() {
  if (await mayLeave()) editing.value = null
}

const dirty = computed(() => !!editing.value && snapshot() !== original.value)
const busy = computed(() => saving.value || !!deletingId.value)
useEditorGuard({ dirty, busy, save })

watch(editing, async (v, old) => {
  if (v && !old) {
    await nextTick()
    dialog.value?.showModal?.()
  } else if (!v) dialog.value?.close?.()
})

onMounted(load)
defineExpose({ curves, editing, datesText, startEdit, save, payload, setRuleKind, toggleDay, addSegment, dirty, load })
</script>

<template>
  <section class="card">
    <div class="card-header">
      <h2>计划曲线</h2>
      <div class="head-ops">
        <button class="btn" type="button" :disabled="loading" @click="load">刷新</button>
        <button v-if="isAdmin()" class="btn btn-primary" type="button" @click="startEdit()">新建曲线</button>
      </div>
    </div>
    <p class="hint">自动模式、策略为“计划曲线”时生效。指定日期的曲线优先于按星期的曲线；同一天同一优先级不能有两条启用的曲线。</p>
    <p v-if="listError" class="error">{{ listError }}</p>
    <table>
      <thead><tr><th>名称</th><th>生效</th><th>时段</th><th>状态</th><th v-if="isAdmin()"></th></tr></thead>
      <tbody>
        <tr v-for="c in curves" :key="c.id">
          <td>{{ c.name }} <span class="dim mono">#{{ c.id }}</span></td>
          <td>{{ describeRule(c) }}</td>
          <td class="mono small">
            <div v-for="(s, i) in c.segments" :key="i">{{ s.start }}–{{ s.end }} {{ s.p_kw }} kW</div>
          </td>
          <td>{{ c.enabled ? '启用' : '停用' }}</td>
          <td v-if="isAdmin()" class="ops">
            <button class="btn" type="button" @click="startEdit(c)">编辑</button>
            <button class="btn btn-danger" type="button" :disabled="busy" @click="remove(c)">删除</button>
          </td>
        </tr>
        <tr v-if="!curves.length && !loading"><td :colspan="isAdmin() ? 5 : 4" class="dim">暂无计划曲线</td></tr>
      </tbody>
    </table>

    <dialog ref="dialog" class="app-dialog" aria-labelledby="curve-title" @cancel.prevent="requestCancel">
      <form v-if="editing" @submit.prevent="save">
        <h2 id="curve-title">{{ editing.id ? '编辑计划曲线' : '新建计划曲线' }}</h2>
        <fieldset class="form" :disabled="saving">
          <label class="field"><span>名称</span><input v-model="editing.name" maxlength="64" /></label>
          <label class="field check"><input v-model="editing.enabled" type="checkbox" /> 启用</label>
          <div class="field">
            <span>生效规则</span>
            <div class="row">
              <label><input type="radio" :checked="editing.rule.kind === 'weekdays'" @change="setRuleKind('weekdays')" /> 按星期</label>
              <label><input type="radio" :checked="editing.rule.kind === 'dates'" @change="setRuleKind('dates')" /> 指定日期</label>
            </div>
            <div v-if="editing.rule.kind === 'weekdays'" class="row">
              <label v-for="(w, i) in WEEKDAYS" :key="i">
                <input type="checkbox" :checked="editing.rule.days.includes(i + 1)" @change="toggleDay(i + 1)" /> {{ w }}
              </label>
            </div>
            <textarea v-else v-model="datesText" rows="3" class="mono" placeholder="YYYY-MM-DD，每行或逗号分隔一个"></textarea>
          </div>
          <div class="field">
            <span>时段（有功 kW，放电为正）</span>
            <table>
              <tbody>
                <tr v-for="(s, i) in editing.segments" :key="i">
                  <td><input v-model="s.start" class="mono short" placeholder="HH:MM" aria-label="开始" /></td>
                  <td><input v-model="s.end" class="mono short" placeholder="HH:MM" aria-label="结束" /></td>
                  <td><input v-model.number="s.p_kw" type="number" step="any" class="short" aria-label="有功" /></td>
                  <td><button class="btn btn-danger" type="button" :disabled="editing.segments.length <= 1" @click="editing.segments.splice(i, 1)">删除</button></td>
                </tr>
              </tbody>
            </table>
            <button class="btn" type="button" @click="addSegment">添加时段</button>
          </div>
          <div class="actions">
            <button class="btn btn-primary" type="submit">{{ saving ? '保存中…' : '保存' }}</button>
            <button class="btn" type="button" @click="requestCancel">取消</button>
          </div>
          <p v-if="formError" class="error" role="alert">{{ formError }}</p>
        </fieldset>
      </form>
    </dialog>
  </section>
</template>

<style scoped>
.card { border: 1px solid var(--border); border-radius: 8px; padding: 14px 16px; background: var(--bg-alt); }
.card-header { display: flex; align-items: center; justify-content: space-between; }
.head-ops, .ops-inner, .row, .actions { display: flex; gap: 8px; align-items: center; flex-wrap: wrap; }
h2 { font-size: 16px; font-weight: 600; margin: 0 0 10px; }
table { width: 100%; border-collapse: collapse; }
th, td { text-align: left; padding: 10px 12px; border-bottom: 1px solid var(--border); vertical-align: middle; }
td.ops { white-space: nowrap; text-align: right; }
td.ops .btn + .btn { margin-left: 6px; }
.form { border: 0; padding: 0; margin: 0; display: flex; flex-direction: column; gap: 12px; min-width: 460px; }
.field { display: flex; flex-direction: column; gap: 6px; }
.field > span { font-size: 12px; color: var(--text-dim); }
.field.check { flex-direction: row; align-items: center; }
input, textarea { font: inherit; padding: 5px 8px; border: 1px solid var(--border); border-radius: 6px; background: var(--bg); color: var(--text); }
input[type='checkbox'], input[type='radio'] { width: auto; }
input.short { width: 90px; }
.mono { font-family: ui-monospace, monospace; }
.small { font-size: 12px; }
.dim, .hint { color: var(--text-dim); font-size: 12px; }
.error { color: var(--warn); font-size: 13px; }
</style>
