export default defineNuxtRouteMiddleware(async (to) => {
  if (!import.meta.client) return
  const auth = useAuth()
  await auth.refresh()

  function safeRedirect(value: unknown): string | null {
    if (typeof value !== 'string' || !value.startsWith('/') || value.startsWith('//')) return null
    return value
  }

  if (to.path === '/login') {
    if (!auth.required.value || auth.authed.value) {
      return navigateTo(safeRedirect(to.query.redirect) || '/')
    }
    return
  }
  if (auth.required.value && !auth.authed.value) {
    return navigateTo({ path: '/login', query: { redirect: to.fullPath } })
  }
})
