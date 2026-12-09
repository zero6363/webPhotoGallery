<script setup lang="ts">
import type { PhotoItem } from '~/composables/useGallery'
import type { TimelineSpan } from '~/utils/format'
import { formatTimelineGroupLabel, timelineGroupKey, timelineGroupStart } from '~/utils/format'

useHead({ title: '文件夹图库 · 相屿' })

const gallery = useGallery()
const { imageLayout } = useImageLayout()
const { view, folder, treeMode, items, total, loading, hasMore, columns, pageSize, pageCount, search, sort, dir, listDisplay, fetchTimelineBuckets, loadTimelineWindow, timelineWindowTo } = gallery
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
const mainEl = ref<HTMLElement | null>(null)
const lightboxNavBusy = ref(false)
const resumeAt = ref<number | null>(null)
const pageInput = ref('1')
const displayMenuEl = ref<HTMLDetailsElement | null>(null)
function closeDisplayMenu(event: Event) {
  const menu = displayMenuEl.value
  if (!menu?.open) return
  if (event.target instanceof Node && menu.contains(event.target)) return
  menu.open = false
}
function closeDisplayMenuOnKey(event: KeyboardEvent) {
  if (event.key !== 'Escape') return
  const menu = displayMenuEl.value
  if (!menu?.open) return
  event.preventDefault()
  menu.open = false
  menu.querySelector<HTMLElement>('summary')?.focus()
}
function closeDisplayMenuNow() {
  if (displayMenuEl.value) displayMenuEl.value.open = false
  releaseFilterScrollLock()
}
function releaseFilterScrollLock() {
  if (import.meta.client && window.innerWidth <= 760) {
    document.body.style.overflow = ''
  }
}
function focusFirstDisplayOption(event: Event) {
  const menu = event.target as HTMLDetailsElement
  if (!menu.open) {
    releaseFilterScrollLock()
    return
  }
  if (import.meta.client && window.innerWidth <= 760) {
    document.body.style.overflow = 'hidden'
  }
  nextTick(() => menu.querySelector<HTMLElement>('.filter-panel-close')?.focus())
}
onMounted(() => {
  document.addEventListener('pointerdown', closeDisplayMenu)
  document.addEventListener('keydown', closeDisplayMenuOnKey)
})
onBeforeUnmount(() => {
  document.removeEventListener('pointerdown', closeDisplayMenu)
  document.removeEventListener('keydown', closeDisplayMenuOnKey)
})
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
let listSaveTimer: ReturnType<typeof setTimeout> | null = null
let listEnableTimer: ReturnType<typeof setTimeout> | null = null
const pagedStart = computed(() =>
  (Math.max(1, pagedPage.value) - 1) * pageSize.value
)
const displayItems = computed(() => {
  if (view.value === 'timeline') return items.value
  return items.value.slice(pagedStart.value, pagedStart.value + pageSize.value)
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
  [view.value, folder.value, search.value.trim(), sort.value, dir.value].join('|')
)

const views = [
  { value: 'all', label: '全部', icon: 'i-lucide-layout-grid' },
  { value: 'image', label: '照片', icon: 'i-lucide-image' },
  { value: 'video', label: '视频', icon: 'i-lucide-clapperboard' },
  { value: 'live', label: '实况', icon: 'i-lucide-radio' },
  { value: 'timeline', label: '时间线', icon: 'i-lucide-calendar-days' }
] as const

async function switchView(next: (typeof views)[number]['value']) {
  if (next === view.value) return
  resetTimelineCollapse()
  await gallery.setView(next)
}

function onMobileViewChange(event: Event) {
  const value = (event.target as HTMLSelectElement).value as (typeof views)[number]['value']
  void switchView(value)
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
  { value: 'taken_at', label: '按拍摄时间' },
  { value: 'name', label: '按文件名' },
  { value: 'size', label: '按文件大小' }
]

const title = computed(() => {
  if (search.value.trim()) return '搜索结果'
  if (view.value === 'timeline') return '时间线'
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
  if (view.value === 'timeline') return '按拍摄日期串起本地图片与视频'
  if (view.value === 'favorite') return '收藏的图片、视频与实况照片'
  return '本地文件夹里的图片、视频与实况照片'
})

const emptyTitle = computed(() => {
  if (search.value.trim()) return '没有匹配的媒体'
  if (view.value === 'favorite') return '还没有收藏'
  if (view.value === 'video') return '还没有视频'
  if (view.value === 'live') return '还没有实况照片'
  if (view.value === 'timeline') return '还没有时间线内容'
  if (view.value === 'image') return '还没有照片'
  if (folder.value) return '这个文件夹还没有内容'
  return '图库还是空的'
})

const emptyHint = computed(() => {
  if (search.value.trim()) return '换个关键词，或清空搜索查看全部媒体。'
  if (view.value === 'favorite') return '打开图片后点右上角爱心，就能收藏到这里。'
  if (view.value === 'video') return '扫描包含视频的目录后，视频会出现在这里。'
  if (view.value === 'live') return '扫描包含实况照片的目录后，会在这里单独归类。'
  if (view.value === 'timeline') return '扫描本地目录后，带拍摄时间或修改时间的媒体会按日期归档。'
  if (view.value === 'image') return '扫描包含图片的目录后，照片会出现在这里。'
  if (folder.value) return treeMode.value
    ? '这个文件夹及其子文件夹里还没有可显示的媒体。'
    : '这个文件夹里还没有可显示的媒体；可以勾选左侧“包含子目录”查看下级目录。'
  return '扫描一个本地目录，把图片、视频和实况照片加入图库。'
})

const showEmptyScan = computed(() => !search.value.trim() && !folder.value && total.value === 0 && !timelineWindowTo.value)
const showToolbarFilters = computed(
  () =>
    view.value === 'timeline' ||
    loading.value ||
    items.value.length > 0 ||
    total.value > 0 ||
    Boolean(search.value.trim())
)
const showEmptyAction = computed(() => showEmptyScan.value || Boolean(search.value.trim()))

function timelineItemDate(item: PhotoItem) {
  const parsed = item.taken_at ? new Date(item.taken_at) : new Date(item.mtime * 1000)
  return Number.isNaN(parsed.getTime()) ? new Date(item.mtime * 1000) : parsed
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
  view.value === 'timeline' && timelineApiTotal.value > 0 ? timelineApiTotal.value : total.value
)

async function refreshTimelineBuckets() {
  if (view.value !== 'timeline') {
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

async function loadTimelineTarget(target: number) {
  const desired = Math.max(pageSize.value, target)
  await gallery.load(true, Math.min(500, desired))
  while (items.value.length < desired && hasMore.value) {
    await gallery.load(false, Math.min(500, desired - items.value.length))
  }
}

async function loadTimelineMore() {
  if (loading.value || !hasMore.value) return
  await gallery.loadMore()
  await nextTick()
  scheduleTimelineActiveUpdate()
}

const timelineBottomSentinel = ref<HTMLElement | null>(null)
const timelineAutoLoading = ref(false)
let timelineBottomObserver: IntersectionObserver | null = null

/**
 * 时间线每次触底只补一页。加载完成后哨兵会随内容下移，
 * 用户重新滑到新的底部才会再次触发，避免停在底部连续拉取。
 */
async function autoLoadTimelinePage() {
  if (
    !import.meta.client ||
    view.value !== 'timeline' ||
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
}

function bindTimelineBottomObserver() {
  if (!import.meta.client) return
  disconnectTimelineBottomObserver()
  const root = mainEl.value
  const target = timelineBottomSentinel.value
  if (view.value !== 'timeline' || !root || !target) return

  timelineBottomObserver = new IntersectionObserver(
    (entries) => {
      if (entries.some((entry) => entry.isIntersecting)) void autoLoadTimelinePage()
    },
    { root, rootMargin: '0px 0px 160px 0px', threshold: 0 }
  )
  timelineBottomObserver.observe(target)
}

watch([view, timelineBottomSentinel], async () => {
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
  const next = new Map(collapsedTimelineGroups.value)
  try {
    if (collapsed) {
      next.delete(key)
    } else {
      let count = group.count
      try {
        const range = timelineGroupRange(group)
        count = await gallery.countTimelineRange(range.from, range.to)
      } catch {
        // 计数失败时保留当前已知数量，不影响折叠过滤
      }
      next.set(key, { key, start: group.start, label: group.label, count })
    }
    collapsedTimelineGroups.value = next
    gallery.setTimelineExclude(timelineExcludeRanges())
    // 展开时最多补一页，避免一次把整组大量照片全部拉回内存。
    const extra = Math.min(group.count, pageSize.value)
    const target = collapsed ? items.value.length + extra : items.value.length
    await loadTimelineTarget(target)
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
  if (!container || view.value !== 'timeline') {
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
  if (view.value === 'timeline') {
    await gallery.loadTimelineWindow('')
    await refreshTimelineBuckets()
  }
})


let searchTimer: ReturnType<typeof setTimeout> | null = null

watch(search, () => {
  if (searchTimer) clearTimeout(searchTimer)
  listSavingEnabled.value = false
  pageInput.value = '1'
  currentPage.value = 1
  pagedPage.value = 1
  visiblePageCount.value = 1
  suspendAutoLoad.value = false
  resumeAt.value = null
  searchTimer = setTimeout(async () => {
    if (view.value === 'timeline') {
      resetTimelineCollapse()
      timelineWindowTo.value = ''
    }
    await gallery.reload()
    if (view.value === 'timeline') await refreshTimelineBuckets()
    mainEl.value?.scrollTo({ top: 0 })
    syncResumePoint()
    primeListTracking(800)
  }, 260)
})

watch([view, timelineGroups], async () => {
  if (!import.meta.client) return
  await nextTick()
  scheduleTimelineActiveUpdate()
})

watch([view, folder, treeMode], () => {
  closeDisplayMenuNow()
  resetTimelineCollapse()
  if (view.value === 'timeline') void refreshTimelineBuckets()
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
  resetTimelineCollapse()
  pageInput.value = '1'
  currentPage.value = 1
  pagedPage.value = 1
  visiblePageCount.value = 1
  suspendAutoLoad.value = false
  listSavingEnabled.value = false
  syncResumePoint()
  primeListTracking(800)
})

watch(generation, async () => {
  pageInput.value = '1'
  currentPage.value = 1
  pagedPage.value = 1
  visiblePageCount.value = 1
  suspendAutoLoad.value = false
  await gallery.ensureConfig(true)
  if (view.value === 'timeline') {
    resetTimelineCollapse()
    timelineWindowTo.value = ''
  }
  await gallery.reload()
  if (view.value === 'timeline') await refreshTimelineBuckets()
  syncResumePoint()
  primeListTracking()
})

function openAt(index: number) {
  lightboxIndex.value = index
  lightboxOpen.value = true
  saveLastViewed(index)
  resumeAt.value = null
}

function openGridAt(index: number) {
  openAt(pagedStart.value + index)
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

function saveLastViewed(index: number) {
  if (!import.meta.client || !Number.isInteger(index) || index < 0) return
  if (view.value === 'timeline' || search.value.trim()) return
  localStorage.setItem(LIST_LAST_VIEW_PREFIX + listPositionKey.value, String(index))
}

function syncResumePoint() {
  if (view.value === 'timeline' || search.value.trim()) {
    resumeAt.value = null
    return
  }
  resumeAt.value = readLastViewed() ?? readSavedPosition()
}

function captureListPosition() {
  if (!import.meta.client || !listSavingEnabled.value) return
  if (view.value === 'timeline' || search.value.trim()) return
  const container = mainEl.value
  if (!container) return
  const cards = Array.from(
    container.querySelectorAll<HTMLElement>('.photo-grid .photo-card[data-photo-index]')
  )
  if (!cards.length) return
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
  if (best) {
    const absoluteIndex = pagedStart.value + best.index
    localStorage.setItem(LIST_POSITION_PREFIX + listPositionKey.value, String(absoluteIndex))
    currentPage.value = Math.floor(absoluteIndex / pageSize.value) + 1
  }
}

function scheduleListPositionSave() {
  if (listSaveTimer) clearTimeout(listSaveTimer)
  listSaveTimer = setTimeout(captureListPosition, 350)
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
  container.scrollTop = Math.max(0, container.scrollTop + offset)
}

async function jumpPage() {
  closeDisplayMenuNow()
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
  const targetIndex = (target - 1) * pageSize.value
  let guard = 0
  while (items.value.length < targetIndex + pageSize.value && hasMore.value && guard < 80) {
    const before = items.value.length
    await gallery.loadMore()
    await nextTick()
    guard += 1
    if (items.value.length === before) break
  }
  currentPage.value = target
  pagedPage.value = target
  visiblePageCount.value = 1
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

async function resumeList() {
  if (resumeAt.value === null) return
  const target = Math.max(0, Math.min(resumeAt.value, Math.max(total.value - 1, 0)))
  listSavingEnabled.value = false
  suspendAutoLoad.value = true
  let guard = 0
  while (items.value.length <= target && hasMore.value && guard < 80) {
    const before = items.value.length
    await gallery.loadMore()
    await nextTick()
    guard += 1
    if (items.value.length === before) break
  }
  if (!items.value.length) {
    resumeAt.value = null
    suspendAutoLoad.value = false
    return
  }
  const targetIndex = Math.min(target, items.value.length - 1)
  const targetPage = Math.floor(targetIndex / pageSize.value) + 1
  pagedPage.value = targetPage
  visiblePageCount.value = 1
  currentPage.value = targetPage
  pageInput.value = String(targetPage)
  resumeAt.value = null
  await nextTick()
  const localIndex = targetIndex - (targetPage - 1) * pageSize.value
  const card = mainEl.value?.querySelector<HTMLElement>(
    `.photo-grid .photo-card[data-photo-index="${localIndex}"]`
  )
  if (card) {
    jumpToCard(card, 'center')
    card.classList.add('is-resume-target')
    window.setTimeout(() => card.classList.remove('is-resume-target'), 1800)
  }
  window.setTimeout(() => {
    suspendAutoLoad.value = false
  }, 600)
}

async function revealPhotoCard(id: number) {
  const index = items.value.findIndex((item) => item.id === id)
  if (index < 0) return

  const findCard = () =>
    mainEl.value?.querySelector<HTMLElement>(`.photo-grid .photo-card[data-photo-id="${id}"]`) ?? null

  let card = findCard()
  if (!card && pagedPage.value !== null) {
    const targetPage = Math.floor(index / pageSize.value) + 1
    suspendAutoLoad.value = true
    pagedPage.value = targetPage
    visiblePageCount.value = 1
    currentPage.value = targetPage
    pageInput.value = String(targetPage)
    await nextTick()
    card = findCard()
    window.setTimeout(() => {
      suspendAutoLoad.value = false
    }, 600)
  }
  if (!card) return

  jumpToCard(card, 'center')
  card.classList.add('is-resume-target')
  window.setTimeout(() => card?.classList.remove('is-resume-target'), 1800)
  card.focus({ preventScroll: true })
  scheduleTimelineActiveUpdate()
}

watch(lightboxOpen, (open, wasOpen) => {
  if (open || !wasOpen) return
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

  if (delta > 0 && hasMore.value) {
    lightboxNavBusy.value = true
    try {
      await gallery.loadMore()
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
    lightboxOpen.value = false
    await gallery.refreshCurrentPage()
  }
}

async function onDeleted() {
  await gallery.refreshCurrentPage()
}

onMounted(async () => {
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
  mainEl.value?.addEventListener('scroll', scheduleListPositionSave, { passive: true })
  mainEl.value?.addEventListener('scroll', scheduleTimelineActiveUpdate, { passive: true })
  mainEl.value?.scrollTo({ top: 0 })
  try {
    await gallery.ensureConfig(true)
    await gallery.reload()
    if (view.value === 'timeline') await refreshTimelineBuckets()
    await nextTick()
    bindTimelineBottomObserver()
    syncResumePoint()
    primeListTracking(700)
    scheduleTimelineActiveUpdate()
  } catch {
    bootError.value = '无法连接本地图库服务，请确认后端已启动后刷新页面。'
  }
})

onBeforeUnmount(() => {
  if (searchTimer) clearTimeout(searchTimer)
  if (listSaveTimer) clearTimeout(listSaveTimer)
  if (listEnableTimer) clearTimeout(listEnableTimer)
  releaseFilterScrollLock()
  if (timelineActiveFrame !== null) {
    window.cancelAnimationFrame(timelineActiveFrame)
    timelineActiveFrame = null
  }
  clearTimelineNavPress()
  disconnectTimelineBottomObserver()
  mainEl.value?.removeEventListener('scroll', scheduleListPositionSave)
  mainEl.value?.removeEventListener('scroll', scheduleTimelineActiveUpdate)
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

    <div class="toolbar gallery-toolbar">
      <div class="view-tabs" role="tablist">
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

      <label class="mobile-view-select">
        <UIcon name="i-lucide-layout-grid" />
        <select :value="view" aria-label="切换图库视图" @change="onMobileViewChange">
          <option v-for="entry in views" :key="entry.value" :value="entry.value">
            {{ entry.label }} · {{ viewCount(entry.value) }}
          </option>
        </select>
      </label>

      <div v-if="showToolbarFilters" class="toolbar-right">
        <label class="search-box">
          <UIcon name="i-lucide-search" />
          <input
            v-model="search"
            type="search"
            placeholder="搜索文件名"
            aria-label="搜索文件名"
          />
          <button
            v-if="search"
            type="button"
            class="search-clear"
            aria-label="清空搜索"
            @click="search = ''"
          >
            <UIcon name="i-lucide-x" />
          </button>
        </label>

        <div v-if="view !== 'timeline'" class="sort-box toolbar-inline-filter">
          <select v-model="sort" aria-label="排序方式" @change="gallery.setSort(sort)">
            <option v-for="entry in sortItems" :key="entry.value" :value="entry.value">
              {{ entry.label }}
            </option>
          </select>
          <button type="button" class="sort-dir" :aria-label="dir === 'desc' ? '降序排列' : '升序排列'" :title="dir === 'desc' ? '降序' : '升序'" @click="gallery.toggleDir()">
            <UIcon :name="dir === 'desc' ? 'i-lucide-arrow-down-wide-narrow' : 'i-lucide-arrow-up-narrow-wide'" />
          </button>
        </div>

        <div v-if="view !== 'timeline'" class="column-control toolbar-inline-filter" :title="imageLayout === 'justified' ? '调整图片密度（实际列数随横竖比例变化）' : '调整列数'">
          <button type="button" aria-label="减少列数" :disabled="columns <= 1" @click="columns = Math.max(1, columns - 1)">
            <UIcon name="i-lucide-minus" />
          </button>
          <span>{{ columns }}</span>
          <button type="button" aria-label="增加列数" :disabled="columns >= maxColumns" @click="columns = Math.min(maxColumns, columns + 1)">
            <UIcon name="i-lucide-plus" />
          </button>
        </div>

        <span v-if="pageNotice" class="gallery-page-notice" role="status">{{ pageNotice }}</span>

        <details ref="displayMenuEl" class="display-menu gallery-display-menu toolbar-filter-menu" @toggle="focusFirstDisplayOption">
          <summary class="display-trigger toolbar-filter-trigger" title="筛选、分页与显示属性">
            <UIcon name="i-lucide-sliders-horizontal" />
            <span>筛选</span>
            <em v-if="view !== 'timeline' && pageCount > 1">{{ pagedPage }}/{{ pageCount }}</em>
          </summary>
          <div class="display-panel toolbar-filter-panel">
            <div class="filter-panel-head">
              <strong>筛选与分页</strong>
              <button type="button" class="filter-panel-close" aria-label="关闭筛选" @click="closeDisplayMenuNow">
                <UIcon name="i-lucide-x" />
              </button>
            </div>

            <div v-if="view !== 'timeline'" class="filter-panel-section filter-panel-copy">
              <span class="filter-panel-label">排序</span>
              <div class="sort-box">
                <select v-model="sort" aria-label="排序方式" @change="gallery.setSort(sort)">
                  <option v-for="entry in sortItems" :key="entry.value" :value="entry.value">
                    {{ entry.label }}
                  </option>
                </select>
                <button type="button" class="sort-dir" :aria-label="dir === 'desc' ? '降序排列' : '升序排列'" @click="gallery.toggleDir()">
                  <UIcon :name="dir === 'desc' ? 'i-lucide-arrow-down-wide-narrow' : 'i-lucide-arrow-up-narrow-wide'" />
                </button>
              </div>
            </div>

            <div v-if="view !== 'timeline'" class="filter-panel-section filter-panel-copy">
              <span class="filter-panel-label">列数</span>
              <div class="column-control" title="调整列数">
                <button type="button" aria-label="减少列数" :disabled="columns <= 1" @click="columns = Math.max(1, columns - 1)">
                  <UIcon name="i-lucide-minus" />
                </button>
                <span>{{ columns }}</span>
                <button type="button" aria-label="增加列数" :disabled="columns >= maxColumns" @click="columns = Math.min(maxColumns, columns + 1)">
                  <UIcon name="i-lucide-plus" />
                </button>
              </div>
            </div>

            <div v-if="view !== 'timeline' && pageCount > 1" class="filter-panel-section">
              <span class="filter-panel-label">分页</span>
              <div class="filter-page-row">
                <button type="button" class="gallery-page-step" :disabled="pagedPage <= 1" aria-label="上一页" @click="goToPage(pagedPage - 1)">
                  <UIcon name="i-lucide-chevron-left" />
                </button>
                <span>第 <b>{{ pagedPage }}</b> / {{ pageCount }} 页</span>
                <button type="button" class="gallery-page-step" :disabled="pagedPage >= pageCount" aria-label="下一页" @click="goToPage(pagedPage + 1)">
                  <UIcon name="i-lucide-chevron-right" />
                </button>
              </div>
              <label class="archive-page-jump gallery-page-jump filter-page-jump">
                <span>跳至</span>
                <input
                  v-model="pageInput"
                  type="text"
                  inputmode="numeric"
                  :max="pageCount"
                  aria-label="跳转到页码"
                  @keyup.enter="jumpPage"
                />
                <span>页</span>
                <button type="button" @click="jumpPage">跳转</button>
              </label>
            </div>

            <div class="filter-panel-section">
              <span class="filter-panel-label">显示属性</span>
              <label class="filter-check-row"><input v-model="listDisplay.name" type="checkbox" @change="gallery.markDisplayTouched()" /> 文件名</label>
              <label class="filter-check-row"><input v-model="listDisplay.size" type="checkbox" @change="gallery.markDisplayTouched()" /> 文件大小</label>
              <label class="filter-check-row"><input v-model="listDisplay.dimensions" type="checkbox" @change="gallery.markDisplayTouched()" /> 图片尺寸</label>
              <p>默认沿用设置页的图库属性</p>
            </div>

            <button type="button" class="filter-panel-done" @click="closeDisplayMenuNow">完成</button>
          </div>
        </details>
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
      v-if="resumeAt !== null && resumeAt > 0 && view !== 'timeline' && !search.trim() && total > 0"
      type="button"
      class="reader-resume gallery-resume"
      @click="resumeList"
    >
      <UIcon name="i-lucide-history" />
      <span>上次看到第 {{ Math.min(resumeAt + 1, total) }} 张</span>
      <b>继续查看</b>
    </button>

    <template v-if="view === 'timeline'">
      <div class="timeline-settings">
        <span class="timeline-settings-title">时间线设置</span>
        <label class="timeline-setting">
          <span>跨度</span>
          <select v-model="timelineSpan" aria-label="时间线跨度">
            <option v-for="option in timelineSpanOptions" :key="option.value" :value="option.value">
              {{ option.label }}
            </option>
          </select>
        </label>
        <label v-if="timelineSpan === 'day'" class="timeline-setting timeline-hour-setting">
          <ToggleSwitch v-model="timelineHourDetail" label="当天按小时分隔" />
          <span>当天按小时分隔</span>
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

    <div v-if="view === 'timeline' && (timelineGroups.length || timelineWindowTo)" class="infinite-foot timeline-foot" aria-live="polite">
      <span v-if="loading && hasMore">
        <UIcon name="i-lucide-loader-circle" class="animate-spin" />
        正在加载更早内容
      </span>
      <span v-else-if="hasMore">
        继续下滑，自动加载更早内容 · 已加载 {{ items.length }} / {{ timelineDisplayTotal }} 项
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
      v-if="view === 'timeline'"
      ref="timelineBottomSentinel"
      class="timeline-scroll-sentinel"
      aria-hidden="true"
    />

    <nav
      v-if="view === 'timeline' && timelineGroups.length > 1 && !lightboxOpen"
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
      v-if="view !== 'timeline'"
      :items="displayItems"
      :loading="loading"
      :columns="columns"
      :empty-title="emptyTitle"
      :empty-hint="emptyHint"
      :empty-action="showEmptyAction"
      @open="openGridAt"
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

    <div v-if="view !== 'timeline' && displayItems.length && pageCount > 1" class="gallery-page-foot" aria-live="polite">
      <button type="button" :disabled="pagedPage <= 1" @click="goToPage(pagedPage - 1)">上一页</button>
      <span>第 {{ pagedPage }} / {{ pageCount }} 页 · 本页 {{ displayItems.length }} 项 · 共 {{ total }} 项</span>
      <button type="button" :disabled="pagedPage >= pageCount" @click="goToPage(pagedPage + 1)">下一页</button>
    </div>

    <Lightbox
      v-model:open="lightboxOpen"
      v-model:index="lightboxIndex"
      :items="items"
      :total="total"
      :start="0"
      :navigating="lightboxNavBusy"
      :delete-mode="view === 'favorite' ? 'unfavorite' : 'trash'"
      @navigate="navigateLightbox"
      @favorite="onFavoriteChanged"
      @deleted="onDeleted"
    />
  </div>
</template>
