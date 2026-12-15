<script setup lang="ts">
import { nextTick, ref, watch } from 'vue'
import { answer, notification, prompt } from '../composables/interaction'
const dialog = ref<HTMLDialogElement | null>(null)
watch(prompt, async (value) => {
  if (value) {
    await nextTick()
    dialog.value?.showModal()
  } else dialog.value?.close()
})
</script>

<template>
  <dialog ref="dialog" class="app-dialog" aria-labelledby="prompt-title" aria-describedby="prompt-message" @cancel.prevent="answer('cancel')">
    <template v-if="prompt">
      <h2 id="prompt-title">{{ prompt.title }}</h2>
      <p id="prompt-message">{{ prompt.message }}</p>
      <div class="dialog-buttons">
        <button class="btn" autofocus @click="answer('cancel')">{{ prompt.allowDiscard ? '继续编辑' : '取消' }}</button>
        <button v-if="prompt.allowDiscard" class="btn btn-danger" @click="answer('discard')">放弃修改</button>
        <button class="btn" :class="prompt.danger ? 'btn-danger' : 'btn-primary'" @click="answer('confirm')">{{ prompt.confirmText }}</button>
      </div>
    </template>
  </dialog>
  <div v-if="notification" class="toast" role="status">{{ notification }}</div>
</template>
