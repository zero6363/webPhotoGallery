import type { ComputedRef, Ref } from 'vue'

/** 分页接口的统一返回形状：三个列表接口都至少给 items / total / has_more。 */
export interface PagedPayload<T> {
  items: T[]
  total: number
  has_more?: boolean
}

export interface PagedListOptions<T> {
  /** 传 key 用 useState 跨页面保留；不传则用组件内的 ref。 */
  key?: string
  pageSize: Ref<number> | ComputedRef<number>
  initialLoading?: boolean
  /** 每次请求前的准备（如 ensureConfig）。 */
  beforeLoad?: () => unknown | Promise<unknown>
  /** 触底追加时，用当前列表最后一项生成 keyset 游标；首页/跳页不调用。 */
  cursor?: (items: T[]) => Record<string, string | number> | undefined
  /** 构造请求。page/offset/limit 已按“跳页直接取目标页”的规则算好。 */
  request: (ctx: {
    page: number
    offset: number
    limit: number
    reset: boolean
    cursor?: Record<string, string | number>
  }) => Promise<PagedPayload<T>>
  /** 请求成功且未被更新的请求取代时调用，用于处理接口里的额外字段。 */
  onData?: (data: PagedPayload<T>, ctx: { reset: boolean }) => void
  /**
   * 页数口径。压缩包库的 total 含特殊卡片，页数要按 regular_total 算，
   * 默认用 total。
   */
  countTotal?: Ref<number>
}

/**
 * 五个列表共用的分页骨架：页码、每页数量、翻页、触底追加、竞态保护。
 *
 * 之前 useGallery / useFavoriteGallery / useArchiveGallery / useArchiveReader
 * 各自复制了一份 load / loadPage / loadMore 和 offset、pageCount 计算，
 * 这里收敛成一份，适配器只负责“请求怎么发”和“额外字段怎么存”。
 */
export function usePagedList<T>(options: PagedListOptions<T>) {
  const { key } = options

  function stateRef<V>(name: string, init: () => V): Ref<V> {
    return key ? (useState<V>(`${key}.${name}`, init) as Ref<V>) : (ref<V>(init()) as Ref<V>)
  }

  const items = stateRef<T[]>('items', () => [])
  const total = stateRef<number>('total', () => 0)
  const loading = stateRef<boolean>('loading', () => options.initialLoading ?? false)
  const hasMore = stateRef<boolean>('hasMore', () => false)
  const page = stateRef<number>('page', () => 1)
  const startPage = stateRef<number>('startPage', () => 1)

  // 跳页时只保留目标页，不补加载前面的页；触底请求下一页并追加。
  const pageCount = computed(() => {
    const base = options.countTotal?.value ?? total.value
    return Math.max(1, Math.ceil(base / options.pageSize.value))
  })
  let seq = 0

  async function load(reset = true, limitOverride?: number, offsetOverride?: number) {
    const my = ++seq
    if (!reset && (!hasMore.value || loading.value)) return
    loading.value = true
    try {
      await options.beforeLoad?.()
      const limit = limitOverride ?? options.pageSize.value
      // reset 时默认从当前页起点取；offsetOverride 用于"原地刷新已加载的全部条目"
      // （如删除后取回 items.length 项），避免 page 停在末页时只刷新到末尾几项。
      const offset = offsetOverride !== undefined
        ? offsetOverride
        : reset
          ? (page.value - 1) * options.pageSize.value
          : page.value * options.pageSize.value
      const cursor = reset ? undefined : options.cursor?.(items.value)
      const data = await options.request({ page: page.value, offset, limit, reset, cursor })
      // 请求期间又发起了新请求，丢弃这次结果，避免旧数据覆盖新页码。
      if (my !== seq) return
      if (reset) {
        items.value = data.items
        startPage.value = page.value
      } else {
        items.value.push(...data.items)
        page.value += 1
      }
      // 非首页请求可以不带 count（后端返回 -1），保留首页已知的总数。
      if (data.total >= 0) total.value = data.total
      hasMore.value = data.has_more ?? offset + data.items.length < data.total
      options.onData?.(data, { reset })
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

  return {
    items,
    total,
    loading,
    hasMore,
    page,
    startPage,
    pageSize: options.pageSize,
    pageCount,
    load,
    reload,
    loadPage,
    loadMore
  }
}
