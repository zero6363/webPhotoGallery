<script setup lang="ts">
definePageMeta({ layout: 'blank' })
useHead({ title: '登录 · 光影库' })

const auth = useAuth()
const route = useRoute()
const colorMode = useColorMode()
const isDark = computed(() => colorMode.value !== 'light')
const password = ref('')
const show = ref(false)
const submitting = ref(false)

function toggleTheme() {
  colorMode.preference = isDark.value ? 'light' : 'dark'
}

function targetAfterLogin() {
  const redirect = route.query.redirect
  if (typeof redirect === 'string' && redirect.startsWith('/') && !redirect.startsWith('//')) return redirect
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
    <UTooltip :text="isDark ? '切换到浅色主题' : '切换到深色主题'">
      <button class="icon-btn login-theme" type="button" :aria-label="isDark ? '切换到浅色主题' : '切换到深色主题'" @click="toggleTheme">
        <UIcon :name="isDark ? 'i-lucide-sun' : 'i-lucide-moon'" />
      </button>
    </UTooltip>
    <form class="login-card" @submit.prevent="submit">
      <div class="login-logo">
        <UIcon name="i-lucide-aperture" />
      </div>
      <h1 class="login-title">光影库</h1>
      <p class="login-hint">输入访问密码，继续浏览本地图库</p>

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

      <p v-if="auth.error" class="login-error">{{ auth.error }}</p>

      <button type="submit" class="login-submit" :disabled="!password || submitting">
        <UIcon v-if="submitting" name="i-lucide-loader-circle" class="animate-spin" />
        <span>{{ submitting ? '正在验证…' : '进入图库' }}</span>
      </button>

      <p class="login-foot">密码保存在本机配置中，不会上传到任何服务器</p>
    </form>
  </div>
</template>
