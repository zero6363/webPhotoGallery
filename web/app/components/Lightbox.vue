<script setup lang="ts">
import { trapTabKey } from '~/utils/focusTrap'

const props = withDefaults(
  defineProps<{
    open: boolean
    items: PhotoItem[]
    index: number
    total?: number
    start?: number
    navigating?: boolean
    showFavorite?: boolean
    deleteMode?: 'trash' | 'unfavorite'
  }>(),
  {
    total: undefined,
    start: 0,
    navigating: false,
    showFavorite: true,
    deleteMode: 'trash'
  }
)

const emit = defineEmits<{
  'update:open': [value: boolean]
  'update:index': [value: number]
  navigate: [delta: number]
  favorite: [item: PhotoItem, value: boolean]
  deleted: [id: number]
  move: [item: PhotoItem]
}>()

const gallery = useGallery()
const api = useApi()
const loaded = ref(false)
const failed = ref(false)
const busy = ref(false)
const actionError = ref('')
const deleteConfirmOpen = ref(false)
const infoOpen = ref(false)
const barCollapsed = ref(false)
const lightboxRef = ref<HTMLElement | null>(null)
const stageRef = ref<HTMLElement | null>(null)
const closeButton = ref<HTMLButtonElement | null>(null)
const collapseButton = ref<HTMLButtonElement | null>(null)
const videoRef = ref<HTMLVideoElement | null>(null)
const videoSpeed = ref(1)
const videoSpeedOptions = [0.5, 1, 1.5, 2, 2.5, 3, 3.5, 4, 4.5, 5]
const videoListLoop = ref(false)
const zoom = ref(1)
// 双击缩放的当前档位：适应屏幕 → 放大 → 原图 100% → 适应屏幕。
type ZoomStep = 'fit' | 'zoomed' | 'original' | 'custom'
const zoomStep = ref<ZoomStep>('fit')
const panX = ref(0)
const panY = ref(0)
const panning = ref(false)
const naturalWidth = ref(0)
const naturalHeight = ref(0)
const fitScale = ref(1)
const pendingHundred = ref(false)
const slideshowPlaying = ref(false)
const keyHintVisible = ref(false)
const KEY_HINT_KEY = 'gallery.lightbox.keyhint'
let keyHintTimer: ReturnType<typeof setTimeout> | null = null
let slideshowTimer: ReturnType<typeof setTimeout> | null = null
let panStart = { x: 0, y: 0, panX: 0, panY: 0 }
let opener: HTMLElement | null = null
let wheelLockedUntil = 0
let touchStart: { x: number; y: number } | null = null
let pinchStart: { distance: number; zoom: number } | null = null

const thumbFallback = ref(false)
const current = computed(() => props.items[props.index])
const MAX_FIT_SCALE = 3.5
const ambientStyle = computed(() => {
  if (!current.value) return undefined
  return { backgroundImage: `url("${gallery.thumbUrl(current.value)}")` }
})
const isImage = computed(() => current.value?.kind === 'image' && !failed.value)
const isPhoto = computed(() => current.value?.kind === 'image')
const displayName = computed(() => fileName(current.value?.name || ''))
const ext = computed(() => {
  const name = current.value?.name || ''
  const dot = name.lastIndexOf('.')
  return dot >= 0 ? name.slice(dot + 1).toUpperCase() : 'IMAGE'
})

// 图片完整位置：所在文件夹 + 文件名，方便在详情里直接看到源文件在哪。
const fullPath = computed(() => {
  const item = current.value
  if (!item) return ''
  const folder = (item.folder || '').replace(/[\\/]+$/, '')
  return folder ? `${folder}\\${item.name}` : item.name
})
// 宽高比：优先常见比例（4:3、16:9…），数据缺失时返回空串（模板里隐藏该行）。
const aspectRatio = computed(() => aspectRatioText(current.value?.width, current.value?.height))
const totalCount = computed(() => props.total ?? props.items.length)
const globalIndex = computed(() => props.start + props.index + 1)
const hasMultiple = computed(() => totalCount.value > 1)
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
const atStart = computed(() => globalIndex.value <= 1)
const atEnd = computed(() => globalIndex.value >= totalCount.value)
const deleteIsUnfavorite = computed(() => props.deleteMode === 'unfavorite')
const deleteConfirmTitle = computed(() => (deleteIsUnfavorite.value ? '取消收藏？' : '删除这张图片？'))
const deleteConfirmMessage = computed(() => {
  if (!current.value) return ''
  return deleteIsUnfavorite.value
    ? `「${current.value.name}」会从收藏目录移除，原图仍保留。`
    : `「${current.value.name}」会被移动到删除目录，之后可在该目录中找回。`
})

const showName = computed(() => gallery.clientConfig.value.lightbox_show_file_name !== false)
const showSize = computed(() => gallery.clientConfig.value.lightbox_show_file_size !== false)
const showDimensions = computed(() => gallery.clientConfig.value.lightbox_show_dimensions !== false)
const showMtime = computed(() => gallery.clientConfig.value.lightbox_show_taken_at === true)
const showCreatedAt = computed(() => gallery.clientConfig.value.lightbox_show_created_at === true)
const showFolder = computed(() => gallery.clientConfig.value.lightbox_show_folder === true)
const preferOriginal = computed(
  () => gallery.clientConfig.value.detail_show_original !== false
)

const src = computed(() => {
  if (!current.value) return ''
  if (thumbFallback.value) return gallery.thumbUrl(current.value)
  if (failed.value || preferOriginal.value) {
    return gallery.fileUrl(current.value)
  }
  return gallery.previewUrl(current.value)
})

const mtimeText = computed(() => {
  const item = current.value
  if (!item) return ''
  return formatDateTime(new Date((item.mtime || 0) * 1000).toISOString())
})

const createdText = computed(() => {
  const item = current.value
  if (!item) return ''
  // 旧索引或跨盘拷贝可能没有创建时间，回退修改时间。
  const secs = item.created_at || item.mtime || 0
  return formatDateTime(new Date(secs * 1000).toISOString())
})

const strip = computed(() => {
  const all = props.items
  if (all.length <= 12) return all.map((item, i) => ({ item, i }))
  const start = Math.max(0, Math.min(props.index - 6, all.length - 12))
  return all.slice(start, start + 12).map((item, offset) => ({ item, i: start + offset }))
})

const minZoom = computed(() => (fitScale.value > 0 ? Math.min(1, fitScale.value) : 0.05))
const zoomPercent = computed(() => Math.round(zoom.value * 100))
const previewErrorMessage = computed(() => {
  const value = ext.value.toLowerCase()
  if (['heic', 'heif', 'tif', 'tiff', 'raw', 'cr2', 'nef', 'arw', 'dng', 'psd'].includes(value)) {
    return `浏览器无法直接预览 ${ext.value} 格式`
  }
  return '原图缺失或无法读取'
})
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
  return Math.min(MAX_FIT_SCALE, stage.width / naturalWidth.value, stage.height / naturalHeight.value)
}

function fitToScreen() {
  if (!isImage.value || !naturalWidth.value || !naturalHeight.value) return
  pendingHundred.value = false
  fitScale.value = calculateFitScale()
  zoom.value = fitScale.value
  zoomStep.value = 'fit'
  panX.value = 0
  panY.value = 0
  panning.value = false
}

function resetView() {
  pendingHundred.value = false
  zoom.value = fitScale.value > 0 ? fitScale.value : 1
  zoomStep.value = 'fit'
  panX.value = 0
  panY.value = 0
  panning.value = false
}

async function toggleBar() {
  barCollapsed.value = !barCollapsed.value
  await nextTick()
  collapseButton.value?.focus()
}

function clampZoom(next: number) {
  return Math.min(4, Math.max(minZoom.value, next))
}

function setZoom(next: number, step: ZoomStep = 'custom') {
  if (!isImage.value) return
  zoom.value = clampZoom(next)
  zoomStep.value = step
  if (zoom.value <= minZoom.value + 0.001) {
    panX.value = 0
    panY.value = 0
  }
}

function goToHundred() {
  if (!isImage.value) return
  if (!loaded.value) pendingHundred.value = true
  setZoom(1, 'original')
}

function onImageLoad(event: Event) {
  const image = event.currentTarget as HTMLImageElement
  naturalWidth.value = image.naturalWidth
  naturalHeight.value = image.naturalHeight
  const stage = measureStage()
  if (stage) fitScale.value = Math.min(MAX_FIT_SCALE, stage.width / naturalWidth.value, stage.height / naturalHeight.value)
  if (pendingHundred.value) {
    pendingHundred.value = false
    zoom.value = 1
    zoomStep.value = 'original'
    panX.value = 0
    panY.value = 0
  } else {
    fitToScreen()
  }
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

function onBackdropClick() {
  if (infoOpen.value) {
    infoOpen.value = false
    return
  }
  close()
}

// 双击三态：适应屏幕 → 放大 → 原图 100% → 适应屏幕。
// 放大档至少 2 倍，保证与“适应”“原图”都能区分；fit 可能 >1（小图放大适应），
// 此时放大档仍更大，原图档仍是 1，循环顺序不变。
function zoomedScale() {
  const fit = fitScale.value || 1
  return Math.min(4, Math.max(2, fit * 2))
}

function toggleZoom() {
  if (!isImage.value || !naturalWidth.value || !naturalHeight.value) return
  // 切档时清掉平移，避免从放大的偏移状态缩回后画面跑偏。
  panX.value = 0
  panY.value = 0
  panning.value = false
  if (zoomStep.value === 'fit') {
    setZoom(zoomedScale(), 'zoomed')
  } else if (zoomStep.value === 'zoomed') {
    setZoom(1, 'original')
  } else {
    // 'original' 档，或滚轮/按钮缩放出的 'custom' 中间态：回到适应屏幕。
    fitToScreen()
  }
}

function zoomBy(delta: number) {
  setZoom(zoom.value + delta)
}

function onWheel(event: WheelEvent) {
  if (!current.value) return
  const target = event.target as HTMLElement | null
  if (infoOpen.value && target?.closest('.lightbox-info')) return
  event.preventDefault()
  // Ctrl/⌘ + 滚轮继续用于缩放；普通滚轮按方向切换上一张 / 下一张。
  if (event.ctrlKey || event.metaKey) {
    if (isImage.value) zoomBy(event.deltaY < 0 ? 0.25 : -0.25)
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
  if (!isImage.value || !isMobileSwipe()) return
  if (event.touches.length >= 2) {
    event.preventDefault()
    pinchStart = {
      distance: touchDistance(event.touches),
      zoom: zoom.value
    }
    touchStart = null
    return
  }
  if (event.touches.length !== 1) return
  const touch = event.touches[0]
  touchStart = { x: touch.clientX, y: touch.clientY }
}

function onTouchMove(event: TouchEvent) {
  if (!pinchStart || event.touches.length < 2) return
  event.preventDefault()
  const distance = touchDistance(event.touches)
  if (!distance || !pinchStart.distance) return
  setZoom(pinchStart.zoom * (distance / pinchStart.distance))
}

function onTouchEnd(event: TouchEvent) {
  if (pinchStart) {
    if (event.touches.length < 2) pinchStart = null
    return
  }
  const start = touchStart
  touchStart = null
  if (!start || !isImage.value || canPan.value) return
  const touch = event.changedTouches[0]
  if (!touch) return
  const dx = touch.clientX - start.x
  const dy = touch.clientY - start.y
  if (Math.abs(dy) < 56 || Math.abs(dy) < Math.abs(dx) * 1.2) return
  go(dy < 0 ? 1 : -1)
}

function onTouchCancel() {
  touchStart = null
  pinchStart = null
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
  if (!isImage.value || !canPan.value) return
  event.preventDefault()
  panning.value = true
  panStart = {
    x: event.clientX,
    y: event.clientY,
    panX: panX.value,
    panY: panY.value
  }
  ;(event.currentTarget as HTMLElement).setPointerCapture?.(event.pointerId)
}

function movePan(event: PointerEvent) {
  if (!panning.value) return
  const limit = panLimit()
  panX.value = Math.max(-limit.x, Math.min(limit.x, panStart.panX + event.clientX - panStart.x))
  panY.value = Math.max(-limit.y, Math.min(limit.y, panStart.panY + event.clientY - panStart.y))
}

function endPan(event: PointerEvent) {
  if (!panning.value) return
  panning.value = false
  ;(event.currentTarget as HTMLElement).releasePointerCapture?.(event.pointerId)
}

function close() {
  stopSlideshow()
  emit('update:open', false)
}

function go(delta: number) {
  if (!props.items.length || props.navigating) return
  if (delta < 0 && atStart.value) return
  if (delta > 0 && atEnd.value) return
  emit('navigate', delta)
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
  if (!isImage.value) {
    stopSlideshow()
    return
  }
  if (!loaded.value || props.navigating) {
    scheduleSlideshow(300)
    return
  }
  if (atEnd.value) {
    emit('update:index', 0)
  } else {
    go(1)
  }
  scheduleSlideshow()
}

function startSlideshow() {
  if (!hasMultiple.value || !isPhoto.value) return
  slideshowPlaying.value = true
  fitToScreen()
  scheduleSlideshow()
}

function toggleSlideshow() {
  if (slideshowPlaying.value) stopSlideshow()
  else startSlideshow()
}

async function toggleFavorite() {
  const item = current.value
  if (!item || busy.value) return
  busy.value = true
  actionError.value = ''
  try {
    const result = await api<{ favorite: boolean }>(`/api/media/${item.id}/favorite`, {
      method: 'POST',
      body: { favorite: !item.is_favorite }
    })
    item.is_favorite = result.favorite
    emit('favorite', item, result.favorite)
  } catch (e: any) {
    actionError.value = e?.data?.message || e?.message || '收藏失败'
  } finally {
    busy.value = false
  }
}

async function deleteCurrent() {
  const item = current.value
  if (!item || busy.value) return
  busy.value = true
  actionError.value = ''
  try {
    if (deleteIsUnfavorite.value) {
      const result = await api<{ favorite: boolean }>(`/api/media/${item.id}/favorite`, {
        method: 'POST',
        body: { favorite: false }
      })
      item.is_favorite = result.favorite
      deleteConfirmOpen.value = false
      emit('favorite', item, result.favorite)
      close()
      return
    }
    await api(`/api/media/${item.id}/delete`, { method: 'POST' })
    deleteConfirmOpen.value = false
    emit('deleted', item.id)
    close()
  } catch (e: any) {
    deleteConfirmOpen.value = false
    actionError.value = e?.data?.message || e?.message || (deleteIsUnfavorite.value ? '取消收藏失败' : '删除失败')
  } finally {
    busy.value = false
  }
}

function onKey(event: KeyboardEvent) {
  if (!props.open || deleteConfirmOpen.value) return
  if (event.key === 'Escape') {
    event.preventDefault()
    if (infoOpen.value) {
      infoOpen.value = false
      return
    }
    if (zoom.value > Math.max(1, fitScale.value) + 0.005) {
      resetView()
      return
    }
    close()
  } else if (event.key === 'Tab') {
    trapTabKey(event, lightboxRef.value)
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
    goToHundred()
  }
}

function normalizeVideoSpeed(value: number) {
  if (!Number.isFinite(value) || value <= 0) return 1
  const clamped = Math.min(5, Math.max(0.5, value))
  return Math.round(clamped * 2) / 2
}

function applyVideoSpeed() {
  if (videoRef.value) videoRef.value.playbackRate = videoSpeed.value
}

function saveVideoSpeed() {
  videoSpeed.value = normalizeVideoSpeed(Number(videoSpeed.value))
  if (!import.meta.client) return
  try {
    localStorage.setItem('gallery.video.speed', String(videoSpeed.value))
  } catch {
    // 本地偏好不可用时只影响记忆，不影响当前播放
  }
  applyVideoSpeed()
}

function loadVideoSpeed() {
  if (!import.meta.client) return
  try {
    const raw = localStorage.getItem('gallery.video.speed')
    videoSpeed.value = raw ? normalizeVideoSpeed(Number(raw)) : 1
  } catch {
    videoSpeed.value = 1
  }
}

function saveVideoListLoop() {
  if (!import.meta.client) return
  try {
    localStorage.setItem('gallery.video.listLoop', videoListLoop.value ? '1' : '0')
  } catch {
    // 本地偏好不可用时只影响记忆，不影响当前播放
  }
}

function loadVideoListLoop() {
  if (!import.meta.client) return
  try {
    videoListLoop.value = localStorage.getItem('gallery.video.listLoop') === '1'
  } catch {
    videoListLoop.value = false
  }
}

function toggleVideoListLoop() {
  videoListLoop.value = !videoListLoop.value
  saveVideoListLoop()
}

function onVideoEnded() {
  if (!videoListLoop.value || !hasMultiple.value) return
  if (atEnd.value) {
    emit('update:index', 0)
  } else {
    go(1)
  }
}

const keyHintText = computed(() =>
  isMobileSwipe()
    ? '上下滑动切换 · 双指缩放 · 双击：适应 → 放大 → 原图'
    : '滚轮或 ← → 切换 · Ctrl + 滚轮缩放 · 双击：适应 → 放大 → 原图'
)

function clearKeyHint() {
  if (keyHintTimer) {
    clearTimeout(keyHintTimer)
    keyHintTimer = null
  }
  keyHintVisible.value = false
}

function maybeShowKeyHint() {
  if (!import.meta.client) return
  try {
    if (localStorage.getItem(KEY_HINT_KEY)) return
    localStorage.setItem(KEY_HINT_KEY, '1')
  } catch {
    return
  }
  keyHintVisible.value = true
  keyHintTimer = setTimeout(() => {
    keyHintVisible.value = false
    keyHintTimer = null
  }, 4600)
}

watch(
  () => current.value?.id,
  () => {
    loaded.value = false
    failed.value = false
    thumbFallback.value = false
    actionError.value = ''
    naturalWidth.value = 0
    naturalHeight.value = 0
    fitScale.value = 1
    pendingHundred.value = false
    resetView()
    if (slideshowPlaying.value) scheduleSlideshow()
    nextTick(applyVideoSpeed)
  }
)

watch(
  () => current.value?.kind,
  (kind) => {
    if (kind === 'video') nextTick(applyVideoSpeed)
    if (kind !== 'image') {
      infoOpen.value = false
      stopSlideshow()
    }
  }
)

watch(
  () => props.open,
  (open) => {
    if (open && current.value?.kind === 'video') nextTick(applyVideoSpeed)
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
    if (value) {
      pendingHundred.value = false
      infoOpen.value = false
      barCollapsed.value = false
      thumbFallback.value = false
      wheelLockedUntil = 0
      resetView()
      opener = document.activeElement instanceof HTMLElement ? document.activeElement : null
      await nextTick()
      closeButton.value?.focus()
      maybeShowKeyHint()
    } else {
      stopSlideshow()
      clearKeyHint()
      deleteConfirmOpen.value = false
      infoOpen.value = false
      barCollapsed.value = false
      resetView()
      const target = opener
      opener = null
      await nextTick()
      target?.focus()
    }
  }
)

function onResize() {
  if (!props.open || !isImage.value || !naturalWidth.value || !naturalHeight.value) return
  const stage = measureStage()
  if (!stage) return
  const wasFit = Math.abs(zoom.value - fitScale.value) < 0.005
  const next = Math.min(MAX_FIT_SCALE, stage.width / naturalWidth.value, stage.height / naturalHeight.value)
  fitScale.value = next
  if (wasFit || zoom.value < next) {
    zoom.value = next
    panX.value = 0
    panY.value = 0
  }
}

let infoResizeTimer: ReturnType<typeof setTimeout> | null = null
watch(infoOpen, async (open) => {
  await nextTick()
  if (infoResizeTimer) {
    clearTimeout(infoResizeTimer)
    infoResizeTimer = null
  }
  // 面板滑入完成后再重新适配，避免图片和面板同时抖动
  if (open) {
    infoResizeTimer = setTimeout(() => {
      onResize()
      infoResizeTimer = null
    }, 220)
  } else {
    onResize()
  }
})

onMounted(() => {
  loadVideoSpeed()
  loadVideoListLoop()
  window.addEventListener('keydown', onKey)
  window.addEventListener('resize', onResize)
})
onBeforeUnmount(() => {
  clearSlideshowTimer()
  clearKeyHint()
  if (infoResizeTimer) clearTimeout(infoResizeTimer)
  window.removeEventListener('keydown', onKey)
  window.removeEventListener('resize', onResize)
  if (import.meta.client) document.body.style.overflow = ''
})
</script>

<template>
  <Teleport to="body">
    <div
      v-if="open && current"
      ref="lightboxRef"
      class="lightbox"
      :class="{
        'is-slideshow-fade': slideshowFade,
        'is-slideshow-none': slideshowNoAnimation
      }"
      role="dialog"
      aria-modal="true"
      aria-label="图片预览"
      tabindex="-1"
      @click.self="onBackdropClick"
    >
        <div class="lightbox-ambient" :style="ambientStyle" aria-hidden="true" />
        <header class="lightbox-bar is-docked" :class="{ 'is-collapsed': barCollapsed }" @click.self="close">
          <div class="lightbox-title">
            <span class="lightbox-count">{{ globalIndex }} / {{ totalCount }}</span>
          </div>
          <div
            id="lightbox-actions"
            class="lightbox-actions"
            :inert="barCollapsed"
            :aria-hidden="barCollapsed ? 'true' : 'false'"
          >
            <div v-if="isPhoto" class="lightbox-zoom lightbox-zoom--bar" aria-label="缩放控制">
              <button type="button" class="lightbox-zoom-btn" title="缩小 (-)" aria-label="缩小" @click="zoomBy(-0.25)">
                <LightboxIcon name="zoom-out" />
              </button>
              <button type="button" class="lightbox-zoom-value" title="查看 100%" aria-label="查看 100%" @click="goToHundred">
                {{ zoomPercent }}%
              </button>
              <button type="button" class="lightbox-zoom-btn" title="放大 (+)" aria-label="放大" @click="zoomBy(0.25)">
                <LightboxIcon name="zoom-in" />
              </button>
            </div>
            <button
              v-if="isPhoto"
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
              v-if="isPhoto && hasMultiple"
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
            <label v-if="current.kind === 'video'" class="lightbox-speed" title="视频播放速度">
              <span>倍速</span>
              <select
                v-model.number="videoSpeed"
                aria-label="视频播放速度"
                @change="saveVideoSpeed"
              >
                <option v-for="speed in videoSpeedOptions" :key="speed" :value="speed">
                  {{ speed }}×
                </option>
              </select>
            </label>
            <button
              v-if="current.kind === 'video' && hasMultiple"
              type="button"
              class="lightbox-btn lightbox-loop-btn"
              :class="{ 'is-active': videoListLoop }"
              :title="videoListLoop ? '列表循环：开，播放完自动播放下一个' : '列表循环：关，播放完暂停'"
              :aria-label="videoListLoop ? '关闭列表循环，播放完暂停' : '开启列表循环，播放完自动播放下一个'"
              :aria-pressed="videoListLoop"
              @click="toggleVideoListLoop"
            >
              <LightboxIcon name="repeat" />
              <span class="lightbox-loop-label">列表循环</span>
            </button>
            <button
              v-if="showFavorite !== false"
              type="button"
              class="lightbox-btn"
              :class="{ 'is-favorite': current.is_favorite }"
              :disabled="busy"
              :title="current.is_favorite ? '取消收藏' : '收藏图片'"
              :aria-label="current.is_favorite ? '取消收藏' : '收藏图片'"
              :aria-pressed="current.is_favorite"
              @click="toggleFavorite"
            >
              <LightboxIcon
                :name="busy ? 'loader' : 'heart'"
                :class="{ 'animate-spin': busy }"
              />
            </button>
            <a
              :href="gallery.fileUrl(current)"
              target="_blank"
              rel="noopener"
              class="lightbox-btn"
              title="在新标签打开原图"
              aria-label="在新标签打开原图"
            >
              <LightboxIcon name="external-link" />
            </a>
            <a
              :href="gallery.fileUrl(current, true)"
              class="lightbox-btn"
              title="下载原文件"
              aria-label="下载原文件"
            >
              <LightboxIcon name="download" />
            </a>
            <template v-if="!deleteIsUnfavorite">
              <span class="lightbox-bar-sep" aria-hidden="true" />
              <button
                type="button"
                class="lightbox-btn"
                :disabled="busy"
                title="移动图片"
                aria-label="移动图片"
                @click="current && emit('move', current)"
              >
                <LightboxIcon name="folder-input" />
              </button>
              <button
                type="button"
                class="lightbox-btn is-danger"
                :disabled="busy"
                title="删除到删除目录"
                aria-label="删除到删除目录"
                @click="deleteConfirmOpen = true"
              >
                <LightboxIcon name="trash" />
              </button>
            </template>
          </div>
          <button
            ref="collapseButton"
            type="button"
            class="lightbox-bar-toggle"
            :title="barCollapsed ? '展开菜单' : '收起菜单'"
            :aria-label="barCollapsed ? '展开菜单' : '收起菜单'"
            :aria-expanded="barCollapsed ? 'false' : 'true'"
            aria-controls="lightbox-actions"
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

        <Transition name="keyhint">
          <p v-if="keyHintVisible" class="lightbox-keyhint" aria-live="polite">
            <UIcon name="i-lucide-keyboard" />
            {{ keyHintText }}
          </p>
        </Transition>

        <div class="lightbox-body" :class="{ 'has-info': infoOpen && isPhoto }" @wheel="onWheel">
        <div ref="stageRef" class="lightbox-stage" @click.self="onBackdropClick">
          <button
            v-if="hasMultiple"
            type="button"
            class="lightbox-nav is-prev"
            title="上一张 (←)"
            aria-label="上一张"
            :disabled="navigating || atStart"
            @click.stop="go(-1)"
          >
            <LightboxIcon name="chevron-left" />
          </button>

          <div
            class="lightbox-media"
            :class="{ 'is-panning': panning, 'has-error': failed }"
            title="双击切换 100% / 适应屏幕；滚轮切换上一张 / 下一张；Ctrl + 滚轮缩放；放大后拖动查看"
            @click.stop
            @dblclick.stop="toggleZoom"
            @pointerdown="startPan"
            @pointermove="movePan"
            @pointerup="endPan"
            @pointercancel="endPan"
            @touchstart="onTouchStart"
            @touchmove="onTouchMove"
            @touchend="onTouchEnd"
            @touchcancel="onTouchCancel"
          >
            <div v-if="!loaded && current.kind === 'image'" class="lightbox-spinner">
              <UIcon name="i-lucide-loader-circle" class="animate-spin" />
            </div>

            <video
              v-if="current.kind === 'video'"
              ref="videoRef"
              :key="current.id"
              :src="gallery.fileUrl(current)"
              :poster="gallery.thumbUrl(current)"
              class="lightbox-video"
              controls
              autoplay
              playsinline
              @loadedmetadata="applyVideoSpeed"
              @play="applyVideoSpeed"
              @ended="onVideoEnded"
            />

            <img
              v-else
              :key="current.id"
              :src="src"
              :alt="current.name"
              class="lightbox-img"
              :class="{ 'is-loaded': loaded, 'is-zoomed': zoom > minZoom + 0.005 }"
              :style="imageStyle"
              @load="onImageLoad"
              @error="onImageError"
            />

            <div v-if="failed && current.kind === 'image'" class="lightbox-error">
              <img class="lightbox-error-art" src="/images/fallback-empty-frame.webp" alt="" aria-hidden="true" />
              <p>{{ previewErrorMessage }}</p>
              <a :href="gallery.fileUrl(current, true)" class="lightbox-download">
                下载原文件
              </a>
            </div>
          </div>

          <button
            v-if="hasMultiple"
            type="button"
            class="lightbox-nav is-next"
            title="下一张 (→)"
            aria-label="下一张"
            :disabled="navigating || atEnd"
            @click.stop="go(1)"
          >
            <LightboxIcon name="chevron-right" />
          </button>
        </div>

        <aside v-if="infoOpen && isPhoto" class="archive-viewer-info lightbox-info" aria-label="图片详情" @click.stop>
          <button type="button" class="lightbox-info-close" title="关闭详情" aria-label="关闭图片详情" @click="infoOpen = false">
            <LightboxIcon name="x" />
          </button>
          <p class="archive-viewer-kicker">
            <UIcon name="i-lucide-image" />
            图片详情
          </p>
          <h2 v-if="showName" :title="current.name">{{ displayName }}</h2>

          <dl class="archive-viewer-facts">
            <div>
              <dt>序号</dt>
              <dd>{{ globalIndex }} / {{ totalCount }}</dd>
            </div>
            <div v-if="showDimensions">
              <dt>尺寸</dt>
              <dd>{{ current.width && current.height ? `${current.width} × ${current.height}` : '未知' }}</dd>
            </div>
            <div v-if="aspectRatio">
              <dt>宽高比</dt>
              <dd>{{ aspectRatio }}</dd>
            </div>
            <div v-if="showSize">
              <dt>大小</dt>
              <dd>{{ formatBytes(current.size) }}</dd>
            </div>
            <div>
              <dt>格式</dt>
              <dd>{{ ext }}</dd>
            </div>
            <div v-if="showFolder">
              <dt>文件位置</dt>
              <dd class="lightbox-info-path" :title="current.folder">{{ current.folder || '根目录' }}</dd>
            </div>
            <div v-if="showFolder && fullPath">
              <dt>完整路径</dt>
              <dd class="lightbox-info-path" :title="fullPath">{{ fullPath }}</dd>
            </div>
            <div v-if="showMtime">
              <dt>修改时间</dt>
              <dd>{{ mtimeText }}</dd>
            </div>
            <div v-if="showCreatedAt">
              <dt>创建时间</dt>
              <dd>{{ createdText }}</dd>
            </div>
            <div>
              <dt>收藏</dt>
              <dd>{{ current.is_favorite ? '已收藏' : '未收藏' }}</dd>
            </div>
          </dl>

          <a :href="gallery.fileUrl(current, true)" class="archive-viewer-download">
            <UIcon name="i-lucide-download" />
            下载原图
          </a>
          <p class="archive-viewer-hint">滚轮或 ← / → 切换图片，手机上下滑动切换、双指缩放；Ctrl + 滚轮或 + / - 缩放，0 适应屏幕，1 查看 100%，双击依次切换 适应屏幕 → 放大 → 原图大小，点击空白关闭</p>
        </aside>
        </div>

        <footer class="lightbox-foot" :class="{ 'has-info': infoOpen && isPhoto }" @click.self="onBackdropClick">
          <p v-if="actionError" class="lightbox-action-error">
            <UIcon name="i-lucide-circle-alert" /> {{ actionError }}
          </p>
          <div
            v-if="!infoOpen && (showName || showSize || (showDimensions && current.width && current.height))"
            class="lightbox-caption"
          >
            <span v-if="showName" class="lightbox-caption-name" :title="current.name">
              {{ current.name }}
            </span>
            <span
              v-if="showSize || (showDimensions && current.width && current.height)"
              class="lightbox-caption-meta"
            >
              <span v-if="showSize">{{ formatBytes(current.size) }}</span>
              <span v-if="showSize && showDimensions && current.width && current.height" class="lightbox-caption-dot">·</span>
              <span v-if="showDimensions && current.width && current.height">{{ current.width }} × {{ current.height }}</span>
            </span>
          </div>

          <div v-if="items.length > 1" class="lightbox-strip">
            <button
              v-for="entry in strip"
              :key="entry.item.id"
              type="button"
              class="lightbox-thumb"
              :class="{ 'is-active': entry.i === index }"
              @click="emit('update:index', entry.i)"
            >
              <img :src="gallery.thumbUrl(entry.item)" :alt="entry.item.name" loading="lazy" />
            </button>
          </div>
        </footer>
    </div>

    <ConfirmDialog
      :open="deleteConfirmOpen"
      :title="deleteConfirmTitle"
      :message="deleteConfirmMessage"
      :confirm-label="deleteIsUnfavorite ? '取消收藏' : '移动到删除目录'"
      danger
      :busy="busy"
      @cancel="deleteConfirmOpen = false"
      @confirm="deleteCurrent"
    />
  </Teleport>
</template>
