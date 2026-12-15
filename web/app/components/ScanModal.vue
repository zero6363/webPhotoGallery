<script setup lang="ts">
const scan = useScan()
const { open, status, start, cancel, clearQueue, cancelAll, removeQueued, acquireDetail, releaseDetail } = scan
const gallery = useGallery()

// 弹窗打开时才订阅完整状态；关闭后只保留顶部按钮使用的轻量摘要。
watch(
  open,
  (isOpen) => {
    if (isOpen) {
      acquireDetail('scan-modal')
    } else {
      releaseDetail('scan-modal')
    }
  },
  { immediate: true }
)
onBeforeUnmount(() => releaseDetail('scan-modal'))

onMounted(() => {
  gallery.ensureConfig()
})

const percent = computed(() => {
  if (status.value.phase === 'queued') return 0
  if (!status.value.total) return status.value.phase === 'done' ? 100 : status.value.running ? 4 : 0
  return Math.min(100, Math.round((status.value.done / status.value.total) * 100))
})

const finished = computed(() => !status.value.running && status.value.phase === 'done')
const cancelled = computed(() => status.value.phase === 'cancelled')
const cancelling = computed(() => status.value.phase === 'cancelling')
const failed = computed(() => status.value.phase === 'error')
const hasFfmpeg = computed(() => gallery.clientConfig.value.has_ffmpeg)
const videoThumbWarning = computed(
  () => status.value.videos > 0 && !hasFfmpeg.value
)
const showThumbProgress = computed(
  () => status.value.thumb_total > 0
)
const thumbSkippedNote = computed(
  () => status.value.thumb_skipped && status.value.images > 0
)
const pendingCount = computed(() => Math.max(0, status.value.queued || 0))
const scanBusy = computed(
  () =>
    status.value.running ||
    status.value.queued > 0 ||
    status.value.phase === 'queued'
)

function formatMs(ms: number) {
  if (!Number.isFinite(ms) || ms <= 0) return '0 ms'
  if (ms < 1000) return `${Math.round(ms)} ms`
  return `${(ms / 1000).toFixed(ms >= 10_000 ? 1 : 2)} s`
}

const phaseText = computed(() => {
  if (cancelling.value) return '正在终止扫描'
  if (status.value.running) {
    if (status.value.phase === 'collect') return '正在收集文件'
    if (status.value.phase === 'process') {
      return status.value.scan_threads > 1
        ? `正在读取媒体信息并建立索引（${status.value.scan_threads} 线程）`
        : '正在读取媒体信息并建立索引'
    }
    if (status.value.phase === 'cleanup') return '正在清理失效索引'
    return '正在扫描'
  }
  if (failed.value) return '扫描失败'
  if (finished.value) return '扫描完成'
  if (pendingCount.value > 0 || status.value.phase === 'queued') return '新一轮已排队'
  if (cancelled.value) return '上一轮扫描已终止'
  return '准备就绪'
})

const scopeText = computed(() => status.value.scope || '整个图库')
const originText = computed(() => {
  const label = status.value.origin_label
  if (!status.value.running || !label) return ''
  return `由${label}触发`
})

const messageText = computed(() => {
  const current = status.value
  if (!current.running && (pendingCount.value > 0 || current.phase === 'queued')) {
    return '新一轮已排队；轮到时从 0 计算本轮进度。'
  }
  if (cancelled.value) {
    return '上一轮结果已保留；未处理文件、压缩包索引与失效清理没有执行。'
  }
  return current.message || '选择“开始扫描”后会增量更新索引，并校验缩略图；缺失的缩略图会补生成。'
})

// 失败明细：后端 warnings 已是最新在前；旧版后端只给拼接的 warning 字符串，
// 这里做兼容，把它当成单条展示。
const warningList = computed<string[]>(() => {
  const list = status.value.warnings
  if (Array.isArray(list) && list.length) return list
  return status.value.warning ? [status.value.warning] : []
})
const showAllWarnings = ref(false)
const visibleWarnings = computed(() =>
  showAllWarnings.value ? warningList.value : warningList.value.slice(0, 3)
)
</script>

<template>
  <UModal
    v-model:open="open"
    :dismissible="true"
    :close="{ 'aria-label': '关闭扫描弹窗', title: '关闭' }"
    :ui="{
      overlay: 'scan-modal-overlay',
      content: 'scan-modal-content max-w-lg',
      header: 'scan-modal-header',
      title: 'scan-modal-title',
      body: 'scan-modal-body',
      footer: 'scan-modal-footer',
      close: 'scan-modal-close'
    }"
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
          <span v-if="status.running && status.total" class="scan-progress-count">{{ status.done }} / {{ status.total }}</span>
          <span v-else-if="status.running" class="scan-progress-count">准备中…</span>
          <span v-else-if="finished" class="scan-scope">
            媒体 {{ status.media_count + status.favorite_count }}（主图库 {{ status.media_count }} · 收藏 {{ status.favorite_count }}） · 压缩包 {{ status.archive_count }}
          </span>
          <span v-else-if="pendingCount > 0 || status.phase === 'queued'" class="scan-scope">
            新一轮已排队 · 开始后从 0 计算本轮进度
          </span>
          <span v-else-if="cancelled" class="scan-scope">
            上一轮完成 {{ status.done }} / {{ status.total || '—' }} · 新增 {{ status.added }} · 更新 {{ status.updated }}
          </span>
        </div>

        <p class="scan-scope-line">
          范围：<span :title="scopeText">{{ scopeText }}</span>
          <span v-if="originText" class="scan-origin-tag">{{ originText }}</span>
        </p>

        <div class="scan-bar">
          <div class="scan-bar-fill" :style="{ width: `${percent}%` }" />
        </div>

        <p class="scan-message" :class="{ 'text-red-400': failed }">
          {{ messageText }}
        </p>

        <p v-if="status.running && status.current" class="scan-current" :title="status.current">
          {{ status.current }}
        </p>

        <div v-if="status.images || status.videos || status.archives" class="scan-kinds">
          <span>{{ cancelled || status.phase === 'queued' ? '上一轮' : '本批' }}：图片 {{ status.images }}</span>
          <span>视频 {{ status.videos }}</span>
          <span>压缩包 {{ status.archives }}<template v-if="status.archive_errors">（失败 {{ status.archive_errors }}）</template></span>
          <span v-if="status.scan_threads > 0">线程 {{ status.scan_threads }}</span>
        </div>

        <div v-if="showThumbProgress" class="scan-thumbs">
          <span>缩略图 / 视频封面 {{ status.thumb_done }} / {{ status.thumb_total }}</span>
          <span v-if="status.thumb_errors" class="scan-thumb-errors">失败 {{ status.thumb_errors }}</span>
        </div>

        <p v-if="videoThumbWarning" class="scan-warning">
          <UIcon name="i-lucide-triangle-alert" />
          <span>检测到视频，但当前没有可用的 ffmpeg。视频封面会在扫描时生成失败，请到设置 → 视频与 ffmpeg 配置 ffmpeg 路径。</span>
        </p>
        <details v-if="warningList.length" class="scan-warning-list" open>
          <summary class="scan-warning-summary">
            <span class="scan-warning-head-icon"><UIcon name="i-lucide-triangle-alert" /></span>
            <span class="scan-warning-title">失败明细</span>
            <span class="scan-warning-count">{{ warningList.length }}</span>
            <UIcon name="i-lucide-chevron-down" class="scan-warning-chevron" />
          </summary>
          <div class="scan-warning-body">
            <ul class="scan-warning-items">
              <li v-for="(item, i) in visibleWarnings" :key="i" class="scan-warning-item">
                <span class="scan-warning-index">{{ String(i + 1).padStart(2, '0') }}</span>
                <span class="scan-warning-text">{{ item }}</span>
              </li>
            </ul>
            <button
              v-if="warningList.length > 3"
              type="button"
              class="scan-warning-toggle"
              @click="showAllWarnings = !showAllWarnings"
            >
              {{ showAllWarnings ? '收起' : `查看全部 ${warningList.length} 条` }}
              <UIcon :name="showAllWarnings ? 'i-lucide-chevron-up' : 'i-lucide-chevron-down'" />
            </button>
          </div>
        </details>

        <div v-if="pendingCount > 0 && status.queue.length" class="scan-queue">
          <span class="scan-queue-label">等待队列</span>
          <span
            v-for="item in status.queue.slice(0, 3)"
            :key="item.id"
            class="scan-queue-item"
            :title="`${item.label}（${item.origin_label}触发）`"
          >
            {{ item.label }}<em v-if="item.origin !== 'manual'"> · {{ item.origin_label }}</em>
            <button type="button" class="scan-queue-remove" aria-label="取消这个排队任务" @click="removeQueued(item.id)">
              <UIcon name="i-lucide-x" />
            </button>
          </span>
          <span v-if="status.queue.length > 3" class="scan-queue-more">等 {{ status.queue.length }} 个</span>
        </div>

        <div class="scan-stats">
          <div><b>{{ status.added }}</b><span>新增</span></div>
          <div><b>{{ status.updated }}</b><span>更新</span></div>
          <div><b>{{ status.skipped }}</b><span>未变</span></div>
          <div><b>{{ status.removed }}</b><span>移除</span></div>
          <div :class="{ 'text-red-400': status.errors > 0 }"><b>{{ status.errors }}</b><span>错误</span></div>
        </div>

        <details v-if="finished || cancelled || thumbSkippedNote || status.archives > 0" class="scan-details">
          <summary>{{ cancelled || status.phase === 'queued' ? '上一轮说明与耗时' : '本轮说明与耗时' }}</summary>
          <div class="scan-details-body">
            <p v-if="thumbSkippedNote" class="scan-note">
              <UIcon name="i-lucide-info" />
              <span>原图浏览模式：本次扫描跳过图片缩略图；{{ status.videos > 0 ? '视频封面仍会生成，已计入上方进度。' : '只显示图片，不生成缩略图。' }}</span>
            </p>
            <p v-else-if="status.images + status.videos > 0" class="scan-note">
              <UIcon name="i-lucide-info" />
              <span>已识别 {{ status.images }} 张图片、{{ status.videos }} 个视频；扫描阶段生成或校验网格缩略图与视频封面，大图预览首次打开时生成。</span>
            </p>
            <p v-if="status.archives > 0" class="scan-note">
              <UIcon name="i-lucide-info" />
              <span>压缩包扫描只尝试靠前第一张图做封面，打开预览时才读取完整目录并建立索引。</span>
            </p>
            <ul v-if="(finished || cancelled) && status.total_ms" class="scan-timings">
              <li><span>总耗时</span><b>{{ formatMs(status.total_ms) }}</b></li>
              <li><span>收集</span><b>{{ formatMs(status.collect_ms) }}</b></li>
              <li><span>媒体信息</span><b>{{ formatMs(status.media_info_ms) }}</b></li>
              <li v-if="status.probe_ms"><span>探测</span><b>{{ formatMs(status.probe_ms) }}</b></li>
              <li><span>缩略图 / 封面</span><b>{{ formatMs(status.thumb_ms) }}</b></li>
              <li v-if="status.archives"><span>压缩包</span><b>{{ formatMs(status.archive_ms) }}</b></li>
              <li><span>清理</span><b>{{ formatMs(status.cleanup_ms) }}</b></li>
            </ul>
          </div>
        </details>
      </div>
    </template>

    <template #footer>
      <div class="scan-footer">
        <span v-if="cancelling" class="scan-hint">正在终止；当前文件完成后停止，已完成进度会保留</span>
        <span v-else-if="status.running" class="scan-hint">后台继续；其他目录可加入扫描队列</span>
        <span v-else-if="pendingCount > 0 || status.phase === 'queued'" class="scan-hint">新一轮已排队，轮到时从 0 开始</span>
        <span v-else-if="cancelled" class="scan-hint">上一轮结果已保留；点“重新扫描全库”会开始新一轮，进度从 0 计算</span>
        <span v-else-if="status.thumb_lazy" class="scan-hint">
          只建索引 · 未命中缩略图浏览时回退原图
        </span>
        <span v-else-if="status.thumb_skipped" class="scan-hint">
          原图模式 · 图片缩略图跳过<template v-if="status.videos"> · 视频封面扫描期生成</template>
        </span>
        <span v-else class="scan-hint">扫描会校验索引并复用缓存 · 缩略图与视频封面在扫描期后台生成，浏览只读缓存、缺图回退原图 · 压缩包打开时索引</span>
        <div class="flex items-center gap-2">
          <UButton
            v-if="status.running && !cancelling"
            color="error"
            variant="soft"
            class="scan-action"
            @click="cancel"
          >
            停止当前
          </UButton>
          <UButton
            v-else-if="pendingCount > 0 && !cancelling"
            color="neutral"
            variant="soft"
            class="scan-action"
            @click="clearQueue"
          >
            清空队列
          </UButton>
          <UButton v-if="scanBusy && !cancelling" color="error" variant="ghost" class="scan-action" @click="cancelAll">
            全部停止
          </UButton>
          <UButton v-else-if="cancelling" color="neutral" variant="soft" class="scan-action" disabled>
            正在停止…
          </UButton>
          <UButton v-if="!scanBusy" color="primary" variant="solid" class="scan-action" @click="start()">
            {{ finished || cancelled ? '重新扫描全库' : '开始扫描' }}
          </UButton>
          <UButton color="neutral" variant="ghost" class="scan-action scan-close" @click="open = false">关闭</UButton>
        </div>
      </div>
    </template>
  </UModal>
</template>
