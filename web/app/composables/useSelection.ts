import type { PhotoItem } from './useGallery'

export interface SelectionOptions {
  /** 当前有序列表，用于 Shift 区间选择。 */
  items: Ref<PhotoItem[]>
  /** 长按进入选择模式的毫秒数，默认 450。 */
  longPressMs?: number
}

/**
 * 图库多选状态与手势：长按进入选择模式，之后单击切换选中。
 *
 * 拖动只用于滚动，不再连续加选：移动端和 PC 上“长按后拖动”都很容易误触。
 * 选择模式内不渲染常驻勾选圈，只有已选卡片显示对勾角标。
 */
export function useSelection(options: SelectionOptions) {
  const active = ref(false)
  const selected = ref<Set<number>>(new Set())
  /** Shift 区间选择的锚点。 */
  const anchorId = ref<number | null>(null)

  const count = computed(() => selected.value.size)
  const hasSelection = computed(() => count.value > 0)

  let pressTimer: ReturnType<typeof setTimeout> | null = null
  let suppressTimer: ReturnType<typeof setTimeout> | null = null
  let pressStart = { x: 0, y: 0 }
  let pressPointerId: number | null = null
  let suppressClick = false
  let suppressId: number | null = null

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
    suppressClick = false
    suppressId = null
    if (suppressTimer) clearTimeout(suppressTimer)
    suppressTimer = null
  }

  /** 单击处理：返回 true 表示本次点击已被选择逻辑消费，调用方不应打开灯箱。 */
  function handleClick(id: number, event: MouseEvent): boolean {
    if (consumeClick(id)) {
      // 长按刚触发时 selectMode 可能还没传到卡片；阻止默认行为，
      // PhotoCard 会据此跳过 open，避免误开灯箱。
      event.preventDefault()
      return true
    }
    if (!active.value) return false
    const mode = event.shiftKey ? 'range' : 'toggle'
    if (mode === 'range' && anchorId.value !== null) {
      const items = options.items.value
      const from = items.findIndex((x) => x.id === anchorId.value)
      const to = items.findIndex((x) => x.id === id)
      if (from >= 0 && to >= 0) {
        const next = new Set(selected.value)
        const [lo, hi] = from < to ? [from, to] : [to, from]
        for (let i = lo; i <= hi; i += 1) next.add(items[i].id)
        selected.value = next
        anchorId.value = id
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

  /** 长按触发的 click 只抑制同一张卡片，避免误吞紧接着的下一张卡点击。 */
  function consumeClick(id?: number): boolean {
    if (!suppressClick) return false
    if (id !== undefined && suppressId !== null && id !== suppressId) return false
    suppressClick = false
    suppressId = null
    if (suppressTimer) clearTimeout(suppressTimer)
    suppressTimer = null
    return true
  }

  function cancelPress() {
    if (pressTimer) clearTimeout(pressTimer)
    pressTimer = null
    pressPointerId = null
  }

  /** 长按触发后若没有等来 click（例如手指滑走触发滚动），稍后自动解除抑制。 */
  function scheduleSuppressClear() {
    if (!suppressClick) return
    if (suppressTimer) clearTimeout(suppressTimer)
    suppressTimer = setTimeout(() => {
      suppressTimer = null
      suppressClick = false
      suppressId = null
    }, 450)
  }

  /** 卡片 pointerdown：开始 450ms 长按计时；选择模式内不再启动。 */
  function beginPress(id: number, event: PointerEvent) {
    if (active.value) return
    // 只响应主指针；鼠标只响应左键。触控笔/手指的 button 可能是 0 或 -1。
    if (event.pointerType === 'mouse' && event.button !== 0) return
    if (pressPointerId !== null && pressPointerId !== event.pointerId) return
    pressStart = { x: event.clientX, y: event.clientY }
    cancelPress()
    pressPointerId = event.pointerId
    pressTimer = setTimeout(() => {
      pressTimer = null
      pressPointerId = null
      suppressClick = true
      suppressId = id
      enter(id)
    }, options.longPressMs ?? 450)
  }

  /**
   * pointermove：位移超过 10px 即取消长按，拖动交给浏览器原生滚动。
   * 不在这里做任何加选。
   */
  function movePress(event: PointerEvent) {
    if (pressPointerId === null || event.pointerId !== pressPointerId) return
    const dist = Math.hypot(event.clientX - pressStart.x, event.clientY - pressStart.y)
    if (dist > 10) cancelPress()
    // 鼠标按住拖出卡片时按钮已松开，视为取消。
    if (event.pointerType === 'mouse' && event.buttons === 0) cancelPress()
  }

  function endPress() {
    cancelPress()
    scheduleSuppressClear()
  }

  function onScroll() {
    cancelPress()
    scheduleSuppressClear()
  }

  function onBlur() {
    cancelPress()
    scheduleSuppressClear()
  }

  function onVisibilityChange() {
    if (document.hidden) {
      cancelPress()
      scheduleSuppressClear()
    }
  }

  onMounted(() => {
    if (!import.meta.client) return
    window.addEventListener('keydown', onKeydown)
    window.addEventListener('blur', onBlur)
    // capture 监听所有滚动容器（含 .main-panel），长按后一滚动就取消。
    window.addEventListener('scroll', onScroll, { capture: true, passive: true })
    document.addEventListener('visibilitychange', onVisibilityChange)
  })
  onBeforeUnmount(() => {
    if (!import.meta.client) return
    window.removeEventListener('keydown', onKeydown)
    window.removeEventListener('blur', onBlur)
    window.removeEventListener('scroll', onScroll, { capture: true })
    document.removeEventListener('visibilitychange', onVisibilityChange)
    cancelPress()
    if (suppressTimer) clearTimeout(suppressTimer)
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
