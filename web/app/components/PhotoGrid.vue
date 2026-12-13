<script setup lang="ts">
const props = defineProps<{
  items: PhotoItem[]
  loading?: boolean
  columns?: number
  emptyTitle?: string
  emptyHint?: string
  flow?: boolean
  emptyAction?: boolean
  /** 当前页第一条在完整列表中的全局序号，用于继续查看定位。 */
  startIndex?: number
  /** 需要高亮的全局序号；null 表示不高亮。 */
  resumeTarget?: number | null
  /** 多选模式：开启后卡片显示勾选态，点击走 select 而非 open。 */
  selectMode?: boolean
  /** 当前选中的图片 id 集合。 */
  selectedIds?: Set<number>
}>()

const emit = defineEmits<{
  open: [index: number]
  'card-click': [id: number, event: MouseEvent]
  'press-start': [id: number, event: PointerEvent]
  'press-move': [event: PointerEvent]
  'press-end': []
}>()

const { imageLayout, layoutClass } = useImageLayout()
const { clientConfig } = useGallery()
const gridRef = ref<HTMLElement | null>(null)
let masonryObserver: ResizeObserver | null = null
let masonryFrame = 0
let masonrySignature = ''
let masonryIds: number[] = []
let masonryHeights: number[] = []
let masonryRetry = 0
let masonryRetryTimer = 0
const ratioFrame = ref(0)
let pendingRatios: Record<number, number> = {}
const isJsMasonry = computed(
  () => imageLayout.value === 'masonry' && !(props.flow && Math.max(1, Math.floor(props.columns || 5)) === 1)
)
const photoRatioOverrides = ref<Record<number, number>>({})
const justifiedRatios = computed(() => {
  const overrides = photoRatioOverrides.value
  return props.items.map((item) => {
    const decoded = overrides[item.id]
    if (Number.isFinite(decoded) && decoded > 0) return decoded
    if (item.width > 0 && item.height > 0) return item.width / item.height
    return item.kind === 'video' ? 16 / 9 : 4 / 3
  })
})

function flushRatios() {
  ratioFrame.value = 0
  if (!Object.keys(pendingRatios).length) return
  photoRatioOverrides.value = { ...photoRatioOverrides.value, ...pendingRatios }
  pendingRatios = {}
}

function setPhotoRatio(item: PhotoItem | undefined, ratio: number) {
  if (!item || !Number.isFinite(ratio) || ratio <= 0) return
  const current =
    photoRatioOverrides.value[item.id] ||
    (item.width > 0 && item.height > 0 ? item.width / item.height : 0)
  // 解码比例和索引比例只差一点点时没有必要重排；真正旋转/比例错误才纠正。
  if (current > 0 && Math.abs(current - ratio) / current <= 0.01) return
  if (photoRatioOverrides.value[item.id] === ratio) return
  pendingRatios[item.id] = ratio
  if (ratioFrame.value || typeof window === 'undefined') return
  ratioFrame.value = window.requestAnimationFrame(flushRatios)
}

function itemAt(index: number) {
  return props.items[index] || props.items[0]
}

function photoMemo(item: PhotoItem | undefined, index: number) {
  return [
    item?.id,
    index,
    item?.kind,
    item?.is_live,
    item?.is_favorite,
    item?.width,
    item?.height,
    item?.duration,
    item?.thumb_key,
    item?.name,
    item?.folder,
    item?.size,
    item?.mtime,
    props.startIndex,
    props.resumeTarget,
    props.selectMode,
    props.selectedIds?.has(item?.id || -1)
  ]
}

function resetMasonryStyles() {
  const grid = gridRef.value
  if (!grid) return
  grid.style.height = ''
  grid.classList.remove('is-masonry-ready')
  grid.querySelectorAll<HTMLElement>(':scope > .photo-card').forEach((card) => {
    card.style.position = ''
    card.style.width = ''
    card.style.left = ''
    card.style.top = ''
  })
  masonrySignature = ''
  masonryIds = []
  masonryHeights = []
}

function layoutMasonry() {
  masonryFrame = 0
  const grid = gridRef.value
  if (!grid || !isJsMasonry.value) return

  const cards = [...grid.querySelectorAll<HTMLElement>(':scope > .photo-card')]
  if (!cards.length) {
    grid.style.height = ''
    grid.classList.remove('is-masonry-ready')
    masonrySignature = ''
    masonryIds = []
    masonryHeights = []
    return
  }

  const columnCount = Math.max(1, Math.floor(props.columns || 5))
  const gap = Math.max(0, Number(clientConfig.value.grid_gap ?? 8))
  const width = grid.clientWidth
  if (width <= 0) return

  const columnWidth = Math.max(0, (width - gap * (columnCount - 1)) / columnCount)
  const signature = `${width}|${columnCount}|${gap}`
  const ids = cards.map((card) => Number(card.dataset.photoId || 0))
  // 只在尾部追加时复用已有列高，避免每翻一页都把前面的卡片重新测量一遍。
  const canAppend =
    signature === masonrySignature &&
    masonryIds.length > 0 &&
    ids.length >= masonryIds.length &&
    masonryIds.every((id, index) => ids[index] === id)
  const heights = canAppend
    ? masonryHeights.slice()
    : Array<number>(columnCount).fill(0)
  const start = canAppend ? masonryIds.length : 0

  // 先统一设置新卡片宽度，再读高度，避免逐张写宽触发多次布局。
  for (let index = start; index < cards.length; index += 1) {
    const card = cards[index]
    if (!card) continue
    card.style.width = `${columnWidth}px`
  }

  let maxHeight = canAppend
    ? Math.max(0, ...heights)
    : 0
  for (let index = start; index < cards.length; index += 1) {
    const card = cards[index]
    if (!card) continue
    let column = 0
    for (let i = 1; i < columnCount; i += 1) {
      if (heights[i] < heights[column]) column = i
    }
    const height = card.getBoundingClientRect().height
    const nextLeft = `${column * (columnWidth + gap)}px`
    const nextTop = `${heights[column]}px`
    if (card.style.left !== nextLeft) card.style.left = nextLeft
    if (card.style.top !== nextTop) card.style.top = nextTop
    heights[column] = heights[column] + height + gap
    if (heights[column] > maxHeight) maxHeight = heights[column]
  }

  const nextHeight = `${Math.max(0, maxHeight - gap)}px`
  if (grid.style.height !== nextHeight) grid.style.height = nextHeight
  grid.classList.add('is-masonry-ready')
  masonrySignature = signature
  masonryIds = ids
  masonryHeights = heights
}

function scheduleMasonryLayout() {
  if (masonryFrame) return
  masonryFrame = window.requestAnimationFrame(() => {
    masonryFrame = 0
    if (!isJsMasonry.value) {
      resetMasonryStyles()
      return
    }
    const grid = gridRef.value
    if (!grid) return
    // 首次挂载时父容器可能还没完成布局，宽度为 0；短暂重试，避免卡片
    // 一直停在 visibility:hidden。
    if (grid.clientWidth <= 0) {
      if (masonryRetry < 40) {
        masonryRetry += 1
        window.clearTimeout(masonryRetryTimer)
        masonryRetryTimer = window.setTimeout(scheduleMasonryLayout, 50)
      }
      return
    }
    masonryRetry = 0
    layoutMasonry()
  })
}

function observeMasonryGrid() {
  masonryObserver?.disconnect()
  masonryObserver = null
  const grid = gridRef.value
  if (!grid || !isJsMasonry.value) return

  let lastWidth = grid.clientWidth
  // 只观察容器宽度。以前每张卡片都挂 ResizeObserver，图片加载/骨架消失都会
  // 触发一次全网格重排；卡片高度由比例样式决定，不需要逐张监听。
  masonryObserver = new ResizeObserver(() => {
    const nextWidth = grid.clientWidth
    if (nextWidth === lastWidth) return
    lastWidth = nextWidth
    scheduleMasonryLayout()
  })
  masonryObserver.observe(grid)
}

onMounted(() => {
  nextTick(() => {
    observeMasonryGrid()
    scheduleMasonryLayout()
  })
})

watch(
  () => [props.items, props.items.length, props.columns, props.flow, imageLayout.value, clientConfig.value.grid_gap],
  async () => {
    await nextTick()
    observeMasonryGrid()
    scheduleMasonryLayout()
  }
)

watch(photoRatioOverrides, () => {
  if (isJsMasonry.value) scheduleMasonryLayout()
})

onBeforeUnmount(() => {
  if (masonryFrame) {
    window.cancelAnimationFrame(masonryFrame)
    masonryFrame = 0
  }
  window.clearTimeout(masonryRetryTimer)
  masonryRetryTimer = 0
  if (ratioFrame.value) {
    window.cancelAnimationFrame(ratioFrame.value)
    ratioFrame.value = 0
  }
  masonryObserver?.disconnect()
  masonryObserver = null
})
</script>

<template>
  <div>
    <div
      v-if="items.length"
      ref="gridRef"
      class="photo-grid"
      :class="[
        {
          'is-compact': (columns || 5) >= 4,
          'is-flow': flow && imageLayout === 'masonry',
          'is-js-masonry': isJsMasonry
        },
        layoutClass
      ]"
      :style="{ '--cols': columns || 5 }"
    >
      <JustifiedGrid
        v-if="imageLayout === 'justified'"
        :ratios="justifiedRatios"
        :columns="columns || 5"
      >
        <template #default="{ index }">
          <PhotoCard
            :key="itemAt(index)?.id ?? index"
            v-memo="photoMemo(itemAt(index), index)"
            :item="itemAt(index)"
            :priority="index < 6"
            :data-photo-id="itemAt(index)?.id"
            :data-photo-index="index"
            :data-global-index="(startIndex || 0) + index"
            :select-mode="selectMode"
            :selected="selectedIds?.has(itemAt(index)?.id || -1) || false"
            :class="{ 'is-resume-target': resumeTarget !== null && (startIndex || 0) + index === resumeTarget }"
            @open="$emit('open', index)"
            @card-click="(id, ev) => emit('card-click', id, ev)"
            @press-start="(id, ev) => emit('press-start', id, ev)"
            @press-move="(ev) => emit('press-move', ev)"
            @press-end="emit('press-end')"
            @ratio="setPhotoRatio(itemAt(index), $event)"
          />
        </template>
      </JustifiedGrid>
      <template v-else>
        <PhotoCard
          v-for="(item, index) in items"
          :key="item.id"
          v-memo="[item.id, index, item.is_favorite, item.thumb_key, item.name, item.size, item.mtime, startIndex, resumeTarget, selectMode, selectedIds?.has(item.id)]"
          :item="item"
          :priority="index < 6"
          :data-photo-id="item.id"
          :data-photo-index="index"
          :data-global-index="(startIndex || 0) + index"
          :select-mode="selectMode"
          :selected="selectedIds?.has(item.id) || false"
          :class="{ 'is-resume-target': resumeTarget !== null && (startIndex || 0) + index === resumeTarget }"
          @open="$emit('open', index)"
          @card-click="(id, ev) => emit('card-click', id, ev)"
          @press-start="(id, ev) => emit('press-start', id, ev)"
          @press-move="(ev) => emit('press-move', ev)"
          @press-end="emit('press-end')"
        />
      </template>
    </div>

    <div
      v-else-if="loading"
      class="photo-grid"
      :class="[
        { 'is-compact': (columns || 5) >= 4 },
        imageLayout === 'justified' ? 'is-layout-crop' : layoutClass
      ]"
      :style="{ '--cols': columns || 5 }"
    >
      <div
        v-for="n in 12"
        :key="n"
        class="photo-skeleton is-card"
        :style="{ aspectRatio: n % 3 === 0 ? 3 / 4 : n % 4 === 0 ? 1 : 4 / 3 }"
      />
    </div>

    <div v-else class="empty-state">
      <div class="empty-icon"><UIcon name="i-lucide-image" /></div>
      <strong>{{ emptyTitle || '这里还没有照片' }}</strong>
      <p>{{ emptyHint || '点击右上角“扫描”，把本地目录加入图库。' }}</p>
      <div v-if="emptyAction !== false && $slots['empty-action']" class="empty-actions">
        <slot name="empty-action" />
      </div>
    </div>
  </div>
</template>
