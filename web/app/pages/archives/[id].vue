<script setup lang="ts">
import type {
  ArchiveCacheStatus,
  ArchiveDetail,
  ArchiveEntry,
  ArchiveProgress
} from '~/composables/useArchiveGallery'

useHead({ title: '压缩包网格 · 相屿' })

const route = useRoute()
const api = useApi()
const gallery = useGallery()
const { imageLayout, layoutClass } = useImageLayout()
const { columns } = gallery

const archive = ref<ArchiveDetail | null>(null)
const reader = useArchiveReader(() => Number(route.params.id) || archive.value?.id || 0)
const {
  items: pageEntries,
  total: totalEntries,
  loading: entriesLoading,
  hasMore,
  page,
  startPage,
  pageSize: readerPageSize,
  pageCount,
  search: readerSearch,
  sort: readerSort,
  dir: readerDir,
  loadPage: loadReaderPage,
  loadMore: loadReaderMore,
  reload: reloadReader,
  setSort: setReaderSort,
  toggleDir: toggleReaderDir
} = reader
const loading = ref(true)
const error = ref('')
const reindexing = ref(false)
const reindexError = ref('')
const mainEl = ref<HTMLElement | null>(null)
const gridRef = ref<HTMLElement | null>(null)
const detailMenu = ref<HTMLDetailsElement | null>(null)
const confirmDropCache = ref(false)
const droppingCache = ref(false)
const cacheNotice = ref('')
const cacheProgress = ref<ArchiveProgress | null>(null)
const cacheStatusError = ref('')
let cachePollTimer: ReturnType<typeof setTimeout> | null = null
let cachePollStopped = false
const confirmDeleteArchive = ref(false)
const deletingArchive = ref(false)
const deleteError = ref('')
const lightboxOpen = ref(false)
const lightboxIndex = ref(0)
const resumeAt = ref<number | null>(null)
const suspendAutoLoad = ref(true)

const maxColumns = 16
const viewportWidth = ref(import.meta.client ? window.innerWidth : 1440)
const responsiveMaxColumns = computed(() => {
  if (viewportWidth.value < 640) return 2
  if (viewportWidth.value < 900) return 3
  return maxColumns
})
const displayColumns = computed(() => Math.min(columns.value, maxColumns))
const readerSortItems = [
  { value: 'mtime', label: '按修改时间' },
  { value: 'name', label: '按文件名' },
  { value: 'size', label: '按文件大小' }
]

function closeDetailMenu() {
  detailMenu.value?.removeAttribute('open')
}

const effectiveColumns = computed(() =>
  Math.min(
    displayColumns.value,
    responsiveMaxColumns.value,
    Math.max(1, totalEntries.value)
  )
)
const sparseGrid = computed(() => totalEntries.value > 0 && totalEntries.value < displayColumns.value)
const pageRatioOverrides = ref<Record<number, number>>({})
const pageRatios = computed(() => {
  const overrides = pageRatioOverrides.value
  return pageEntries.value.map((entry) => {
    if (overrides[entry.index]) return overrides[entry.index]
    if (entry.width > 0 && entry.height > 0) return entry.width / entry.height
    return 4 / 3
  })
})
function setArchiveRatio(entry: ArchiveEntry | undefined, ratio: number) {
  if (!entry || !Number.isFinite(ratio) || ratio <= 0) return
  if (pageRatioOverrides.value[entry.index] === ratio) return
  pageRatioOverrides.value = { ...pageRatioOverrides.value, [entry.index]: ratio }
}
watch([() => archive.value?.id, page, readerSort, readerDir], () => {
  pageRatioOverrides.value = {}
})
function entryAt(index: number) {
  return pageEntries.value[index] || pageEntries.value[0]
}
const count = computed(() => totalEntries.value)
const pathParts = computed(() => (archive.value?.path || '').split(/[\\/]+/).filter(Boolean))
const pathName = computed(() => pathParts.value[pathParts.value.length - 1] || archive.value?.path || '')
const pathParent = computed(() => pathParts.value.slice(0, -1).join('\\'))
const currentEntry = computed(() => pageEntries.value[lightboxIndex.value] || null)
const cacheReady = computed(() => archive.value?.cache?.ready === true)
const extracting = computed(
  () => !cacheReady.value && cacheProgress.value?.running === true
)
const cachePercent = computed(() => {
  const progress = cacheProgress.value
  if (!progress) return null
  if (progress.total > 0) {
    return Math.min(100, Math.max(0, Math.round((progress.done / progress.total) * 100)))
  }
  if (progress.bytes_total > 0) {
    return Math.min(
      100,
      Math.max(0, Math.round((progress.bytes_done / progress.bytes_total) * 100))
    )
  }
  return null
})
const cacheProgressLabel = computed(() => {
  const progress = cacheProgress.value
  if (cacheStatusError.value) return cacheStatusError.value
  if (progress?.error) return `解压失败：${progress.error}`
  if (cacheReady.value) return '包内图片已缓存'
  if (!progress) return '正在准备解压…'
  if (progress.queued) {
    return progress.queue_position > 0
      ? `排队中 · 第 ${progress.queue_position} 位（共 ${progress.queue_len} 个解压任务）`
      : '排队等待解压…'
  }
  if (progress.total > 0) {
    return progress.current
      ? `正在解压 ${progress.done}/${progress.total} · ${progress.current}`
      : `正在解压 ${progress.done}/${progress.total}`
  }
  return '正在解压…'
})
const cacheBarStyle = computed(() =>
  extracting.value && cachePercent.value !== null
    ? { width: `${cachePercent.value}%` }
    : undefined
)

function stopCachePoll() {
  cachePollStopped = true
  if (cachePollTimer) {
    clearTimeout(cachePollTimer)
    cachePollTimer = null
  }
}

function scheduleCachePoll(delay = 550) {
  if (cachePollStopped) return
  if (cachePollTimer) clearTimeout(cachePollTimer)
  cachePollTimer = setTimeout(pollCacheStatus, delay)
}

async function pollCacheStatus() {
  if (cachePollStopped || !archive.value) return
  try {
    const status = await api<ArchiveCacheStatus>(
      `/api/archives/${archive.value.id}/cache/status`
    )
    cacheProgress.value = status.progress
    cacheStatusError.value = status.error || ''
    if (status.cache) archive.value.cache = status.cache
    if (status.ready) {
      if (archive.value.cache) archive.value.cache.ready = true
      stopCachePoll()
      await reloadReader()
      return
    }
    if (status.progress?.error) {
      cacheStatusError.value = status.progress.error
      stopCachePoll()
      return
    }
    if (!status.progress?.running && !status.progress?.queued && !status.error) {
      stopCachePoll()
      return
    }
  } catch {
    // 后端暂时不可用时继续重试，页面仍可逐张读取压缩包内图片。
  }
  scheduleCachePoll()
}

function startCachePoll(delay = 400) {
  stopCachePoll()
  cachePollStopped = false
  scheduleCachePoll(delay)
}

function primeCacheProgress(detail: ArchiveDetail) {
  cacheProgress.value = detail.cache_progress || null
  cacheStatusError.value = detail.cache_error || ''
  const hasImages = detail.entries.some((entry) => entry.is_image)
  if (detail.cache?.ready) {
    stopCachePoll()
    return
  }
  if (hasImages) startCachePoll()
  else stopCachePoll()
}

function requestDropCache() {
  if (!cacheReady.value) return
  confirmDropCache.value = true
}

async function dropCache() {
  if (!archive.value) return
  droppingCache.value = true
  cacheNotice.value = ''
  try {
    const result = await api<{ ok: boolean; freed_bytes: number }>(
      `/api/archives/${archive.value.id}/cache/drop`,
      { method: 'POST' }
    )
    if (archive.value.cache) {
      archive.value.cache.ready = false
      archive.value.cache.files = 0
      archive.value.cache.bytes = 0
    }
    cacheProgress.value = null
    cacheStatusError.value = ''
    stopCachePoll()
    cacheNotice.value = `已删除此压缩包缓存（${formatBytes(result.freed_bytes || 0)}）`
  } catch {
    cacheNotice.value = '删除压缩包缓存失败，请稍后重试'
  } finally {
    droppingCache.value = false
    confirmDropCache.value = false
  }
}

async function deleteArchive() {
  if (!archive.value || deletingArchive.value) return
  deletingArchive.value = true
  deleteError.value = ''
  try {
    await api(`/api/archives/${archive.value.id}/delete`, { method: 'POST' })
    confirmDeleteArchive.value = false
    lightboxOpen.value = false
    await navigateTo('/archives')
  } catch (e: any) {
    deleteError.value = e?.data?.message || e?.message || '删除压缩包失败，请稍后重试'
    confirmDeleteArchive.value = false
  } finally {
    deletingArchive.value = false
  }
}

function sortEntriesForResume(list: ArchiveEntry[]) {
  const direction = readerDir.value === 'asc' ? 1 : -1
  return [...list]
    .filter((entry) => entry.is_image)
    .sort((a, b) => {
      let result = 0
      if (readerSort.value === 'name') {
        result = a.name.localeCompare(b.name, 'zh-CN', { numeric: true, sensitivity: 'base' })
      } else if (readerSort.value === 'size') {
        result = a.size - b.size
      } else {
        result = a.mtime - b.mtime
      }
      if (result === 0) result = a.index - b.index
      return result * direction
    })
}

async function load() {
  loading.value = true
  error.value = ''
  reindexError.value = ''
  resumeAt.value = null
  stopCachePoll()
  try {
    const data = await api<ArchiveDetail>(`/api/archives/${route.params.id}`)
    data.entries.sort((a, b) => a.index - b.index)
    archive.value = data
    primeCacheProgress(data)
    await reloadReader()
    const last = data.progress?.last_index
    if (typeof last === 'number' && data.entries.length) {
      const ordered = sortEntriesForResume(data.entries)
      let position = ordered.findIndex((entry) => entry.index === last)
      if (position < 0) {
        position = ordered.findIndex((entry) => entry.index >= last)
      }
      if (position >= 0) {
        resumeAt.value = position
      }
    }
  } catch (e: any) {
    error.value =
      e?.data?.message || e?.message || '没有找到这个压缩包，可能已被移动或删除。'
  } finally {
    loading.value = false
  }
}

async function reindexArchive() {
  if (reindexing.value) return
  reindexing.value = true
  reindexError.value = ''
  try {
    await api(`/api/archives/${route.params.id}/reindex`, { method: 'POST' })
    await load()
  } catch (e: any) {
    reindexError.value =
      e?.data?.message || e?.message || '重新解压缓存或重新识别失败，请稍后重试'
  } finally {
    reindexing.value = false
  }
}

function scrollPageTop() {
  const container = mainEl.value
  if (!container) return
  const previous = container.style.scrollBehavior
  container.style.scrollBehavior = 'auto'
  container.scrollTop = 0
  container.style.scrollBehavior = previous
}

function goPage(next: number) {
  const target = Math.min(Math.max(Math.trunc(next), 1), pageCount.value)
  suspendAutoLoad.value = true
  scrollPageTop()
  void loadReaderPage(target)
  window.setTimeout(() => {
    if (suspendAutoLoad.value) suspendAutoLoad.value = false
  }, 600)
}

async function loadNextPage() {
  if (!hasMore.value) return
  await loadReaderMore()
}

useLoadMoreOnScroll({
  container: mainEl,
  hasMore,
  loading: entriesLoading,
  count: computed(() => pageEntries.value.length),
  loadMore: loadNextPage,
  trigger: displayColumns,
  paused: suspendAutoLoad,
  threshold: 120
})

function openAt(index: number) {
  lightboxIndex.value = Math.min(Math.max(index, 0), Math.max(pageEntries.value.length - 1, 0))
  lightboxOpen.value = true
  saveProgressAt(lightboxIndex.value)
  resumeAt.value = null
}

function postProgress(index: number) {
  if (!archive.value) return
  fetch(`/api/archives/${archive.value.id}/progress`, {
    method: 'POST',
    headers: { 'Content-Type': 'application/json' },
    body: JSON.stringify({ index: Math.max(0, index) }),
    keepalive: true
  }).catch(() => {})
}

function saveProgressAt(position: number) {
  const entry = pageEntries.value[position]
  if (!entry) return
  postProgress(entry.index)
}

function jumpToCard(card: HTMLElement, block: ScrollLogicalPosition = 'center') {
  const container = mainEl.value
  if (!container) return
  const containerRect = container.getBoundingClientRect()
  const cardRect = card.getBoundingClientRect()
  const offset =
    block === 'start'
      ? cardRect.top - containerRect.top - 12
      : cardRect.top - containerRect.top - Math.max(12, (container.clientHeight - cardRect.height) / 2)
  container.scrollTop = Math.max(0, container.scrollTop + offset)
}

async function resume() {
  if (resumeAt.value === null) return
  const target = Math.max(0, Math.min(resumeAt.value, Math.max(totalEntries.value - 1, 0)))
  const targetPage = Math.min(pageCount.value, Math.floor(target / readerPageSize.value) + 1)
  suspendAutoLoad.value = true
  await loadReaderPage(targetPage)
  resumeAt.value = null
  await nextTick()
  const localIndex = target - (targetPage - 1) * readerPageSize.value
  const card = gridRef.value?.querySelector<HTMLElement>(`[data-photo-index="${localIndex}"]`)
  if (card) {
    jumpToCard(card, 'center')
    card.classList.add('is-resume-target')
    window.setTimeout(() => card.classList.remove('is-resume-target'), 1800)
  }
  window.setTimeout(() => {
    if (suspendAutoLoad.value) suspendAutoLoad.value = false
  }, 600)
}

function releaseAutoLoad() {
  if (suspendAutoLoad.value) suspendAutoLoad.value = false
}

let searchTimer: ReturnType<typeof setTimeout> | null = null
watch(readerSearch, () => {
  if (searchTimer) clearTimeout(searchTimer)
  searchTimer = setTimeout(() => {
    suspendAutoLoad.value = true
    void reloadReader().finally(() => {
      scrollPageTop()
      window.setTimeout(() => {
        suspendAutoLoad.value = false
      }, 300)
    })
  }, 260)
})

watch(lightboxIndex, (index) => {
  if (!lightboxOpen.value) return
  saveProgressAt(index)
})

async function navigateArchiveLightbox(delta: number) {
  if (entriesLoading.value) return
  const next = lightboxIndex.value + delta
  if (next >= 0 && next < pageEntries.value.length) {
    lightboxIndex.value = next
    return
  }
  if (delta < 0 && startPage.value > 1) {
    await loadReaderPage(startPage.value - 1)
    await nextTick()
    lightboxIndex.value = Math.max(0, pageEntries.value.length - 1)
    return
  }
  if (delta > 0 && hasMore.value) {
    await loadReaderMore()
    await nextTick()
    if (next < pageEntries.value.length) lightboxIndex.value = next
  }
}

function syncViewportWidth() {
  viewportWidth.value = window.innerWidth
}

onMounted(async () => {
  mainEl.value = document.querySelector('.main-panel') as HTMLElement | null
  mainEl.value?.scrollTo({ top: 0 })
  if (import.meta.client) window.addEventListener('resize', syncViewportWidth)
  try {
    await gallery.ensureConfig()
    await load()
    if (route.query.resume && resumeAt.value !== null) {
      await nextTick()
      await resume()
    } else if (resumeAt.value === null) {
      window.setTimeout(() => {
        suspendAutoLoad.value = false
      }, 600)
    }
  } catch {
    error.value = '无法读取压缩包信息，请确认服务已启动。'
    loading.value = false
    suspendAutoLoad.value = false
  }
})

onBeforeUnmount(() => {
  stopCachePoll()
  if (searchTimer) clearTimeout(searchTimer)
  if (import.meta.client) window.removeEventListener('resize', syncViewportWidth)
})
</script>

<template>
  <div
    class="page archive-detail reader-page"
    @wheel.passive="releaseAutoLoad"
    @touchstart.passive="releaseAutoLoad"
    @pointerdown.passive="releaseAutoLoad"
  >
    <div class="detail-crumb">
      <NuxtLink to="/archives"><UIcon name="i-lucide-arrow-left" /> 压缩包图库</NuxtLink>
      <div v-if="archive" class="detail-crumb-actions">
        <button
          type="button"
          class="archive-delete-btn"
          :disabled="deletingArchive"
          @click="confirmDeleteArchive = true"
        >
          <UIcon name="i-lucide-trash-2" />
          删除压缩包
        </button>
        <button
          v-if="cacheReady"
          type="button"
          class="archive-delete-btn is-cache"
          :disabled="droppingCache"
          @click="requestDropCache"
        >
          <UIcon :name="droppingCache ? 'i-lucide-loader-circle' : 'i-lucide-trash-2'" :class="{ 'animate-spin': droppingCache }" />
          删除缓存
        </button>
      </div>
      <details v-if="archive" ref="detailMenu" class="detail-more">
        <summary class="detail-more-btn" aria-label="更多操作" title="更多操作">
          <UIcon name="i-lucide-ellipsis" />
        </summary>
        <div class="detail-more-panel">
          <button
            type="button"
            class="detail-more-item is-danger"
            :disabled="deletingArchive"
            @click="closeDetailMenu(); confirmDeleteArchive = true"
          >
            <UIcon name="i-lucide-trash-2" />
            删除压缩包
          </button>
          <button
            v-if="cacheReady"
            type="button"
            class="detail-more-item"
            :disabled="droppingCache"
            @click="closeDetailMenu(); requestDropCache()"
          >
            <UIcon :name="droppingCache ? 'i-lucide-loader-circle' : 'i-lucide-trash-2'" :class="{ 'animate-spin': droppingCache }" />
            删除缓存
          </button>
        </div>
      </details>
    </div>

    <div v-if="deleteError" class="notice-error archive-delete-error">
      <UIcon name="i-lucide-circle-alert" />
      <span>{{ deleteError }}</span>
    </div>

    <div v-if="cacheNotice" class="notice-success archive-cache-notice">
      <UIcon name="i-lucide-circle-check" />
      <span>{{ cacheNotice }}</span>
    </div>

    <div v-if="reindexError" class="notice-error archive-delete-error">
      <UIcon name="i-lucide-circle-alert" />
      <span>{{ reindexError }}</span>
    </div>

    <div v-if="loading && !archive" class="archive-index-loading">
      <UIcon name="i-lucide-loader-circle" class="animate-spin" />
      <span>正在读取压缩包条目…</span>
    </div>
    <div v-if="loading" class="photo-grid archive-loading-grid" :style="{ '--cols': displayColumns }">
      <div
        v-for="n in 12"
        :key="n"
        class="photo-skeleton is-card"
        :style="{ aspectRatio: n % 3 === 0 ? 3 / 4 : n % 4 === 0 ? 1 : 4 / 3 }"
      />
    </div>

    <div v-else-if="error" class="empty-state">
      <div class="empty-icon"><UIcon name="i-lucide-file-question" /></div>
      <strong>{{ error }}</strong>
      <p>如果压缩包文件仍然存在，可以删除旧的解压缓存并重新识别。</p>
      <button
        type="button"
        class="ghost-btn archive-reindex-btn"
        :disabled="reindexing"
        @click="reindexArchive"
      >
        <UIcon :name="reindexing ? 'i-lucide-loader-circle' : 'i-lucide-refresh-cw'" :class="{ 'animate-spin': reindexing }" />
        {{ reindexing ? '正在重新识别…' : '重新解压缓存并识别' }}
      </button>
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
          <p class="page-sub reader-path" :title="archive.path">
            <span v-if="pathParent" class="reader-path-parent">{{ pathParent }}</span><span v-if="pathParent" class="reader-path-sep" aria-hidden="true">\</span><span class="reader-path-name">{{ pathName }}</span>
          </p>
          <div class="detail-stats">
            <span><b>{{ archive.entry_count }}</b> 个条目</span>
            <span><b>{{ archive.image_count }}</b> 张图片</span>
            <span><b>{{ formatBytes(archive.size) }}</b> 文件大小</span>
            <span><b>{{ formatDateTime(new Date(archive.mtime * 1000).toISOString()) }}</b></span>
          </div>
          <button v-if="resumeAt !== null && resumeAt > 0" type="button" class="archive-resume-link" @click="resume">
            <UIcon name="i-lucide-history" />
            <span>上次列表看到第 {{ resumeAt + 1 }} 张</span>
            <b>继续查看</b>
          </button>
        </div>
      </header>

      <div v-if="!count" class="detail-placeholder">
        <div class="detail-placeholder-art">
          <UIcon name="i-lucide-image-off" />
        </div>
        <strong>没有可阅读的图片</strong>
        <p>{{ archive.message || '这个压缩包里没有发现支持的图片格式。' }}</p>
        <button
          type="button"
          class="ghost-btn archive-reindex-btn"
          :disabled="reindexing"
          @click="reindexArchive"
        >
          <UIcon :name="reindexing ? 'i-lucide-loader-circle' : 'i-lucide-refresh-cw'" :class="{ 'animate-spin': reindexing }" />
          {{ reindexing ? '正在重新解压并识别…' : '重新解压缓存并识别' }}
        </button>
        <NuxtLink to="/archives" class="detail-back">返回书架</NuxtLink>
      </div>

      <section v-else ref="gridRef" class="reader-shell">
        <div class="toolbar reader-toolbar archive-reader-toolbar">
          <div class="archive-toolbar-state archive-stat-chips">
            <span class="archive-stat-chip">
              <UIcon name="i-lucide-images" />
              {{ totalEntries }} 张
            </span>
            <span class="archive-stat-chip">{{ formatBytes(archive.size) }}</span>
            <span v-if="cacheReady" class="archive-stat-chip is-ready">
              <UIcon name="i-lucide-folder-check" />
              已缓存 {{ formatBytes(archive.cache?.bytes) }}
            </span>
            <span v-else-if="extracting || cacheProgress?.queued" class="archive-stat-chip is-extracting" aria-live="polite">
              <UIcon
                :name="extracting ? 'i-lucide-loader-circle' : 'i-lucide-list-clock'"
                :class="{ 'animate-spin': extracting }"
              />
              {{ cacheProgressLabel }}
            </span>
            <span v-else class="archive-stat-chip is-empty">
              <UIcon name="i-lucide-folder-minus" />
              {{ cacheStatusError || (cacheProgress?.error ? cacheProgressLabel : '未缓存') }}
            </span>
          </div>

          <GalleryListToolbar
            :search="readerSearch"
            :sort="readerSort"
            :dir="readerDir"
            :columns="effectiveColumns"
            :page="page"
            :page-count="pageCount"
            :page-size="readerPageSize"
            :total="totalEntries"
            :loaded="pageEntries.length"
            :sort-options="readerSortItems"
            search-label="搜索包内文件名"
            placeholder="搜索包内文件名"
            :max-columns="responsiveMaxColumns"
            :column-title="imageLayout === 'justified' ? '调整图片密度（实际列数随横竖比例变化）' : '调整列数'"
            @update:search="readerSearch = $event"
            @update:columns="columns = $event"
            @sort="setReaderSort"
            @toggle-dir="toggleReaderDir"
            @jump="goPage"
            @load-more="loadReaderMore()"
          />

          <div
            v-if="extracting"
            class="archive-toolbar-progress"
            role="progressbar"
            aria-label="压缩包解压进度"
            :aria-valuemin="0"
            :aria-valuemax="100"
            :aria-valuenow="cachePercent ?? undefined"
          >
            <div class="reader-cache-track">
              <span
                class="reader-cache-fill"
                :class="{ 'is-indeterminate': cachePercent === null }"
                :style="cacheBarStyle"
              />
            </div>
            <small v-if="cachePercent !== null">{{ cachePercent }}%</small>
          </div>
        </div>

        <div
          :key="`${archive.id}-${page}-${readerSort}-${readerDir}`"
          class="photo-grid archive-photo-grid"
          :class="[layoutClass, { 'is-sparse': sparseGrid }]"
          :style="{ '--cols': effectiveColumns }"
        >
          <JustifiedGrid
            v-if="imageLayout === 'justified'"
            :ratios="pageRatios"
            :columns="effectiveColumns"
          >
            <template #default="{ index }">
              <ArchiveCard
                :key="pageEntries[index]?.index ?? index"
                :archive-id="archive.id"
                :entry="entryAt(index)"
                :data-photo-index="index"
                @ratio="setArchiveRatio(entryAt(index), $event)"
                @open="openAt(index)"
              />
            </template>
          </JustifiedGrid>
          <template v-else>
            <ArchiveCard
              v-for="(entry, i) in pageEntries"
              :key="entry.index"
              :data-photo-index="i"
              :archive-id="archive.id"
              :entry="entry"
              @open="openAt(i)"
            />
          </template>
        </div>

        <div class="archive-infinite-foot" aria-live="polite">
          <span v-if="hasMore">继续下滑加载下一页 · 第 {{ page }} / {{ pageCount }} 页</span>
          <span v-else>共 {{ totalEntries }} 张 · 已加载 {{ pageEntries.length }} 张</span>
        </div>
      </section>
    </template>

    <ConfirmDialog
      :open="confirmDropCache"
      title="删除此压缩包的解压缓存？"
      message="只删除这个压缩包已经解压的原图缓存，不会影响压缩包文件和阅读进度；重新打开时会再次解压。"
      confirm-label="删除缓存"
      danger
      :busy="droppingCache"
      @cancel="confirmDropCache = false"
      @confirm="dropCache"
    />

    <ConfirmDialog
      :open="confirmDeleteArchive"
      title="删除这个压缩包？"
      :message="archive ? `「${archive.name}」会从压缩包图库移除，原文件移动到删除目录，解压缓存和缩略图会一并清除。` : ''"
      confirm-label="移动到删除目录"
      danger
      :busy="deletingArchive"
      @cancel="confirmDeleteArchive = false"
      @confirm="deleteArchive"
    />

    <ArchiveLightbox
      v-model:open="lightboxOpen"
      v-model:index="lightboxIndex"
      :archive-id="archive?.id || 0"
      :archive-name="archive?.name || ''"
      :archive-path="archive?.path || ''"
      :entries="pageEntries"
      :total="totalEntries"
      :start="(startPage - 1) * readerPageSize"
      :navigating="entriesLoading"
      @navigate="navigateArchiveLightbox"
    />
  </div>
</template>
