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
  let applying = false
  let pending = false
  let timer: ReturnType<typeof setTimeout> | null = null
  let lastWritten = ''

  function readQuery(): Record<string, string> {
    return normalizeQuery(route.query as Record<string, unknown>)
  }

  function applyInitial() {
    applying = true
    try {
      const changed = options.apply(readQuery())
      lastWritten = signature(readQuery())
      return Boolean(changed)
    } finally {
      applying = false
    }
  }

  function writeNow() {
    if (!ready.value) return
    if (applying) {
      pending = true
      return
    }
    const next = cleanState(options.read())
    const sig = signature(next)
    if (sig === lastWritten) return
    if (signature(readQuery()) === sig) {
      lastWritten = sig
      return
    }
    lastWritten = sig
    applying = true
    void router
      .replace({ query: next })
      .catch(() => {
        // 地址栏同步失败不影响列表本身。
      })
      .finally(() => {
        applying = false
        if (pending) {
          pending = false
          writeNow()
        }
      })
  }

  function schedule() {
    if (!ready.value) return
    if (applying) {
      pending = true
      return
    }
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
