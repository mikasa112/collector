<script setup lang="ts">
import { onBeforeUnmount, onMounted, ref, watch } from 'vue'
import { monaco } from '../editor/monaco'
const props = defineProps<{ modelValue: string; readonly?: boolean }>()
const emit = defineEmits<{ 'update:modelValue': [value: string] }>()
const host = ref<HTMLDivElement>()
let editor: monaco.editor.IStandaloneCodeEditor | undefined
let model: monaco.editor.ITextModel | undefined
let subscription: monaco.IDisposable | undefined
onMounted(() => {
  if (!host.value) return
  model = monaco.editor.createModel(props.modelValue, 'lua')
  editor = monaco.editor.create(host.value, {
    model,
    theme: 'collector',
    readOnly: props.readonly,
    automaticLayout: true,
    minimap: { enabled: false },
    fontSize: 14,
    tabSize: 2,
    scrollBeyondLastLine: false,
    ariaLabel: 'Lua 脚本编辑器',
    quickSuggestions: { other: true, comments: false, strings: false },
    wordBasedSuggestions: 'currentDocument',
    fixedOverflowWidgets: true,
  })
  subscription = model.onDidChangeContent(() =>
    emit('update:modelValue', model!.getValue()),
  )
})
watch(
  () => props.modelValue,
  (value) => {
    if (model && model.getValue() !== value) model.setValue(value)
  },
)
watch(
  () => props.readonly,
  (value) => editor?.updateOptions({ readOnly: value }),
)
onBeforeUnmount(() => {
  subscription?.dispose()
  editor?.dispose()
  model?.dispose()
})
</script>
<template><div ref="host" class="lua-editor" /></template>
<style scoped>
.lua-editor {
  height: 480px;
  min-width: 0;
  width: 100%;
  border: 1px solid var(--border);
  border-radius: 7px;
  overflow: hidden;
}
</style>
