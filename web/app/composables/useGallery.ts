export interface PhotoItem {
  id: number
  name: string
  folder: string
  kind: 'image' | 'video'
  is_live: boolean
  width: number
  height: number
  size: number
  mtime: number
  /// 文件创建时间（Unix 秒）。拍摄时间已下线，时间维度只有创建与修改。
  created_at: number
  duration: number | null
  thumb_key: string
  is_favorite: boolean
}

export interface TimelineBucket {
  key: string
  count: number
}

export interface ClientConfig {
  page_size: number
  sort_key: string
  sort_dir: string
  gallery_image_mode: string
  image_layout: string
  /// 图片之间的间距（像素），0 表示无间距
  grid_gap: number
  /// 图库卡片圆角（像素），0 表示直角
  grid_radius: number
  slideshow_interval_ms: number
  slideshow_animation: string
  thumb_size: number
  preview_size: number
  thumb_quality: number
  thumb_render_version: string
  detail_show_original: boolean
  has_ffmpeg: boolean
  ffmpeg_path: string
  /// 是否启用访问密码；只从配置读取，不需要额外探测认证接口。
  password_enabled: boolean
  show_file_name: boolean
  show_file_size: boolean
  show_dimensions: boolean
  show_taken_at: boolean
  show_folder: boolean
  lightbox_show_file_name: boolean
  lightbox_show_file_size: boolean
  lightbox_show_dimensions: boolean
  /// 列表卡片是否显示时间（修改时间）
  lightbox_show_taken_at: boolean
  /// 灯箱详情是否显示修改时间 / 创建时间
  lightbox_show_created_at: boolean
  lightbox_show_folder: boolean
  version: string
}

export type GalleryMediaFilter = 'all' | 'image' | 'video' | 'live'
export type GalleryDisplayMode = 'grid' | 'timeline'
export type GalleryView = GalleryMediaFilter | 'favorite' | 'groups'

export interface ListDisplay {
  name: boolean
  size: boolean
  dimensions: boolean
}

const CONFIG_SYNC_KEY = 'gallery.config.revision'
const CONFIG_SYNC_CHANNEL = 'gallery.config'
let configSyncReady = false

const DEFAULT_CONFIG: ClientConfig = {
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
  thumb_render_version: 'v4',
  detail_show_original: true,
  has_ffmpeg: false,
  ffmpeg_path: '',
  password_enabled: false,
  show_file_name: true,
  show_file_size: true,
  show_dimensions: true,
  show_taken_at: true,
  show_folder: true,
  lightbox_show_file_name: true,
  lightbox_show_file_size: true,
  lightbox_show_dimensions: true,
  lightbox_show_taken_at: false,
  lightbox_show_folder: false,
  version: ''
}

function initialColumns() {
  if (!import.meta.client) return 5
  const w = window.innerWidth
  const saved = Number(localStorage.getItem('gallery.columns') || 0)
  if (saved >= 1) return Math.min(saved, 16)
  if (w < 640) return 2
  if (w < 1000) return 2
  if (w < 1320) return 3
  return 4
}

export function notifyGalleryConfigChanged() {
  if (!import.meta.client) return
  try {
    localStorage.setItem(CONFIG_SYNC_KEY, String(Date.now()))
  } catch {
    // 本地存储不可用时仍依赖窗口重新获得焦点时拉取配置
  }
  if (typeof BroadcastChannel === 'undefined') return
  try {
    const channel = new BroadcastChannel(CONFIG_SYNC_CHANNEL)
    channel.postMessage('config-changed')
    channel.close()
  } catch {
    // 忽略不支持跨窗口广播的环境
  }
}

/// 同一时刻只保留一个公开配置请求；SSR 关闭，模块级 Promise 只在客户端共享。
let configInFlight: Promise<void> | null = null

export function useGallery() {
  const api = useApi()
  const view = useState<GalleryView>('gallery.view', () => 'all')
  const displayMode = useState<GalleryDisplayMode>('gallery.displayMode', () => 'grid')
  // 兼容旧版本把时间线当作媒体 tab 的状态。
  if ((view.value as string) === 'timeline') {
    view.value = 'all'
    displayMode.value = 'timeline'
  }
  const folder = useState<string>('gallery.folder', () => '')
  const treeMode = useState<boolean>('gallery.treeMode', () => true)
  const search = useState<string>('gallery.search', () => '')
  const sort = useState<string>('gallery.sort', () => 'mtime')
  const dir = useState<string>('gallery.dir', () => 'desc')
  const timelineExclude = useState<string[]>('gallery.timelineExclude', () => [])
  const timelineWindowTo = useState<string>('gallery.timelineWindowTo', () => '')
  const clientConfig = useState<ClientConfig>('app.clientConfig', () => ({ ...DEFAULT_CONFIG }))
  const configLoaded = useState<boolean>('app.clientConfig.loaded', () => false)
  // 默认排序只应用一次：ensureConfig 会被多个调用方并发触发，force=true 还会绕过
  // in-flight 去重；若每个 task 都用 firstLoad 判定，晚完成的 task 会把 URL 里已
  // 应用的 sort/dir 覆盖回服务端默认。用一次性闸门与请求次数解耦。
  const sortDefaultsApplied = useState<boolean>('app.sortDefaultsApplied', () => false)
  const pageSize = computed(() => clientConfig.value.page_size || DEFAULT_CONFIG.page_size)
  const columns = useListColumns('gallery.columns', initialColumns)

  // 分页骨架统一走 usePagedList，这里只描述“请求怎么发”。
  const paged = usePagedList<PhotoItem>({
    key: 'gallery',
    pageSize,
    initialLoading: true,
    beforeLoad: () => ensureConfig(),
    cursor: (list) => {
      // 时间线有独立的分页游标；这里只给网格/瀑布流的触底追加用。
      if (displayMode.value === 'timeline') return undefined
      const last = list[list.length - 1]
      if (!last) return undefined
      const value =
        sort.value === 'name'
          ? last.name
          : sort.value === 'size'
            ? last.size
            : sort.value === 'created_at'
              ? last.created_at
              : last.mtime
      return { value, id: last.id }
    },
    request: ({ offset, limit, cursor, countRows }) =>
      api<{ items: PhotoItem[]; total: number; has_more: boolean }>('/api/photos', {
        query: {
          view: view.value,
          mode: displayMode.value === 'timeline' ? 'timeline' : undefined,
          folder: folder.value || undefined,
          tree: treeMode.value ? 1 : 0,
          search: search.value.trim() || undefined,
          sort: sort.value,
          dir: dir.value,
          exclude:
            displayMode.value === 'timeline' && timelineExclude.value.length
              ? timelineExclude.value.join('|')
              : undefined,
          to:
            displayMode.value === 'timeline' && timelineWindowTo.value
              ? timelineWindowTo.value
              : undefined,
          offset: cursor ? 0 : offset,
          limit,
          cursor_value: cursor?.value,
          cursor_id: cursor?.id,
          // 只有第一页需要精确总数；后续翻页用 limit+1 判断 has_more。
          count: cursor ? 0 : countRows || offset === 0 ? 1 : 0
        }
      })
  })
  const { items, total, loading, hasMore, page, startPage, pageCount, load, reload, loadPage, loadMore, refreshWindow } =
    paged

  if (import.meta.client && !configSyncReady) {
    configSyncReady = true
    const refreshConfig = () => {
      void ensureConfig(true)
    }
    const refreshWhenVisible = () => {
      if (!document.hidden) refreshConfig()
    }
    window.addEventListener('focus', refreshConfig)
    document.addEventListener('visibilitychange', refreshWhenVisible)
    window.addEventListener('storage', (event) => {
      if (event.key === CONFIG_SYNC_KEY) refreshConfig()
    })
    if (typeof BroadcastChannel !== 'undefined') {
      try {
        const configChannel = new BroadcastChannel(CONFIG_SYNC_CHANNEL)
        configChannel.onmessage = refreshConfig
      } catch {
        // 跨窗口广播不可用时仍由焦点与可见性事件刷新
      }
    }
  }

  async function ensureConfig(force = false) {
    if (configLoaded.value && !force) return clientConfig.value
    // 首页会同时有认证、目录树、扫描弹窗等多个调用方；并发时共享同一个
    // 请求，避免一次打开页面就发 3~5 个 /api/config，占满连接后又互相排队。
    if (!force && configInFlight) {
      await configInFlight
      return clientConfig.value
    }
    const task = (async () => {
      const firstLoad = !configLoaded.value
      try {
        const data = await api<ClientConfig>('/api/config')
        clientConfig.value = { ...DEFAULT_CONFIG, ...data }
        if (!['crop', 'contain', 'masonry', 'justified'].includes(clientConfig.value.image_layout)) {
          clientConfig.value.image_layout = DEFAULT_CONFIG.image_layout
        }
        const slideshowInterval = Number(clientConfig.value.slideshow_interval_ms)
        clientConfig.value.slideshow_interval_ms = Number.isFinite(slideshowInterval)
          ? Math.max(300, Math.round(slideshowInterval))
          : DEFAULT_CONFIG.slideshow_interval_ms
        if (!['none', 'fade'].includes(clientConfig.value.slideshow_animation)) {
          clientConfig.value.slideshow_animation = DEFAULT_CONFIG.slideshow_animation
        }
        // 默认排序只在"首次成功拿到配置且尚未应用过"时写入一次；
        // 之后的并发/force 重新加载一律不再覆盖，避免冲掉 URL 已应用的排序。
        if (firstLoad && !sortDefaultsApplied.value) {
          sortDefaultsApplied.value = true
          if (['mtime', 'created_at', 'name', 'size'].includes(clientConfig.value.sort_key)) {
            sort.value = clientConfig.value.sort_key
          }
          if (['asc', 'desc'].includes(clientConfig.value.sort_dir)) {
            dir.value = clientConfig.value.sort_dir
          }
        }
        configLoaded.value = true
      } catch {
        // 后端未启动时保留默认值，页面会显示空状态
      }
    })()
    if (!force) configInFlight = task
    try {
      await task
    } finally {
      if (configInFlight === task) configInFlight = null
    }
    return clientConfig.value
  }

  async function setDisplayMode(next: GalleryDisplayMode) {
    if (displayMode.value === next) return
    displayMode.value = next
    timelineExclude.value = []
    timelineWindowTo.value = ''
    page.value = 1
    await load(true)
  }

  function setTimelineExclude(ranges: string[]) {
    timelineExclude.value = [...ranges]
  }

  async function countTimelineRange(from: string, to: string) {
    await ensureConfig()
    const data = await api<{ total: number }>('/api/photos', {
      query: {
        view: view.value,
        folder: folder.value || undefined,
        tree: treeMode.value ? 1 : 0,
        search: search.value.trim() || undefined,
        sort: sort.value,
        dir: dir.value,
        from,
        to,
        offset: 0,
        limit: 1
      }
    })
    return data.total
  }

  async function loadTimelineWindow(to: string) {
    timelineWindowTo.value = to.trim()
    timelineExclude.value = []
    page.value = 1
    await load(true)
  }

  /**
   * 时间线的局部切片：offset 仍然以“当前过滤条件下的完整序列”为基准，
   * 但不会经过 usePagedList 的页码游标。折叠/展开一个分组时只替换
   * 该分组之后的尾部，不再从第一张开始重拉整段。
   */
  async function fetchTimelineSlice(
    offset: number,
    limit: number,
    cursor?: { mtime: number; id: number }
  ) {
    await ensureConfig()
    return api<{ items: PhotoItem[]; total: number; has_more: boolean }>('/api/photos', {
      query: {
        view: view.value,
        mode: 'timeline',
        folder: folder.value || undefined,
        tree: treeMode.value ? 1 : 0,
        search: search.value.trim() || undefined,
        sort: sort.value,
        dir: dir.value,
        exclude: timelineExclude.value.length ? timelineExclude.value.join('|') : undefined,
        to: timelineWindowTo.value || undefined,
        offset: cursor ? 0 : offset,
        limit,
        cursor_mtime: cursor?.mtime,
        cursor_id: cursor?.id,
        count: !cursor && offset === 0 ? 1 : 0
      }
    })
  }

  async function fetchTimelineBuckets(hourDetail: boolean) {
    await ensureConfig()
    return api<{
      items: TimelineBucket[]
      total: number
      oldest: string | null
      newest: string | null
    }>('/api/timeline', {
      query: {
        view: view.value,
        folder: folder.value || undefined,
        tree: treeMode.value ? 1 : 0,
        search: search.value.trim() || undefined,
        hour: hourDetail ? 1 : 0
      }
    })
  }

  /**
   * 原地刷新“当前窗口”：从窗口第一页取回相同数量，强制 COUNT(*)，
   * 批量删除/移动后不回第 1 页。窗口起点由页面传 startPage 决定。
   */
  async function refreshCurrentPage(start = startPage.value, size = items.value.length) {
    await refreshWindow(start, Math.max(size, pageSize.value))
  }

  async function setView(next: GalleryView) {
    view.value = next
    timelineExclude.value = []
    timelineWindowTo.value = ''
    page.value = 1
    await load(true)
  }

  async function setFolder(next: string) {
    folder.value = next
    timelineExclude.value = []
    timelineWindowTo.value = ''
    page.value = 1
    await load(true)
  }

  function setTreeMode(next: boolean) {
    treeMode.value = next
    timelineExclude.value = []
    timelineWindowTo.value = ''
    page.value = 1
    return load(true)
  }

  function setSort(next: string) {
    sort.value = next
    timelineExclude.value = []
    timelineWindowTo.value = ''
    page.value = 1
    return load(true)
  }

  function toggleDir() {
    dir.value = dir.value === 'asc' ? 'desc' : 'asc'
    timelineExclude.value = []
    timelineWindowTo.value = ''
    page.value = 1
    return load(true)
  }

  function thumbRenderVersion() {
    const config = clientConfig.value
    return (
      config.thumb_render_version ||
      `v4|${config.thumb_size}|${config.thumb_quality}|${config.preview_size}`
    )
  }

  function thumbUrl(item: PhotoItem, width?: number) {
    // thumb_key 只跟随源文件变化；把渲染参数版本一起放进 URL，改宽度/质量后
    // 浏览器会把它当成新资源，不会继续命中一年期的 immutable 旧图缓存。
    const size = width ? `&w=${Math.round(width)}` : ''
    return `/api/media/${item.id}/thumb?v=${encodeURIComponent(`${item.thumb_key}-${thumbRenderVersion()}`)}${size}`
  }

  function previewUrl(item: PhotoItem) {
    return `/api/media/${item.id}/preview?v=${encodeURIComponent(`${item.thumb_key}-${thumbRenderVersion()}`)}`
  }

  function fileUrl(item: PhotoItem, download = false) {
    // 原图 URL 带 thumb_key 版本：源文件变化后 URL 变化，浏览器可以安全地
    // 长时间缓存，重复浏览同一张图不再反复读机械盘；下载仍走 no-store。
    const version = item.thumb_key ? `v=${encodeURIComponent(item.thumb_key)}` : ''
    const query = [version, download ? 'dl=1' : ''].filter(Boolean).join('&')
    return `/api/media/${item.id}/file${query ? `?${query}` : ''}`
  }

  function liveVideoUrl(item: PhotoItem) {
    const version = item.thumb_key ? `?v=${encodeURIComponent(item.thumb_key)}` : ''
    return `/api/media/${item.id}/live-video${version}`
  }

  return {
    view,
    displayMode,
    folder,
    treeMode,
    search,
    sort,
    dir,
    items,
    total,
    loading,
    hasMore,
    page,
    startPage,
    pageSize,
    pageCount,
    columns,
    clientConfig,
    ensureConfig,
    load,
    loadPage,
    reload,
    refreshCurrentPage,
    refreshWindow,
    loadMore,
    setTimelineExclude,
    countTimelineRange,
    loadTimelineWindow,
    fetchTimelineSlice,
    fetchTimelineBuckets,
    timelineWindowTo,
    setView,
    setDisplayMode,
    setFolder,
    setTreeMode,
    setSort,
    toggleDir,
    thumbUrl,
    previewUrl,
    fileUrl,
    liveVideoUrl
  }
}
