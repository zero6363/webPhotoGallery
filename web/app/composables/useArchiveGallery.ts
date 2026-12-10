import type { ClientConfig } from './useGallery'

export interface ArchiveItem {
  id: number
  name: string
  path: string
  folder: string
  size: number
  mtime: number
  entry_count: number
  image_count: number
  indexed: boolean
  fingerprint: string
  cover?: string | null
  cover_width?: number
  cover_height?: number
  preview_entries?: number[]
  cache_ready: boolean
  progress?: { last_index: number; updated_at: string } | null
}

export interface ArchiveEntry {
  index: number
  name: string
  size: number
  is_image: boolean
  width: number
  height: number
  taken_at: string | null
  mtime: number
  is_favorite?: boolean
}

export interface ArchiveCacheInfo {
  ready: boolean
  path: string
  files: number
  bytes: number
}

export interface ArchiveProgress {
  running: boolean
  queued: boolean
  queue_position: number
  queue_len: number
  done: number
  total: number
  bytes_done: number
  bytes_total: number
  current: string | null
  error?: string | null
  started_at: string | null
  finished_at?: string | null
}

export interface ArchiveCacheStatus {
  ready: boolean
  cache: ArchiveCacheInfo | null
  progress: ArchiveProgress | null
  error?: string | null
}

export interface ArchiveDetail extends ArchiveItem {
  cover: string | null
  entries: ArchiveEntry[]
  cache: ArchiveCacheInfo | null
  cache_progress?: ArchiveProgress | null
  cache_error?: string | null
  progress: { last_index: number; updated_at: string } | null
  message?: string
}

export function useArchiveGallery() {
  const api = useApi()
  const shared = useGallery()
  const folder = useState<string>('archive.folder', () => '')
  const treeMode = useState<boolean>('archive.treeMode', () => true)
  const search = useState<string>('archive.search', () => '')
  const sort = useState<string>('archive.sort', () => 'mtime')
  const dir = useState<string>('archive.dir', () => 'desc')
  const items = useState<ArchiveItem[]>('archive.items', () => [])
  const featured = useState<ArchiveItem | null>('archive.featured', () => null)
  const total = useState<number>('archive.total', () => 0)
  const regularTotal = useState<number>('archive.regularTotal', () => 0)
  const loading = useState<boolean>('archive.loading', () => false)
  const hasMore = useState<boolean>('archive.hasMore', () => false)
  const page = useState<number>('archive.page', () => 1)
  const recentArchiveId = useState<number | null>('archive.recentId', () => null)
  const pageSize = computed(() => shared.clientConfig.value.page_size || 60)
  const pageCount = computed(() =>
    Math.max(1, Math.ceil(regularTotal.value / pageSize.value))
  )
  let configLoaded = false
  let seq = 0

  async function ensureConfig() {
    if (configLoaded) return
    try {
      const data = await api<Partial<ClientConfig>>('/api/config')
      if (!shared.clientConfig.value.version) {
        shared.clientConfig.value = { ...shared.clientConfig.value, ...data }
      }
      // 压缩包库没有条目级拍摄时间。设置为拍摄时间时回退文件名。
      if (data.sort_key === 'taken_at') {
        sort.value = 'name'
      } else if (data.sort_key && ['mtime', 'name', 'size'].includes(data.sort_key)) {
        sort.value = data.sort_key
      }
      if (data.sort_dir && ['asc', 'desc'].includes(data.sort_dir)) {
        dir.value = data.sort_dir
      }
      configLoaded = true
    } catch {
      // 后端未启动时保留默认排序。
    }
  }

  async function load(reset = true) {
    const my = ++seq
    if (!reset && (!hasMore.value || loading.value)) return
    loading.value = true
    try {
      await ensureConfig()
      const offset = reset ? (page.value - 1) * pageSize.value : page.value * pageSize.value
      const data = await api<{
        featured?: ArchiveItem | null
        items: ArchiveItem[]
        total: number
        regular_total?: number
        has_more: boolean
        recent_archive_id?: number | null
      }>('/api/archives', {
        query: {
          folder: folder.value || undefined,
          tree: treeMode.value ? 1 : 0,
          search: search.value.trim() || undefined,
          sort: sort.value,
          dir: dir.value,
          offset,
          limit: pageSize.value
        }
      })
      if (my !== seq) return
      if (reset) {
        items.value = data.items
        featured.value = data.featured ?? null
      } else {
        items.value.push(...data.items)
        page.value += 1
      }
      total.value = data.total
      regularTotal.value = data.regular_total ?? data.total
      hasMore.value = data.has_more
      recentArchiveId.value = data.recent_archive_id ?? null
    } finally {
      if (my === seq) loading.value = false
    }
  }

  async function reload() {
    page.value = 1
    await load(true)
  }

  async function loadPage(target: number) {
    page.value = Math.min(Math.max(Math.trunc(target), 1), pageCount.value)
    await load(true)
  }

  function setFolder(next: string) {
    folder.value = next
    page.value = 1
    return load(true)
  }

  function setTreeMode(next: boolean) {
    treeMode.value = next
    page.value = 1
    return load(true)
  }

  function setSort(next: string) {
    sort.value = next === 'taken_at' ? 'name' : next
    page.value = 1
    return load(true)
  }

  function toggleDir() {
    dir.value = dir.value === 'asc' ? 'desc' : 'asc'
    page.value = 1
    return load(true)
  }

  async function loadMore() {
    if (!hasMore.value || loading.value) return
    await load(false)
  }

  return {
    folder,
    treeMode,
    search,
    sort,
    dir,
    items,
    featured,
    total,
    regularTotal,
    loading,
    hasMore,
    page,
    pageSize,
    pageCount,
    recentArchiveId,
    load,
    loadPage,
    loadMore,
    reload,
    setFolder,
    setTreeMode,
    setSort,
    toggleDir
  }
}
