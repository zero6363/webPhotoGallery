import type { PhotoItem } from './useGallery'

export interface SelectionOptions {
  /** 当前有序列表，用于 Shift 区间选择。 */
  items: Ref<PhotoItem[]>
  /** 长按进入选择模式的毫秒数，默认 450。 */
  longPressMs?: number
}

/**
 * 图库多选状态与手势：长按进入、按住拖动连续选、Ctrl/Cmd 切换、Shift 区间选。
 * 每个页面独立创建实例；批量操作完成后由页面负责 exit()。
 */
export function useSelection(options: SelectionOptions) {
  const active = ref(false)
  const selected = ref<Set<number>>(new Set())
  /** Shift 区间选择的锚点。 */
  const anchorId = ref<number | null>(null)

  const count = computed(() => selected.value.size)
  const hasSelection = computed(() => count.value > 0)

  let pressTimer: ReturnType<typeof setTimeout> | null = null
  let pressStart = { x: 0, y: 0 }
  let dragging = false
  let suppressClick = false

  function isSelected(id: number) {
    return selected.value.has(id)
  }

  function add(id: number) {
    if (id <= 0 || selected.value.has(id)) return
    const next = new Set(selected.value)
    next.add(id)
    selected.value = next
  }

  function enter(id?: number) {
    if (active.value) return
    active.value = true
    if (id && id > 0) {
      add(id)
      anchorId.value = id
    }
  }

  /** 全选当前已加载的全部条目（Ctrl/Cmd + A）。返回是否实际选中了内容。 */
  function selectAll(): boolean {
    const items = options.items.value
    if (!items.length) return false
    active.value = true
    cancelPress()
    dragging = false
    selected.value = new Set(items.map((x) => x.id))
    anchorId.value = items[0]?.id ?? null
    return true
  }

  /** Ctrl/Cmd + A 全选；输入框/可编辑区域内交给浏览器原生全选。 */
  function onKeydown(event: KeyboardEvent) {
    if (!(event.ctrlKey || event.metaKey)) return
    if (event.key.toLowerCase() !== 'a') return
    const target = event.target as HTMLElement | null
    if (target) {
      const tag = target.tagName?.toLowerCase()
      if (tag === 'input' || tag === 'textarea' || target.isContentEditable) return
    }
    if (!options.items.value.length) return
    event.preventDefault()
    selectAll()
  }

  function exit() {
    active.value = false
    selected.value = new Set()
    anchorId.value = null
    cancelPress()
    dragging = false
  }

  /** 单击处理：返回 true 表示本次点击已被选择逻辑消费，调用方不应打开灯箱。 */
  function handleClick(id: number, event: MouseEvent): boolean {
    if (consumeClick()) return true
    if (!active.value) return false
    const mode = event.shiftKey ? 'range' : event.ctrlKey || event.metaKey ? 'toggle' : 'toggle'
    if (mode === 'range' && anchorId.value !== null) {
      const items = options.items.value
      const from = items.findIndex((x) => x.id === anchorId.value)
      const to = items.findIndex((x) => x.id === id)
      if (from >= 0 && to >= 0) {
        const next = new Set(selected.value)
        const [lo, hi] = from < to ? [from, to] : [to, from]
        for (let i = lo; i <= hi; i += 1) next.add(items[i].id)
        selected.value = next
        return true
      }
    }
    const next = new Set(selected.value)
    if (next.has(id)) next.delete(id)
    else next.add(id)
    selected.value = next
    anchorId.value = id
    if (!next.size) exit()
    return true
  }

  function consumeClick(): boolean {
    if (!suppressClick) return false
    suppressClick = false
    return true
  }

  function cancelPress() {
    if (pressTimer) clearTimeout(pressTimer)
    pressTimer = null
  }

  /** 卡片 pointerdown 时调用；450ms 未移动则进入多选。 */
  function beginPress(id: number, event: PointerEvent) {
    if (event.button !== 0 && event.pointerType === 'mouse') return
    pressStart = { x: event.clientX, y: event.clientY }
    cancelPress()
    if (active.value) {
      // 已进入多选：按住即开始连续框选，不必再等长按。
      dragging = true
      return
    }
    dragging = false
    pressTimer = setTimeout(() => {
      pressTimer = null
      dragging = true
      suppressClick = true
      enter(id)
    }, options.longPressMs ?? 450)
  }

  /** pointermove：位移超阈值取消长按；已进入多选则连续勾选经过的卡片。 */
  function movePress(event: PointerEvent) {
    const dist = Math.hypot(event.clientX - pressStart.x, event.clientY - pressStart.y)
    if (dist > 10) cancelPress()
    if (!active.value || !dragging) return
    const el = document.elementFromPoint(event.clientX, event.clientY)
    const card = el?.closest<HTMLElement>('[data-photo-id]')
    if (!card) return
    const id = Number(card.dataset.photoId)
    if (Number.isInteger(id) && id > 0) add(id)
  }

  function endPress() {
    cancelPress()
    window.setTimeout(() => {
      dragging = false
    }, 0)
  }

  onMounted(() => {
    if (import.meta.client) window.addEventListener('keydown', onKeydown)
  })
  onBeforeUnmount(() => {
    if (import.meta.client) window.removeEventListener('keydown', onKeydown)
    cancelPress()
  })

  return {
    active,
    selected,
    anchorId,
    count,
    hasSelection,
    isSelected,
    enter,
    exit,
    selectAll,
    handleClick,
    beginPress,
    movePress,
    endPress,
    consumeClick
  }
}
