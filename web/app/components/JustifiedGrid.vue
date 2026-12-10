<script setup lang="ts">
import { buildJustifiedRows } from '~/utils/justifiedLayout'

const { clientConfig } = useGallery()

const props = withDefaults(
  defineProps<{
    ratios: number[]
    columns?: number
    gap?: number
  }>(),
  {
    columns: 5,
    gap: 8
  }
)

defineSlots<{
  default(props: { index: number; width: number; height: number }): any
}>()

const root = ref<HTMLElement | null>(null)
const availableWidth = ref(0)
let resizeObserver: ResizeObserver | null = null

function measure() {
  const next = root.value?.clientWidth || 0
  if (next !== availableWidth.value) availableWidth.value = next
}

const rows = computed(() =>
  buildJustifiedRows(
    props.ratios,
    availableWidth.value,
    props.columns,
    clientConfig.value.grid_gap ?? props.gap
  )
)

onMounted(() => {
  measure()
  if (typeof ResizeObserver !== 'undefined') {
    resizeObserver = new ResizeObserver(measure)
    if (root.value) resizeObserver.observe(root.value)
  } else {
    window.addEventListener('resize', measure)
  }
})

onBeforeUnmount(() => {
  resizeObserver?.disconnect()
  resizeObserver = null
  if (typeof window !== 'undefined') window.removeEventListener('resize', measure)
})
</script>

<template>
  <div ref="root" class="justified-grid">
    <div
      v-for="(row, rowIndex) in rows"
      :key="`${rowIndex}-${row.cells[0]?.index ?? 0}`"
      class="justified-row"
      :style="{ '--media-height': `${row.mediaHeight}px` }"
    >
      <div
        v-for="cell in row.cells"
        :key="cell.index"
        class="justified-cell"
        :style="{ width: `${cell.width}px` }"
      >
        <slot :index="cell.index" :width="cell.width" :height="row.mediaHeight" />
      </div>
    </div>
  </div>
</template>
