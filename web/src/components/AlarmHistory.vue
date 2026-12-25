<script setup lang="ts">
import { computed, onMounted, ref } from 'vue'
import { listAlarms, type AlarmEntry } from '../api'
const alarms = ref<AlarmEntry[]>([]),
  loading = ref(false),
  error = ref(''),
  total = ref(0),
  page = ref(1),
  size = ref(25)
const device = ref(''),
  name = ref(''),
  sort = ref('created_at'),
  order = ref('desc')
let applied = {
  alarm_dev: '',
  alarm_name: '',
  sort_by: 'created_at',
  order: 'desc',
}
const pages = computed(() => Math.max(1, Math.ceil(total.value / size.value)))
const levels: Record<number, string> = { 1: '一般', 2: '重要', 3: '严重' }
async function load(next = page.value, reset = false) {
  if (loading.value) return
  if (reset)
    applied = {
      alarm_dev: device.value,
      alarm_name: name.value.trim(),
      sort_by: sort.value,
      order: order.value,
    }
  loading.value = true
  error.value = ''
  try {
    let target = next
    let data = await listAlarms({ ...applied, page: target, size: size.value })
    const last = Math.max(1, Math.ceil(data.total / size.value))
    if (target > last) {
      target = last
      data = await listAlarms({ ...applied, page: target, size: size.value })
    }
    alarms.value = data.data
    total.value = data.total
    page.value = target
  } catch (e) {
    alarms.value = []
    error.value = (e as Error).message
  } finally {
    loading.value = false
  }
}
onMounted(() => load())
</script>
<template>
  <section class="surface">
    <form class="filter-bar" @submit.prevent="load(1, true)">
      <label
        >设备类型<select v-model="device" :disabled="loading">
          <option value="">全部设备</option>
          <option value="pcs">PCS</option>
          <option value="bcu">BCU</option>
          <option value="tms">TMS</option>
        </select></label
      ><label
        >告警名称<input
          v-model="name"
          placeholder="输入名称关键字"
          :disabled="loading" /></label
      ><label
        >排序字段<select v-model="sort" :disabled="loading">
          <option value="created_at">发生时间</option>
          <option value="alarm_level">告警级别</option>
        </select></label
      ><label
        >排序方向<select v-model="order" :disabled="loading">
          <option value="desc">降序</option>
          <option value="asc">升序</option>
        </select></label
      ><button class="btn btn-primary" :disabled="loading">查询告警</button
      ><button class="btn" type="button" :disabled="loading" @click="load()">
        刷新
      </button>
    </form>
    <p class="hint">
      未恢复告警始终排在前面。这里是设备告警历史，与站控事件记录分开查询。
    </p>
    <p v-if="error" class="error" role="alert">{{ error }}</p>
    <p v-if="loading" role="status">正在查询告警…</p>
    <div class="table-scroll">
      <table>
        <thead>
          <tr>
            <th>告警</th>
            <th>编码 / ID</th>
            <th>设备</th>
            <th>级别</th>
            <th>状态</th>
            <th>发生时间</th>
            <th>更新时间</th>
            <th>来源</th>
          </tr>
        </thead>
        <tbody>
          <tr v-for="alarm in alarms" :key="alarm.id">
            <td>{{ alarm.alarm_name }}</td>
            <td class="mono">{{ alarm.alarm_code }} / {{ alarm.id }}</td>
            <td>{{ alarm.alarm_dev }}</td>
            <td>
              <span
                class="badge"
                :class="alarm.alarm_level === 3 ? 'alarm' : 'warn'"
                >{{ levels[alarm.alarm_level] ?? alarm.alarm_level }}</span
              >
            </td>
            <td>
              <span
                class="badge"
                :class="alarm.alarm_status === 0 ? 'alarm' : 'info'"
                >{{ alarm.alarm_status === 0 ? '未恢复' : '已恢复' }}</span
              >
            </td>
            <td>{{ alarm.created_at }}</td>
            <td>{{ alarm.updated_at }}</td>
            <td>{{ alarm.created_by || '—' }}</td>
          </tr>
          <tr v-if="!loading && !alarms.length">
            <td colspan="8" class="empty">
              {{ error ? '查询失败，请重试' : '暂无符合条件的告警' }}
            </td>
          </tr>
        </tbody>
      </table>
    </div>
    <nav class="pagination" aria-label="告警分页">
      <span>共 {{ total }} 条</span
      ><select
        v-model.number="size"
        aria-label="告警每页条数"
        :disabled="loading"
        @change="load(1)"
      >
        <option :value="25">25 条 / 页</option>
        <option :value="50">50 条 / 页</option>
        <option :value="100">100 条 / 页</option></select
      ><button
        class="btn"
        :disabled="loading || page <= 1"
        @click="load(page - 1)"
      >
        上一页</button
      ><span>{{ page }} / {{ pages }}</span
      ><button
        class="btn"
        :disabled="loading || page >= pages"
        @click="load(page + 1)"
      >
        下一页
      </button>
    </nav>
  </section>
</template>
