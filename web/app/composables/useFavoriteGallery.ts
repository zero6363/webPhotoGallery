import type { PhotoItem } from './useGallery'

interface FavoriteConfig {
  page_size: number
  sort_key?: string
  sort_dir?: string
}

export function useFavoriteGallery() {
  const api = useApi()
  const shared = useGallery()
  const search = useState<string>('favorites.search', () => '')
  const sort = useState<string>('favorites.sort', () => 'mtime')
  const dir = useState<string>('favorites.dir', () => 'desc')
  const pageSize = computed(() => shared.clientConfig.value.page_size || 60)
  let configLoaded = false

  async function ensureConfig() {
    if (configLoaded) return
    try {
      const data = await api<FavoriteConfig>('/api/config')
      if (data.page_size > 0) shared.clientConfig.value.page_size = data.page_size
      if (data.sort_key && ['mtime', 'created_at', 'name', 'size'].includes(data.sort_key)) {
        sort.value = data.sort_key
      }
      if (data.sort_dir && ['asc', 'desc'].includes(data.sort_dir)) {
        dir.value = data.sort_dir
      }
      configLoaded = true
    } catch {
      // 后端未启动时保留默认每页数量。
    }
  }

  const { items, total, loading, page, startPage, pageCount, hasMore, load, reload, loadPage, loadMore } =
    usePagedList<PhotoItem>({
      key: 'favorites',
      pageSize,
      initialLoading: true,
      beforeLoad: () => ensureConfig(),
      request: ({ offset, limit }) =>
        api<{ items: PhotoItem[]; total: number; has_more: boolean }>('/api/photos', {
          query: {
            source: 'favorite',
            search: search.value.trim() || undefined,
            sort: sort.value,
            dir: dir.value,
            offset,
            limit
          }
        })
    })

  async function refreshCurrentPage() {
    await load(true, Math.max(items.value.length, pageSize.value))
  }

  async function setSort(next: string) {
    sort.value = next
    page.value = 1
    await load(true)
  }

  function toggleDir() {
    dir.value = dir.value === 'asc' ? 'desc' : 'asc'
    page.value = 1
    return load(true)
  }

  return {
    items,
    total,
    loading,
    page,
    startPage,
    pageSize,
    pageCount,
    hasMore,
    search,
    sort,
    dir,
    reload,
    load,
    loadPage,
    loadMore,
    refreshCurrentPage,
    setSort,
    toggleDir
  }
}
