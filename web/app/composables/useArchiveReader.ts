import type { ArchiveEntry } from './useArchiveGallery'

export type ArchiveReaderSort = 'mtime' | 'name' | 'size'

function normalizeSort(value: unknown): ArchiveReaderSort {
  return value === 'name' || value === 'size' ? value : 'mtime'
}

export function useArchiveReader(archiveId: () => number) {
  const api = useApi()
  const shared = useGallery()
  const items = ref<ArchiveEntry[]>([])
  const total = ref(0)
  const loading = ref(false)
  const hasMore = ref(false)
  const page = ref(1)
  const startPage = ref(1)
  const search = ref('')
  const sort = ref<ArchiveReaderSort>(
    normalizeSort(import.meta.client ? localStorage.getItem('archive.reader.sort') : 'mtime')
  )
  const dir = ref<'asc' | 'desc'>(
    import.meta.client && localStorage.getItem('archive.reader.dir') === 'asc' ? 'asc' : 'desc'
  )
  const pageSize = computed(() => shared.clientConfig.value.page_size || 60)
  const pageCount = computed(() => Math.max(1, Math.ceil(total.value / pageSize.value)))
  let seq = 0

  if (import.meta.client) {
    watch(sort, (value) => localStorage.setItem('archive.reader.sort', value))
    watch(dir, (value) => localStorage.setItem('archive.reader.dir', value))
  }

  async function load(reset = true) {
    if (!archiveId()) return
    const my = ++seq
    if (!reset && (!hasMore.value || loading.value)) return
    loading.value = true
    try {
      await shared.ensureConfig()
      const offset = reset ? (page.value - 1) * pageSize.value : page.value * pageSize.value
      const data = await api<{
        items: ArchiveEntry[]
        total: number
        has_more: boolean
      }>(`/api/archives/${archiveId()}/entries`, {
        query: {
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
        startPage.value = page.value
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

  async function loadPage(target: number) {
    page.value = Math.min(Math.max(Math.trunc(target), 1), pageCount.value)
    await load(true)
  }

  async function loadMore() {
    if (!hasMore.value || loading.value) return
    await load(false)
  }

  function setSort(next: string) {
    sort.value = normalizeSort(next)
    page.value = 1
    return load(true)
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
    hasMore,
    page,
    startPage,
    pageSize,
    pageCount,
    search,
    sort,
    dir,
    load,
    reload,
    loadPage,
    loadMore,
    setSort,
    toggleDir
  }
}
