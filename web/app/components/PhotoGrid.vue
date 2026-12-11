<script setup lang="ts">
const props = defineProps<{
  items: PhotoItem[]
  loading?: boolean
  columns?: number
  emptyTitle?: string
  emptyHint?: string
  flow?: boolean
  emptyAction?: boolean
}>()

defineEmits<{ open: [index: number] }>()

const { imageLayout, layoutClass } = useImageLayout()
const { clientConfig } = useGallery()
const gridRef = ref<HTMLElement | null>(null)
let masonryObserver: ResizeObserver | null = null
let masonryFrame = 0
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

function setPhotoRatio(item: PhotoItem | undefined, ratio: number) {
  if (!item || !Number.isFinite(ratio) || ratio <= 0) return
  if (photoRatioOverrides.value[item.id] === ratio) return
  photoRatioOverrides.value = { ...photoRatioOverrides.value, [item.id]: ratio }
}

function itemAt(index: number) {
  return props.items[index] || props.items[0]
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
}

function layoutMasonry() {
  masonryFrame = 0
  const grid = gridRef.value
  if (!grid || !isJsMasonry.value) return

  const cards = [...grid.querySelectorAll<HTMLElement>(':scope > .photo-card')]
  if (!cards.length) {
    grid.style.height = ''
    return
  }

  const columnCount = Math.max(1, Math.floor(props.columns || 5))
  const gap = Math.max(0, Number(clientConfig.value.grid_gap ?? 8))
  const width = grid.clientWidth
  if (width <= 0) return

  const columnWidth = Math.max(0, (width - gap * (columnCount - 1)) / columnCount)
  // 先统一宽度，再读取高度，避免逐张写宽造成反复布局。
  cards.forEach((card) => {
    const nextWidth = `${columnWidth}px`
    if (card.style.width !== nextWidth) card.style.width = nextWidth
  })

  const heights = Array<number>(columnCount).fill(0)
  let maxHeight = 0
  cards.forEach((card) => {
    let column = 0
    for (let i = 1; i < columnCount; i += 1) {
      if (heights[i] < heights[column]) column = i
    }
    const height = card.getBoundingClientRect().height
    const left = column * (columnWidth + gap)
    const top = heights[column]
    const nextLeft = `${left}px`
    const nextTop = `${top}px`
    if (card.style.left !== nextLeft) card.style.left = nextLeft
    if (card.style.top !== nextTop) card.style.top = nextTop
    heights[column] = top + height + gap
    if (heights[column] > maxHeight) maxHeight = heights[column]
  })

  const nextHeight = `${Math.max(0, maxHeight - gap)}px`
  if (grid.style.height !== nextHeight) grid.style.height = nextHeight
  grid.classList.add('is-masonry-ready')
}

function scheduleMasonryLayout() {
  if (masonryFrame) return
  masonryFrame = window.requestAnimationFrame(() => {
    if (isJsMasonry.value) layoutMasonry()
    else resetMasonryStyles()
  })
}

function observeMasonryCards() {
  masonryObserver?.disconnect()
  masonryObserver = null
  const grid = gridRef.value
  if (!grid || !isJsMasonry.value) return

  masonryObserver = new ResizeObserver(scheduleMasonryLayout)
  masonryObserver.observe(grid)
  grid.querySelectorAll<HTMLElement>(':scope > .photo-card').forEach((card) => {
    masonryObserver?.observe(card)
  })
}

onMounted(() => {
  nextTick(() => {
    observeMasonryCards()
    scheduleMasonryLayout()
  })
})

watch(
  () => [props.items, props.items.length, props.columns, props.flow, imageLayout.value, clientConfig.value.grid_gap],
  async () => {
    await nextTick()
    observeMasonryCards()
    scheduleMasonryLayout()
  }
)

onBeforeUnmount(() => {
  if (masonryFrame) {
    window.cancelAnimationFrame(masonryFrame)
    masonryFrame = 0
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
            :item="itemAt(index)"
            :data-photo-id="itemAt(index)?.id"
            :data-photo-index="index"
            @open="$emit('open', index)"
            @ratio="setPhotoRatio(itemAt(index), $event)"
          />
        </template>
      </JustifiedGrid>
      <template v-else>
        <PhotoCard
          v-for="(item, index) in items"
          :key="item.id"
          :item="item"
          :data-photo-id="item.id"
          :data-photo-index="index"
          @open="$emit('open', index)"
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
