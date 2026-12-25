<script setup lang="ts">
import { computed, onBeforeUnmount, onMounted, ref } from 'vue'
import {
  ApiError,
  applyEthernet,
  confirmEthernet,
  connectWifi,
  isAdmin,
  listEthernet,
  scanWifi,
  type EthernetInterface,
  type WifiNetwork,
} from '../api'
import {
  confirmAction,
  mayLeave,
  notifySuccess,
  useEditorGuard,
} from '../composables/interaction'
const interfaces = ref<EthernetInterface[]>([]),
  wifi = ref<WifiNetwork[]>([]),
  loading = ref(false),
  scanning = ref(false),
  busy = ref(false)
const error = ref(''),
  wifiError = ref(''),
  message = ref(''),
  ssid = ref(''),
  password = ref('')
const editing = ref(false),
  form = ref({
    name: '',
    method: 'auto' as 'auto' | 'manual',
    address: '',
    prefix: 24,
    gateway: '',
    dns: '',
    rollback_secs: 60,
  }),
  baseline = ref('')
const dirty = computed(
  () =>
    (editing.value && JSON.stringify(form.value) !== baseline.value) ||
    !!ssid.value ||
    !!password.value,
)
const guardBusy = computed(() => busy.value)
const pending = ref<{ name: string; deadline: number; address: string } | null>(
  null,
)
const clock = ref(Date.now())
let timer: ReturnType<typeof setInterval> | undefined
function persist() {
  if (pending.value)
    sessionStorage.setItem(
      'collector_network_pending',
      JSON.stringify(pending.value),
    )
  else sessionStorage.removeItem('collector_network_pending')
}
const remaining = computed(() =>
  Math.max(0, Math.ceil(((pending.value?.deadline ?? 0) - clock.value) / 1000)),
)
function detail(e: unknown) {
  return e instanceof Error ? e.message : '网络操作失败'
}
async function load() {
  if (loading.value) return
  loading.value = true
  error.value = ''
  try {
    interfaces.value = (await listEthernet()).data
  } catch (e) {
    error.value = detail(e)
  } finally {
    loading.value = false
  }
}
async function scan() {
  if (scanning.value) return
  scanning.value = true
  wifiError.value = ''
  try {
    wifi.value = (await scanWifi()).data
  } catch (e) {
    wifiError.value = detail(e)
  } finally {
    scanning.value = false
  }
}
async function edit(item: EthernetInterface) {
  if (!isAdmin() || busy.value || pending.value || !(await mayLeave())) return
  const c = item.configured
  form.value = {
    name: item.name,
    method: c.method === 'manual' ? 'manual' : 'auto',
    address: c.addresses[0]?.address ?? '',
    prefix: c.addresses[0]?.prefix ?? 24,
    gateway: c.gateway ?? '',
    dns: c.dns.join(', '),
    rollback_secs: 60,
  }
  baseline.value = JSON.stringify(form.value)
  editing.value = true
}
const ipv4 = (v: string) =>
  /^(\d{1,3}\.){3}\d{1,3}$/.test(v) &&
  v.split('.').every((n) => Number(n) <= 255)
async function apply() {
  if (busy.value || !editing.value || !isAdmin() || pending.value) return false
  const f = { ...form.value },
    dns = f.dns.split(/[,\s]+/).filter(Boolean)
  if (
    !f.name ||
    !Number.isInteger(f.rollback_secs) ||
    f.rollback_secs < 10 ||
    f.rollback_secs > 300 ||
    (f.method === 'manual' &&
      (!ipv4(f.address) ||
        !Number.isInteger(f.prefix) ||
        f.prefix < 1 ||
        f.prefix > 30 ||
        (f.gateway && !ipv4(f.gateway)) ||
        dns.length > 3 ||
        dns.some((d) => !ipv4(d))))
  ) {
    error.value =
      '检查 IPv4 地址、1–30 位前缀、最多 3 个 DNS，以及 10–300 秒确认时间。'
    return false
  }
  if (
    !(await confirmAction(
      `应用 ${f.name} 的${f.method === 'auto' ? ' DHCP' : `静态地址 ${f.address}/${f.prefix}`}配置可能断开当前连接。需在 ${f.rollback_secs} 秒内手动确认，否则后端回滚。`,
      '应用网络配置',
    ))
  )
    return false
  busy.value = true
  error.value = ''
  message.value = ''
  // Persist before sending: the IP change may disconnect this very response.
  pending.value = {
    name: f.name,
    address: f.method === 'manual' ? f.address : '',
    deadline: Date.now() + f.rollback_secs * 1000,
  }
  persist()
  try {
    const result = await applyEthernet({
      name: f.name,
      method: f.method,
      dns: f.method === 'manual' ? dns : [],
      rollback_secs: f.rollback_secs,
      ...(f.method === 'manual'
        ? {
            address: f.address,
            prefix: f.prefix,
            gateway: f.gateway || undefined,
          }
        : {}),
    })
    pending.value.deadline = Date.now() + result.rollback_secs * 1000
    persist()
    baseline.value = JSON.stringify(f)
    message.value = '配置已应用，请验证连接后手动确认。'
    await load()
    return true
  } catch (e) {
    if (e instanceof ApiError && e.status >= 400 && e.status < 500) {
      pending.value = null
      persist()
    }
    error.value = `${detail(e)}。如连接已断开，请通过新地址重新进入网络管理确认，或等待回滚后检查。`
    return false
  } finally {
    busy.value = false
  }
}
async function confirm() {
  if (busy.value || !isAdmin()) return
  if (
    !(await confirmAction(
      '确认当前网络连接正常，并保留服务器上待确认的网络配置？',
      '保留网络配置',
    ))
  )
    return
  busy.value = true
  error.value = ''
  try {
    await confirmEthernet()
    pending.value = null
    persist()
    baseline.value = JSON.stringify(form.value)
    message.value = '网络配置已确认'
    notifySuccess('网络配置已确认')
    await load()
  } catch (e) {
    error.value = detail(e)
  } finally {
    busy.value = false
  }
}
async function clearPending() {
  if (
    !(await confirmAction(
      '仅清除浏览器提示，不会取消后端回滚。请先确认服务器上的实际网络状态。',
      '清除本地提示',
    ))
  )
    return
  pending.value = null
  persist()
  await load()
}
async function connect() {
  if (busy.value || !isAdmin()) return false
  if (!ssid.value.trim() || (password.value && password.value.length < 8)) {
    wifiError.value = 'SSID 不能为空；加密网络密码至少 8 位。'
    return false
  }
  if (
    !(await confirmAction(
      `连接 Wi-Fi ${ssid.value} 可能中断当前访问，确认继续？`,
      '连接 Wi-Fi',
    ))
  )
    return false
  busy.value = true
  wifiError.value = ''
  try {
    await connectWifi(ssid.value, password.value || undefined)
    password.value = ''
    ssid.value = ''
    notifySuccess('Wi-Fi 连接成功')
    return true
  } catch (e) {
    wifiError.value = `${detail(e)}；连接结果未知时请重新连接控制台后检查。`
    return false
  } finally {
    busy.value = false
  }
}
async function save() {
  if (ssid.value || password.value) {
    wifiError.value = '请使用“连接 Wi-Fi”完成操作，或清空连接表单后离开。'
    return false
  }
  return await apply()
}
useEditorGuard({ dirty, busy: guardBusy, save })
onMounted(() => {
  try {
    const v = JSON.parse(
      sessionStorage.getItem('collector_network_pending') || 'null',
    )
    if (
      v &&
      typeof v.name === 'string' &&
      typeof v.address === 'string' &&
      Number.isFinite(v.deadline)
    )
      pending.value = v
  } catch {}
  timer = setInterval(() => {
    clock.value = Date.now()
  }, 1000)
  load()
})
onBeforeUnmount(() => clearInterval(timer))
</script>
<template>
  <p class="hint">
    网络管理需要 Linux 和
    NetworkManager。更改地址后，请使用新地址重新访问控制台；Wi-Fi
    连接没有自动回滚。
  </p>
  <section v-if="pending" class="surface pending-network" role="status">
    <h2>网络配置待确认</h2>
    <p>
      {{ pending.name }} ·
      {{
        remaining > 0
          ? `预计剩余 ${remaining} 秒`
          : '确认窗口已到期，请刷新检查是否已回滚'
      }}
    </p>
    <p v-if="pending.address">
      若当前连接中断，请访问新地址
      {{ pending.address }}，进入网络管理后点击“确认当前网络”。
    </p>
    <p class="hint">
      倒计时只反映本次浏览器记录，不代表服务器实际状态；不会自动确认。
    </p>
    <div class="actions">
      <button
        class="btn btn-primary"
        :disabled="busy || !isAdmin()"
        @click="confirm"
      >
        确认当前网络</button
      ><button class="btn" :disabled="busy" @click="clearPending">
        清除本地提示
      </button>
    </div>
  </section>
  <section class="surface">
    <div class="section-heading">
      <h2>有线网络</h2>
      <div class="actions">
        <button class="btn" :disabled="loading || busy" @click="load">
          刷新网口</button
        ><button
          v-if="isAdmin() && !pending"
          class="btn"
          :disabled="busy"
          @click="confirm"
        >
          确认当前网络
        </button>
      </div>
    </div>
    <p v-if="loading" role="status">正在读取网口…</p>
    <p v-if="error" class="error" role="alert">{{ error }}</p>
    <p v-if="message">{{ message }}</p>
    <div class="table-scroll">
      <table>
        <thead>
          <tr>
            <th>网口 / MAC</th>
            <th>状态</th>
            <th>当前 IPv4</th>
            <th>已配置 IPv4</th>
            <th>网关 / DNS</th>
            <th>操作</th>
          </tr>
        </thead>
        <tbody>
          <tr v-for="item in interfaces" :key="item.name">
            <td>
              {{ item.name
              }}<small class="muted block"
                >{{ item.mac }} · {{ item.connection || '无配置档案' }}</small
              >
            </td>
            <td>
              {{ item.state
              }}<small class="muted block"
                >{{ item.carrier ? '网线已连接' : '网线未连接' }} ·
                {{ item.speed_mbps ?? '—' }} Mbps</small
              >
            </td>
            <td>
              {{
                item.current.addresses
                  .map((a) => `${a.address}/${a.prefix}`)
                  .join(', ') || '—'
              }}
            </td>
            <td>
              {{ item.configured.method || '未配置'
              }}<small class="muted block">{{
                item.configured.addresses
                  .map((a) => `${a.address}/${a.prefix}`)
                  .join(', ')
              }}</small>
            </td>
            <td>
              {{ item.current.gateway || '—'
              }}<small class="muted block">{{
                item.current.dns.join(', ') || '无 DNS'
              }}</small>
            </td>
            <td>
              <button
                v-if="isAdmin()"
                class="btn"
                :disabled="busy || !!pending"
                @click="edit(item)"
              >
                配置网口
              </button>
            </td>
          </tr>
          <tr v-if="!loading && !interfaces.length">
            <td colspan="6" class="empty">
              {{ error ? '网口信息不可用' : '未发现有线网口' }}
            </td>
          </tr>
        </tbody>
      </table>
    </div>
    <form v-if="editing" class="admin-form" @submit.prevent="apply">
      <h3>配置 {{ form.name }}</h3>
      <fieldset class="operation-group form-grid" :disabled="busy || !!pending">
        <label
          >地址方式<select v-model="form.method">
            <option value="auto">DHCP 自动获取</option>
            <option value="manual">静态 IPv4</option>
          </select></label
        ><label
          >确认窗口（秒）<input
            v-model.number="form.rollback_secs"
            type="number"
            min="10"
            max="300"
            required /></label
        ><template v-if="form.method === 'manual'"
          ><label
            >IPv4 地址<input
              v-model.trim="form.address"
              required
              placeholder="192.168.1.10" /></label
          ><label
            >前缀长度<input
              v-model.number="form.prefix"
              type="number"
              min="1"
              max="30"
              required /></label
          ><label>网关（可选）<input v-model.trim="form.gateway" /></label
          ><label>DNS（最多 3 个，逗号分隔）<input v-model="form.dns" /></label
        ></template>
      </fieldset>
      <button class="btn btn-primary" :disabled="busy || !!pending">
        应用网络配置
      </button>
    </form>
  </section>
  <section class="surface">
    <div class="section-heading">
      <h2>无线网络</h2>
      <button class="btn" :disabled="scanning || busy" @click="scan">
        {{ scanning ? '扫描中…' : '扫描 Wi-Fi' }}
      </button>
    </div>
    <p v-if="wifiError" class="error" role="alert">{{ wifiError }}</p>
    <div class="table-scroll">
      <table>
        <thead>
          <tr>
            <th>SSID</th>
            <th>信号强度</th>
            <th>频率</th>
            <th>操作</th>
          </tr>
        </thead>
        <tbody>
          <tr v-for="(item, index) in wifi" :key="`${item.ssid}-${index}`">
            <td>{{ item.ssid || '隐藏网络' }}</td>
            <td>{{ item.strength }}%</td>
            <td>{{ item.frequency }} MHz</td>
            <td>
              <button
                v-if="isAdmin()"
                class="btn"
                :disabled="busy || !item.ssid"
                @click="ssid = item.ssid"
              >
                选择网络
              </button>
            </td>
          </tr>
          <tr v-if="!wifi.length">
            <td colspan="4" class="empty">
              点击扫描获取附近的 Wi-Fi，也可手动输入 SSID。
            </td>
          </tr>
        </tbody>
      </table>
    </div>
    <form v-if="isAdmin()" class="admin-form" @submit.prevent="connect">
      <fieldset class="operation-group form-grid" :disabled="busy">
        <label>Wi-Fi SSID<input v-model="ssid" required /></label
        ><label
          >Wi-Fi 密码（开放网络留空）<input
            v-model="password"
            type="password"
            minlength="8"
            autocomplete="new-password"
        /></label>
      </fieldset>
      <button class="btn btn-primary" :disabled="busy">
        {{ busy ? '操作中…' : '连接 Wi-Fi' }}
      </button>
    </form>
  </section>
</template>
