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
  const threshold = options.threshold ?? 520
  let busy = false
  let filling = false
  let frame = 0
  let bound: HTMLElement | null = null
  let scrollTick = 0
  let loadedAtTick = 0
  let lastCount = options.count.value

  async function check() {
    if (!import.meta.client || busy || options.paused?.value || !options.hasMore.value || options.loading.value) return
    // 每次用户滚动只补一页；内容追加后必须再次滚动才会继续加载，
    // 避免首屏测量时把整库一次性拉完。
    if (loadedAtTick === scrollTick) return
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
  async function fillViewport(maxPages = 4) {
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
    bound?.removeEventListener('scroll', onScroll)
    bound = el
    bound?.addEventListener('scroll', onScroll, { passive: true })
    // 初始页由页面自己加载；这里不主动补页，必须等用户滚动。
    loadedAtTick = scrollTick
  }

  onMounted(async () => {
    await nextTick()
    bind(options.container.value)
    window.addEventListener('resize', schedule)
    // 首屏如果填不满一屏（列数多、每页少），主动补页到出现滚动条。
    void fillViewport()
  })

  watch(options.container, (el) => bind(el))
  watch(options.count, (value) => {
    if (value < lastCount) loadedAtTick = scrollTick
    lastCount = value
  })
  watch(
    [options.hasMore, options.loading, options.count, () => options.trigger?.value, () => options.paused?.value],
    () =>
      nextTick(() => {
        schedule()
        // 列数变化会让内容重新变矮，同样需要补齐一屏。
        void fillViewport()
      })
  )

  onBeforeUnmount(() => {
    if (frame) cancelAnimationFrame(frame)
    bound?.removeEventListener('scroll', onScroll)
    window.removeEventListener('resize', schedule)
  })
}
