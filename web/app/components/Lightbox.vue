<script setup lang="ts">
const props = defineProps<{
  open: boolean
  items: PhotoItem[]
  index: number
}>()

const emit = defineEmits<{
  'update:open': [value: boolean]
  'update:index': [value: number]
}>()

const gallery = useGallery()
const loaded = ref(false)
const failed = ref(false)

const current = computed(() => props.items[props.index])
const hasMultiple = computed(() => props.items.length > 1)

const src = computed(() => {
  if (!current.value) return ''
  return failed.value ? gallery.fileUrl(current.value) : gallery.previewUrl(current.value)
})

const takenText = computed(() => {
  const item = current.value
  if (!item) return ''
  if (item.taken_at) return formatDateTime(item.taken_at)
  return formatDateTime(new Date(item.mtime * 1000).toISOString())
})

const strip = computed(() => {
  const all = props.items
  if (all.length <= 12) return all.map((item, i) => ({ item, i }))
  const start = Math.max(0, Math.min(props.index - 6, all.length - 12))
  return all.slice(start, start + 12).map((item, offset) => ({ item, i: start + offset }))
})

function close() {
  emit('update:open', false)
}

function go(delta: number) {
  if (!props.items.length) return
  const next = (props.index + delta + props.items.length) % props.items.length
  emit('update:index', next)
}

function onKey(event: KeyboardEvent) {
  if (!props.open) return
  if (event.key === 'Escape') close()
  else if (event.key === 'ArrowLeft') go(-1)
  else if (event.key === 'ArrowRight') go(1)
}

watch(
  () => current.value?.id,
  () => {
    loaded.value = false
    failed.value = false
  }
)

watch(
  () => props.open,
  (value) => {
    if (!import.meta.client) return
    document.body.style.overflow = value ? 'hidden' : ''
  }
)

onMounted(() => window.addEventListener('keydown', onKey))
onBeforeUnmount(() => {
  window.removeEventListener('keydown', onKey)
  if (import.meta.client) document.body.style.overflow = ''
})
</script>

<template>
  <Teleport to="body">
    <div v-if="open && current" class="lightbox" @click.self="close">
        <header class="lightbox-bar">
          <div class="lightbox-title">
            <span class="lightbox-count">{{ index + 1 }} / {{ items.length }}</span>
            <strong :title="current.name">{{ current.name }}</strong>
          </div>
          <div class="lightbox-actions">
            <a
              :href="gallery.fileUrl(current)"
              target="_blank"
              rel="noopener"
              class="lightbox-btn"
              title="在新标签打开原图"
            >
              <UIcon name="i-lucide-external-link" />
            </a>
            <a
              :href="gallery.fileUrl(current, true)"
              class="lightbox-btn"
              title="下载原文件"
            >
              <UIcon name="i-lucide-download" />
            </a>
            <button type="button" class="lightbox-btn" title="关闭 (Esc)" @click="close">
              <UIcon name="i-lucide-x" />
            </button>
          </div>
        </header>

        <div class="lightbox-stage" @click.self="close">
          <button
            v-if="hasMultiple"
            type="button"
            class="lightbox-nav is-prev"
            title="上一张 (←)"
            @click.stop="go(-1)"
          >
            <UIcon name="i-lucide-chevron-left" />
          </button>

          <div class="lightbox-media" @click.stop>
            <div v-if="!loaded && current.kind === 'image'" class="lightbox-spinner">
              <UIcon name="i-lucide-loader-circle" class="animate-spin" />
            </div>

            <video
              v-if="current.kind === 'video'"
              :key="current.id"
              :src="gallery.fileUrl(current)"
              :poster="gallery.thumbUrl(current)"
              class="lightbox-video"
              controls
              autoplay
              playsinline
            />

            <img
              v-else
              :key="current.id"
              :src="src"
              :alt="current.name"
              class="lightbox-img"
              :class="{ 'is-loaded': loaded }"
              @load="loaded = true"
              @error="failed = true"
            />

            <div v-if="failed && current.kind === 'image'" class="lightbox-error">
              <UIcon name="i-lucide-file-warning" />
              <p>浏览器无法直接预览这种格式</p>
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
            @click.stop="go(1)"
          >
            <UIcon name="i-lucide-chevron-right" />
          </button>
        </div>

        <footer class="lightbox-foot">
          <div class="lightbox-meta">
            <span v-if="current.is_live" class="photo-chip is-live">实况照片</span>
            <span v-if="current.kind === 'video'" class="photo-chip">
              视频 {{ formatDuration(current.duration) }}
            </span>
            <span>{{ takenText }}</span>
            <span v-if="current.width">{{ current.width }} × {{ current.height }}</span>
            <span>{{ formatBytes(current.size) }}</span>
            <span class="lightbox-path" :title="current.folder">{{ current.folder || '根目录' }}</span>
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
  </Teleport>
</template>
