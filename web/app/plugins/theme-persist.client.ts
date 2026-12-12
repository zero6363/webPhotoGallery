/**
 * 主题现在存 cookie：cookie 不区分端口，桌面客户端和浏览器换端口后仍能记住。
 * 旧版本用的是 localStorage，升级后首次打开时把旧偏好迁移过来；没有旧偏好
 * 就使用 nuxt.config 里的日间默认值。
 */
export default defineNuxtPlugin(() => {
  const hasCookie = document.cookie
    .split(';')
    .some(item => item.trim().startsWith('nuxt-color-mode='))
  if (hasCookie) return

  try {
    const legacy = localStorage.getItem('nuxt-color-mode')
    if (legacy === 'light' || legacy === 'dark') {
      useColorMode().preference = legacy
    }
  } catch {
    // 隐私模式或 WebView 禁用存储时保持默认日间主题
  }
})
