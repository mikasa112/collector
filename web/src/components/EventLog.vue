<script setup lang="ts">
import { onMounted, ref } from 'vue'
import { ApiError, listEvents, type ControlEvent, type EventKind, type EventLevel } from '../api'

const PAGE = 100
const KINDS: { value: EventKind | ''; label: string }[] = [
  { value: '', label: '全部类型' },
  { value: 'command', label: '命令' },
  { value: 'mode', label: '模式' },
  { value: 'protect', label: '保护' },
  { value: 'run', label: '运行' },
  { value: 'unit', label: '单元' },
  { value: 'system', label: '系统' },
]
const LEVELS: { value: EventLevel | ''; label: string }[] = [
  { value: '', label: '全部级别' },
  { value: 'warn', label: '警告及以上' },
  { value: 'alarm', label: '仅告警' },
]
const KIND_NAMES = Object.fromEntries(KINDS.map((k) => [k.value, k.label]))
const LEVEL_NAMES: Record<EventLevel, string> = { info: '信息', warn: '警告', alarm: '告警' }

const events = ref<ControlEvent[]>([])
const kind = ref<EventKind | ''>('')
const minLevel = ref<EventLevel | ''>('')
const loading = ref(false)
const exhausted = ref(false)
const error = ref('')

/** 重新加载第一页；`more` 为 true 时在已有列表后追加下一页。 */
async function load(more = false) {
  if (loading.value) return
  loading.value = true
  error.value = ''
  try {
    const before = more ? events.value.at(-1)?.id : undefined
    const { data } = await listEvents({
      before,
      kind: kind.value || undefined,
      min_level: minLevel.value || undefined,
      limit: PAGE,
    })
    events.value = more ? [...events.value, ...data] : data
    exhausted.value = data.length < PAGE
  } catch (err) {
    error.value = err instanceof ApiError ? err.message : '读取事件失败'
  } finally {
    loading.value = false
  }
}

onMounted(() => load())
defineExpose({ events, kind, minLevel, load, exhausted })
</script>

<template>
  <section class="card">
    <div class="card-header">
      <h2>事件记录</h2>
      <div class="filters">
        <select v-model="kind" aria-label="事件类型" @change="load()">
          <option v-for="k in KINDS" :key="k.value" :value="k.value">{{ k.label }}</option>
        </select>
        <select v-model="minLevel" aria-label="最低级别" @change="load()">
          <option v-for="l in LEVELS" :key="l.value" :value="l.value">{{ l.label }}</option>
        </select>
        <button class="btn" type="button" :disabled="loading" @click="load()">刷新</button>
      </div>
    </div>
    <p v-if="error" class="error">{{ error }}</p>
    <table>
      <thead><tr><th>时间</th><th>类型</th><th>级别</th><th>内容</th></tr></thead>
      <tbody>
        <tr v-for="e in events" :key="e.id" :class="e.level">
          <td class="mono small">{{ e.at }}</td>
          <td>{{ KIND_NAMES[e.kind] ?? e.kind }}</td>
          <td><span class="level" :class="e.level">{{ LEVEL_NAMES[e.level] }}</span></td>
          <td>{{ e.message }}</td>
        </tr>
        <tr v-if="!events.length && !loading"><td colspan="4" class="dim">暂无事件</td></tr>
      </tbody>
    </table>
    <button v-if="events.length && !exhausted" class="btn more" type="button" :disabled="loading" @click="load(true)">
      {{ loading ? '加载中…' : '加载更早的事件' }}
    </button>
  </section>
</template>

<style scoped>
.card { border: 1px solid var(--border); border-radius: 8px; padding: 14px 16px; background: var(--bg-alt); }
.card-header { display: flex; align-items: center; justify-content: space-between; gap: 8px; flex-wrap: wrap; }
.filters { display: flex; gap: 8px; }
h2 { font-size: 16px; font-weight: 600; margin: 0 0 10px; }
select { font: inherit; padding: 5px 8px; border: 1px solid var(--border); border-radius: 6px; background: var(--bg); color: var(--text); }
table { width: 100%; border-collapse: collapse; }
th, td { text-align: left; padding: 10px 12px; border-bottom: 1px solid var(--border); }
.level { display: inline-block; min-width: 40px; padding: 1px 8px; border-radius: 5px; font-size: 12px; text-align: center; color: var(--text-dim); background: #ffffff0a; }
.level.warn { color: #f3c66f; background: #f3c66f14; }
.level.alarm { color: var(--warn); background: var(--warn-glow); }
tr.alarm td:last-child { color: var(--warn); }
.card-header { margin-bottom: 12px; }
.card-header h2 { margin: 0; }
.filters select { min-width: 120px; }
.more { margin-top: 10px; }
.mono { font-family: ui-monospace, monospace; }
.small { font-size: 12px; white-space: nowrap; }
.dim { color: var(--text-dim); font-size: 12px; }
.error { color: var(--warn); font-size: 13px; }
</style>
