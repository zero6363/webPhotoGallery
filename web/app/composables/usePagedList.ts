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
    /** 本次需要服务端精确返回 total（COUNT(*)）。 */
    countRows?: boolean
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

  async function load(
    reset = true,
    limitOverride?: number,
    offsetOverride?: number,
    opts?: { countRows?: boolean }
  ) {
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
          // 用窗口起点 + 已加载条数续取，不能简单用 page * pageSize：
          // refreshWindow 取回的非整页窗口（如删完后只剩 19 条）会跳过一条。
          : (startPage.value - 1) * options.pageSize.value + items.value.length
      const cursor = reset ? undefined : options.cursor?.(items.value)
      const data = await options.request({
        page: page.value,
        offset,
        limit,
        reset,
        cursor,
        countRows: opts?.countRows
      })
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

  /**
   * 以 start 为窗口起点，取回约 size 条（至少一页），强制 COUNT(*) 拿最新总数。
   * 服务端单次 limit 上限 500，窗口更大时分块串行取回，避免锚点落在 500 条之后。
   *
   * 结束后 page 指向“窗口内最后加载的页”，保证后续 loadMore 从正确的 offset 续取；
   * 工具栏要显示“浏览页”时由页面单独维护（首页是 pagedPage，收藏/压缩包是 browsePage）。
   */
  async function refreshWindow(start: number, size?: number) {
    const my = ++seq
    const target = Math.max(1, Math.trunc(start) || 1)
    const wants = Math.max(
      options.pageSize.value,
      Math.trunc(size ?? items.value.length) || options.pageSize.value
    )
    const baseOffset = (target - 1) * options.pageSize.value
    const previousPage = page.value
    const previousStart = startPage.value
    loading.value = true
    try {
      await options.beforeLoad?.()
      const collected: T[] = []
      let firstPayload: PagedPayload<T> | null = null
      let lastPayload: PagedPayload<T> | null = null
      let serverTotal = -1
      let offset = baseOffset
      let first = true
      while (collected.length < wants) {
        const limit = Math.min(500, wants - collected.length)
        const data = await options.request({
          page: target,
          offset,
          limit,
          reset: first,
          countRows: first
        })
        if (my !== seq) return
        if (first) {
          firstPayload = data
          serverTotal = data.total
          first = false
        }
        lastPayload = data
        collected.push(...data.items)
        if (!data.items.length || data.items.length < limit) break
        offset += data.items.length
      }
      items.value = collected
      startPage.value = target
      // page 保持为“已加载到的最后一页”，仅供页码展示/夹取；
      // loadMore 的续取偏移用窗口起点 + items.length，兼容非整页窗口。
      page.value = target + Math.max(0, Math.ceil(collected.length / options.pageSize.value) - 1)
      if (serverTotal >= 0) total.value = serverTotal
      const consumed = baseOffset + collected.length
      hasMore.value =
        typeof lastPayload?.has_more === 'boolean'
          ? lastPayload.has_more
          : serverTotal >= 0
            ? consumed < serverTotal
            : collected.length >= wants
      options.onData?.(
        {
          ...(firstPayload ?? { items: collected, total: serverTotal }),
          items: collected,
          total: serverTotal,
          has_more: hasMore.value
        },
        { reset: true }
      )
    } catch (error) {
      if (my === seq) {
        page.value = previousPage
        startPage.value = previousStart
      }
      throw error
    } finally {
      if (my === seq) loading.value = false
    }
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
    loadMore,
    refreshWindow
  }
}
