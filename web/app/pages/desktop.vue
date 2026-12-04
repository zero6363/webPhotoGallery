<script setup lang="ts">
definePageMeta({ layout: 'client' })
useHead({ title: '客户端设置 · 光影库' })

const colorMode = useColorMode()
const isDark = computed(() => colorMode.value !== 'light')

function toggleTheme() {
  colorMode.preference = isDark.value ? 'light' : 'dark'
}
</script>

<template>
  <div class="client-shell">
    <header class="client-topbar">
      <div class="brand">
        <span class="brand-mark"><UIcon name="i-lucide-aperture" /></span>
        <span class="brand-text">
          <strong>光影库</strong>
          <small>DESKTOP SETTINGS</small>
        </span>
      </div>
      <div class="client-top-actions">
        <span class="client-mode"><UIcon name="i-lucide-monitor-cog" /> 桌面客户端</span>
        <UTooltip :text="isDark ? '切换到浅色主题' : '切换到深色主题'">
          <button class="icon-btn" type="button" :aria-label="isDark ? '切换到浅色主题' : '切换到深色主题'" @click="toggleTheme">
            <UIcon :name="isDark ? 'i-lucide-sun' : 'i-lucide-moon'" />
          </button>
        </UTooltip>
      </div>
    </header>

    <main class="client-main">
      <SettingsPanel mode="desktop" />
    </main>
  </div>
</template>
