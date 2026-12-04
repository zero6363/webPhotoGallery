export function useApi() {
  return async <T = unknown>(url: string, opts: Record<string, any> = {}): Promise<T> => {
    try {
      return await $fetch<T>(url, opts)
    } catch (error: any) {
      if (error?.response?.status === 401 && import.meta.client) {
        const path = window.location.pathname
        if (path !== '/login') window.location.href = '/login'
      }
      throw error
    }
  }
}
