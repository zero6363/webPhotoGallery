export default defineNuxtRouteMiddleware(async (to) => {
  if (!import.meta.client) return

  const path = to.path.replace(/\/+$/, '') || '/'
  const desktopToken = typeof to.query.token === 'string' ? to.query.token : ''
  if (desktopToken && path === '/desktop') {
    localStorage.setItem('gallery.client_token', desktopToken)
    return navigateTo('/desktop', { replace: true })
  }

  const auth = useAuth()
  await auth.refresh()

  function safeRedirect(value: unknown): string | null {
    if (typeof value !== 'string' || !value.startsWith('/') || value.startsWith('//')) return null
    const [pathname] = value.split('?')
    const normalized = (pathname || '/').replace(/\/+$/, '') || '/'
    if (normalized === '/login') return null
    return value
  }

  if (path === '/login') {
    if (!auth.required.value || auth.authed.value) {
      return navigateTo(safeRedirect(to.query.redirect) || '/')
    }
    return
  }
  if (auth.required.value && !auth.authed.value) {
    return navigateTo({ path: '/login', query: { redirect: to.fullPath } })
  }
})
