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
  let frame = 0
  let bound: HTMLElement | null = null

  async function check() {
    if (!import.meta.client || busy || options.paused?.value || !options.hasMore.value || options.loading.value) return
    const el = options.container.value
    if (!el) return
    const distance = el.scrollHeight - el.scrollTop - el.clientHeight
    if (distance > threshold) return

    busy = true
    try {
      await options.loadMore()
      await nextTick()
    } catch {
      // 失败时保留已有内容，下一次滚动会再次尝试。
    } finally {
      busy = false
    }
  }

  function schedule() {
    if (!import.meta.client || frame) return
    frame = requestAnimationFrame(() => {
      frame = 0
      void check()
    })
  }

  function bind(el: HTMLElement | null) {
    if (bound === el) return
    bound?.removeEventListener('scroll', schedule)
    bound = el
    bound?.addEventListener('scroll', schedule, { passive: true })
    if (bound) void check()
  }

  onMounted(async () => {
    await nextTick()
    bind(options.container.value)
    window.addEventListener('resize', schedule)
  })

  watch(options.container, (el) => bind(el))
  watch(
    [options.hasMore, options.loading, options.count, () => options.trigger?.value, () => options.paused?.value],
    () => nextTick(schedule)
  )

  onBeforeUnmount(() => {
    if (frame) cancelAnimationFrame(frame)
    bound?.removeEventListener('scroll', schedule)
    window.removeEventListener('resize', schedule)
  })
}
