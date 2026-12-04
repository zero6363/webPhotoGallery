<script setup lang="ts">
useHead({ title: '压缩包阅读器 · 光影库' })

interface ArchiveEntry {
  index: number
  name: string
  size: number
  is_image: boolean
  width: number
  height: number
  taken_at: string | null
}

interface ArchiveDetail extends ArchiveItem {
  cover: string | null
  entries: ArchiveEntry[]
  progress: { last_index: number; updated_at: string } | null
  message?: string
}

type ReaderMode = 'grid' | 'single' | 'double' | 'webtoon'

const route = useRoute()
const api = useApi()
const archive = ref<ArchiveDetail | null>(null)
const loading = ref(true)
const error = ref('')
const mode = ref<ReaderMode>('grid')
const page = ref(0)
const resumeAt = ref<number | null>(null)
const readerRef = ref<HTMLElement | null>(null)
const isFullscreen = ref(false)
const failed = reactive<Record<number, boolean>>({})

let saveTimer: ReturnType<typeof setTimeout> | null = null
let touchStartX = 0

const entries = computed(() => archive.value?.entries || [])
const count = computed(() => entries.value.length)
const current = computed(() => entries.value[page.value] || null)
const visiblePages = computed(() => {
  if (mode.value === 'double') return entries.value.slice(page.value, page.value + 2)
  return current.value ? [current.value] : []
})
const pageLabel = computed(() => {
  if (!count.value) return '0 / 0'
  if (mode.value === 'double') {
    return `${page.value + 1}-${Math.min(page.value + 2, count.value)} / ${count.value}`
  }
  return `${page.value + 1} / ${count.value}`
})

const modes: Array<{ value: ReaderMode; label: string; icon: string }> = [
  { value: 'grid', label: '缩略图', icon: 'i-lucide-layout-grid' },
  { value: 'single', label: '单页', icon: 'i-lucide-book-open' },
  { value: 'double', label: '双页', icon: 'i-lucide-panels-top-left' },
  { value: 'webtoon', label: '条漫', icon: 'i-lucide-scroll-text' }
]

function thumbUrl(entry: ArchiveEntry) {
  return `/api/archives/${archive.value?.id}/entries/${entry.index}/thumb`
}

function fileUrl(entry: ArchiveEntry) {
  return `/api/archives/${archive.value?.id}/entries/${entry.index}/file`
}

function downloadUrl(entry: ArchiveEntry) {
  return `${fileUrl(entry)}?dl=1`
}

async function load() {
  loading.value = true
  error.value = ''
  try {
    const data = await api<ArchiveDetail>(`/api/archives/${route.params.id}`)
    data.entries.sort((a, b) => a.index - b.index)
    archive.value = data
    const last = data.progress?.last_index ?? 0
    if (last > 0 && last < data.entries.length) resumeAt.value = last
    page.value = Math.min(Math.max(last, 0), Math.max(data.entries.length - 1, 0))
    if (data.entries.length) mode.value = 'grid'
  } catch {
    error.value = '没有找到这个压缩包，可能已被移动或删除。'
  } finally {
    loading.value = false
  }
}

function saveProgress() {
  if (!archive.value || !count.value) return
  const value = Math.min(Math.max(page.value, 0), count.value - 1)
  fetch(`/api/archives/${archive.value.id}/progress`, {
    method: 'POST',
    headers: { 'Content-Type': 'application/json' },
    body: JSON.stringify({ index: value }),
    keepalive: true
  }).catch(() => {})
}

function scheduleSave() {
  if (saveTimer) clearTimeout(saveTimer)
  saveTimer = setTimeout(saveProgress, 700)
}

function clampPage(next: number) {
  return Math.min(Math.max(next, 0), Math.max(count.value - 1, 0))
}

function goTo(next: number) {
  if (!count.value) return
  page.value = clampPage(next)
  resumeAt.value = null
  if (mode.value === 'grid') mode.value = 'single'
  scheduleSave()
}

function step(delta: number) {
  const size = mode.value === 'double' ? 2 : 1
  goTo(page.value + delta * size)
}

function setMode(next: ReaderMode) {
  if (next === 'single' || next === 'double') {
    if (count.value) page.value = clampPage(page.value)
  }
  mode.value = next
  resumeAt.value = null
}

function openAt(index: number) {
  page.value = clampPage(index)
  mode.value = 'single'
  resumeAt.value = null
  scheduleSave()
}

function resume() {
  if (resumeAt.value === null) return
  const target = resumeAt.value
  resumeAt.value = null
  page.value = clampPage(target)
  mode.value = 'single'
  scheduleSave()
}

function markFailed(index: number) {
  failed[index] = true
}

function retry(index: number) {
  failed[index] = false
}

function toggleFullscreen() {
  if (!readerRef.value) return
  if (document.fullscreenElement) {
    document.exitFullscreen().catch(() => {})
  } else {
    readerRef.value.requestFullscreen().catch(() => {})
  }
}

function onFullscreenChange() {
  isFullscreen.value = Boolean(document.fullscreenElement)
}

function onKeydown(event: KeyboardEvent) {
  if (event.key === 'Escape') {
    if (document.fullscreenElement) {
      document.exitFullscreen().catch(() => {})
      return
    }
    return
  }
  if (mode.value !== 'single' && mode.value !== 'double') return
  if (event.key === 'ArrowRight' || event.key === 'ArrowDown') {
    event.preventDefault()
    step(1)
  } else if (event.key === 'ArrowLeft' || event.key === 'ArrowUp') {
    event.preventDefault()
    step(-1)
  }
}

function onTouchStart(event: TouchEvent) {
  touchStartX = event.touches[0]?.clientX || 0
}

function onTouchEnd(event: TouchEvent) {
  if (mode.value !== 'single' && mode.value !== 'double') return
  const endX = event.changedTouches[0]?.clientX || 0
  const delta = endX - touchStartX
  if (Math.abs(delta) < 52) return
  step(delta < 0 ? 1 : -1)
}

watch(page, () => scheduleSave())

onMounted(() => {
  window.addEventListener('keydown', onKeydown)
  document.addEventListener('fullscreenchange', onFullscreenChange)
  load()
})

onBeforeUnmount(() => {
  window.removeEventListener('keydown', onKeydown)
  document.removeEventListener('fullscreenchange', onFullscreenChange)
  if (saveTimer) clearTimeout(saveTimer)
  saveProgress()
})
</script>

<template>
  <div ref="readerRef" class="page archive-detail reader-page">
    <div class="detail-crumb">
      <NuxtLink to="/archives"><UIcon name="i-lucide-arrow-left" /> 压缩包图库</NuxtLink>
    </div>

    <div v-if="loading" class="detail-loading">
      <UIcon name="i-lucide-loader-circle" class="animate-spin" />
      <span>正在读取压缩包信息…</span>
    </div>

    <div v-else-if="error" class="empty-state">
      <div class="empty-icon"><UIcon name="i-lucide-file-question" /></div>
      <strong>{{ error }}</strong>
      <NuxtLink to="/archives" class="detail-back">返回书架</NuxtLink>
    </div>

    <template v-else-if="archive">
      <header class="detail-head reader-head">
        <div class="detail-cover">
          <img v-if="archive.cover" :src="archive.cover" :alt="archive.name" loading="lazy" />
          <UIcon v-else name="i-lucide-file-archive" />
        </div>
        <div class="detail-heading">
          <p class="page-eyebrow">压缩包图库</p>
          <h1 class="page-title" :title="archive.name">{{ archive.name }}</h1>
          <p class="page-sub" :title="archive.path">{{ archive.path }}</p>
          <div class="detail-stats">
            <span><b>{{ archive.entry_count }}</b> 个条目</span>
            <span><b>{{ archive.image_count }}</b> 张图片</span>
            <span><b>{{ formatBytes(archive.size) }}</b> 文件大小</span>
            <span><b>{{ formatDateTime(new Date(archive.mtime * 1000).toISOString()) }}</b></span>
          </div>
        </div>
      </header>

      <div v-if="!count" class="detail-placeholder">
        <div class="detail-placeholder-art">
          <UIcon name="i-lucide-image-off" />
        </div>
        <strong>没有可阅读的图片</strong>
        <p>{{ archive.message || '这个压缩包里没有发现支持的图片格式。' }}</p>
        <NuxtLink to="/archives" class="detail-back">返回书架</NuxtLink>
      </div>

      <section v-else class="reader-shell">
        <div class="reader-toolbar">
          <div class="reader-modes" role="tablist" aria-label="阅读模式">
            <button
              v-for="item in modes"
              :key="item.value"
              type="button"
              class="reader-mode"
              :class="{ 'is-active': mode === item.value }"
              :aria-pressed="mode === item.value"
              :aria-label="item.label"
              @click="setMode(item.value)"
            >
              <UIcon :name="item.icon" />
              <span>{{ item.label }}</span>
            </button>
          </div>

          <div class="reader-nav" v-if="mode === 'single' || mode === 'double'">
            <button type="button" class="reader-icon-btn" aria-label="上一页" :disabled="page <= 0" @click="step(-1)">
              <UIcon name="i-lucide-chevron-left" />
            </button>
            <span class="reader-counter">{{ pageLabel }}</span>
            <button
              type="button"
              class="reader-icon-btn"
              aria-label="下一页"
              :disabled="page >= count - 1"
              @click="step(1)"
            >
              <UIcon name="i-lucide-chevron-right" />
            </button>
          </div>

          <div class="reader-actions">
            <a
              v-if="current && (mode === 'single' || mode === 'double')"
              class="reader-icon-btn"
              :href="downloadUrl(current)"
              :title="`下载 ${current.name}`"
              aria-label="下载当前图片"
            >
              <UIcon name="i-lucide-download" />
            </a>
            <button type="button" class="reader-icon-btn" :aria-label="isFullscreen ? '退出全屏' : '全屏阅读'" @click="toggleFullscreen">
              <UIcon :name="isFullscreen ? 'i-lucide-minimize' : 'i-lucide-maximize'" />
            </button>
          </div>
        </div>

        <button v-if="resumeAt !== null" type="button" class="reader-resume" @click="resume">
          <UIcon name="i-lucide-history" />
          <span>上次读到第 {{ resumeAt + 1 }} 页</span>
          <b>继续阅读</b>
        </button>

        <div v-if="mode === 'grid'" class="reader-grid">
          <button
            v-for="(entry, i) in entries"
            :key="entry.index"
            type="button"
            class="reader-cell"
            :title="entry.name"
            @click="openAt(i)"
          >
            <div class="reader-cell-frame">
              <img
                v-if="!failed[entry.index]"
                :src="thumbUrl(entry)"
                :alt="entry.name"
                loading="lazy"
                @error="markFailed(entry.index)"
              />
              <span v-else class="reader-cell-fail">
                <UIcon name="i-lucide-image-off" />
              </span>
            </div>
            <span class="reader-cell-index">{{ i + 1 }}</span>
          </button>
        </div>

        <div v-else-if="mode === 'webtoon'" class="reader-webtoon">
          <figure v-for="(entry, i) in entries" :key="entry.index" class="reader-strip">
            <img
              :src="fileUrl(entry)"
              :alt="entry.name"
              loading="lazy"
              @click="openAt(i)"
              @error="markFailed(entry.index)"
            />
            <figcaption>
              <span>{{ i + 1 }} / {{ count }}</span>
              <span>{{ entry.name }}</span>
            </figcaption>
          </figure>
        </div>

        <div
          v-else
          class="reader-stage"
          @touchstart.passive="onTouchStart"
          @touchend.passive="onTouchEnd"
        >
          <button
            type="button"
            class="reader-arrow is-prev"
            aria-label="上一页"
            :disabled="page <= 0"
            @click="step(-1)"
          >
            <UIcon name="i-lucide-chevron-left" />
          </button>

          <div class="reader-pages" :class="{ 'is-double': mode === 'double' }">
            <figure v-for="entry in visiblePages" :key="entry.index" class="reader-paper">
              <img
                v-if="!failed[entry.index]"
                :src="fileUrl(entry)"
                :alt="entry.name"
                @error="markFailed(entry.index)"
              />
              <div v-else class="reader-image-error">
                <UIcon name="i-lucide-image-off" />
                <strong>{{ entry.name }}</strong>
                <span>这张图可能使用了浏览器不支持的格式，或压缩包已变化。</span>
                <div class="reader-error-actions">
                  <a :href="downloadUrl(entry)">下载原图</a>
                  <button type="button" @click="retry(entry.index)">重试</button>
                </div>
              </div>
            </figure>
          </div>

          <button
            type="button"
            class="reader-arrow is-next"
            aria-label="下一页"
            :disabled="page >= count - 1"
            @click="step(1)"
          >
            <UIcon name="i-lucide-chevron-right" />
          </button>
        </div>

        <footer v-if="mode === 'single' || mode === 'double'" class="reader-footer">
          <span class="reader-file-name" :title="current?.name">{{ current?.name }}</span>
          <span>{{ current ? formatBytes(current.size) : '' }}</span>
        </footer>
      </section>
    </template>
  </div>
</template>
