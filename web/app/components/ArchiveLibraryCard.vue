<script setup lang="ts">
import type { ArchiveItem } from '~/composables/useArchiveGallery'

const props = withDefaults(
  defineProps<{
    archive: ArchiveItem
    coverStyle?: Record<string, string | number>
    coverFailed?: boolean
    coverLoaded?: boolean
    deleting?: boolean
    metaText: string
    countText: string
    dateText: string
    showName?: boolean
    showSize?: boolean
    showDimensions?: boolean
  }>(),
  {
    coverStyle: undefined,
    coverFailed: false,
    coverLoaded: false,
    deleting: false,
    showName: undefined,
    showSize: undefined,
    showDimensions: undefined
  }
)

const emit = defineEmits<{
  open: []
  delete: []
  coverLoad: [event: Event]
  coverError: []
}>()

const cardDisplay = useCardDisplay()
const showName = computed(() => props.showName ?? cardDisplay.value.name)
const showSize = computed(() => props.showSize ?? cardDisplay.value.size)
const showDimensions = computed(() => props.showDimensions ?? cardDisplay.value.dimensions)

const naturalWidth = ref(0)
const naturalHeight = ref(0)

function onCoverLoad(event: Event) {
  const image = event.target as HTMLImageElement
  if (image.naturalWidth > 0 && image.naturalHeight > 0) {
    naturalWidth.value = image.naturalWidth
    naturalHeight.value = image.naturalHeight
  }
  emit('coverLoad', event)
}

const coverWidth = computed(
  () => props.archive.cover_width || naturalWidth.value
)
const coverHeight = computed(
  () => props.archive.cover_height || naturalHeight.value
)

const meta = computed(() => {
  const bits: string[] = []
  if (showSize.value) bits.push(formatBytes(props.archive.size))
  if (showDimensions.value && coverWidth.value && coverHeight.value) {
    bits.push(`${coverWidth.value}×${coverHeight.value}`)
  }
  return bits.join(' · ')
})
</script>

<template>
  <div class="archive-card-wrap" :data-archive-id="archive.id">
    <NuxtLink
      :to="`/archives/${archive.id}`"
      class="archive-card"
      :title="showName ? archive.name : undefined"
      @click="emit('open')"
    >
      <div
        class="archive-cover"
        :style="archive.cover && !coverFailed ? coverStyle : undefined"
      >
        <img
          v-if="archive.cover && !coverFailed"
          :src="archive.cover"
          :alt="archive.name"
          loading="lazy"
          :class="{ 'is-loaded': coverLoaded }"
          @load="onCoverLoad"
          @error="emit('coverError')"
        />
        <div v-else class="archive-cover-empty">
          <UIcon name="i-lucide-file-archive" class="archive-icon" />
          <span>{{ archive.cache_ready ? '预览不可用' : '打开后生成预览' }}</span>
        </div>
        <span class="archive-ext">{{ (archive.name.split('.').pop() || 'zip').toUpperCase() }}</span>
        <span class="archive-cache" :class="{ 'is-ready': archive.cache_ready }">
          <UIcon :name="archive.cache_ready ? 'i-lucide-hard-drive-download' : 'i-lucide-hard-drive'" />
          {{ archive.cache_ready ? '已缓存' : '未缓存' }}
        </span>
        <span class="archive-shine" />
      </div>
      <div class="archive-body">
        <strong v-if="showName" class="archive-title" :title="archive.name">{{ archive.name }}</strong>
        <p v-if="meta || metaText" class="archive-meta">
          <template v-if="meta">{{ meta }}</template>
          <template v-if="meta && metaText"> · </template>
          <template v-if="metaText">{{ metaText }}</template>
        </p>
        <div class="archive-foot">
          <span v-if="archive.indexed"><UIcon name="i-lucide-images" /> {{ countText }}</span>
          <span v-else-if="archive.entry_count > 0"><UIcon name="i-lucide-list" /> {{ countText }}</span>
          <span v-else><UIcon name="i-lucide-clock" /> {{ countText }}</span>
          <span>{{ dateText }}</span>
        </div>
      </div>
    </NuxtLink>
    <button
      type="button"
      class="archive-card-delete"
      :disabled="deleting"
      :aria-label="`删除压缩包 ${archive.name}`"
      title="删除压缩包"
      @click.prevent.stop="emit('delete')"
    >
      <UIcon name="i-lucide-trash-2" />
    </button>
  </div>
</template>
