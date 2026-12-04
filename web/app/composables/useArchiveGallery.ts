export interface ArchiveItem {
  id: number
  name: string
  path: string
  folder: string
  size: number
  mtime: number
  entry_count: number
  image_count: number
  fingerprint: string
  cover?: string | null
}

export function useArchiveGallery() {
  const api = useApi()
  const folder = useState<string>('archive.folder', () => '')
  const search = useState<string>('archive.search', () => '')
  const sort = useState<string>('archive.sort', () => 'mtime')
  const dir = useState<string>('archive.dir', () => 'desc')
  const items = useState<ArchiveItem[]>('archive.items', () => [])
  const total = useState<number>('archive.total', () => 0)
  const loading = useState<boolean>('archive.loading', () => false)

  async function load() {
    loading.value = true
    try {
      const data = await api<{ items: ArchiveItem[]; total: number }>('/api/archives', {
        query: {
          folder: folder.value || undefined,
          search: search.value.trim() || undefined,
          sort: sort.value,
          dir: dir.value
        }
      })
      items.value = data.items
      total.value = data.total
    } finally {
      loading.value = false
    }
  }

  async function setFolder(next: string) {
    folder.value = next
    await load()
  }

  function setSort(next: string) {
    sort.value = next
    return load()
  }

  function toggleDir() {
    dir.value = dir.value === 'asc' ? 'desc' : 'asc'
    return load()
  }

  return { folder, search, sort, dir, items, total, loading, load, setFolder, setSort, toggleDir }
}
