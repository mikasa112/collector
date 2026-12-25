<script setup lang="ts">
import { computed, onMounted, ref } from 'vue'
import {
  createUser,
  currentRole,
  deleteUser,
  isAdmin,
  listUsers,
  updateUser,
  type Role,
  type UserDraft,
  type UserSummary,
} from '../api'
import {
  confirmAction,
  mayLeave,
  notifySuccess,
  useEditorGuard,
} from '../composables/interaction'
const users = ref<UserSummary[]>([]),
  loading = ref(false),
  busy = ref(false),
  error = ref(''),
  formError = ref(''),
  filter = ref('')
const editing = ref<number | 'new' | null>(null)
const draft = ref<UserDraft>({
    username: '',
    name: '',
    password: '',
    role: 'user',
  }),
  baseline = ref('')
const dirty = computed(
  () =>
    editing.value !== null && JSON.stringify(draft.value) !== baseline.value,
)
const roles: Record<Role, string> = {
  user: '普通用户',
  admin: '管理员',
  super_admin: '超级管理员',
}
const availableRoles = computed(() =>
  currentRole.value === 'super_admin'
    ? Object.entries(roles)
    : [['user', roles.user]],
)
const filtered = computed(() =>
  users.value.filter((u) =>
    `${u.account} ${u.name ?? ''}`
      .toLowerCase()
      .includes(filter.value.trim().toLowerCase()),
  ),
)
const canManage = (u: UserSummary) =>
  currentRole.value === 'super_admin' || (isAdmin() && u.role === 'user')
async function load() {
  if (!isAdmin() || loading.value) return
  loading.value = true
  error.value = ''
  try {
    users.value = (await listUsers()).data
  } catch (e) {
    error.value = (e as Error).message
  } finally {
    loading.value = false
  }
}
async function edit(user?: UserSummary) {
  if (!isAdmin() || (user && !canManage(user)) || !(await mayLeave())) return
  draft.value = {
    username: user?.account ?? '',
    name: user?.name ?? '',
    password: '',
    role: user?.role ?? 'user',
  }
  baseline.value = JSON.stringify(draft.value)
  editing.value = user?.id ?? 'new'
  formError.value = ''
}
async function cancel() {
  if (await mayLeave()) {
    editing.value = null
    draft.value.password = ''
  }
}
async function save() {
  if (busy.value || editing.value === null || !isAdmin()) return false
  const body = { ...draft.value, username: draft.value.username.trim() }
  if (
    (!body.username && editing.value === 'new') ||
    ((editing.value === 'new' || body.password) && body.password.length < 6)
  ) {
    formError.value = '请填写账号，密码至少 6 位；修改时密码留空表示不变。'
    return false
  }
  busy.value = true
  formError.value = ''
  try {
    if (editing.value === 'new') await createUser(body)
    else
      await updateUser(editing.value, {
        name: body.name,
        role: body.role,
        ...(body.password ? { password: body.password } : {}),
      })
    editing.value = null
    draft.value.password = ''
    notifySuccess('用户已保存')
    await load()
    return true
  } catch (e) {
    formError.value = (e as Error).message
    return false
  } finally {
    busy.value = false
  }
}
async function remove(user: UserSummary) {
  if (busy.value || !canManage(user) || !(await mayLeave())) return
  if (!(await confirmAction(`确认删除账号 ${user.account}？`, '删除用户')))
    return
  busy.value = true
  error.value = ''
  try {
    await deleteUser(user.id)
    if (editing.value === user.id) editing.value = null
    notifySuccess('用户已删除')
    await load()
  } catch (e) {
    error.value = (e as Error).message
  } finally {
    busy.value = false
  }
}
useEditorGuard({ dirty, busy, save })
onMounted(load)
</script>
<template>
  <p v-if="!isAdmin()" class="error-banner" role="alert">
    此页面需要管理员权限。
  </p>
  <template v-else>
    <section class="surface">
      <div class="section-heading">
        <h2>账号列表</h2>
        <div class="actions">
          <button class="btn" :disabled="loading || busy" @click="load">
            刷新</button
          ><button class="btn btn-primary" :disabled="busy" @click="edit()">
            新增用户
          </button>
        </div>
      </div>
      <p class="hint">
        管理员可管理普通用户；超级管理员可管理全部角色。最后一个超级管理员受后端保护。
      </p>
      <input
        v-model="filter"
        aria-label="搜索用户"
        placeholder="搜索账号或姓名"
      />
      <p v-if="error" class="error" role="alert">{{ error }}</p>
      <p v-if="loading" role="status">正在加载用户…</p>
      <div class="table-scroll">
        <table>
          <thead>
            <tr>
              <th>账号</th>
              <th>姓名</th>
              <th>角色</th>
              <th>创建时间</th>
              <th>操作</th>
            </tr>
          </thead>
          <tbody>
            <tr v-for="user in filtered" :key="user.id">
              <td>{{ user.account }}</td>
              <td>{{ user.name || '—' }}</td>
              <td>{{ roles[user.role] }}</td>
              <td>{{ user.created_at }}</td>
              <td>
                <div class="actions">
                  <button
                    class="btn"
                    :disabled="busy || !canManage(user)"
                    @click="edit(user)"
                  >
                    编辑</button
                  ><button
                    class="btn btn-danger"
                    :disabled="busy || !canManage(user)"
                    @click="remove(user)"
                  >
                    删除
                  </button>
                </div>
              </td>
            </tr>
            <tr v-if="!loading && !filtered.length">
              <td colspan="5" class="empty">
                {{ error ? '用户列表不可用，请重试' : '没有匹配的用户' }}
              </td>
            </tr>
          </tbody>
        </table>
      </div>
    </section>
    <form
      v-if="editing !== null"
      class="surface admin-form"
      @submit.prevent="save"
    >
      <h2>
        {{ editing === 'new' ? '新增用户' : '编辑用户' }}
        <span v-if="dirty" class="unsaved">未保存</span>
      </h2>
      <fieldset :disabled="busy" class="operation-group form-grid">
        <label
          >账号<input
            v-model="draft.username"
            required
            :disabled="editing !== 'new'"
            autocomplete="off" /></label
        ><label>姓名<input v-model="draft.name" /></label
        ><label
          >{{ editing === 'new' ? '密码' : '新密码（留空不修改）'
          }}<input
            v-model="draft.password"
            type="password"
            minlength="6"
            :required="editing === 'new'"
            autocomplete="new-password" /></label
        ><label
          >角色<select v-model="draft.role" aria-label="角色">
            <option
              v-for="[value, label] in availableRoles"
              :key="value"
              :value="value"
            >
              {{ label }}
            </option>
          </select></label
        >
      </fieldset>
      <p v-if="formError" class="error" role="alert">{{ formError }}</p>
      <div class="actions">
        <button class="btn btn-primary" :disabled="busy">
          {{ busy ? '保存中…' : '保存用户' }}</button
        ><button class="btn" type="button" :disabled="busy" @click="cancel">
          取消编辑
        </button>
      </div>
    </form>
  </template>
</template>
