<script setup lang="ts">
const colorMode = useColorMode()
const isDark = computed(() => colorMode.value !== 'light')

function setTheme(mode: 'light' | 'dark') {
  colorMode.preference = mode
}
</script>

<template>
  <div class="theme-switch" role="group" aria-label="主题">
    <button
      type="button"
      :class="{ 'is-active': !isDark }"
      :aria-pressed="!isDark"
      aria-label="使用白天模式"
      title="白天模式"
      @click="setTheme('light')"
    >
      <UIcon name="i-lucide-sun" />
    </button>
    <button
      type="button"
      :class="{ 'is-active': isDark }"
      :aria-pressed="isDark"
      aria-label="使用黑天模式"
      title="黑天模式"
      @click="setTheme('dark')"
    >
      <UIcon name="i-lucide-moon" />
    </button>
  </div>
  <button
    type="button"
    class="theme-toggle-mobile"
    :aria-label="isDark ? '切换到白天模式' : '切换到黑天模式'"
    :title="isDark ? '切换到白天模式' : '切换到黑天模式'"
    @click="setTheme(isDark ? 'light' : 'dark')"
  >
    <UIcon :name="isDark ? 'i-lucide-sun' : 'i-lucide-moon'" />
  </button>
</template>
