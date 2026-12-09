<script setup lang="ts">
import type { ArchiveItem } from '~/composables/useArchiveGallery'

useHead({ title: '压缩包图库 · 相屿' })

const archives = useArchiveGallery()
const api = useApi()
const gallery = useGallery()
const { columns, pageSize } = gallery
const { folder, treeMode, search, sort, dir, items, total, loading, recentArchiveId } = archives
const maxColumns = 16
const page = ref(1)
const pageInput = ref('1')
const mainEl = ref<HTMLElement | null>(null)
const showUnindexed = ref(false)
const isPreviewable = (archive: ArchiveItem) => archive.indexed && (archive.image_count || 0) > 0
const indexedItems = computed(() => items.value.filter(isPreviewable))
const unindexedItems = computed(() => items.value.filter((archive) => !isPreviewable(archive)))
const pageCount = computed(() => Math.max(1, Math.ceil(indexedItems.value.length / pageSize.value)))
const pagedArchives = computed(() => {
  const start = (page.value - 1) * pageSize.value
  return indexedItems.value.slice(start, start + pageSize.value)
})
const { generation, openModal } = useScan()
const bootError = ref('')
const deleteTarget = ref<ArchiveItem | null>(null)
const confirmDelete = ref(false)
const deleting = ref(false)
const deleteError = ref('')
const coverFailed = ref<Record<number, boolean>>({})
const coverRatios = ref<Record<number, number>>({})
const coverLoaded = ref<Record<number, boolean>>({})
const filterMenuEl = ref<HTMLDetailsElement | null>(null)

function closeFilterMenuNow() {
  if (filterMenuEl.value) filterMenuEl.value.open = false
  if (import.meta.client && window.innerWidth <= 760) document.body.style.overflow = ''
}

function onFilterMenuToggle(event: Event) {
  const menu = event.target as HTMLDetailsElement
  if (!import.meta.client) return
  if (!menu.open) {
    document.body.style.overflow = ''
    return
  }
  if (window.innerWidth <= 760) document.body.style.overflow = 'hidden'
  nextTick(() => menu.querySelector<HTMLElement>('.filter-panel-close')?.focus())
}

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
  if (page.value !== 1 || folder.value || search.value.trim() || !recentArchiveId.value) return null
  return (
    pagedArchives.value.find(
      (archive) => archive.id === recentArchiveId.value && archive.cache_ready
    ) || null
  )
})
const gridItems = computed(() => {
  const featured = featuredArchive.value
  return featured
    ? pagedArchives.value.filter((archive) => archive.id !== featured.id)
    : pagedArchives.value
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
    await archives.load()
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

function resetPage() {
  page.value = 1
  pageInput.value = '1'
}

function clampPage() {
  const target = Math.min(Math.max(page.value, 1), pageCount.value)
  if (page.value !== target) page.value = target
  pageInput.value = String(page.value)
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

function prevArchivePage() {
  if (page.value <= 1) return
  page.value -= 1
  pageInput.value = String(page.value)
  nextTick(jumpToArchiveStart)
}

function nextArchivePage() {
  if (page.value >= pageCount.value) return
  page.value += 1
  pageInput.value = String(page.value)
  nextTick(jumpToArchiveStart)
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

  page.value = Math.min(Math.max(Math.trunc(saved.page), 1), pageCount.value)
  pageInput.value = String(page.value)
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

async function jumpPage() {
  const parsed = Number.parseInt(pageInput.value, 10)
  if (!Number.isFinite(parsed)) {
    pageInput.value = String(page.value)
    return
  }
  const target = Math.min(Math.max(parsed, 1), pageCount.value)
  page.value = target
  pageInput.value = String(target)
  await nextTick()
  jumpToArchiveStart()
}

function changeSort() {
  resetPage()
  archives.setSort(sort.value)
}

function toggleSortDir() {
  resetPage()
  archives.toggleDir()
}

function clearFolder() {
  resetPage()
  archives.setFolder('')
}

let timer: ReturnType<typeof setTimeout> | null = null
watch(search, () => {
  resetPage()
  if (timer) clearTimeout(timer)
  timer = setTimeout(() => archives.load(), 260)
})

watch(generation, () => {
  resetPage()
  archives.load()
})

watch(total, clampPage)
watch(pageSize, clampPage)
watch([folder, treeMode, sort, dir], resetPage)

onMounted(async () => {
  mainEl.value = document.querySelector('.main-panel') as HTMLElement | null
  try {
    await archives.load()
    await restoreArchiveFocus()
  } catch {
    bootError.value = '无法读取压缩包索引，请确认服务已启动并完成扫描。'
  }
})
onBeforeUnmount(() => {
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
          <b>{{ total }}</b>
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

      <div v-if="showToolbarFilters" class="toolbar-right">
        <label class="search-box">
          <UIcon name="i-lucide-search" />
          <input
            v-model="search"
            type="search"
            placeholder="搜索压缩包"
            aria-label="搜索压缩包"
            @keyup.enter="archives.load()"
          />
          <button v-if="search" type="button" class="search-clear" aria-label="清空搜索" @click="search = ''">
            <UIcon name="i-lucide-x" />
          </button>
        </label>

        <div class="sort-box toolbar-inline-filter">
          <select v-model="sort" aria-label="排序方式" @change="changeSort">
            <option v-for="entry in sortItems" :key="entry.value" :value="entry.value">
              {{ entry.label }}
            </option>
          </select>
          <button type="button" class="sort-dir" :aria-label="dir === 'desc' ? '降序排列' : '升序排列'" :title="dir === 'desc' ? '降序' : '升序'" @click="toggleSortDir()">
            <UIcon :name="dir === 'desc' ? 'i-lucide-arrow-down-wide-narrow' : 'i-lucide-arrow-up-narrow-wide'" />
          </button>
        </div>

        <div class="column-control toolbar-inline-filter" title="调整列数">
          <button type="button" aria-label="减少列数" :disabled="columns <= 1" @click="columns = Math.max(1, columns - 1)">
            <UIcon name="i-lucide-minus" />
          </button>
          <span>{{ columns }}</span>
          <button type="button" aria-label="增加列数" :disabled="columns >= maxColumns" @click="columns = Math.min(maxColumns, columns + 1)">
            <UIcon name="i-lucide-plus" />
          </button>
        </div>

        <details ref="filterMenuEl" class="display-menu gallery-display-menu archive-filter-menu toolbar-filter-menu" @toggle="onFilterMenuToggle">
          <summary class="display-trigger toolbar-filter-trigger" title="筛选与分页">
            <UIcon name="i-lucide-sliders-horizontal" />
            <span>筛选</span>
            <em v-if="pageCount > 1">{{ page }}/{{ pageCount }}</em>
          </summary>
          <div class="display-panel toolbar-filter-panel">
            <div class="filter-panel-head">
              <strong>筛选与分页</strong>
              <button type="button" class="filter-panel-close" aria-label="关闭筛选" @click="closeFilterMenuNow">
                <UIcon name="i-lucide-x" />
              </button>
            </div>

            <div class="filter-panel-section filter-panel-copy">
              <span class="filter-panel-label">排序</span>
              <div class="sort-box">
                <select v-model="sort" aria-label="排序方式" @change="changeSort">
                  <option v-for="entry in sortItems" :key="entry.value" :value="entry.value">
                    {{ entry.label }}
                  </option>
                </select>
                <button type="button" class="sort-dir" :aria-label="dir === 'desc' ? '降序排列' : '升序排列'" @click="toggleSortDir()">
                  <UIcon :name="dir === 'desc' ? 'i-lucide-arrow-down-wide-narrow' : 'i-lucide-arrow-up-narrow-wide'" />
                </button>
              </div>
            </div>

            <div class="filter-panel-section filter-panel-copy">
              <span class="filter-panel-label">列数</span>
              <div class="column-control" title="调整列数">
                <button type="button" aria-label="减少列数" :disabled="columns <= 1" @click="columns = Math.max(1, columns - 1)">
                  <UIcon name="i-lucide-minus" />
                </button>
                <span>{{ columns }}</span>
                <button type="button" aria-label="增加列数" :disabled="columns >= maxColumns" @click="columns = Math.min(maxColumns, columns + 1)">
                  <UIcon name="i-lucide-plus" />
                </button>
              </div>
            </div>

            <div v-if="pageCount > 1" class="filter-panel-section">
              <span class="filter-panel-label">分页</span>
              <div class="filter-page-row">
                <button type="button" class="gallery-page-step" :disabled="page <= 1" aria-label="上一页" @click="prevArchivePage">
                  <UIcon name="i-lucide-chevron-left" />
                </button>
                <span>第 <b>{{ page }}</b> / {{ pageCount }} 页 · {{ pagedArchives.length }} 个</span>
                <button type="button" class="gallery-page-step" :disabled="page >= pageCount" aria-label="下一页" @click="nextArchivePage">
                  <UIcon name="i-lucide-chevron-right" />
                </button>
              </div>
              <label class="archive-page-jump gallery-page-jump filter-page-jump">
                <span>跳至</span>
                <input
                  v-model="pageInput"
                  type="text"
                  inputmode="numeric"
                  :max="pageCount"
                  aria-label="跳转到页码"
                  @keyup.enter="jumpPage"
                />
                <span>页</span>
                <button type="button" @click="jumpPage">跳转</button>
              </label>
            </div>

            <button type="button" class="filter-panel-done" @click="closeFilterMenuNow">完成</button>
          </div>
        </details>
      </div>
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

    <template v-if="items.length">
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

      <div
        v-if="gridItems.length"
        class="archive-grid is-cover-flow"
        :class="{ 'is-single': gridItems.length === 1 }"
        :style="{ '--archive-columns': columns }"
      >
        <div v-for="archive in gridItems" :key="archive.id" class="archive-card-wrap" :data-archive-id="archive.id">
          <NuxtLink
            :to="`/archives/${archive.id}`"
            class="archive-card"
            @click="rememberArchiveOpen(archive)"
          >
            <div
              class="archive-cover"
              :style="archive.cover && !coverFailed[archive.id] ? coverStyle(archive.id) : undefined"
            >
              <img
                v-if="archive.cover && !coverFailed[archive.id]"
                :src="archive.cover"
                :alt="archive.name"
                loading="lazy"
                :class="{ 'is-loaded': coverLoaded[archive.id] }"
                @load="onCoverLoad(archive.id, $event)"
                @error="markCoverFailed(archive.id)"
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
                {{ archiveMetaText(archive) }}
              </p>
              <div class="archive-foot">
                <span v-if="archive.indexed"><UIcon name="i-lucide-images" /> {{ archiveCountText(archive) }}</span>
                <span v-else-if="archive.entry_count > 0"><UIcon name="i-lucide-list" /> {{ archiveCountText(archive) }}</span>
                <span v-else><UIcon name="i-lucide-clock" /> {{ archiveCountText(archive) }}</span>
                <span>{{ formatDateTime(new Date(archive.mtime * 1000).toISOString()) }}</span>
              </div>
            </div>
          </NuxtLink>
          <button
            type="button"
            class="archive-card-delete"
            :disabled="deleting"
            :aria-label="`删除压缩包 ${archive.name}`"
            title="删除压缩包"
            @click.prevent.stop="requestDelete(archive)"
          >
            <UIcon name="i-lucide-trash-2" />
          </button>
        </div>
      </div>

      <section v-if="unindexedItems.length" class="archive-unindexed">
        <button
          type="button"
          class="archive-unindexed-head"
          :aria-expanded="showUnindexed || Boolean(search.trim())"
          @click="showUnindexed = !showUnindexed"
        >
          <span class="archive-unindexed-title">
            <UIcon name="i-lucide-file-archive" />
            未索引
            <em>{{ unindexedItems.length }}</em>
          </span>
          <small>打开后才会建立索引，默认收起</small>
          <UIcon :name="showUnindexed || search.trim() ? 'i-lucide-chevron-up' : 'i-lucide-chevron-down'" />
        </button>
        <div v-if="showUnindexed || search.trim()" class="archive-unindexed-list">
          <div v-for="archive in unindexedItems" :key="archive.id" class="archive-unindexed-row" :data-archive-id="archive.id">
            <NuxtLink :to="`/archives/${archive.id}`" class="archive-unindexed-main" @click="rememberArchiveOpen(archive)">
              <UIcon name="i-lucide-file-archive" />
              <strong :title="archive.name">{{ archive.name }}</strong>
              <span>{{ formatBytes(archive.size) }}</span>
              <em>{{ archive.entry_count > 0 ? '已扫描 · 待识别' : '待预览' }}</em>
            </NuxtLink>
            <button
              type="button"
              class="archive-unindexed-delete"
              :disabled="deleting"
              :aria-label="`删除压缩包 ${archive.name}`"
              title="删除压缩包"
              @click.prevent.stop="requestDelete(archive)"
            >
              <UIcon name="i-lucide-trash-2" />
            </button>
          </div>
        </div>
      </section>
    </template>

    <div v-else-if="loading" class="archive-grid">
      <div v-for="n in 8" :key="n" class="archive-card is-skeleton">
        <div class="archive-cover" />
        <div class="archive-body">
          <div class="skeleton-line is-title" />
          <div class="skeleton-line" />
        </div>
      </div>
    </div>

    <div v-else class="empty-state">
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
