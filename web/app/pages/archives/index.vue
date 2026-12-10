<script setup lang="ts">
import type { ArchiveItem } from '~/composables/useArchiveGallery'

useHead({ title: '压缩包图库 · 相屿' })

const archives = useArchiveGallery()
const api = useApi()
const gallery = useGallery()
const { imageLayout } = useImageLayout()
const { columns, pageSize } = gallery
const { folder, treeMode, search, sort, dir, items, featured, total, regularTotal, loading, hasMore, page, pageCount, loadPage, loadMore } = archives
const maxColumns = 16
const mainEl = ref<HTMLElement | null>(null)
const archiveContentWidth = ref(import.meta.client ? window.innerWidth : 1440)
let archiveResizeObserver: ResizeObserver | null = null
const isPreviewable = (archive: ArchiveItem) => archive.indexed && (archive.image_count || 0) > 0
const { generation, openModal } = useScan()
const bootError = ref('')
const deleteTarget = ref<ArchiveItem | null>(null)
const confirmDelete = ref(false)
const deleting = ref(false)
const deleteError = ref('')
const coverFailed = ref<Record<number, boolean>>({})
const coverRatios = ref<Record<number, number>>({})
const coverLoaded = ref<Record<number, boolean>>({})

useLoadMoreOnScroll({
  container: mainEl,
  hasMore,
  loading,
  count: computed(() => items.value.length),
  trigger: columns,
  loadMore,
  threshold: 520
})

function markCoverFailed(id: number) {
  coverFailed.value[id] = true
}

function onCoverLoad(id: number, event: Event) {
  const image = event.target as HTMLImageElement
  if (image.naturalWidth > 0 && image.naturalHeight > 0) {
    coverRatios.value[id] = image.naturalWidth / image.naturalHeight
  }
  coverLoaded.value[id] = true
}

function coverStyle(id: number) {
  const ratio = coverRatios.value[id]
  return ratio ? { aspectRatio: ratio } : undefined
}

const featuredArchive = computed<ArchiveItem | null>(() => {
  // 服务端已经按“无搜索 + 第 1 页”筛选；这里只兜底检查缓存状态。
  return featured.value?.cache_ready ? featured.value : null
})
const gridItems = computed(() => items.value)
const hasAnyArchive = computed(() => gridItems.value.length > 0 || Boolean(featuredArchive.value))
const displayTotal = computed(() => total.value)
const archiveCoverRatios = computed(() =>
  gridItems.value.map((archive) => coverRatios.value[archive.id] || 16 / 10)
)
function archiveAt(index: number) {
  return gridItems.value[index] || gridItems.value[0]
}
const archiveJustifiedColumns = computed(() => {
  const capacity = Math.max(1, Math.floor((archiveContentWidth.value || 1440) / 170))
  return Math.max(1, Math.min(columns.value, capacity))
})
const featuredReadIndex = computed(() => {
  const archive = featuredArchive.value
  if (!archive?.progress) return 0
  return Math.max(0, Math.min(archive.progress.last_index + 1, archive.image_count))
})
const featuredPercent = computed(() => {
  const count = featuredArchive.value?.image_count || 0
  return count > 0 ? Math.round((featuredReadIndex.value / count) * 100) : 0
})
const featuredActionLabel = computed(() =>
  featuredArchive.value?.progress ? '继续查看' : '开始浏览'
)
const featuredPreviews = computed(() => {
  const archive = featuredArchive.value
  if (!archive?.preview_entries?.length) return []
  return archive.preview_entries.slice(0, 2).map((index, order) => ({
    index,
    src: `/api/archives/${archive.id}/entries/${index}/thumb`,
    alt: `${archive.name} 预览 ${order + 1}`
  }))
})

const featuredStrip = computed(() => {
  const archive = featuredArchive.value
  if (!archive?.preview_entries?.length) return []
  return archive.preview_entries.slice(0, 5).map((index, order) => ({
    index,
    src: `/api/archives/${archive.id}/entries/${index}/thumb`,
    alt: `${archive.name} 包内预览 ${order + 1}`
  }))
})

const featuredRemaining = computed(() => {
  const archive = featuredArchive.value
  if (!archive) return 0
  return Math.max(0, archive.image_count - featuredStrip.value.length)
})

function requestDelete(archive: ArchiveItem) {
  deleteTarget.value = archive
  deleteError.value = ''
  confirmDelete.value = true
}

async function deleteArchive() {
  if (!deleteTarget.value || deleting.value) return
  deleting.value = true
  deleteError.value = ''
  try {
    await api(`/api/archives/${deleteTarget.value.id}/delete`, { method: 'POST' })
    confirmDelete.value = false
    deleteTarget.value = null
    await archives.reload()
  } catch (e: any) {
    deleteError.value = e?.data?.message || e?.message || '删除压缩包失败，请稍后重试'
    confirmDelete.value = false
  } finally {
    deleting.value = false
  }
}

const showToolbarFilters = computed(() => loading.value || items.value.length > 0 || total.value > 0 || Boolean(search.value.trim()))
const showEmptyAction = computed(() => Boolean(search.value.trim()) || items.value.length === 0)
const emptyTitle = computed(() => {
  if (search.value.trim()) return '没有匹配的压缩包'
  if (folder.value) return treeMode.value ? '这个目录及其子目录还没有压缩包' : '当前目录没有压缩包'
  return '还没有发现压缩包'
})
const emptyHint = computed(() => {
  if (search.value.trim()) return '换个关键词，或清空搜索查看全部压缩包。'
  if (folder.value) {
    return treeMode.value
      ? '当前目录和下级目录里都没有可展示的压缩包。'
      : '可以勾选左侧“包含子目录”，查看下级目录里的压缩包。'
  }
  return '扫描目录里的 zip / cbz 会自动出现在这里。'
})

const sortItems = [
  { value: 'name', label: '按文件名' },
  { value: 'mtime', label: '按修改时间' },
  { value: 'size', label: '按文件大小' }
]

const imageTotal = computed(() =>
  items.value.reduce((sum, a) => sum + (a.indexed ? a.image_count || 0 : 0), 0)
)
const hasUnindexed = computed(() => items.value.some((a) => !a.indexed))

function archiveMetaText(archive: ArchiveItem) {
  if (archive.indexed) return `${archive.entry_count} 个条目`
  if (archive.entry_count > 0) return `扫描到 ${archive.entry_count} 个文件 · 待识别图片`
  return '打开后建立索引'
}

function archiveCountText(archive: ArchiveItem) {
  if (archive.indexed) return `${archive.image_count} 张图`
  if (archive.entry_count > 0) return '未建立索引'
  return '待预览'
}

function jumpToArchiveStart() {
  const container = mainEl.value
  if (!container) return
  const anchor = container.querySelector<HTMLElement>(
    '.archive-feature-wrap, .archive-section-head, .archive-grid'
  )
  if (!anchor) return
  const containerRect = container.getBoundingClientRect()
  const anchorRect = anchor.getBoundingClientRect()
  container.scrollTop = Math.max(
    0,
    container.scrollTop + anchorRect.top - containerRect.top - 12
  )
}

function jumpToArchive(archive: ArchiveItem) {
  const container = mainEl.value
  if (!container) return
  const target = container.querySelector<HTMLElement>(
    `[data-archive-id="${archive.id}"]`
  )
  if (!target) {
    jumpToArchiveStart()
    return
  }
  const containerRect = container.getBoundingClientRect()
  const targetRect = target.getBoundingClientRect()
  container.scrollTop = Math.max(
    0,
    container.scrollTop + targetRect.top - containerRect.top - 12
  )
}

const ARCHIVE_RETURN_KEY = 'archives.return-focus'
const ARCHIVE_RETURN_TTL = 5 * 60 * 1000

interface ArchiveReturnState {
  id: number
  page: number
  scrollTop: number
  savedAt: number
}

function rememberArchiveOpen(archive: ArchiveItem | null) {
  if (!import.meta.client || !archive) return
  try {
    sessionStorage.setItem(
      ARCHIVE_RETURN_KEY,
      JSON.stringify({
        id: archive.id,
        page: page.value,
        scrollTop: mainEl.value?.scrollTop ?? 0,
        savedAt: Date.now()
      } satisfies ArchiveReturnState)
    )
  } catch {
    // 隐私模式或存储被禁用时不影响正常打开。
  }
}

function takeArchiveReturn(): ArchiveReturnState | null {
  if (!import.meta.client) return null
  try {
    const raw = sessionStorage.getItem(ARCHIVE_RETURN_KEY)
    if (!raw) return null
    sessionStorage.removeItem(ARCHIVE_RETURN_KEY)
    const saved = JSON.parse(raw) as Partial<ArchiveReturnState>
    if (
      typeof saved.id !== 'number' ||
      typeof saved.page !== 'number' ||
      typeof saved.scrollTop !== 'number' ||
      typeof saved.savedAt !== 'number' ||
      Date.now() - saved.savedAt > ARCHIVE_RETURN_TTL
    ) {
      return null
    }
    return {
      id: saved.id,
      page: saved.page,
      scrollTop: saved.scrollTop,
      savedAt: saved.savedAt
    }
  } catch {
    return null
  }
}

async function restoreArchiveFocus() {
  const container = mainEl.value
  if (!container) return
  const saved = takeArchiveReturn()
  if (!saved) return

  await loadPage(Math.min(Math.max(Math.trunc(saved.page), 1), pageCount.value))
  await nextTick()
  let target: HTMLElement | null = null
  for (let attempt = 0; attempt < 20 && !target; attempt += 1) {
    target = container.querySelector<HTMLElement>(
      `[data-archive-id="${saved.id}"]`
    )
    if (!target) {
      await new Promise<void>((resolve) => setTimeout(resolve, 40))
    }
  }
  if (!target) {
    container.scrollTop = saved.scrollTop
    return
  }

  const containerRect = container.getBoundingClientRect()
  const targetRect = target.getBoundingClientRect()
  container.scrollTop = Math.max(
    0,
    container.scrollTop + targetRect.top - containerRect.top - 12
  )
}

function changeSort() {
  archives.setSort(sort.value)
}

function toggleSortDir() {
  archives.toggleDir()
}

function clearFolder() {
  archives.setFolder('')
}

let timer: ReturnType<typeof setTimeout> | null = null
watch(search, () => {
  if (timer) clearTimeout(timer)
  timer = setTimeout(() => archives.reload(), 260)
})

watch(generation, () => {
  archives.reload()
})

onMounted(async () => {
  mainEl.value = document.querySelector('.main-panel') as HTMLElement | null
  if (mainEl.value) {
    archiveContentWidth.value = mainEl.value.clientWidth
    if (typeof ResizeObserver !== 'undefined') {
      archiveResizeObserver = new ResizeObserver(() => {
        archiveContentWidth.value = mainEl.value?.clientWidth || 0
      })
      archiveResizeObserver.observe(mainEl.value)
    }
  }
  try {
    await archives.load()
    await restoreArchiveFocus()
  } catch {
    bootError.value = '无法读取压缩包索引，请确认服务已启动并完成扫描。'
  }
})
onBeforeUnmount(() => {
  archiveResizeObserver?.disconnect()
  archiveResizeObserver = null
  if (timer) clearTimeout(timer)
  if (import.meta.client && window.innerWidth <= 760) document.body.style.overflow = ''
})
</script>

<template>
  <div class="page">
    <header class="page-head gallery-head">
      <div class="page-heading">
        <p class="page-eyebrow">
          LOCAL LIBRARY / ARCHIVES
        </p>
        <h1 class="page-title">{{ folder ? '压缩包目录' : '压缩包图库' }}</h1>
        <p class="page-sub" :title="folder || ''">
          {{ folder || '把 zip / cbz 当成一本可以直接翻阅的相册' }}
        </p>
      </div>
      <div class="page-figures">
        <div class="figure">
          <b>{{ displayTotal }}</b>
          <span>压缩包</span>
        </div>
        <div class="figure">
          <b>{{ hasUnindexed ? '—' : imageTotal }}</b>
          <span>包内图片</span>
        </div>
      </div>
    </header>

    <div class="toolbar archive-toolbar">
      <div class="archive-source">
        <UIcon name="i-lucide-library" />
        <span>本地书架</span>
      </div>

      <GalleryListToolbar
        v-if="showToolbarFilters"
        :search="search"
        :sort="sort"
        :dir="dir"
        :columns="columns"
        :page="page"
        :page-count="pageCount"
        :page-size="pageSize"
        :total="regularTotal"
        :loaded="items.length"
        :sort-options="sortItems"
        search-label="搜索压缩包"
        placeholder="搜索压缩包"
        :max-columns="maxColumns"
        :column-title="imageLayout === 'justified' ? '调整图片密度（实际列数随横竖比例变化）' : '调整列数'"
        @update:search="search = $event"
        @update:columns="columns = $event"
        @sort="changeSort"
        @toggle-dir="toggleSortDir"
        @jump="loadPage"
        @load-more="loadMore()"
      />
    </div>

    <div v-if="folder" class="folder-chip-row">
      <button type="button" class="folder-chip" @click="clearFolder()">
        <UIcon name="i-lucide-folder" />
        <span>{{ folder }}</span>
        <UIcon name="i-lucide-circle-x" />
      </button>
    </div>

    <div v-if="bootError" class="notice-error">
      <UIcon name="i-lucide-plug-zap" />
      <span>{{ bootError }}</span>
      <button type="button" @click="archives.load()">重试</button>
    </div>

    <div v-if="deleteError" class="notice-error">
      <UIcon name="i-lucide-circle-alert" />
      <span>{{ deleteError }}</span>
    </div>

    <template v-if="hasAnyArchive">
      <section v-if="featuredArchive" class="archive-feature-wrap" :data-archive-id="featuredArchive.id">
        <NuxtLink
          :to="featuredArchive.progress ? `/archives/${featuredArchive.id}?resume=1` : `/archives/${featuredArchive.id}`"
          class="archive-feature"
          @click="rememberArchiveOpen(featuredArchive)"
        >
          <div class="archive-feature-media" :class="{ 'is-preview-pair': featuredPreviews.length > 1 }">
            <template v-if="featuredPreviews.length">
              <img
                v-for="preview in featuredPreviews"
                :key="preview.index"
                :src="preview.src"
                :alt="preview.alt"
              />
            </template>
            <img v-else-if="featuredArchive.cover" :src="featuredArchive.cover" :alt="featuredArchive.name" />
            <div v-else class="archive-feature-fallback">
              <UIcon name="i-lucide-file-archive" />
            </div>
            <span class="archive-ext">{{ (featuredArchive.name.split('.').pop() || 'zip').toUpperCase() }} · {{ featuredArchive.image_count }} 张</span>
            <span class="archive-feature-status">
              <UIcon name="i-lucide-hard-drive-download" />
              已缓存 · 最近打开
            </span>
          </div>

          <div class="archive-feature-body">
            <div class="archive-feature-kicker">RECENTLY OPENED / READY</div>
            <h2 class="archive-feature-title" :title="featuredArchive.name">{{ featuredArchive.name }}</h2>
            <p class="archive-feature-path" :title="featuredArchive.path">{{ featuredArchive.path }}</p>
            <div class="archive-feature-meta">
              <span>{{ formatBytes(featuredArchive.size) }}</span>
              <span>{{ featuredArchive.entry_count }} 个条目</span>
              <span>{{ featuredArchive.image_count }} 张图</span>
            </div>

            <div class="archive-feature-progress-row">
              <span class="archive-feature-count"><b>{{ featuredReadIndex }}</b> / {{ featuredArchive.image_count }} 张</span>
              <span v-if="featuredArchive.progress">上次看到第 {{ featuredReadIndex }} 张</span>
              <span v-else>尚未开始阅读</span>
            </div>
            <div class="archive-feature-track" aria-hidden="true">
              <span :style="{ width: `${featuredPercent}%` }" />
            </div>

            <div class="archive-feature-actions">
              <span class="archive-feature-primary">
                {{ featuredActionLabel }}
                <UIcon name="i-lucide-arrow-right" />
              </span>
              <span class="archive-feature-secondary">打开压缩包</span>
            </div>
            <p class="archive-feature-note">缓存已就绪；再次打开只读取本地文件，不会重复解压。</p>
          </div>
        </NuxtLink>

        <button
          type="button"
          class="archive-card-delete archive-feature-delete"
          :disabled="deleting"
          :aria-label="`删除压缩包 ${featuredArchive.name}`"
          title="删除压缩包"
          @click.prevent.stop="requestDelete(featuredArchive)"
        >
          <UIcon name="i-lucide-trash-2" />
        </button>
      </section>

      <section v-if="featuredStrip.length >= 4" class="archive-strip">
        <div class="archive-strip-head">
          <span>包内预览</span>
          <span>{{ featuredArchive?.image_count }} 张 · 已缓存</span>
        </div>
        <div class="archive-strip-grid">
          <NuxtLink
            v-for="preview in featuredStrip"
            :key="preview.index"
            :to="`/archives/${featuredArchive?.id}`"
            class="archive-strip-item"
            @click="rememberArchiveOpen(featuredArchive)"
          >
            <img :src="preview.src" :alt="preview.alt" loading="lazy" />
          </NuxtLink>
          <NuxtLink
            v-if="featuredRemaining > 0"
            :to="`/archives/${featuredArchive?.id}`"
            class="archive-strip-item is-more"
            @click="rememberArchiveOpen(featuredArchive)"
          >
            <strong>+{{ featuredRemaining }}</strong>
            <span>查看全部</span>
          </NuxtLink>
        </div>
      </section>

      <div v-if="gridItems.length" class="archive-section-head">
        <span>{{ search.trim() ? '搜索结果' : featuredArchive ? '其他压缩包' : '全部压缩包' }}</span>
        <em>{{ gridItems.length }}</em>
      </div>

      <JustifiedGrid
        v-if="gridItems.length && imageLayout === 'justified'"
        class="archive-justified-grid"
        :ratios="archiveCoverRatios"
        :columns="archiveJustifiedColumns"
      >
        <template #default="{ index }">
          <ArchiveLibraryCard
            v-if="archiveAt(index)"
            :key="archiveAt(index).id"
            :archive="archiveAt(index)"
            :cover-failed="Boolean(coverFailed[archiveAt(index).id])"
            :cover-loaded="Boolean(coverLoaded[archiveAt(index).id])"
            :deleting="deleting"
            :meta-text="archiveMetaText(archiveAt(index))"
            :count-text="archiveCountText(archiveAt(index))"
            :date-text="formatDateTime(new Date(archiveAt(index).mtime * 1000).toISOString())"
            @open="rememberArchiveOpen(archiveAt(index))"
            @delete="requestDelete(archiveAt(index))"
            @cover-load="onCoverLoad(archiveAt(index).id, $event)"
            @cover-error="markCoverFailed(archiveAt(index).id)"
          />
        </template>
      </JustifiedGrid>

      <div
        v-else-if="gridItems.length"
        class="archive-grid is-cover-flow"
        :class="{ 'is-single': gridItems.length === 1 }"
        :style="{ '--archive-columns': columns }"
      >
        <ArchiveLibraryCard
          v-for="archive in gridItems"
          :key="archive.id"
          :archive="archive"
          :cover-style="archive.cover && !coverFailed[archive.id] ? coverStyle(archive.id) : undefined"
          :cover-failed="Boolean(coverFailed[archive.id])"
          :cover-loaded="Boolean(coverLoaded[archive.id])"
          :deleting="deleting"
          :meta-text="archiveMetaText(archive)"
          :count-text="archiveCountText(archive)"
          :date-text="formatDateTime(new Date(archive.mtime * 1000).toISOString())"
          @open="rememberArchiveOpen(archive)"
          @delete="requestDelete(archive)"
          @cover-load="onCoverLoad(archive.id, $event)"
          @cover-error="markCoverFailed(archive.id)"
        />
      </div>
    </template>

    <div
      v-if="items.length"
      class="infinite-foot archive-infinite-foot"
      aria-live="polite"
    >
      <span v-if="loading && hasMore">
        <UIcon name="i-lucide-loader-circle" class="animate-spin" />
        正在加载更多压缩包
      </span>
      <span v-else-if="hasMore">
        继续下滑加载更多 · 已显示 {{ items.length }} / {{ total }} 个
        <button type="button" class="infinite-more" @click="loadMore()">立即加载</button>
      </span>
      <span v-else>已加载全部 {{ items.length }} 个压缩包</span>
    </div>

    <div v-if="!hasAnyArchive && loading" class="archive-grid">
      <div v-for="n in 8" :key="n" class="archive-card is-skeleton">
        <div class="archive-cover" />
        <div class="archive-body">
          <div class="skeleton-line is-title" />
          <div class="skeleton-line" />
        </div>
      </div>
    </div>

    <div v-else-if="!hasAnyArchive" class="empty-state">
      <div class="empty-icon"><UIcon name="i-lucide-archive" /></div>
      <strong>{{ emptyTitle }}</strong>
      <p>{{ emptyHint }}</p>
      <div v-if="showEmptyAction" class="empty-actions">
        <UButton
          v-if="search"
          color="neutral"
          variant="outline"
          icon="i-lucide-x"
          class="empty-action"
          @click="search = ''"
        >
          清空搜索
        </UButton>
        <UButton
          v-else
          color="primary"
          variant="solid"
          icon="i-lucide-scan-line"
          class="empty-action"
          @click="openModal"
        >
          扫描目录
        </UButton>
      </div>
    </div>

    <ConfirmDialog
      :open="confirmDelete"
      title="删除这个压缩包？"
      :message="deleteTarget ? `「${deleteTarget.name}」会从压缩包图库移除，原文件移动到删除目录，解压缓存和缩略图会一并清除。` : ''"
      confirm-label="移动到删除目录"
      danger
      :busy="deleting"
      @cancel="confirmDelete = false"
      @confirm="deleteArchive"
    />
  </div>
</template>
