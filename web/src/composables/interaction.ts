import { onScopeDispose, ref, shallowRef, type Ref } from 'vue'

export type Choice = 'confirm' | 'discard' | 'cancel'
interface Prompt {
  title: string
  message: string
  confirmText: string
  danger?: boolean
  allowDiscard?: boolean
}
export const prompt = shallowRef<Prompt | null>(null)
let resolvePrompt: ((choice: Choice) => void) | null = null

export function ask(options: Prompt): Promise<Choice> {
  if (resolvePrompt) return Promise.resolve('cancel')
  prompt.value = options
  return new Promise((resolve) => { resolvePrompt = resolve })
}

export function answer(choice: Choice) {
  const resolve = resolvePrompt
  resolvePrompt = null
  prompt.value = null
  resolve?.(choice)
}

export async function confirmAction(message: string, confirmText = '确认', title = '确认操作') {
  return await ask({ title, message, confirmText, danger: true }) === 'confirm'
}

export const notification = ref('')
let noticeTimer: ReturnType<typeof setTimeout> | undefined
export function notifySuccess(message: string) {
  clearTimeout(noticeTimer)
  notification.value = message
  noticeTimer = setTimeout(() => { notification.value = '' }, 4000)
}

interface EditorGuard {
  dirty: Readonly<Ref<boolean>>
  busy: Readonly<Ref<boolean>>
  save: () => Promise<boolean>
}
let editor: EditorGuard | null = null
export function useEditorGuard(guard: EditorGuard) {
  editor = guard
  onScopeDispose(() => { if (editor === guard) editor = null })
}
export function hasPendingWork() {
  return !!(editor?.dirty.value || editor?.busy.value)
}
export async function mayLeave() {
  const current = editor
  if (!current) return true
  if (current.busy.value) {
    await ask({ title: '操作进行中', message: '请等待当前操作完成后再离开。', confirmText: '知道了' })
    return false
  }
  if (!current.dirty.value) return true
  const choice = await ask({
    title: '有未保存的修改', message: '离开后未保存的内容会丢失，请选择如何处理。',
    confirmText: '保存后离开', allowDiscard: true,
  })
  if (choice === 'discard') return true
  if (choice !== 'confirm') return false
  return await current.save() && !current.dirty.value
}

// Called only after an explicitly confirmed restart has completed.
export function reloadAfterRestart() {
  editor = null
  location.reload()
}
