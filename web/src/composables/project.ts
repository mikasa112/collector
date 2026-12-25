import { ref } from 'vue'
import { getProjectInfo, type ProjectInfo } from '../api'
export const projectInfo = ref<ProjectInfo | null>(null)
export async function refreshProjectInfo() {
  const data = await getProjectInfo()
  // Restrict logo requests to the project's own resource endpoint.
  projectInfo.value = {
    ...data,
    logo_url: data.logo_url?.startsWith('/v1/project/logo?')
      ? `${data.logo_url}&refresh=${Date.now()}`
      : null,
  }
  document.title = `${data.title || data.name || 'Collector'} · 管理控制台`
  return projectInfo.value
}
