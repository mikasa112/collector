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
import PageLoading from './components/PageLoading.vue'
import PageError from './components/PageError.vue'
import { hasPendingWork, mayLeave } from './composables/interaction'
import { projectInfo, refreshProjectInfo } from './composables/project'
const pages = [
  {
    id: 'overview',
    label: '运行总览',
    icon: '◈',
    group: '工作空间',
    desc: '掌握站点状态，让每一次决策都有依据。',
    load: () => import('./components/Overview.vue'),
  },
  {
    id: 'monitor',
    label: '点位监控',
    icon: '⌁',
    group: '工作空间',
    desc: '实时采集数据、设备连接与点位操作。',
    load: () => import('./components/Monitor.vue'),
  },
  {
    id: 'control',
    label: '站级控制',
    icon: '◎',
    group: '工作空间',
    desc: '运行调度、电价时段与功率计划。',
    load: () => import('./components/ControlPanel.vue'),
  },
  {
    id: 'events',
    label: '事件中心',
    icon: '≡',
    group: '工作空间',
    desc: '追踪运行事件、控制命令与保护告警。',
    load: () => import('./components/EventLog.vue'),
  },
  {
    id: 'fields',
    label: '字段映射',
    icon: '⇄',
    group: '配置管理',
    desc: '连接策略逻辑字段与设备实际点位。',
    load: () => import('./components/FieldBinding.vue'),
  },
  {
    id: 'scripts',
    label: '脚本管理',
    icon: '⌘',
    group: '配置管理',
    desc: '管理采集与控制脚本，安全保存每一次变更。',
    load: () => import('./components/ScriptEditor.vue'),
  },
  {
    id: 'system',
    label: '系统管理',
    icon: '⚙',
    group: '配置管理',
    desc: '设备配置、服务维护与配置备份。',
    load: () => import('./components/SystemPanel.vue'),
  },
]
pages.push(
  {
    id: 'alarms',
    label: '告警历史',
    icon: '⚑',
    group: '工作空间',
    desc: '查询设备告警、恢复状态与发生记录。',
    load: () => import('./components/AlarmHistory.vue'),
  },
  {
    id: 'commands',
    label: '批量下发',
    icon: '↗',
    group: '工作空间',
    desc: '按 ID 或 Key 下发设备命令，逐项查看接受回执。',
    load: () => import('./components/BatchCommands.vue'),
  },
  {
    id: 'users',
    label: '用户管理',
    icon: '♙',
    group: '配置管理',
    desc: '账号、角色与访问权限管理。',
    load: () => import('./components/UserManagement.vue'),
  },
  {
    id: 'project',
    label: '项目信息',
    icon: '▣',
    group: '配置管理',
    desc: '项目资料、额定参数与控制台品牌。',
    load: () => import('./components/ProjectSettings.vue'),
  },
  {
    id: 'network',
    label: '网络管理',
    icon: '⌁',
    group: '配置管理',
    desc: '有线网口配置、Wi-Fi 扫描与连接。',
    load: () => import('./components/NetworkSettings.vue'),
  },
)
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
const tab = ref(
  pages.some((p) => p.id === location.hash.slice(1))
    ? location.hash.slice(1)
    : 'overview',
)
const active = computed(() => pages.find((p) => p.id === tab.value)!)
const menuOpen = ref(false)
const collapsed = ref(false)
const search = ref('')
const results = computed(() =>
  visiblePages.value.filter((p) => p.label.includes(search.value.trim())),
)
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
function beforeUnload(event: BeforeUnloadEvent) {
  if (hasPendingWork()) {
    event.preventDefault()
    event.returnValue = ''
  }
}
onMounted(() => window.addEventListener('beforeunload', beforeUnload))
onBeforeUnmount(() => window.removeEventListener('beforeunload', beforeUnload))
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
      <div class="workspace-label">
        <span class="workspace-avatar">C</span
        ><span>站点工作空间<small>Operations workspace</small></span>
      </div>
      <nav aria-label="主导航">
        <template v-for="group in ['工作空间', '配置管理']" :key="group"
          ><div class="nav-group">{{ group }}</div>
          <button
            v-for="page in visiblePages.filter((p) => p.group === group)"
            :key="page.id"
            class="nav-item"
            :class="{ selected: tab === page.id }"
            :aria-current="tab === page.id ? 'page' : undefined"
            :title="page.label"
            @click="switchTab(page.id)"
          >
            <span class="nav-icon" aria-hidden="true">{{ page.icon }}</span
            ><span class="nav-label">{{ page.label }}</span>
          </button></template
        >
      </nav>
      <div class="sidebar-bottom">
        <div class="environment">
          <span class="environment-icon">◇</span
          ><span>边缘控制平台<small>Collector Console</small></span>
        </div>
        <button
          class="collapse-button"
          :aria-expanded="!collapsed"
          aria-label="折叠或展开侧栏"
          @click="collapsed = !collapsed"
        >
          {{ collapsed ? '»' : '«' }} <span>收起导航</span>
        </button>
      </div>
    </aside>
    <div class="workspace-main">
      <header class="app-header">
        <button
          class="btn mobile-menu"
          aria-label="打开导航"
          aria-controls="navigation"
          :aria-expanded="menuOpen"
          @click="menuOpen = !menuOpen"
        >
          ☰
        </button>
        <div class="breadcrumb">
          工作空间 <span>/</span> <strong>{{ active.label }}</strong>
        </div>
        <div class="header-tools">
          <div class="menu-search">
            <span aria-hidden="true">⌕</span
            ><input
              v-model="search"
              aria-label="搜索功能菜单"
              placeholder="搜索功能菜单…"
              @keydown.escape="search = ''"
            />
            <div v-if="search.trim()" class="search-results">
              <button
                v-for="page in results"
                :key="page.id"
                @click="switchTab(page.id)"
              >
                {{ page.icon }}　{{ page.label }}
              </button>
              <p v-if="!results.length">没有匹配的功能</p>
            </div>
          </div>
          <span class="role-badge">{{ roleName }}</span
          ><button class="btn logout" @click="doLogout">退出登录</button>
        </div>
      </header>
      <main id="main-content" class="main-content">
        <div v-if="tab !== 'monitor'" class="page-heading">
          <div>
            <div class="eyebrow">COLLECTOR / {{ tab.toUpperCase() }}</div>
            <h1>{{ active.label }}</h1>
            <p>{{ active.desc }}</p>
          </div>
          <span class="page-tag">工作控制台</span>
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
      <footer class="app-footer">
        <span>COLLECTOR <span class="muted">/ 工业数据与能源控制</span></span
        ><span>边缘连接 · 高效协同</span>
      </footer>
    </div>
  </div>
</template>
