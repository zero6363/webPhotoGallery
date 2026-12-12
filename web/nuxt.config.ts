export default defineNuxtConfig({
  modules: ['@nuxt/ui'],
  css: ['~/assets/css/main.css'],
  ssr: false,
  devtools: { enabled: false },
  colorMode: {
    preference: 'light',
    fallback: 'light',
    classSuffix: '',
    storage: 'cookie',
    storageKey: 'nuxt-color-mode',
    cookieAttrs: {
      maxAge: 31536000,
      path: '/',
      sameSite: 'lax'
    }
  },
  compatibilityDate: '2025-01-01',
  fonts: {
    providers: {
      google: false,
      googleicons: false,
      bunny: false
    }
  },
  app: {
    head: {
      htmlAttrs: { lang: 'zh-CN' },
      title: '相屿',
      meta: [
        { name: 'viewport', content: 'width=device-width, initial-scale=1, viewport-fit=cover' },
        { name: 'theme-color', content: '#f1f2ec' }
      ],
      link: [
        { rel: 'icon', type: 'image/svg+xml', href: '/icon.svg' },
        { rel: 'icon', type: 'image/x-icon', href: '/favicon.ico' },
        { rel: 'icon', type: 'image/png', href: '/icon.png' }
      ]
    }
  },
  nitro: {
    devProxy: {
      '/api/**': {
        target: 'http://127.0.0.1:55123',
        changeOrigin: true
      }
    }
  },
  vite: {
    server: {
      proxy: {
        '/api': {
          target: 'http://127.0.0.1:55123',
          changeOrigin: true
        }
      }
    }
  }
})
