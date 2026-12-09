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
  taken_at: string | null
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
  slideshow_interval_ms: number
  slideshow_animation: string
  thumb_size: number
  preview_size: number
  thumb_quality: number
  thumb_render_version: string
  detail_show_original: boolean
  has_ffmpeg: boolean
  ffmpeg_path: string
  show_file_name: boolean
  show_file_size: boolean
  show_dimensions: boolean
  show_taken_at: boolean
  show_folder: boolean
  lightbox_show_file_name: boolean
  lightbox_show_file_size: boolean
  lightbox_show_dimensions: boolean
  lightbox_show_taken_at: boolean
  lightbox_show_folder: boolean
  version: string
}

export type GalleryView = 'all' | 'image' | 'video' | 'live' | 'favorite' | 'groups' | 'timeline'

export interface ListDisplay {
  name: boolean
  size: boolean
  dimensions: boolean
}

const LIST_DISPLAY_KEY = 'gallery.list.display'
const CONFIG_SYNC_KEY = 'gallery.config.revision'
const CONFIG_SYNC_CHANNEL = 'gallery.config'
let displayPersistenceReady = false
let configSyncReady = false

const DEFAULT_CONFIG: ClientConfig = {
  page_size: 60,
  sort_key: 'mtime',
  sort_dir: 'desc',
  gallery_image_mode: 'thumb',
  image_layout: 'masonry',
  slideshow_interval_ms: 3000,
  slideshow_animation: 'fade',
  thumb_size: 1024,
  preview_size: 1600,
  thumb_quality: 85,
  thumb_render_version: 'v4',
  detail_show_original: true,
  has_ffmpeg: false,
  ffmpeg_path: '',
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

export function useGallery() {
  const api = useApi()
  const view = useState<GalleryView>('gallery.view', () => 'all')
  const folder = useState<string>('gallery.folder', () => '')
  const treeMode = useState<boolean>('gallery.treeMode', () => true)
  const search = useState<string>('gallery.search', () => '')
  const sort = useState<string>('gallery.sort', () => 'mtime')
  const dir = useState<string>('gallery.dir', () => 'desc')
  const items = useState<PhotoItem[]>('gallery.items', () => [])
  const total = useState<number>('gallery.total', () => 0)
  const loading = useState<boolean>('gallery.loading', () => true)
  const hasMore = useState<boolean>('gallery.hasMore', () => false)
  const page = useState<number>('gallery.page', () => 1)
  const columns = useState<number>('gallery.columns', () => initialColumns())
  const timelineExclude = useState<string[]>('gallery.timelineExclude', () => [])
  const timelineWindowTo = useState<string>('gallery.timelineWindowTo', () => '')
  const clientConfig = useState<ClientConfig>('app.clientConfig', () => ({ ...DEFAULT_CONFIG }))
  const configLoaded = useState<boolean>('app.clientConfig.loaded', () => false)
  const listDisplay = useState<ListDisplay>('gallery.listDisplay', () => ({
    name: true,
    size: true,
    dimensions: true
  }))
  const listDisplayTouched = useState<boolean>('gallery.listDisplayTouched', () => false)
  const pageSize = computed(() => clientConfig.value.page_size || DEFAULT_CONFIG.page_size)
  const pageCount = computed(() => Math.max(1, Math.ceil(total.value / pageSize.value)))
  let seq = 0

  if (import.meta.client) {
    watch(columns, (v) => localStorage.setItem('gallery.columns', String(v)))
    if (!displayPersistenceReady) {
      displayPersistenceReady = true
      try {
        const raw = localStorage.getItem(LIST_DISPLAY_KEY)
        if (raw) {
          const saved = JSON.parse(raw)
          listDisplay.value.name = saved.name !== false
          listDisplay.value.size = saved.size !== false
          listDisplay.value.dimensions = saved.dimensions !== false
          listDisplayTouched.value = true
        }
      } catch {
        // 本地显示偏好损坏时继续使用设置页默认值
      }
      watch(
        listDisplay,
        (value) => localStorage.setItem(LIST_DISPLAY_KEY, JSON.stringify(value)),
        { deep: true }
      )
      watch(
        () => clientConfig.value,
        (config) => {
          if (listDisplayTouched.value) return
          listDisplay.value.name = config.show_file_name !== false
          listDisplay.value.size = config.show_file_size !== false
          listDisplay.value.dimensions = config.show_dimensions !== false
        },
        { deep: true, immediate: true }
      )
    }
  }

  function markDisplayTouched() {
    listDisplayTouched.value = true
  }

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
    const firstLoad = !configLoaded.value
    try {
      const data = await api<ClientConfig>('/api/config')
      clientConfig.value = { ...DEFAULT_CONFIG, ...data }
      if (!['crop', 'contain', 'masonry'].includes(clientConfig.value.image_layout)) {
        clientConfig.value.image_layout = DEFAULT_CONFIG.image_layout
      }
      const slideshowInterval = Number(clientConfig.value.slideshow_interval_ms)
      clientConfig.value.slideshow_interval_ms = Number.isFinite(slideshowInterval)
        ? Math.max(300, Math.round(slideshowInterval))
        : DEFAULT_CONFIG.slideshow_interval_ms
      if (!['none', 'fade'].includes(clientConfig.value.slideshow_animation)) {
        clientConfig.value.slideshow_animation = DEFAULT_CONFIG.slideshow_animation
      }
      if (firstLoad) {
        if (['mtime', 'taken_at', 'name', 'size'].includes(clientConfig.value.sort_key)) {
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
    return clientConfig.value
  }

  async function load(reset = true, limitOverride?: number) {
    const my = ++seq
    if (!reset && (!hasMore.value || loading.value)) return
    loading.value = true
    try {
      await ensureConfig()
      const limit = limitOverride ?? pageSize.value
      const offset = reset ? 0 : items.value.length
      const data = await api<{
        items: PhotoItem[]
        total: number
        has_more: boolean
      }>('/api/photos', {
        query: {
          view: view.value,
          folder: folder.value || undefined,
          tree: treeMode.value ? 1 : 0,
          search: search.value.trim() || undefined,
          sort: sort.value,
          dir: dir.value,
          exclude: view.value === 'timeline' && timelineExclude.value.length
            ? timelineExclude.value.join('|')
            : undefined,
          to: view.value === 'timeline' && timelineWindowTo.value
            ? timelineWindowTo.value
            : undefined,
          offset,
          limit
        }
      })
      if (my !== seq) return
      if (reset) {
        items.value = data.items
        page.value = 1
      } else {
        items.value.push(...data.items)
        page.value += 1
      }
      total.value = data.total
      hasMore.value = data.has_more
    } finally {
      if (my === seq) loading.value = false
    }
  }

  async function reload() {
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

  async function refreshCurrentPage() {
    await load(true, Math.max(items.value.length, pageSize.value))
  }

  async function loadMore() {
    if (!hasMore.value || loading.value) return
    await load(false)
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
    treeMode.value = true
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

  function thumbUrl(item: PhotoItem) {
    // thumb_key 只跟随源文件变化；把渲染参数版本一起放进 URL，改宽度/质量后
    // 浏览器会把它当成新资源，不会继续命中一年期的 immutable 旧图缓存。
    return `/api/media/${item.id}/thumb?v=${encodeURIComponent(`${item.thumb_key}-${thumbRenderVersion()}`)}`
  }

  function previewUrl(item: PhotoItem) {
    return `/api/media/${item.id}/preview?v=${encodeURIComponent(`${item.thumb_key}-${thumbRenderVersion()}`)}`
  }

  function fileUrl(item: PhotoItem, download = false) {
    return `/api/media/${item.id}/file${download ? '?dl=1' : ''}`
  }

  return {
    view,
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
    pageSize,
    pageCount,
    columns,
    clientConfig,
    listDisplay,
    markDisplayTouched,
    ensureConfig,
    load,
    reload,
    refreshCurrentPage,
    loadMore,
    setTimelineExclude,
    countTimelineRange,
    loadTimelineWindow,
    fetchTimelineBuckets,
    timelineWindowTo,
    setView,
    setFolder,
    setTreeMode,
    setSort,
    toggleDir,
    thumbUrl,
    previewUrl,
    fileUrl
  }
}
