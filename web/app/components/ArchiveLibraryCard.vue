<script setup lang="ts">
import type { ArchiveItem } from '~/composables/useArchiveGallery'

withDefaults(
  defineProps<{
    archive: ArchiveItem
    coverStyle?: Record<string, string | number>
    coverFailed?: boolean
    coverLoaded?: boolean
    deleting?: boolean
    metaText: string
    countText: string
    dateText: string
  }>(),
  {
    coverStyle: undefined,
    coverFailed: false,
    coverLoaded: false,
    deleting: false
  }
)

const emit = defineEmits<{
  open: []
  delete: []
  coverLoad: [event: Event]
  coverError: []
}>()
</script>

<template>
  <div class="archive-card-wrap" :data-archive-id="archive.id">
    <NuxtLink
      :to="`/archives/${archive.id}`"
      class="archive-card"
      @click="emit('open')"
    >
      <div
        class="archive-cover"
        :style="archive.cover && !coverFailed ? coverStyle : undefined"
      >
        <img
          v-if="archive.cover && !coverFailed"
          :src="archive.cover"
          :alt="archive.name"
          loading="lazy"
          :class="{ 'is-loaded': coverLoaded }"
          @load="emit('coverLoad', $event)"
          @error="emit('coverError')"
        />
        <div v-else class="archive-cover-empty">
          <UIcon name="i-lucide-file-archive" class="archive-icon" />
          <span>{{ archive.cache_ready ? '预览不可用' : '打开后生成预览' }}</span>
        </div>
        <span class="archive-ext">{{ (archive.name.split('.').pop() || 'zip').toUpperCase() }}</span>
        <span class="archive-cache" :class="{ 'is-ready': archive.cache_ready }">
          <UIcon :name="archive.cache_ready ? 'i-lucide-hard-drive-download' : 'i-lucide-hard-drive'" />
          {{ archive.cache_ready ? '已缓存' : '未缓存' }}
        </span>
        <span class="archive-shine" />
      </div>
      <div class="archive-body">
        <strong class="archive-title" :title="archive.name">{{ archive.name }}</strong>
        <p class="archive-meta">
          {{ formatBytes(archive.size) }} ·
          {{ metaText }}
        </p>
        <div class="archive-foot">
          <span v-if="archive.indexed"><UIcon name="i-lucide-images" /> {{ countText }}</span>
          <span v-else-if="archive.entry_count > 0"><UIcon name="i-lucide-list" /> {{ countText }}</span>
          <span v-else><UIcon name="i-lucide-clock" /> {{ countText }}</span>
          <span>{{ dateText }}</span>
        </div>
      </div>
    </NuxtLink>
    <button
      type="button"
      class="archive-card-delete"
      :disabled="deleting"
      :aria-label="`删除压缩包 ${archive.name}`"
      title="删除压缩包"
      @click.prevent.stop="emit('delete')"
    >
      <UIcon name="i-lucide-trash-2" />
    </button>
  </div>
</template>
