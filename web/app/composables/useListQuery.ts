import type { Ref } from 'vue'

type QueryScalar = string | number | boolean | null | undefined
export type ListQueryState = Record<string, QueryScalar>

function scalar(value: unknown): string {
  if (Array.isArray(value)) return scalar(value[0])
  if (value === undefined || value === null) return ''
  return String(value)
}

function normalizeQuery(query: Record<string, unknown>): Record<string, string> {
  const next: Record<string, string> = {}
  for (const [key, value] of Object.entries(query)) {
    const text = scalar(value).trim()
    if (text) next[key] = text
  }
  return next
}

function cleanState(state: ListQueryState): Record<string, string> {
  const next: Record<string, string> = {}
  for (const [key, value] of Object.entries(state)) {
    if (value === undefined || value === null || value === false) continue
    const text = String(value).trim()
    if (!text) continue
    next[key] = text
  }
  return next
}

function signature(query: Record<string, string>): string {
  return Object.keys(query)
    .sort()
    .map((key) => `${key}=${query[key]}`)
    .join('&')
}

export function queryText(
  query: Record<string, string>,
  key: string,
  fallback = ''
): string {
  return query[key] ?? fallback
}

export function queryInt(
  query: Record<string, string>,
  key: string,
  min: number,
  max: number,
  fallback: number
): number {
  const parsed = Number.parseInt(query[key] ?? '', 10)
  if (!Number.isFinite(parsed)) return fallback
  return Math.min(Math.max(parsed, min), max)
}

export function queryEnum<T extends string>(
  query: Record<string, string>,
  key: string,
  allowed: readonly T[],
  fallback: T
): T {
  const value = query[key]
  return value && (allowed as readonly string[]).includes(value) ? (value as T) : fallback
}

interface UseListQueryOptions {
  /** 当前列表状态 → 要写进地址栏的参数。默认值请返回 undefined。 */
  read: () => ListQueryState
  /** 首次进入时把地址栏参数应用到列表状态。返回是否发生了改动。 */
  apply: (query: Record<string, string>) => boolean | void
  /** 状态写入地址栏的防抖，默认 350ms。 */
  delay?: number
}

/**
 * 把列表筛选与页码同步到 URL。
 *
 * - 初始化顺序由页面保证：ensureConfig → applyInitial → 首次 load → start。
 * - 之后状态变化只做 router.replace，不产生历史记录。
 * - 写入前做签名比对，参数没变就不碰地址栏，避免与滚动/页码更新形成回环。
 */
export function useListQuery(options: UseListQueryOptions) {
  const route = useRoute()
  const router = useRouter()
  const ready = ref(false)
  let timer: ReturnType<typeof setTimeout> | null = null
  let lastWritten = ''

  function readQuery(): Record<string, string> {
    return normalizeQuery(route.query as Record<string, unknown>)
  }

  function applyInitial() {
    const changed = options.apply(readQuery())
    lastWritten = signature(readQuery())
    return Boolean(changed)
  }

  /** 把查询参数拼成完整地址，供 history.replaceState 同步写。 */
  function buildLocation(query: Record<string, string>): string {
    const search = new URLSearchParams(query).toString()
    return `${window.location.pathname}${search ? `?${search}` : ''}${window.location.hash}`
  }

  /**
   * 同步写入地址栏。用 history.replaceState 而不是 router.replace：
   * 后者在同地址重复替换时 promise 可能不 resolve，会把调度永久卡住，
   * 导致触底加载后页码再也写不进 URL。这里纯同步，无异步竞态。
   * lastWritten 负责去重，不再依赖 route.query 的响应式回写。
   */
  function writeNow() {
    if (!ready.value || !import.meta.client) return
    const next = cleanState(options.read())
    const sig = signature(next)
    if (sig === lastWritten) return
    lastWritten = sig
    try {
      window.history.replaceState(window.history.state, '', buildLocation(next))
    } catch {
      // 地址栏写入失败不影响列表本身。
    }
    // 让 Nuxt 的 route.query 同步跟上（不触发导航），供依赖它的逻辑读取。
    void router.replace({ query: next, hash: window.location.hash }).catch(() => {})
  }

  function schedule() {
    if (!ready.value || !import.meta.client) return
    if (timer) clearTimeout(timer)
    timer = setTimeout(writeNow, options.delay ?? 350)
  }

  if (import.meta.client) {
    watchEffect(() => {
      if (!ready.value) return
      // 读取状态以建立依赖；写入在防抖后执行。
      options.read()
      schedule()
    })
  }

  function start() {
    ready.value = true
    lastWritten = signature(readQuery())
    // 初始化期间（首次 load、视口补页）状态可能已经推进（例如已加载到第 2 页），
    // 但那时 ready=false 不写地址栏；这里补写一次，保证刷新能停在已加载的页。
    writeNow()
  }

  function stop() {
    ready.value = false
    if (timer) clearTimeout(timer)
    timer = null
  }

  onBeforeUnmount(() => {
    if (timer) clearTimeout(timer)
    timer = null
  })

  return { applyInitial, start, stop, schedule }
}
