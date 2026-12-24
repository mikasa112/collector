<script setup lang="ts">
import { ref } from 'vue'
import ControlStatus from './ControlStatus.vue'
import CurveEditor from './CurveEditor.vue'
import EventLog from './EventLog.vue'
import TariffEditor from './TariffEditor.vue'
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
  if (next !== sub.value && await mayLeave()) sub.value = next
}
</script>

<template>
  <div class="panel">
    <nav class="subtabs">
      <button v-for="s in SUBS" :key="s.value" class="btn" :class="{ active: sub === s.value }" type="button" @click="go(s.value)">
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
.panel { max-width: 960px; margin: 0 auto; padding: 16px 20px 40px; }
.subtabs { display: flex; gap: 4px; margin-bottom: 14px; }
</style>
