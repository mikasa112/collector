<script setup lang="ts">
import { defineAsyncComponent, ref } from 'vue'
import PageLoading from './PageLoading.vue'
import PageError from './PageError.vue'
const ControlStatus = defineAsyncComponent({
  loader: () => import('./ControlStatus.vue'),
  loadingComponent: PageLoading,
  errorComponent: PageError,
  delay: 100,
  timeout: 20000,
})
const CurveEditor = defineAsyncComponent({
  loader: () => import('./CurveEditor.vue'),
  loadingComponent: PageLoading,
  errorComponent: PageError,
  delay: 100,
  timeout: 20000,
})
const EventLog = defineAsyncComponent({
  loader: () => import('./EventLog.vue'),
  loadingComponent: PageLoading,
  errorComponent: PageError,
  delay: 100,
  timeout: 20000,
})
const TariffEditor = defineAsyncComponent({
  loader: () => import('./TariffEditor.vue'),
  loadingComponent: PageLoading,
  errorComponent: PageError,
  delay: 100,
  timeout: 20000,
})
import { mayLeave } from '../composables/interaction'

type Sub = 'status' | 'tariff' | 'curves' | 'events'
const sub = ref<Sub>('status')
const SUBS: { value: Sub; label: string }[] = [
  { value: 'status', label: '状态与操作' },
  { value: 'tariff', label: '电价表' },
  { value: 'curves', label: '计划曲线' },
  { value: 'events', label: '事件记录' },
]

async function go(next: Sub) {
  if (next !== sub.value && (await mayLeave())) sub.value = next
}
</script>

<template>
  <div class="panel">
    <nav class="subtabs">
      <button
        v-for="s in SUBS"
        :key="s.value"
        class="btn"
        :class="{ active: sub === s.value }"
        type="button"
        @click="go(s.value)"
      >
        {{ s.label }}
      </button>
    </nav>
    <ControlStatus v-if="sub === 'status'" />
    <TariffEditor v-else-if="sub === 'tariff'" />
    <CurveEditor v-else-if="sub === 'curves'" />
    <EventLog v-else />
  </div>
</template>

<style scoped>
.panel {
  max-width: 960px;
  margin: 0 auto;
  padding: 16px 20px 40px;
}
.subtabs {
  display: flex;
  gap: 4px;
  margin-bottom: 14px;
}
</style>
