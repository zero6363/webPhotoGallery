<script setup lang="ts">
defineProps<{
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
      <PhotoCard
        v-for="(item, index) in items"
        :key="item.id"
        :item="item"
        :data-photo-id="item.id"
        :data-photo-index="index"
        @open="$emit('open', index)"
      />
    </div>

    <div
      v-else-if="loading"
      class="photo-grid"
      :class="[{ 'is-compact': (columns || 5) >= 4 }, layoutClass]"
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
