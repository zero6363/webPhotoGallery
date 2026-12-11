<script setup lang="ts">
import type { ArchiveEntry } from '~/composables/useArchiveGallery'

const props = withDefaults(
  defineProps<{
    archiveId: number
    entry: ArchiveEntry
    showName?: boolean
    showSize?: boolean
    showDimensions?: boolean
  }>(),
  {
    showName: undefined,
    showSize: undefined,
    showDimensions: undefined
  }
)

const emit = defineEmits<{ open: []; ratio: [ratio: number] }>()

const loaded = ref(false)
const failed = ref(false)
const naturalRatio = ref<number | null>(null)
const naturalWidth = ref(0)
const naturalHeight = ref(0)
const cardDisplay = useCardDisplay()
const { frameStyleFor } = useImageLayout()

const showName = computed(() => props.showName ?? cardDisplay.value.name)
const showSize = computed(() => props.showSize ?? cardDisplay.value.size)
const showDimensions = computed(() => props.showDimensions ?? cardDisplay.value.dimensions)
const displayName = computed(() => props.entry.name)
const ratio = computed(() => {
  if (naturalRatio.value) return naturalRatio.value
  if (props.entry.width > 0 && props.entry.height > 0) {
    return props.entry.width / props.entry.height
  }
  return 4 / 3
})
const frameStyle = computed(() => frameStyleFor(ratio.value))
function onImageLoad(event: Event) {
  const image = event.target as HTMLImageElement
  if (image.naturalWidth > 0 && image.naturalHeight > 0) {
    naturalWidth.value = image.naturalWidth
    naturalHeight.value = image.naturalHeight
    naturalRatio.value = image.naturalWidth / image.naturalHeight
    // 压缩包索引默认不读取每张图的宽高，等原图解码后把真实比例交给网格重排。
    emit('ratio', naturalRatio.value)
  }
  loaded.value = true
}
const src = computed(
  () => `/api/archives/${props.archiveId}/entries/${props.entry.index}/file`
)
const displayWidth = computed(() => props.entry.width || naturalWidth.value)
const displayHeight = computed(() => props.entry.height || naturalHeight.value)
const meta = computed(() => {
  const bits: string[] = []
  if (showSize.value) bits.push(formatBytes(props.entry.size))
  if (showDimensions.value && displayWidth.value && displayHeight.value) {
    bits.push(`${displayWidth.value}×${displayHeight.value}`)
  }
  return bits.join(' · ')
})
const hasInfo = computed(
  () => showName.value || Boolean(meta.value)
)
</script>

<template>
  <button
    type="button"
    class="photo-card archive-photo-card"
    :title="entry.name"
    :aria-label="`查看 ${displayName} 详情`"
    @click="$emit('open')"
  >
    <div class="photo-frame" :class="{ 'is-fallback': failed }" :style="frameStyle">
      <div v-if="!loaded && !failed" class="photo-skeleton" />
      <img
        v-if="!failed"
        :src="src"
        :alt="entry.name"
        loading="lazy"
        decoding="async"
        class="photo-img"
        :class="{ 'is-loaded': loaded }"
        @load="onImageLoad"
        @error="failed = true"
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
    </div>

    <div v-if="hasInfo" class="photo-info">
      <span v-if="showName" class="photo-name" :title="entry.name">{{ displayName }}</span>
      <span v-if="meta" class="photo-sub">{{ meta }}</span>
    </div>
  </button>
</template>
