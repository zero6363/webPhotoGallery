<script setup lang="ts">
const props = defineProps<{
  open: boolean
  items: PhotoItem[]
  index: number
  total?: number
  navigating?: boolean
  showFavorite?: boolean
}>()

const emit = defineEmits<{
  'update:open': [value: boolean]
  'update:index': [value: number]
  navigate: [delta: number]
  favorite: [item: PhotoItem, value: boolean]
  deleted: [id: number]
}>()

const gallery = useGallery()
const api = useApi()
const loaded = ref(false)
const failed = ref(false)
const busy = ref(false)
const actionError = ref('')

const current = computed(() => props.items[props.index])
const hasMultiple = computed(() => (props.total ?? props.items.length) > 1)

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
  if (!props.items.length || props.navigating) return
  emit('navigate', delta)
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
  if (!window.confirm(`确定把「${item.name}」移动到删除目录吗？`)) return
  busy.value = true
  actionError.value = ''
  try {
    await api(`/api/media/${item.id}/delete`, { method: 'POST' })
    emit('deleted', item.id)
    close()
  } catch (e: any) {
    actionError.value = e?.data?.message || e?.message || '删除失败'
  } finally {
    busy.value = false
  }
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
    actionError.value = ''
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
            <button
              v-if="showFavorite !== false"
              type="button"
              class="lightbox-btn"
              :class="{ 'is-favorite': current.is_favorite }"
              :disabled="busy"
              :title="current.is_favorite ? '取消收藏' : '收藏图片'"
              @click="toggleFavorite"
            >
              <UIcon
                :name="busy ? 'i-lucide-loader-circle' : 'i-lucide-heart'"
                :class="{ 'animate-spin': busy }"
              />
            </button>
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
            <button
              type="button"
              class="lightbox-btn is-danger"
              :disabled="busy"
              title="删除到删除目录"
              @click="deleteCurrent"
            >
              <UIcon name="i-lucide-trash-2" />
            </button>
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
            :disabled="navigating"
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
            :disabled="navigating"
            @click.stop="go(1)"
          >
            <UIcon name="i-lucide-chevron-right" />
          </button>
        </div>

        <footer class="lightbox-foot">
          <p v-if="actionError" class="lightbox-action-error">
            <UIcon name="i-lucide-circle-alert" /> {{ actionError }}
          </p>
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
