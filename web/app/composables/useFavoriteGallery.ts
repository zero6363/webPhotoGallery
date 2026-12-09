import type { PhotoItem } from './useGallery'

interface FavoriteConfig {
  page_size: number
  sort_key?: string
  sort_dir?: string
}

export function useFavoriteGallery() {
  const api = useApi()
  const items = useState<PhotoItem[]>('favorites.items', () => [])
  const total = useState<number>('favorites.total', () => 0)
  const loading = useState<boolean>('favorites.loading', () => true)
  const page = useState<number>('favorites.page', () => 1)
  const pageSize = useState<number>('favorites.pageSize', () => 60)
  const hasMore = useState<boolean>('favorites.hasMore', () => false)
  const search = useState<string>('favorites.search', () => '')
  const sort = useState<string>('favorites.sort', () => 'mtime')
  const dir = useState<string>('favorites.dir', () => 'desc')
  const pageCount = computed(() => Math.max(1, Math.ceil(total.value / pageSize.value)))
  let configLoaded = false
  let seq = 0

  async function ensureConfig() {
    if (configLoaded) return
    try {
      const data = await api<FavoriteConfig>('/api/config')
      if (data.page_size > 0) pageSize.value = data.page_size
      if (data.sort_key && ['mtime', 'taken_at', 'name', 'size'].includes(data.sort_key)) {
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

  async function load(reset = true, limitOverride?: number) {
    const my = ++seq
    if (!reset && (!hasMore.value || loading.value)) return
    loading.value = true
    try {
      await ensureConfig()
      const limit = limitOverride ?? pageSize.value
      const data = await api<{
        items: PhotoItem[]
        total: number
        has_more: boolean
      }>('/api/photos', {
        query: {
          source: 'favorite',
          search: search.value.trim() || undefined,
          sort: sort.value,
          dir: dir.value,
          offset: reset ? 0 : items.value.length,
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

  async function refreshCurrentPage() {
    await load(true, Math.max(items.value.length, pageSize.value))
  }

  async function loadMore() {
    if (!hasMore.value || loading.value) return
    await load(false)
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
    pageSize,
    pageCount,
    hasMore,
    search,
    sort,
    dir,
    reload,
    load,
    loadMore,
    refreshCurrentPage,
    setSort,
    toggleDir
  }
}
