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
</script>

<template>
  <div>
    <div
      v-if="items.length"
      class="photo-grid"
      :class="[
        {
          'is-compact': (columns || 5) >= 4,
          'is-flow': flow && imageLayout === 'masonry'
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
