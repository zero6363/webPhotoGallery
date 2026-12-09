<script setup lang="ts">
definePageMeta({ layout: false })
useHead({ title: '页面未找到 · 相屿' })

function goHome() {
  navigateTo('/')
}
</script>

<template>
  <NotFoundView
    :code="404"
    title="没有找到这个页面"
    hint="地址可能已经变化，或者这个页面从未存在。回到图库继续浏览吧。"
    @home="goHome"
  />
</template>
