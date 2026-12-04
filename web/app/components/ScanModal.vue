<script setup lang="ts">
const { open, status, start } = useScan()

const percent = computed(() => {
  if (!status.value.total) return status.value.running ? 4 : 0
  return Math.min(100, Math.round((status.value.done / status.value.total) * 100))
})

const finished = computed(() => !status.value.running && status.value.phase === 'done')
const failed = computed(() => status.value.phase === 'error')

const phaseText = computed(() => {
  if (status.value.running) {
    if (status.value.phase === 'collect') return '正在收集文件'
    if (status.value.phase === 'process') return '正在生成缩略图'
    return '正在扫描'
  }
  if (failed.value) return '扫描失败'
  if (finished.value) return '扫描完成'
  return '准备就绪'
})
</script>

<template>
  <UModal
    v-model:open="open"
    :dismissible="true"
    :ui="{ content: 'max-w-lg' }"
    title="扫描图库"
  >
    <template #body>
      <div class="scan-panel">
        <div class="scan-visual" :class="{ 'is-running': status.running, 'is-error': failed }">
          <UIcon
            :name="status.running ? 'i-lucide-loader-circle' : failed ? 'i-lucide-triangle-alert' : 'i-lucide-scan-line'"
            :class="{ 'animate-spin': status.running }"
          />
        </div>

        <div class="scan-headline">
          <strong>{{ phaseText }}</strong>
          <span v-if="status.running">{{ status.done }} / {{ status.total || '…' }}</span>
          <span v-else-if="finished">共 {{ status.media_count }} 个媒体 · {{ status.archive_count }} 个压缩包</span>
        </div>

        <div class="scan-bar">
          <div class="scan-bar-fill" :style="{ width: `${percent}%` }" />
        </div>

        <p class="scan-message" :class="{ 'text-red-400': failed }">
          {{ status.message || '选择“开始扫描”后会增量更新索引，已有缩略图不会重复生成。' }}
        </p>

        <p v-if="status.running && status.current" class="scan-current" :title="status.current">
          {{ status.current }}
        </p>

        <div class="scan-stats">
          <div><b>{{ status.added }}</b><span>新增</span></div>
          <div><b>{{ status.updated }}</b><span>更新</span></div>
          <div><b>{{ status.removed }}</b><span>移除</span></div>
          <div :class="{ 'text-red-400': status.errors > 0 }"><b>{{ status.errors }}</b><span>错误</span></div>
        </div>
      </div>
    </template>

    <template #footer>
      <div class="scan-footer">
        <span v-if="status.running" class="scan-hint">可以关闭此窗口，扫描会在后台继续</span>
        <span v-else class="scan-hint">缩略图按需生成，首次浏览大图库会稍慢</span>
        <div class="flex items-center gap-2">
          <UButton v-if="!status.running" color="primary" variant="soft" @click="start">
            {{ finished ? '重新扫描' : '开始扫描' }}
          </UButton>
          <UButton color="neutral" variant="ghost" @click="open = false">关闭</UButton>
        </div>
      </div>
    </template>
  </UModal>
</template>
