import type { PhotoItem } from './useGallery'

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
      // 复用图库的公开配置请求；并发时不会为收藏页再单独发一份 /api/config。
      const cfg = await shared.ensureConfig()
      const preferredSort = ['mtime', 'created_at', 'name', 'size'].includes(cfg.sort_key || '')
        ? cfg.sort_key
        : undefined
      listSort.applyDefault(preferredSort, cfg.sort_dir)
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
      cursor: (list) => {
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
      request: ({ offset, limit, cursor }) =>
        api<{ items: PhotoItem[]; total: number; has_more: boolean }>('/api/photos', {
          query: {
            source: 'favorite',
            search: search.value.trim() || undefined,
            sort: sort.value,
            dir: dir.value,
            offset: cursor ? 0 : offset,
            limit,
            cursor_value: cursor?.value,
            cursor_id: cursor?.id,
            count: cursor ? 0 : offset === 0 ? 1 : 0
          }
        })
    })

  async function refreshCurrentPage() {
    // 从第一条取回已加载的全部条目，避免末页 offset 导致刷新后只剩末尾几项；
    // items 从 0 开始，page/startPage 同步归位。
    page.value = 1
    await load(true, Math.max(items.value.length, pageSize.value), 0)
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
