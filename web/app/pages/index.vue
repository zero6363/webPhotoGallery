<script setup lang="ts">
import type { GalleryMediaFilter, PhotoItem } from '~/composables/useGallery'
import type { TimelineSpan } from '~/utils/format'
import { formatTimelineGroupLabel, timelineGroupKey, timelineGroupStart } from '~/utils/format'
import { chunkIds } from '~/utils/batch'

useHead({ title: '文件夹图库 · 相屿' })

const gallery = useGallery()
const { imageLayout } = useImageLayout()
const { view, displayMode, folder, treeMode, items, total, loading, hasMore, columns, pageSize, pageCount, page, startPage, search, sort, dir, fetchTimelineBuckets, loadTimelineWindow, timelineWindowTo } = gallery
const { generation, openModal } = useScan()
const summary = useState('shell.summary', () => ({
  photos: 0,
  videos: 0,
  live: 0,
  archives: 0,
  favorites: 0,
  total: 0
}))

const timelineSpan = useState<TimelineSpan>('gallery.timelineSpan', () => 'day')
const timelineHourDetail = useState('gallery.timelineHourDetail', () => false)
const timelineSpanOptions: { value: TimelineSpan; label: string }[] = [
  { value: 'day', label: '日' },
  { value: 'week', label: '周' },
  { value: 'month', label: '月' },
  { value: 'year', label: '年' }
]

const lightboxOpen = ref(false)
const lightboxIndex = ref(0)
const bootError = ref('')
// 首屏恢复 URL 期间，页面已有的 watch 会重置页码/触发二次加载，需要暂时让路。
const bootstrapping = ref(true)
// 多选：长按 / 拖动 / Ctrl-Shift 点击，动作由 SelectionBar 派发。
const selection = useSelection({ items })
const { active: selectActive, selected: selectedIds } = selection
// 选中项可能包含加载更多后又被刷新掉的条目；提示批量操作的实际范围。
const hiddenSelectedCount = computed(() => {
  if (!selectActive.value) return 0
  const visible = new Set(items.value.map((item) => item.id))
  let hidden = 0
  for (const id of selectedIds.value) if (!visible.has(id)) hidden += 1
  return hidden
})
const batchBusy = ref(false)
const batchConfirmOpen = ref(false)
const batchMoveOpen = ref(false)
const moveSource = ref<'batch' | 'lightbox'>('batch')
const mainEl = ref<HTMLElement | null>(null)
let mainScrollBoundEl: HTMLElement | null = null
const lightboxNavBusy = ref(false)
const resumeAt = ref<number | null>(null)
const resumeTargetGlobal = ref<number | null>(null)
let revealToken = 0
const pageInput = ref('1')
const pageNotice = ref('')
let pageNoticeTimer: ReturnType<typeof setTimeout> | null = null
function showPageNotice(message: string) {
  pageNotice.value = message
  if (pageNoticeTimer) clearTimeout(pageNoticeTimer)
  pageNoticeTimer = setTimeout(() => {
    pageNotice.value = ''
  }, 2600)
}
const currentPage = ref(1)
const pagedPage = ref<number>(1)
const visiblePageCount = ref(1)
const suspendAutoLoad = ref(false)
const listSavingEnabled = ref(false)
const LIST_POSITION_PREFIX = 'gallery.list.position.'
const LIST_LAST_VIEW_PREFIX = 'gallery.list.last-view.'
// 稳定锚点：用图片 id 记录视口顶部卡片，避免删除/插入后序号漂移导致定位错乱。
// 值为 { id, index } 的 JSON；index 仅用于生成"上次看到第 N 张"的展示文案。
const LIST_ANCHOR_PREFIX = 'gallery.list.anchor.'
type ListAnchor = { id: number; index: number }
let listSaveTimer: ReturnType<typeof setTimeout> | null = null
let listEnableTimer: ReturnType<typeof setTimeout> | null = null
const displayItems = computed(() => items.value)
const loadedCount = computed(() => items.value.length)
const genericLoadPaused = computed(
  () => suspendAutoLoad.value || displayMode.value === 'timeline' || lightboxOpen.value
)

/**
 * 筛选与页码写入 URL：刷新/分享后能回到同一视图。
 * page 用分页窗口最后加载的页（gallery.page），与收藏/压缩包列表保持一致；
 * 滚动只追加窗口，不因视口回到顶部把页码改回 1。
 */
const listQuery = useListQuery({
  read: () => {
    // 用 startPage（用户停留的起始页）而非 page（含自动补页后的末页），
    // 否则触底自动加载会把 URL 的 page 一直往前推。
    const browsePage = displayMode.value === 'timeline' ? 1 : startPage.value
    return {
      view: view.value !== 'all' ? view.value : undefined,
      mode: displayMode.value !== 'grid' ? displayMode.value : undefined,
      folder: folder.value || undefined,
      tree: treeMode.value ? undefined : '0',
      q: search.value.trim() || undefined,
      sort: sort.value !== 'mtime' ? sort.value : undefined,
      dir: dir.value !== 'desc' ? dir.value : undefined,
      page: browsePage > 1 ? browsePage : undefined,
      span:
        displayMode.value === 'timeline' && timelineSpan.value !== 'day'
          ? timelineSpan.value
          : undefined,
      hour:
        displayMode.value === 'timeline' &&
        timelineSpan.value === 'day' &&
        timelineHourDetail.value
          ? '1'
          : undefined
    }
  },
  apply: (q) => {
    const nextView = queryEnum(
      q,
      'view',
      ['all', 'image', 'video', 'live', 'favorite', 'groups'] as const,
      'all'
    )
    const nextMode = queryEnum(q, 'mode', ['grid', 'timeline'] as const, 'grid')
    const nextFolder = queryText(q, 'folder', '')
    const nextTree = queryInt(q, 'tree', 0, 1, 1) === 1
    const nextSearch = queryText(q, 'q', '')
    // size 与当前每页数量不同时，按全局 offset 换算页码，保证刷新后停在同一批图片。
    const urlSize = queryInt(q, 'size', 1, 500, pageSize.value)
    let nextPage = queryInt(q, 'page', 1, 100000, 1)
    if (urlSize !== pageSize.value) {
      nextPage = Math.floor(((nextPage - 1) * urlSize) / Math.max(1, pageSize.value)) + 1
    }
    const nextSpan = q.span
      ? queryEnum(q, 'span', ['day', 'week', 'month', 'year'] as const, timelineSpan.value)
      : timelineSpan.value
    const nextHour = q.hour ? queryInt(q, 'hour', 0, 1, 0) === 1 : timelineHourDetail.value
    const nextSort = q.sort
      ? queryEnum(q, 'sort', ['mtime', 'created_at', 'name', 'size'] as const, sort.value)
      : sort.value
    const nextDir = q.dir
      ? queryEnum(q, 'dir', ['asc', 'desc'] as const, dir.value)
      : dir.value

    let changed = false
    if (view.value !== nextView) {
      view.value = nextView
      changed = true
    }
    if (displayMode.value !== nextMode) {
      displayMode.value = nextMode
      changed = true
    }
    if (folder.value !== nextFolder) {
      folder.value = nextFolder
      changed = true
    }
    if (treeMode.value !== nextTree) {
      treeMode.value = nextTree
      changed = true
    }
    if (search.value !== nextSearch) {
      search.value = nextSearch
      changed = true
    }
    if (sort.value !== nextSort) {
      sort.value = nextSort
      changed = true
    }
    if (dir.value !== nextDir) {
      dir.value = nextDir
      changed = true
    }
    if (timelineSpan.value !== nextSpan) {
      timelineSpan.value = nextSpan
      changed = true
    }
    if (timelineHourDetail.value !== nextHour) {
      timelineHourDetail.value = nextHour
      changed = true
    }
    const targetPage = nextMode === 'timeline' ? 1 : Math.max(1, nextPage)
    if (page.value !== targetPage) {
      page.value = targetPage
      changed = true
    }
    return changed
  }
})

useLoadMoreOnScroll({
  container: mainEl,
  hasMore,
  loading,
  count: loadedCount,
  trigger: columns,
  loadMore: gallery.loadMore,
  paused: genericLoadPaused
})
const maxColumns = 16
const TIMELINE_MAX_COLUMNS = 16
const TIMELINE_COLUMNS_KEY = 'gallery.timeline.columns'
const timelineColumns = useState<number>('gallery.timelineColumns', () => {
  if (import.meta.client) {
    const saved = Number(localStorage.getItem(TIMELINE_COLUMNS_KEY) || 0)
    if (Number.isFinite(saved) && saved >= 1) {
      return Math.min(TIMELINE_MAX_COLUMNS, Math.max(1, Math.trunc(saved)))
    }
  }
  return Math.max(1, Math.min(columns.value || 3, 3))
})
if (import.meta.client) {
  watch(timelineColumns, (value) => {
    try {
      localStorage.setItem(TIMELINE_COLUMNS_KEY, String(value))
    } catch {
      // 本地偏好不可用时仍保留当前会话内的列数
    }
  })
}
function stepTimelineColumns(delta: number) {
  timelineColumns.value = Math.max(
    1,
    Math.min(TIMELINE_MAX_COLUMNS, timelineColumns.value + delta)
  )
}
const listPositionKey = computed(() =>
  [displayMode.value, view.value, folder.value, search.value.trim(), sort.value, dir.value].join('|')
)

const views: { value: GalleryMediaFilter; label: string; icon: string }[] = [
  { value: 'all', label: '全部', icon: 'i-lucide-layout-grid' },
  { value: 'image', label: '照片', icon: 'i-lucide-image' },
  { value: 'video', label: '视频', icon: 'i-lucide-clapperboard' },
  { value: 'live', label: '实况', icon: 'i-lucide-radio' }
]

async function switchView(next: GalleryMediaFilter) {
  if (next === view.value) return
  resetTimelineCollapse()
  await gallery.setView(next)
}

async function switchDisplayMode(next: 'grid' | 'timeline') {
  if (next === displayMode.value) return
  resetTimelineCollapse()
  await gallery.setDisplayMode(next)
  if (next === 'timeline') await refreshTimelineBuckets()
  mainEl.value?.scrollTo({ top: 0, behavior: 'smooth' })
}

const api = useApi()
const folderCounts = ref<{ photos: number; videos: number; live: number; total: number } | null>(null)
let folderCountSeq = 0
watch(
  [folder, treeMode],
  async ([value]) => {
    const seq = ++folderCountSeq
    if (!value) {
      folderCounts.value = null
      return
    }
    try {
      const treeParam = treeMode.value ? 1 : 0
      const response = await api<{ folder_counts?: typeof folderCounts.value }>(`/api/summary?folder=${encodeURIComponent(value)}&tree=${treeParam}`)
      if (seq === folderCountSeq) folderCounts.value = response?.folder_counts ?? null
    } catch {
      if (seq === folderCountSeq) folderCounts.value = null
    }
  },
  { immediate: true }
)

const viewCount = (value: (typeof views)[number]['value']) => {
  const scoped = folder.value ? folderCounts.value : null
  if (value === 'image') return scoped?.photos ?? summary.value.photos
  if (value === 'video') return scoped?.videos ?? summary.value.videos
  if (value === 'live') return scoped?.live ?? summary.value.live
  return scoped?.total ?? summary.value.total
}

const sortItems = [
  { value: 'mtime', label: '按修改时间' },
  { value: 'created_at', label: '按创建时间' },
  { value: 'name', label: '按文件名' },
  { value: 'size', label: '按文件大小' }
]

const title = computed(() => {
  if (search.value.trim()) return '搜索结果'
  if (displayMode.value === 'timeline') return '时间线'
  if (view.value === 'favorite') return '收藏'
  if (view.value === 'video') return '视频'
  if (view.value === 'live') return '实况照片'
  if (view.value === 'image') return '照片'
  if (!folder.value) return '全部媒体'
  const parts = folder.value.split(/[\\/]/).filter(Boolean)
  return parts[parts.length - 1] || '全部媒体'
})

const subtitle = computed(() => {
  if (folder.value) return folder.value
  if (displayMode.value === 'timeline') return '按拍摄日期串起本地图片与视频'
  if (view.value === 'favorite') return '收藏的图片、视频与实况照片'
  return '本地文件夹里的图片、视频与实况照片'
})

const emptyTitle = computed(() => {
  if (search.value.trim()) return '没有匹配的媒体'
  if (view.value === 'favorite') return '还没有收藏'
  if (view.value === 'video') return '还没有视频'
  if (view.value === 'live') return '还没有实况照片'
  if (displayMode.value === 'timeline') return '还没有时间线内容'
  if (view.value === 'image') return '还没有照片'
  if (folder.value) return '这个文件夹还没有内容'
  return '图库还是空的'
})

const emptyHint = computed(() => {
  if (search.value.trim()) return '换个关键词，或清空搜索查看全部媒体。'
  if (view.value === 'favorite') return '打开图片后点右上角爱心，就能收藏到这里。'
  if (view.value === 'video') return '扫描包含视频的目录后，视频会出现在这里。'
  if (view.value === 'live') return '扫描包含实况照片的目录后，会在这里单独归类。'
  if (displayMode.value === 'timeline') return '扫描本地目录后，媒体会按文件修改时间归档。'
  if (view.value === 'image') return '扫描包含图片的目录后，照片会出现在这里。'
  if (folder.value) return treeMode.value
    ? '这个文件夹及其子文件夹里还没有可显示的媒体。'
    : '这个文件夹里还没有可显示的媒体；可以勾选左侧“包含子目录”查看下级目录。'
  return '扫描一个本地目录，把图片、视频和实况照片加入图库。'
})

const showEmptyScan = computed(() => !search.value.trim() && !folder.value && total.value === 0 && !timelineWindowTo.value)
const showToolbarFilters = computed(
  () =>
    displayMode.value === 'timeline' ||
    loading.value ||
    items.value.length > 0 ||
    total.value > 0 ||
    Boolean(search.value.trim())
)
const showEmptyAction = computed(() => showEmptyScan.value || Boolean(search.value.trim()))

// 时间线按文件修改时间归档：拍摄时间已下线，创建时间在跨盘拷贝后会失真。
function timelineItemDate(item: PhotoItem) {
  const parsed = new Date((item.mtime || 0) * 1000)
  return Number.isNaN(parsed.getTime()) ? new Date(0) : parsed
}

const timelineLoadedGroups = computed(() => {
  const now = new Date()
  const hourDetail = timelineSpan.value === 'day' && timelineHourDetail.value
  const map = new Map<string, { key: string; start: number; label: string; items: PhotoItem[] }>()
  for (const item of items.value) {
    const date = timelineItemDate(item)
    const isToday = date.toDateString() === now.toDateString()
    const itemHourDetail = hourDetail && isToday
    const start = itemHourDetail
      ? new Date(date.getFullYear(), date.getMonth(), date.getDate(), date.getHours())
      : timelineGroupStart(date, timelineSpan.value)
    const key = timelineGroupKey(date, timelineSpan.value, itemHourDetail, now)
    const label = formatTimelineGroupLabel(start, timelineSpan.value, {
      hourDetail: itemHourDetail,
      now
    })
    const group = map.get(key)
    if (group) {
      group.items.push(item)
    } else {
      map.set(key, { key, start: start.getTime(), label, items: [item] })
    }
  }
  return [...map.values()].sort((a, b) => b.start - a.start)
})

type TimelineCollapsedGroup = {
  key: string
  start: number
  label: string
  count: number
}

type TimelineVisibleGroup = TimelineCollapsedGroup & {
  items: PhotoItem[]
}

/**
 * 折叠组不再依赖已加载照片占位：保存一份服务端计数摘要，
 * 折叠后把该时间段从后续 API 查询中排除。
 */
const collapsedTimelineGroups = ref<Map<string, TimelineCollapsedGroup>>(new Map())

const timelineGroups = computed<TimelineVisibleGroup[]>(() => {
  const groups = new Map<string, TimelineVisibleGroup>()
  for (const group of timelineLoadedGroups.value) {
    groups.set(group.key, { ...group, count: group.items.length })
  }
  for (const [key, group] of collapsedTimelineGroups.value) {
    if (groups.has(key)) continue
    groups.set(key, { ...group, items: [] })
  }
  return [...groups.values()].sort((a, b) => b.start - a.start)
})

// 自定义列数作为上限：1 张单列、2 张两列，3 张以上恢复用户设定。
function timelineGroupColumns(group: TimelineVisibleGroup) {
  const count = Math.max(1, timelineGroupCount(group), group.items.length)
  return Math.max(1, Math.min(timelineColumns.value, count))
}

type TimelineBucketGroup = {
  key: string
  start: number
  label: string
  count: number
}

const timelineBuckets = ref<{ key: string; count: number }[]>([])
const timelineApiTotal = ref(0)
const timelineBucketSeq = ref(0)

function parseTimelineBucketDate(key: string) {
  const [datePart, timePart = '00:00:00'] = key.split('T')
  const [year, month, day] = datePart.split('-').map(Number)
  const [hour, minute, second] = timePart.split(':').map(Number)
  if (![year, month, day, hour, minute, second].every(Number.isFinite)) return null
  return new Date(year, month - 1, day, hour, minute, second)
}

const timelineBucketGroups = computed<TimelineBucketGroup[]>(() => {
  const now = new Date()
  const hourDetail = timelineSpan.value === 'day' && timelineHourDetail.value
  const map = new Map<string, TimelineBucketGroup>()
  for (const bucket of timelineBuckets.value) {
    const date = parseTimelineBucketDate(bucket.key)
    if (!date) continue
    let key: string
    let start: Date
    let label: string
    if (bucket.key.includes('T')) {
      start = new Date(date.getFullYear(), date.getMonth(), date.getDate(), date.getHours())
      key = `${date.getFullYear()}-${String(date.getMonth() + 1).padStart(2, '0')}-${String(date.getDate()).padStart(2, '0')}T${String(date.getHours()).padStart(2, '0')}`
      label = formatTimelineGroupLabel(start, 'day', { hourDetail: true, now })
    } else {
      start = timelineGroupStart(date, timelineSpan.value)
      key = timelineGroupKey(date, timelineSpan.value, false, now)
      label = formatTimelineGroupLabel(start, timelineSpan.value, { now })
    }
    const existing = map.get(key)
    if (existing) {
      existing.count += bucket.count
    } else {
      map.set(key, { key, start: start.getTime(), label, count: bucket.count })
    }
  }
  return [...map.values()].sort((a, b) => b.start - a.start)
})

const timelineNavCounts = computed(
  () => new Map(timelineBucketGroups.value.map((group) => [group.key, group.count]))
)

function timelineGroupCount(group: { key: string; count: number }) {
  return timelineNavCounts.value.get(group.key) ?? group.count
}

const timelineDisplayTotal = computed(() =>
  displayMode.value === 'timeline' && timelineApiTotal.value > 0 ? timelineApiTotal.value : total.value
)

async function refreshTimelineBuckets() {
  if (displayMode.value !== 'timeline') {
    timelineBuckets.value = []
    timelineApiTotal.value = 0
    return
  }
  const seq = ++timelineBucketSeq.value
  try {
    const data = await fetchTimelineBuckets(
      timelineSpan.value === 'day' && timelineHourDetail.value
    )
    if (seq !== timelineBucketSeq.value) return
    timelineBuckets.value = data.items
    timelineApiTotal.value = data.total
  } catch {
    // 导航接口失败时保留已有导航，不阻塞时间线加载
  }
}

function timelineGroupRange(group: { start: number; key: string }) {
  const start = new Date(group.start)
  let end: Date
  if (timelineSpan.value === 'year') {
    end = new Date(start.getFullYear() + 1, 0, 1)
  } else if (timelineSpan.value === 'month') {
    end = new Date(start.getFullYear(), start.getMonth() + 1, 1)
  } else if (timelineSpan.value === 'week') {
    end = new Date(start.getFullYear(), start.getMonth(), start.getDate() + 7)
  } else if (group.key.includes('T')) {
    end = new Date(start.getTime() + 3_600_000)
  } else {
    end = new Date(start.getFullYear(), start.getMonth(), start.getDate() + 1)
  }
  const iso = (value: Date) => {
    const pad = (n: number) => String(n).padStart(2, '0')
    return `${value.getFullYear()}-${pad(value.getMonth() + 1)}-${pad(value.getDate())}T${pad(value.getHours())}:${pad(value.getMinutes())}:${pad(value.getSeconds())}`
  }
  return { from: iso(start), to: iso(end) }
}

function timelineExcludeRanges() {
  return [...collapsedTimelineGroups.value.values()].map((group) => {
    const range = timelineGroupRange(group)
    return `${range.from},${range.to}`
  })
}

type TimelineNavSlot = {
  key: string
  start: number
  label: string
  count: number
  hasData: boolean
}

const timelineNavSlots = computed<TimelineNavSlot[]>(() => {
  const source: TimelineBucketGroup[] = timelineBucketGroups.value.length
    ? timelineBucketGroups.value
    : timelineGroups.value.map((group) => ({
        key: group.key,
        start: group.start,
        label: group.label,
        count: group.count
      }))
  return source.map((group) => ({
    key: group.key,
    start: group.start,
    label: group.label,
    count: group.count,
    hasData: group.count > 0
  }))
})

function isTimelineGroupCollapsed(key: string) {
  return collapsedTimelineGroups.value.has(key)
}

const timelineToggleBusy = ref(false)

/**
 * 当前 items 是过滤后完整序列的前缀。找到某个分组在其中的起始位置：
 * 之前的分组时间都 >= 该分组的结束时间，之后的分组时间都 < 开始时间。
 * 折叠/展开时保留这段前缀，只重新请求它后面的尾部。
 */
function timelineGroupBefore(group: { start: number; key: string }) {
  const startMs = group.start
  const endMs = new Date(timelineGroupRange(group).to).getTime()
  let before = 0
  if (!Number.isFinite(startMs) || !Number.isFinite(endMs)) return before
  while (before < items.value.length) {
    const item = items.value[before]
    if (!item || timelineItemDate(item).getTime() < endMs) break
    before += 1
  }
  return before
}

async function replaceTimelineTail(before: number, target: number) {
  const offset = Math.max(0, Math.min(Math.trunc(before), items.value.length))
  const head = items.value.slice(0, offset)
  const collected: PhotoItem[] = []
  const headTail = offset > 0 ? head[head.length - 1] : undefined
  let cursor = headTail ? { mtime: headTail.mtime, id: headTail.id } : undefined
  let remaining = Math.max(0, target - offset)
  let last: { items: PhotoItem[]; total: number; has_more: boolean } | null = null
  let responseTotal = -1
  loading.value = true
  try {
    while (remaining > 0) {
      const limit = Math.min(500, remaining)
      // 用上一段末尾作为游标，折叠/展开很深的分组时也不再让 SQLite
      // 从第一行扫到 offset；只有 offset=0 时才需要正常的首页请求。
      const data = await gallery.fetchTimelineSlice(cursor ? 0 : offset, limit, cursor)
      last = data
      if (data.total >= 0) responseTotal = data.total
      if (!data.items.length) break
      collected.push(...data.items)
      remaining -= data.items.length
      const tail = data.items[data.items.length - 1]
      if (tail) cursor = { mtime: tail.mtime, id: tail.id }
      if (!data.has_more) break
    }
    items.value = [...head, ...collected]
    if (responseTotal >= 0) total.value = responseTotal
    else if (items.value.length > total.value) total.value = items.value.length
    return last ?? { items: [], total: -1, has_more: false }
  } finally {
    loading.value = false
  }
}

async function loadTimelineMore() {
  if (loading.value || !hasMore.value) return
  loading.value = true
  try {
    const last = items.value[items.value.length - 1]
    const data = await gallery.fetchTimelineSlice(
      items.value.length,
      pageSize.value,
      last ? { mtime: last.mtime, id: last.id } : undefined
    )
    if (data.items.length) items.value.push(...data.items)
    if (data.total >= 0) total.value = data.total
    hasMore.value = data.items.length > 0 && data.has_more
  } finally {
    loading.value = false
  }
  await nextTick()
  scheduleTimelineActiveUpdate()
}

const timelineBottomSentinel = ref<HTMLElement | null>(null)
const timelineAutoLoading = ref(false)
let timelineBottomObserver: IntersectionObserver | null = null
let timelineBottomCheckAt = 0

/**
 * 时间线每次触底只补一页。加载完成后哨兵会随内容下移，
 * 用户重新滑到新的底部才会再次触发，避免停在底部连续拉取。
 */
async function autoLoadTimelinePage() {
  if (
    !import.meta.client ||
    displayMode.value !== 'timeline' ||
    timelineAutoLoading.value ||
    loading.value ||
    timelineToggleBusy.value ||
    !hasMore.value ||
    lightboxOpen.value
  ) return
  timelineAutoLoading.value = true
  try {
    await loadTimelineMore()
  } finally {
    timelineAutoLoading.value = false
  }
}

function disconnectTimelineBottomObserver() {
  timelineBottomObserver?.disconnect()
  timelineBottomObserver = null
  timelineBottomCheckAt = 0
}

/**
 * IntersectionObserver 在部分内嵌浏览器/离屏环境不会派发回调，
 * 这里再用主滚动容器的 scroll 事件做一道路程兜底。
 */
function scheduleTimelineBottomCheck() {
  if (!import.meta.client) return
  const now = Date.now()
  if (now - timelineBottomCheckAt < 180) return
  timelineBottomCheckAt = now
  if (displayMode.value !== 'timeline') return
  const el = mainEl.value ?? document.querySelector<HTMLElement>('.main-panel')
  if (!el) return
  if (el.scrollHeight - el.scrollTop - el.clientHeight <= 240) {
    void autoLoadTimelinePage()
  }
}

function bindTimelineBottomObserver() {
  if (!import.meta.client) return
  disconnectTimelineBottomObserver()
  const root = mainEl.value
  const target = timelineBottomSentinel.value
  if (displayMode.value !== 'timeline' || !root || !target) return

  timelineBottomObserver = new IntersectionObserver(
    (entries) => {
      if (entries.some((entry) => entry.isIntersecting)) void autoLoadTimelinePage()
    },
    { root, rootMargin: '0px 0px 160px 0px', threshold: 0 }
  )
  timelineBottomObserver.observe(target)
}

watch([displayMode, view, timelineBottomSentinel], async () => {
  if (!import.meta.client) return
  await nextTick()
  bindTimelineBottomObserver()
})

async function resetTimelineWindow() {
  resetTimelineCollapse()
  await loadTimelineWindow('')
  await nextTick()
  mainEl.value?.scrollTo({ top: 0, behavior: 'smooth' })
  await refreshTimelineBuckets()
}

async function toggleTimelineGroup(key: string) {
  if (timelineToggleBusy.value) return
  const group = timelineGroups.value.find((item) => item.key === key)
  if (!group) return
  timelineToggleBusy.value = true
  const collapsed = isTimelineGroupCollapsed(key)
  const prefixBefore = timelineGroupBefore(group)
  const next = new Map(collapsedTimelineGroups.value)
  try {
    if (collapsed) {
      next.delete(key)
    } else {
      // 优先用时间线导航接口已经返回的完整计数，避免每次折叠都多打一次
      // /api/photos?limit=1。导航数据尚未就绪时才回退到服务端计数。
      let count = timelineGroupCount(group)
      if (!timelineNavCounts.value.has(group.key)) {
        try {
          const range = timelineGroupRange(group)
          count = await gallery.countTimelineRange(range.from, range.to)
        } catch {
          // 计数失败时保留当前已知数量，不影响折叠过滤
        }
      }
      next.set(key, { key, start: group.start, label: group.label, count })
    }
    collapsedTimelineGroups.value = next
    gallery.setTimelineExclude(timelineExcludeRanges())

    const count = next.get(key)?.count ?? timelineGroupCount(group)
    // 展开时最多补一页；折叠时保持当前已加载数量不变。
    const target = collapsed
      ? items.value.length + Math.min(count, pageSize.value)
      : items.value.length
    const data = await replaceTimelineTail(prefixBefore, target)
    // total 仍保留“当前查询的完整总数”；折叠/展开只改变可见窗口，
    // 是否还有更早内容由接口的 has_more 判断，避免在时间窗口边界算错。
    hasMore.value = data.items.length > 0 && data.has_more
    await nextTick()
    scheduleTimelineActiveUpdate()
  } finally {
    timelineToggleBusy.value = false
  }
}

function resetTimelineCollapse() {
  collapsedTimelineGroups.value = new Map()
  gallery.setTimelineExclude([])
}

const activeTimelineKey = ref('')
const timelineNavRef = ref<HTMLElement | null>(null)
const timelineNavPreview = ref<{ label: string; count: number; top: number } | null>(null)
const timelineNavDragging = ref(false)
const timelineNavSuppressClick = ref(false)
let timelineNavPressTimer: ReturnType<typeof setTimeout> | null = null
let timelineNavPressPointer: number | null = null
let timelineNavPressIndex: number | null = null
let timelineNavStartY = 0
let timelineActiveFrame: number | null = null

function clearTimelineNavPress() {
  if (timelineNavPressTimer) {
    clearTimeout(timelineNavPressTimer)
    timelineNavPressTimer = null
  }
  if (
    timelineNavPressPointer !== null &&
    timelineNavRef.value?.hasPointerCapture?.(timelineNavPressPointer)
  ) {
    try {
      timelineNavRef.value.releasePointerCapture(timelineNavPressPointer)
    } catch {
      // 指针已经释放时忽略
    }
  }
  timelineNavPressPointer = null
  timelineNavPressIndex = null
  timelineNavDragging.value = false
}

function updateTimelineActive() {
  const container = mainEl.value
  if (!container || displayMode.value !== 'timeline') {
    activeTimelineKey.value = ''
    return
  }
  const groups = Array.from(
    container.querySelectorAll<HTMLElement>('.timeline-group[data-timeline-key]')
  )
  if (!groups.length) {
    activeTimelineKey.value = ''
    return
  }
  const threshold = container.getBoundingClientRect().top + 78
  let current = groups[0]!.dataset.timelineKey || ''
  for (const group of groups) {
    if (group.getBoundingClientRect().top > threshold) break
    current = group.dataset.timelineKey || current
  }
  activeTimelineKey.value = current
}

function scheduleTimelineActiveUpdate() {
  if (timelineActiveFrame !== null) return
  timelineActiveFrame = window.requestAnimationFrame(() => {
    timelineActiveFrame = null
    updateTimelineActive()
  })
}

function showTimelineNavPreview(
  slot: TimelineNavSlot,
  event: MouseEvent | PointerEvent | FocusEvent
) {
  const target = event.currentTarget as HTMLElement | null
  if (!target) return
  const rect = target.getBoundingClientRect()
  timelineNavPreview.value = {
    label: slot.label,
    count: slot.count,
    top: Math.min(
      window.innerHeight - 42,
      Math.max(42, rect.top + rect.height / 2)
    )
  }
}

function hideTimelineNavPreview() {
  if (!timelineNavDragging.value) timelineNavPreview.value = null
}

function scrollToTimelineSlot(slot: TimelineNavSlot) {
  if (!slot.hasData) return
  const container = mainEl.value
  const section = container?.querySelector<HTMLElement>(
    `.timeline-group[data-timeline-key="${slot.key}"]`
  )
  if (!container || !section) return
  const offset =
    section.getBoundingClientRect().top -
    container.getBoundingClientRect().top -
    10
  container.scrollTo({
    top: Math.max(0, container.scrollTop + offset),
    behavior: 'smooth'
  })
  activeTimelineKey.value = slot.key
}

const timelineJumpBusy = ref(false)

async function activateTimelineNavSlot(slot: TimelineNavSlot, fromDrag = false) {
  if (!fromDrag && timelineNavSuppressClick.value) {
    timelineNavSuppressClick.value = false
    return
  }
  if (!slot.hasData || timelineJumpBusy.value) return
  const container = mainEl.value
  const section = container?.querySelector<HTMLElement>(
    `.timeline-group[data-timeline-key="${slot.key}"]`
  )
  if (section) {
    scrollToTimelineSlot(slot)
    return
  }

  // 导航槽来自服务端聚合数据；目标时间段尚未加载时，切到该时间段末尾的窗口，
  // 只拉一页数据，避免为了跳转而把中间所有照片都读进内存。
  timelineJumpBusy.value = true
  resetTimelineCollapse()
  try {
    const range = timelineGroupRange(slot)
    await loadTimelineWindow(range.to)
    await nextTick()
    await new Promise<void>((resolve) => {
      window.requestAnimationFrame(() => resolve())
    })
    scrollToTimelineSlot(slot)
  } finally {
    timelineJumpBusy.value = false
  }
}

function timelineNavSlotAtY(clientY: number) {
  const buttons = timelineNavRef.value?.querySelectorAll<HTMLElement>(
    '[data-timeline-nav-index]'
  )
  if (!buttons?.length) return null
  let best: { index: number; distance: number } | null = null
  for (const button of buttons) {
    const rect = button.getBoundingClientRect()
    const distance = Math.abs(rect.top + rect.height / 2 - clientY)
    const index = Number(button.dataset.timelineNavIndex)
    if (!Number.isInteger(index)) continue
    if (!best || distance < best.distance) best = { index, distance }
  }
  if (!best) return null
  return timelineNavSlots.value[best.index] || null
}

function beginTimelineNavPress(event: PointerEvent) {
  const target = (event.target as HTMLElement | null)?.closest<HTMLElement>(
    '[data-timeline-nav-index]'
  )
  if (!target) return
  const index = Number(target.dataset.timelineNavIndex)
  if (!Number.isInteger(index)) return
  const slot = timelineNavSlots.value[index]
  if (!slot) return

  if (event.pointerType === 'mouse') {
    showTimelineNavPreview(slot, event)
    return
  }

  clearTimelineNavPress()
  timelineNavSuppressClick.value = false
  timelineNavPressPointer = event.pointerId
  timelineNavPressIndex = index
  timelineNavStartY = event.clientY
  timelineNavPreview.value = {
    label: slot.label,
    count: slot.count,
    top: Math.min(window.innerHeight - 42, Math.max(42, event.clientY))
  }
  timelineNavPressTimer = setTimeout(() => {
    if (timelineNavPressPointer !== event.pointerId) return
    timelineNavDragging.value = true
    timelineNavSuppressClick.value = true
    try {
      timelineNavRef.value?.setPointerCapture(event.pointerId)
    } catch {
      // 部分浏览器不支持指针捕获，仍可靠按钮点击兜底
    }
    if (navigator.vibrate) navigator.vibrate(8)
  }, 260)
}

function moveTimelineNavPress(event: PointerEvent) {
  if (timelineNavPressPointer !== event.pointerId) return
  if (!timelineNavDragging.value) {
    if (Math.abs(event.clientY - timelineNavStartY) > 10) {
      clearTimelineNavPress()
      timelineNavPreview.value = null
    }
    return
  }
  event.preventDefault()
  const slot = timelineNavSlotAtY(event.clientY)
  if (!slot) return
  timelineNavPressIndex = timelineNavSlots.value.indexOf(slot)
  timelineNavPreview.value = {
    label: slot.label,
    count: slot.count,
    top: Math.min(window.innerHeight - 42, Math.max(42, event.clientY))
  }
}

function endTimelineNavPress(event: PointerEvent) {
  if (timelineNavPressPointer !== event.pointerId) return
  const wasDragging = timelineNavDragging.value
  const slot =
    timelineNavPressIndex !== null
      ? timelineNavSlots.value[timelineNavPressIndex] || null
      : null
  clearTimelineNavPress()
  timelineNavPreview.value = null
  if (wasDragging && slot) {
    timelineNavSuppressClick.value = true
    void activateTimelineNavSlot(slot, true)
    window.setTimeout(() => {
      timelineNavSuppressClick.value = false
    }, 450)
  }
}

watch([timelineSpan, timelineHourDetail], async () => {
  resetTimelineCollapse()
  if (!import.meta.client) return
  try {
    localStorage.setItem('gallery.timeline.span', timelineSpan.value)
    localStorage.setItem('gallery.timeline.hourDetail', timelineHourDetail.value ? '1' : '0')
  } catch {
    // 本地偏好不可用时不影响浏览
  }
  if (displayMode.value === 'timeline' && !bootstrapping.value) {
    await gallery.loadTimelineWindow('')
    await refreshTimelineBuckets()
  }
})
let searchTimer: ReturnType<typeof setTimeout> | null = null

watch(search, () => {
  if (searchTimer) clearTimeout(searchTimer)
  if (bootstrapping.value) return
  listSavingEnabled.value = false
  pageInput.value = '1'
  currentPage.value = 1
  pagedPage.value = 1
  visiblePageCount.value = 1
  suspendAutoLoad.value = false
  resumeAt.value = null
  searchTimer = setTimeout(async () => {
    if (displayMode.value === 'timeline') {
      resetTimelineCollapse()
      timelineWindowTo.value = ''
    }
    await gallery.reload()
    if (displayMode.value === 'timeline') await refreshTimelineBuckets()
    mainEl.value?.scrollTo({ top: 0 })
    syncResumePoint()
    primeListTracking(800)
  }, 260)
})

watch([displayMode, view, timelineGroups], async () => {
  if (!import.meta.client) return
  await nextTick()
  scheduleTimelineActiveUpdate()
})

watch([displayMode, view, folder, treeMode], () => {
  if (bootstrapping.value) return
  resetTimelineCollapse()
  if (displayMode.value === 'timeline') void refreshTimelineBuckets()
  mainEl.value?.scrollTo({ top: 0, behavior: 'smooth' })
  pageInput.value = '1'
  currentPage.value = 1
  pagedPage.value = 1
  visiblePageCount.value = 1
  suspendAutoLoad.value = false
  listSavingEnabled.value = false
  syncResumePoint()
  primeListTracking(900)
})

watch([sort, dir], () => {
  if (bootstrapping.value) return
  resetTimelineCollapse()
  pageInput.value = '1'
  currentPage.value = 1
  pagedPage.value = 1
  visiblePageCount.value = 1
  suspendAutoLoad.value = false
  listSavingEnabled.value = false
  resumeAt.value = null
  resumeTargetGlobal.value = null
  primeListTracking(800)
})

watch(generation, async () => {
  pageInput.value = '1'
  currentPage.value = 1
  pagedPage.value = 1
  visiblePageCount.value = 1
  suspendAutoLoad.value = false
  await gallery.ensureConfig(true)
  if (displayMode.value === 'timeline') {
    resetTimelineCollapse()
    timelineWindowTo.value = ''
  }
  await gallery.reload()
  if (displayMode.value === 'timeline') await refreshTimelineBuckets()
  syncResumePoint()
  primeListTracking()
})

function openAt(index: number) {
  lightboxIndex.value = index
  lightboxOpen.value = true
  saveLastViewed(index)
  resumeAt.value = null
  resumeTargetGlobal.value = null
  revealToken += 1
}

function openGridAt(index: number) {
  openAt(index)
}

function readSavedPosition() {
  if (!import.meta.client) return null
  const value = Number(localStorage.getItem(LIST_POSITION_PREFIX + listPositionKey.value))
  return Number.isInteger(value) && value > 0 ? value : null
}

function readLastViewed() {
  if (!import.meta.client) return null
  const raw = localStorage.getItem(LIST_LAST_VIEW_PREFIX + listPositionKey.value)
  if (raw === null) return null
  const value = Number(raw)
  return Number.isInteger(value) && value >= 0 ? value : null
}

function readAnchor(): ListAnchor | null {
  if (!import.meta.client) return null
  const raw = localStorage.getItem(LIST_ANCHOR_PREFIX + listPositionKey.value)
  if (!raw) return null
  try {
    const parsed = JSON.parse(raw) as Partial<ListAnchor>
    if (Number.isInteger(parsed.id) && (parsed.id as number) > 0 && Number.isInteger(parsed.index)) {
      return { id: parsed.id as number, index: parsed.index as number }
    }
  } catch {
    // 旧数据或损坏数据忽略，回退到序号定位。
  }
  return null
}

function writeAnchor(anchor: ListAnchor | null) {
  if (!import.meta.client) return
  const key = LIST_ANCHOR_PREFIX + listPositionKey.value
  if (!anchor) {
    localStorage.removeItem(key)
    return
  }
  localStorage.setItem(key, JSON.stringify(anchor))
}

function saveLastViewed(index: number) {
  if (!import.meta.client || !Number.isInteger(index) || index < 0) return
  if (displayMode.value === 'timeline' || search.value.trim()) return
  const globalIndex = (startPage.value - 1) * pageSize.value + index
  localStorage.setItem(LIST_LAST_VIEW_PREFIX + listPositionKey.value, String(globalIndex))
}

function syncResumePoint() {
  if (displayMode.value === 'timeline' || search.value.trim()) {
    resumeAt.value = null
    return
  }
  // 锚点优先：id 稳定，索引只用于展示文案。序号兜底兼容旧数据。
  resumeAt.value = readAnchor()?.index ?? readLastViewed() ?? readSavedPosition()
}

function topVisiblePhotoIndex() {
  const container = mainEl.value
  if (!container) return null
  const cards = Array.from(
    container.querySelectorAll<HTMLElement>('.photo-grid .photo-card[data-photo-index]')
  )
  if (!cards.length) return null
  const top = container.getBoundingClientRect().top
  let best: { index: number; distance: number } | null = null
  for (const card of cards) {
    const rect = card.getBoundingClientRect()
    if (rect.bottom <= top + 8) continue
    const index = Number(card.dataset.photoIndex)
    if (!Number.isFinite(index)) continue
    const distance = Math.abs(rect.top - top)
    if (
      !best ||
      distance < best.distance - 1 ||
      (Math.abs(distance - best.distance) <= 1 && index < best.index)
    ) {
      best = { index, distance }
    }
  }
  return best?.index ?? null
}

function updatePageFromScroll() {
  if (displayMode.value === 'timeline') return
  const index = topVisiblePhotoIndex()
  if (index === null) return
  const next = Math.min(
    pageCount.value,
    Math.max(1, startPage.value + Math.floor(index / pageSize.value))
  )
  if (pagedPage.value !== next) pagedPage.value = next
  if (currentPage.value !== next) currentPage.value = next
}

function topVisibleCard(): HTMLElement | null {
  const container = mainEl.value
  if (!container) return null
  const cards = Array.from(
    container.querySelectorAll<HTMLElement>('.photo-grid .photo-card[data-photo-index]')
  )
  if (!cards.length) return null
  const top = container.getBoundingClientRect().top
  let best: { card: HTMLElement; distance: number } | null = null
  for (const card of cards) {
    const rect = card.getBoundingClientRect()
    if (rect.bottom <= top + 8) continue
    const distance = Math.abs(rect.top - top)
    if (!best || distance < best.distance - 1) {
      best = { card, distance }
    }
  }
  return best?.card ?? null
}

function captureListPosition() {
  if (!import.meta.client || !listSavingEnabled.value) return
  if (displayMode.value === 'timeline' || search.value.trim()) return
  const index = topVisiblePhotoIndex()
  if (index === null) return
  const globalIndex = (startPage.value - 1) * pageSize.value + index
  localStorage.setItem(LIST_POSITION_PREFIX + listPositionKey.value, String(globalIndex))
  // 同时写稳定锚点：优先用卡片上的 data-photo-id。
  const card = topVisibleCard()
  const anchorId = card ? Number(card.dataset.photoId) : NaN
  if (Number.isInteger(anchorId) && anchorId > 0) {
    writeAnchor({ id: anchorId, index: globalIndex })
  }
  updatePageFromScroll()
}

function scheduleListPositionSave() {
  if (listSaveTimer) clearTimeout(listSaveTimer)
  listSaveTimer = setTimeout(() => {
    updatePageFromScroll()
    captureListPosition()
  }, 350)
}

function primeListTracking(delay = 650) {
  listSavingEnabled.value = false
  if (listEnableTimer) clearTimeout(listEnableTimer)
  listEnableTimer = setTimeout(() => {
    listSavingEnabled.value = true
  }, delay)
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
  // 列表容器默认是 smooth 滚动；程序定位和连续重试必须立即落位。
  const previous = container.style.scrollBehavior
  container.style.scrollBehavior = 'auto'
  container.scrollTop = Math.max(0, container.scrollTop + offset)
  container.style.scrollBehavior = previous
}

async function jumpPage() {
  const parsed = Number.parseInt(pageInput.value, 10)
  if (!Number.isFinite(parsed)) {
    pageInput.value = String(pagedPage.value)
    showPageNotice('请输入有效页码')
    return
  }
  const target = Math.min(Math.max(parsed, 1), pageCount.value)
  if (target !== parsed) {
    pageInput.value = String(target)
    showPageNotice(target === 1 ? '已跳到第一页' : `已跳到最后一页 · 第 ${target} 页`)
  } else {
    pageInput.value = String(target)
  }
  suspendAutoLoad.value = true
  await gallery.loadPage(target)
  currentPage.value = target
  pagedPage.value = target
  await nextTick()
  mainEl.value?.scrollTo({ top: 0, behavior: 'smooth' })
  window.setTimeout(() => {
    suspendAutoLoad.value = false
  }, 600)
}

async function goToPage(next: number) {
  if (next < 1 || next > pageCount.value) return
  pageInput.value = String(next)
  await jumpPage()
}

watch(lightboxIndex, (index) => {
  if (lightboxOpen.value) saveLastViewed(index)
})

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

async function revealFolderGlobal(global: number): Promise<boolean> {
  const pageSizeValue = Math.max(1, pageSize.value)
  const target = Math.max(
    0,
    Math.min(Math.trunc(global), Math.max(total.value - 1, 0))
  )
  const targetPage = Math.min(
    pageCount.value,
    Math.floor(target / pageSizeValue) + 1
  )
  const token = ++revealToken
  suspendAutoLoad.value = true
  listSavingEnabled.value = false
  resumeTargetGlobal.value = target

  try {
    const base = (startPage.value - 1) * pageSizeValue
    const loaded = target >= base && target < base + items.value.length
    if (!loaded) {
      await gallery.loadPage(targetPage)
      await nextTick()
      currentPage.value = targetPage
      pagedPage.value = targetPage
      pageInput.value = String(targetPage)
    }
    if (token !== revealToken) return false

    let found = false
    for (let attempt = 0; attempt < 7; attempt++) {
      if (token !== revealToken) return false
      await nextTick()
      const currentBase = (startPage.value - 1) * pageSizeValue
      const localIndex = target - currentBase
      const card = mainEl.value?.querySelector<HTMLElement>(
        `.photo-grid .photo-card[data-photo-index="${localIndex}"]`
      )
      if (card) {
        jumpToCard(card, 'center')
        card.focus({ preventScroll: true })
        // 页面切换后卡片可能刚好重建，补一次直接高亮作为兜底。
        card.classList.add('is-resume-target')
        window.setTimeout(() => card.classList.remove('is-resume-target'), 1800)
        found = true
        break
      }
      // 等待布局和图片解码回填；后台页也不能在这里卡死。
      await nextPaint(attempt < 2 ? 32 : 72)
    }
    if (found) {
      window.setTimeout(() => {
        if (token === revealToken) resumeTargetGlobal.value = null
      }, 1800)
    } else {
      resumeTargetGlobal.value = null
    }
    return found
  } catch {
    if (token === revealToken) resumeTargetGlobal.value = null
    return false
  } finally {
    window.setTimeout(() => {
      if (token === revealToken) suspendAutoLoad.value = false
    }, 600)
  }
}

async function resumeList() {
  if (resumeAt.value === null) return
  // 优先按稳定 id 定位：删除/插入后序号会漂移，但图片 id 不变。
  const anchor = readAnchor()
  if (anchor) {
    const found = await revealPhotoCard(anchor.id)
    if (found) {
      resumeAt.value = null
      primeListTracking(800)
      return
    }
  }
  const target = Math.max(
    0,
    Math.min(resumeAt.value, Math.max(total.value - 1, 0))
  )
  const found = await revealFolderGlobal(target)
  if (found) {
    resumeAt.value = null
    primeListTracking(800)
  }
}

/**
 * 删除/移动后按原窗口刷新：从 windowStart 取回原来的条目数量，不回第 1 页。
 * 优先用原视口锚点，其次相邻项，最后窗口首项；页码按锚点实际落在的页回写。
 */
async function refreshGridAfterRemoval(options: {
  windowStart: number
  windowSize: number
  candidates: Array<number | null | undefined>
}) {
  const start = Math.max(1, options.windowStart)
  await gallery.refreshWindow(start, Math.max(options.windowSize, pageSize.value))
  // 原窗口起点已被删空（末页变短）时，退到新的最后一页再取一次。
  if (!items.value.length && total.value > 0 && start > 1) {
    await gallery.refreshWindow(pageCount.value, Math.max(options.windowSize, pageSize.value))
  }
  await nextTick()
  const existing = new Set(items.value.map((x) => x.id))
  const target =
    options.candidates.find(
      (id): id is number => typeof id === 'number' && id > 0 && existing.has(id)
    ) ?? items.value[0]?.id ?? null
  if (target === null) {
    writeAnchor(null)
    pagedPage.value = 1
    currentPage.value = 1
    pageInput.value = '1'
    return null
  }
  await revealPhotoCard(target)
  const index = items.value.findIndex((x) => x.id === target)
  if (index >= 0) {
    const targetPage = Math.min(
      pageCount.value,
      Math.max(1, startPage.value + Math.floor(index / Math.max(1, pageSize.value)))
    )
    pagedPage.value = targetPage
    currentPage.value = targetPage
    pageInput.value = String(targetPage)
    saveLastViewed(index)
    writeAnchor({
      id: target,
      index: (startPage.value - 1) * pageSize.value + index
    })
  }
  return target
}

async function revealPhotoCard(id: number): Promise<boolean> {
  const index = items.value.findIndex((item) => item.id === id)
  if (index < 0) return false

  if (displayMode.value !== 'timeline') {
    const global = (startPage.value - 1) * pageSize.value + index
    const ok = await revealFolderGlobal(global)
    if (ok) scheduleTimelineActiveUpdate()
    return ok
  }

  const findCard = () =>
    mainEl.value?.querySelector<HTMLElement>(`.photo-grid .photo-card[data-photo-id="${id}"]`) ?? null

  let card = findCard()
  if (!card) {
    suspendAutoLoad.value = true
    let guard = 0
    while (items.value.length <= index && hasMore.value && guard < 80) {
      const before = items.value.length
      if (displayMode.value === 'timeline') await loadTimelineMore()
      else await gallery.loadMore()
      await nextTick()
      guard += 1
      if (items.value.length === before) break
    }
    const targetPage = startPage.value + Math.floor(index / pageSize.value)
    pagedPage.value = targetPage
    currentPage.value = targetPage
    pageInput.value = String(targetPage)
    await nextTick()
    card = findCard()
    window.setTimeout(() => {
      suspendAutoLoad.value = false
    }, 600)
  }
  if (!card) return false

  jumpToCard(card, 'center')
  card.classList.add('is-resume-target')
  window.setTimeout(() => card?.classList.remove('is-resume-target'), 1800)
  card.focus({ preventScroll: true })
  scheduleTimelineActiveUpdate()
  return true
}

// 删除场景的恢复锚点：由 onDeleted 在刷新前设置（被删项的相邻图片 id）。
// watch(lightboxOpen) 看到它会跳过通用定位，避免与删除恢复时序竞争。
let pendingDeleteRestoreId: number | null = null

watch(lightboxOpen, (open, wasOpen) => {
  if (open || !wasOpen) return
  // 删除导致的关闭由 onDeleted 全权负责恢复视口，这里不要再按旧索引定位。
  if (pendingDeleteRestoreId !== null) return
  const id = items.value[lightboxIndex.value]?.id
  if (id === undefined) return
  // 等灯箱把焦点还给 opener 之后再滚动，避免又被拉回最初打开的位置。
  window.setTimeout(() => {
    void revealPhotoCard(id)
  }, 120)
})

async function navigateLightbox(delta: number) {
  if (lightboxNavBusy.value || !items.value.length) return
  const next = lightboxIndex.value + delta
  if (next >= 0 && next < items.value.length) {
    lightboxIndex.value = next
    return
  }

  if (delta < 0 && startPage.value > 1) {
    lightboxNavBusy.value = true
    try {
      await gallery.loadPage(startPage.value - 1)
      await nextTick()
      pagedPage.value = gallery.page.value
      currentPage.value = gallery.page.value
      pageInput.value = String(gallery.page.value)
      lightboxIndex.value = Math.max(0, items.value.length - 1)
    } catch {
      // 加载失败时保留当前图片，用户可以再次尝试
    } finally {
      lightboxNavBusy.value = false
    }
    return
  }

  if (delta > 0 && hasMore.value) {
    lightboxNavBusy.value = true
    try {
      if (displayMode.value === 'timeline') await loadTimelineMore()
      else await gallery.loadMore()
      await nextTick()
    } catch {
      // 加载失败时保留当前图片，用户可以再次尝试
    } finally {
      lightboxNavBusy.value = false
    }
    if (next < items.value.length) {
      lightboxIndex.value = next
      return
    }
  }

  lightboxIndex.value = Math.max(0, Math.min(next, items.value.length - 1))
}

function openInGroup(groupItems: PhotoItem[], groupIndex: number) {
  const item = groupItems[groupIndex]
  const index = items.value.findIndex((x) => x.id === item.id)
  openAt(index >= 0 ? index : 0)
}

async function onFavoriteChanged(_item: PhotoItem, value: boolean) {
  if (view.value === 'favorite' && !value) {
    const windowStart = startPage.value
    const windowSize = items.value.length
    lightboxOpen.value = false
    await gallery.refreshCurrentPage(windowStart, windowSize)
    // 末页只有一张时，取消收藏会把该页删空；退回新的最后一页再取一次。
    if (!items.value.length && total.value > 0 && windowStart > 1) {
      await gallery.refreshWindow(pageCount.value, windowSize)
    }
    pagedPage.value = Math.min(pagedPage.value, pageCount.value)
    currentPage.value = pagedPage.value
    pageInput.value = String(pagedPage.value)
  }
}

async function onDeleted(deletedId: number) {
  // 删除前先算出"删掉后仍留在原视口位置"的相邻图片：优先下一张，其次上一张。
  // 用 id 而非索引作为锚点，刷新后列表前移也不会认错目标。
  const idx = items.value.findIndex((x) => x.id === deletedId)
  const anchorId =
    (idx >= 0 ? items.value[idx + 1]?.id : undefined) ??
    (idx >= 0 ? items.value[idx - 1]?.id : undefined) ??
    null
  const windowStart = startPage.value
  const windowSize = items.value.length
  pendingDeleteRestoreId = anchorId
  // 刷新期间冻结位置写入，防止滚动事件把删前的旧位置覆盖回去。
  listSavingEnabled.value = false

  try {
    const target = await refreshGridAfterRemoval({
      windowStart,
      windowSize,
      candidates: [anchorId]
    })
    showPageNotice(target !== null ? '已删除 · 已定位到相邻图片' : '已删除')
  } finally {
    // 让定位滚动稳定后再恢复滚动监听写入。
    pendingDeleteRestoreId = null
    primeListTracking(800)
  }
}

// ===== 多选批量操作 =====
const batchActionLabels: Record<string, string> = {
  favorite: '收藏',
  unfavorite: '取消收藏',
  delete: '删除',
  move: '移动'
}

/** 执行批量动作，完成后按操作前的视口锚点恢复位置（锚点被删则用相邻项）。 */
async function runBatch(action: 'favorite' | 'unfavorite' | 'delete' | 'move', path?: string) {
  const ids = Array.from(selection.selected.value)
  if (!ids.length || batchBusy.value) return
  // 删除/移动会改变列表，先记录原窗口与视口锚点；收藏类动作保持原位即可。
  const windowStart = startPage.value
  const windowSize = items.value.length
  const seq = items.value.map((x) => x.id)
  const topCard = topVisibleCard()
  const anchorId = topCard ? Number(topCard.dataset.photoId) : NaN
  const anchorIdx = Number.isInteger(anchorId) ? seq.indexOf(anchorId) : -1
  const neighborId = anchorIdx >= 0 ? seq[anchorIdx + 1] ?? seq[anchorIdx - 1] : null

  batchBusy.value = true
  listSavingEnabled.value = false
  try {
    // 服务端单次上限 500：Ctrl+A 全选一整页可能远超上限，必须分块串行。
    let succeeded = 0
    let failed = 0
    let failureMessage = ''
    for (const chunk of chunkIds(ids)) {
      try {
        const result = await api<{
          ok: boolean
          succeeded: number
          failed: Array<{ id: number; message: string }>
        }>('/api/media/batch', {
          method: 'POST',
          body: { ids: chunk, action, ...(path ? { path } : {}) }
        })
        succeeded += result.succeeded || 0
        failed += result.failed?.length || 0
        if (result.failed?.length && !failureMessage) {
          failureMessage = result.failed[0]?.message || ''
        }
      } catch (e: any) {
        failed += chunk.length
        if (!failureMessage) failureMessage = e?.data?.message || e?.message || ''
        break
      }
    }

    if (action === 'delete' || action === 'move') {
      await refreshGridAfterRemoval({
        windowStart,
        windowSize,
        candidates: [anchorId, neighborId]
      })
    }
    const suffix = failureMessage ? `（${failureMessage}）` : ''
    showPageNotice(
      failed
        ? `已${batchActionLabels[action]} ${succeeded} 项，失败 ${failed} 项${suffix}`
        : `已${batchActionLabels[action]} ${succeeded} 项`
    )
    selection.exit()
  } catch (e: any) {
    showPageNotice(e?.data?.message || e?.message || '批量操作失败')
  } finally {
    batchBusy.value = false
    primeListTracking(800)
  }
}

/** 选择栏动作入口：删除弹确认，移动弹目录选择，其余直接执行。 */
function onBatchAction(action: 'favorite' | 'unfavorite' | 'delete' | 'move') {
  if (action === 'delete') batchConfirmOpen.value = true
  else if (action === 'move') {
    moveSource.value = 'batch'
    batchMoveOpen.value = true
  } else void runBatch(action)
}

function confirmBatchDelete() {
  batchConfirmOpen.value = false
  void runBatch('delete')
}

/** 移动确认：批量用选中集合，灯箱用当前图片的单条 id。 */
async function confirmBatchMove(path: string) {
  batchMoveOpen.value = false
  if (!path) return
  if (moveSource.value === 'lightbox') {
    const item = items.value[lightboxIndex.value]
    if (!item) return
    const windowStart = startPage.value
    const windowSize = items.value.length
    const idx = items.value.findIndex((x) => x.id === item.id)
    const neighbor = idx >= 0 ? items.value[idx + 1]?.id ?? items.value[idx - 1]?.id : null
    batchBusy.value = true
    listSavingEnabled.value = false
    try {
      await api('/api/media/batch', {
        method: 'POST',
        body: { ids: [item.id], action: 'move', path }
      })
      // 复用删除恢复的跳过标志，避免灯箱关闭时 watch 用旧索引重复定位。
      pendingDeleteRestoreId = item.id
      await refreshGridAfterRemoval({
        windowStart,
        windowSize,
        candidates: [neighbor]
      })
      showPageNotice('图片已移动')
    } catch (e: any) {
      showPageNotice(e?.data?.message || e?.message || '移动失败')
    } finally {
      batchBusy.value = false
      pendingDeleteRestoreId = null
      primeListTracking(800)
    }
    return
  }
  void runBatch('move', path)
}

/** 灯箱里点"移动图片"：打开目录选择，按单张移动处理。 */
function openMoveCurrent() {
  moveSource.value = 'lightbox'
  batchMoveOpen.value = true
}

/** 卡片点击：仅选择模式处理（含长按后的 click 抑制）；普通点击交给 PhotoGrid 的 @open。 */
function onCardClick(id: number, event: MouseEvent) {
  // 先走选择逻辑：既能消费长按后的 click，也能在 active 已置位但
  // computed 尚未刷新时阻止灯箱打开。
  if (selection.handleClick(id, event)) return
  if (!selectActive.value && (event.ctrlKey || event.metaKey || event.shiftKey)) {
    selection.enter(id)
    event.stopPropagation()
  }
}

/**
 * 主内容区可能由外层 AppShell 后插入，页面 onMounted 时还不一定拿得到。
 * 绑定做成幂等，拿到元素后补一次即可，避免滚动监听丢失。
 */
function bindMainScrollListeners() {
  const el = document.querySelector<HTMLElement>('.main-panel')
  if (!el || el === mainScrollBoundEl) {
    if (el && !mainEl.value) mainEl.value = el
    return
  }
  unbindMainScrollListeners()
  mainEl.value = el
  mainScrollBoundEl = el
  el.addEventListener('scroll', scheduleListPositionSave, { passive: true })
  el.addEventListener('scroll', scheduleTimelineActiveUpdate, { passive: true })
  el.addEventListener('scroll', scheduleTimelineBottomCheck, { passive: true })
}

function unbindMainScrollListeners() {
  const el = mainScrollBoundEl
  if (!el) return
  el.removeEventListener('scroll', scheduleListPositionSave)
  el.removeEventListener('scroll', scheduleTimelineActiveUpdate)
  el.removeEventListener('scroll', scheduleTimelineBottomCheck)
  mainScrollBoundEl = null
}

onMounted(async () => {
  bootstrapping.value = true
  try {
    const savedSpan = localStorage.getItem('gallery.timeline.span') as TimelineSpan | null
    if (savedSpan && timelineSpanOptions.some(option => option.value === savedSpan)) {
      timelineSpan.value = savedSpan
    }
    timelineHourDetail.value = localStorage.getItem('gallery.timeline.hourDetail') === '1'
  } catch {
    // 本地偏好不可用时使用默认值
  }
  mainEl.value = document.querySelector('.main-panel') as HTMLElement | null
  bindMainScrollListeners()
  mainEl.value?.scrollTo({ top: 0 })
  try {
    // 先拿到设置页默认排序，再应用 URL；否则 URL 里的 sort 会被默认值覆盖。
    await gallery.ensureConfig(true)
    listQuery.applyInitial()
    const initialPage = displayMode.value === 'timeline' ? 1 : Math.max(1, page.value)
    await gallery.load(true, undefined, undefined, { countRows: initialPage > 1 })
    // URL 页码超出实际页数时回到最后一页（如批量删除后从旧链接刷新）。
    if (displayMode.value !== 'timeline' && page.value > pageCount.value) {
      page.value = pageCount.value
      await gallery.load(true)
    }
    pagedPage.value = displayMode.value === 'timeline' ? 1 : page.value
    currentPage.value = pagedPage.value
    pageInput.value = String(pagedPage.value)
    if (displayMode.value === 'timeline') await refreshTimelineBuckets()
    await nextTick()
    // 外层布局此时一定已插入，补绑一次，避免首帧查询不到 .main-panel。
    bindMainScrollListeners()
    bindTimelineBottomObserver()
    syncResumePoint()
    primeListTracking(700)
    scheduleTimelineActiveUpdate()
  } catch {
    bootError.value = '无法连接本地图库服务，请确认后端已启动后刷新页面。'
  } finally {
    await nextTick()
    bootstrapping.value = false
    listQuery.start()
  }
})

onBeforeUnmount(() => {
  if (searchTimer) clearTimeout(searchTimer)
  if (listSaveTimer) clearTimeout(listSaveTimer)
  if (listEnableTimer) clearTimeout(listEnableTimer)
  if (timelineActiveFrame !== null) {
    window.cancelAnimationFrame(timelineActiveFrame)
    timelineActiveFrame = null
  }
  clearTimelineNavPress()
  disconnectTimelineBottomObserver()
  unbindMainScrollListeners()
  if (listSavingEnabled.value) captureListPosition()
})
</script>

<template>
  <div class="page">
    <header class="page-head gallery-head">
      <div class="page-heading">
        <p class="page-eyebrow">
          LOCAL LIBRARY / ALL MEDIA
        </p>
        <h1 class="page-title">{{ title }}</h1>
        <p class="page-sub" :title="subtitle">{{ subtitle }}</p>
      </div>
      <div class="page-figures">
        <div class="figure">
          <b>{{ timelineDisplayTotal }}</b>
          <span>项</span>
        </div>
      </div>
    </header>

    <div class="gallery-filter-row">
      <div class="view-tabs" role="tablist" aria-label="媒体筛选">
        <button
          v-for="entry in views"
          :key="entry.value"
          type="button"
          role="tab"
          :aria-selected="view === entry.value"
          :class="{ 'is-active': view === entry.value }"
          @click="switchView(entry.value)"
        >
          <UIcon :name="entry.icon" />
          <span>{{ entry.label }}</span>
          <em>{{ viewCount(entry.value) }}</em>
        </button>
      </div>

      <div class="gallery-mode-switch" role="tablist" aria-label="图库显示模式">
        <button
          type="button"
          role="tab"
          :aria-selected="displayMode === 'grid'"
          :class="{ 'is-active': displayMode === 'grid' }"
          @click="switchDisplayMode('grid')"
        >
          <UIcon name="i-lucide-layout-grid" />
          <span>网格</span>
        </button>
        <button
          type="button"
          role="tab"
          :aria-selected="displayMode === 'timeline'"
          :class="{ 'is-active': displayMode === 'timeline' }"
          @click="switchDisplayMode('timeline')"
        >
          <UIcon name="i-lucide-calendar-days" />
          <span>时间线</span>
        </button>
      </div>
    </div>

    <div v-if="displayMode !== 'timeline'" class="toolbar gallery-toolbar">
      <GalleryListToolbar
        v-if="showToolbarFilters"
        :search="search"
        :sort="sort"
        :dir="dir"
        :columns="columns"
        :page="page"
        :page-count="pageCount"
        :page-size="pageSize"
        :total="total"
        :loaded="displayItems.length"
        :sort-options="sortItems"
        :show-sort="displayMode === 'grid'"
        :show-columns="displayMode === 'grid'"
        :show-page-jump="displayMode === 'grid'"
        :show-page-summary="displayMode === 'grid'"
        :max-columns="maxColumns"
        :column-title="imageLayout === 'justified' ? '调整图片密度（实际列数随横竖比例变化）' : '调整列数'"
        @update:search="search = $event"
        @update:columns="columns = $event"
        @sort="gallery.setSort($event)"
        @toggle-dir="gallery.toggleDir()"
        @jump="goToPage"
      />
      <span v-if="pageNotice" class="gallery-page-notice" role="status">{{ pageNotice }}</span>
    </div>

    <div v-if="displayMode === 'timeline'" class="timeline-toolbar">
      <GalleryListToolbar
        v-if="showToolbarFilters"
        :search="search"
        :show-sort="false"
        :show-columns="false"
        :show-page-jump="false"
        :show-page-summary="false"
        @update:search="search = $event"
      />
      <div class="timeline-settings">
        <label class="timeline-setting">
          <span>跨度</span>
          <select v-model="timelineSpan" aria-label="时间线跨度">
            <option v-for="option in timelineSpanOptions" :key="option.value" :value="option.value">
              {{ option.label }}
            </option>
          </select>
        </label>
        <label v-if="timelineSpan === 'day'" class="timeline-setting timeline-hour-setting" title="当天按小时分隔">
          <ToggleSwitch v-model="timelineHourDetail" label="当天按小时分隔" />
          <span class="timeline-hour-text">当天按小时分隔</span>
        </label>
        <div class="timeline-setting timeline-column-setting">
          <span>列数上限</span>
          <div class="column-control timeline-column-control" title="时间线每组最多显示多少列">
            <button type="button" aria-label="减少时间线列数" :disabled="timelineColumns <= 1" @click="stepTimelineColumns(-1)">
              <UIcon name="i-lucide-minus" />
            </button>
            <span>{{ timelineColumns }}</span>
            <button type="button" aria-label="增加时间线列数" :disabled="timelineColumns >= TIMELINE_MAX_COLUMNS" @click="stepTimelineColumns(1)">
              <UIcon name="i-lucide-plus" />
            </button>
          </div>
        </div>
        <span class="timeline-settings-hint">每组按图片数收窄 · 越久远越接近绝对日期</span>
      </div>
    </div>

    <div v-if="folder" class="folder-chip-row">
      <button type="button" class="folder-chip" @click="gallery.setFolder('')">
        <UIcon name="i-lucide-folder" />
        <span>{{ folder }}</span>
        <UIcon name="i-lucide-circle-x" />
      </button>
    </div>

    <div v-if="bootError" class="notice-error">
      <UIcon name="i-lucide-plug-zap" />
      <span>{{ bootError }}</span>
      <button type="button" @click="gallery.load(true)">重试</button>
    </div>

    <button
      v-if="resumeAt !== null && resumeAt > 0 && displayMode !== 'timeline' && !search.trim() && total > 0"
      type="button"
      class="reader-resume gallery-resume"
      @click="resumeList"
    >
      <UIcon name="i-lucide-history" />
      <span>上次看到第 {{ Math.min(resumeAt + 1, total) }} 张</span>
      <b>继续查看</b>
    </button>

    <template v-if="displayMode === 'timeline'">
      <PhotoGrid
        v-if="!timelineGroups.length"
        :items="items"
        :loading="loading"
        :columns="timelineColumns"
        :empty-title="emptyTitle"
        :empty-hint="emptyHint"
        :empty-action="showEmptyAction"
      >
        <template #empty-action>
          <UButton v-if="showEmptyScan" color="primary" variant="solid" icon="i-lucide-scan-line" class="empty-action" @click="openModal">
            扫描目录
          </UButton>
          <UButton v-else-if="search.trim()" color="neutral" variant="outline" icon="i-lucide-x" class="empty-action" @click="search = ''">
            清空搜索
          </UButton>
        </template>
      </PhotoGrid>
      <template v-else>
        <div class="timeline-grid">
          <section
            v-for="group in timelineGroups"
            :key="group.key"
            class="timeline-group"
            :data-timeline-key="group.key"
          >
            <div class="timeline-head">
              <button
                type="button"
                class="timeline-collapse-btn"
                :aria-expanded="!isTimelineGroupCollapsed(group.key)"
                :aria-controls="`timeline-group-${group.key}`"
                :title="isTimelineGroupCollapsed(group.key) ? '展开这一组' : '折叠这一组'"
                @click="toggleTimelineGroup(group.key)"
              >
                <UIcon
                  :name="isTimelineGroupCollapsed(group.key) ? 'i-lucide-chevron-right' : 'i-lucide-chevron-down'"
                  class="timeline-collapse-icon"
                />
                <span class="timeline-day">{{ group.label }}</span>
              </button>
              <span class="timeline-count">
                <template v-if="!isTimelineGroupCollapsed(group.key) && group.items.length < timelineGroupCount(group)">
                  {{ group.items.length }} / {{ timelineGroupCount(group) }} 项
                </template>
                <template v-else>{{ timelineGroupCount(group) }} 项</template>
              </span>
            </div>
            <div v-if="!isTimelineGroupCollapsed(group.key)" :id="`timeline-group-${group.key}`">
              <PhotoGrid
                class="timeline-photo-grid"
                :class="{ 'is-single-group': timelineGroupColumns(group) === 1 }"
                :items="group.items"
                :columns="timelineGroupColumns(group)"
                flow
                @open="openInGroup(group.items, $event)"
              />
            </div>
            <div v-else class="timeline-folded-note">
              该分组已折叠，共 {{ timelineGroupCount(group) }} 项 · 点击上方标题展开
            </div>
          </section>
        </div>
      </template>
    </template>

    <div v-if="displayMode === 'timeline' && (timelineGroups.length || timelineWindowTo)" class="infinite-foot timeline-foot" aria-live="polite">
      <span v-if="loading && hasMore">
        <UIcon name="i-lucide-loader-circle" class="animate-spin" />
        正在加载更早内容
      </span>
      <span v-else-if="hasMore">
        继续下滑，自动加载更早内容 · 已加载 {{ items.length }} / {{ timelineDisplayTotal }} 项
        <button type="button" class="infinite-more" @click="loadTimelineMore()">立即加载</button>
      </span>
      <span v-else-if="timelineWindowTo">当前时间段已加载完 · {{ items.length }} 项</span>
      <span v-else-if="collapsedTimelineGroups.size">
        已折叠 {{ collapsedTimelineGroups.size }} 个时间段 · 当前加载 {{ items.length }} / {{ timelineDisplayTotal }} 项
      </span>
      <span v-else>已加载全部 {{ items.length }} 项</span>
      <button v-if="timelineWindowTo" type="button" class="infinite-more" @click="resetTimelineWindow()">
        回到最新
      </button>
    </div>

    <div
      v-if="displayMode === 'timeline'"
      ref="timelineBottomSentinel"
      class="timeline-scroll-sentinel"
      aria-hidden="true"
    />

    <nav
      v-if="displayMode === 'timeline' && timelineNavSlots.length > 1 && !lightboxOpen"
      ref="timelineNavRef"
      class="timeline-nav"
      :class="{ 'is-dragging': timelineNavDragging }"
      aria-label="时间线快捷导航"
      @pointerdown="beginTimelineNavPress"
      @pointermove="moveTimelineNavPress"
      @pointerup="endTimelineNavPress"
      @pointercancel="endTimelineNavPress"
    >
      <button
        v-for="(slot, index) in timelineNavSlots"
        :key="slot.key"
        type="button"
        class="timeline-nav-item"
        :class="{
          'has-data': slot.hasData,
          'is-active': activeTimelineKey === slot.key,
          'is-empty': !slot.hasData
        }"
        :data-timeline-nav-index="index"
        :aria-label="slot.hasData ? `${slot.label}，${slot.count} 项` : `${slot.label}，无内容`"
        :aria-current="activeTimelineKey === slot.key ? 'true' : undefined"
        :aria-disabled="!slot.hasData"
        :tabindex="slot.hasData ? 0 : -1"
        @mouseenter="showTimelineNavPreview(slot, $event)"
        @mouseleave="hideTimelineNavPreview"
        @focus="showTimelineNavPreview(slot, $event)"
        @blur="hideTimelineNavPreview"
        @click="activateTimelineNavSlot(slot)"
      >
        <span class="timeline-nav-dot" aria-hidden="true" />
      </button>
    </nav>

    <div
      v-if="timelineNavPreview"
      class="timeline-nav-bubble"
      :style="{ top: `${timelineNavPreview.top}px` }"
      role="status"
      aria-live="polite"
    >
      <strong>{{ timelineNavPreview.label }}</strong>
      <span>{{ timelineNavPreview.count ? `${timelineNavPreview.count} 项` : '无内容' }}</span>
    </div>

    <PhotoGrid
      v-if="displayMode !== 'timeline'"
      :items="displayItems"
      :loading="loading"
      :columns="columns"
      :start-index="(startPage - 1) * pageSize"
      :resume-target="resumeTargetGlobal"
      :select-mode="selectActive"
      :selected-ids="selectedIds"
      :empty-title="emptyTitle"
      :empty-hint="emptyHint"
      :empty-action="showEmptyAction"
      @open="openGridAt"
      @card-click="onCardClick"
      @press-start="(id: number, ev: PointerEvent) => selection.beginPress(id, ev)"
      @press-move="(ev: PointerEvent) => selection.movePress(ev)"
      @press-end="selection.endPress()"
    >
      <template #empty-action>
        <UButton v-if="showEmptyScan" color="primary" variant="solid" icon="i-lucide-scan-line" class="empty-action" @click="openModal">
          扫描目录
        </UButton>
        <UButton v-else-if="search.trim()" color="neutral" variant="outline" icon="i-lucide-x" class="empty-action" @click="search = ''">
          清空搜索
        </UButton>
      </template>
    </PhotoGrid>

    <div
      v-if="displayMode !== 'timeline' && displayItems.length"
      class="infinite-foot gallery-infinite-foot"
      aria-live="polite"
    >
      <span v-if="loading && hasMore">
        <UIcon name="i-lucide-loader-circle" class="animate-spin" />
        正在加载更多
      </span>
      <span v-else-if="hasMore">
        已加载 {{ displayItems.length }} / {{ total }} 项 · 下滑或点击继续加载
        <button type="button" class="infinite-more" @click="gallery.loadMore()">立即加载</button>
      </span>
      <span v-else>已加载全部 {{ displayItems.length }} 项</span>
    </div>

    <Lightbox
      v-model:open="lightboxOpen"
      v-model:index="lightboxIndex"
      :items="items"
      :total="total"
      :start="(startPage - 1) * pageSize"
      :navigating="lightboxNavBusy"
      :delete-mode="view === 'favorite' ? 'unfavorite' : 'trash'"
      @navigate="navigateLightbox"
      @favorite="onFavoriteChanged"
      @deleted="onDeleted"
      @move="openMoveCurrent"
    />

    <SelectionBar
      :count="selection.count.value"
      :hidden="hiddenSelectedCount"
      :actions="['favorite', 'delete', 'move']"
      :busy="batchBusy"
      @favorite="onBatchAction('favorite')"
      @delete="onBatchAction('delete')"
      @move="onBatchAction('move')"
      @done="selection.exit()"
    />

    <ConfirmDialog
      :open="batchConfirmOpen"
      title="删除所选图片？"
      :message="`选中的 ${selection.count.value} 张图片会移动到删除目录，可在该目录找回。`"
      confirm-label="移动到删除目录"
      danger
      :busy="batchBusy"
      @cancel="batchConfirmOpen = false"
      @confirm="confirmBatchDelete"
    />

    <DirectoryPicker
      :open="batchMoveOpen"
      title="移动图片到文件夹"
      hint="选择已存在的文件夹，选中的图片会移动过去"
      @close="batchMoveOpen = false"
      @select="confirmBatchMove"
    />
  </div>
</template>
