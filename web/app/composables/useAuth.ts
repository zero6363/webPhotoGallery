let authRefreshInFlight: Promise<void> | null = null

export function useAuth() {
  const required = useState<boolean>('auth.required', () => false)
  const authed = useState<boolean>('auth.authed', () => true)
  const checked = useState<boolean>('auth.checked', () => false)
  const version = useState<string>('auth.version', () => '')
  const error = useState<string>('auth.error', () => '')
  const api = useApi()

  async function refresh(force = false) {
    if (!import.meta.client) return
    if (checked.value && !force) return
    // 路由中间件和 AppShell 会在首屏同时调用；共享同一个探测请求。
    if (!force && authRefreshInFlight) return authRefreshInFlight
    const task = (async () => {
      try {
        const headers = new Headers()
        const token = localStorage.getItem('gallery.client_token')
        if (token) headers.set('x-gallery-client', token)
        // 先读公开配置里的 password_enabled：未开启密码时不必再请求认证状态。
        const publicConfig = await $fetch<{ password_enabled?: boolean; version?: string }>(
          '/api/config',
          { headers }
        )
        if (publicConfig?.password_enabled === false) {
          required.value = false
          authed.value = true
          version.value = publicConfig.version || version.value
          checked.value = true
          return
        }
        const data = await $fetch<{ required: boolean; authed: boolean; version: string }>(
          '/api/auth/status',
          { headers }
        )
        required.value = data.required
        authed.value = data.authed
        version.value = data.version
      } catch {
        required.value = true
        authed.value = false
      } finally {
        checked.value = true
      }
    })()
    if (!force) authRefreshInFlight = task
    try {
      await task
    } finally {
      if (authRefreshInFlight === task) authRefreshInFlight = null
    }
  }

  async function login(password: string) {
    error.value = ''
    try {
      await $fetch('/api/auth/login', { method: 'POST', body: { password } })
      authed.value = true
      required.value = true
      checked.value = true
    } catch (e: any) {
      error.value = e?.data?.message || e?.message || '登录失败'
      throw e
    }
  }

  async function logout() {
    try {
      await api('/api/auth/logout', { method: 'POST' })
    } finally {
      authed.value = false
      await navigateTo('/login')
    }
  }

  return { required, authed, checked, version, error, refresh, login, logout }
}
