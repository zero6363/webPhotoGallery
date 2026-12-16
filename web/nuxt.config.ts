export default defineNuxtConfig({
  modules: ['@nuxt/ui'],
  css: ['~/assets/css/main.css'],
  ssr: false,
  devtools: { enabled: false },
  // 图标全部走本地 @iconify-json/lucide：扫描源码用到的图标打进 client bundle，
  // 并关闭到 api.iconify.design 的运行时回退，避免弱网/国内网络下首屏被外网图标请求拖慢。
  icon: {
    clientBundle: {
      scan: true
    },
    fallbackToApi: false
  },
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
