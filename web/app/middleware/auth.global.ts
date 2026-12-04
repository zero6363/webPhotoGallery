export default defineNuxtRouteMiddleware(async (to) => {
  if (!import.meta.client) return
  const auth = useAuth()
  await auth.refresh()

  if (to.path === '/login') {
    if (!auth.required.value || auth.authed.value) return navigateTo('/')
    return
  }
  if (auth.required.value && !auth.authed.value) {
    return navigateTo('/login')
  }
})
