export interface ScanStatus {
  running: boolean
  phase: string
  total: number
  done: number
  added: number
  updated: number
  removed: number
  errors: number
  current: string
  message: string
  started_at: string | null
  finished_at: string | null
  media_count: number
  archive_count: number
}

const EMPTY: ScanStatus = {
  running: false,
  phase: 'idle',
  total: 0,
  done: 0,
  added: 0,
  updated: 0,
  removed: 0,
  errors: 0,
  current: '',
  message: '',
  started_at: null,
  finished_at: null,
  media_count: 0,
  archive_count: 0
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
      if (status.value.running) schedule()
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
    if (status.value.running) schedule()
  }

  async function start() {
    await api('/api/scan', { method: 'POST' })
    open.value = true
    await refresh()
    schedule()
  }

  function openModal() {
    open.value = true
    refresh()
    if (status.value.running) schedule()
  }

  return { open, status, checked, generation, refresh, ensure, start, openModal }
}
