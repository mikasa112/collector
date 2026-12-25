import { ref } from 'vue'

const TOKEN_KEY = 'collector_token'

export interface ObjResponse<T> {
  status: number
  msg?: string
  data?: T
}

export function getToken(): string | null {
  return localStorage.getItem(TOKEN_KEY)
}

export type Role = 'user' | 'admin' | 'super_admin'

// JWT 的 role 声明是后端登录时签发的 snake_case 字符串，这里只做展示层的按钮显隐，
// 后端路由仍会用 require_role 做最终校验，解码失败（token 损坏/过期）一律当无角色处理。
function decodeRole(token: string | null): Role | null {
  if (!token) return null
  try {
    const payload = token.split('.')[1]
    const base64 = payload.replace(/-/g, '+').replace(/_/g, '/')
    const json = decodeURIComponent(
      atob(base64)
        .split('')
        .map((c) => '%' + c.charCodeAt(0).toString(16).padStart(2, '0'))
        .join(''),
    )
    const claims = JSON.parse(json)
    return (claims.role as Role) ?? null
  } catch {
    return null
  }
}

// 全局登录态：整个前端只有一处登录入口（App.vue），登录成功或 token 失效时
// 这里统一更新，其它页面只需读取 loggedIn/currentRole，不用各自维护一份状态。
export const loggedIn = ref(!!getToken())
export const currentRole = ref<Role | null>(decodeRole(getToken()))

export function isAdmin(): boolean {
  return currentRole.value === 'admin' || currentRole.value === 'super_admin'
}

export function setToken(token: string) {
  localStorage.setItem(TOKEN_KEY, token)
  loggedIn.value = true
  currentRole.value = decodeRole(token)
}

export function clearToken() {
  localStorage.removeItem(TOKEN_KEY)
  loggedIn.value = false
  currentRole.value = null
}

export class ApiError extends Error {
  status: number
  constructor(status: number, message: string) {
    super(message)
    this.status = status
  }
}

async function responseJson(res: Response) {
  try {
    return await res.json()
  } catch {
    throw new ApiError(
      res.status,
      res.status === 404
        ? '当前后端未提供此接口（系统和网络管理仅支持 Linux）'
        : `服务返回了无法识别的响应（HTTP ${res.status}）`,
    )
  }
}

async function request<T>(path: string, init?: RequestInit): Promise<T> {
  const headers = new Headers(init?.headers)
  const token = getToken()
  if (token) {
    headers.set('Authorization', `Bearer ${token}`)
  }
  const res = await fetch(path, { ...init, headers })
  if (res.status === 401) {
    clearToken()
  }
  const body: ObjResponse<T> = await responseJson(res)
  if (!res.ok || body.status >= 400) {
    throw new ApiError(body.status ?? res.status, body.msg ?? '请求失败')
  }
  return body.data as T
}

interface ListResponseBody<T> {
  status: number
  err_msg?: string
  data?: T[]
  total?: number
}

// 列表接口（ListResponse）和其它接口（ObjResponse）响应体字段不同（data 是数组、err_msg 而非 msg），
// 但出错时后端统一走 Code::write 渲染 ObjResponse，所以这里兼容读取 msg/err_msg 两种错误字段。
async function listRequest<T>(
  path: string,
  init?: RequestInit,
): Promise<{ data: T[]; total: number }> {
  const headers = new Headers(init?.headers)
  const token = getToken()
  if (token) {
    headers.set('Authorization', `Bearer ${token}`)
  }
  const res = await fetch(path, { ...init, headers })
  if (res.status === 401) {
    clearToken()
  }
  const body: ListResponseBody<T> & { msg?: string } = await responseJson(res)
  if (!res.ok || body.status >= 400) {
    throw new ApiError(
      body.status ?? res.status,
      body.msg ?? body.err_msg ?? '请求失败',
    )
  }
  return { data: body.data ?? [], total: body.total ?? 0 }
}

export function login(username: string, password: string): Promise<string> {
  return request<string>('/v1/login', {
    method: 'POST',
    headers: { 'Content-Type': 'application/json' },
    body: JSON.stringify({ username, password }),
  })
}

export function getConfig(): Promise<string> {
  return request<string>('/v1/system/config')
}

export function putConfig(
  content: string,
  expected_content: string,
): Promise<void> {
  return request<void>('/v1/system/config', {
    method: 'PUT',
    headers: { 'Content-Type': 'application/json' },
    body: JSON.stringify({ content, expected_content }),
  })
}

export interface BackupInfo {
  name: string
  created_at: string
  size: number
}

export function listBackups(): Promise<BackupInfo[]> {
  return request<BackupInfo[]>('/v1/system/backups')
}

export function restoreBackup(
  name: string,
  expected_content: string,
): Promise<void> {
  return request<void>(
    `/v1/system/backups/${encodeURIComponent(name)}/restore`,
    {
      method: 'POST',
      headers: { 'Content-Type': 'application/json' },
      body: JSON.stringify({ expected_content }),
    },
  )
}

export function restart(): Promise<void> {
  return request<void>('/v1/system/restart', { method: 'POST' })
}

export interface UnitStatus {
  active_state: string
}

export function getStatus(): Promise<UnitStatus> {
  return request<UnitStatus>('/v1/system/status')
}

export interface ScriptEntry {
  path: string
  is_dir: boolean
  size: number
  modified: string
}

export function listScripts(): Promise<ScriptEntry[]> {
  return request<ScriptEntry[]>('/v1/system/scripts')
}

export function getScript(path: string): Promise<string> {
  return request<string>(
    `/v1/system/scripts/file?path=${encodeURIComponent(path)}`,
  )
}

export function saveScript(
  path: string,
  content: string,
  expected_content: string,
): Promise<void> {
  return request<void>('/v1/system/scripts/file', {
    method: 'PUT',
    headers: { 'Content-Type': 'application/json' },
    body: JSON.stringify({ path, content, expected_content }),
  })
}

export function createScript(path: string, content: string): Promise<void> {
  return request<void>('/v1/system/scripts/file', {
    method: 'POST',
    headers: { 'Content-Type': 'application/json' },
    body: JSON.stringify({ path, content }),
  })
}

export function deleteScript(
  path: string,
  expected_content: string,
): Promise<void> {
  return request<void>(
    `/v1/system/scripts/file?path=${encodeURIComponent(path)}`,
    {
      method: 'DELETE',
      headers: { 'Content-Type': 'application/json' },
      body: JSON.stringify({ expected_content }),
    },
  )
}

export interface PointDefinition {
  id: number
  key: string
  name: string
  name_en: string
  kind: 'yc' | 'yx' | 'yk' | 'yt' | 'other'
  writable: boolean
  unit?: string | null
  words?: Record<string, { zh: string; en: string }> | null
}
export function listDevicePoints(dev: string): Promise<PointDefinition[]> {
  return request<PointDefinition[]>(
    `/v1/devices/${encodeURIComponent(dev)}/points`,
  )
}

export function listDevices(): Promise<string[]> {
  return request<string[]>('/v1/devices')
}

// 与后端 collector-api/src/models/field_binding.rs::PointKind 的变体名一一对应，
// 序列化为字符串 "Id"/"Key"/"Name"（该枚举没有 rename_all，走 serde 默认命名）。
export type PointKind = 'Id' | 'Key' | 'Name'

export interface FieldBindingView {
  field_key: string
  name: string
  direction: 'read' | 'write' | 'read_write'
  dev_id: string
  point_kind: PointKind
  point_value: string
  is_override: boolean
  updated_by?: string
}

export function listFieldBindings(): Promise<{
  data: FieldBindingView[]
  total: number
}> {
  return listRequest<FieldBindingView>('/v1/field_binding/list')
}

export interface SetFieldBindingParams {
  field_key: string
  dev_id: string
  point_kind: PointKind
  point_value: string
}

export function setFieldBinding(params: SetFieldBindingParams): Promise<void> {
  return request<void>('/v1/field_binding', {
    method: 'PUT',
    headers: { 'Content-Type': 'application/json' },
    body: JSON.stringify(params),
  })
}

export function resetFieldBinding(fieldKey: string): Promise<void> {
  return request<void>(
    `/v1/field_binding?field_key=${encodeURIComponent(fieldKey)}`,
    {
      method: 'DELETE',
    },
  )
}

export interface SetPointParam {
  dev_id: string
  point_id: number
  value: number | number[]
}

// 对应后端 POST /v1/data/set（需要 admin 角色），value 为数字或数字数组
export interface CommandReceipt {
  items: {
    index: number
    id: number
    device: string
    status: 'accepted' | 'rejected'
    error: string | null
  }[]
}

export async function setPoints(points: SetPointParam[]): Promise<void> {
  const receipt = await request<CommandReceipt>('/v1/data/set', {
    method: 'POST',
    headers: { 'Content-Type': 'application/json' },
    body: JSON.stringify({ points }),
  })
  const rejected = receipt.items.filter((item) => item.status === 'rejected')
  if (rejected.length) {
    throw new ApiError(
      409,
      `已接受 ${receipt.items.length - rejected.length} 项，拒绝 ${rejected.length} 项：${rejected.map((item) => item.error).join('；')}`,
    )
  }
}

export interface ConfigState {
  config_path: string
  active_script_dir: string
  restart_required: boolean
}
export function getConfigState(): Promise<ConfigState> {
  return request<ConfigState>('/v1/system/config-state')
}

// ---------------------------------------------------------------- 站级控制（/v1/control/*）

export interface ControlUnit {
  id: string
  /** 0 在线 1 离线 2 故障 3 未绑定 */
  health: number
  reason: string | null
  p: number | null
  q: number | null
  soc: number | null
  p_alloc: number | null
  q_alloc: number | null
  running: boolean | null
  off_grid: boolean | null
  /** 最高告警等级：0 无，1 告警，2 禁充/禁放，3 禁充禁放并锁存 */
  alarm_level: number
  alarms: string[]
  chg_blocked: boolean
  dis_blocked: boolean
  block_reasons: string[]
  /** 配置了 BMS 时数据是否可用；未配置为 null */
  bms_available: boolean | null
  cell_v_min: number | null
  cell_v_max: number | null
  cell_t_max: number | null
  /** 单元声明没有电池数据（battery_data: none） */
  no_battery_data: boolean
}

export interface ControlStatus {
  ready: boolean
  /** 0 就地 1 远程 */
  authority: number
  /** 0 手动 1 自动 */
  mode: number
  /** 0 停机 1 启动中 2 运行 3 停机中 4 故障 */
  run_state: number
  auto_strategy: number
  plan_source: number
  plan_p: number | null
  target_p: number | null
  target_q: number | null
  station_p: number | null
  station_q: number | null
  soc: number | null
  protect_latched: boolean
  protect_code: number
  estop_active: boolean
  safe_zero_active: boolean
  safe_zero_remaining_s: number
  off_grid: boolean | null
  grid_mode_mismatch: boolean
  /** 0 空闲 1 切换中 2 成功 3 失败 */
  grid_switch_state: number
  standby_enable: boolean
  standby_units: number
  soc_min: number
  soc_max: number
  p_set: number
  q_set: number
  soc_balance_ctrl: number
  antireflux_enable: boolean
  pfr_enable: boolean
  agc_enable: boolean
  avc_enable: boolean
  cmd_last_id: number
  cmd_last_point: number
  /** 0 无 1 执行中 2 已确认 3 失败 4 部分成功 5 结果未知 */
  cmd_last_status: number
  cmd_last_error: number
  config_version: number
  rated_p_kw: number
  /** 是否配置了关口电表；没有时防逆流、一次调频、需量控制不可用 */
  has_grid_meter: boolean
  auto_permitted: boolean
  auto_blockers: string[]
  units: ControlUnit[]
}

export function getControlStatus(): Promise<ControlStatus> {
  return request<ControlStatus>('/v1/control/status')
}

/**
 * 写 emu 点位。与北向、Lua 共用一套准入规则，被拒绝时抛出 ApiError（含原因）。
 * 回执只表示已接受，执行结果看状态中的 cmd_last_*。
 */
export function writeEmu(point_id: number, value: number): Promise<void> {
  return setPoints([{ dev_id: 'emu', point_id, value }])
}

export type PeriodType = 'sharp' | 'peak' | 'flat' | 'valley'

export interface TariffPeriod {
  start: string
  end: string
  period_type: PeriodType
}

export interface Prices {
  sharp: number | null
  peak: number | null
  flat: number | null
  valley: number | null
}

export interface Tariff {
  periods: TariffPeriod[]
  prices: Prices
}

export function getTariff(): Promise<Tariff> {
  return request<Tariff>('/v1/control/tariff')
}

export function putTariff(tariff: Tariff): Promise<void> {
  return request<void>('/v1/control/tariff', {
    method: 'PUT',
    headers: { 'Content-Type': 'application/json' },
    body: JSON.stringify(tariff),
  })
}

export type CurveRule =
  | { kind: 'weekdays'; days: number[] }
  | { kind: 'dates'; dates: string[] }

export interface CurveSegment {
  start: string
  end: string
  p_kw: number
}

export interface PlanCurve {
  id: number
  name: string
  enabled: boolean
  rule: CurveRule
  segments: CurveSegment[]
}

export function listCurves(): Promise<{ data: PlanCurve[]; total: number }> {
  return listRequest<PlanCurve>('/v1/control/curves')
}

export function createCurve(
  curve: Omit<PlanCurve, 'id'>,
): Promise<{ id: number }> {
  return request<{ id: number }>('/v1/control/curves', {
    method: 'POST',
    headers: { 'Content-Type': 'application/json' },
    body: JSON.stringify(curve),
  })
}

export function updateCurve(curve: PlanCurve): Promise<void> {
  return request<void>(`/v1/control/curves/${curve.id}`, {
    method: 'PUT',
    headers: { 'Content-Type': 'application/json' },
    body: JSON.stringify(curve),
  })
}

export function deleteCurve(id: number): Promise<void> {
  return request<void>(`/v1/control/curves/${id}`, { method: 'DELETE' })
}

export type EventKind =
  | 'command'
  | 'mode'
  | 'protect'
  | 'run'
  | 'unit'
  | 'system'
export type EventLevel = 'info' | 'warn' | 'alarm'

export interface ControlEvent {
  id: number
  at: string
  kind: EventKind
  level: EventLevel
  message: string
}

export interface EventFilter {
  before?: number
  kind?: EventKind
  min_level?: EventLevel
  limit?: number
}

export function listEvents(
  filter: EventFilter = {},
): Promise<{ data: ControlEvent[]; total: number }> {
  const q = new URLSearchParams()
  for (const [k, v] of Object.entries(filter)) {
    if (v !== undefined && v !== '') q.set(k, String(v))
  }
  const qs = q.toString()
  return listRequest<ControlEvent>(`/v1/control/events${qs ? `?${qs}` : ''}`)
}

// Administration APIs: request() supplies the same JWT/error handling as existing pages.
const jsonBody = (method: string, body?: unknown): RequestInit => ({
  method,
  headers: { 'Content-Type': 'application/json' },
  ...(body === undefined ? {} : { body: JSON.stringify(body) }),
})
export interface UserSummary {
  id: number
  account: string
  name: string | null
  role: Role
  created_at: string
  updated_at: string
}
export interface UserDraft {
  name?: string
  username: string
  password: string
  role: Role
}
export function listUsers() {
  return listRequest<UserSummary>('/v1/user/list')
}
export function createUser(body: UserDraft) {
  return request<void>('/v1/user', jsonBody('POST', body))
}
export function updateUser(
  id: number,
  body: { name?: string; password?: string; role?: Role },
) {
  return request<void>(`/v1/user/${id}`, jsonBody('PUT', body))
}
export function deleteUser(id: number) {
  return request<void>(`/v1/user/${id}`, { method: 'DELETE' })
}
export interface AlarmEntry {
  id: number
  alarm_code: number
  alarm_name: string
  alarm_dev: string
  alarm_level: number
  alarm_status: number
  created_by: string | null
  created_at: string
  updated_at: string
}
export interface AlarmFilter {
  page: number
  size: number
  alarm_dev?: string
  alarm_name?: string
  sort_by: string
  order: string
}
export function listAlarms(filter: AlarmFilter) {
  const params = new URLSearchParams()
  Object.entries(filter).forEach(([key, value]) => {
    if (value !== undefined && value !== '') params.set(key, String(value))
  })
  return listRequest<AlarmEntry>(`/v1/alarm/list?${params}`)
}
export interface ProjectInfo {
  name: string | null
  title: string | null
  version: string | null
  rated_power_kw: number | null
  rated_energy_kwh: number | null
  software_version: string
  logo_url: string | null
}
export function getProjectInfo() {
  return request<ProjectInfo>('/v1/project/info')
}
export function updateProjectInfo(
  body: Partial<Omit<ProjectInfo, 'software_version' | 'logo_url'>>,
) {
  return request<void>('/v1/project/info', jsonBody('PUT', body))
}
export function uploadProjectLogo(file: File) {
  const body = new FormData()
  body.append('logo', file)
  return request<void>('/v1/project/logo', { method: 'POST', body })
}
export function deleteProjectLogo() {
  return request<void>('/v1/project/logo', { method: 'DELETE' })
}
export interface WifiNetwork {
  ssid: string
  strength: number
  frequency: number
}
export interface Ipv4Info {
  method: string | null
  addresses: { address: string; prefix: number }[]
  gateway: string | null
  dns: string[]
}
export interface EthernetInterface {
  name: string
  mac: string
  state: string
  carrier: boolean
  speed_mbps: number | null
  connection: string | null
  configured: Ipv4Info
  current: Ipv4Info
}
export interface EthernetDraft {
  name: string
  method: 'auto' | 'manual'
  address?: string
  prefix?: number
  gateway?: string
  dns: string[]
  rollback_secs: number
}
export function scanWifi() {
  return listRequest<WifiNetwork>('/v1/network/wifi_scan')
}
export function connectWifi(ssid: string, password?: string) {
  return request<void>(
    '/v1/network/wifi_connect',
    jsonBody('POST', { ssid, ...(password ? { password } : {}) }),
  )
}
export function listEthernet() {
  return listRequest<EthernetInterface>('/v1/network/ethernet')
}
export function applyEthernet(body: EthernetDraft) {
  return request<{ rollback_secs: number }>(
    '/v1/network/ethernet',
    jsonBody('POST', body),
  )
}
export function confirmEthernet() {
  return request<void>('/v1/network/ethernet/confirm', { method: 'POST' })
}
export type PointWrite = { dev_id: string; value: number | number[] } & (
  | { point_id: number; point_key?: never }
  | { point_key: string; point_id?: never }
)
export function submitPoints(points: PointWrite[]) {
  return request<CommandReceipt>('/v1/data/set', jsonBody('POST', { points }))
}
