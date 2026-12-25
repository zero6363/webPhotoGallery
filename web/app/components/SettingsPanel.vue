<script setup lang="ts">
import { onBeforeRouteLeave } from 'vue-router'

function breakPath(path: string) {
  return path.replace(/([\\/])/g, '$1\u200B')
}

function pathKey(path: string) {
  return path.trim().replace(/\\/g, '/').replace(/\/+$/, '').toLowerCase()
}

function effectiveRootOptions(data: Settings): ScanRootOption[] {
  const saved = new Map((data.scan_root_options ?? []).map(option => [pathKey(option.path), option]))
  return data.scan_roots.map((path) => {
    const option = saved.get(pathKey(path))
    return {
      path,
      photos: option?.photos ?? data.scan_photos,
      archives: option?.archives ?? data.scan_archives,
      auto: normalizeAutoRule(option?.auto)
    }
  })
}

const WEEKDAY_LABELS = ['', '周一', '周二', '周三', '周四', '周五', '周六', '周日']

function weekdayLabel(day: number) {
  return WEEKDAY_LABELS[day] || String(day)
}

function normalizeAutoRule(rule?: Partial<AutoScanRule>): AutoScanRule {
  const schedules: AutoScanSchedule[] = []
  const seen = new Set<string>()
  const add = (kind: string, day: number, time: string) => {
    const t = String(time || '').trim()
    if (!/^\d{2}:\d{2}$/.test(t)) return
    let d = 0
    if (kind === 'weekly') {
      d = Number(day)
      if (!Number.isInteger(d) || d < 1 || d > 7) return
    } else if (kind === 'monthly') {
      d = Number(day)
      if (!Number.isInteger(d) || d < 1 || d > 31) return
    } else if (kind !== 'daily') {
      return
    }
    const key = `${kind}|${d}|${t}`
    if (seen.has(key)) return
    seen.add(key)
    schedules.push({ kind: kind as AutoScanSchedule['kind'], day: d, time: t })
  }
  for (const item of rule?.schedules ?? []) add(item.kind, item.day, item.time)
  // 兼容旧配置：daily_times 迁移为每天的定时规则。
  for (const time of rule?.daily_times ?? []) add('daily', 0, time)
  schedules.sort((a, b) =>
    a.kind.localeCompare(b.kind) || a.day - b.day || a.time.localeCompare(b.time)
  )
  return {
    interval_minutes: Math.max(0, Math.min(10080, Number(rule?.interval_minutes) || 0)),
    interval_days: Math.max(0, Math.min(365, Number(rule?.interval_days) || 0)),
    schedules: schedules.slice(0, 16),
    daily_times: [],
    watch: rule?.watch === true
  }
}

const props = withDefaults(defineProps<{ mode?: 'common' | 'desktop' }>(), { mode: 'common' })
const isDesktopMode = computed(() => props.mode === 'desktop')
const openingGallery = ref(false)
const scan = useScan()

function normalizedScanPath(path: string) {
  return path.replace(/\\/g, '/').replace(/\/+$/, '').toLowerCase()
}

function rootScanBusy(path: string) {
  if (
    !scan.status.value.running &&
    scan.status.value.queued === 0 &&
    scan.status.value.phase !== 'queued'
  ) return false
  const target = normalizedScanPath(path)
  if (normalizedScanPath(scan.status.value.scope || '') === target) return true
  return scan.status.value.queue.some((item) => normalizedScanPath(item.label) === target)
}

async function rescanRoot(path: string) {
  if (rootScanBusy(path)) return
  await scan.start(path)
}

interface Settings {
  host: string
  port: number
  scan_roots: string[]
  scan_root_options?: ScanRootOption[]
  scan_photos: boolean
  scan_archives: boolean
  page_size: number
  sort_key: string
  sort_dir: string
  gallery_image_mode: string
  image_layout: string
  grid_gap: number
  grid_radius: number
  slideshow_interval_ms: number
  slideshow_animation: string
  thumb_size: number
  preview_size: number
  thumb_quality: number
  detail_show_original: boolean
  scan_threads: number
  thumb_cache_dir: string
  zip_cache_dir: string
  trash_dir: string
  favorite_dir: string
  ffmpeg_path: string
  ffmpeg_version: string | null
  has_ffmpeg: boolean
  password_required: boolean
  autostart: boolean
  close_to_tray: boolean
  start_minimized: boolean
  update_check: string
  show_file_name: boolean
  show_file_size: boolean
  show_dimensions: boolean
  show_taken_at: boolean
  show_folder: boolean
  lightbox_show_file_name: boolean
  lightbox_show_file_size: boolean
  lightbox_show_dimensions: boolean
  lightbox_show_taken_at: boolean
  lightbox_show_created_at: boolean
  lightbox_show_folder: boolean
  scan_time_policy: ScanTimePolicy
  scan_disk_threshold: number
  watch_quiet_secs: number
  min_media_size_kb: number
  version: string
}

interface ScanRootOption {
  path: string
  photos: boolean
  archives: boolean
  auto: AutoScanRule
}

interface AutoScanSchedule {
  kind: 'daily' | 'weekly' | 'monthly'
  day: number
  time: string
}

interface AutoScanRule {
  interval_minutes: number
  interval_days: number
  schedules: AutoScanSchedule[]
  daily_times: string[]
  watch: boolean
}

interface ScanTimePolicy {
  enabled: boolean
  allow: string[]
  deny: string[]
}

interface FfmpegResult {
  ok: boolean
  message: string
  path: string
  version: string | null
}

interface ServerInfo {
  running: boolean
  host: string
  port: number
  local_url: string
  lan_url: string | null
  access_url: string
  fallback_used?: boolean
  bound_hosts?: string[]
  password_required: boolean
  version: string
}

interface UpdateInfo {
  current: string
  latest: string
  has_update: boolean
  release_name: string
  release_url: string
  published_at: string | null
  notes: string
  asset_name: string | null
  asset_size: number | null
  download_url: string | null
  can_self_update: boolean
  reason: string | null
  busy_reason: string | null
}

interface UpdateProgress {
  active: boolean
  stage: string
  downloaded: number
  total: number
  message: string
}

type PickerTarget = 'newRoot' | 'favorite' | 'trash' | 'thumb' | 'zip' | 'replace'

const api = useApi()
const gallery = useGallery()
const scanBusy = computed(
  () =>
    scan.status.value.running ||
    scan.status.value.queued > 0 ||
    scan.status.value.phase === 'queued' ||
    scan.status.value.phase === 'cancelling'
)
const scanActive = computed(
  () =>
    scan.status.value.running ||
    scan.status.value.queued > 0 ||
    scan.status.value.phase === 'queued' ||
    scan.status.value.phase === 'cancelling'
)
const scanCancelling = computed(() => scan.status.value.phase === 'cancelling')
const scanPercent = computed(() => {
  const current = scan.status.value
  if (current.phase === 'queued') return 0
  if (!current.total) {
    if (current.phase === 'done') return 100
    return current.running || current.phase === 'cancelling' ? 4 : 0
  }
  return Math.min(100, Math.round((current.done / current.total) * 100))
})
const scanPercentText = computed(() => {
  const current = scan.status.value
  if (current.phase === 'cancelled' && !current.running) return `上一轮 ${scanPercent.value}%`
  return `${scanPercent.value}%`
})
const scanMessageText = computed(() => {
  const current = scan.status.value
  if (!current.running && (current.phase === 'queued' || current.queued > 0)) {
    return '新一轮已排队；轮到时从 0 计算本轮进度。'
  }
  if (current.phase === 'cancelled') {
    return '上一轮结果已保留；未处理文件与失效清理没有执行。'
  }
  return current.message || '开始扫描后，这里会显示当前阶段、处理数量和终止入口。'
})
const scanPhaseLabel = computed(() => {
  const current = scan.status.value
  if (current.phase === 'cancelling') return '正在终止扫描'
  if (current.running) {
    if (current.phase === 'collect') return '正在收集文件'
    if (current.phase === 'process') return '正在建立索引与缩略图'
    if (current.phase === 'cleanup') return '正在清理失效索引'
    return '正在扫描'
  }
  if (current.phase === 'queued' || current.queued > 0) {
    return current.cancelled ? '新一轮已排队' : '扫描排队中'
  }
  if (current.phase === 'cancelled') return '上一轮扫描已终止'
  if (current.phase === 'done') return '上次扫描完成'
  if (current.phase === 'error') return '扫描失败'
  return '当前没有扫描任务'
})
const scanScopeLabel = computed(() => scan.status.value.scope || '整个图库')
const scanStartedLabel = computed(() => formatDateTime(scan.status.value.started_at))
const scanFinishedLabel = computed(() => formatDateTime(scan.status.value.finished_at))
const scanStatus = scan.status
const scanSection = ref<HTMLElement | null>(null)
let scanScrollRoot: HTMLElement | null = null
let scanLastCheckAt = 0
let scanDetailVisible = false
let scanDetailOwned = false

function syncScanDetail() {
  const shouldSubscribe = scanDetailVisible && Boolean(scanSection.value)
  if (shouldSubscribe === scanDetailOwned) return
  scanDetailOwned = shouldSubscribe
  if (shouldSubscribe) {
    scan.acquireDetail('settings-scan')
  } else {
    scan.releaseDetail('settings-scan')
  }
}

function checkScanVisibility() {
  if (!import.meta.client) return
  const el = scanSection.value
  if (!el) return
  const now = Date.now()
  if (now - scanLastCheckAt < 80) return
  scanLastCheckAt = now
  const rect = el.getBoundingClientRect()
  const margin = 160
  scanDetailVisible = rect.bottom >= -margin && rect.top <= window.innerHeight + margin
  syncScanDetail()
}

function bindScanVisibility() {
  if (!import.meta.client || !scanSection.value) return
  unbindScanVisibility()
  scanScrollRoot = document.querySelector<HTMLElement>('.main-panel')
  scanScrollRoot?.addEventListener('scroll', checkScanVisibility, { passive: true })
  window.addEventListener('scroll', checkScanVisibility, { passive: true })
  window.addEventListener('resize', checkScanVisibility, { passive: true })
  checkScanVisibility()
}

function unbindScanVisibility() {
  if (!import.meta.client) return
  scanScrollRoot?.removeEventListener('scroll', checkScanVisibility)
  window.removeEventListener('scroll', checkScanVisibility)
  window.removeEventListener('resize', checkScanVisibility)
  scanScrollRoot = null
  scanLastCheckAt = 0
}

watch(
  scanSection,
  (el) => {
    if (!el) {
      unbindScanVisibility()
      scanDetailVisible = false
      scanDetailOwned = false
      scan.releaseDetail('settings-scan')
      return
    }
    bindScanVisibility()
  },
  { flush: 'post' }
)

watch(scanActive, (active) => {
  if (active && scanDetailVisible) scan.acquireDetail('settings-scan')
})
const scanCancelConfirmOpen = ref(false)
const scanCancelBusy = ref(false)
function requestScanCancel() {
  if (!scanActive.value || scanCancelling.value) return
  scanCancelConfirmOpen.value = true
}
async function confirmScanCancel() {
  if (!scanActive.value) {
    scanCancelConfirmOpen.value = false
    return
  }
  scanCancelBusy.value = true
  error.value = ''
  try {
    await scan.cancel()
    scanCancelConfirmOpen.value = false
    message.value = '已请求终止扫描，已完成进度会保留'
  } catch (e: any) {
    error.value = e?.data?.message || e?.message || '终止扫描失败'
  } finally {
    scanCancelBusy.value = false
  }
}
watch(scanActive, (active) => {
  if (!active) scanCancelConfirmOpen.value = false
})
const settings = ref<Settings | null>(null)
const loading = ref(true)

watch(loading, async (value) => {
  if (value) return
  await nextTick()
  if (!scanSection.value) {
    scanSection.value = document.querySelector<HTMLElement>('#settings-scan')
  }
  bindScanVisibility()
})
const saving = ref(false)
const refreshing = ref(false)
const refreshConfirmOpen = ref(false)
const message = ref('')
const error = ref('')
const newRoot = ref('')
const invalidRoots = ref<{ path: string; reason: string }[]>([])
const invalidRootKeys = computed(() => new Set(invalidRoots.value.map((item) => pathKey(item.path))))
function rootUnreachable(path: string) {
  return invalidRootKeys.value.has(pathKey(path))
}
const newPassword = ref('')
const passwordEnabled = ref(false)
const clearPassword = ref(false)
const passwordStateLabel = computed(() => {
  if (settings.value?.password_required) return passwordEnabled.value ? '已设置' : '已设置 · 待清除'
  return passwordEnabled.value ? '待设置' : '未设置'
})
const passwordStatePending = computed(
  () =>
    (!!settings.value?.password_required && !passwordEnabled.value) ||
    (!settings.value?.password_required && passwordEnabled.value)
)
interface DbInfo {
  file_bytes: number
  file_mb: number
  free_bytes: number
  free_mb: number
  page_size: number
  page_count: number
  freelist_count: number
  media_count: number
  known?: boolean
  measured_at?: string | null
}
interface CacheInfo {
  thumb_bytes: number
  thumb_mb: number
  image_bytes: number
  image_mb: number
  archive_bytes: number
  archive_mb: number
  known: boolean
  measured_at: string | null
  db: DbInfo | null
}

const testing = ref(false)
const ffmpegResult = ref<FfmpegResult | null>(null)
const cache = ref<CacheInfo>({
  thumb_bytes: 0,
  thumb_mb: 0,
  image_bytes: 0,
  image_mb: 0,
  archive_bytes: 0,
  archive_mb: 0,
  known: false,
  measured_at: null,
  db: null
})
// 点击清理时才统计，确认弹窗展示预计释放空间。
const measuringImages = ref(false)
const measuringArchive = ref(false)
const measuringOrphans = ref(false)
const measuringDb = ref(false)
const optimizingDb = ref(false)
const confirmOptimizeDbOpen = ref(false)
const migratingPaths = ref(false)
const confirmNormalizePathsOpen = ref(false)
const normalizePathsResult = ref<{ kind: 'success' | 'error'; message: string } | null>(null)
const normalizePathsFeedback = ref<{ kind: 'success' | 'error'; message: string } | null>(null)
const imageMeasureMb = ref(0)
const archiveMeasureMb = ref(0)
const orphanMeasure = ref({ total_mb: 0, thumb_mb: 0, archive_mb: 0, media: 0, archives: 0 })
const server = ref<ServerInfo | null>(null)
const serverLoading = ref(true)
const serverError = ref(false)
const updateInfo = ref<UpdateInfo | null>(null)
const updateProgress = ref<UpdateProgress | null>(null)
const updateChecking = ref(false)
const updateApplying = ref(false)
const updateError = ref('')
const updateMessage = ref('')
const updateRestarting = ref(false)
const updateConfirmOpen = ref(false)
let updateProgressTimer: ReturnType<typeof setInterval> | null = null
const restartClientBusy = ref(false)
const restartConfirmOpen = ref(false)
const restartClientNotice = ref('')
const restartConfirmMessage = computed(() => {
  const parts = ['客户端会退出并重新启动，浏览器中的图库会短暂断开。']
  if (isDirty.value) parts.push('当前未保存的修改会先保存。')
  if (scanBusy.value) parts.push('正在扫描，重启会中断当前扫描。')
  return parts.join(' ')
})
const UPDATE_CHECK_AT_KEY = 'gallery.update_checked_at'
const UPDATE_CHECK_SESSION_KEY = 'gallery.update_checked_session'
const UPDATE_CHECK_POLL_MS = 30 * 60 * 1000
let autoCheckTimer: ReturnType<typeof setInterval> | null = null
let autoScanTimer: ReturnType<typeof setInterval> | null = null
const browserAddress = computed(() => {
  if (server.value?.lan_url) return server.value.lan_url
  if (server.value?.local_url) return server.value.local_url
  if (settings.value?.port) return `http://127.0.0.1:${settings.value.port}`
  return ''
})
const clearingImages = ref(false)
const confirmImageCacheOpen = ref(false)
const clearingArchive = ref(false)
const confirmArchiveCacheOpen = ref(false)
const clearingOrphans = ref(false)
const confirmOrphanCacheOpen = ref(false)
const copyState = ref('')
let copyTimer: ReturnType<typeof setTimeout> | null = null
const savedSnapshot = ref('')
const pickerOpen = ref(false)
const pickerTarget = ref<PickerTarget>('newRoot')
const replaceIndex = ref(-1)

const tocEl = ref<HTMLElement | null>(null)
const pageEl = ref<HTMLElement | null>(null)
const railEl = ref<HTMLElement | null>(null)
const tocActive = ref('settings-scan')

type SettingsScope = 'common' | 'client'
type SettingsScopeFilter = 'all' | 'common' | 'client'

// 章节作用域：common=浏览器与客户端都可用的通用设置；client=仅桌面客户端。
// 以后把某个设置整体移到客户端时，改这里的 scope 即可；单项移动可用 client-only-setting。
const SECTION_SCOPES: Record<string, SettingsScope> = {
  'settings-scan': 'common',
  'settings-library': 'common',
  'settings-video': 'client',
  'settings-network': 'common',
  'settings-desktop': 'client',
  'settings-storage': 'common',
  'settings-migrate': 'client',
  'settings-about': 'common'
}

const scopeFilter = ref<SettingsScopeFilter>('all')
const scopeOptions = [
  { value: 'all' as const, label: '全部' },
  { value: 'common' as const, label: '通用' },
  { value: 'client' as const, label: '客户端' }
]

function scopeOf(id: string): SettingsScope {
  return SECTION_SCOPES[id] ?? 'common'
}

function sectionVisible(scope: SettingsScope) {
  if (!isDesktopMode.value) return scope !== 'client'
  return scopeFilter.value === 'all' || scope === scopeFilter.value
}

const allTocItems = computed(() => {
  const items: Array<{ id: string, label: string, short: string }> = [
    { id: 'settings-scan', label: '图库与扫描', short: '扫描' },
    { id: 'settings-library', label: '列表与图片', short: '列表' },
    { id: 'settings-network', label: '访问与网络', short: '网络' },
    { id: 'settings-storage', label: '存储与缓存', short: '存储' }
  ]
  if (isDesktopMode.value) {
    items.push({ id: 'settings-video', label: '视频与 ffmpeg', short: '视频' })
    items.push({ id: 'settings-desktop', label: '桌面体验', short: '桌面' })
    items.push({ id: 'settings-migrate', label: '导入旧数据', short: '导入' })
  }
  items.push({ id: 'settings-about', label: '版本与关于', short: '关于' })
  return items.map(item => ({ ...item, scope: scopeOf(item.id) }))
})

const tocItems = computed(() => allTocItems.value.filter(item => sectionVisible(item.scope)))

let scrollRoot: HTMLElement | null = null
let tocUsesWindow = false
let tocFrame = 0
let tocLockUntil = 0
let tocClickTarget = ''
let tocClickStartedAt = 0
let tocClickTimer: ReturnType<typeof setTimeout> | null = null

function tocScrollMetrics() {
  if (scrollRoot) {
    return {
      top: scrollRoot.getBoundingClientRect().top,
      scrollTop: scrollRoot.scrollTop,
      clientHeight: scrollRoot.clientHeight,
      scrollHeight: scrollRoot.scrollHeight
    }
  }
  const doc = document.documentElement
  return {
    top: 0,
    scrollTop: window.scrollY || doc.scrollTop || 0,
    clientHeight: window.innerHeight,
    scrollHeight: Math.max(doc.scrollHeight, document.body.scrollHeight)
  }
}

function tocActivationLine(rootTop: number) {
  if (!import.meta.client) return rootTop + 84

  // 窄屏下目录会变成吸顶横条；桌面客户端还会把“设置范围”一起吸顶。
  // 激活线必须贴在这块遮挡物下方，否则点击后仍会高亮上一章。
  if (window.innerWidth < 1024) {
    const rail = document.querySelector<HTMLElement>('.settings-rail')
    if (rail && getComputedStyle(rail).position === 'sticky') {
      const rect = rail.getBoundingClientRect()
      if (rect.height > 0 && rect.width > 0) return rect.bottom + 20
    }

    const wrap = document.querySelector<HTMLElement>('.settings-toc-wrap')
    if (wrap && getComputedStyle(wrap).position === 'sticky') {
      const rect = wrap.getBoundingClientRect()
      if (rect.height > 0) return rect.bottom + 20
    }
  }

  // 宽屏目录在左侧独立栏，不覆盖正文；章节标题的 scroll-margin 是 78px。
  return rootTop + 84
}

function updateTocActive() {
  if (!import.meta.client) return
  if (Date.now() < tocLockUntil) return
  const ids = tocItems.value.map((item) => item.id)
  const metrics = tocScrollMetrics()
  const activationLine = tocActivationLine(metrics.top)
  let current = ids[0]

  for (const id of ids) {
    const section = document.getElementById(id)
    if (!section || section.getClientRects().length === 0) continue
    if (section.getBoundingClientRect().top <= activationLine) current = id
  }

  if (metrics.scrollTop + metrics.clientHeight >= metrics.scrollHeight - 6) {
    const last = [...ids].reverse().find((id) => document.getElementById(id))
    if (last) current = last
  }

  tocActive.value = current
}

function scheduleTocUpdate() {
  if (tocFrame) return
  tocFrame = window.requestAnimationFrame(() => {
    tocFrame = 0
    updateTocActive()
  })
}

function releaseTocLock() {
  if (!import.meta.client) return
  if (tocClickTimer) {
    clearTimeout(tocClickTimer)
    tocClickTimer = null
  }
  tocClickTarget = ''
  tocLockUntil = 0
  scheduleTocUpdate()
}

function onTocScrollEnd() {
  // 平滑滚动真正结束后再交给位置计算，避免长页面在锁定到期时短暂跳回上一章。
  if (tocClickTarget) releaseTocLock()
}

function onTocUserScrollIntent() {
  if (!tocClickTarget) return
  if (Date.now() - tocClickStartedAt < 180) return
  releaseTocLock()
}

function bindTocScroll() {
  if (!import.meta.client) return
  const root = document.querySelector<HTMLElement>('.main-panel')
  const nextUsesWindow = !root

  if (root !== scrollRoot || nextUsesWindow !== tocUsesWindow) {
    scrollRoot?.removeEventListener('scroll', scheduleTocUpdate)
    scrollRoot?.removeEventListener('scrollend', onTocScrollEnd)
    window.removeEventListener('scroll', scheduleTocUpdate)
    window.removeEventListener('scrollend', onTocScrollEnd)
    scrollRoot = root
    tocUsesWindow = nextUsesWindow
    if (scrollRoot) scrollRoot.addEventListener('scroll', scheduleTocUpdate, { passive: true })
    else window.addEventListener('scroll', scheduleTocUpdate, { passive: true })
  }

  window.removeEventListener('resize', scheduleTocUpdate)
  window.addEventListener('resize', scheduleTocUpdate, { passive: true })

  scrollRoot?.removeEventListener('scrollend', onTocScrollEnd)
  window.removeEventListener('scrollend', onTocScrollEnd)
  window.removeEventListener('wheel', onTocUserScrollIntent)
  window.removeEventListener('touchstart', onTocUserScrollIntent)
  if (scrollRoot) scrollRoot.addEventListener('scrollend', onTocScrollEnd, { passive: true })
  window.addEventListener('scrollend', onTocScrollEnd, { passive: true })
  window.addEventListener('wheel', onTocUserScrollIntent, { passive: true })
  window.addEventListener('touchstart', onTocUserScrollIntent, { passive: true })
  updateTocActive()
}

function unbindTocScroll() {
  if (!import.meta.client) return
  scrollRoot?.removeEventListener('scroll', scheduleTocUpdate)
  scrollRoot?.removeEventListener('scrollend', onTocScrollEnd)
  window.removeEventListener('scroll', scheduleTocUpdate)
  window.removeEventListener('scrollend', onTocScrollEnd)
  window.removeEventListener('wheel', onTocUserScrollIntent)
  window.removeEventListener('touchstart', onTocUserScrollIntent)
  window.removeEventListener('resize', scheduleTocUpdate)
  tocClickTarget = ''
  tocLockUntil = 0
  if (tocClickTimer) {
    clearTimeout(tocClickTimer)
    tocClickTimer = null
  }
  scrollRoot = null
  tocUsesWindow = false
  if (tocFrame) {
    window.cancelAnimationFrame(tocFrame)
    tocFrame = 0
  }
}

let railObserver: ResizeObserver | null = null
let railHeightFrame = 0

function applyRailHeight() {
  if (!import.meta.client || !pageEl.value || !railEl.value) return
  pageEl.value.style.setProperty('--settings-rail-height', `${Math.ceil(railEl.value.getBoundingClientRect().height)}px`)
}

function syncRailHeight() {
  if (!import.meta.client || !pageEl.value || !railEl.value) return
  if (railHeightFrame) window.cancelAnimationFrame(railHeightFrame)
  railHeightFrame = window.requestAnimationFrame(() => {
    railHeightFrame = 0
    applyRailHeight()
  })
}

function bindRailResize() {
  if (!import.meta.client) return
  railObserver?.disconnect()
  if (!railEl.value) return
  railObserver = new ResizeObserver(syncRailHeight)
  railObserver.observe(railEl.value)
  syncRailHeight()
}

function unbindRailResize() {
  if (!import.meta.client) return
  railObserver?.disconnect()
  railObserver = null
  if (railHeightFrame) {
    window.cancelAnimationFrame(railHeightFrame)
    railHeightFrame = 0
  }
}

const collapsedSections = ref<Set<string>>(new Set())

function settingsMobile() {
  return import.meta.client && window.innerWidth <= 720
}

function isSectionCollapsed(id: string) {
  return collapsedSections.value.has(id)
}

function setSectionCollapsed(id: string, collapsed: boolean) {
  const next = new Set(collapsedSections.value)
  if (collapsed) next.add(id)
  else next.delete(id)
  collapsedSections.value = next
}

function toggleMobileSection(id: string) {
  if (!settingsMobile()) return
  setSectionCollapsed(id, !isSectionCollapsed(id))
}

function sectionClass(id: string) {
  return {
    'is-mobile-collapsed': isSectionCollapsed(id),
    'is-scope-hidden': !sectionVisible(scopeOf(id))
  }
}

function setScopeFilter(value: SettingsScopeFilter) {
  scopeFilter.value = value
  nextTick(() => {
    // 筛掉章节后导航可能从两行缩成一行，先同步固定导轨高度，
    // 再滚到第一节，避免使用缩小前的 scroll-margin 留下多余空白。
    applyRailHeight()
    const first = tocItems.value[0]
    if (first) selectToc(first.id)
    else scheduleTocUpdate()
  })
}

function sectionIdFromHead(target: EventTarget | null) {
  if (!settingsMobile() || !(target instanceof Element)) return ''
  const head = target.closest('.settings-section-head')
  if (!head) return ''
  return head.closest<HTMLElement>('.settings-section')?.id || ''
}

function onSettingsContentClick(event: MouseEvent) {
  const id = sectionIdFromHead(event.target)
  if (id) toggleMobileSection(id)
}

function onSettingsContentKeydown(event: KeyboardEvent) {
  const id = sectionIdFromHead(event.target)
  if (id) toggleMobileSection(id)
}

function selectToc(id: string) {
  tocActive.value = id
  tocClickTarget = id
  tocClickStartedAt = Date.now()
  tocLockUntil = tocClickStartedAt + 2400
  if (tocClickTimer) clearTimeout(tocClickTimer)
  if (settingsMobile()) setSectionCollapsed(id, false)
  nextTick(() => {
    const section = document.getElementById(id)
    section?.scrollIntoView({ behavior: 'smooth', block: 'start' })
  })
  if (import.meta.client) {
    history.replaceState(null, '', `#${id}`)
  }
  tocClickTimer = window.setTimeout(() => {
    tocClickTimer = null
    releaseTocLock()
  }, 2420)
}

watch(tocActive, (id) => {
  if (!import.meta.client || window.innerWidth > 720 || !tocEl.value) return
  const link = tocEl.value.querySelector<HTMLElement>(`a[href="#${id}"]`)
  if (!link) return
  const left = link.offsetLeft - (tocEl.value.clientWidth - link.offsetWidth) / 2
  tocEl.value.scrollTo({ left, behavior: 'smooth' })
})

function formSnapshot() {
  return JSON.stringify({
    ...form,
    passwordEnabled: passwordEnabled.value,
    newPassword: newPassword.value,
    clearPassword: clearPassword.value,
    allowWindows: allowWindows.value,
    denyWindows: denyWindows.value
  })
}

const isDirty = computed(() => Boolean(savedSnapshot.value) && formSnapshot() !== savedSnapshot.value)

function markSaved() {
  savedSnapshot.value = formSnapshot()
}

function beforeUnload(event: BeforeUnloadEvent) {
  if (!isDirty.value) return
  event.preventDefault()
  event.returnValue = ''
}

const router = useRouter()
const leaveConfirmOpen = ref(false)
const pendingPath = ref('')
let bypassLeaveGuard = false

onBeforeRouteLeave((to) => {
  if (bypassLeaveGuard || !isDirty.value) return true
  pendingPath.value = to.fullPath
  leaveConfirmOpen.value = true
  return false
})

async function confirmLeave() {
  leaveConfirmOpen.value = false
  const target = pendingPath.value || '/'
  pendingPath.value = ''
  bypassLeaveGuard = true
  try {
    await router.push(target)
  } finally {
    bypassLeaveGuard = false
  }
}

function cancelLeave() {
  leaveConfirmOpen.value = false
  pendingPath.value = ''
}

const pickerInitialPath = computed(() => {
  const raw =
    pickerTarget.value === 'replace' && replaceIndex.value >= 0
      ? form.scan_root_options[replaceIndex.value]?.path || ''
      : pickerTarget.value === 'newRoot'
        ? form.scan_root_options[0]?.path || ''
        : pickerTarget.value === 'favorite'
          ? form.favorite_dir
          : pickerTarget.value === 'trash'
            ? form.trash_dir
            : pickerTarget.value === 'thumb'
              ? form.thumb_cache_dir
              : pickerTarget.value === 'zip'
                ? form.zip_cache_dir
                : ''
  const trimmed = raw.trim()
  if (/^[A-Za-z]:[\\/]/.test(trimmed) || trimmed.startsWith('\\\\')) return trimmed
  return form.scan_root_options[0]?.path || ''
})

async function openGallery() {
  openingGallery.value = true
  try {
    await api('/api/app/open-browser', { method: 'POST' })
  } catch {
    error.value = '无法打开浏览器，请从托盘菜单选择「打开图库」。'
  } finally {
    openingGallery.value = false
  }
}

const form = reactive({
  host: '0.0.0.0',
  port: 55000,
  scan_root_options: [] as ScanRootOption[],
  scan_photos: true,
  scan_archives: true,
  page_size: 60,
  sort_key: 'mtime',
  sort_dir: 'desc',
  gallery_image_mode: 'thumb',
  image_layout: 'justified',
  grid_gap: 8,
  grid_radius: 3,
  slideshow_interval_ms: 3000,
  slideshow_animation: 'fade',
  thumb_size: 1024,
  preview_size: 1600,
  thumb_quality: 85,
  detail_show_original: true,
  scan_threads: 1,
  thumb_cache_dir: 'cache/thumbs',
  zip_cache_dir: 'cache/archives',
  trash_dir: 'trash',
  favorite_dir: '收藏',
  ffmpeg_path: '',
  autostart: false,
  close_to_tray: true,
  start_minimized: false,
  update_check: 'daily',
  show_file_name: true,
  show_file_size: true,
  show_dimensions: true,
  show_taken_at: true,
  show_folder: true,
  lightbox_show_file_name: true,
  lightbox_show_file_size: true,
  lightbox_show_dimensions: true,
  lightbox_show_taken_at: true,
  lightbox_show_created_at: true,
  lightbox_show_folder: false,
  scan_time_policy: { enabled: false, allow: [] as string[], deny: [] as string[] },
  scan_disk_threshold: 70,
  watch_quiet_secs: 300,
  min_media_size_kb: 1
})

const originalImageMode = computed(() => form.gallery_image_mode === 'original')

const UPDATE_CHECK_VALUES = ['never', 'startup', 'daily', 'weekly'] as const

function normalizeUpdateCheck(value: unknown) {
  const text = String(value || '')
  return UPDATE_CHECK_VALUES.includes(text as (typeof UPDATE_CHECK_VALUES)[number]) ? text : 'daily'
}

// 静默时长后端限定 15~3600 秒；缺省/非法值回落到 5 分钟，避免 0 导致事件立刻触发扫描。
function normalizeWatchQuiet(value: unknown): number {
  const n = Math.round(Number(value))
  return Number.isFinite(n) && n > 0 ? Math.max(15, Math.min(3600, n)) : 300
}

// 后端限制 0~1024 KB；0 是用户主动关闭过滤，不能被默认值吃掉。
function normalizeMinMediaSize(value: unknown): number {
  if (value === undefined || value === null || value === '') return 1
  const n = Math.round(Number(value))
  return Number.isFinite(n) && n >= 0 ? Math.min(1024, n) : 1
}

function normalizeSlideshowInterval() {
  const value = Number(form.slideshow_interval_ms)
  form.slideshow_interval_ms = Number.isFinite(value)
    ? Math.min(3_600_000, Math.max(300, Math.round(value)))
    : 3000
}
function normalizeGridGap() {
  const n = Math.round(Number(form.grid_gap) || 0)
  form.grid_gap = Math.max(0, Math.min(200, n))
}
function normalizeGridRadius() {
  const n = Math.round(Number(form.grid_radius) || 0)
  form.grid_radius = Math.max(0, Math.min(48, n))
}


async function load() {
  loading.value = true
  error.value = ''
  try {
    const data = await api<Settings>('/api/settings', { timeout: 8000 })
    settings.value = data
    Object.assign(form, {
      host: data.host,
      port: data.port,
      scan_root_options: effectiveRootOptions(data),
      scan_photos: data.scan_photos,
      scan_archives: data.scan_archives,
      page_size: data.page_size,
      sort_key: data.sort_key || 'mtime',
      sort_dir: data.sort_dir || 'desc',
      gallery_image_mode: data.gallery_image_mode === 'original' ? 'original' : 'thumb',
      image_layout: ['crop', 'contain', 'masonry', 'justified'].includes(data.image_layout)
        ? data.image_layout
        : 'justified',
      grid_gap: Math.max(0, Math.min(200, Math.round(Number(data.grid_gap) ?? 8))),
      grid_radius: Math.max(0, Math.min(48, Math.round(Number(data.grid_radius) ?? 3))),
      slideshow_interval_ms: Math.max(300, Number(data.slideshow_interval_ms) || 3000),
      slideshow_animation: ['none', 'fade'].includes(data.slideshow_animation)
        ? data.slideshow_animation
        : 'fade',
      thumb_size: data.thumb_size,
      preview_size: data.preview_size,
      thumb_quality: data.thumb_quality,
      detail_show_original: data.detail_show_original !== false,
      scan_threads: Math.min(16, Math.max(1, Number(data.scan_threads) || 1)),
      thumb_cache_dir: data.thumb_cache_dir,
      zip_cache_dir: data.zip_cache_dir,
      trash_dir: data.trash_dir,
      favorite_dir: data.favorite_dir,
      ffmpeg_path: data.ffmpeg_path,
      autostart: data.autostart,
      close_to_tray: data.close_to_tray,
      start_minimized: data.start_minimized,
      update_check: normalizeUpdateCheck(data.update_check),
      show_file_name: data.show_file_name !== false,
      show_file_size: data.show_file_size !== false,
      show_dimensions: data.show_dimensions !== false,
      show_taken_at: data.show_taken_at !== false,
      show_folder: data.show_folder !== false,
      lightbox_show_file_name: data.lightbox_show_file_name !== false,
      lightbox_show_file_size: data.lightbox_show_file_size !== false,
      lightbox_show_dimensions: data.lightbox_show_dimensions !== false,
      lightbox_show_taken_at: data.lightbox_show_taken_at === true,
      lightbox_show_created_at: data.lightbox_show_created_at !== false,
      lightbox_show_folder: data.lightbox_show_folder === true,
      scan_time_policy: {
        enabled: data.scan_time_policy?.enabled === true,
        allow: Array.isArray(data.scan_time_policy?.allow) ? [...data.scan_time_policy.allow] : [],
        deny: Array.isArray(data.scan_time_policy?.deny) ? [...data.scan_time_policy.deny] : []
      },
      scan_disk_threshold: Math.max(0, Math.min(100, Math.round(Number(data.scan_disk_threshold) || 0))),
      watch_quiet_secs: normalizeWatchQuiet(data.watch_quiet_secs),
      min_media_size_kb: normalizeMinMediaSize(data.min_media_size_kb)
    })
    passwordEnabled.value = data.password_required
    newPassword.value = ''
    clearPassword.value = false
    ffmpegResult.value = null
    markSaved()
    return true
  } catch {
    error.value = '无法读取设置，请确认本地服务正在运行。'
    return false
  } finally {
    loading.value = false
  }
}

async function loadCache() {
  try {
    const data = await api<CacheInfo>('/api/cache', { timeout: 10000 })
    cache.value = { ...cache.value, ...data }
  } catch {
    // 缓存信息不是关键路径
  }
}

interface AutoScanRecord {
  path: string
  last_run_at: number | null
  last_result: string
  last_error: string
  last_ms: number
  last_trigger: string
  fail_streak: number
  defer_streak: number
  defer_until: number | null
  next_try_at: number | null
  note: string
  watch_pending: boolean
  history?: AutoHistoryEntry[]
}

interface AutoHistoryEntry {
  at: number
  trigger: string
  result: string
  ms: number
  note: string
}

interface AutoScanStatePayload {
  records: Record<string, AutoScanRecord>
  disk_percent: number
  disk_busy: boolean
  disk_available: boolean
  disk_note: string
  last_tick_at: number | null
  /// 最近一次为启动自动任务做的磁盘检查时间；不是常驻采样，没跑过任务时为空。
  disk_checked_at?: number | null
  /// 调度器当前 tick 间隔（秒）：距下次任务越远越大，全自动，用户不用设。
  tick_interval_secs?: number
  /// 调度器下次醒来的时间。
  next_wake_at?: number | null
  watch?: {
    watching: string[]
    errors: Record<string, string>
    skipped: Record<string, string>
    /// 建监听失败的根还有多久重试（秒），带退避。
    retry_in?: Record<string, number>
  }
}

const autoScan = ref<AutoScanStatePayload | null>(null)

async function loadAutoScan() {
  try {
    autoScan.value = await api<AutoScanStatePayload>('/api/auto-scan/state', { timeout: 8000 })
  } catch {
    // 自动扫描状态只用于展示，失败不影响设置本身
  }
}

const historyOpen = ref(false)
const historyRootKey = ref('')

interface HistoryRow extends AutoHistoryEntry {
  path: string
}

const historyRows = computed<HistoryRow[]>(() => {
  const records = autoScan.value?.records ?? {}
  const rows: HistoryRow[] = []
  for (const [key, record] of Object.entries(records)) {
    if (historyRootKey.value && key !== historyRootKey.value) continue
    for (const item of record.history ?? []) rows.push({ ...item, path: record.path || key })
  }
  return rows.sort((a, b) => b.at - a.at).slice(0, 100)
})

async function openHistory() {
  historyRootKey.value = ''
  await loadAutoScan()
  historyOpen.value = true
}

const HISTORY_TRIGGERS: Record<string, string> = {
  interval: '间隔（分钟）',
  interval_days: '间隔（天）',
  scheduled: '定时扫描',
  daily: '定时扫描',
  watch: '文件变化',
  policy: '时段策略',
  manual: '手动'
}

function historyTriggerLabel(trigger: string) {
  return HISTORY_TRIGGERS[trigger] || trigger || '—'
}

function historyResultLabel(result: string) {
  if (result === 'ok') return '完成'
  if (result === 'error') return '失败'
  if (result === 'cancelled') return '被停止'
  return '跳过'
}

function fmtFullTime(secs: number) {
  if (!secs) return '—'
  const date = new Date(secs * 1000)
  const pad = (n: number) => String(n).padStart(2, '0')
  return `${date.getFullYear()}-${pad(date.getMonth() + 1)}-${pad(date.getDate())} ${pad(date.getHours())}:${pad(date.getMinutes())}:${pad(date.getSeconds())}`
}

function fmtDuration(ms: number) {
  if (!ms) return '—'
  if (ms < 1000) return `${ms} 毫秒`
  if (ms < 60000) return `${(ms / 1000).toFixed(1)} 秒`
  return `${Math.floor(ms / 60000)} 分 ${Math.round((ms % 60000) / 1000)} 秒`
}

function fmtTime(secs: number | null | undefined) {
  if (!secs) return '—'
  const date = new Date(secs * 1000)
  const pad = (n: number) => String(n).padStart(2, '0')
  return `${date.getMonth() + 1}/${date.getDate()} ${pad(date.getHours())}:${pad(date.getMinutes())}`
}

function onScheduleKindChange(slot: AutoScanSchedule) {
  slot.day = slot.kind === 'daily' ? 0 : 1
}

type IntervalUnit = 'minute' | 'hour' | 'day'

/** 间隔用一个「每 N 分钟/小时/天」表达。
 *  后端仍然是 interval_minutes / interval_days 两个字段（兼容旧配置），
 *  但界面只让用户设一个：两个并列的输入框谁也说不清哪个先生效。 */
function intervalView(rule?: AutoScanRule): { value: number; unit: IntervalUnit } {
  if (!rule) return { value: 0, unit: 'minute' }
  if (rule.interval_days > 0) return { value: rule.interval_days, unit: 'day' }
  const minutes = rule.interval_minutes
  if (minutes >= 60 && minutes % 60 === 0) return { value: minutes / 60, unit: 'hour' }
  return { value: minutes, unit: 'minute' }
}

const intervalUnits = reactive<Record<string, IntervalUnit>>({})

function intervalUnitFor(rule: AutoScanRule, key: string): IntervalUnit {
  const cached = intervalUnits[key]
  if (cached) return cached
  const unit = intervalView(rule).unit
  intervalUnits[key] = unit
  return unit
}

function intervalValueFor(rule: AutoScanRule, key: string): number {
  const unit = intervalUnitFor(rule, key)
  if (unit === 'day') return rule.interval_days
  if (unit === 'hour') return Math.round(rule.interval_minutes / 60)
  return rule.interval_minutes
}

/** 写回：只占一个字段，另一个清零 —— 两个间隔同时生效是旧设计的歧义来源。 */
function applyInterval(rule: AutoScanRule, value: number, unit: IntervalUnit) {
  const amount = Math.max(0, Math.floor(Number(value) || 0))
  if (unit === 'day') {
    rule.interval_days = Math.min(amount, 365)
    rule.interval_minutes = 0
  } else if (unit === 'hour') {
    rule.interval_minutes = Math.min(amount * 60, 10080)
    rule.interval_days = 0
  } else {
    rule.interval_minutes = Math.min(amount, 10080)
    rule.interval_days = 0
  }
}

function onIntervalInput(rule: AutoScanRule, key: string, event: Event) {
  const raw = Number((event.target as HTMLInputElement).value)
  applyInterval(rule, raw, intervalUnitFor(rule, key))
}

function onIntervalUnit(rule: AutoScanRule, key: string, event: Event) {
  const unit = (event.target as HTMLSelectElement).value as IntervalUnit
  const minutes = rule.interval_minutes + rule.interval_days * 1440
  intervalUnits[key] = unit
  if (minutes <= 0) {
    applyInterval(rule, 0, unit)
    return
  }
  if (unit === 'day') applyInterval(rule, Math.max(1, Math.round(minutes / 1440)), 'day')
  else if (unit === 'hour') applyInterval(rule, Math.max(1, Math.round(minutes / 60)), 'hour')
  else applyInterval(rule, Math.max(1, minutes), 'minute')
}

function rootAutoEnabled(rule?: AutoScanRule) {
  if (!rule) return false
  return rule.interval_minutes > 0 || rule.interval_days > 0 || rule.schedules.length > 0 || rule.watch
}

/** 总开关。后端的 is_enabled() 判的是「四个条件任一成立」，所以关掉必须四个一起清，
 *  否则只清一个还会被判成开启。开启时给一个最稳的默认值：每 60 分钟。 */
function setRootAuto(rule: AutoScanRule, key: string, on: boolean) {
  if (on) {
    intervalUnits[key] = 'minute'
    if (rootAutoEnabled(rule)) return
    rule.interval_minutes = 60
    rule.interval_days = 0
    return
  }
  rule.interval_minutes = 0
  rule.interval_days = 0
  rule.watch = false
  rule.schedules.splice(0, rule.schedules.length)
  intervalUnits[key] = 'minute'
}

function autoStateText(path: string) {
  const rule = form.scan_root_options.find((item) => pathKey(item.path) === pathKey(path))?.auto
  // 状态以开关本身为准：关着的时候不要再去解释“下次什么时候扫”，
  // 那会变成“未开启自动扫描 · 下次 21:14”这种自相矛盾的一行。
  if (!rootAutoEnabled(rule)) return '这个目录只在你手动点「扫描」时更新'
  const record = autoScan.value?.records?.[pathKey(path)]
  if (!record) return '已开启，等调度器算出下一回（约 30 秒）'
  const parts: string[] = []
  if (record.last_run_at) {
    const resultText =
      record.last_result === 'ok'
        ? '完成'
        : record.last_result === 'error'
          ? '失败'
          : record.last_result === 'cancelled'
            ? '被停止'
            : '跳过'
    parts.push(`上次 ${fmtTime(record.last_run_at)} ${resultText}`)
  }
  if (record.next_try_at) parts.push(`下次 ${fmtTime(record.next_try_at)}`)
  if (record.note) parts.push(record.note)
  if (record.fail_streak >= 3) parts.push(`连续失败 ${record.fail_streak} 次，间隔已翻倍`)
  return parts.length ? parts.join(' · ') : '已开启，等待第一次自动扫描'
}

const diskStateText = computed(() => {
  const auto = autoScan.value
  const threshold = form.scan_disk_threshold
  // 磁盘占用不是常驻采样：只在某个自动任务真要启动前读一次。
  // 这里说的是“上次检查”的时间和结果，不要写成实时读数。
  if (!auto) return `磁盘占用只在自动任务启动前检查一次（阈值 ${threshold}%）`
  const checkedAt = auto.disk_checked_at ?? null
  if (!checkedAt) return `磁盘占用只在自动任务启动前检查一次，目前还没有检查过（阈值 ${threshold}%）`
  if (!auto.disk_available) return auto.disk_note || '磁盘占用读取失败，自动扫描不做磁盘门控'
  const percent = Math.round(auto.disk_percent)
  const verdict = auto.disk_busy ? '当时超过阈值，任务被推迟' : '当时可以扫描'
  return `上次检查 ${fmtTime(checkedAt)}：占用 ${percent}%（阈值 ${threshold}%），${verdict}`
})

/// 调度器多久醒一次：距离下次任务远就睡得久，临到点前自动加密。
/// 这一行是为了让「降频」看得见——不然用户只能相信它没偷懒。
const schedulerText = computed(() => {
  const auto = autoScan.value
  const secs = auto?.tick_interval_secs ?? 0
  if (!secs) return ''
  const label = secs >= 3600
    ? `${Math.round(secs / 3600)} 小时`
    : secs >= 60
      ? `${Math.round(secs / 60)} 分钟`
      : `${secs} 秒`
  const wake = auto?.next_wake_at ? `，下次 ${fmtTime(auto.next_wake_at)} 醒来` : ''
  return `调度器每 ${label}醒一次${wake}；离下次任务越远间隔越大，临到点前会加密到几秒`
})

const watchErrorText = computed(() => {
  const watch = autoScan.value?.watch
  if (!watch) return ''
  const entries = Object.entries(watch.errors ?? {})
  const skipped = Object.entries(watch.skipped ?? {})
  if (!entries.length && !skipped.length) return ''
  const parts: string[] = []
  for (const [path, reason] of entries.slice(0, 2)) {
    // 失败是按阶梯退避重试的，把下次重试时间说出来，别让用户以为它卡死了。
    const retry = watch.retry_in?.[path]
    const suffix = retry
      ? `（${retry >= 60 ? `${Math.round(retry / 60)} 分钟后` : `${retry} 秒后`}重试）`
      : ''
    parts.push(`${path}：${reason}${suffix}`)
  }
  for (const [path, reason] of skipped.slice(0, 2)) parts.push(`${path}：${reason}`)
  return parts.join('；')
})

interface TimeWindowRow {
  start: string
  end: string
}

const MAX_WINDOWS = 8

function rowsFromWindows(list: string[]): TimeWindowRow[] {
  return (list ?? []).slice(0, MAX_WINDOWS).map((item) => {
    const [start, end] = String(item).split('-')
    return {
      start: /^\d{2}:\d{2}$/.test(start ?? '') ? start : '00:00',
      end: /^\d{2}:\d{2}$/.test(end ?? '') ? end : '00:00'
    }
  })
}

function windowsFromRows(rows: TimeWindowRow[]): string[] {
  return rows
    .filter((row) => /^\d{2}:\d{2}$/.test(row.start) && /^\d{2}:\d{2}$/.test(row.end))
    .map((row) => `${row.start}-${row.end}`)
}

const allowWindows = ref<TimeWindowRow[]>([])
const denyWindows = ref<TimeWindowRow[]>([])

watch(
  () => form.scan_time_policy.allow,
  (list) => { allowWindows.value = rowsFromWindows(list) },
  { immediate: true }
)
watch(
  () => form.scan_time_policy.deny,
  (list) => { denyWindows.value = rowsFromWindows(list) },
  { immediate: true }
)

function addWindow(target: 'allow' | 'deny') {
  const rows = target === 'allow' ? allowWindows : denyWindows
  if (rows.value.length >= MAX_WINDOWS) return
  rows.value.push({ start: '02:00', end: '06:00' })
}

function removeWindow(target: 'allow' | 'deny', index: number) {
  const rows = target === 'allow' ? allowWindows : denyWindows
  rows.value.splice(index, 1)
}

function syncWindows() {
  form.scan_time_policy.allow = windowsFromRows(allowWindows.value)
  form.scan_time_policy.deny = windowsFromRows(denyWindows.value)
}

async function loadServerInfo() {
  serverLoading.value = true
  try {
    server.value = await api<ServerInfo>('/api/server')
    serverError.value = false
  } catch {
    serverError.value = true
  } finally {
    serverLoading.value = false
  }
}

function formatUpdateSize(bytes: number | null) {
  if (bytes == null || bytes === 0) return '大小未知'
  return `${(bytes / 1024 / 1024).toFixed(1)} MB`
}

function formatProgressSize(bytes: number) {
  return `${(bytes / 1024 / 1024).toFixed(1)} MB`
}

const updateProgressText = computed(() => {
  const progress = updateProgress.value
  if (!progress?.message) return '正在准备下载…'
  if (progress.stage === 'downloading' && progress.total > 0) {
    const percent = Math.min(100, Math.floor((progress.downloaded / progress.total) * 100))
    return `${progress.message} ${percent}%（${formatProgressSize(progress.downloaded)} / ${formatProgressSize(progress.total)}）`
  }
  return progress.message
})

const updateApplyLabel = computed(() => {
  if (updateApplying.value) return '下载中…'
  if (updateRestarting.value) return '等待重启…'
  if (updateError.value) return '重试下载'
  return '下载并重启'
})

async function pollUpdateProgress() {
  try {
    updateProgress.value = await api<UpdateProgress>('/api/update/progress')
  } catch {
    // 更新进程退出或重启期间请求会短暂失败，保留最后一次进度即可。
  }
}

function startUpdateProgressPolling() {
  stopUpdateProgressPolling()
  updateProgress.value = null
  void pollUpdateProgress()
  updateProgressTimer = setInterval(() => void pollUpdateProgress(), 700)
}

function stopUpdateProgressPolling() {
  if (updateProgressTimer) {
    clearInterval(updateProgressTimer)
    updateProgressTimer = null
  }
}

async function checkUpdate() {
  if (updateChecking.value || updateRestarting.value) return
  updateChecking.value = true
  updateError.value = ''
  try {
    updateInfo.value = await api<UpdateInfo>('/api/update/check')
  } catch (e: any) {
    updateError.value = e?.data?.message || e?.message || '检查更新失败'
  } finally {
    updateChecking.value = false
    try {
      localStorage.setItem(UPDATE_CHECK_AT_KEY, String(Date.now()))
      sessionStorage.setItem(UPDATE_CHECK_SESSION_KEY, '1')
    } catch {
      // 存储不可用时只影响自动检查节流
    }
  }
}

function updateCheckIntervalMs(frequency: string) {
  if (frequency === 'daily') return 24 * 60 * 60 * 1000
  if (frequency === 'weekly') return 7 * 24 * 60 * 60 * 1000
  return 0
}

async function maybeAutoCheck() {
  const frequency = normalizeUpdateCheck(settings.value?.update_check)
  if (frequency === 'never') return
  try {
    if (frequency === 'startup') {
      if (sessionStorage.getItem(UPDATE_CHECK_SESSION_KEY) === '1') return
    } else {
      const interval = updateCheckIntervalMs(frequency)
      const last = Number(localStorage.getItem(UPDATE_CHECK_AT_KEY) || 0)
      if (last > 0 && Date.now() - last < interval) return
    }
  } catch {
    // 无法读取本地记录时按到期处理
  }
  await checkUpdate()
}

function requestUpdate() {
  if (!updateInfo.value?.has_update || updateApplying.value || updateRestarting.value) return
  if (updateInfo.value.busy_reason) {
    updateError.value = updateInfo.value.busy_reason
    return
  }
  if (!updateInfo.value.can_self_update) {
    updateError.value = updateInfo.value.reason || '当前版本不支持自动更新'
    return
  }
  updateError.value = ''
  updateConfirmOpen.value = true
}

async function confirmUpdate() {
  if (!updateInfo.value?.has_update || updateApplying.value) return
  updateApplying.value = true
  updateError.value = ''
  updateMessage.value = ''
  startUpdateProgressPolling()
  try {
    await api('/api/update/apply', { method: 'POST' })
    updateRestarting.value = true
    updateMessage.value = '新版已下载并校验通过，程序即将退出；后台会先把旧版备份为 相屿.exe.bak，再覆盖并重启，请稍候…'
  } catch (e: any) {
    updateError.value = e?.data?.message || e?.message || '更新失败'
  } finally {
    stopUpdateProgressPolling()
    updateApplying.value = false
  }
}

async function refreshConfig(force = false) {
  if (refreshing.value || saving.value) return
  if (isDirty.value && !force) {
    refreshConfirmOpen.value = true
    return
  }
  refreshConfirmOpen.value = false
  message.value = ''
  error.value = ''
  refreshing.value = true
  try {
    const loaded = await load()
    if (!loaded) return
    // 缓存统计和服务器信息不是设置表单的关键路径；慢的时候不能拖住首屏。
    void loadCache()
    void loadServerInfo()
    await gallery.ensureConfig(true)
    message.value = '配置已刷新。'
  } catch (e: any) {
    error.value = e?.data?.message || e?.message || '刷新配置失败'
  } finally {
    refreshing.value = false
  }
}

async function confirmRefreshConfig() {
  refreshConfirmOpen.value = false
  await refreshConfig(true)
}

async function copyBrowserAddress() {
  const value = browserAddress.value
  if (!value) return
  let ok = false
  try {
    if (navigator.clipboard?.writeText) {
      await navigator.clipboard.writeText(value)
      ok = true
    }
  } catch {
    // WebView 或非安全上下文可能拒绝剪贴板 API，下面退回 execCommand
  }
  if (!ok) {
    const area = document.createElement('textarea')
    area.value = value
    area.style.position = 'fixed'
    area.style.opacity = '0'
    document.body.appendChild(area)
    area.select()
    try {
      ok = document.execCommand('copy')
    } catch {
      ok = false
    }
    area.remove()
  }
  copyState.value = ok ? '已复制' : '复制失败'
  if (copyTimer) clearTimeout(copyTimer)
  copyTimer = setTimeout(() => {
    copyState.value = ''
  }, 1800)
}

function addRoot() {
  const path = newRoot.value.trim()
  if (!path) return
  if (!form.scan_root_options.some((root) => pathKey(root.path) === pathKey(path))) {
    form.scan_root_options.push({
      path,
      photos: true,
      archives: true,
      auto: normalizeAutoRule()
    })
  }
  newRoot.value = ''
  invalidRoots.value = []
}

function removeRoot(index: number) {
  form.scan_root_options.splice(index, 1)
  invalidRoots.value = []
}

function openPicker(target: PickerTarget, index = -1) {
  pickerTarget.value = target
  replaceIndex.value = index
  pickerOpen.value = true
}

function applyPicked(path: string) {
  if (pickerTarget.value === 'newRoot') newRoot.value = path
  else if (pickerTarget.value === 'replace' && replaceIndex.value >= 0) {
    const target = form.scan_root_options[replaceIndex.value]
    if (target) target.path = path
  } else if (pickerTarget.value === 'favorite') form.favorite_dir = path
  else if (pickerTarget.value === 'trash') form.trash_dir = path
  else if (pickerTarget.value === 'thumb') form.thumb_cache_dir = path
  else if (pickerTarget.value === 'zip') form.zip_cache_dir = path
  if (pickerTarget.value === 'newRoot' || pickerTarget.value === 'replace') invalidRoots.value = []
  pickerOpen.value = false
}

watch(passwordEnabled, (value) => {
  // 只有原本已设置密码时，关闭开关才代表“清除密码”；未设置密码时开→关不应留下脏状态。
  clearPassword.value = !!settings.value?.password_required && !value
  if (!value) newPassword.value = ''
})

async function testFfmpeg(path = form.ffmpeg_path) {
  testing.value = true
  ffmpegResult.value = null
  try {
    const result = await api<FfmpegResult>('/api/ffmpeg/test', {
      method: 'POST',
      body: { path }
    })
    ffmpegResult.value = result
    if (result.ok && result.path) form.ffmpeg_path = result.path
  } catch {
    ffmpegResult.value = { ok: false, message: '检测请求失败，请稍后重试', path: '', version: null }
  } finally {
    testing.value = false
  }
}

async function autoDetect() {
  form.ffmpeg_path = ''
  await testFfmpeg('')
}

async function save(): Promise<boolean> {
  message.value = ''
  error.value = ''
  if (!form.host.trim()) {
    error.value = '监听地址不能为空'
    return false
  }
  const port = Number(form.port)
  if (!Number.isInteger(port) || port < 1 || port > 65535) {
    error.value = '端口需要在 1–65535 之间'
    return false
  }
  if (passwordEnabled.value && !settings.value?.password_required && !newPassword.value) {
    error.value = '开启访问密码时需要设置密码'
    return false
  }
  syncWindows()
  const roots = form.scan_root_options.map((root) => ({
    path: root.path.trim(),
    photos: root.photos,
    archives: root.archives,
    // 自动扫描规则必须一并提交，否则后端 serde 默认值会把它当成“全关”。
    auto: normalizeAutoRule(root.auto)
  }))
  const emptyRoot = roots.find((root) => !root.path)
  if (emptyRoot) {
    error.value = '扫描目录不能为空'
    return false
  }
  const noContentRoot = roots.find((root) => !root.photos && !root.archives)
  if (noContentRoot) {
    error.value = `请为“${noContentRoot.path}”至少保留“照片/视频”或“压缩包”中的一项`
    return false
  }

  const payload: Record<string, unknown> = {
    host: form.host.trim(),
    port,
    scan_roots: roots.map((root) => root.path),
    scan_root_options: roots,
    scan_photos: form.scan_photos,
    scan_archives: form.scan_archives,
    page_size: Number(form.page_size),
    sort_key: form.sort_key,
    sort_dir: form.sort_dir,
    gallery_image_mode: form.gallery_image_mode,
    image_layout: form.image_layout,
    grid_gap: Math.max(0, Math.min(200, Math.round(Number(form.grid_gap) || 0))),
    grid_radius: Math.max(0, Math.min(48, Math.round(Number(form.grid_radius) || 0))),
    slideshow_interval_ms: Math.max(300, Math.round(Number(form.slideshow_interval_ms) || 3000)),
    slideshow_animation: form.slideshow_animation,
    thumb_size: Number(form.thumb_size),
    preview_size: Number(form.preview_size),
    thumb_quality: Number(form.thumb_quality),
    detail_show_original: form.detail_show_original,
    scan_threads: Math.min(16, Math.max(1, Math.round(Number(form.scan_threads) || 1))),
    thumb_cache_dir: form.thumb_cache_dir.trim(),
    zip_cache_dir: form.zip_cache_dir.trim(),
    trash_dir: form.trash_dir.trim(),
    favorite_dir: form.favorite_dir.trim(),
    ffmpeg_path: form.ffmpeg_path.trim(),
    autostart: form.autostart,
    close_to_tray: form.close_to_tray,
    start_minimized: form.start_minimized,
    update_check: form.update_check,
    show_file_name: form.show_file_name,
    show_file_size: form.show_file_size,
    show_dimensions: form.show_dimensions,
    show_taken_at: form.show_taken_at,
    show_folder: form.show_folder,
    lightbox_show_file_name: form.lightbox_show_file_name,
    lightbox_show_file_size: form.lightbox_show_file_size,
    lightbox_show_dimensions: form.lightbox_show_dimensions,
    lightbox_show_taken_at: form.lightbox_show_taken_at,
    lightbox_show_created_at: form.lightbox_show_created_at,
    lightbox_show_folder: form.lightbox_show_folder,
    scan_time_policy: {
      enabled: form.scan_time_policy.enabled,
      allow: [...form.scan_time_policy.allow],
      deny: [...form.scan_time_policy.deny]
    },
    scan_disk_threshold: Math.max(0, Math.min(100, Math.round(Number(form.scan_disk_threshold) || 0))),
    watch_quiet_secs: normalizeWatchQuiet(form.watch_quiet_secs),
    min_media_size_kb: normalizeMinMediaSize(form.min_media_size_kb)
  }

  if (!passwordEnabled.value) payload.password = ''
  else if (newPassword.value) payload.password = newPassword.value
  else if (clearPassword.value) payload.password = ''

  saving.value = true
  try {
    const result = await api<{
      ok: boolean
      restart_required: boolean
      password_changed: boolean
      thumb_render_changed?: boolean
      thumb_cache_cleared?: boolean
      thumb_cache_error?: string | null
      scan_scope_pruned_media?: number
      scan_scope_pruned_archives?: number
      invalid_roots?: { path: string; reason: string }[]
      settings: Settings
    }>('/api/settings', { method: 'PUT', body: payload })

    invalidRoots.value = result.invalid_roots ?? []

    settings.value = result.settings
    Object.assign(form, {
      host: result.settings.host,
      port: result.settings.port,
      scan_root_options: effectiveRootOptions(result.settings),
      scan_photos: result.settings.scan_photos,
      scan_archives: result.settings.scan_archives,
      page_size: result.settings.page_size,
      sort_key: result.settings.sort_key || 'mtime',
      sort_dir: result.settings.sort_dir || 'desc',
      gallery_image_mode:
        result.settings.gallery_image_mode === 'original' ? 'original' : 'thumb',
      image_layout: ['crop', 'contain', 'masonry', 'justified'].includes(result.settings.image_layout)
        ? result.settings.image_layout
        : 'justified',
      grid_gap: Math.max(0, Math.min(200, Math.round(Number(result.settings.grid_gap) ?? 8))),
      grid_radius: Math.max(0, Math.min(48, Math.round(Number(result.settings.grid_radius) ?? 3))),
      slideshow_interval_ms: Math.max(
        300,
        Number(result.settings.slideshow_interval_ms) || 3000
      ),
      slideshow_animation: ['none', 'fade'].includes(result.settings.slideshow_animation)
        ? result.settings.slideshow_animation
        : 'fade',
      thumb_size: result.settings.thumb_size,
      preview_size: result.settings.preview_size,
      thumb_quality: result.settings.thumb_quality,
      detail_show_original: result.settings.detail_show_original !== false,
      scan_threads: Math.min(16, Math.max(1, Number(result.settings.scan_threads) || 1)),
      thumb_cache_dir: result.settings.thumb_cache_dir,
      zip_cache_dir: result.settings.zip_cache_dir,
      trash_dir: result.settings.trash_dir,
      favorite_dir: result.settings.favorite_dir,
      ffmpeg_path: result.settings.ffmpeg_path,
      autostart: result.settings.autostart,
      close_to_tray: result.settings.close_to_tray,
      start_minimized: result.settings.start_minimized,
      show_file_name: result.settings.show_file_name !== false,
      show_file_size: result.settings.show_file_size !== false,
      show_dimensions: result.settings.show_dimensions !== false,
      show_taken_at: result.settings.show_taken_at !== false,
      show_folder: result.settings.show_folder !== false,
      lightbox_show_file_name: result.settings.lightbox_show_file_name !== false,
      lightbox_show_file_size: result.settings.lightbox_show_file_size !== false,
      lightbox_show_dimensions: result.settings.lightbox_show_dimensions !== false,
      lightbox_show_taken_at: result.settings.lightbox_show_taken_at === true,
      lightbox_show_created_at: result.settings.lightbox_show_created_at !== false,
      lightbox_show_folder: result.settings.lightbox_show_folder === true,
      scan_time_policy: {
        enabled: result.settings.scan_time_policy?.enabled === true,
        allow: Array.isArray(result.settings.scan_time_policy?.allow)
          ? [...result.settings.scan_time_policy.allow]
          : [],
        deny: Array.isArray(result.settings.scan_time_policy?.deny)
          ? [...result.settings.scan_time_policy.deny]
          : []
      },
      scan_disk_threshold: Math.max(
        0,
        Math.min(100, Math.round(Number(result.settings.scan_disk_threshold) || 0))
      ),
      watch_quiet_secs: normalizeWatchQuiet(result.settings.watch_quiet_secs),
      min_media_size_kb: normalizeMinMediaSize(result.settings.min_media_size_kb)
    })
    passwordEnabled.value = result.settings.password_required
    newPassword.value = ''
    clearPassword.value = false
    const notes: string[] = []
    if (result.thumb_cache_cleared) {
      notes.push('旧图片/视频缩略图缓存已清理，图库会按新参数重新生成')
    } else if (result.thumb_cache_error) {
      notes.push(result.thumb_cache_error)
    }
    const prunedMedia = result.scan_scope_pruned_media ?? 0
    const prunedArchives = result.scan_scope_pruned_archives ?? 0
    if (prunedMedia > 0 || prunedArchives > 0) {
      const parts: string[] = []
      if (prunedMedia > 0) parts.push(`${prunedMedia} 个照片/视频`)
      if (prunedArchives > 0) parts.push(`${prunedArchives} 个压缩包`)
      notes.push(`已从图库移除 ${parts.join('、')}`)
    }
    if (result.restart_required) {
      notes.push('监听地址或端口发生变化，重启应用后生效')
    }
    if (invalidRoots.value.length) {
      const preview = invalidRoots.value
        .slice(0, 3)
        .map((item) => item.path)
        .join('、')
      notes.push(
        `其中 ${invalidRoots.value.length} 个目录当前不可访问（${preview}${invalidRoots.value.length > 3 ? ' 等' : ''}），已照样保存；盘符挂载后可正常扫描，扫描时这类目录会自动跳过`
      )
    }
    message.value = notes.length ? `设置已保存。${notes.join('；')}。` : '设置已保存。'
    markSaved()
    await Promise.all([gallery.ensureConfig(true), loadCache(), loadServerInfo()])
    void loadAutoScan()
    notifyGalleryConfigChanged()
    return true
  } catch (e: any) {
    error.value = e?.data?.message || e?.message || '保存失败'
    return false
  } finally {
    saving.value = false
  }
}

function ensureCacheCanClear() {
  if (!scanBusy.value) return true
  error.value = '扫描正在进行，请等扫描结束后再清理缓存'
  message.value = ''
  return false
}

function requestRestartClient() {
  if (!isDesktopMode.value || restartClientBusy.value || saving.value) return
  restartClientNotice.value = ''
  restartConfirmOpen.value = true
}

async function confirmRestartClient() {
  if (!isDesktopMode.value || restartClientBusy.value) return
  restartConfirmOpen.value = false
  if (isDirty.value) {
    const saved = await save()
    if (!saved) return
  }
  restartClientBusy.value = true
  restartClientNotice.value = '正在重启客户端…'
  error.value = ''
  try {
    await api('/api/app/restart', { method: 'POST' })
    window.setTimeout(() => {
      if (!restartClientBusy.value) return
      restartClientBusy.value = false
      restartClientNotice.value = '重启请求已发送；若窗口仍未关闭，请从托盘菜单选择“重启客户端”。'
    }, 12000)
  } catch (e: any) {
    restartClientBusy.value = false
    restartClientNotice.value = ''
    error.value = e?.data?.message || e?.message || '重启客户端失败'
  }
}

function formatMb(value: number) {
  const n = Number(value) || 0
  return (Math.round(n * 10) / 10).toFixed(1)
}

const imageCacheMessage = computed(
  () =>
    `images（图片）和 videos（视频封面）两个子目录会被删除；本次预计释放 ${formatMb(imageMeasureMb.value)} MB。原图、索引和压缩包缓存不受影响，下次浏览或扫描时会重新生成。`
)

const archiveCacheMessage = computed(
  () =>
    `所有已打开压缩包的解压原图和压缩包封面缓存都会被删除；本次预计释放 ${formatMb(archiveMeasureMb.value)} MB。图片与视频缩略图不受影响，下次打开压缩包时会重新生成。`
)

const orphanCacheMessage = computed(
  () =>
    `只删除没有索引记录引用的图片/视频缩略图、压缩包解压缓存和封面（源文件已删除，或所在目录已移出扫描范围）；本次预计释放 ${formatMb(orphanMeasure.value.total_mb)} MB（缩略图 ${formatMb(orphanMeasure.value.thumb_mb)} MB，压缩包 ${formatMb(orphanMeasure.value.archive_mb)} MB，其中源文件已删除的记录：${orphanMeasure.value.media} 条媒体、${orphanMeasure.value.archives} 个压缩包）。仍在图库里的缓存和索引记录都不会被删除。`
)

const dbOptimizeMessage = computed(() => {
  const db = cache.value.db
  if (!db) {
    return '将重建数据库文件并整理索引，不会删除照片、索引记录或缓存；优化期间图库会短暂无响应，并需要约等于当前数据库大小的临时磁盘空间。'
  }
  if (db.free_mb < 0.1) {
    return `当前数据库 ${formatMb(db.file_mb)} MB，没有明显可回收的空闲页。优化仍会重建文件并更新查询统计，不会删除照片、索引记录或缓存；优化期间图库会短暂无响应，并需要约 ${formatMb(db.file_mb)} MB 临时磁盘空间。`
  }
  return `当前数据库 ${formatMb(db.file_mb)} MB，其中约 ${formatMb(db.free_mb)} MB 是删除记录后留下的空闲页。优化会重建数据库文件并整理索引，预计释放约 ${formatMb(db.free_mb)} MB；不会删除照片、索引记录或缓存。优化期间图库会短暂无响应，并需要约 ${formatMb(db.file_mb)} MB 临时磁盘空间。`
})

function ensureDbCanOptimize() {
  if (!scanBusy.value) return true
  error.value = '扫描正在进行，请等扫描结束后再优化数据库'
  message.value = ''
  return false
}

async function measureDb() {
  if (measuringDb.value) return false
  measuringDb.value = true
  error.value = ''
  try {
    const result = await api<{ db: DbInfo | null }>('/api/cache/measure', {
      method: 'POST',
      body: { target: 'db' }
    })
    if (!result?.db) throw new Error('没有读到数据库统计结果')
    cache.value = { ...cache.value, db: result.db }
    return true
  } catch (e: any) {
    error.value = e?.data?.message || e?.message || '统计数据库大小失败'
    return false
  } finally {
    measuringDb.value = false
  }
}

async function requestOptimizeDb() {
  if (!ensureDbCanOptimize() || optimizingDb.value || measuringDb.value) return
  if (!(await measureDb())) return
  confirmOptimizeDbOpen.value = true
}

async function confirmOptimizeDb() {
  if (!ensureDbCanOptimize()) {
    confirmOptimizeDbOpen.value = false
    return
  }
  optimizingDb.value = true
  error.value = ''
  try {
    const result = await api<{
      before_mb: number
      after_mb: number
      freed_mb: number
      duration_ms: number
    }>('/api/db/optimize', { method: 'POST' })
    await loadCache()
    message.value = `数据库已优化：${formatMb(result.before_mb)} MB → ${formatMb(result.after_mb)} MB，释放 ${formatMb(result.freed_mb)} MB（耗时 ${result.duration_ms} ms）`
    confirmOptimizeDbOpen.value = false
  } catch (e: any) {
    error.value = e?.data?.message || e?.message || '优化数据库失败'
  } finally {
    optimizingDb.value = false
  }
}

const pathNormalizeMessage =
  '会把索引中混用正斜杠（/）的旧路径统一成 Windows 反斜杠路径，并合并同一文件产生的重复索引记录，同时迁移别名、收藏、集合、最近浏览和压缩包引用。不会修改或删除原图、缩略图和其他缓存。迁移完成后请执行一次完整扫描。'
const pathNormalizeBusyMessage = '正在规范化索引路径、合并重复记录并迁移收藏与最近浏览引用，请稍候…'

const normalizePathsDialogTitle = computed(() => {
  if (migratingPaths.value) return '正在迁移旧路径'
  if (normalizePathsResult.value?.kind === 'success') return '旧路径迁移完成'
  if (normalizePathsResult.value?.kind === 'error') return '旧路径迁移失败'
  return '迁移旧路径？'
})

const normalizePathsDialogMessage = computed(() => {
  if (migratingPaths.value) return pathNormalizeBusyMessage
  if (normalizePathsResult.value) return normalizePathsResult.value.message
  return pathNormalizeMessage
})

const normalizePathsConfirmLabel = computed(() => {
  if (normalizePathsResult.value?.kind === 'success') return '完成'
  if (normalizePathsResult.value?.kind === 'error') return '重试'
  return '开始迁移'
})

function ensurePathsCanNormalize(showFeedback = true) {
  if (!scanBusy.value) return true
  const failure = { kind: 'error' as const, message: '扫描正在进行，请等扫描结束后再迁移旧路径' }
  if (showFeedback) normalizePathsFeedback.value = failure
  return false
}

function requestNormalizePaths() {
  if (migratingPaths.value || !ensurePathsCanNormalize()) return
  normalizePathsResult.value = null
  confirmNormalizePathsOpen.value = true
}

function closeNormalizePathsDialog() {
  if (migratingPaths.value) return
  confirmNormalizePathsOpen.value = false
  normalizePathsResult.value = null
}

async function confirmNormalizePaths() {
  if (normalizePathsResult.value?.kind === 'success') {
    closeNormalizePathsDialog()
    return
  }
  if (migratingPaths.value) return
  if (!ensurePathsCanNormalize(false)) {
    const failure = { kind: 'error' as const, message: '扫描正在进行，请等扫描结束后再迁移旧路径' }
    normalizePathsResult.value = failure
    normalizePathsFeedback.value = failure
    return
  }
  migratingPaths.value = true
  normalizePathsResult.value = null
  normalizePathsFeedback.value = null
  error.value = ''
  try {
    const result = await api<{
      media_normalized: number
      media_merged: number
      archives_normalized: number
      archives_merged: number
      references: number
    }>('/api/db/normalize-paths', { method: 'POST' })
    const normalized = Number(result?.media_normalized || 0) + Number(result?.archives_normalized || 0)
    const merged = Number(result?.media_merged || 0) + Number(result?.archives_merged || 0)
    const references = Number(result?.references || 0)
    const feedback = {
      kind: 'success' as const,
      message: normalized || merged || references
        ? `旧路径迁移完成：规范化 ${normalized} 条路径，合并 ${merged} 条重复记录，迁移 ${references} 条引用；请执行一次完整扫描刷新索引`
        : '旧路径迁移完成：没有发现需要迁移的路径或重复记录；可执行一次完整扫描刷新索引'
    }
    normalizePathsFeedback.value = feedback
    normalizePathsResult.value = feedback
    try {
      await Promise.all([gallery.ensureConfig(true), loadCache()])
      notifyGalleryConfigChanged()
    } catch {
      // 迁移已经成功，配置/缓存刷新失败不覆盖迁移结果
    }
  } catch (e: any) {
    const failure = {
      kind: 'error' as const,
      message: e?.data?.message || e?.message || '迁移旧路径失败'
    }
    normalizePathsFeedback.value = failure
    normalizePathsResult.value = failure
  } finally {
    migratingPaths.value = false
  }
}

async function requestClearImageCache() {
  if (!ensureCacheCanClear() || measuringImages.value) return
  measuringImages.value = true
  error.value = ''
  try {
    const result = await api<{ image_mb: number }>('/api/cache/measure', {
      method: 'POST',
      body: { target: 'images' }
    })
    imageMeasureMb.value = Number(result?.image_mb) || 0
    await loadCache()
    confirmImageCacheOpen.value = true
  } catch (e: any) {
    error.value = e?.data?.message || e?.message || '统计缩略图缓存大小失败'
  } finally {
    measuringImages.value = false
  }
}

async function confirmClearImageCache() {
  if (!ensureCacheCanClear()) {
    confirmImageCacheOpen.value = false
    return
  }
  clearingImages.value = true
  error.value = ''
  try {
    await api('/api/cache/images/clear', { method: 'POST' })
    await loadCache()
    message.value = '图片与视频缩略图缓存已清空，下次浏览或扫描时会重新生成'
    confirmImageCacheOpen.value = false
  } catch (e: any) {
    error.value = e?.data?.message || e?.message || '清空图片与视频缩略图缓存失败'
  } finally {
    clearingImages.value = false
  }
}

async function requestClearArchiveCache() {
  if (!ensureCacheCanClear() || measuringArchive.value) return
  measuringArchive.value = true
  error.value = ''
  try {
    const result = await api<{ archive_mb: number }>('/api/cache/measure', {
      method: 'POST',
      body: { target: 'archives' }
    })
    archiveMeasureMb.value = Number(result?.archive_mb) || 0
    await loadCache()
    confirmArchiveCacheOpen.value = true
  } catch (e: any) {
    error.value = e?.data?.message || e?.message || '统计压缩包缓存大小失败'
  } finally {
    measuringArchive.value = false
  }
}

async function confirmClearArchiveCache() {
  if (!ensureCacheCanClear()) {
    confirmArchiveCacheOpen.value = false
    return
  }
  clearingArchive.value = true
  error.value = ''
  try {
    await api('/api/cache/archives/clear', { method: 'POST' })
    await loadCache()
    message.value = '压缩包缓存已清空，下次打开压缩包时会重新解压'
    confirmArchiveCacheOpen.value = false
  } catch (e: any) {
    error.value = e?.data?.message || e?.message || '清空压缩包缓存失败'
  } finally {
    clearingArchive.value = false
  }
}

async function requestClearOrphanCache() {
  if (!ensureCacheCanClear() || measuringOrphans.value) return
  measuringOrphans.value = true
  error.value = ''
  try {
    const result = await api<{
      freed_bytes: number
      thumb_bytes: number
      archive_bytes: number
      media_cleaned: number
      archives_cleaned: number
    }>('/api/cache/measure', { method: 'POST', body: { target: 'orphans' } })
    orphanMeasure.value = {
      total_mb: Number(result?.freed_bytes || 0) / 1024 / 1024,
      thumb_mb: Number(result?.thumb_bytes || 0) / 1024 / 1024,
      archive_mb: Number(result?.archive_bytes || 0) / 1024 / 1024,
      media: Number(result?.media_cleaned || 0),
      archives: Number(result?.archives_cleaned || 0)
    }
    confirmOrphanCacheOpen.value = true
  } catch (e: any) {
    error.value = e?.data?.message || e?.message || '统计失效缓存大小失败'
  } finally {
    measuringOrphans.value = false
  }
}

async function confirmClearOrphanCache() {
  if (!ensureCacheCanClear()) {
    confirmOrphanCacheOpen.value = false
    return
  }
  clearingOrphans.value = true
  error.value = ''
  try {
    const result = await api('/api/cache/orphans/clear', { method: 'POST' })
    await loadCache()
    const thumbMb = Number(result?.thumb_bytes || 0) / 1024 / 1024
    const archiveMb = Number(result?.archive_bytes || 0) / 1024 / 1024
    const totalMb = Number(result?.freed_bytes || 0) / 1024 / 1024
    message.value = totalMb > 0
      ? `已清理失效缓存 ${totalMb.toFixed(1)} MB（缩略图 ${thumbMb.toFixed(1)} MB，压缩包 ${archiveMb.toFixed(1)} MB）`
      : '没有发现可以清理的失效缓存'
    confirmOrphanCacheOpen.value = false
  } catch (e: any) {
    error.value = e?.data?.message || e?.message || '清理失效缓存失败'
  } finally {
    clearingOrphans.value = false
  }
}

onMounted(async () => {
  window.addEventListener('beforeunload', beforeUnload)
  // 先让设置表单显示出来；缓存大小和服务器信息在后台补上。
  await load()
  void loadCache()
  void loadServerInfo()
  void maybeAutoCheck()
  autoCheckTimer = setInterval(() => void maybeAutoCheck(), UPDATE_CHECK_POLL_MS)
  // 自动扫描状态变化慢（30 秒一个 tick），20 秒刷新一次足够，且只在设置页可见时轮询。
  void loadAutoScan()
  autoScanTimer = setInterval(() => {
    if (document.visibilityState === 'visible') void loadAutoScan()
  }, 20_000)
  await nextTick()
  bindTocScroll()
  bindRailResize()
  if (!scanSection.value) {
    scanSection.value = document.querySelector<HTMLElement>('#settings-scan')
  }
  bindScanVisibility()
})

onUnmounted(() => {
  window.removeEventListener('beforeunload', beforeUnload)
  unbindScanVisibility()
  scan.releaseDetail('settings-scan')
  if (autoCheckTimer) {
    clearInterval(autoCheckTimer)
    autoCheckTimer = null
  }
  if (autoScanTimer) {
    clearInterval(autoScanTimer)
    autoScanTimer = null
  }
  stopUpdateProgressPolling()
  unbindTocScroll()
  unbindRailResize()
})

watch(loading, async (value) => {
  if (value) return
  await nextTick()
  bindTocScroll()
  bindRailResize()
})

watch(scopeFilter, async () => {
  await nextTick()
  syncRailHeight()
})

onBeforeUnmount(() => {
  window.removeEventListener('beforeunload', beforeUnload)
  if (copyTimer) clearTimeout(copyTimer)
  unbindTocScroll()
})
</script>

<template>
  <div ref="pageEl" class="page settings-page" :class="{ 'is-dirty': isDirty, 'is-desktop-mode': isDesktopMode, 'is-common-mode': !isDesktopMode }">
    <header class="page-head">
      <div class="page-heading">
        <p class="page-eyebrow"><UIcon name="i-lucide-settings-2" /> {{ isDesktopMode ? '客户端' : '通用' }}</p>
        <h1 class="page-title">{{ isDesktopMode ? '客户端设置' : '通用设置' }}</h1>
        <p class="page-sub">
          {{ isDesktopMode ? '包含通用设置与客户端专属设置；客户端项只影响这台电脑。' : '管理扫描、列表、访问与网络等通用配置。' }}
        </p>
        <p v-if="!isDesktopMode" class="settings-common-note">
          <UIcon name="i-lucide-info" /> 这里是通用设置；视频与 ffmpeg、桌面体验等客户端专属项请打开桌面客户端。
        </p>
      </div>
      <div class="page-head-actions">
        <span v-if="settings" class="version-tag">v{{ settings.version }}</span>
        <button
          v-if="isDesktopMode"
          type="button"
          class="ghost-btn client-refresh-btn"
          :disabled="refreshing || saving || loading"
          :aria-busy="refreshing"
          title="从服务端重新读取配置，不重启客户端"
          @click="refreshConfig()"
        >
          <UIcon
            :name="refreshing ? 'i-lucide-loader-circle' : 'i-lucide-refresh-cw'"
            :class="{ 'animate-spin': refreshing }"
          />
          {{ refreshing ? '刷新中…' : '刷新配置' }}
        </button>
        <button v-if="isDesktopMode" type="button" class="ghost-btn" :disabled="openingGallery" @click="openGallery">
          <UIcon :name="openingGallery ? 'i-lucide-loader-circle' : 'i-lucide-external-link'" :class="{ 'animate-spin': openingGallery }" />
          打开图库
        </button>
        <UButton color="primary" :variant="isDirty ? 'solid' : 'soft'" :loading="saving" :disabled="!isDirty" class="settings-save" @click="save">保存设置</UButton>
      </div>
    </header>

    <div v-if="message" class="notice-success">
      <UIcon name="i-lucide-circle-check" />
      <span>{{ message }}</span>
    </div>
    <div v-if="error" class="notice-error">
      <UIcon name="i-lucide-triangle-alert" />
      <span>{{ error }}</span>
    </div>

    <div v-if="loading" class="settings-loading">
      <UIcon name="i-lucide-loader-circle" class="animate-spin" />
      <span>正在读取设置…</span>
    </div>

    <template v-else>
      <div class="settings-body">
        <aside ref="railEl" class="settings-rail">
          <div v-if="isDesktopMode" class="settings-scope-bar">
            <div class="settings-scope-copy">
              <strong>设置范围</strong>
              <span>通用项同时影响浏览器和客户端；客户端项只影响这台电脑。</span>
            </div>
            <div class="settings-scope-tabs" role="group" aria-label="筛选设置范围">
              <button
                v-for="option in scopeOptions"
                :key="option.value"
                type="button"
                :class="{ 'is-active': scopeFilter === option.value }"
                :aria-pressed="scopeFilter === option.value"
                @click="setScopeFilter(option.value)"
              >
                {{ option.label }}
              </button>
            </div>
          </div>

          <div class="settings-toc-wrap" :class="`is-count-${tocItems.length}`">
            <nav ref="tocEl" class="settings-toc" :class="`is-count-${tocItems.length}`" aria-label="设置章节">
              <a
                v-for="item in tocItems"
                :key="item.id"
                :href="`#${item.id}`"
                :data-short="item.short"
                :aria-label="item.label"
                :class="{ 'is-active': tocActive === item.id }"
                :aria-current="tocActive === item.id ? 'true' : undefined"
                @click.prevent="selectToc(item.id)"
              ><span class="settings-toc-full">{{ item.label }}</span></a>
            </nav>
          </div>
        </aside>

        <div
          class="settings-content"
          @click="onSettingsContentClick"
          @keydown.enter.prevent="onSettingsContentKeydown"
          @keydown.space.prevent="onSettingsContentKeydown"
        >
          <section v-if="isDesktopMode" class="client-service-card" aria-live="polite">
            <div class="client-service-state">
              <span class="client-service-dot" :class="{ 'is-offline': serverError }" />
              <div>
                <strong>{{ serverError ? '服务未连接' : serverLoading ? '正在检查服务…' : '服务已启动' }}</strong>
                <small v-if="server">
                  相屿 v{{ server.version }} · 端口 {{ server.port }}
                  <template v-if="server.password_required"> · 浏览器访问需要密码</template>
                </small>
                <small v-else>本地图库服务随后台运行，关闭设置窗不会中断浏览</small>
              </div>
            </div>
            <div class="client-service-address">
              <span>浏览器访问地址</span>
              <div class="client-service-url">
                <code :title="browserAddress">{{ browserAddress || '读取中…' }}</code>
                <button
                  type="button"
                  class="client-service-copy"
                  :disabled="!browserAddress"
                  @click="copyBrowserAddress"
                >
                  <UIcon :name="copyState === '已复制' ? 'i-lucide-check' : 'i-lucide-copy'" />
                  {{ copyState || '复制' }}
                </button>
              </div>
              <small v-if="server?.lan_url">手机与电脑连同一网络后，用浏览器打开上方地址</small>
              <small v-else-if="server && !server.fallback_used">当前仅本机可访问；将监听地址改为 0.0.0.0 后可供手机访问</small>
              <small v-if="server?.fallback_used" class="client-service-warning">
                配置的监听地址无法绑定，已自动保留 127.0.0.1 回环；请检查地址后保存并重启。
              </small>
              <small v-if="server" class="client-service-local">本机：{{ server.local_url }}</small>
            </div>
          </section>

          <div v-if="isDesktopMode" class="client-note">
            <UIcon name="i-lucide-panel-top" />
            <span>这里是桌面客户端；图库页面不会在客户端内渲染，点「打开图库」会调用系统浏览器。</span>
          </div>

      <section id="settings-scan" ref="scanSection" class="settings-section" :class="sectionClass('settings-scan')">
        <div class="settings-section-head">
          <h2>图库与扫描 <span v-if="isDesktopMode" class="settings-scope-tag is-common">通用</span></h2>
          <p>扫描根目录可以添加多个，每个目录分别决定扫描照片/视频还是压缩包，互不影响。</p>
        </div>

        <div class="settings-card scan-progress-card" aria-live="polite">
          <div class="scan-progress-head">
            <div class="scan-progress-identity">
              <span
                class="scan-progress-dot"
                :class="{
                  'is-running': scanActive,
                  'is-cancelled': scanStatus.phase === 'cancelled',
                  'is-error': scanStatus.phase === 'error'
                }"
              />
              <div>
                <strong>扫描进度</strong>
                <small>{{ scanPhaseLabel }}</small>
              </div>
            </div>
            <span class="scan-progress-percent">{{ scanPercentText }}</span>
          </div>
          <div class="scan-progress-track">
            <div class="scan-progress-fill" :style="{ width: `${scanPercent}%` }" />
          </div>
          <p class="scan-progress-message">
            {{ scanMessageText }}
          </p>
          <div class="scan-progress-meta">
            <span>范围：<b>{{ scanScopeLabel }}</b></span>
            <span v-if="scanStatus.phase === 'queued'">本轮：<b>0 / 等待开始</b></span>
            <span v-else-if="scanStatus.phase === 'cancelled' && scanStatus.total">上一轮完成：<b>{{ scanStatus.done }} / {{ scanStatus.total }}</b></span>
            <span v-else-if="scanStatus.total">处理：<b>{{ scanStatus.done }} / {{ scanStatus.total }}</b></span>
            <span v-if="scanStatus.queued">排队：<b>{{ scanStatus.queued }}</b></span>
            <span v-if="scanStartedLabel">开始：{{ scanStartedLabel }}</span>
            <span v-if="!scanActive && scanFinishedLabel">结束：{{ scanFinishedLabel }}</span>
          </div>
          <p v-if="scanActive && scanStatus.current" class="scan-progress-current" :title="scanStatus.current">
            当前：{{ scanStatus.current }}
          </p>
          <div class="scan-progress-stats">
            <span><b>{{ scanStatus.added }}</b> 新增</span>
            <span><b>{{ scanStatus.updated }}</b> 更新</span>
            <span><b>{{ scanStatus.skipped }}</b> 未变</span>
            <span :class="{ 'is-error': scanStatus.errors > 0 }"><b>{{ scanStatus.errors }}</b> 错误</span>
            <span v-if="scanStatus.removed > 0"><b>{{ scanStatus.removed }}</b> 移除</span>
          </div>
          <div class="scan-progress-actions">
            <button
              v-if="scanActive"
              type="button"
              class="ghost-btn is-danger"
              :disabled="scanCancelling || scanCancelBusy"
              @click="requestScanCancel"
            >
              <UIcon :name="scanCancelling ? 'i-lucide-loader-circle' : 'i-lucide-square'" :class="{ 'animate-spin': scanCancelling }" />
              {{ scanCancelling ? '正在终止…' : '终止扫描' }}
            </button>
            <button v-else type="button" class="ghost-btn" @click="scan.start()">
              <UIcon name="i-lucide-scan-line" /> {{ scanStatus.phase === 'done' || scanStatus.phase === 'cancelled' ? '重新扫描全库' : '开始扫描' }}
            </button>
            <span v-if="scanActive" class="scan-progress-hint">终止后保留已完成进度；再次扫描会重新开始</span>
            <span v-else-if="scanStatus.phase === 'cancelled'" class="scan-progress-hint">上一轮结果已保留；重新扫描全库会从 0 开始</span>
          </div>
        </div>

        <div class="settings-card">
          <div class="settings-row is-stack">
            <div class="settings-label">
              <strong>扫描目录</strong>
              <span>服务器本机的绝对路径，扫描时递归读取子目录；每个目录拥有独立的扫描内容与自动扫描设置。</span>
            </div>
            <div class="path-list">
              <div
                v-for="(root, index) in form.scan_root_options"
                :key="root.path"
                class="scan-root"
              >
                <div class="scan-root-head">
                  <span class="scan-root-glyph" aria-hidden="true">
                    <UIcon name="i-lucide-folder" />
                  </span>
                  <div class="scan-root-title">
                    <span class="path-text" :title="root.path">{{ breakPath(root.path) }}</span>
                    <span
                      v-if="rootUnreachable(root.path)"
                      class="path-warn"
                      title="保存时这个目录不可访问；盘符挂载后会正常扫描，未挂载时扫描自动跳过"
                    >
                      <UIcon name="i-lucide-triangle-alert" /> 当前不可访问
                    </span>
                  </div>
                  <div class="scan-root-actions">
                    <label class="scan-root-auto">
                      <span>自动扫描</span>
                      <ToggleSwitch
                        :model-value="rootAutoEnabled(root.auto)"
                        :label="'自动扫描：' + root.path"
                        @update:model-value="setRootAuto(root.auto, root.path, $event)"
                      />
                    </label>
                    <button
                      type="button"
                      class="scan-root-rescan"
                      :disabled="rootScanBusy(root.path)"
                      :title="rootScanBusy(root.path) ? '这个扫描目录已在扫描或排队中' : '只重新扫描这个扫描目录'"
                      @click="rescanRoot(root.path)"
                    >
                      <UIcon
                        :name="rootScanBusy(root.path) ? 'i-lucide-loader-circle' : 'i-lucide-refresh-cw'"
                        :class="{ 'animate-spin': rootScanBusy(root.path) }"
                      />
                      <span class="rescan-label">{{ rootScanBusy(root.path) ? '扫描中' : '重新扫描' }}</span>
                    </button>
                    <button type="button" class="path-pick" aria-label="浏览并替换这个目录" title="浏览目录" @click="openPicker('replace', index)">
                      <UIcon name="i-lucide-folder-open" />
                    </button>
                    <button type="button" class="path-remove" aria-label="移除目录" title="移除目录" @click="removeRoot(index)">
                      <UIcon name="i-lucide-x" />
                    </button>
                  </div>
                </div>

                <div class="scan-root-body">
                  <div class="scan-root-options">
                    <label class="scan-option">
                      <ToggleSwitch v-model="root.photos" :label="'扫描照片与视频：' + root.path" />
                      <span>照片 / 视频</span>
                    </label>
                    <label class="scan-option">
                      <ToggleSwitch v-model="root.archives" :label="'扫描压缩包：' + root.path" />
                      <span>压缩包（zip / cbz）</span>
                    </label>
                  </div>

                  <div class="scan-auto">
                    <div class="scan-auto-head">
                      <UIcon name="i-lucide-timer-reset" />
                      <span>自动扫描设置</span>
                      <em v-if="rootAutoEnabled(root.auto)">已开启</em>
                      <em v-else class="is-off">未开启</em>
                    </div>
                    <div v-if="rootAutoEnabled(root.auto)" class="scan-auto-controls">
                      <div class="scan-auto-field">
                        <span class="scan-auto-caption">按间隔</span>
                        <span class="scan-auto-number" title="0 表示不按间隔扫描。从上次扫描结束开始计时；和定时同时设置时，谁先到用谁。">
                          <input
                            :value="intervalValueFor(root.auto, root.path)"
                            type="number"
                            min="0"
                            step="1"
                            class="scan-auto-input"
                            :aria-label="'间隔数值：' + root.path"
                            @input="onIntervalInput(root.auto, root.path, $event)"
                          />
                          <select
                            :value="intervalUnitFor(root.auto, root.path)"
                            class="scan-auto-select is-unit"
                            :aria-label="'间隔单位：' + root.path"
                            @change="onIntervalUnit(root.auto, root.path, $event)"
                          >
                            <option value="minute">分钟</option>
                            <option value="hour">小时</option>
                            <option value="day">天</option>
                          </select>
                        </span>
                        <span class="scan-auto-hint">0 = 不按间隔；和定时谁先到就用谁</span>
                      </div>
                      <div class="scan-auto-field">
                        <span class="scan-auto-caption">文件变化时</span>
                        <label class="scan-option scan-auto-watch">
                          <ToggleSwitch
                            v-model="root.auto.watch"
                            :label="'文件变化时自动扫描：' + root.path"
                          />
                          <span>自动扫描</span>
                        </label>
                      </div>
                      <div class="scan-auto-field scan-auto-schedules-field">
                        <span class="scan-auto-caption">定时扫描（每天 / 每周 / 每月）</span>
                        <div class="scan-auto-schedules">
                          <span
                            v-for="(slot, slotIndex) in root.auto.schedules"
                            :key="slotIndex"
                            class="scan-auto-schedule"
                          >
                            <select
                              v-model="slot.kind"
                              class="scan-auto-select"
                              :aria-label="'定时周期：' + root.path"
                              @change="onScheduleKindChange(slot)"
                            >
                              <option value="daily">每天</option>
                              <option value="weekly">每周</option>
                              <option value="monthly">每月</option>
                            </select>
                            <select
                              v-if="slot.kind === 'weekly'"
                              v-model.number="slot.day"
                              class="scan-auto-select is-day"
                              :aria-label="'星期几：' + root.path"
                            >
                              <option v-for="d in 7" :key="d" :value="d">{{ weekdayLabel(d) }}</option>
                            </select>
                            <select
                              v-else-if="slot.kind === 'monthly'"
                              v-model.number="slot.day"
                              class="scan-auto-select is-day"
                              :aria-label="'每月几号：' + root.path"
                            >
                              <option v-for="d in 31" :key="d" :value="d">{{ d }} 号</option>
                            </select>
                            <input
                              v-model="slot.time"
                              type="time"
                              class="scan-auto-time"
                              :aria-label="'定时扫描时刻：' + root.path"
                            />
                            <button
                              type="button"
                              class="scan-auto-chip-remove"
                              :aria-label="'删除定时规则：' + root.path"
                              @click="root.auto.schedules.splice(slotIndex, 1)"
                            >
                              <UIcon name="i-lucide-x" />
                            </button>
                          </span>
                          <button
                            type="button"
                            class="scan-auto-add"
                            :aria-label="'添加定时规则：' + root.path"
                            :disabled="root.auto.schedules.length >= 16"
                            @click="root.auto.schedules.push({ kind: 'daily', day: 0, time: '03:00' })"
                          >
                            <UIcon name="i-lucide-plus" /> 添加
                          </button>
                        </div>
                      </div>
                    </div>
                    <p v-if="rootAutoEnabled(root.auto)" class="scan-auto-state">
                      <UIcon name="i-lucide-activity" />
                      <span>{{ autoStateText(root.path) }}</span>
                    </p>
                    <p v-else class="scan-auto-state is-off">
                      <UIcon name="i-lucide-power" />
                      <span>{{ autoStateText(root.path) }}</span>
                    </p>
                  </div>
                </div>
              </div>
              <p v-if="!form.scan_root_options.length" class="path-empty">还没有扫描目录，添加一个目录后才能扫描。</p>
            </div>
            <div class="path-add">
              <input
                v-model="newRoot"
                type="text"
                class="field-input"
                placeholder="例如 D:\Pictures 或 \\NAS\Photos"
                @keyup.enter="addRoot"
              />
              <button type="button" class="ghost-btn" @click="openPicker('newRoot')">
                <UIcon name="i-lucide-folder-open" /> 浏览
              </button>
              <button type="button" class="scan-add-btn" @click="addRoot">
                <UIcon name="i-lucide-plus" /> 添加
              </button>
            </div>
          </div>
        </div>

        <div class="settings-card">
          <div class="settings-row is-stack">
            <div class="settings-label">
              <div class="settings-label-head">
                <strong>自动扫描的时段与磁盘限制</strong>
                <button type="button" class="ghost-btn scan-history-btn" @click="openHistory">
                  <UIcon name="i-lucide-history" /> 扫描历史
                </button>
              </div>
              <span>只约束自动扫描；手动点「扫描」始终立即执行，用来兜住长时间繁忙、或者某个目录一整天都轮不到的情况。</span>
            </div>
            <div class="scan-policy">
              <label class="scan-option">
                <ToggleSwitch v-model="form.scan_time_policy.enabled" label="启用时段策略" />
                <span>启用时段策略</span>
              </label>
              <div class="field">
                <span>允许时段（白名单）</span>
                <div class="scan-windows">
                  <div v-for="(win, index) in allowWindows" :key="index" class="scan-window-row">
                    <input
                      v-model="win.start"
                      type="time"
                      class="field-input scan-window-time"
                      :aria-label="'允许时段开始 ' + (index + 1)"
                    />
                    <span class="scan-window-sep">—</span>
                    <input
                      v-model="win.end"
                      type="time"
                      class="field-input scan-window-time"
                      :aria-label="'允许时段结束 ' + (index + 1)"
                    />
                    <button
                      type="button"
                      class="path-remove scan-window-remove"
                      :aria-label="'删除允许时段 ' + (index + 1)"
                      @click="removeWindow('allow', index)"
                    >
                      <UIcon name="i-lucide-x" />
                    </button>
                  </div>
                  <button
                    type="button"
                    class="scan-auto-add"
                    :disabled="allowWindows.length >= MAX_WINDOWS"
                    @click="addWindow('allow')"
                  >
                    <UIcon name="i-lucide-plus" /> 添加时段
                  </button>
                </div>
                <small>留空表示全天允许；可添加多段，支持跨天（22:00-06:00），最多 {{ MAX_WINDOWS }} 段。</small>
              </div>
              <div class="field">
                <span>禁止时段（黑名单）</span>
                <div class="scan-windows">
                  <div v-for="(win, index) in denyWindows" :key="index" class="scan-window-row">
                    <input
                      v-model="win.start"
                      type="time"
                      class="field-input scan-window-time"
                      :aria-label="'禁止时段开始 ' + (index + 1)"
                    />
                    <span class="scan-window-sep">—</span>
                    <input
                      v-model="win.end"
                      type="time"
                      class="field-input scan-window-time"
                      :aria-label="'禁止时段结束 ' + (index + 1)"
                    />
                    <button
                      type="button"
                      class="path-remove scan-window-remove"
                      :aria-label="'删除禁止时段 ' + (index + 1)"
                      @click="removeWindow('deny', index)"
                    >
                      <UIcon name="i-lucide-x" />
                    </button>
                  </div>
                  <button
                    type="button"
                    class="scan-auto-add"
                    :disabled="denyWindows.length >= MAX_WINDOWS"
                    @click="addWindow('deny')"
                  >
                    <UIcon name="i-lucide-plus" /> 添加时段
                  </button>
                </div>
                <small>黑名单优先于白名单，可添加多段。</small>
              </div>
              <label class="field">
                <span>磁盘繁忙阈值（%）</span>
                <input
                  v-model.number="form.scan_disk_threshold"
                  type="number"
                  min="0"
                  max="100"
                  class="field-input"
                />
                <small>按 % Disk Time 判断。超过阈值后会按 15/20/30/45/60 分钟依次推迟，最多 8 次后放弃本轮。</small>
              </label>
              <label class="field">
                <span>最小媒体文件大小（KB）</span>
                <input
                  v-model.number="form.min_media_size_kb"
                  type="number"
                  min="0"
                  max="1024"
                  step="1"
                  class="field-input"
                />
                <small>小于该值的图片/视频/压缩包不入库，默认 1 KB（推荐，可挡掉 256B 的占位 jpg）；0 表示关闭过滤。保存时会清掉已入库的过小文件。</small>
              </label>
              <label class="field">
                <span>文件变化后静默时长</span>
                <select v-model.number="form.watch_quiet_secs" class="field-input">
                  <option :value="15">15 秒（即时）</option>
                  <option :value="30">30 秒</option>
                  <option :value="60">1 分钟</option>
                  <option :value="180">3 分钟</option>
                  <option :value="300">5 分钟（推荐，适合批量复制）</option>
                  <option :value="600">10 分钟</option>
                  <option :value="1800">30 分钟</option>
                </select>
                <small>只影响「文件变化时自动扫描」。每收到一个新文件就重新计时，直到连续静默这么久才扫描——批量复制过程中不会中途扫盘。默认 5 分钟。</small>
              </label>
              <p class="scan-auto-state">
                <UIcon name="i-lucide-hard-drive" />
                <span>{{ diskStateText }}</span>
              </p>
              <p v-if="schedulerText" class="scan-auto-state">
                <UIcon name="i-lucide-alarm-clock" />
                <span>{{ schedulerText }}</span>
              </p>
              <p v-if="watchErrorText" class="scan-auto-state is-warn">
                <UIcon name="i-lucide-triangle-alert" />
                <span>{{ watchErrorText }}</span>
              </p>
            </div>
          </div>
        </div>
      </section>

      <section id="settings-library" class="settings-section" :class="sectionClass('settings-library')">
        <div class="settings-section-head">
          <h2>列表与图片 <span v-if="isDesktopMode" class="settings-scope-tag is-common">通用</span></h2>
          <p>默认排序、布局、卡片信息、图片详情和加载性能集中在这里，按使用场景分组。</p>
        </div>

        <div class="settings-subgroup">
          <div class="settings-subgroup-head">
            <strong>默认排序与分页</strong>
            <span>决定文件夹图库、收藏和压缩包图库打开时的顺序，以及每次加载的媒体数量。</span>
          </div>
          <div class="settings-card">
            <div class="settings-grid">
              <label class="field">
                <span>排序依据</span>
                <select v-model="form.sort_key" class="field-input" aria-label="默认排序依据">
                  <option value="mtime">修改时间</option>
                  <option value="created_at">创建时间</option>
                  <option value="name">文件名</option>
                  <option value="size">文件大小</option>
                </select>
                <small>文件名按不区分大小写的字母顺序；大小按字节数。拍摄时间已取消，时间类排序只有修改时间与创建时间。</small>
              </label>
              <label class="field">
                <span>排序方向</span>
                <select v-model="form.sort_dir" class="field-input" aria-label="默认排序方向">
                  <option value="desc">降序</option>
                  <option value="asc">升序</option>
                </select>
                <small>降序从大到小；升序从小到大。压缩包条目只有修改时间，选择创建时间时会回退到修改时间或文件名。</small>
              </label>
              <label class="field">
                <span>列表每页数量</span>
                <input v-model.number="form.page_size" type="number" min="10" max="500" class="field-input" />
                <small>一次请求返回的媒体数量，10–500。工具栏里的临时排序不会改动这里的默认值。</small>
              </label>
            </div>
          </div>
        </div>

        <div class="settings-subgroup">
          <div class="settings-subgroup-head">
            <strong>列表布局</strong>
            <span>控制网格排布方式、卡片间距与圆角，适用于文件夹图库、收藏和压缩包列表。</span>
          </div>
          <div class="settings-card">
            <div class="settings-grid">
              <label class="field">
                <span>列表展示方式</span>
                <select v-model="form.image_layout" class="field-input" aria-label="列表展示方式">
                  <option value="justified">等比网格</option>
                  <option value="masonry">瀑布网格</option>
                  <option value="crop">固定裁剪</option>
                  <option value="contain">固定填充</option>
                </select>
                <small>等比网格按行填满并保留原图比例；瀑布网格按最短列排列并保留原图比例；固定裁剪统一卡片高度并截掉超出部分；固定填充统一卡片高度并补全空白。</small>
              </label>
              <label class="field">
                <span>图片间距</span>
                <input
                  v-model.number="form.grid_gap"
                  type="number"
                  min="0"
                  max="200"
                  step="1"
                  class="field-input"
                  aria-label="图片间距（像素）"
                  @blur="normalizeGridGap"
                />
                <small>同时控制图片卡片左右和上下的外边距，单位像素，范围 0-200。填 0 时卡片完全紧挨，不再保留描边。</small>
              </label>
              <label class="field">
                <span>图片圆角</span>
                <input
                  v-model.number="form.grid_radius"
                  type="number"
                  min="0"
                  max="48"
                  step="1"
                  class="field-input"
                  aria-label="图片圆角（像素）"
                  @blur="normalizeGridRadius"
                />
                <small>列表卡片圆角，单位像素，范围 0-48。填 0 时使用直角。</small>
              </label>
            </div>
          </div>
        </div>

        <div class="settings-subgroup">
          <div class="settings-subgroup-head">
            <strong>列表卡片信息</strong>
            <span>关闭后只影响卡片上的显示，不会修改文件、搜索或索引；条目数和日期仍会保留。</span>
          </div>
          <div class="settings-card is-info">
            <div class="settings-row">
              <div class="settings-label">
                <strong>卡片显示项目</strong>
                <span>文件名、大小和尺寸关闭后，相册与压缩包卡片会同步隐藏对应信息。</span>
              </div>
              <div class="settings-switches is-inline">
                <label class="switch-row">
                  <span>文件名</span>
                  <ToggleSwitch v-model="form.show_file_name" label="显示文件名" />
                </label>
                <label class="switch-row">
                  <span>文件大小</span>
                  <ToggleSwitch v-model="form.show_file_size" label="显示文件大小" />
                </label>
                <label class="switch-row">
                  <span>图片尺寸</span>
                  <ToggleSwitch v-model="form.show_dimensions" label="显示图片尺寸" />
                </label>
                <label class="switch-row">
                  <span>修改时间</span>
                  <ToggleSwitch v-model="form.show_taken_at" label="卡片显示修改时间" />
                </label>
                <label class="switch-row">
                  <span>所在文件夹</span>
                  <ToggleSwitch v-model="form.show_folder" label="卡片显示所在文件夹" />
                </label>
              </div>
            </div>
          </div>
        </div>

        <div class="settings-subgroup">
          <div class="settings-subgroup-head">
            <strong>图片详情</strong>
            <span>控制灯箱中的原图/预览图、幻灯片节奏和媒体信息，不改变原始文件。</span>
          </div>
          <div class="settings-card">
            <div class="settings-grid">
              <div class="field">
                <span>图片详情页显示原图</span>
                <div class="settings-inline">
                  <ToggleSwitch v-model="form.detail_show_original" label="图片详情页显示原图" />
                  <b>{{ form.detail_show_original ? '显示原图' : '使用预览图' }}</b>
                </div>
                <small>默认显示原图。关闭后详情页按下方“大图预览宽度”加载预览图，减少大图流量和解码压力。</small>
              </div>
              <label class="field" :class="{ 'is-disabled': form.detail_show_original }">
                <span>大图预览宽度</span>
                <input v-model.number="form.preview_size" type="number" min="640" max="4096" class="field-input" :disabled="form.detail_show_original" />
                <small>{{ form.detail_show_original ? '详情页当前显示原图；关闭上方开关后按此宽度生成预览图。' : '详情页预览图按此宽度等比缩放，640–4096 像素。' }}</small>
              </label>
              <label class="field">
                <span>幻灯片切换间隔</span>
                <input
                  v-model.number="form.slideshow_interval_ms"
                  type="number"
                  min="300"
                  max="3600000"
                  step="100"
                  class="field-input"
                  aria-label="幻灯片切换间隔（毫秒）"
                  @blur="normalizeSlideshowInterval"
                />
                <small>单位毫秒，最低 300 ms；例如 3000 表示每 3 秒切换一张。</small>
              </label>
              <label class="field">
                <span>幻灯片动画</span>
                <select
                  v-model="form.slideshow_animation"
                  class="field-input"
                  aria-label="幻灯片切换动画"
                >
                  <option value="none">无</option>
                  <option value="fade">渐隐</option>
                </select>
                <small>仅影响幻灯片自动切换；手动查看仍保留原有过渡。</small>
              </label>
            </div>
            <div class="settings-row settings-detail-switches">
              <div class="settings-label">
                <strong>灯箱信息</strong>
                <span>默认显示文件名、大小和尺寸；修改时间、创建时间与所在文件夹可按需开启。</span>
              </div>
              <div class="settings-switches is-inline">
                <label class="switch-row">
                  <span>文件名</span>
                  <ToggleSwitch v-model="form.lightbox_show_file_name" label="灯箱显示文件名" />
                </label>
                <label class="switch-row">
                  <span>文件大小</span>
                  <ToggleSwitch v-model="form.lightbox_show_file_size" label="灯箱显示文件大小" />
                </label>
                <label class="switch-row">
                  <span>图片尺寸</span>
                  <ToggleSwitch v-model="form.lightbox_show_dimensions" label="灯箱显示图片尺寸" />
                </label>
                <label class="switch-row">
                  <span>修改时间</span>
                  <ToggleSwitch v-model="form.lightbox_show_taken_at" label="灯箱显示修改时间" />
                </label>
                <label class="switch-row">
                  <span>创建时间</span>
                  <ToggleSwitch v-model="form.lightbox_show_created_at" label="灯箱显示创建时间" />
                </label>
                <label class="switch-row">
                  <span>所在文件夹</span>
                  <ToggleSwitch v-model="form.lightbox_show_folder" label="灯箱显示所在文件夹" />
                </label>
              </div>
            </div>
          </div>
        </div>

        <div class="settings-subgroup">
          <div class="settings-subgroup-head">
            <strong>加载与性能</strong>
            <span>影响网格读取方式、缩略图生成和扫描速度；调整宽度或质量后保存会清理旧缩略图缓存。</span>
          </div>
          <div class="settings-card">
            <div class="settings-grid">
              <label class="field">
                <span>图片加载模式</span>
                <select
                  v-model="form.gallery_image_mode"
                  class="field-input"
                  aria-label="图片加载模式"
                >
                  <option value="thumb">缩略图（默认，加载更快）</option>
                  <option value="original">原图（懒加载，细节更清晰）</option>
                </select>
                <small>原图模式下扫描跳过图片缩略图，但视频封面仍会生成；视频封面缺失时浏览也可补生成。</small>
              </label>
              <label class="field" :class="{ 'is-disabled': originalImageMode }">
                <span>网格缩略图宽度</span>
                <input v-model.number="form.thumb_size" type="number" min="240" max="2048" class="field-input" :disabled="originalImageMode" />
                <small>{{ originalImageMode ? '原图模式下图片网格直接读原图，视频封面仍使用此宽度。' : '图片缩略图按此宽度等比缩放，竖图和横图都保持原比例，240–2048 像素。' }}</small>
              </label>
              <label class="field">
                <span>JPEG 质量</span>
                <div class="range-row">
                  <input v-model.number="form.thumb_quality" type="range" min="50" max="95" />
                  <b>{{ form.thumb_quality }}</b>
                </div>
                <small>影响网格缩略图、预览图、视频封面和压缩包封面；50–95，越高越清晰、文件越大。</small>
              </label>
              <label class="field">
                <span>扫描线程数</span>
                <input
                  v-model.number="form.scan_threads"
                  type="number"
                  min="1"
                  max="16"
                  step="1"
                  class="field-input"
                  aria-label="扫描线程数"
                />
                <small>默认 1 个线程。SSD 可尝试 2–4 个；机械盘、NAS 或视频较多时建议保持 1–2，避免 IO 和 ffmpeg 抢占。</small>
              </label>
            </div>
          </div>
        </div>
      </section>

      <section id="settings-network" class="settings-section" :class="sectionClass('settings-network')">
        <div class="settings-section-head">
          <h2>访问与网络 <span v-if="isDesktopMode" class="settings-scope-tag is-common">通用</span></h2>
          <p>修改监听地址或端口后，需要重启客户端生效。后台始终保留 127.0.0.1 回环访问；设置为 0.0.0.0 可以让同一局域网内的手机访问。</p>
        </div>
        <div class="settings-card">
          <div class="settings-grid">
            <label class="field">
              <span>监听地址</span>
              <input v-model="form.host" type="text" class="field-input" placeholder="0.0.0.0" />
              <small>本机始终保留 127.0.0.1 回环；填具体地址供其他设备访问，无法绑定时自动回退。允许手机访问请填 0.0.0.0。</small>
            </label>
            <label class="field">
              <span>端口</span>
              <input v-model.number="form.port" type="number" min="1" max="65535" class="field-input" />
              <small>默认 55000，修改后点击下方“重启客户端”生效。</small>
            </label>
          </div>

          <div class="settings-row">
            <div class="settings-label">
              <strong>浏览器访问密码</strong>
              <span>{{ settings?.password_required ? '已设置密码：浏览器访问图库需要登录，本机客户端设置窗不需要' : '未设置密码：浏览器当前可以直接打开图库' }}</span>
            </div>
            <div class="settings-inline">
              <span
                class="password-state"
                role="status"
                aria-live="polite"
                :class="{ 'is-set': settings?.password_required && !passwordStatePending, 'is-pending': passwordStatePending }"
              >
                <UIcon :name="settings?.password_required ? 'i-lucide-lock-keyhole' : 'i-lucide-unlock'" />
                {{ passwordStateLabel }}
              </span>
              <ToggleSwitch v-model="passwordEnabled" label="启用访问密码" />
            </div>
          </div>

          <div v-if="passwordEnabled" class="settings-row is-stack">
            <label class="field">
              <span>{{ settings?.password_required ? '设置新密码' : '设置密码' }}</span>
              <input
                v-model="newPassword"
                type="password"
                class="field-input"
                :placeholder="settings?.password_required ? '留空则保持当前密码' : '输入访问密码'"
                autocomplete="new-password"
              />
              <small>密码只保护浏览器访问；本机客户端设置窗始终可以直接打开，修改后已登录的浏览器需要重新登录。</small>
            </label>
          </div>
          <p v-if="form.host === '0.0.0.0' && !passwordEnabled && !settings?.password_required" class="settings-warning">
            <UIcon name="i-lucide-triangle-alert" /> 当前监听所有网卡且没有访问密码，同一局域网内的设备可以直接打开图库。
          </p>
          <p v-if="!passwordEnabled && settings?.password_required" class="settings-warning">
            <UIcon name="i-lucide-unlock" /> 保存后会清除密码，局域网内任何人都可以访问。
          </p>

          <div v-if="isDesktopMode" class="settings-row is-stack restart-client-row">
            <div class="settings-label">
              <strong>重启客户端</strong>
              <span>修改监听地址、端口或访问密码后，点这里保存并重启；客户端和内置图库服务会一起重启。</span>
            </div>
            <div class="settings-inline restart-client-actions">
              <span v-if="restartClientNotice" class="restart-client-notice" role="status">
                {{ restartClientNotice }}
              </span>
              <button
                type="button"
                class="ghost-btn"
                :disabled="restartClientBusy || saving"
                @click="requestRestartClient"
              >
                <UIcon
                  :name="restartClientBusy ? 'i-lucide-loader-circle' : 'i-lucide-rotate-cw'"
                  :class="{ 'animate-spin': restartClientBusy }"
                />
                {{ restartClientBusy ? '正在重启…' : '重启客户端' }}
              </button>
            </div>
          </div>
          <p v-if="!isDesktopMode" class="settings-note-line">
            <UIcon name="i-lucide-info" /> 在通用端修改监听地址或端口后，请到客户端「访问与网络」点击“重启客户端”生效。
          </p>
        </div>
      </section>

      <section id="settings-storage" class="settings-section" :class="sectionClass('settings-storage')">
        <div class="settings-section-head">
          <h2>存储与缓存 <span v-if="isDesktopMode" class="settings-scope-tag is-common">通用</span></h2>
          <p>缩略图、压缩包解压缓存以及收藏、删除目录都可以自定义；各类缓存可分别清理，互不影响。</p>
        </div>
        <div class="settings-card">
          <div class="settings-grid">
            <div class="field">
              <span>图片与视频缩略图目录</span>
              <div class="field-browse-row">
                <input v-model="form.thumb_cache_dir" type="text" class="field-input" placeholder="cache/thumbs" />
                <button type="button" class="ghost-btn" @click="openPicker('thumb')"><UIcon name="i-lucide-folder-open" /> 浏览</button>
              </div>
              <small>缩略图根目录，图片写入 images/，视频封面写入 videos/；扫描阶段会校验并补生成缺失的缩略图。</small>
            </div>
            <div class="field">
              <span>压缩包缓存目录</span>
              <div class="field-browse-row">
                <input v-model="form.zip_cache_dir" type="text" class="field-input" placeholder="cache/archives" />
                <button type="button" class="ghost-btn" @click="openPicker('zip')"><UIcon name="i-lucide-folder-open" /> 浏览</button>
              </div>
              <small>压缩包解压原图和封面缓存（covers/）；扫描阶段只读取第一张图生成封面，打开压缩包时才建立完整索引。</small>
            </div>
            <div class="field">
              <span>收藏目录</span>
              <div class="field-browse-row">
                <input v-model="form.favorite_dir" type="text" class="field-input" placeholder="收藏" />
                <button type="button" class="ghost-btn" @click="openPicker('favorite')"><UIcon name="i-lucide-folder-open" /> 浏览</button>
              </div>
              <small>收藏图片时复制一份到这里，原图保留在图库。</small>
            </div>
            <div class="field">
              <span>删除目录</span>
              <div class="field-browse-row">
                <input v-model="form.trash_dir" type="text" class="field-input" placeholder="trash" />
                <button type="button" class="ghost-btn" @click="openPicker('trash')"><UIcon name="i-lucide-folder-open" /> 浏览</button>
              </div>
              <small>删除图片时移动到这里的回收目录。</small>
            </div>
          </div>
          <p v-if="scanBusy" class="settings-warning cache-scan-warning">
            <UIcon name="i-lucide-loader-circle" class="animate-spin" />
            正在扫描目录，缓存清理暂不可用，请等扫描结束后再操作。
          </p>
          <div class="settings-row">
            <div class="settings-label">
              <strong>图片与视频缩略图缓存</strong>
              <span v-if="cache.known">上次统计 {{ cache.image_mb }} MB<template v-if="cache.measured_at">（{{ cache.measured_at }}）</template>，包含 images（图片）和 videos（视频封面）两个子目录。</span>
              <span v-else>尚未统计占用。点击“清空缩略图缓存”时会先统计大小，确认后再清理。</span>
            </div>
            <button type="button" class="ghost-btn is-danger" :disabled="clearingImages || measuringImages || scanBusy" @click="requestClearImageCache">
              <UIcon :name="clearingImages || measuringImages ? 'i-lucide-loader-circle' : 'i-lucide-image-off'" :class="{ 'animate-spin': clearingImages || measuringImages }" />
              {{ measuringImages ? '正在统计…' : '清空缩略图缓存' }}
            </button>
          </div>
          <div class="settings-row">
            <div class="settings-label">
              <strong>失效缓存（源文件已删除或已移出图库）</strong>
              <span>只清理源文件已删除、或所在目录已移出扫描范围的缩略图、压缩包解压缓存和封面；仍在图库里的缓存保留。点击后会先统计可释放空间。</span>
            </div>
            <button type="button" class="ghost-btn is-danger" :disabled="clearingOrphans || measuringOrphans || scanBusy" @click="requestClearOrphanCache">
              <UIcon :name="clearingOrphans || measuringOrphans ? 'i-lucide-loader-circle' : 'i-lucide-eraser'" :class="{ 'animate-spin': clearingOrphans || measuringOrphans }" />
              {{ measuringOrphans ? '正在统计…' : '清理失效缓存' }}
            </button>
          </div>
          <div class="settings-row">
            <div class="settings-label">
              <strong>压缩包缓存</strong>
              <span v-if="cache.known">上次统计 {{ cache.archive_mb }} MB<template v-if="cache.measured_at">（{{ cache.measured_at }}）</template>，包含已打开压缩包的解压原图和旧版封面缩略图。</span>
              <span v-else>尚未统计占用。点击“清空压缩包缓存”时会先统计大小，确认后再清理。</span>
            </div>
            <button type="button" class="ghost-btn is-danger" :disabled="clearingArchive || measuringArchive || scanBusy" @click="requestClearArchiveCache">
              <UIcon :name="clearingArchive || measuringArchive ? 'i-lucide-loader-circle' : 'i-lucide-archive-x'" :class="{ 'animate-spin': clearingArchive || measuringArchive }" />
              {{ measuringArchive ? '正在统计…' : '清空压缩包缓存' }}
            </button>
          </div>
          <div class="settings-row">
            <div class="settings-label">
              <strong>旧路径迁移（临时）</strong>
              <span>把索引里混用 / 和 \ 的旧路径统一成 Windows 路径，并合并重复记录、迁移收藏与最近浏览引用。迁移完成后请执行一次完整扫描。</span>
              <div
                v-if="migratingPaths || normalizePathsFeedback"
                class="migration-feedback"
                :class="migratingPaths ? 'is-progress' : `is-${normalizePathsFeedback?.kind}`"
                role="status"
                aria-live="polite"
              >
                <UIcon
                  :name="migratingPaths ? 'i-lucide-loader-circle' : normalizePathsFeedback?.kind === 'success' ? 'i-lucide-circle-check' : 'i-lucide-triangle-alert'"
                  :class="{ 'animate-spin': migratingPaths }"
                />
                <span>{{ migratingPaths ? '正在迁移旧路径，请稍候…' : normalizePathsFeedback?.message }}</span>
              </div>
            </div>
            <button type="button" class="ghost-btn" :disabled="migratingPaths || scanBusy" @click="requestNormalizePaths">
              <UIcon :name="migratingPaths ? 'i-lucide-loader-circle' : 'i-lucide-wrench'" :class="{ 'animate-spin': migratingPaths }" />
              {{ migratingPaths ? '正在迁移…' : '迁移旧路径' }}
            </button>
          </div>
          <div class="settings-row">
            <div class="settings-label">
              <strong>数据库</strong>
              <span v-if="cache.db">
                上次统计 {{ formatMb(cache.db.file_mb) }} MB<template v-if="cache.db.measured_at">（{{ cache.db.measured_at }}）</template><template v-if="cache.db.free_mb >= 0.1">，其中 {{ formatMb(cache.db.free_mb) }} MB 是可回收的空闲页</template><template v-else>，暂无可回收的空闲页</template>；共 {{ cache.db.media_count }} 条媒体索引。
              </span>
              <span v-else>尚未统计占用。点击“优化数据库”时会先统计当前大小，确认后再优化；SQLite 删除记录后不会自动缩小文件。</span>
            </div>
            <button type="button" class="ghost-btn" :disabled="optimizingDb || measuringDb || scanBusy" @click="requestOptimizeDb">
              <UIcon :name="optimizingDb || measuringDb ? 'i-lucide-loader-circle' : 'i-lucide-database'" :class="{ 'animate-spin': optimizingDb || measuringDb }" />
              {{ measuringDb ? '正在统计…' : optimizingDb ? '正在优化…' : '优化数据库' }}
            </button>
          </div>
        </div>
      </section>

      <section v-if="isDesktopMode" id="settings-video" class="settings-section" :class="sectionClass('settings-video')">
        <div class="settings-section-head">
          <h2>视频与 ffmpeg <span class="settings-scope-tag is-client">客户端</span></h2>
          <p>视频缩略图依赖 ffmpeg。可以自动检测系统 PATH，也可以指定 ffmpeg.exe 的位置。</p>
        </div>
        <div class="settings-card">
          <div class="ffmpeg-status" :class="{ 'is-ok': settings?.has_ffmpeg }">
            <span class="ffmpeg-dot" />
            <div>
              <strong>{{ settings?.has_ffmpeg ? '已检测到 ffmpeg' : '未检测到 ffmpeg' }}</strong>
              <small>
                {{ settings?.ffmpeg_version || '图片浏览不受影响；视频缩略图和时长信息不可用' }}
              </small>
            </div>
          </div>

          <div class="settings-row is-stack">
            <div class="settings-label">
              <strong>ffmpeg 路径</strong>
              <span>留空表示自动从 PATH 或常见安装位置查找。</span>
            </div>
            <div class="path-add">
              <input
                v-model="form.ffmpeg_path"
                type="text"
                class="field-input"
                placeholder="例如 C:\ffmpeg\bin\ffmpeg.exe"
              />
              <button type="button" class="ghost-btn" :disabled="testing" @click="testFfmpeg()">
                <UIcon :name="testing ? 'i-lucide-loader-circle' : 'i-lucide-stethoscope'" :class="{ 'animate-spin': testing }" />
                测试
              </button>
              <button type="button" class="ghost-btn" :disabled="testing" @click="autoDetect">
                <UIcon name="i-lucide-wand-sparkles" /> 自动检测
              </button>
            </div>
            <p v-if="ffmpegResult" class="ffmpeg-result" :class="{ 'is-ok': ffmpegResult.ok }">
              <UIcon :name="ffmpegResult.ok ? 'i-lucide-circle-check' : 'i-lucide-circle-x'" />
              {{ ffmpegResult.message }}
            </p>
          </div>
        </div>
      </section>

      <section v-if="isDesktopMode" id="settings-desktop" class="settings-section" :class="sectionClass('settings-desktop')">
        <div class="settings-section-head">
          <h2>桌面体验 <span class="settings-scope-tag is-client">客户端</span></h2>
          <p>以下选项由桌面壳接管；只对这台电脑生效，不影响浏览器端。</p>
        </div>
        <div class="settings-card">
          <div class="settings-row">
            <div class="settings-label">
              <strong>开机自动启动</strong>
              <span>登录 Windows 后在后台启动图库服务。</span>
            </div>
            <div class="settings-inline">
              <span class="desktop-badge">桌面版</span>
              <ToggleSwitch v-model="form.autostart" label="开机自启动" />
            </div>
          </div>
          <div class="settings-row">
            <div class="settings-label">
              <strong>关闭窗口时最小化到托盘</strong>
              <span>点关闭按钮不退出，服务和扫描继续运行。</span>
            </div>
            <div class="settings-inline">
              <span class="desktop-badge">桌面版</span>
              <ToggleSwitch v-model="form.close_to_tray" label="关闭到托盘" />
            </div>
          </div>
          <div class="settings-row">
            <div class="settings-label">
              <strong>启动时最小化</strong>
              <span>开机自启时不弹出窗口，只显示托盘图标。</span>
            </div>
            <div class="settings-inline">
              <span class="desktop-badge">桌面版</span>
              <ToggleSwitch v-model="form.start_minimized" label="启动时最小化" />
            </div>
          </div>
        </div>
      </section>

      <OldDataImport
        v-if="isDesktopMode && sectionVisible('client')"
        :collapsed="isSectionCollapsed('settings-migrate')"
        scope-label="客户端"
      />

      <section id="settings-about" class="settings-section" :class="sectionClass('settings-about')">
        <div class="settings-section-head">
          <h2>版本与关于 <span v-if="isDesktopMode" class="settings-scope-tag is-common">通用</span></h2>
          <p>检查更新并查看版本信息；自动检查只查询版本，下载与重启始终手动确认。</p>
        </div>
        <div class="settings-card update-card">
          <div class="settings-row">
            <div class="settings-label">
              <strong>检查频率</strong>
              <span>只检查版本，不会自动下载或重启。</span>
            </div>
            <div class="settings-inline">
              <select v-model="form.update_check" class="field-input update-frequency" aria-label="更新检查频率">
                <option value="never">不检查</option>
                <option value="startup">每次启动</option>
                <option value="daily">每天</option>
                <option value="weekly">每周</option>
              </select>
            </div>
          </div>
          <div class="settings-row">
            <div class="settings-label">
              <strong>相屿版本</strong>
              <span v-if="updateInfo">当前 v{{ updateInfo.current }} · GitHub 最新 v{{ updateInfo.latest }}</span>
              <span v-else>当前 v{{ settings?.version || '—' }}</span>
            </div>
            <div class="settings-inline">
              <span v-if="updateInfo?.has_update" class="update-badge">有新版本</span>
              <button type="button" class="ghost-btn" :disabled="updateChecking || updateRestarting" @click="checkUpdate">
                <UIcon :name="updateChecking ? 'i-lucide-loader-circle' : 'i-lucide-refresh-cw'" :class="{ 'animate-spin': updateChecking }" />
                {{ updateChecking ? '检查中…' : '检查更新' }}
              </button>
            </div>
          </div>

          <div v-if="updateInfo?.has_update" class="update-release">
            <div class="update-release-head">
              <div>
                <strong>{{ updateInfo.release_name }}</strong>
                <span v-if="updateInfo.published_at">发布于 {{ updateInfo.published_at.slice(0, 10) }}</span>
              </div>
              <button
                type="button"
                class="ghost-btn update-apply"
                :disabled="updateApplying || updateRestarting || !!updateInfo.busy_reason || !updateInfo.can_self_update"
                @click="requestUpdate"
              >
                <UIcon :name="updateApplying ? 'i-lucide-loader-circle' : 'i-lucide-download'" :class="{ 'animate-spin': updateApplying }" />
                {{ updateApplyLabel }}
              </button>
            </div>
            <p class="update-asset">
              安装包 {{ updateInfo.asset_name || '未找到' }} · {{ formatUpdateSize(updateInfo.asset_size) }}
            </p>
            <p v-if="updateApplying" class="update-progress" aria-live="polite">
              <UIcon name="i-lucide-loader-circle" class="animate-spin" /> {{ updateProgressText }}
            </p>
            <p v-if="!updateInfo.can_self_update && updateInfo.reason" class="settings-warning">
              <UIcon name="i-lucide-triangle-alert" /> {{ updateInfo.reason }}
            </p>
            <pre v-if="updateInfo.notes" class="update-notes">{{ updateInfo.notes }}</pre>
            <a :href="updateInfo.release_url" target="_blank" rel="noreferrer" class="update-link">
              查看 GitHub Release <UIcon name="i-lucide-external-link" />
            </a>
          </div>
          <p v-else-if="updateInfo" class="update-ok">
            <UIcon name="i-lucide-circle-check" /> 已是最新版本
          </p>
          <p v-else class="update-idle">
            尚未检查更新。点击「检查更新」获取 GitHub 最新版本。
          </p>

          <p v-if="updateInfo?.busy_reason" class="settings-warning">
            <UIcon name="i-lucide-loader-circle" class="animate-spin" /> {{ updateInfo.busy_reason }}
          </p>
          <p v-if="updateError" class="settings-warning">
            <UIcon name="i-lucide-triangle-alert" /> {{ updateError }}
          </p>
          <p v-if="updateMessage" class="update-success">
            <UIcon name="i-lucide-circle-check" /> {{ updateMessage }}
          </p>
          <p class="update-note">
            自动检查只查询版本，不会下载、覆盖或重启；下载和重启始终需要点击并二次确认。更新成功后旧版会保留为 <code>相屿.exe.bak</code>；覆盖失败会尝试自动恢复。更新前会检查扫描、压缩包解压和旧数据导入任务；有任务进行中时不会退出或重启。自动覆盖仅支持正式版 <code>相屿.exe</code>。
          </p>

          <div class="about-inline">
            <div class="about-identity">
              <strong>相屿</strong>
              <span>版本 {{ settings?.version }} · Rust + Nuxt UI</span>
              <span class="about-note">本地优先，索引和缩略图都留在本机。</span>
            </div>
            <div class="about-links">
              <NuxtLink v-if="!isDesktopMode" to="/" class="ghost-btn"><UIcon name="i-lucide-images" /> 文件夹图库</NuxtLink>
              <NuxtLink v-if="!isDesktopMode" to="/archives" class="ghost-btn"><UIcon name="i-lucide-archive" /> 压缩包图库</NuxtLink>
              <NuxtLink v-if="!isDesktopMode" to="/favorites" class="ghost-btn"><UIcon name="i-lucide-heart" /> 收藏目录</NuxtLink>
              <button v-else type="button" class="ghost-btn" @click="openGallery">
                <UIcon name="i-lucide-external-link" /> 在浏览器打开图库
              </button>
            </div>
          </div>
        </div>
      </section>

            <div v-if="isDirty" class="settings-savebar is-dirty" aria-live="polite">
        <span>有未保存的修改</span>
        <UButton color="primary" variant="solid" :loading="saving" class="settings-save" @click="save">保存设置</UButton>
      </div>
        </div>
      </div>

      <ConfirmDialog
        :open="scanCancelConfirmOpen"
        title="终止扫描？"
        message="当前扫描会停止在下一个安全位置；已经写入索引和已生成的进度会保留，未处理的文件、扫描队列和失效索引清理不会继续。之后可以重新开始扫描。"
        confirm-label="终止扫描"
        danger
        :busy="scanCancelBusy"
        @cancel="scanCancelConfirmOpen = false"
        @confirm="confirmScanCancel"
      />

      <ConfirmDialog
        :open="confirmImageCacheOpen"
        title="清空缩略图缓存？"
        :message="imageCacheMessage"
        confirm-label="清空缩略图缓存"
        danger
        :busy="clearingImages"
        @cancel="confirmImageCacheOpen = false"
        @confirm="confirmClearImageCache"
      />

      <ConfirmDialog
        :open="confirmOrphanCacheOpen"
        title="清理失效缓存？"
        :message="orphanCacheMessage"
        confirm-label="清理失效缓存"
        danger
        :busy="clearingOrphans"
        @cancel="confirmOrphanCacheOpen = false"
        @confirm="confirmClearOrphanCache"
      />

      <ConfirmDialog
        :open="confirmArchiveCacheOpen"
        title="清空压缩包缓存？"
        :message="archiveCacheMessage"
        confirm-label="清空压缩包缓存"
        danger
        :busy="clearingArchive"
        @cancel="confirmArchiveCacheOpen = false"
        @confirm="confirmClearArchiveCache"
      />

      <ConfirmDialog
        :open="confirmOptimizeDbOpen"
        title="优化数据库？"
        :message="dbOptimizeMessage"
        confirm-label="开始优化"
        :busy="optimizingDb"
        @cancel="confirmOptimizeDbOpen = false"
        @confirm="confirmOptimizeDb"
      />

      <ConfirmDialog
        :open="confirmNormalizePathsOpen"
        :title="normalizePathsDialogTitle"
        :message="normalizePathsDialogMessage"
        :confirm-label="normalizePathsConfirmLabel"
        :cancel-label="normalizePathsResult?.kind === 'error' ? '关闭' : '取消'"
        :busy="migratingPaths"
        busy-label="迁移中…"
        :danger="normalizePathsResult?.kind === 'error'"
        :success="normalizePathsResult?.kind === 'success'"
        :show-cancel="normalizePathsResult?.kind !== 'success'"
        @cancel="closeNormalizePathsDialog"
        @confirm="confirmNormalizePaths"
      />

      <UpdateDialog
        :open="updateConfirmOpen"
        :current="updateInfo?.current || settings?.version || ''"
        :latest="updateInfo?.latest || ''"
        :release-name="updateInfo?.release_name"
        :published-at="updateInfo?.published_at"
        :asset-name="updateInfo?.asset_name"
        :asset-size="updateInfo?.asset_size"
        :applying="updateApplying"
        :restarting="updateRestarting"
        :progress="updateProgress"
        :error="updateError"
        :success-message="updateMessage"
        @cancel="updateConfirmOpen = false"
        @confirm="confirmUpdate"
      />

      <ConfirmDialog
        :open="restartConfirmOpen"
        title="重启客户端？"
        :message="restartConfirmMessage"
        confirm-label="保存并重启"
        :busy="restartClientBusy"
        @cancel="restartConfirmOpen = false"
        @confirm="confirmRestartClient"
      />

      <ConfirmDialog
        :open="refreshConfirmOpen"
        title="刷新配置？"
        message="当前有未保存的修改，刷新会丢弃这些修改，并从服务端重新读取最新配置。"
        confirm-label="刷新配置"
        :busy="refreshing"
        @cancel="refreshConfirmOpen = false"
        @confirm="confirmRefreshConfig"
      />

      <ConfirmDialog
        :open="leaveConfirmOpen"
        title="有未保存的修改"
        message="离开当前页面后，这些修改会丢失。你可以先返回保存，或放弃本次修改并离开。"
        confirm-label="放弃并离开"
        cancel-label="返回保存"
        danger
        @cancel="cancelLeave"
        @confirm="confirmLeave"
      />

      <UModal
        v-model:open="historyOpen"
        title="自动扫描历史"
        :ui="{
          content: 'history-modal max-w-2xl',
          body: 'history-modal-body'
        }"
      >
        <template #body>
          <div class="history-panel">
            <div class="history-filter">
              <select v-model="historyRootKey" class="field-input" aria-label="按扫描目录筛选">
                <option value="">全部目录</option>
                <option
                  v-for="(record, key) in autoScan?.records ?? {}"
                  :key="key"
                  :value="key"
                >
                  {{ record.path || key }}
                </option>
              </select>
              <span>最近 {{ historyRows.length }} 条</span>
            </div>
            <p v-if="!historyRows.length" class="path-empty">还没有自动扫描记录。执行过自动扫描后会在这里显示。</p>
            <div v-else class="history-table">
              <div v-for="(row, index) in historyRows" :key="index" class="history-row">
                <span class="history-time">{{ fmtFullTime(row.at) }}</span>
                <span class="history-path" :title="row.path">{{ row.path }}</span>
                <span class="history-badge" :class="row.result">{{ historyResultLabel(row.result) }}</span>
                <span class="history-trigger">{{ historyTriggerLabel(row.trigger) }}</span>
                <span class="history-duration">{{ fmtDuration(row.ms) }}</span>
                <span class="history-note" :title="row.note">{{ row.note || '—' }}</span>
              </div>
            </div>
          </div>
        </template>
      </UModal>

      <DirectoryPicker
        :open="pickerOpen"
        :initial-path="pickerInitialPath"
        @close="pickerOpen = false"
        @select="applyPicked"
      />
    </template>
  </div>
</template>
