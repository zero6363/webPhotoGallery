<script setup lang="ts">
definePageMeta({ layout: 'blank' })
useHead({ title: '登录 · 相屿' })

const auth = useAuth()
const route = useRoute()
const password = ref('')
const show = ref(false)
const submitting = ref(false)

async function redirectIfNoPassword() {
  await auth.refresh()
  if (auth.checked.value && (!auth.required.value || auth.authed.value)) {
    await navigateTo(targetAfterLogin(), { replace: true })
  }
}

onMounted(redirectIfNoPassword)

function targetAfterLogin() {
  const redirect = route.query.redirect
  if (typeof redirect === 'string' && redirect.startsWith('/') && !redirect.startsWith('//')) {
    const [pathname] = redirect.split('?')
    const normalized = (pathname || '/').replace(/\/+$/, '') || '/'
    if (normalized !== '/login') return redirect
  }
  return '/'
}

async function submit() {
  if (!password.value || submitting.value) return
  submitting.value = true
  try {
    await auth.login(password.value)
    await navigateTo(targetAfterLogin())
  } catch {
    // 错误信息由 useAuth 提供
  } finally {
    submitting.value = false
  }
}
</script>

<template>
  <div class="login-page">
    <div class="login-theme">
      <ThemeSwitch />
    </div>
    <form class="login-card" @submit.prevent="submit">
      <div class="login-logo" aria-hidden="true">
        <svg viewBox="0 0 32 32" fill="none">
          <circle cx="16" cy="7.4" r="1.7" fill="currentColor" />
          <path d="M5.8 22.3c3.3-1.5 6.7-2.2 10.2-2.2s6.9.7 10.2 2.2" stroke="currentColor" stroke-width="1.9" stroke-linecap="round" />
          <path d="M8.9 18.1c1.3-3.6 3.9-6.4 7.1-6.4s5.8 2.8 7.1 6.4" stroke="currentColor" stroke-width="1.9" stroke-linecap="round" />
          <path d="M10.8 25.1c1.7-.6 3.4-.9 5.2-.9s3.5.3 5.2.9" stroke="currentColor" stroke-width="1.5" stroke-linecap="round" opacity=".72" />
        </svg>
      </div>
      <h1 class="login-title">相屿</h1>
      <p class="login-hint">输入访问密码，继续浏览本地图库</p>
      <p class="login-sub">本地优先 · 原图不出机</p>

      <label class="login-field">
        <UIcon name="i-lucide-lock" />
        <input
          v-model="password"
          :type="show ? 'text' : 'password'"
          placeholder="访问密码"
          autocomplete="current-password"
          autofocus
        />
        <button type="button" class="login-eye" :aria-label="show ? '隐藏密码' : '显示密码'" @click="show = !show">
          <UIcon :name="show ? 'i-lucide-eye-off' : 'i-lucide-eye'" />
        </button>
      </label>

      <p v-if="auth.error" class="login-error" role="alert" aria-live="assertive">{{ auth.error }}</p>
      <p v-else-if="!password" class="login-empty">输入访问密码后即可进入本机图库</p>

      <button type="submit" class="login-submit" :disabled="!password || submitting">
        <UIcon v-if="!password && !submitting" name="i-lucide-lock" />
        <UIcon v-else-if="submitting" name="i-lucide-loader-circle" class="animate-spin" />
        <span>{{ submitting ? '正在验证…' : '进入图库' }}</span>
      </button>

      <p class="login-foot">密码保存在本机配置中，不会上传到任何服务器</p>
    </form>
  </div>
</template>
