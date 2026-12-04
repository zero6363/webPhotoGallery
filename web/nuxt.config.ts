export default defineNuxtConfig({
  modules: ['@nuxt/ui'],
  css: ['~/assets/css/main.css'],
  ssr: false,
  devtools: { enabled: false },
  colorMode: {
    preference: 'dark',
    fallback: 'dark',
    classSuffix: ''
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
      title: '光影库',
      meta: [
        { name: 'viewport', content: 'width=device-width, initial-scale=1, viewport-fit=cover' },
        { name: 'theme-color', content: '#0a0c10' }
      ]
    }
  },
  nitro: {
    devProxy: {
      '/api': {
        target: 'http://127.0.0.1:55123',
        changeOrigin: true
      }
    }
  }
})
