<script setup lang="ts">
const props = defineProps<{ item: PhotoItem }>()
const emit = defineEmits<{ open: []; ratio: [ratio: number] }>()

const gallery = useGallery()
const cardDisplay = useCardDisplay()
const { frameStyleFor } = useImageLayout()
const loaded = ref(false)
const failed = ref(false)
const naturalRatio = ref<number | null>(null)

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

const showName = computed(() => cardDisplay.value.name)
const showSize = computed(() => cardDisplay.value.size)
const showDimensions = computed(() => cardDisplay.value.dimensions)
const showTakenAt = computed(() => cardDisplay.value.takenAt)
const showFolder = computed(() => cardDisplay.value.folder)

// 视频仍使用缩略图；图片在“原图模式”下直接请求原文件，
// 由原生 loading="lazy" 只加载视口附近的图片。
const imageSrc = computed(() => {
  if (
    props.item.kind === 'image' &&
    gallery.clientConfig.value.gallery_image_mode === 'original'
  ) {
    return gallery.fileUrl(props.item)
  }
  return gallery.thumbUrl(props.item)
})

const takenText = computed(() =>
  formatDateTime(
    props.item.taken_at || new Date((props.item.mtime || 0) * 1000).toISOString()
  )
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
  if (showTakenAt.value && (props.item.taken_at || props.item.mtime)) bits.push(takenText.value)
  if (showFolder.value && folderText.value) bits.push(folderText.value)
  return bits.join(' · ')
})

const hasInfo = computed(() => showName.value || Boolean(meta.value))
</script>

<template>
  <button type="button" class="photo-card" :title="showName ? item.name : undefined" @click="$emit('open')">
    <div class="photo-frame" :style="frameStyle">
      <div v-if="!loaded && !failed" class="photo-skeleton" />
      <img
        v-if="!failed"
        :src="imageSrc"
        :alt="item.name"
        loading="lazy"
        decoding="async"
        class="photo-img"
        :class="{ 'is-loaded': loaded }"
        @load="onImageLoad"
        @error="failed = true"
      />
      <div v-else class="photo-fallback">
        <UIcon name="i-lucide-image-off" />
        <span>无法预览</span>
      </div>

      <div class="photo-top">
        <span v-if="item.is_live" class="photo-chip is-live">
          <UIcon name="i-lucide-radio" /> 实况
        </span>
        <span v-else-if="item.kind === 'video'" class="photo-chip">
          <UIcon name="i-lucide-video" /> {{ formatDuration(item.duration) }}
        </span>
      </div>

      <span v-if="item.is_favorite" class="photo-favorite" title="已收藏">
        <UIcon name="i-lucide-heart" />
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
