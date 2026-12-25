<script setup lang="ts">
import { onMounted, ref } from 'vue'
import { getStatus } from '../api'
const state = ref(''),
  loading = ref(false),
  error = ref(''),
  updated = ref('')
async function refresh() {
  if (loading.value) return
  loading.value = true
  error.value = ''
  try {
    state.value = (await getStatus()).active_state
    updated.value = new Date().toLocaleTimeString()
  } catch (e) {
    state.value = ''
    error.value = (e as Error).message
  } finally {
    loading.value = false
  }
}
onMounted(refresh)
</script>
<template>
  <section class="surface service-status">
    <div class="section-heading">
      <h2>采集服务状态</h2>
      <button class="btn" :disabled="loading" @click="refresh">
        {{ loading ? '查询中…' : '刷新服务状态' }}
      </button>
    </div>
    <p v-if="error" class="error" role="alert">{{ error }}</p>
    <p v-else>
      <span class="badge" :class="state === 'active' ? 'info' : 'warn'">{{
        state || '等待查询'
      }}</span
      ><span class="muted">　{{ updated ? `查询时间 ${updated}` : '' }}</span>
    </p>
    <p class="hint">服务进程状态与设备通信状态分开显示；设备数据见点位监控。</p>
  </section>
</template>
