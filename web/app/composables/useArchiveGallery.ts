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
  entries?: ArchiveEntry[]
  /** 上次阅读条目在当前排序下的位置，由后端计算，避免返回整包条目。 */
  resume_position?: number | null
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
  // 压缩包列表拥有独立的排序与列数偏好，不再跟随文件夹图库。
  const listSort = useListSort('archive')
  const { sort, dir } = listSort
  const featured = useState<ArchiveItem | null>('archive.featured', () => null)
  const regularTotal = useState<number>('archive.regularTotal', () => 0)
  const recentArchiveId = useState<number | null>('archive.recentId', () => null)
  const pageSize = computed(() => shared.clientConfig.value.page_size || 60)
  const pageCountTotal = computed(() => regularTotal.value)
  let configLoaded = false

  async function ensureConfig() {
    if (configLoaded) return
    try {
      // 复用图库的公开配置请求；压缩包页不再单独拉一份并覆盖全局配置。
      const data = await shared.ensureConfig()
      // 压缩包库没有拍摄/创建时间口径。设置为创建时间时回退文件名。
      const preferredSort =
        data.sort_key === 'created_at'
          ? 'name'
          : ['mtime', 'name', 'size'].includes(data.sort_key || '')
            ? data.sort_key
            : undefined
      listSort.applyDefault(preferredSort, data.sort_dir)
      configLoaded = true
    } catch {
      // 后端未启动时保留默认排序。
    }
  }

  const { items, total, loading, hasMore, page, startPage, pageCount, load, reload, loadPage, loadMore, refreshWindow } =
    usePagedList<ArchiveItem>({
      key: 'archive',
      pageSize,
      countTotal: pageCountTotal,
      beforeLoad: () => ensureConfig(),
      cursor: (list) => {
        const last = list[list.length - 1]
        if (!last) return undefined
        const value = sort.value === 'name' ? last.name : sort.value === 'size' ? last.size : last.mtime
        return { value, id: last.id }
      },
      request: ({ offset, limit, cursor, countRows }) =>
        api<{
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
            offset: cursor ? 0 : offset,
            limit,
            cursor_value: cursor?.value,
            cursor_id: cursor?.id,
            count: cursor ? 0 : countRows || offset === 0 ? 1 : 0
          }
        }),
      onData: (data, ctx) => {
        if (ctx.reset) featured.value = data.featured ?? null
        const regularTotalValue = data.regular_total ?? data.total
        if (regularTotalValue >= 0) regularTotal.value = regularTotalValue
        recentArchiveId.value = data.recent_archive_id ?? null
      }
    })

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
    listSort.setSort(next === 'created_at' ? 'name' : next)
    page.value = 1
    return load(true)
  }

  function toggleDir() {
    listSort.toggleDir()
    page.value = 1
    return load(true)
  }

  /**
   * 原地取回当前窗口（默认从窗口第一页开始），强制 COUNT(*)。
   * 删除压缩包后返回列表时保住用户原本看到的范围，不再从 offset=0 重置。
   */
  async function refreshLoaded(start = startPage.value, size = items.value.length) {
    await refreshWindow(start, Math.max(size, pageSize.value))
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
    startPage,
    pageSize,
    pageCount,
    recentArchiveId,
    load,
    loadPage,
    loadMore,
    reload,
    refreshLoaded,
    refreshWindow,
    ensureConfig,
    setFolder,
    setTreeMode,
    setSort,
    toggleDir
  }
}
