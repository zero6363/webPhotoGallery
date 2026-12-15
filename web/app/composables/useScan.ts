export interface QueueItem {
  id: number
  label: string
  origin: 'manual' | 'interval' | 'daily' | 'watch'
  origin_label: string
  requested_at: number
}

export interface ScanStatus {
  running: boolean
  phase: string
  cancelled: boolean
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
  queue: QueueItem[]
  origin: 'manual' | 'interval' | 'daily' | 'watch'
  origin_label: string
  images: number
  videos: number
  archives: number
  archive_errors: number
  thumb_total: number
  thumb_done: number
  thumb_errors: number
  thumb_skipped: boolean
  thumb_lazy: boolean
  warning: string
  warnings: string[]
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

/** 顶部按钮和扫描摘要使用的轻量状态，不包含 queue、耗时和文件明细。 */
export interface ScanSummary {
  revision: number
  running: boolean
  phase: string
  cancelled: boolean
  total: number
  done: number
  added: number
  updated: number
  skipped: number
  removed: number
  errors: number
  queued: number
  scope: string
}

const EMPTY: ScanStatus = {
  running: false,
  phase: 'idle',
  cancelled: false,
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
  origin: 'manual',
  origin_label: '',
  images: 0,
  videos: 0,
  archives: 0,
  archive_errors: 0,
  thumb_total: 0,
  thumb_done: 0,
  thumb_errors: 0,
  thumb_skipped: false,
  thumb_lazy: false,
  warning: '',
  warnings: [],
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

const EMPTY_SUMMARY: ScanSummary = {
  revision: 0,
  running: false,
  phase: 'idle',
  cancelled: false,
  total: 0,
  done: 0,
  added: 0,
  updated: 0,
  skipped: 0,
  removed: 0,
  errors: 0,
  queued: 0,
  scope: ''
}

const SUMMARY_INTERVAL_MS = 5000
const DETAIL_INTERVAL_MS = 2000
const RECENT_DETAIL_MS = 500
const MIN_DETAIL_GAP_MS = 600

let summaryTimer: ReturnType<typeof setTimeout> | null = null
let detailTimer: ReturnType<typeof setTimeout> | null = null
let summaryStarted = false
let visibilityBound = false
let lastDetailAt = 0
let lastActive = false
let detailRequest: Promise<boolean> | null = null
const detailOwners = new Set<string>()

function isActiveValue(value: Pick<ScanStatus, 'running' | 'queued' | 'phase'>) {
  return (
    value.running ||
    value.queued > 0 ||
    value.phase === 'queued' ||
    value.phase === 'cancelling'
  )
}

function clearSummaryTimer() {
  if (summaryTimer) {
    clearTimeout(summaryTimer)
    summaryTimer = null
  }
}

function clearDetailTimer() {
  if (detailTimer) {
    clearTimeout(detailTimer)
    detailTimer = null
  }
}

export function useScan() {
  const api = useApi()
  const open = useState<boolean>('scan.open', () => false)
  const status = useState<ScanStatus>('scan.status', () => ({ ...EMPTY }))
  const summary = useState<ScanSummary>('scan.summary', () => ({ ...EMPTY_SUMMARY }))
  const checked = useState<boolean>('scan.checked', () => false)
  const generation = useState<number>('scan.generation', () => 0)

  function mergeSummaryIntoStatus(value: ScanSummary) {
    // 摘要也要同步到完整状态，否则设置页在详情尚未加载时无法判断
    // scanBusy，可能误开放缓存清理按钮。详情字段保持原值。
    status.value = {
      ...status.value,
      running: value.running,
      phase: value.phase,
      cancelled: value.cancelled,
      total: value.total,
      done: value.done,
      added: value.added,
      updated: value.updated,
      skipped: value.skipped,
      removed: value.removed,
      errors: value.errors,
      queued: value.queued,
      scope: value.scope
    }
  }

  function mergeStatusIntoSummary(value: ScanStatus) {
    summary.value = {
      ...summary.value,
      running: value.running,
      phase: value.phase,
      cancelled: value.cancelled,
      total: value.total,
      done: value.done,
      added: value.added,
      updated: value.updated,
      skipped: value.skipped,
      removed: value.removed,
      errors: value.errors,
      queued: value.queued,
      scope: value.scope
    }
  }

  function syncActive(value: Pick<ScanStatus, 'running' | 'queued' | 'phase'>) {
    // 摘要和详情可能有一个先返回旧值；任一状态仍活跃时不能停掉轮询，
    // 否则扫描刚开始时旧摘要可能把刚启动的详情定时器清掉。
    const active = isActiveValue(value) || isActiveValue(status.value) || isActiveValue(summary.value)
    if (lastActive && !active) generation.value += 1
    lastActive = active
    if (!active) {
      clearSummaryTimer()
      clearDetailTimer()
    }
  }

  async function refreshSummary(): Promise<boolean> {
    try {
      const next = await api<ScanSummary>('/api/scan/summary')
      if (next.revision !== summary.value.revision) {
        summary.value = next
        mergeSummaryIntoStatus(next)
      }
      syncActive(next)
      scheduleSummary()
      scheduleDetail()
      return true
    } catch {
      // 后端暂时不可用时保留上次值，下一轮可见性恢复/定时器会重试。
      if (summaryStarted && isActiveValue(summary.value)) scheduleSummary()
      return false
    }
  }

  async function refreshDetail(force = false): Promise<boolean> {
    // 扫描刚启动/终止时接口已返回完整状态，避免 watch(open) 再补一次请求。
    if (Date.now() - lastDetailAt < (force ? MIN_DETAIL_GAP_MS : RECENT_DETAIL_MS)) {
      // 定时器刚触发但另一个界面已经拉过时，继续安排下一轮，避免轮询断掉。
      scheduleDetail()
      return true
    }
    // 设置页和弹窗可能同时订阅详情，复用同一个在途请求，避免重复拉取。
    if (detailRequest) return detailRequest
    detailRequest = (async () => {
      try {
        const next = await api<ScanStatus>('/api/scan/status')
        lastDetailAt = Date.now()
        status.value = next
        mergeStatusIntoSummary(next)
        syncActive(next)
        scheduleSummary()
        scheduleDetail()
        return true
      } catch {
        if (isActiveValue(status.value)) scheduleDetail()
        return false
      } finally {
        detailRequest = null
      }
    })()
    return detailRequest
  }

  function scheduleSummary() {
    if (
      !summaryStarted ||
      summaryTimer ||
      !isActiveValue(summary.value) ||
      (import.meta.client && document.hidden)
    ) {
      return
    }
    summaryTimer = setTimeout(async () => {
      summaryTimer = null
      await refreshSummary()
    }, SUMMARY_INTERVAL_MS)
  }

  function scheduleDetail() {
    if (
      detailTimer ||
      detailOwners.size === 0 ||
      (!isActiveValue(status.value) && !isActiveValue(summary.value)) ||
      (import.meta.client && document.hidden)
    ) {
      return
    }
    detailTimer = setTimeout(async () => {
      detailTimer = null
      await refreshDetail(true)
    }, DETAIL_INTERVAL_MS)
  }

  /**
   * 某个界面开始需要完整扫描状态（扫描弹窗或设置页扫描卡片可见）。
   * 同一个 owner 重复调用不会增加引用。
   */
  function acquireDetail(owner: string) {
    const existing = detailOwners.has(owner)
    detailOwners.add(owner)
    if (!existing) void refreshDetail()
    scheduleDetail()
  }

  function releaseDetail(owner: string) {
    detailOwners.delete(owner)
    if (detailOwners.size === 0) clearDetailTimer()
  }

  async function ensureSummary() {
    if (checked.value) return
    checked.value = true
    summaryStarted = true
    await refreshSummary()
  }

  async function start(path?: string) {
    const result = await api<{ status: ScanStatus }>('/api/scan', {
      method: 'POST',
      body: path ? { path } : {}
    })
    status.value = result.status
    mergeStatusIntoSummary(result.status)
    lastDetailAt = Date.now()
    open.value = true
    syncActive(result.status)
    scheduleSummary()
    scheduleDetail()
  }

  async function cancel() {
    const result = await api<{ status: ScanStatus }>('/api/scan/cancel', {
      method: 'POST'
    })
    applyStatus(result.status)
  }

  /** 清空尚未开始的队列，当前扫描继续。 */
  async function clearQueue() {
    const result = await api<{ status: ScanStatus }>('/api/scan/queue/clear', {
      method: 'POST'
    })
    applyStatus(result.status)
  }

  /** 停止当前扫描并清空队列。 */
  async function cancelAll() {
    const result = await api<{ status: ScanStatus }>('/api/scan/cancel-all', {
      method: 'POST'
    })
    applyStatus(result.status)
  }

  /** 删除队列中的某一项；删不到（已经开始跑）也返回成功。 */
  async function removeQueued(id: number) {
    const result = await api<{ status: ScanStatus }>(`/api/scan/queue/${id}`, {
      method: 'DELETE'
    })
    applyStatus(result.status)
  }

  function applyStatus(next: ScanStatus) {
    status.value = next
    mergeStatusIntoSummary(next)
    lastDetailAt = Date.now()
    syncActive(next)
    if (isActiveValue(next)) {
      scheduleSummary()
      scheduleDetail()
    } else {
      clearDetailTimer()
    }
  }

  function openModal() {
    open.value = true
  }

  if (import.meta.client && !visibilityBound) {
    visibilityBound = true
    document.addEventListener('visibilitychange', () => {
      if (document.hidden) {
        clearSummaryTimer()
        clearDetailTimer()
        return
      }
      if (summaryStarted) void refreshSummary()
      if (detailOwners.size > 0) void refreshDetail()
    })
  }

  return {
    open,
    status,
    summary,
    checked,
    generation,
    refresh: refreshDetail,
    refreshSummary,
    refreshDetail,
    ensure: ensureSummary,
    ensureSummary,
    acquireDetail,
    releaseDetail,
    start,
    cancel,
    clearQueue,
    cancelAll,
    removeQueued,
    openModal
  }
}
