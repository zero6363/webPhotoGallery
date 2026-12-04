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

export interface ClientConfig {
  page_size: number
  thumb_size: number
  preview_size: number
  thumb_quality: number
  has_ffmpeg: boolean
  ffmpeg_path: string
  version: string
}

export type GalleryView = 'all' | 'image' | 'video' | 'live' | 'favorite' | 'groups' | 'timeline'

const DEFAULT_CONFIG: ClientConfig = {
  page_size: 60,
  thumb_size: 1024,
  preview_size: 1600,
  thumb_quality: 85,
  has_ffmpeg: false,
  ffmpeg_path: '',
  version: ''
}

function initialColumns() {
  if (!import.meta.client) return 5
  const saved = Number(localStorage.getItem('gallery.columns') || 0)
  if (saved >= 2 && saved <= 10) return saved
  const w = window.innerWidth
  if (w < 640) return 2
  if (w < 1024) return 3
  if (w < 1280) return 4
  return 5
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
  const clientConfig = useState<ClientConfig>('app.clientConfig', () => ({ ...DEFAULT_CONFIG }))
  const configLoaded = useState<boolean>('app.clientConfig.loaded', () => false)
  const pageSize = computed(() => clientConfig.value.page_size || DEFAULT_CONFIG.page_size)
  const pageCount = computed(() => Math.max(1, Math.ceil(total.value / pageSize.value)))
  let seq = 0

  if (import.meta.client) {
    watch(columns, (v) => localStorage.setItem('gallery.columns', String(v)))
  }

  async function ensureConfig(force = false) {
    if (configLoaded.value && !force) return clientConfig.value
    try {
      const data = await api<ClientConfig>('/api/config')
      clientConfig.value = { ...DEFAULT_CONFIG, ...data }
      configLoaded.value = true
    } catch {
      // 后端未启动时保留默认值，页面会显示空状态
    }
    return clientConfig.value
  }

  async function load(reset = true) {
    const my = ++seq
    if (!reset && (!hasMore.value || loading.value)) return
    loading.value = true
    try {
      await ensureConfig()
      const limit = pageSize.value
      const offset = reset ? (page.value - 1) * limit : items.value.length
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
          offset,
          limit
        }
      })
      if (my !== seq) return
      if (reset) items.value = data.items
      else items.value.push(...data.items)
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

  async function goToPage(next: number) {
    const target = Math.min(Math.max(1, Math.trunc(next) || 1), pageCount.value)
    if (target === page.value && items.value.length) return
    page.value = target
    await load(true)
  }

  async function refreshCurrentPage() {
    await load(true)
    const max = pageCount.value
    if (page.value > max) {
      page.value = max
      await load(true)
    }
  }

  async function loadMore() {
    if (!hasMore.value || loading.value) return
    await goToPage(page.value + 1)
  }

  async function setView(next: GalleryView) {
    view.value = next
    page.value = 1
    await load(true)
  }

  async function setFolder(next: string) {
    folder.value = next
    page.value = 1
    await load(true)
  }

  function setTreeMode(next: boolean) {
    treeMode.value = next
    page.value = 1
    return load(true)
  }

  function setSort(next: string) {
    sort.value = next
    page.value = 1
    return load(true)
  }

  function toggleDir() {
    dir.value = dir.value === 'asc' ? 'desc' : 'asc'
    page.value = 1
    return load(true)
  }

  function thumbUrl(item: PhotoItem) {
    return `/api/media/${item.id}/thumb?v=${encodeURIComponent(item.thumb_key)}`
  }

  function previewUrl(item: PhotoItem) {
    return `/api/media/${item.id}/preview?v=${encodeURIComponent(item.thumb_key)}`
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
    ensureConfig,
    load,
    reload,
    goToPage,
    refreshCurrentPage,
    loadMore,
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
