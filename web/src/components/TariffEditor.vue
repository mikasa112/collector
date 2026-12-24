<script setup lang="ts">
import { computed, onMounted, ref } from 'vue'
import { ApiError, getTariff, isAdmin, putTariff, type PeriodType, type Tariff } from '../api'
import { notifySuccess, useEditorGuard } from '../composables/interaction'

const TYPES: { value: PeriodType; label: string }[] = [
  { value: 'sharp', label: '尖' },
  { value: 'peak', label: '峰' },
  { value: 'flat', label: '平' },
  { value: 'valley', label: '谷' },
]

const tariff = ref<Tariff>({ periods: [], prices: { sharp: null, peak: null, flat: null, valley: null } })
const original = ref('')
const error = ref('')
const loading = ref(false)
const saving = ref(false)

async function load() {
  loading.value = true
  error.value = ''
  try {
    tariff.value = await getTariff()
    original.value = JSON.stringify(tariff.value)
  } catch (err) {
    error.value = err instanceof ApiError ? err.message : '读取电价表失败'
  } finally {
    loading.value = false
  }
}

/** 追加一段：从上一段结束接到 24:00。 */
function addPeriod() {
  const last = tariff.value.periods.at(-1)
  tariff.value.periods.push({ start: last?.end ?? '00:00', end: '24:00', period_type: 'flat' })
}

function removePeriod(i: number) {
  tariff.value.periods.splice(i, 1)
}

/** 空字符串（清空输入框）按“未配置”处理。 */
function normalized(): Tariff {
  const p = tariff.value.prices
  const n = (v: number | null | string) => (v === '' || v === null ? null : Number(v))
  return {
    periods: tariff.value.periods.map((x) => ({ ...x })),
    prices: { sharp: n(p.sharp), peak: n(p.peak), flat: n(p.flat), valley: n(p.valley) },
  }
}

async function save(): Promise<boolean> {
  if (saving.value) return false
  saving.value = true
  error.value = ''
  try {
    const next = normalized()
    await putTariff(next)
    tariff.value = next
    original.value = JSON.stringify(next)
    notifySuccess('电价表已保存，立即生效')
    return true
  } catch (err) {
    // 时段覆盖、对齐等校验由后端完成，错误信息指出具体位置。
    error.value = err instanceof ApiError ? err.message : '保存电价表失败'
    return false
  } finally {
    saving.value = false
  }
}

const dirty = computed(() => JSON.stringify(tariff.value) !== original.value)
useEditorGuard({ dirty, busy: saving, save })

onMounted(load)
defineExpose({ tariff, save, addPeriod, removePeriod, dirty, load })
</script>

<template>
  <section class="card">
    <div class="card-header">
      <h2>电价表</h2>
      <button class="btn" type="button" :disabled="loading || saving" @click="load">重新读取</button>
    </div>
    <p class="hint">削峰填谷按时段类型充放电：尖、峰放电，谷充电，平待机。时段须从 00:00 首尾相接到 24:00，边界为 15 分钟的整数倍，跨零点请拆成两段。</p>
    <fieldset class="body" :disabled="!isAdmin() || saving">
      <table>
        <thead><tr><th>开始</th><th>结束</th><th>类型</th><th></th></tr></thead>
        <tbody>
          <tr v-for="(p, i) in tariff.periods" :key="i">
            <td><input v-model="p.start" class="mono" placeholder="HH:MM" aria-label="开始时间" /></td>
            <td><input v-model="p.end" class="mono" placeholder="HH:MM" aria-label="结束时间" /></td>
            <td>
              <select v-model="p.period_type" aria-label="时段类型">
                <option v-for="t in TYPES" :key="t.value" :value="t.value">{{ t.label }}</option>
              </select>
            </td>
            <td><button class="btn btn-danger" type="button" @click="removePeriod(i)">删除</button></td>
          </tr>
          <tr v-if="!tariff.periods.length"><td colspan="4" class="dim">尚未配置时段，削峰填谷不会动作</td></tr>
        </tbody>
      </table>
      <button class="btn" type="button" @click="addPeriod">添加时段</button>

      <h3>单价（元/kWh，可留空）</h3>
      <div class="prices">
        <label v-for="t in TYPES" :key="t.value">
          <span>{{ t.label }}</span>
          <input v-model.number="tariff.prices[t.value]" type="number" step="any" min="0" max="1000" />
        </label>
      </div>

      <div class="actions">
        <button class="btn btn-primary" type="button" :disabled="!dirty" @click="save">{{ saving ? '保存中…' : '保存' }}</button>
        <span v-if="dirty" class="dim">有未保存的修改</span>
      </div>
    </fieldset>
    <p v-if="error" class="error" role="alert">{{ error }}</p>
  </section>
</template>

<style scoped>
.card { border: 1px solid var(--border); border-radius: 8px; padding: 14px 16px; background: var(--bg-alt); }
.card-header { display: flex; align-items: center; justify-content: space-between; }
h2 { font-size: 15px; margin: 0 0 10px; color: var(--accent); }
h3 { font-size: 13px; margin: 16px 0 8px; color: var(--text-dim); }
.body { border: 0; padding: 0; margin: 0; }
table { border-collapse: collapse; margin-bottom: 8px; }
th, td { text-align: left; padding: 4px 8px; border-bottom: 1px solid var(--border); }
input, select { font: inherit; padding: 5px 8px; border: 1px solid var(--border); border-radius: 6px; background: var(--bg); color: var(--text); width: 90px; }
.prices { display: flex; gap: 12px; flex-wrap: wrap; }
.prices label { display: flex; align-items: center; gap: 6px; }
.actions { display: flex; align-items: center; gap: 10px; margin-top: 14px; }
.mono { font-family: ui-monospace, monospace; }
.dim, .hint { color: var(--text-dim); font-size: 12px; }
.error { color: var(--warn); font-size: 13px; }
</style>
