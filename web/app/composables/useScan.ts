export interface ScanStatus {
  running: boolean
  phase: string
  total: number
  done: number
  added: number
  updated: number
  skipped: number
  removed: number
  errors: number
  current: string
  message: string
  started_at: string | null
  finished_at: string | null
  media_count: number
  favorite_count: number
  archive_count: number
  scope: string
  queued: number
  queue: string[]
  images: number
  videos: number
  archives: number
  archive_errors: number
  thumb_total: number
  thumb_done: number
  thumb_errors: number
  thumb_skipped: boolean
  warning: string
  scan_threads: number
  collect_ms: number
  media_ms: number
  media_info_ms: number
  probe_ms: number
  image_probe_ms: number
  video_probe_ms: number
  thumb_ms: number
  image_thumb_ms: number
  video_thumb_ms: number
  archive_ms: number
  cleanup_ms: number
  total_ms: number
}

const EMPTY: ScanStatus = {
  running: false,
  phase: 'idle',
  total: 0,
  done: 0,
  added: 0,
  updated: 0,
  skipped: 0,
  removed: 0,
  errors: 0,
  current: '',
  message: '',
  started_at: null,
  finished_at: null,
  media_count: 0,
  favorite_count: 0,
  archive_count: 0,
  scope: '',
  queued: 0,
  queue: [],
  images: 0,
  videos: 0,
  archives: 0,
  archive_errors: 0,
  thumb_total: 0,
  thumb_done: 0,
  thumb_errors: 0,
  thumb_skipped: false,
  warning: '',
  scan_threads: 0,
  collect_ms: 0,
  media_ms: 0,
  media_info_ms: 0,
  probe_ms: 0,
  image_probe_ms: 0,
  video_probe_ms: 0,
  thumb_ms: 0,
  image_thumb_ms: 0,
  video_thumb_ms: 0,
  archive_ms: 0,
  cleanup_ms: 0,
  total_ms: 0
}

let timer: ReturnType<typeof setTimeout> | null = null

export function useScan() {
  const api = useApi()
  const open = useState<boolean>('scan.open', () => false)
  const status = useState<ScanStatus>('scan.status', () => ({ ...EMPTY }))
  const checked = useState<boolean>('scan.checked', () => false)
  const generation = useState<number>('scan.generation', () => 0)

  async function refresh() {
    try {
      status.value = await api<ScanStatus>('/api/scan/status')
    } catch {
      // ignore transient errors
    }
  }

  function schedule() {
    if (timer) clearTimeout(timer)
    timer = setTimeout(async () => {
      await refresh()
      if (
        status.value.running ||
        status.value.queued > 0 ||
        status.value.phase === 'queued'
      ) schedule()
      else {
        generation.value += 1
        timer = null
      }
    }, 700)
  }

  async function ensure() {
    if (checked.value) return
    checked.value = true
    await refresh()
    if (
      status.value.running ||
      status.value.queued > 0 ||
      status.value.phase === 'queued'
    ) schedule()
  }

  async function start(path?: string) {
    await api('/api/scan', {
      method: 'POST',
      body: path ? { path } : {}
    })
    open.value = true
    await refresh()
    schedule()
  }

  function openModal() {
    open.value = true
    refresh()
    if (
      status.value.running ||
      status.value.queued > 0 ||
      status.value.phase === 'queued'
    ) schedule()
  }

  return { open, status, checked, generation, refresh, ensure, start, openModal }
}
