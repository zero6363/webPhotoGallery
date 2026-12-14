<script setup lang="ts">
import type { ArchiveEntry } from '~/composables/useArchiveGallery'
import { trapTabKey } from '~/utils/focusTrap'

const props = withDefaults(
  defineProps<{
    open: boolean
    archiveId: number
    archiveName: string
    archivePath: string
    entries: ArchiveEntry[]
    index: number
    total?: number
    start?: number
    navigating?: boolean
  }>(),
  {
    total: undefined,
    start: 0,
    navigating: false
  }
)

const emit = defineEmits<{
  'update:open': [value: boolean]
  'update:index': [value: number]
  navigate: [delta: number]
}>()

const api = useApi()
const gallery = useGallery()
const loaded = ref(false)
const failed = ref(false)
const thumbFallback = ref(false)
const busy = ref(false)
const infoOpen = ref(false)
const barCollapsed = ref(false)
const actionError = ref('')
const rootRef = ref<HTMLElement | null>(null)
const closeButton = ref<HTMLButtonElement | null>(null)
const collapseButton = ref<HTMLButtonElement | null>(null)
const stageRef = ref<HTMLElement | null>(null)
const mediaRef = ref<HTMLElement | null>(null)
const zoom = ref(1)
// 双击缩放档位：适应屏幕 → 中间档 → 原图 100% → 适应屏幕。
type ZoomStep = 'fit' | 'zoomed' | 'original' | 'custom'
const zoomStep = ref<ZoomStep>('fit')
const panX = ref(0)
const panY = ref(0)
const panning = ref(false)
const naturalWidth = ref(0)
const naturalHeight = ref(0)
const fitScale = ref(1)
const slideshowPlaying = ref(false)
let slideshowTimer: ReturnType<typeof setTimeout> | null = null
let opener: HTMLElement | null = null
let wheelLockedUntil = 0
let touchStart: { x: number; y: number } | null = null
let pinchStart: { distance: number; zoom: number } | null = null
let panStart = { x: 0, y: 0, panX: 0, panY: 0 }
let panPending = false
let panMoved = false
let panPointerId = -1
let suppressClickUntil = 0
let lastTapAt = 0
let lastTapPos = { x: 0, y: 0 }
let lastTouchToggleAt = 0
let touchOnImage = false
const BLANK_CLICK_MS = 350
let blankClickTimer: ReturnType<typeof setTimeout> | null = null
let suppressBlankClickUntil = 0

const current = computed(() => props.entries[props.index] || null)
const displayName = computed(() => fileName(current.value?.name || ''))
const showName = computed(() => gallery.clientConfig.value.lightbox_show_file_name !== false)
const showSize = computed(() => gallery.clientConfig.value.lightbox_show_file_size !== false)
const showDimensions = computed(() => gallery.clientConfig.value.lightbox_show_dimensions !== false)
const captionWidth = computed(() => current.value?.width || naturalWidth.value)
const captionHeight = computed(() => current.value?.height || naturalHeight.value)
const captionHasDimensions = computed(
  () => showDimensions.value && captionWidth.value > 0 && captionHeight.value > 0
)
const captionHasMeta = computed(() => showSize.value || captionHasDimensions.value)
const showCaption = computed(() => !infoOpen.value && (showName.value || captionHasMeta.value))
const src = computed(() => {
  if (!current.value) return ''
  if (thumbFallback.value) {
    return `/api/archives/${props.archiveId}/entries/${current.value.index}/thumb`
  }
  return `/api/archives/${props.archiveId}/entries/${current.value.index}/file`
})
const downloadUrl = computed(() => `${src.value}?dl=1`)
const ext = computed(() => {
  const name = current.value?.name || ''
  const dot = name.lastIndexOf('.')
  return dot >= 0 ? name.slice(dot + 1).toUpperCase() : 'IMAGE'
})
const aspectRatio = computed(() => aspectRatioText(current.value?.width, current.value?.height))
// 包内图片位置：压缩包完整路径 + 条目名，明确这张图来自哪个包、包内叫什么。
const entryPath = computed(() => {
  const name = current.value?.name || ''
  const base = (props.archivePath || '').replace(/[\\/]+$/, '')
  return base ? `${base}\\${name}` : name
})
const modifiedText = computed(() => {
  const value = Number(current.value?.mtime || 0)
  if (!value) return '未知'
  return formatDateTime(new Date(value * 1000).toISOString())
})
const atStart = computed(() => props.start + props.index <= 0)
const totalCount = computed(() => props.total ?? props.entries.length)
const globalIndex = computed(() => props.start + props.index + 1)
const atEnd = computed(() => globalIndex.value >= totalCount.value)
const hasMultiple = computed(() => totalCount.value > 1)
const zoomPercent = computed(() => Math.round(zoom.value * 100))
const previewErrorMessage = computed(() => {
  const value = ext.value.toLowerCase()
  if (['heic', 'heif', 'tif', 'tiff', 'raw', 'cr2', 'nef', 'arw', 'dng', 'psd'].includes(value)) {
    return `浏览器无法直接预览 ${ext.value} 格式`
  }
  return '原图缺失或无法读取'
})
const minZoom = computed(() => (fitScale.value > 0 ? Math.min(1, fitScale.value) : 0.05))
const renderedWidth = computed(() => naturalWidth.value * zoom.value)
const renderedHeight = computed(() => naturalHeight.value * zoom.value)
const canPan = computed(() => {
  const stage = stageRef.value
  if (!stage || !naturalWidth.value || !naturalHeight.value) return false
  return renderedWidth.value > stage.clientWidth + 1 || renderedHeight.value > stage.clientHeight + 1
})
const imageStyle = computed(() => {
  const style: Record<string, string> = {
    transform: `translate3d(${panX.value}px, ${panY.value}px, 0)`,
    cursor: canPan.value ? (panning.value ? 'grabbing' : 'grab') : 'zoom-in'
  }
  if (naturalWidth.value && naturalHeight.value) {
    style.width = `${renderedWidth.value}px`
    style.height = `${renderedHeight.value}px`
  }
  return style
})
const slideshowInterval = computed(() => {
  const value = Number(gallery.clientConfig.value.slideshow_interval_ms)
  return Number.isFinite(value) ? Math.max(300, Math.round(value)) : 3000
})
const slideshowAnimation = computed(() =>
  gallery.clientConfig.value.slideshow_animation === 'none' ? 'none' : 'fade'
)
const slideshowFade = computed(
  () => slideshowPlaying.value && slideshowAnimation.value === 'fade'
)
const slideshowNoAnimation = computed(
  () => slideshowPlaying.value && slideshowAnimation.value === 'none'
)

function close() {
  cancelBlankClose()
  stopSlideshow()
  emit('update:open', false)
}

async function toggleBar() {
  barCollapsed.value = !barCollapsed.value
  await nextTick()
  collapseButton.value?.focus()
}

function measureStage() {
  const stage = stageRef.value
  if (!stage) return null
  const style = getComputedStyle(stage)
  const width =
    stage.clientWidth -
    parseFloat(style.paddingLeft || '0') -
    parseFloat(style.paddingRight || '0')
  const height =
    stage.clientHeight -
    parseFloat(style.paddingTop || '0') -
    parseFloat(style.paddingBottom || '0')
  if (width <= 0 || height <= 0) return null
  return { width, height }
}

function calculateFitScale() {
  if (!naturalWidth.value || !naturalHeight.value) return 1
  const stage = measureStage()
  if (!stage) return fitScale.value
  return Math.min(2, stage.width / naturalWidth.value, stage.height / naturalHeight.value)
}

function fitToScreen() {
  if (!current.value || !naturalWidth.value || !naturalHeight.value) return
  cancelBlankClose()
  fitScale.value = calculateFitScale()
  zoom.value = fitScale.value
  zoomStep.value = 'fit'
  panX.value = 0
  panY.value = 0
  panning.value = false
}

function resetView() {
  cancelBlankClose()
  zoom.value = fitScale.value > 0 ? fitScale.value : 1
  zoomStep.value = 'fit'
  panX.value = 0
  panY.value = 0
  panning.value = false
}

function clampZoom(next: number) {
  return Math.min(4, Math.max(minZoom.value, next))
}

function setZoom(next: number, step: ZoomStep = 'custom') {
  if (!current.value) return
  zoom.value = clampZoom(next)
  zoomStep.value = step
  if (zoom.value <= minZoom.value + 0.001) {
    panX.value = 0
    panY.value = 0
  }
}

function zoomBy(delta: number) {
  setZoom(zoom.value + delta)
}

function onImageLoad(event: Event) {
  const image = event.currentTarget as HTMLImageElement
  naturalWidth.value = image.naturalWidth
  naturalHeight.value = image.naturalHeight
  const stage = measureStage()
  if (stage) {
    fitScale.value = Math.min(2, stage.width / naturalWidth.value, stage.height / naturalHeight.value)
  }
  fitToScreen()
  loaded.value = true
}

function onImageError() {
  if (!thumbFallback.value) {
    thumbFallback.value = true
    loaded.value = false
    return
  }
  failed.value = true
}

// 双击三态：适应屏幕 → 中间档 → 原图 100% → 适应屏幕。
// 常规大图（适应屏幕小于 100%）的中间档取适应屏幕与 100% 的中点，避免一下跳到 200%；
// 小图 fit 可能 >=1，没有“中点”可放大，仍沿用原来的 2~4 倍档。
function zoomedScale() {
  const fit = fitScale.value || 1
  if (fit < 1) return Math.min(4, Math.max(minZoom.value, (fit + 1) / 2))
  return Math.min(4, Math.max(2, fit * 2))
}

function toggleZoom() {
  cancelBlankClose()
  if (!naturalWidth.value || !naturalHeight.value) return
  panX.value = 0
  panY.value = 0
  panning.value = false
  if (zoomStep.value === 'fit') {
    setZoom(zoomedScale(), 'zoomed')
  } else if (zoomStep.value === 'zoomed') {
    setZoom(1, 'original')
  } else {
    // 'original' 档或手动缩放的 'custom' 中间态：回到适应屏幕。
    fitToScreen()
  }
}

function onDoubleClick(event: MouseEvent) {
  const target = event.target as HTMLElement | null
  // 空白区双击由 click 计数统一处理，这里只处理图片本身。
  if (!target?.closest('.archive-viewer-img')) return
  cancelBlankClose()
  // 触摸端已经自行识别双击；浏览器合成的 dblclick 不要再切一档。
  if (Date.now() - lastTouchToggleAt < 400) return
  toggleZoom()
}

function panLimit() {
  const stage = measureStage()
  if (!stage) return { x: 0, y: 0 }
  return {
    x: Math.max(0, (renderedWidth.value - stage.width) / 2 + (renderedWidth.value > stage.width ? 24 : 0)),
    y: Math.max(0, (renderedHeight.value - stage.height) / 2 + (renderedHeight.value > stage.height ? 24 : 0))
  }
}

function startPan(event: PointerEvent) {
  if (!current.value || !canPan.value) return
  const target = event.target as HTMLElement | null
  if (!target?.closest('.archive-viewer-img')) return
  // pointerdown 不立即 preventDefault / 捕获指针：轻微抖动不应进入拖拽，
  // 否则 pointerup 会被重定向到 media，触发“点空白关闭”。移动超过阈值才真正平移。
  panPending = true
  panMoved = false
  panPointerId = event.pointerId
  panStart = {
    x: event.clientX,
    y: event.clientY,
    panX: panX.value,
    panY: panY.value
  }
}

function movePan(event: PointerEvent) {
  if (!panPending || event.pointerId !== panPointerId) return
  // 双指捏合期间不要同时平移，避免缩放和位移互相抢手势。
  if (pinchStart) return
  const dx = event.clientX - panStart.x
  const dy = event.clientY - panStart.y
  if (!panning.value && Math.hypot(dx, dy) < 6) return
  if (!panning.value) {
    event.preventDefault()
    ;(event.currentTarget as HTMLElement).setPointerCapture?.(event.pointerId)
    panning.value = true
    panMoved = true
  }
  const limit = panLimit()
  panX.value = Math.max(-limit.x, Math.min(limit.x, panStart.panX + dx))
  panY.value = Math.max(-limit.y, Math.min(limit.y, panStart.panY + dy))
}

function endPan(event: PointerEvent) {
  if (!panPending || event.pointerId !== panPointerId) return
  panPending = false
  if (panning.value) {
    panning.value = false
    ;(event.currentTarget as HTMLElement).releasePointerCapture?.(event.pointerId)
  }
  if (panMoved) {
    // 拖拽结束浏览器仍会补一个 click，且目标已被捕获重定向到 media，
    // 必须吃掉，避免平移松手就关闭灯箱。
    suppressClickUntil = Date.now() + 80
  }
  panMoved = false
  panPointerId = -1
}

function cancelBlankClose() {
  if (blankClickTimer) {
    clearTimeout(blankClickTimer)
    blankClickTimer = null
  }
}

function onMediaClick(event: MouseEvent) {
  if (Date.now() < suppressClickUntil) {
    suppressClickUntil = 0
    return
  }
  if (event.target === mediaRef.value) onBlankClick()
  else cancelBlankClose()
}

function onBlankClick() {
  if (Date.now() < suppressBlankClickUntil) {
    suppressBlankClickUntil = 0
    return
  }
  if (infoOpen.value) {
    infoOpen.value = false
    if (blankClickTimer) clearTimeout(blankClickTimer)
    blankClickTimer = setTimeout(() => {
      blankClickTimer = null
    }, BLANK_CLICK_MS)
    return
  }
  // 空白区也支持双击三档缩放：第一击先挂起关闭，第二击在 350ms 内到达则改为切档。
  if (blankClickTimer) {
    cancelBlankClose()
    toggleZoom()
    return
  }
  blankClickTimer = setTimeout(() => {
    blankClickTimer = null
    close()
  }, BLANK_CLICK_MS)
}

function go(delta: number) {
  cancelBlankClose()
  const next = props.index + delta
  if (next < 0 || next >= props.entries.length) {
    emit('navigate', delta)
    return
  }
  emit('update:index', next)
}

function clearSlideshowTimer() {
  if (slideshowTimer) {
    clearTimeout(slideshowTimer)
    slideshowTimer = null
  }
}

function stopSlideshow() {
  slideshowPlaying.value = false
  clearSlideshowTimer()
}

function scheduleSlideshow(delay = slideshowInterval.value) {
  clearSlideshowTimer()
  if (!slideshowPlaying.value || !props.open) return
  slideshowTimer = setTimeout(advanceSlideshow, delay)
}

function advanceSlideshow() {
  slideshowTimer = null
  if (!slideshowPlaying.value || !props.open) return
  if (failed.value) {
    stopSlideshow()
    return
  }
  if (!loaded.value) {
    scheduleSlideshow(300)
    return
  }
  if (atEnd.value) emit('update:index', 0)
  else go(1)
  scheduleSlideshow()
}

function toggleSlideshow() {
  if (slideshowPlaying.value) {
    stopSlideshow()
    return
  }
  if (!hasMultiple.value) return
  slideshowPlaying.value = true
  scheduleSlideshow()
}

function onWheel(event: WheelEvent) {
  if (!current.value) return
  const target = event.target as HTMLElement | null
  if (infoOpen.value && target?.closest('.archive-viewer-info')) return
  cancelBlankClose()
  event.preventDefault()
  if (event.ctrlKey || event.metaKey) {
    zoomBy(event.deltaY < 0 ? 0.25 : -0.25)
    return
  }
  const delta = Math.abs(event.deltaY) >= Math.abs(event.deltaX) ? event.deltaY : event.deltaX
  if (Math.abs(delta) < 8) return
  const now = Date.now()
  if (now < wheelLockedUntil) return
  wheelLockedUntil = now + 320
  go(delta > 0 ? 1 : -1)
}

function isMobileSwipe() {
  if (!import.meta.client) return false
  return window.matchMedia('(pointer: coarse)').matches || window.innerWidth < 640
}

function touchDistance(touches: TouchList) {
  const a = touches[0]
  const b = touches[1]
  if (!a || !b) return 0
  return Math.hypot(a.clientX - b.clientX, a.clientY - b.clientY)
}

function onTouchStart(event: TouchEvent) {
  if (!isMobileSwipe()) return
  const target = event.target as HTMLElement | null
  if (target?.closest('button, a, video, input, textarea, select')) return
  if (event.touches.length >= 2) {
    event.preventDefault()
    pinchStart = {
      distance: touchDistance(event.touches),
      zoom: zoom.value
    }
    touchStart = null
    touchOnImage = false
    lastTapAt = 0
    return
  }
  if (event.touches.length !== 1) return
  const touch = event.touches[0]
  suppressBlankClickUntil = 0
  touchStart = { x: touch.clientX, y: touch.clientY }
  touchOnImage = !!target?.closest('.archive-viewer-img')
}

function onTouchMove(event: TouchEvent) {
  if (pinchStart) {
    if (event.touches.length < 2) return
    event.preventDefault()
    const distance = touchDistance(event.touches)
    if (!distance || !pinchStart.distance) return
    setZoom(pinchStart.zoom * (distance / pinchStart.distance))
    return
  }
  const start = touchStart
  const touch = event.touches[0]
  if (!start || !touch) return
  if (Math.hypot(touch.clientX - start.x, touch.clientY - start.y) > 10) {
    suppressBlankClickUntil = Date.now() + 450
    cancelBlankClose()
  }
}

function onTouchEnd(event: TouchEvent) {
  if (pinchStart) {
    if (event.touches.length < 2) pinchStart = null
    return
  }
  const start = touchStart
  const onImage = touchOnImage
  touchStart = null
  touchOnImage = false
  if (!start) return
  const touch = event.changedTouches[0]
  if (!touch) return
  const dx = touch.clientX - start.x
  const dy = touch.clientY - start.y
  const moved = Math.hypot(dx, dy)
  const now = Date.now()
  // 空白区的双击由 click 计数处理，触摸这里只负责图片区域的双击。
  if (moved < 10) {
    if (onImage && now - lastTapAt < 300 && Math.hypot(touch.clientX - lastTapPos.x, touch.clientY - lastTapPos.y) < 24) {
      event.preventDefault()
      lastTapAt = 0
      lastTouchToggleAt = now
      toggleZoom()
      return
    }
    if (onImage) {
      lastTapAt = now
      lastTapPos = { x: touch.clientX, y: touch.clientY }
    }
    return
  }
  // 空白区拖动超过 10px 就不再按“单击空白”处理，避免滑动结束误关灯箱。
  if (!onImage) {
    suppressBlankClickUntil = now + 450
    cancelBlankClose()
  }
  // 从图片上开始的滑动，在需要平移时不切图；从空白开始的滑动始终按切图处理。
  if (onImage && canPan.value) return
  if (Math.abs(dy) < 56 || Math.abs(dy) < Math.abs(dx) * 1.2) return
  suppressBlankClickUntil = now + 450
  go(dy < 0 ? 1 : -1)
}

function onTouchCancel() {
  touchStart = null
  touchOnImage = false
  pinchStart = null
  lastTapAt = 0
}

async function toggleFavorite() {
  const entry = current.value
  if (!entry || busy.value) return
  busy.value = true
  actionError.value = ''
  try {
    const result = await api<{ favorite: boolean }>(
      `/api/archives/${props.archiveId}/entries/${entry.index}/favorite`,
      {
        method: 'POST',
        body: { favorite: !entry.is_favorite }
      }
    )
    entry.is_favorite = result.favorite
  } catch (e: any) {
    actionError.value = e?.data?.message || e?.message || '收藏失败'
    infoOpen.value = true
  } finally {
    busy.value = false
  }
}

function onKey(event: KeyboardEvent) {
  if (!props.open) return
  if (event.key === 'Tab') {
    trapTabKey(event, rootRef.value)
    return
  }
  if (event.key === 'Escape') {
    event.preventDefault()
    if (infoOpen.value) {
      infoOpen.value = false
      return
    }
    if (zoomStep.value !== 'fit' || panX.value !== 0 || panY.value !== 0) {
      resetView()
      return
    }
    close()
  } else if (event.key === 'ArrowLeft') {
    event.preventDefault()
    go(-1)
  } else if (event.key === 'ArrowRight') {
    event.preventDefault()
    go(1)
  } else if (event.key === '+' || event.key === '=') {
    event.preventDefault()
    zoomBy(0.25)
  } else if (event.key === '-') {
    event.preventDefault()
    zoomBy(-0.25)
  } else if (event.key === '0') {
    event.preventDefault()
    fitToScreen()
  } else if (event.key === '1') {
    event.preventDefault()
    setZoom(1, 'original')
  }
}

watch(
  [() => props.index, () => props.entries],
  () => {
    cancelBlankClose()
    loaded.value = false
    failed.value = false
    thumbFallback.value = false
    actionError.value = ''
    naturalWidth.value = 0
    naturalHeight.value = 0
    fitScale.value = 1
    resetView()
    if (slideshowPlaying.value) scheduleSlideshow()
  }
)

watch(slideshowInterval, () => {
  if (slideshowPlaying.value) scheduleSlideshow()
})

watch(
  () => props.open,
  async (value) => {
    if (!import.meta.client) return
    document.body.style.overflow = value ? 'hidden' : ''
    cancelBlankClose()
    if (value) {
      loaded.value = false
      failed.value = false
      thumbFallback.value = false
      infoOpen.value = false
      barCollapsed.value = false
      wheelLockedUntil = 0
      actionError.value = ''
      naturalWidth.value = 0
      naturalHeight.value = 0
      fitScale.value = 1
      resetView()
      opener = document.activeElement instanceof HTMLElement ? document.activeElement : null
      await nextTick()
      closeButton.value?.focus()
    } else {
      stopSlideshow()
      barCollapsed.value = false
      resetView()
      const target = opener
      opener = null
      await nextTick()
      // 关闭后由父页面决定列表定位；这里不要再用 focus() 把列表滚回
      // 打开详情时的那张卡片，否则会覆盖父页面的目标位置。
      target?.focus({ preventScroll: true })
    }
  }
)

function onResize() {
  if (!props.open || !naturalWidth.value || !naturalHeight.value) return
  const stage = measureStage()
  if (!stage) return
  const wasFit = Math.abs(zoom.value - fitScale.value) < 0.005
  const next = Math.min(2, stage.width / naturalWidth.value, stage.height / naturalHeight.value)
  fitScale.value = next
  if (wasFit || zoom.value < next) {
    zoom.value = next
    panX.value = 0
    panY.value = 0
  }
}

onMounted(() => window.addEventListener('keydown', onKey))
onMounted(() => window.addEventListener('resize', onResize))
onBeforeUnmount(() => {
  clearSlideshowTimer()
  window.removeEventListener('keydown', onKey)
  window.removeEventListener('resize', onResize)
  if (import.meta.client) document.body.style.overflow = ''
})
</script>

<template>
  <Teleport to="body">
    <div
      v-if="open && current"
      ref="rootRef"
      class="lightbox archive-lightbox"
      :class="{
        'is-slideshow-fade': slideshowFade,
        'is-slideshow-none': slideshowNoAnimation
      }"
      role="dialog"
      aria-modal="true"
      aria-label="压缩包图片详情"
      tabindex="-1"
      @click.self="onBlankClick"
    >
      <header class="lightbox-bar is-docked" :class="{ 'is-collapsed': barCollapsed }" @click.self="onBlankClick">
        <div class="lightbox-title">
          <span class="lightbox-count">{{ globalIndex }} / {{ totalCount }}</span>
        </div>
        <div
          id="archive-lightbox-actions"
          class="lightbox-actions"
          :inert="barCollapsed"
          :aria-hidden="barCollapsed ? 'true' : 'false'"
        >
          <div class="lightbox-zoom lightbox-zoom--bar" aria-label="缩放控制">
            <button type="button" class="lightbox-zoom-btn" title="缩小 (-)" aria-label="缩小" @click="zoomBy(-0.25)">
              <LightboxIcon name="zoom-out" />
            </button>
            <button type="button" class="lightbox-zoom-value" title="查看 100%" aria-label="查看 100%" @click="setZoom(1, 'original')">
              {{ zoomPercent }}%
            </button>
            <button type="button" class="lightbox-zoom-btn" title="放大 (+)" aria-label="放大" @click="zoomBy(0.25)">
              <LightboxIcon name="zoom-in" />
            </button>
          </div>
          <button
            type="button"
            class="lightbox-btn"
            :class="{ 'is-active': infoOpen }"
            :title="infoOpen ? '隐藏图片详情' : '显示图片详情'"
            :aria-label="infoOpen ? '隐藏图片详情' : '显示图片详情'"
            :aria-pressed="infoOpen ? 'true' : 'false'"
            @click="infoOpen = !infoOpen"
          >
            <LightboxIcon name="info" />
          </button>
          <button
            v-if="hasMultiple"
            type="button"
            class="lightbox-btn"
            :class="{ 'is-active': slideshowPlaying }"
            :title="slideshowPlaying ? '暂停幻灯片' : '播放幻灯片'"
            :aria-label="slideshowPlaying ? '暂停幻灯片' : '播放幻灯片'"
            :aria-pressed="slideshowPlaying"
            @click="toggleSlideshow"
          >
            <LightboxIcon :name="slideshowPlaying ? 'pause' : 'play'" />
          </button>
          <button
            type="button"
            class="lightbox-btn"
            :class="{ 'is-favorite': current.is_favorite }"
            :disabled="busy"
            :title="current.is_favorite ? '取消收藏' : '收藏图片'"
            :aria-label="current.is_favorite ? '取消收藏' : '收藏图片'"
            :aria-pressed="current.is_favorite ? 'true' : 'false'"
            @click="toggleFavorite"
          >
            <LightboxIcon :name="busy ? 'loader' : 'heart'" :class="{ 'animate-spin': busy }" />
          </button>
          <a
            :href="src"
            target="_blank"
            rel="noopener"
            class="lightbox-btn"
            title="在新标签打开原图"
            aria-label="在新标签打开原图"
          >
            <LightboxIcon name="external-link" />
          </a>
          <a :href="downloadUrl" class="lightbox-btn" title="下载原文件" aria-label="下载原文件">
            <LightboxIcon name="download" />
          </a>
        </div>
        <button
          ref="collapseButton"
          type="button"
          class="lightbox-bar-toggle"
          :title="barCollapsed ? '展开菜单' : '收起菜单'"
          :aria-label="barCollapsed ? '展开菜单' : '收起菜单'"
          :aria-expanded="barCollapsed ? 'false' : 'true'"
          aria-controls="archive-lightbox-actions"
          @click="toggleBar"
        >
          <LightboxIcon :name="barCollapsed ? 'menu' : 'chevron-right'" />
        </button>
        <button
          ref="closeButton"
          type="button"
          class="lightbox-btn lightbox-bar-close"
          title="关闭 (Esc)"
          aria-label="关闭预览"
          @click="close"
        >
          <LightboxIcon name="x" />
        </button>
      </header>

      <div class="archive-viewer-body" @wheel="onWheel" @click.self="onBlankClick">
        <div ref="stageRef" class="lightbox-stage archive-viewer-stage" @click.self="onBlankClick"
          @touchstart="onTouchStart"
          @touchmove="onTouchMove"
          @touchend="onTouchEnd"
          @touchcancel="onTouchCancel">
          <button
            type="button"
            class="lightbox-nav is-prev"
            title="上一张 (←)"
            aria-label="上一张"
            :disabled="atStart"
            @click.stop="go(-1)"
          >
            <UIcon name="i-lucide-chevron-left" />
          </button>

          <div
            ref="mediaRef"
            class="archive-viewer-media"
            :class="{ 'is-panning': panning, 'has-error': failed }"
            @click="onMediaClick"
            @dblclick.stop="onDoubleClick"
            @pointerdown="startPan"
            @pointermove="movePan"
            @pointerup="endPan"
            @pointercancel="endPan"
          >
            <div v-if="!loaded && !failed" class="lightbox-spinner">
              <UIcon name="i-lucide-loader-circle" class="animate-spin" />
            </div>
            <img
              v-if="!failed"
              :key="current.index"
              :src="src"
              :alt="current.name"
              class="archive-viewer-img"
              :class="{ 'is-loaded': loaded, 'is-zoomed': zoom > minZoom + 0.005 }"
              :style="imageStyle"
              draggable="false"
              @load="onImageLoad"
              @error="onImageError"
            />
            <div v-else class="lightbox-error">
              <img class="lightbox-error-art" src="/images/fallback-empty-frame.webp" alt="" aria-hidden="true" />
              <p>{{ previewErrorMessage }}</p>
              <a :href="downloadUrl" class="lightbox-download">下载原文件</a>
            </div>
          </div>

          <button
            type="button"
            class="lightbox-nav is-next"
            title="下一张 (→)"
            aria-label="下一张"
            :disabled="atEnd"
            @click.stop="go(1)"
          >
            <UIcon name="i-lucide-chevron-right" />
          </button>
        </div>

        <aside v-if="infoOpen" class="archive-viewer-info" @click.stop>
          <button type="button" class="lightbox-info-close" title="关闭详情" aria-label="关闭图片详情" @click="infoOpen = false">
            <LightboxIcon name="x" />
          </button>
          <p class="archive-viewer-kicker">
            <UIcon name="i-lucide-image" />
            图片详情
          </p>
          <p v-if="actionError" class="lightbox-action-error archive-viewer-error">
            <UIcon name="i-lucide-circle-alert" />
            {{ actionError }}
          </p>
          <h2 :title="current.name">{{ displayName }}</h2>
          <p class="archive-viewer-sub" :title="current.name">{{ current.name }}</p>

          <dl class="archive-viewer-facts">
            <div>
              <dt>尺寸</dt>
              <dd>{{ current.width && current.height ? `${current.width} × ${current.height}` : '未知' }}</dd>
            </div>
            <div v-if="aspectRatio">
              <dt>宽高比</dt>
              <dd>{{ aspectRatio }}</dd>
            </div>
            <div>
              <dt>大小</dt>
              <dd>{{ formatBytes(current.size) }}</dd>
            </div>
            <div>
              <dt>格式</dt>
              <dd>{{ ext }}</dd>
            </div>
            <div>
              <dt>修改时间</dt>
              <dd>{{ modifiedText }}</dd>
            </div>
            <div>
              <dt>压缩包</dt>
              <dd :title="archivePath">{{ archiveName }}</dd>
            </div>
            <div>
              <dt>所在目录</dt>
              <dd :title="archivePath">{{ archivePath }}</dd>
            </div>
            <div v-if="entryPath">
              <dt>图片位置</dt>
              <dd class="lightbox-info-path" :title="entryPath">{{ entryPath }}</dd>
            </div>
          </dl>

          <a :href="downloadUrl" class="archive-viewer-download">
            <UIcon name="i-lucide-download" />
            下载原图
          </a>
          <p class="archive-viewer-hint">滚轮或 ← / → 切换图片，手机上下滑动切换（含空白区）、双指缩放；Ctrl + 滚轮或 + / - 缩放，0 适应屏幕，1 查看 100%，双击图片或空白依次切换 适应屏幕 → 中间档 → 原图 100%，单击空白关闭</p>
        </aside>
      </div>

      <footer v-if="showCaption" class="lightbox-foot archive-lightbox-foot" @click.self="close">
        <div class="lightbox-caption">
          <span v-if="showName" class="lightbox-caption-name" :title="current.name">
            {{ displayName }}
          </span>
          <span v-if="captionHasMeta" class="lightbox-caption-meta">
            <span v-if="showSize">{{ formatBytes(current.size) }}</span>
            <span v-if="showSize && captionHasDimensions" class="lightbox-caption-dot">·</span>
            <span v-if="captionHasDimensions">{{ captionWidth }} × {{ captionHeight }}</span>
          </span>
        </div>
      </footer>
    </div>
  </Teleport>
</template>
