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
  // 收藏列表拥有独立的排序偏好，不再被设置页默认排序反复覆盖。
  const listSort = useListSort('favorites')
  const { sort, dir } = listSort
  const pageSize = computed(() => shared.clientConfig.value.page_size || 60)
  let configLoaded = false

  async function ensureConfig() {
    if (configLoaded) return
    try {
      const data = await api<FavoriteConfig>('/api/config')
      if (data.page_size > 0) shared.clientConfig.value.page_size = data.page_size
      const preferredSort = ['mtime', 'created_at', 'name', 'size'].includes(data.sort_key || '')
        ? data.sort_key
        : undefined
      listSort.applyDefault(preferredSort, data.sort_dir)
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
            limit,
            count: offset === 0 ? 1 : 0
          }
        })
    })

  async function refreshCurrentPage() {
    await load(true, Math.max(items.value.length, pageSize.value))
  }

  async function setSort(next: string) {
    listSort.setSort(next)
    page.value = 1
    await load(true)
  }

  function toggleDir() {
    listSort.toggleDir()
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
