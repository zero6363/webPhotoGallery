<script setup lang="ts">
import type { ArchiveItem } from '~/composables/useArchiveGallery'

const props = withDefaults(
  defineProps<{
    archive: ArchiveItem
    coverStyle?: Record<string, string | number>
    coverFailed?: boolean
    coverLoaded?: boolean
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
    showName: undefined,
    showSize: undefined,
    showDimensions: undefined
  }
)

const emit = defineEmits<{
  open: []
  coverLoad: [event: Event]
  coverError: []
}>()

const cardDisplay = useCardDisplay()
const showName = computed(() => props.showName ?? cardDisplay.value.name)
const showSize = computed(() => props.showSize ?? cardDisplay.value.size)
const showDimensions = computed(() => props.showDimensions ?? cardDisplay.value.dimensions)
const showTime = computed(() => cardDisplay.value.time)

const archiveExtension = computed(() =>
  (props.archive.name.split('.').pop() || 'zip').toLowerCase()
)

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
        :class="{ 'is-cover-empty': !archive.cover || coverFailed }"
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
          <img
            class="archive-cover-empty-art"
            src="/images/fallback-empty-frame-card-labeled.webp"
            alt="加载失败"
            width="1024"
            height="1024"
          />
        </div>
        <span class="archive-ext" :title="`${archiveExtension.toUpperCase()} · ${formatBytes(archive.size)}`">
          {{ archiveExtension.toUpperCase() }}<span v-if="archive.size > 0" class="archive-ext-size">{{ formatCompactBytes(archive.size) }}</span>
        </span>
        <span class="archive-status" :class="{ 'is-ready': archive.indexed }" :title="archive.indexed ? '已建立索引' : '未建立索引'">
          <UIcon :name="archive.indexed ? 'i-lucide-images' : archive.entry_count > 0 ? 'i-lucide-list' : 'i-lucide-clock'" />
          {{ countText }}
        </span>
        <div class="archive-cover-badges">
          <span class="archive-cache" :class="{ 'is-ready': archive.cache_ready }">
            <UIcon :name="archive.cache_ready ? 'i-lucide-hard-drive-download' : 'i-lucide-hard-drive'" />
            {{ archive.cache_ready ? '已缓存' : '未缓存' }}
          </span>
          <span class="archive-count" :title="`${archive.entry_count} 个条目`">
            <UIcon name="i-lucide-files" />{{ archive.entry_count }}
          </span>
          <span v-if="showTime" class="archive-date">{{ dateText }}</span>
        </div>
        <span class="archive-shine" />
      </div>
      <div v-if="showName || meta" class="archive-body">
        <strong v-if="showName" class="archive-title" :title="archive.name">{{ archive.name }}</strong>
        <p v-if="meta" class="archive-meta">{{ meta }}</p>
      </div>
    </NuxtLink>
  </div>
</template>
