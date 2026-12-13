import type { ArchiveEntry } from './useArchiveGallery'

export type ArchiveReaderSort = 'mtime' | 'name' | 'size'

function normalizeSort(value: unknown): ArchiveReaderSort {
  return value === 'name' || value === 'size' ? value : 'mtime'
}

export function useArchiveReader(archiveId: () => number) {
  const api = useApi()
  const shared = useGallery()
  const search = ref('')
  const sort = ref<ArchiveReaderSort>(
    normalizeSort(import.meta.client ? localStorage.getItem('archive.reader.sort') : 'mtime')
  )
  const dir = ref<'asc' | 'desc'>(
    import.meta.client && localStorage.getItem('archive.reader.dir') === 'asc' ? 'asc' : 'desc'
  )
  const pageSize = computed(() => shared.clientConfig.value.page_size || 60)

  if (import.meta.client) {
    watch(sort, (value) => localStorage.setItem('archive.reader.sort', value))
    watch(dir, (value) => localStorage.setItem('archive.reader.dir', value))
  }

  const { items, total, loading, hasMore, page, startPage, pageCount, load, reload, loadPage, loadMore } =
    usePagedList<ArchiveEntry>({
      pageSize,
      beforeLoad: () => shared.ensureConfig(),
      request: ({ offset, limit, countRows }) =>
        api<{ items: ArchiveEntry[]; total: number; has_more: boolean }>(
          `/api/archives/${archiveId()}/entries`,
          {
            query: {
              search: search.value.trim() || undefined,
              sort: sort.value,
              dir: dir.value,
              offset,
              limit,
              // 只有首屏/跳页需要总数；触底加载下一页时省掉 COUNT(*)。
              count: countRows || offset === 0 ? 1 : 0
            }
          }
        )
    })

  /** 按指定页首次加载（不经过 loadPage 的 pageCount 夹取），并强制取总数。 */
  async function reloadAt(target: number) {
    page.value = Math.max(1, Math.trunc(target) || 1)
    await load(true, undefined, undefined, { countRows: true })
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
    reloadAt,
    loadPage,
    loadMore,
    setSort,
    toggleDir
  }
}
