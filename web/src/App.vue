<script setup lang="ts">
import { onBeforeUnmount, onMounted, ref } from 'vue'
import { ApiError, clearToken, loggedIn, login, setToken } from './api'
import ControlPanel from './components/ControlPanel.vue'
import FieldBinding from './components/FieldBinding.vue'
import Monitor from './components/Monitor.vue'
import ScriptEditor from './components/ScriptEditor.vue'
import SystemPanel from './components/SystemPanel.vue'

import InteractionHost from './components/InteractionHost.vue'
import { hasPendingWork, mayLeave } from './composables/interaction'

const tab = ref<'monitor' | 'control' | 'system' | 'scripts' | 'fields'>('monitor')

const username = ref('')
const password = ref('')
const loginError = ref('')
const loggingIn = ref(false)

async function doLogin() {
  if (loggingIn.value) return
  loggingIn.value = true
  loginError.value = ''
  try {
    const token = await login(username.value, password.value)
    setToken(token)
    password.value = ''
  } catch (err) {
    loginError.value = err instanceof ApiError ? err.message : '登录失败'
  } finally {
    loggingIn.value = false
  }
}

async function doLogout() {
  if (await mayLeave()) clearToken()
}
async function switchTab(next: typeof tab.value) {
  if (next !== tab.value && await mayLeave()) tab.value = next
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
  <form v-if="!loggedIn" class="login-page" @submit.prevent="doLogin">
    <h1>后台</h1>
    <input v-model="username" type="text" placeholder="用户名" autocomplete="username" />
    <input v-model="password" type="password" placeholder="密码" autocomplete="current-password" />
    <button class="btn btn-primary" type="submit" :disabled="loggingIn">{{ loggingIn ? '登录中…' : '登录' }}</button>
    <p v-if="loginError" class="error">{{ loginError }}</p>
  </form>

  <template v-else>
    <div class="topbar">
      <h1>后台</h1>
      <div class="tabs">
        <button class="btn" :class="{ active: tab === 'monitor' }" @click="switchTab('monitor')">点位监控</button>
        <button class="btn" :class="{ active: tab === 'control' }" @click="switchTab('control')">站级控制</button>
        <button class="btn" :class="{ active: tab === 'system' }" @click="switchTab('system')">系统管理</button>
        <button class="btn" :class="{ active: tab === 'scripts' }" @click="switchTab('scripts')">脚本管理</button>
        <button class="btn" :class="{ active: tab === 'fields' }" @click="switchTab('fields')">字段映射</button>
      </div>
      <button type="button" class="btn" @click="doLogout">退出登录</button>
    </div>
    <Monitor v-if="tab === 'monitor'" />
    <ControlPanel v-else-if="tab === 'control'" />
    <SystemPanel v-else-if="tab === 'system'" />
    <ScriptEditor v-else-if="tab === 'scripts'" />
    <FieldBinding v-else />
  </template>
</template>

<style scoped>
.login-page {
  max-width: 320px;
  margin: 120px auto 0;
  display: flex;
  flex-direction: column;
  gap: 12px;
  padding: 28px 24px;
  background: var(--bg-alt);
  border: 1px solid var(--border);
  border-radius: 10px;
  box-shadow: 0 0 0 1px rgba(0, 212, 255, 0.08), 0 0 30px rgba(0, 212, 255, 0.12);
}

.login-page h1 {
  text-align: center;
  font-size: 20px;
  text-transform: uppercase;
  letter-spacing: 0.15em;
  margin: 0 0 8px;
  color: var(--accent);
  text-shadow: 0 0 12px var(--accent-glow);
}

.login-page input {
  font: inherit;
  padding: 9px 10px;
  border: 1px solid var(--border);
  border-radius: 6px;
  background: var(--bg);
  color: var(--text);
}

.error {
  color: var(--warn);
  font-size: 13px;
}

.topbar {
  display: flex;
  align-items: center;
  gap: 16px;
  padding: 14px 20px;
  max-width: 960px;
  margin: 0 auto;
  border-bottom: 1px solid var(--border);
  box-shadow: 0 1px 0 0 rgba(0, 212, 255, 0.15);
}

.topbar h1 {
  font-size: 16px;
  margin: 0;
  white-space: nowrap;
  text-transform: uppercase;
  letter-spacing: 0.15em;
  color: var(--accent);
  text-shadow: 0 0 10px var(--accent-glow);
}

.tabs {
  display: flex;
  gap: 4px;
  flex: 1;
}

</style>
