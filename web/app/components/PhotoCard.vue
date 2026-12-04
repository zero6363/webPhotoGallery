<script setup lang="ts">
const props = defineProps<{ item: PhotoItem }>()
defineEmits<{ open: [] }>()

const gallery = useGallery()
const loaded = ref(false)
const failed = ref(false)

const ratio = computed(() => {
  if (props.item.width > 0 && props.item.height > 0) {
    return props.item.width / props.item.height
  }
  return props.item.kind === 'video' ? 16 / 9 : 4 / 3
})

const meta = computed(() => {
  const bits = [formatBytes(props.item.size)]
  if (props.item.width && props.item.height) bits.push(`${props.item.width}×${props.item.height}`)
  return bits.join(' · ')
})
</script>

<template>
  <button type="button" class="photo-card" :title="item.name" @click="$emit('open')">
    <div class="photo-frame" :style="{ aspectRatio: ratio }">
      <div v-if="!loaded && !failed" class="photo-skeleton" />
      <img
        v-if="!failed"
        :src="gallery.thumbUrl(item)"
        :alt="item.name"
        loading="lazy"
        decoding="async"
        class="photo-img"
        :class="{ 'is-loaded': loaded }"
        @load="loaded = true"
        @error="failed = true"
      />
      <div v-else class="photo-fallback">
        <UIcon name="i-lucide-image-off" />
        <span>无法预览</span>
      </div>

      <div class="photo-shade" />

      <div class="photo-top">
        <span v-if="item.is_live" class="photo-chip is-live">
          <UIcon name="i-lucide-radio" /> 实况
        </span>
        <span v-else-if="item.kind === 'video'" class="photo-chip">
          <UIcon name="i-lucide-video" /> {{ formatDuration(item.duration) }}
        </span>
      </div>

      <span v-if="item.is_favorite" class="photo-favorite" title="已收藏">
        <UIcon name="i-lucide-heart" />
      </span>

      <span v-if="item.kind === 'video'" class="photo-play">
        <UIcon name="i-lucide-play" />
      </span>

      <div class="photo-info">
        <span class="photo-name">{{ item.name }}</span>
        <span class="photo-sub">{{ meta }}</span>
      </div>
    </div>
  </button>
</template>
