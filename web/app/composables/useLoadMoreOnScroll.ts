import type { Ref } from 'vue'

interface LoadMoreOnScrollOptions {
  container: Ref<HTMLElement | null>
  hasMore: Ref<boolean>
  loading: Ref<boolean>
  count: Ref<number>
  loadMore: () => Promise<void>
  /** 列数等会影响首屏高度的状态；变化后重新测量是否已经触底。 */
  trigger?: Ref<unknown>
  /** 跳页/恢复阅读时临时暂停自动加载，避免滚动定位后立刻追加下一页。 */
  paused?: Ref<boolean>
  threshold?: number
}

/**
 * 瀑布流滚动到接近底部时自动取下一页。
 * 主内容区是独立滚动容器，所以监听 .main-panel 而不是 window。
 */
export function useLoadMoreOnScroll(options: LoadMoreOnScrollOptions) {
  const threshold = options.threshold ?? 900
  let busy = false
  let filling = false
  let frame = 0
  let bound: HTMLElement | null = null
  let scrollTick = 0
  let loadedAtTick = 0
  let lastCount = options.count.value
  let lastAutoLoadAt = 0

  async function check() {
    if (!import.meta.client || busy || options.paused?.value || !options.hasMore.value || options.loading.value) return
    // 每次用户滚动只补一页；内容追加后必须再次滚动才会继续加载，
    // 避免首屏测量时把整库一次性拉完。
    if (loadedAtTick === scrollTick) return
    // 浏览器一次滚动可能连发多个 scroll，内容变高后还会补发；给自动加载
    // 一个短冷却，避免一次手势连续拉好几页、机械盘一直随机读。
    if (Date.now() - lastAutoLoadAt < 250) return
    const el = options.container.value
    if (!el) return
    const distance = el.scrollHeight - el.scrollTop - el.clientHeight
    if (distance > threshold) return

    busy = true
    const tick = scrollTick
    try {
      await options.loadMore()
      await nextTick()
      loadedAtTick = tick
      lastAutoLoadAt = Date.now()
    } catch {
      // 失败时保留已有内容，下一次滚动会再次尝试。
    } finally {
      busy = false
    }
  }

  /**
   * 内容不足一屏时（没有滚动条，用户无法“下滑”）连续补页，
   * 直到出现滚动条、没有更多或达到补页上限，避免只能点按钮加载。
   */
  async function fillViewport(maxPages = 1) {
    if (!import.meta.client || filling) return
    if (options.paused?.value) return
    filling = true
    try {
      for (let i = 0; i < maxPages; i += 1) {
        if (!options.hasMore.value || options.loading.value) break
        const el = options.container.value
        if (!el) break
        const distance = el.scrollHeight - el.scrollTop - el.clientHeight
        if (distance > threshold) break
        const before = options.count.value
        await options.loadMore()
        await nextTick()
        // 没有新增内容就停，避免后端返回空页时死循环。
        if (options.count.value <= before) break
      }
    } catch {
      // 失败时保留已有内容，用户仍可点“立即加载”。
    } finally {
      filling = false
    }
  }

  let initialFillDone = false

  function schedule() {
    if (!import.meta.client || frame) return
    frame = requestAnimationFrame(() => {
      frame = 0
      void check()
    })
  }

  function onScroll() {
    scrollTick += 1
    schedule()
  }

  function bind(el: HTMLElement | null) {
    if (bound === el) return
    bound = el
    // 统一在 window 捕获阶段监听，主内容区、嵌套滚动容器和未来布局调整
    // 都不会因为绑定目标变化而丢掉滚动事件。
    loadedAtTick = scrollTick
  }

  onMounted(async () => {
    await nextTick()
    bind(options.container.value)
    window.addEventListener('scroll', onScroll, { passive: true, capture: true })
    window.addEventListener('resize', schedule)
    // 首屏如果填不满一屏（列数多、每页少），主动补页到出现滚动条。
    void fillViewport()
  })

  watch(options.container, (el) => bind(el))
  watch(options.count, (value) => {
    if (value < lastCount) loadedAtTick = scrollTick
    lastCount = value
  })
  // 首屏数据加载完成后补一次，避免列表只有一页时没有滚动条。
  watch(options.loading, (loading) => {
    if (!loading && !initialFillDone) {
      initialFillDone = true
      nextTick(() => {
        schedule()
        void fillViewport()
      })
    }
  })
  // 只负责重新检查是否触底；不要在这里补页，否则每次 loading/count 变化
  // 都会再触发 fillViewport，短时间连续加载好几页、把机械盘打满。
  watch(
    [options.hasMore, options.loading, () => options.paused?.value],
    () => nextTick(() => schedule())
  )
  // 列数等布局变化会让内容高度变化，这时才需要补齐一屏。
  watch(
    () => options.trigger?.value,
    () =>
      nextTick(() => {
        schedule()
        void fillViewport()
      })
  )

  onBeforeUnmount(() => {
    if (frame) cancelAnimationFrame(frame)
    window.removeEventListener('scroll', onScroll, { capture: true })
    window.removeEventListener('resize', schedule)
  })
}
