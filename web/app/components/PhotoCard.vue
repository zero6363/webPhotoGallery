<script setup lang="ts">
const props = withDefaults(
  defineProps<{
    item: PhotoItem
    priority?: boolean
    selectMode?: boolean
    selected?: boolean
  }>(),
  { priority: false, selectMode: false, selected: false }
)
const emit = defineEmits<{
  open: []
  ratio: [ratio: number]
  'card-click': [id: number, event: MouseEvent]
  'press-start': [id: number, event: PointerEvent]
  'press-move': [event: PointerEvent]
  'press-end': []
}>()

function onClick(event: MouseEvent) {
  emit('card-click', props.item.id, event)
  // 长按刚触发时 selectMode 可能还没传到卡片：页面消费点击后会
  // preventDefault，这里据此跳过 open，避免误开灯箱。
  if (event.defaultPrevented) return
  // 修饰键点击进入多选，不打开灯箱；选择模式下由页面决定。
  if (!props.selectMode && !event.ctrlKey && !event.metaKey && !event.shiftKey) emit('open')
}

const gallery = useGallery()
const cardDisplay = useCardDisplay()
const { frameStyleFor } = useImageLayout()
const loaded = ref(false)
const failed = ref(false)
// 缩略图请求失败时先回退原图；原图也失败才显示占位图。
const thumbFailed = ref(false)
const naturalRatio = ref<number | null>(null)

watch(
  () => props.item.id,
  () => {
    loaded.value = false
    failed.value = false
    thumbFailed.value = false
    naturalRatio.value = null
  }
)

watch(
  () => gallery.clientConfig.value.gallery_image_mode,
  () => {
    loaded.value = false
    failed.value = false
    thumbFailed.value = false
  }
)

const ratio = computed(() => {
  // 浏览器解码后的比例最可靠：旧索引可能缺少宽高，或存的是旋转前的尺寸。
  if (naturalRatio.value) return naturalRatio.value
  if (props.item.width > 0 && props.item.height > 0) {
    return props.item.width / props.item.height
  }
  return props.item.kind === 'video' ? 16 / 9 : 4 / 3
})

const frameStyle = computed(() => frameStyleFor(ratio.value))

function onImageLoad(event: Event) {
  const image = event.target as HTMLImageElement
  if (image.naturalWidth > 0 && image.naturalHeight > 0) {
    naturalRatio.value = image.naturalWidth / image.naturalHeight
    // 索引里的宽高可能缺失或来自 EXIF 旋转前；等比网格要按实际解码比例重排。
    emit('ratio', naturalRatio.value)
  }
  loaded.value = true
}

function onImageError() {
  if (props.item.kind === 'image' && usingThumbnail.value && !thumbFailed.value) {
    thumbFailed.value = true
    loaded.value = false
    return
  }
  failed.value = true
}

const showName = computed(() => cardDisplay.value.name)
const showSize = computed(() => cardDisplay.value.size)
const showDimensions = computed(() => cardDisplay.value.dimensions)
const showTime = computed(() => cardDisplay.value.time)
const showFolder = computed(() => cardDisplay.value.folder)

// 视频仍使用缩略图；图片在“原图模式”下直接请求原文件，
// 由原生 loading="lazy" 只加载视口附近的图片。
const usingThumbnail = computed(
  () => !(props.item.kind === 'image' && gallery.clientConfig.value.gallery_image_mode === 'original')
)
const thumbWidths = computed(() => {
  const max = Math.max(64, Math.round(Number(gallery.clientConfig.value.thumb_size) || 1024))
  const widths = [320, 640, 1024].filter((width) => width < max)
  widths.push(max)
  return [...new Set(widths)].sort((a, b) => a - b)
})
const preferredThumbWidth = computed(() => {
  const widths = thumbWidths.value
  return widths.includes(640) ? 640 : widths[widths.length - 1] || 640
})
const imageSrc = computed(() => {
  if (!usingThumbnail.value || (props.item.kind === 'image' && thumbFailed.value)) {
    return gallery.fileUrl(props.item)
  }
  return gallery.thumbUrl(props.item, preferredThumbWidth.value)
})
const imageSrcset = computed(() => {
  if (!usingThumbnail.value || (props.item.kind === 'image' && thumbFailed.value)) {
    return undefined
  }
  return thumbWidths.value
    .map((width) => `${gallery.thumbUrl(props.item, width)} ${width}w`)
    .join(', ')
})

// 拍摄时间已下线，卡片统一显示文件修改时间。
const timeText = computed(() =>
  formatDateTime(new Date((props.item.mtime || 0) * 1000).toISOString())
)
const folderText = computed(() => {
  const parts = (props.item.folder || '').split(/[\\/]+/).filter(Boolean)
  return parts[parts.length - 1] || props.item.folder || ''
})
const meta = computed(() => {
  const bits: string[] = []
  if (showSize.value) bits.push(formatBytes(props.item.size))
  if (showDimensions.value && props.item.width && props.item.height) {
    bits.push(`${props.item.width}×${props.item.height}`)
  }
  if (showTime.value && props.item.mtime) bits.push(timeText.value)
  if (showFolder.value && folderText.value) bits.push(folderText.value)
  return bits.join(' · ')
})

const hasInfo = computed(() => showName.value || Boolean(meta.value))
</script>

<template>
  <button
    type="button"
    class="photo-card"
    :class="{ 'is-select-mode': selectMode, 'is-selected': selected }"
    :title="showName ? item.name : undefined"
    :aria-pressed="selectMode ? selected : undefined"
    @click="onClick"
    @dragstart.prevent
    @contextmenu.prevent
    @pointerdown="emit('press-start', item.id, $event)"
    @pointermove="emit('press-move', $event)"
    @pointerup="emit('press-end')"
    @pointercancel="emit('press-end')"
    @pointerleave="emit('press-end')"
  >
    <span v-if="selectMode && selected" class="photo-select-mark" aria-hidden="true">
      <UIcon name="i-lucide-check" />
    </span>
    <div class="photo-frame" :class="{ 'is-fallback': failed }" :style="frameStyle">
      <div v-if="!loaded && !failed" class="photo-skeleton" />
      <img
        v-if="!failed"
        :src="imageSrc"
        :srcset="imageSrcset"
        sizes="(max-width: 640px) 50vw, (max-width: 1024px) 25vw, 20vw"
        :alt="item.name"
        :loading="priority ? 'eager' : 'lazy'"
        :fetchpriority="priority ? 'high' : 'low'"
        decoding="async"
        class="photo-img"
        :class="{ 'is-loaded': loaded }"
        @load="onImageLoad"
        @error="onImageError"
      />
      <div v-else class="photo-fallback">
        <img
          class="photo-fallback-art"
          src="/images/fallback-empty-frame-card-labeled.webp"
          alt="加载失败"
          width="1024"
          height="1024"
        />
      </div>

      <div class="photo-top">
        <span v-if="item.is_live" class="photo-chip is-live">
          <UIcon name="i-lucide-radio" /> 实况
        </span>
        <span v-else-if="item.kind === 'video'" class="photo-chip">
          <UIcon name="i-lucide-video" /> {{ formatDuration(item.duration) }}
        </span>
      </div>

      <span v-if="item.is_favorite" class="photo-favorite" role="img" title="已收藏" aria-label="已收藏">
        <svg viewBox="0 0 24 24" aria-hidden="true" focusable="false">
          <path d="M20.84 4.61a5.5 5.5 0 0 0-7.78 0L12 5.67l-1.06-1.06a5.5 5.5 0 0 0-7.78 7.78l1.06 1.06L12 21.23l7.78-7.78 1.06-1.06a5.5 5.5 0 0 0 0-7.78z" />
        </svg>
      </span>

      <span v-if="item.kind === 'video'" class="photo-play">
        <UIcon name="i-lucide-play" />
      </span>
    </div>

    <div v-if="hasInfo" class="photo-info">
      <span v-if="showName" class="photo-name" :title="item.name">{{ item.name }}</span>
      <span v-if="meta" class="photo-sub">{{ meta }}</span>
    </div>
  </button>
</template>
