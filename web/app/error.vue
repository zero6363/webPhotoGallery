<script setup lang="ts">
const props = defineProps<{ error: NuxtError }>()
const isNotFound = computed(() => props.error?.statusCode === 404)
const title = computed(() => (isNotFound.value ? '没有找到这个页面' : '页面暂时打不开'))
const hint = computed(() =>
  isNotFound.value
    ? '地址可能已经变化，或者这个页面从未存在。回到图库继续浏览吧。'
    : '本地服务可能正在重启，稍后再试一次。'
)

useHead({ title: computed(() => (isNotFound.value ? '页面未找到 · 相屿' : '页面暂时打不开 · 相屿')) })

function goHome() {
  clearError({ redirect: '/' })
}
</script>

<template>
  <NotFoundView
    :code="error?.statusCode || 404"
    :title="title"
    :hint="hint"
    @home="goHome"
  />
</template>
