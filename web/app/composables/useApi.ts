export function useApi() {
  return async <T = unknown>(url: string, opts: Record<string, any> = {}): Promise<T> => {
    const headers = new Headers(opts.headers as HeadersInit | undefined)
    if (import.meta.client) {
      const token = localStorage.getItem('gallery.client_token')
      if (token) headers.set('x-gallery-client', token)
    }
    try {
      return await $fetch<T>(url, { ...opts, headers })
    } catch (error: any) {
      if (error?.response?.status === 401 && import.meta.client) {
        const path = window.location.pathname
        if (path !== '/login') window.location.href = '/login'
      }
      throw error
    }
  }
}
