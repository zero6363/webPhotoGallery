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
  const folder = useState<string>('archive.folder', () => '')
  const search = useState<string>('archive.search', () => '')
  const sort = useState<string>('archive.sort', () => 'mtime')
  const dir = useState<string>('archive.dir', () => 'desc')
  const items = useState<ArchiveItem[]>('archive.items', () => [])
  const total = useState<number>('archive.total', () => 0)
  const loading = useState<boolean>('archive.loading', () => false)
  const recentArchiveId = useState<number | null>('archive.recentId', () => null)
  let configLoaded = false

  async function ensureConfig() {
    if (configLoaded) return
    try {
      const data = await api<Partial<ClientConfig>>('/api/config')
      if (data.sort_key && ['mtime', 'name', 'size'].includes(data.sort_key)) {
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

  async function load() {
    loading.value = true
    try {
      await ensureConfig()
      const data = await api<{ items: ArchiveItem[]; total: number; recent_archive_id?: number | null }>('/api/archives', {
        query: {
          folder: folder.value || undefined,
          search: search.value.trim() || undefined,
          sort: sort.value,
          dir: dir.value
        }
      })
      items.value = data.items
      total.value = data.total
      recentArchiveId.value = data.recent_archive_id ?? null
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

  return { folder, search, sort, dir, items, total, loading, recentArchiveId, load, setFolder, setSort, toggleDir }
}
