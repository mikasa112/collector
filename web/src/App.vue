<script setup lang="ts">
import {
  computed,
  defineAsyncComponent,
  onBeforeUnmount,
  onMounted,
  ref,
  type Component,
} from 'vue'
import {
  ApiError,
  clearToken,
  currentRole,
  loggedIn,
  isAdmin,
  login,
  setToken,
} from './api'
import InteractionHost from './components/InteractionHost.vue'
import NavIcon from './components/NavIcon.vue'
import PageLoading from './components/PageLoading.vue'
import PageError from './components/PageError.vue'
import { hasPendingWork, mayLeave } from './composables/interaction'
import { projectInfo, refreshProjectInfo } from './composables/project'
type Page = {
  id: string
  label: string
  desc: string
  icon: string
  load: () => Promise<{ default: Component }>
}
type Group = { label: string; icon: string; children: string[] }
const pages: Page[] = [
  {
    id: 'overview',
    label: '运行总览',
    icon: 'overview',
    desc: '站点功率、荷电状态、控制单元与最近事件一览。',
    load: () => import('./components/Overview.vue'),
  },
  {
    id: 'monitor',
    label: '点位监控',
    icon: 'monitor',
    desc: '实时采集数据、设备连接与点位操作。',
    load: () => import('./components/Monitor.vue'),
  },
  {
    id: 'events',
    label: '事件记录',
    icon: 'log',
    desc: '运行事件、控制命令与保护动作的记录。',
    load: () => import('./components/EventLog.vue'),
  },
  {
    id: 'alarms',
    label: '告警历史',
    icon: 'alarms',
    desc: '查询设备告警、恢复状态与发生记录。',
    load: () => import('./components/AlarmHistory.vue'),
  },
  {
    id: 'control',
    label: '状态与操作',
    icon: 'status',
    desc: '站级运行状态、控制模式与启停操作。',
    load: () => import('./components/ControlStatus.vue'),
  },
  {
    id: 'tariff',
    label: '电价时段',
    icon: 'tariff',
    desc: '尖峰平谷时段划分，供削峰填谷策略使用。',
    load: () => import('./components/TariffEditor.vue'),
  },
  {
    id: 'curves',
    label: '计划曲线',
    icon: 'curves',
    desc: '按日期执行的有功功率计划。',
    load: () => import('./components/CurveEditor.vue'),
  },
  {
    id: 'commands',
    label: '批量下发',
    icon: 'commands',
    desc: '按 ID 或 Key 下发设备命令，逐项查看接受回执。',
    load: () => import('./components/BatchCommands.vue'),
  },
  {
    id: 'fields',
    label: '字段映射',
    icon: 'fields',
    desc: '连接策略逻辑字段与设备实际点位。',
    load: () => import('./components/FieldBinding.vue'),
  },
  {
    id: 'scripts',
    label: '脚本管理',
    icon: 'scripts',
    desc: '管理采集与控制脚本，安全保存每一次变更。',
    load: () => import('./components/ScriptEditor.vue'),
  },
  {
    id: 'system',
    label: '设备与服务',
    icon: 'system',
    desc: '设备配置、服务维护与配置备份。',
    load: () => import('./components/SystemPanel.vue'),
  },
  {
    id: 'project',
    label: '项目信息',
    icon: 'project',
    desc: '项目资料、额定参数与控制台品牌。',
    load: () => import('./components/ProjectSettings.vue'),
  },
  {
    id: 'network',
    label: '网络管理',
    icon: 'network',
    desc: '有线网口配置、Wi-Fi 扫描与连接。',
    load: () => import('./components/NetworkSettings.vue'),
  },
  {
    id: 'users',
    label: '用户管理',
    icon: 'users',
    desc: '账号、角色与访问权限管理。',
    load: () => import('./components/UserManagement.vue'),
  },
]
const byId = Object.fromEntries(pages.map((p) => [p.id, p]))
/** 侧栏结构：单页直达，相近功能归入二级菜单。 */
const nav: (string | Group)[] = [
  'overview',
  { label: '运行监视', icon: 'monitor', children: ['monitor', 'events', 'alarms'] },
  {
    label: '站级控制',
    icon: 'control',
    children: ['control', 'tariff', 'curves', 'commands'],
  },
  { label: '配置管理', icon: 'data', children: ['fields', 'scripts', 'system'] },
  { label: '系统设置', icon: 'settings', children: ['project', 'network', 'users'] },
]
const groupOf = (id: string) =>
  nav.find((n): n is Group => typeof n !== 'string' && n.children.includes(id))
const adminPages = new Set(['users', 'commands', 'system', 'scripts'])
const allowed = (id: string) => !adminPages.has(id) || isAdmin()
const visiblePages = computed(() => pages.filter((p) => allowed(p.id)))
const brandTitle = computed(
  () => projectInfo.value?.title || projectInfo.value?.name || 'COLLECTOR',
)
const brandSubtitle = computed(
  () => projectInfo.value?.name || '工业数据与能源控制',
)
onMounted(() => {
  refreshProjectInfo().catch(() => {})
})
const components = Object.fromEntries(
  pages.map((p) => [
    p.id,
    defineAsyncComponent<Component>({
      loader: p.load,
      loadingComponent: PageLoading,
      errorComponent: PageError,
      delay: 100,
      timeout: 20000,
    }),
  ]),
)
/** 旧书签兼容：原“事件中心”等入口已并入新菜单。 */
const ALIASES: Record<string, string> = {}
function fromHash() {
  const id = location.hash.slice(1)
  const resolved = ALIASES[id] ?? id
  return byId[resolved] ? resolved : 'overview'
}
const tab = ref(fromHash())
const active = computed(() => byId[tab.value]!)
const activeGroup = computed(() => groupOf(tab.value))
/** 可见的侧栏条目：按权限过滤子页，没有可见子页的分组整体隐藏。 */
const visibleNav = computed(() =>
  nav.flatMap((n): (string | Group)[] => {
    if (typeof n === 'string') return allowed(n) ? [n] : []
    const children = n.children.filter(allowed)
    return children.length ? [{ ...n, children }] : []
  }),
)
const STORE_KEY = 'collector.nav.expanded'
function loadExpanded(): Set<string> {
  try {
    const raw = localStorage.getItem(STORE_KEY)
    if (raw) return new Set(JSON.parse(raw) as string[])
  } catch {
    /* 浏览器存储不可用时使用默认展开状态 */
  }
  return new Set(nav.flatMap((n) => (typeof n === 'string' ? [] : [n.label])))
}
const expanded = ref(loadExpanded())
function toggleGroup(label: string) {
  const next = new Set(expanded.value)
  if (next.has(label)) next.delete(label)
  else next.add(label)
  expanded.value = next
  try {
    localStorage.setItem(STORE_KEY, JSON.stringify([...next]))
  } catch {
    /* 忽略 */
  }
}
const isOpen = (g: Group) =>
  expanded.value.has(g.label) || activeGroup.value?.label === g.label
const menuOpen = ref(false)
const collapsed = ref(false)
const search = ref('')
const results = computed(() => {
  const q = search.value.trim().toLowerCase()
  return visiblePages.value.filter(
    (p) =>
      p.label.toLowerCase().includes(q) ||
      p.desc.toLowerCase().includes(q) ||
      (groupOf(p.id)?.label.includes(q) ?? false),
  )
})
function onSearchEnter() {
  const first = results.value[0]
  if (first) switchTab(first.id)
}
const username = ref(''),
  password = ref(''),
  loginError = ref(''),
  loggingIn = ref(false)
const showPassword = ref(false)
const roleName = computed(
  () =>
    ({ user: '只读用户', admin: '管理员', super_admin: '超级管理员' })[
      currentRole.value ?? 'user'
    ],
)
async function doLogin() {
  if (loggingIn.value) return
  loggingIn.value = true
  loginError.value = ''
  try {
    setToken(await login(username.value, password.value))
    password.value = ''
  } catch (err) {
    loginError.value =
      err instanceof ApiError ? err.message : '登录失败，请检查网络连接'
  } finally {
    loggingIn.value = false
  }
}
async function doLogout() {
  if (await mayLeave()) {
    clearToken()
    menuOpen.value = false
  }
}
async function switchTab(next: string) {
  if (!allowed(next)) return
  if (next !== tab.value && !(await mayLeave())) return
  tab.value = next
  history.replaceState(null, '', `#${next}`)
  search.value = ''
  menuOpen.value = false
}
function onHashChange() {
  const next = fromHash()
  if (next !== tab.value) switchTab(next)
}
function beforeUnload(event: BeforeUnloadEvent) {
  if (hasPendingWork()) {
    event.preventDefault()
    event.returnValue = ''
  }
}
onMounted(() => {
  window.addEventListener('beforeunload', beforeUnload)
  window.addEventListener('hashchange', onHashChange)
})
onBeforeUnmount(() => {
  window.removeEventListener('beforeunload', beforeUnload)
  window.removeEventListener('hashchange', onHashChange)
})
</script>

<template>
  <InteractionHost />
  <div v-if="!loggedIn" class="login-screen">
    <section class="login-story">
      <a class="brand" href="#"
        ><img
          v-if="projectInfo?.logo_url"
          class="brand-logo"
          :src="projectInfo.logo_url"
          alt="项目 Logo"
        /><span v-else class="brand-mark">C</span
        ><span
          >{{ brandTitle }}<small>{{ brandSubtitle }}</small></span
        ></a
      >
      <div class="story-copy">
        <div class="eyebrow">CONNECTED INTELLIGENCE</div>
        <h1>连接每个设备。<br />掌控每一刻。</h1>
        <p>从现场数据到站级决策，<br />在一个工作空间里，洞察、调度、管理。</p>
      </div>
      <div class="circuit" aria-hidden="true">
        <div class="orbit orbit-one"></div>
        <div class="orbit orbit-two"></div>
        <div class="circuit-core">C<span>COLLECTOR</span></div>
        <span class="circuit-node node-a">DATA</span
        ><span class="circuit-node node-b">CONTROL</span
        ><span class="circuit-node node-c">DEVICE</span>
      </div>
      <span class="story-footer">EDGE CONNECTED. OPERATIONS SIMPLIFIED.</span>
    </section>
    <section class="login-side">
      <form class="login-form" @submit.prevent="doLogin">
        <span class="eyebrow">WORKSPACE ACCESS</span>
        <h2>欢迎回来</h2>
        <p class="muted">登录 {{ brandTitle }} 管理控制台</p>
        <label for="username">用户名</label
        ><input
          id="username"
          v-model="username"
          autocomplete="username"
          placeholder="请输入用户名"
          required
          autofocus
        />
        <label for="password">密码</label>
        <div class="password-field">
          <input
            id="password"
            v-model="password"
            :type="showPassword ? 'text' : 'password'"
            autocomplete="current-password"
            placeholder="请输入密码"
            required
          /><button
            type="button"
            :aria-pressed="showPassword"
            @click="showPassword = !showPassword"
          >
            {{ showPassword ? '隐藏' : '显示' }}
          </button>
        </div>
        <p v-if="loginError" class="error" role="alert">{{ loginError }}</p>
        <button class="btn btn-primary login-submit" :disabled="loggingIn">
          {{ loggingIn ? '正在验证身份…' : '登录工作空间' }}
        </button>
        <p class="login-note">
          使用已分配的账号访问系统。<br />如需开通权限，请联系系统管理员。
        </p>
      </form>
      <small class="login-copyright">COLLECTOR / OPERATIONS CONSOLE</small>
    </section>
  </div>
  <div v-else class="app-shell" :class="{ collapsed, 'menu-open': menuOpen }">
    <button
      v-if="menuOpen"
      class="sidebar-backdrop"
      aria-label="关闭导航"
      @click="menuOpen = false"
    ></button>
    <aside id="navigation" class="sidebar">
      <a class="brand" href="#overview" @click.prevent="switchTab('overview')"
        ><img
          v-if="projectInfo?.logo_url"
          class="brand-logo"
          :src="projectInfo.logo_url"
          alt="项目 Logo"
        /><span v-else class="brand-mark">C</span
        ><span class="brand-text"
          >{{ brandTitle }}<small>{{ brandSubtitle }}</small></span
        ></a
      >
      <nav aria-label="主导航">
        <template v-for="item in visibleNav" :key="typeof item === 'string' ? item : item.label">
          <button
            v-if="typeof item === 'string'"
            class="nav-item"
            :class="{ selected: tab === item }"
            :aria-current="tab === item ? 'page' : undefined"
            :title="byId[item].label"
            @click="switchTab(item)"
          >
            <NavIcon class="nav-icon" :name="byId[item].icon" /><span
              class="nav-label"
              >{{ byId[item].label }}</span
            >
          </button>
          <div
            v-else
            class="nav-section"
            :class="{
              open: isOpen(item),
              current: activeGroup?.label === item.label,
            }"
          >
            <button
              class="nav-item nav-parent"
              :aria-expanded="isOpen(item)"
              :title="item.label"
              @click="collapsed ? switchTab(item.children[0]) : toggleGroup(item.label)"
            >
              <NavIcon class="nav-icon" :name="item.icon" /><span
                class="nav-label"
                >{{ item.label }}</span
              ><NavIcon class="nav-caret" name="chevron" :size="14" />
            </button>
            <div v-show="isOpen(item)" class="nav-children">
              <button
                v-for="id in item.children"
                :key="id"
                class="nav-child"
                :class="{ selected: tab === id }"
                :aria-current="tab === id ? 'page' : undefined"
                @click="switchTab(id)"
              >
                {{ byId[id].label }}
              </button>
            </div>
            <div class="nav-flyout" role="menu" :aria-label="item.label">
              <div class="nav-flyout-title">{{ item.label }}</div>
              <button
                v-for="id in item.children"
                :key="id"
                role="menuitem"
                :class="{ selected: tab === id }"
                @click="switchTab(id)"
              >
                {{ byId[id].label }}
              </button>
            </div>
          </div>
        </template>
      </nav>
      <div class="sidebar-bottom">
        <div class="user-chip">
          <span class="user-avatar">{{ (currentRole ?? 'U').slice(0, 1).toUpperCase() }}</span
          ><span class="user-meta">{{ roleName }}<small>已登录</small></span>
          <button class="icon-button" title="退出登录" aria-label="退出登录" @click="doLogout">
            <NavIcon name="logout" :size="16" />
          </button>
        </div>
        <button
          class="collapse-button"
          :aria-expanded="!collapsed"
          :aria-label="collapsed ? '展开导航' : '收起导航'"
          :title="collapsed ? '展开导航' : '收起导航'"
          @click="collapsed = !collapsed"
        >
          <NavIcon :name="collapsed ? 'expand' : 'collapse'" :size="16" />
          <span>收起导航</span>
        </button>
      </div>
    </aside>
    <div class="workspace-main">
      <header class="app-header">
        <button
          class="icon-button mobile-menu"
          aria-label="打开导航"
          aria-controls="navigation"
          :aria-expanded="menuOpen"
          @click="menuOpen = !menuOpen"
        >
          <NavIcon name="menu" :size="20" />
        </button>
        <nav class="breadcrumb" aria-label="当前位置">
          <template v-if="activeGroup"
            ><span class="crumb">{{ activeGroup.label }}</span
            ><NavIcon class="crumb-sep" name="chevron" :size="12"
          /></template>
          <strong>{{ active.label }}</strong>
        </nav>
        <div class="header-tools">
          <div class="menu-search">
            <NavIcon name="search" :size="16" />
            <input
              v-model="search"
              aria-label="搜索功能菜单"
              placeholder="搜索功能…"
              @keydown.escape="search = ''"
              @keydown.enter="onSearchEnter"
            />
            <div v-if="search.trim()" class="search-results">
              <button
                v-for="page in results"
                :key="page.id"
                @click="switchTab(page.id)"
              >
                <NavIcon :name="page.icon" :size="16" /><span
                  >{{ page.label
                  }}<small v-if="groupOf(page.id)">{{
                    groupOf(page.id)!.label
                  }}</small></span
                >
              </button>
              <p v-if="!results.length">没有匹配的功能</p>
            </div>
          </div>
          <span class="role-badge">{{ roleName }}</span>
        </div>
      </header>
      <main id="main-content" class="main-content">
        <div v-if="tab !== 'monitor'" class="page-heading">
          <h1>{{ active.label }}</h1>
          <p>{{ active.desc }}</p>
        </div>
        <p v-if="!allowed(tab)" class="error-banner" role="alert">
          此功能需要管理员权限，请选择其他功能或使用管理员账号登录。
        </p>
        <component
          v-else
          :is="components[tab]"
          v-on="tab === 'overview' ? { navigate: switchTab } : {}"
        />
      </main>
    </div>
  </div>
</template>
