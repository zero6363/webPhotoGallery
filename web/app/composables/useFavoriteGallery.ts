import type { PhotoItem } from './useGallery'

interface FavoriteConfig {
  page_size: number
}

export function useFavoriteGallery() {
  const api = useApi()
  const items = useState<PhotoItem[]>('favorites.items', () => [])
  const total = useState<number>('favorites.total', () => 0)
  const loading = useState<boolean>('favorites.loading', () => true)
  const page = useState<number>('favorites.page', () => 1)
  const pageSize = useState<number>('favorites.pageSize', () => 60)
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
      configLoaded = true
    } catch {
      // 后端未启动时保留默认每页数量。
    }
  }

  async function load(reset = true) {
    const my = ++seq
    loading.value = true
    try {
      await ensureConfig()
      const data = await api<{
        items: PhotoItem[]
        total: number
      }>('/api/photos', {
        query: {
          source: 'favorite',
          search: search.value.trim() || undefined,
          sort: sort.value,
          dir: dir.value,
          offset: reset ? (page.value - 1) * pageSize.value : items.value.length,
          limit: pageSize.value
        }
      })
      if (my !== seq) return
      items.value = data.items
      total.value = data.total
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
    search,
    sort,
    dir,
    reload,
    load,
    goToPage,
    refreshCurrentPage,
    setSort,
    toggleDir
  }
}
