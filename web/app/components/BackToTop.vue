<script setup lang="ts">
const props = withDefaults(
  defineProps<{
    threshold?: number
    revealDistance?: number
    idleDelay?: number
  }>(),
  {
    threshold: 280,
    revealDistance: 72,
    idleDelay: 1400
  }
)

const visible = ref(false)
const route = useRoute()
let scroller: HTMLElement | null = null
let lastScrollTop = 0
let upwardDistance = 0
let hideTimer: ReturnType<typeof setTimeout> | null = null

function clearHideTimer() {
  if (!hideTimer) return
  clearTimeout(hideTimer)
  hideTimer = null
}

function hide() {
  visible.value = false
  upwardDistance = 0
  clearHideTimer()
}

function scheduleHide() {
  clearHideTimer()
  hideTimer = setTimeout(() => {
    visible.value = false
    upwardDistance = 0
    hideTimer = null
  }, props.idleDelay)
}

function updateVisible() {
  if (!scroller) return
  const top = scroller.scrollTop
  const delta = top - lastScrollTop
  lastScrollTop = top

  if (top <= props.threshold) {
    hide()
    return
  }

  if (delta > 0) {
    // 向下滑立即收起，避免挡住内容。
    hide()
    return
  }

  if (delta < 0) {
    upwardDistance += Math.abs(delta)
    if (upwardDistance >= props.revealDistance) {
      visible.value = true
      scheduleHide()
    } else if (visible.value) {
      scheduleHide()
    }
    return
  }

  // 滚动停止后也会自动收起。
  if (visible.value) scheduleHide()
}

function bindScroller() {
  const next = document.querySelector<HTMLElement>('.main-panel')
  if (next === scroller) return
  scroller?.removeEventListener('scroll', updateVisible)
  scroller = next
  lastScrollTop = scroller?.scrollTop ?? 0
  upwardDistance = 0
  visible.value = false
  clearHideTimer()
  scroller?.addEventListener('scroll', updateVisible, { passive: true })
}

function scrollToTop() {
  hide()
  scroller?.scrollTo({ top: 0, behavior: 'smooth' })
  if (!scroller) window.scrollTo({ top: 0, behavior: 'smooth' })
}

watch(() => route.fullPath, () => hide())

onMounted(async () => {
  await nextTick()
  bindScroller()
  window.addEventListener('focus', bindScroller)
})

onBeforeUnmount(() => {
  scroller?.removeEventListener('scroll', updateVisible)
  window.removeEventListener('focus', bindScroller)
  clearHideTimer()
})
</script>

<template>
  <Transition name="back-to-top">
    <button
      v-if="visible"
      type="button"
      class="back-to-top"
      title="回到顶部"
      aria-label="回到顶部"
      @click="scrollToTop"
    >
      <UIcon name="i-lucide-arrow-up" />
    </button>
  </Transition>
</template>
