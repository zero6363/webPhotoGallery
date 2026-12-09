<script setup lang="ts">
defineProps<{
  code?: number | string
  title: string
  hint: string
}>()

const emit = defineEmits<{ home: [] }>()
const router = useRouter()
</script>

<template>
  <div class="error-page">
    <div class="error-brand">
      <span class="brand-mark" aria-hidden="true">
        <svg viewBox="0 0 32 32" fill="none">
          <circle cx="16" cy="7.4" r="1.7" fill="currentColor" />
          <path d="M5.8 22.3c3.3-1.5 6.7-2.2 10.2-2.2s6.9.7 10.2 2.2" stroke="currentColor" stroke-width="1.9" stroke-linecap="round" />
          <path d="M8.9 18.1c1.3-3.6 3.9-6.4 7.1-6.4s5.8 2.8 7.1 6.4" stroke="currentColor" stroke-width="1.9" stroke-linecap="round" />
          <path d="M10.8 25.1c1.7-.6 3.4-.9 5.2-.9s3.5.3 5.2.9" stroke="currentColor" stroke-width="1.5" stroke-linecap="round" opacity=".72" />
        </svg>
      </span>
      <span>
        <strong>相屿</strong>
        <small>LOCAL GALLERY</small>
      </span>
    </div>

    <main class="error-card">
      <p class="page-eyebrow"><UIcon name="i-lucide-compass" /> {{ code || 404 }}</p>
      <h1>{{ title }}</h1>
      <p class="error-hint">{{ hint }}</p>
      <div class="error-actions">
        <NuxtLink to="/" class="error-primary" @click.prevent="emit('home')">
          <UIcon name="i-lucide-images" /> 回到图片库
        </NuxtLink>
        <button type="button" class="ghost-btn" @click="router.back()">
          <UIcon name="i-lucide-arrow-left" /> 返回上一页
        </button>
      </div>
      <div class="error-links">
        <NuxtLink to="/archives"><UIcon name="i-lucide-archive" /> 压缩包图库</NuxtLink>
        <NuxtLink to="/favorites"><UIcon name="i-lucide-heart" /> 收藏目录</NuxtLink>
      </div>
    </main>

    <p class="error-foot">所有索引、缩略图和原文件都留在本机</p>
  </div>
</template>
