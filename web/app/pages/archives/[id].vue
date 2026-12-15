<script setup lang="ts">
import type {
  ArchiveCacheStatus,
  ArchiveDetail,
  ArchiveEntry,
  ArchiveProgress
} from '~/composables/useArchiveGallery'

useHead({ title: '压缩包网格 · 相屿' })

const route = useRoute()
const router = useRouter()
const api = useApi()
const gallery = useGallery()
const { imageLayout, layoutClass } = useImageLayout()
const { columns: galleryColumns } = gallery
// 包内条目列表使用独立列数：优先沿用压缩包列表的列数作为初始值，之后互不影响。
const columns = useListColumns('archive.entries.columns', () => {
  if (import.meta.client) {
    const saved = Number(localStorage.getItem('archive.columns') || 0)
    if (Number.isFinite(saved) && saved >= 1) return saved
  }
  return galleryColumns.value || 5
})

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
  reloadAt: reloadReaderAt,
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
// 移动压缩包到扫描目录下的文件夹：记住上次选择，默认打开压缩包所在目录。
const MOVE_LAST_DIR_KEY = 'archive.move.lastDir'
const movePickerOpen = ref(false)
const listingOpen = ref(false)
const movingArchive = ref(false)
const moveError = ref('')
const moveSuccess = ref('')
const moveInitialPath = computed(() => {
  if (import.meta.client) {
    const last = localStorage.getItem(MOVE_LAST_DIR_KEY)
    if (last) return last
  }
  if (!archive.value) return ''
  const path = archive.value.path || ''
  const idx = Math.max(path.lastIndexOf('\\'), path.lastIndexOf('/'))
  return idx > 0 ? path.slice(0, idx) : ''
})
const lightboxOpen = ref(false)
const lightboxIndex = ref(0)
// 详情使用独立的一页缓冲，避免翻页时修改下面的网格列表。
const viewerEntries = ref<ArchiveEntry[]>([])
const viewerStart = ref(0)
const viewerLoading = ref(false)
const resumeTargetGlobal = ref<number | null>(null)
let restoreToken = 0
const resumeAt = ref<number | null>(null)
const suspendAutoLoad = ref(true)
const readerQueryReady = ref(false)

// 与其他四个列表一致：1-16 列都由用户决定，不再按视口偷偷降级。
const maxColumns = 16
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
  Math.min(displayColumns.value, Math.max(1, totalEntries.value))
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
// 只在切换压缩包或排序方向时清空比例缓存。触底追加下一页时 page 会变化，
// 但已经量过的卡片比例仍然有效，不能跟着整页重置。
watch([() => archive.value?.id, readerSort, readerDir], () => {
  pageRatioOverrides.value = {}
})
function entryAt(index: number) {
  return pageEntries.value[index] || pageEntries.value[0]
}
const count = computed(() => totalEntries.value)
const pathParts = computed(() => (archive.value?.path || '').split(/[\\/]+/).filter(Boolean))
const pathName = computed(() => pathParts.value[pathParts.value.length - 1] || archive.value?.path || '')
const pathParent = computed(() => pathParts.value.slice(0, -1).join('\\'))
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
  const hasImages = Number(detail.image_count || 0) > 0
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

function openMovePicker() {
  if (!archive.value || movingArchive.value) return
  moveError.value = ''
  moveSuccess.value = ''
  closeDetailMenu()
  movePickerOpen.value = true
}

async function applyMove(path: string) {
  if (!archive.value || movingArchive.value) return
  movingArchive.value = true
  moveError.value = ''
  moveSuccess.value = ''
  try {
    const result = await api<{ ok: boolean; path: string; name: string }>(
      `/api/archives/${archive.value.id}/move`,
      { method: 'POST', body: { path } }
    )
    // 记住这次选的目录，下次默认从这里打开。
    if (import.meta.client && path) localStorage.setItem(MOVE_LAST_DIR_KEY, path)
    movePickerOpen.value = false
    lightboxOpen.value = false
    await navigateTo('/archives')
  } catch (e: any) {
    moveError.value = e?.data?.message || e?.message || '移动压缩包失败，请稍后重试'
    movePickerOpen.value = false
  } finally {
    movingArchive.value = false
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

async function load(initialPage = 1) {
  loading.value = true
  error.value = ''
  reindexError.value = ''
  resumeAt.value = null
  stopCachePoll()
  try {
    const data = await api<ArchiveDetail>(`/api/archives/${route.params.id}`, {
      query: {
        sort: readerSort.value,
        dir: readerDir.value
      }
    })
    archive.value = data
    primeCacheProgress(data)
    const targetPage = Math.max(1, Math.trunc(initialPage) || 1)
    page.value = targetPage
    await reloadReaderAt(targetPage)
    // URL 页码超出实际页数时回到最后一页。
    if (page.value > pageCount.value) await reloadReaderAt(pageCount.value)
    const last = data.progress?.last_index
    if (typeof last === 'number' && typeof data.resume_position === 'number') {
      resumeAt.value = Math.max(0, data.resume_position)
    }
  } catch (e: any) {
    error.value =
      e?.data?.message || e?.message || '没有找到这个压缩包，可能已被移动或删除。'
  } finally {
    loading.value = false
  }
}

function queryValue(value: unknown): string {
  if (Array.isArray(value)) return String(value[0] ?? '')
  return value === undefined || value === null ? '' : String(value)
}

/** 从 URL 读取目标页；size 与当前每页数量不同时按全局 offset 换算。 */
function readInitialReaderPage(): number {
  const rawPage = Number.parseInt(queryValue(route.query.page), 10)
  let target = Number.isFinite(rawPage) ? Math.max(1, rawPage) : 1
  const rawSize = Number.parseInt(queryValue(route.query.size), 10)
  const size = Number.isFinite(rawSize) && rawSize > 0 ? rawSize : readerPageSize.value
  if (size !== readerPageSize.value) {
    target = Math.floor(((target - 1) * size) / Math.max(1, readerPageSize.value)) + 1
  }
  return target
}

/** 从 URL 读取排序并应用；URL 优先于 localStorage，保证刷新/分享能还原。 */
function applyInitialReaderQuery() {
  const rawSort = queryValue(route.query.sort)
  if (rawSort === 'mtime' || rawSort === 'name' || rawSort === 'size') {
    readerSort.value = rawSort
  }
  const rawDir = queryValue(route.query.dir)
  if (rawDir === 'asc' || rawDir === 'desc') {
    readerDir.value = rawDir
  }
}

/** 把页码与排序统一写回地址栏；默认值不写，保持 URL 干净。 */
function writeReaderQuery() {
  const query: Record<string, string> = {}
  const pageNo = Math.max(1, Math.trunc(page.value) || 1)
  if (pageNo > 1) query.page = String(pageNo)
  if (readerSort.value !== 'mtime') query.sort = readerSort.value
  if (readerDir.value !== 'desc') query.dir = readerDir.value
  void router.replace({ query })
}

watch([page, readerSort, readerDir], () => {
  if (!readerQueryReady.value) return
  writeReaderQuery()
})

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
  const pageSize = Math.max(1, readerPageSize.value)
  const bounded = Math.min(
    Math.max(index, 0),
    Math.max(pageEntries.value.length - 1, 0)
  )
  const listStart = (startPage.value - 1) * pageSize
  const global = listStart + bounded
  const targetPage = Math.floor(global / pageSize) + 1
  const localStart = Math.max(0, (targetPage - startPage.value) * pageSize)
  const pageItems = pageEntries.value.slice(localStart, localStart + pageSize)
  viewerEntries.value = pageItems.length
    ? pageItems
    : pageEntries.value.slice(bounded, bounded + 1)
  viewerStart.value = (targetPage - 1) * pageSize
  viewerLoading.value = false
  lightboxIndex.value = Math.max(0, global - viewerStart.value)
  restoreToken += 1
  resumeTargetGlobal.value = null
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
  const entry = viewerEntries.value[position]
  if (!entry) return
  postProgress(entry.index)
}

async function fetchViewerPage(offset: number, limit: number) {
  const archiveId = archive.value?.id || Number(route.params.id) || 0
  if (!archiveId) return null
  viewerLoading.value = true
  try {
    return await api<{ items: ArchiveEntry[]; total: number; has_more?: boolean }>(
      `/api/archives/${archiveId}/entries`,
      {
        query: {
          search: readerSearch.value.trim() || undefined,
          sort: readerSort.value,
          dir: readerDir.value,
          offset,
          limit,
          count: offset === 0 ? 1 : 0
        }
      }
    )
  } catch {
    return null
  } finally {
    viewerLoading.value = false
  }
}

function nextPaint(timeout = 48) {
  return new Promise<void>((resolve) => {
    let done = false
    const finish = () => {
      if (done) return
      done = true
      resolve()
    }
    window.requestAnimationFrame(finish)
    // 后台标签页会暂停 requestAnimationFrame，必须用定时器保底。
    window.setTimeout(finish, timeout)
  })
}

async function revealArchiveGlobal(global: number): Promise<boolean> {
  if (!archive.value || deletingArchive.value) return false
  const pageSize = Math.max(1, readerPageSize.value)
  const target = Math.max(
    0,
    Math.min(Math.trunc(global), Math.max(totalEntries.value - 1, 0))
  )
  const targetPage = Math.min(
    pageCount.value,
    Math.floor(target / pageSize) + 1
  )
  const token = ++restoreToken
  suspendAutoLoad.value = true
  resumeTargetGlobal.value = target

  try {
    const base = (startPage.value - 1) * pageSize
    const loaded = target >= base && target < base + pageEntries.value.length
    if (!loaded) {
      await loadReaderPage(targetPage)
      await nextTick()
    }
    if (token !== restoreToken) return false

    // 图片解码和 JustifiedGrid 回填尺寸可能会在下一页才稳定；按帧重试，
    // 只重复定位同一个全局目标，不改变列表页码。
    let found = false
    for (let attempt = 0; attempt < 7; attempt++) {
      if (token !== restoreToken) return false
      await nextTick()
      const currentBase = (startPage.value - 1) * pageSize
      const localIndex = target - currentBase
      const card = gridRef.value?.querySelector<HTMLElement>(
        `[data-photo-index="${localIndex}"]`
      )
      if (card) {
        jumpToCard(card, 'center')
        card.focus({ preventScroll: true })
        // 页面切换或详情关闭时卡片可能刚重建，补一次直接高亮，避免只依赖响应式类名。
        card.classList.add('is-resume-target')
        window.setTimeout(() => card.classList.remove('is-resume-target'), 1800)
        found = true
        break
      }
      await nextPaint(attempt < 2 ? 32 : 72)
    }
    if (found) {
      window.setTimeout(() => {
        if (token === restoreToken) resumeTargetGlobal.value = null
      }, 1800)
    } else {
      resumeTargetGlobal.value = null
    }
    return found
  } catch {
    if (token === restoreToken) resumeTargetGlobal.value = null
    return false
  } finally {
    window.setTimeout(() => {
      if (token === restoreToken) suspendAutoLoad.value = false
    }, 600)
  }
}

async function restoreGridAfterViewer() {
  if (!archive.value || deletingArchive.value) return
  const global = viewerStart.value + lightboxIndex.value
  await revealArchiveGlobal(global)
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
  // 列表容器默认是 smooth 滚动；关闭详情需要立即落位，连续重试时不能
  // 被平滑动画拖住，否则滚动位置会停在中间。
  const previous = container.style.scrollBehavior
  container.style.scrollBehavior = 'auto'
  container.scrollTop = Math.max(0, container.scrollTop + offset)
  container.style.scrollBehavior = previous
}

async function resume() {
  if (resumeAt.value === null) return
  const target = Math.max(
    0,
    Math.min(resumeAt.value, Math.max(totalEntries.value - 1, 0))
  )
  const found = await revealArchiveGlobal(target)
  if (found) resumeAt.value = null
}

function releaseAutoLoad() {
  if (suspendAutoLoad.value) suspendAutoLoad.value = false
}

let searchTimer: ReturnType<typeof setTimeout> | null = null
watch(readerSearch, () => {
  if (searchTimer) clearTimeout(searchTimer)
  resumeAt.value = null
  resumeTargetGlobal.value = null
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

watch([readerSort, readerDir], () => {
  resumeAt.value = null
  resumeTargetGlobal.value = null
})

watch(lightboxIndex, (index) => {
  if (!lightboxOpen.value) return
  saveProgressAt(index)
})

watch(lightboxOpen, (open, wasOpen) => {
  if (!open && wasOpen) void restoreGridAfterViewer()
})

async function navigateArchiveLightbox(delta: number) {
  if (viewerLoading.value) return
  const next = lightboxIndex.value + delta
  if (next >= 0 && next < viewerEntries.value.length) {
    lightboxIndex.value = next
    return
  }

  const pageSize = Math.max(1, readerPageSize.value)
  if (delta < 0) {
    if (viewerStart.value <= 0) return
    const offset = Math.max(0, viewerStart.value - pageSize)
    const data = await fetchViewerPage(offset, pageSize)
    if (!data?.items.length) return
    viewerEntries.value = data.items
    viewerStart.value = offset
    lightboxIndex.value = data.items.length - 1
    return
  }

  const offset = viewerStart.value + viewerEntries.value.length
  if (offset >= totalEntries.value) return
  const data = await fetchViewerPage(offset, pageSize)
  if (!data?.items.length) return
  viewerEntries.value = data.items
  viewerStart.value = offset
  lightboxIndex.value = 0
}

onMounted(async () => {
  mainEl.value = document.querySelector('.main-panel') as HTMLElement | null
  mainEl.value?.scrollTo({ top: 0 })
  try {
    await gallery.ensureConfig()
    // 排序必须在首次加载前应用，否则会用 localStorage 的旧排序取一页再重排。
    applyInitialReaderQuery()
    const initialPage = readInitialReaderPage()
    await load(initialPage)
    // URL 指定页码时以页码为准，不再提示“上次看到第 N 张”。
    if (initialPage > 1) resumeAt.value = null
    // ?page= 优先于 ?resume=；只在没有指定页码时恢复上次阅读位置。
    if (initialPage <= 1 && route.query.resume && resumeAt.value !== null) {
      await nextTick()
      await resume()
    } else if (resumeAt.value === null) {
      window.setTimeout(() => {
        suspendAutoLoad.value = false
      }, 600)
    }
    readerQueryReady.value = true
    writeReaderQuery()
  } catch {
    error.value = '无法读取压缩包信息，请确认服务已启动。'
    loading.value = false
    suspendAutoLoad.value = false
  }
})

onBeforeUnmount(() => {
  stopCachePoll()
  if (searchTimer) clearTimeout(searchTimer)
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
      <NuxtLink to="/archives">
        <span class="detail-crumb-back-icon"><UIcon name="i-lucide-arrow-left" /></span>
        <span>压缩包图库</span>
      </NuxtLink>
      <div v-if="archive" class="detail-crumb-actions">
        <button
          type="button"
          class="archive-delete-btn is-list"
          @click="listingOpen = true"
        >
          <UIcon name="i-lucide-folder-tree" />
          查看目录
        </button>
        <button
          type="button"
          class="archive-delete-btn is-move"
          :disabled="movingArchive"
          @click="openMovePicker"
        >
          <UIcon :name="movingArchive ? 'i-lucide-loader-circle' : 'i-lucide-folder-input'" :class="{ 'animate-spin': movingArchive }" />
          移动压缩包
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
        <button
          type="button"
          class="archive-delete-btn is-danger"
          :disabled="deletingArchive"
          @click="confirmDeleteArchive = true"
        >
          <UIcon name="i-lucide-trash-2" />
          删除压缩包
        </button>
      </div>
      <details v-if="archive" ref="detailMenu" class="detail-more">
        <summary class="detail-more-btn" aria-label="更多操作" title="更多操作">
          <UIcon name="i-lucide-ellipsis" />
        </summary>
        <div class="detail-more-panel">
          <button
            type="button"
            class="detail-more-item"
            @click="closeDetailMenu(); listingOpen = true"
          >
            <UIcon name="i-lucide-folder-tree" />
            查看目录
          </button>
          <button
            type="button"
            class="detail-more-item"
            :disabled="movingArchive"
            @click="openMovePicker"
          >
            <UIcon name="i-lucide-folder-input" />
            移动压缩包
          </button>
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

    <div v-if="moveError" class="notice-error archive-delete-error">
      <UIcon name="i-lucide-circle-alert" />
      <span>{{ moveError }}</span>
    </div>

    <div v-if="moveSuccess" class="notice-success archive-cache-notice">
      <UIcon name="i-lucide-circle-check" />
      <span>{{ moveSuccess }}</span>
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
          <button v-if="resumeAt !== null && resumeAt > 0 && totalEntries > 0" type="button" class="archive-resume-link" @click="resume">
            <UIcon name="i-lucide-history" />
            <span>上次列表看到第 {{ Math.min(resumeAt + 1, totalEntries) }} 张</span>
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
            :max-columns="maxColumns"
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
          :key="`${archive.id}-${readerSort}-${readerDir}`"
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
                :data-global-index="(startPage - 1) * readerPageSize + index"
                :class="{ 'is-resume-target': (startPage - 1) * readerPageSize + index === resumeTargetGlobal }"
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
              :data-global-index="(startPage - 1) * readerPageSize + i"
              :archive-id="archive.id"
              :entry="entry"
              :class="{ 'is-resume-target': (startPage - 1) * readerPageSize + i === resumeTargetGlobal }"
              @open="openAt(i)"
            />
          </template>
        </div>

        <div class="archive-infinite-foot" aria-live="polite">
          <span v-if="hasMore">下滑或点击加载下一页 · 第 {{ page }} / {{ pageCount }} 页</span>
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
      :entries="viewerEntries"
      :total="totalEntries"
      :start="viewerStart"
      :navigating="viewerLoading"
      @navigate="navigateArchiveLightbox"
    />

    <ArchiveListing
      :open="listingOpen"
      :archive-id="archive?.id || 0"
      :archive-name="archive?.name || ''"
      @close="listingOpen = false"
    />

    <DirectoryPicker
      :open="movePickerOpen"
      :initial-path="moveInitialPath"
      title="选择移动目标文件夹"
      hint="可移到任意文件夹；若移出扫描目录，下次扫描后将从书架移除（文件保留）"
      @close="movePickerOpen = false"
      @select="applyMove"
    />
  </div>
</template>
