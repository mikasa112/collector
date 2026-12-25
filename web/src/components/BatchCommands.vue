<script setup lang="ts">
import { computed, onMounted, ref } from 'vue'
import {
  isAdmin,
  listDevices,
  submitPoints,
  type CommandReceipt,
  type PointWrite,
} from '../api'
import { confirmAction, useEditorGuard } from '../composables/interaction'
const empty = () => ({
  device: '',
  kind: 'Id' as 'Id' | 'Key',
  point: '',
  value: '',
})
const rows = ref([empty()]),
  devices = ref<string[]>([]),
  busy = ref(false),
  error = ref(''),
  deviceError = ref(''),
  receipt = ref<CommandReceipt | null>(null)
const baseline = ref(JSON.stringify(rows.value)),
  dirty = computed(() => JSON.stringify(rows.value) !== baseline.value)
function payload(): PointWrite[] {
  return rows.value.map((row, index) => {
    let value: unknown
    try {
      value = JSON.parse(row.value)
    } catch {
      throw new Error(
        `第 ${index + 1} 行：值必须是数字或数字数组，例如 12 或 [1, 2]`,
      )
    }
    if (
      !(typeof value === 'number' && Number.isFinite(value)) &&
      !(
        Array.isArray(value) &&
        value.length > 0 &&
        value.every((v) => typeof v === 'number' && Number.isFinite(v))
      )
    )
      throw new Error(`第 ${index + 1} 行：只支持有限数字或非空数字数组`)
    if (!row.device.trim() || !row.point.trim())
      throw new Error(`第 ${index + 1} 行：设备和点位不能为空`)
    const base = {
      dev_id: row.device.trim(),
      value: value as number | number[],
    }
    if (row.kind === 'Key') return { ...base, point_key: row.point.trim() }
    if (!/^\d+$/.test(row.point) || Number(row.point) > 4294967295)
      throw new Error(`第 ${index + 1} 行：ID 须为有效的 u32 整数`)
    return { ...base, point_id: Number(row.point) }
  })
}
async function send() {
  if (busy.value || receipt.value || !isAdmin()) return false
  error.value = ''
  let commands: PointWrite[]
  try {
    commands = payload()
  } catch (e) {
    error.value = (e as Error).message
    return false
  }
  if (
    !(await confirmAction(
      `即将下发 ${commands.length} 条设备命令：\n${commands.map((c) => `${c.dev_id} / ${c.point_id ?? c.point_key} = ${JSON.stringify(c.value)}`).join('\n')}\n接受回执不代表设备执行完成。`,
      '确认批量下发',
      '下发设备命令',
    ))
  )
    return false
  busy.value = true
  try {
    receipt.value = await submitPoints(commands)
    baseline.value = JSON.stringify(rows.value)
    return true
  } catch (e) {
    error.value = `${(e as Error).message}。未收到完整回执，不能据此判断设备是否已接受；重试前请检查现场状态。`
    return false
  } finally {
    busy.value = false
  }
}
async function reopen() {
  if (
    await confirmAction(
      '重新编辑后可再次下发；请勿重复发送已经接受的命令。',
      '重新编辑',
    )
  )
    receipt.value = null
}
useEditorGuard({ dirty, busy, save: send })
onMounted(async () => {
  try {
    devices.value = await listDevices()
  } catch (e) {
    deviceError.value = (e as Error).message
  }
})
</script>
<template>
  <section v-if="isAdmin()" class="surface">
    <h2>批量点位下发 <span v-if="dirty" class="unsaved">未提交</span></h2>
    <p class="hint">
      按设备 ID 与点位 ID / Key 下发。下发前逐条核对，回执只说明命令是否被接受。
    </p>
    <p v-if="deviceError" class="hint">
      设备列表读取失败：{{ deviceError }}，可手动输入设备 ID。
    </p>
    <form @submit.prevent="send">
      <fieldset class="operation-group" :disabled="busy || !!receipt">
        <div class="table-scroll">
          <table>
            <thead>
              <tr>
                <th>设备 ID</th>
                <th>引用方式</th>
                <th>点位</th>
                <th>值</th>
                <th>操作</th>
              </tr>
            </thead>
            <tbody>
              <tr v-for="(row, i) in rows" :key="i">
                <td>
                  <input
                    v-model="row.device"
                    :aria-label="`第 ${i + 1} 行设备`"
                    list="command-devices"
                    required
                  />
                </td>
                <td>
                  <select
                    v-model="row.kind"
                    :aria-label="`第 ${i + 1} 行引用方式`"
                  >
                    <option>Id</option>
                    <option>Key</option>
                  </select>
                </td>
                <td>
                  <input
                    v-model="row.point"
                    :aria-label="`第 ${i + 1} 行点位`"
                    required
                  />
                </td>
                <td>
                  <input
                    v-model="row.value"
                    :aria-label="`第 ${i + 1} 行值`"
                    placeholder="12 或 [1, 2]"
                    required
                  />
                </td>
                <td>
                  <button
                    class="btn btn-danger"
                    type="button"
                    :disabled="rows.length === 1"
                    @click="rows.splice(i, 1)"
                  >
                    移除
                  </button>
                </td>
              </tr>
            </tbody>
          </table>
        </div>
        <datalist id="command-devices">
          <option v-for="device in devices" :key="device" :value="device" />
        </datalist>
        <div class="actions">
          <button class="btn" type="button" @click="rows.push(empty())">
            添加命令</button
          ><button class="btn btn-primary">
            {{ busy ? '下发中…' : '批量下发' }}
          </button>
        </div>
      </fieldset>
    </form>
    <p v-if="error" class="error" role="alert">{{ error }}</p>
    <section v-if="receipt" class="admin-form">
      <div class="section-heading">
        <h2>逐项回执</h2>
        <button class="btn" @click="reopen">重新编辑命令</button>
      </div>
      <p class="hint">
        已接受
        {{
          receipt.items.filter((i) => i.status === 'accepted').length
        }}
        项，拒绝
        {{
          receipt.items.filter((i) => i.status === 'rejected').length
        }}
        项。执行结果请查看实时点位或站控最近命令。
      </p>
      <div class="table-scroll">
        <table>
          <thead>
            <tr>
              <th>序号</th>
              <th>设备</th>
              <th>命令 ID</th>
              <th>结果</th>
              <th>原因</th>
            </tr>
          </thead>
          <tbody>
            <tr v-for="item in receipt.items" :key="item.index">
              <td>{{ item.index + 1 }}</td>
              <td>{{ item.device }}</td>
              <td>{{ item.id }}</td>
              <td>
                <span
                  class="badge"
                  :class="item.status === 'accepted' ? 'info' : 'alarm'"
                  >{{
                    item.status === 'accepted' ? '已接受，等待执行' : '已拒绝'
                  }}</span
                >
              </td>
              <td>{{ item.error || '—' }}</td>
            </tr>
          </tbody>
        </table>
      </div>
    </section>
  </section>
  <p v-else class="error-banner">下发命令需要管理员权限。</p>
</template>
