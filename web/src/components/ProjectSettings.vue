<script setup lang="ts">
import { computed, onMounted, ref } from 'vue'
import {
  deleteProjectLogo,
  isAdmin,
  updateProjectInfo,
  uploadProjectLogo,
} from '../api'
import { projectInfo, refreshProjectInfo } from '../composables/project'
import {
  confirmAction,
  notifySuccess,
  useEditorGuard,
} from '../composables/interaction'
const form = ref({
  name: '',
  title: '',
  version: '',
  rated_power_kw: '' as number | '',
  rated_energy_kwh: '' as number | '',
})
const baseline = ref(''),
  loaded = ref(false),
  loading = ref(false),
  busy = ref(false),
  error = ref(''),
  file = ref<File | null>(null),
  fileInput = ref<HTMLInputElement>()
const dirty = computed(
  () =>
    loaded.value &&
    (JSON.stringify(form.value) !== baseline.value || file.value !== null),
)
async function load() {
  if (loading.value || dirty.value) return
  loading.value = true
  error.value = ''
  try {
    const p = await refreshProjectInfo()
    form.value = {
      name: p.name ?? '',
      title: p.title ?? '',
      version: p.version ?? '',
      rated_power_kw: p.rated_power_kw ?? '',
      rated_energy_kwh: p.rated_energy_kwh ?? '',
    }
    baseline.value = JSON.stringify(form.value)
    loaded.value = true
  } catch (e) {
    error.value = (e as Error).message
  } finally {
    loading.value = false
  }
}
function chooseFile(event: Event) {
  const input = event.target as HTMLInputElement,
    chosen = input.files?.[0]
  file.value = null
  error.value = ''
  if (!chosen) return
  if (chosen.size > 512 * 1024 || !/\.(png|jpe?g|ico)$/i.test(chosen.name)) {
    error.value = 'Logo 仅支持 PNG、JPEG、ICO，最大 512 KiB。'
    input.value = ''
    return
  }
  file.value = chosen
}
async function save() {
  if (!loaded.value || busy.value || !isAdmin()) return false
  for (const key of ['rated_power_kw', 'rated_energy_kwh'] as const) {
    const value = form.value[key]
    if (
      value !== '' &&
      (!Number.isFinite(value) || value <= 0 || value > 10_000_000)
    ) {
      error.value = '额定功率和能量须大于 0 且不超过 10000000。'
      return false
    }
  }
  busy.value = true
  error.value = ''
  try {
    const f = { ...form.value }
    if (JSON.stringify(f) !== baseline.value) {
      await updateProjectInfo({
        name: f.name,
        title: f.title,
        version: f.version,
        ...(f.rated_power_kw !== ''
          ? { rated_power_kw: f.rated_power_kw }
          : {}),
        ...(f.rated_energy_kwh !== ''
          ? { rated_energy_kwh: f.rated_energy_kwh }
          : {}),
      })
      baseline.value = JSON.stringify(f)
    }
    if (file.value) {
      await uploadProjectLogo(file.value)
      file.value = null
      if (fileInput.value) fileInput.value.value = ''
    }
    const p = await refreshProjectInfo()
    form.value.rated_power_kw = p.rated_power_kw ?? ''
    form.value.rated_energy_kwh = p.rated_energy_kwh ?? ''
    baseline.value = JSON.stringify(form.value)
    notifySuccess('项目信息已更新')
    return true
  } catch (e) {
    error.value = (e as Error).message
    return false
  } finally {
    busy.value = false
  }
}
async function removeLogo() {
  if (
    busy.value ||
    !isAdmin() ||
    !(await confirmAction('确认删除当前项目 Logo？', '删除 Logo'))
  )
    return
  busy.value = true
  error.value = ''
  try {
    await deleteProjectLogo()
    file.value = null
    if (fileInput.value) fileInput.value.value = ''
    await refreshProjectInfo()
    notifySuccess('Logo 已删除')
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
  <form class="surface admin-form" @submit.prevent="save">
    <div class="section-heading">
      <h2>项目资料 <span v-if="dirty" class="unsaved">未保存</span></h2>
      <button
        class="btn"
        type="button"
        :disabled="loading || busy || dirty"
        @click="load"
      >
        重新加载
      </button>
    </div>
    <p v-if="loading" role="status">正在读取项目资料…</p>
    <p v-if="error" class="error" role="alert">{{ error }}</p>
    <fieldset class="operation-group" :disabled="busy || !loaded || !isAdmin()">
      <div class="form-grid">
        <label>项目名称<input v-model="form.name" maxlength="64" /></label
        ><label>控制台标题<input v-model="form.title" maxlength="64" /></label
        ><label>项目版本<input v-model="form.version" maxlength="32" /></label
        ><label
          >程序版本<input
            :value="projectInfo?.software_version || '—'"
            readonly /></label
        ><label
          >额定功率（kW）<input
            v-model.number="form.rated_power_kw"
            type="number"
            step="any"
            min="0.000001"
            max="10000000" /></label
        ><label
          >额定能量（kWh）<input
            v-model.number="form.rated_energy_kwh"
            type="number"
            step="any"
            min="0.000001"
            max="10000000"
        /></label>
      </div>
      <p class="hint">
        名称、标题、版本留空可清除；数值留空保留服务器原值。保存后的标题与 Logo
        会同步到登录页及导航。
      </p>
      <div class="logo-settings">
        <img
          v-if="projectInfo?.logo_url"
          :src="projectInfo.logo_url"
          alt="当前项目 Logo"
        /><span v-else class="brand-mark">C</span
        ><label
          >上传 Logo<input
            ref="fileInput"
            type="file"
            accept=".png,.jpg,.jpeg,.ico"
            @change="chooseFile" /></label
        ><button
          v-if="projectInfo?.logo_url && isAdmin()"
          class="btn btn-danger"
          type="button"
          @click="removeLogo"
        >
          删除 Logo
        </button>
      </div>
      <p class="hint">
        PNG / JPEG / ICO，最大 512 KiB。{{ file ? `待上传：${file.name}` : '' }}
      </p>
      <button v-if="isAdmin()" class="btn btn-primary" :disabled="!dirty">
        {{ busy ? '保存中…' : '保存项目信息' }}
      </button>
    </fieldset>
    <p v-if="!isAdmin()" class="hint">当前账号仅可查看，修改需要管理员权限。</p>
  </form>
</template>
