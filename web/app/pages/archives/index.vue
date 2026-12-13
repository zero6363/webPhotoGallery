<script setup lang="ts">
import type { ArchiveItem } from '~/composables/useArchiveGallery'

useHead({ title: '压缩包图库 · 相屿' })

const archives = useArchiveGallery()
const gallery = useGallery()
const { imageLayout } = useImageLayout()
const { pageSize, columns: galleryColumns } = gallery
// 压缩包列表使用自己的列数，不再改动文件夹图库的列数。
const columns = useListColumns('archive.columns', () => galleryColumns.value || 5)
const { folder, treeMode, search, sort, dir, items, featured, total, regularTotal, loading, hasMore, page, startPage, pageCount, loadPage, loadMore } = archives
// Toolbar 显示“浏览页”；page 是分页窗口最后加载的页，供 loadMore 续取。
const browsePage = ref(page.value)
const bootstrapping = ref(true)

async function loadMoreArchives() {
  await loadMore()
  browsePage.value = page.value
}
const maxColumns = 16
const mainEl = ref<HTMLElement | null>(null)
const isPreviewable = (archive: ArchiveItem) => archive.indexed && (archive.image_count || 0) > 0
const { generation, openModal } = useScan()
const bootError = ref('')
const archiveNotice = ref('')
let archiveNoticeTimer: ReturnType<typeof setTimeout> | null = null
function showArchiveNotice(message: string) {
  archiveNotice.value = message
  if (archiveNoticeTimer) clearTimeout(archiveNoticeTimer)
  archiveNoticeTimer = setTimeout(() => {
    archiveNotice.value = ''
  }, 2600)
}
const coverFailed = ref<Record<number, boolean>>({})
const coverRatios = ref<Record<number, number>>({})
const coverLoaded = ref<Record<number, boolean>>({})

useLoadMoreOnScroll({
  container: mainEl,
  hasMore,
  loading,
  count: computed(() => items.value.length),
  trigger: columns,
  loadMore: loadMoreArchives,
  threshold: 520
})

/** 目录/搜索/排序/页码写入 URL，刷新后回到同一批压缩包。 */
const listQuery = useListQuery({
  read: () => ({
    folder: folder.value || undefined,
    tree: treeMode.value ? undefined : '0',
    q: search.value.trim() || undefined,
    sort: sort.value !== 'mtime' ? sort.value : undefined,
    dir: dir.value !== 'desc' ? dir.value : undefined,
    page: browsePage.value > 1 ? browsePage.value : undefined,
    size: browsePage.value > 1 ? pageSize.value : undefined
  }),
  apply: (q) => {
    const nextFolder = queryText(q, 'folder', '')
    const nextTree = queryInt(q, 'tree', 0, 1, 1) === 1
    const nextSearch = queryText(q, 'q', '')
    const nextSort = q.sort
      ? queryEnum(q, 'sort', ['mtime', 'name', 'size'] as const, sort.value)
      : sort.value
    const nextDir = q.dir
      ? queryEnum(q, 'dir', ['asc', 'desc'] as const, dir.value)
      : dir.value
    const urlSize = queryInt(q, 'size', 1, 500, pageSize.value)
    let nextPage = queryInt(q, 'page', 1, 100000, 1)
    if (urlSize !== pageSize.value) {
      nextPage = Math.floor(((nextPage - 1) * urlSize) / Math.max(1, pageSize.value)) + 1
    }
    let changed = false
    if (folder.value !== nextFolder) {
      folder.value = nextFolder
      changed = true
    }
    if (treeMode.value !== nextTree) {
      treeMode.value = nextTree
      changed = true
    }
    if (search.value !== nextSearch) {
      search.value = nextSearch
      changed = true
    }
    if (sort.value !== nextSort) {
      sort.value = nextSort
      changed = true
    }
    if (dir.value !== nextDir) {
      dir.value = nextDir
      changed = true
    }
    if (page.value !== nextPage) {
      page.value = nextPage
      changed = true
    }
    browsePage.value = nextPage
    return changed
  }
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
const archiveJustifiedColumns = computed(() =>
  Math.max(1, Math.min(columns.value, maxColumns))
)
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
  /** 列表窗口的起始页；用于按原窗口刷新，而不是从第 1 页重取。 */
  startPage?: number
  scrollTop: number
  savedAt: number
  // 相邻压缩包 id：打开时记录，若打开后被删除，返回时用相邻项定位。
  // nextId 优先（占据被删项原来的位置），prevId 兜底。
  nextId?: number | null
  prevId?: number | null
  // 打开时已加载的条目数，返回时按此数量原地取回，避免单页刷新把列表清空。
  loaded?: number
}

function rememberArchiveOpen(archive: ArchiveItem | null) {
  if (!import.meta.client || !archive) return
  // 从当前可见列表算出相邻项（featured 也在同一序列里）。
  const seq: number[] = []
  if (featuredArchive.value) seq.push(featuredArchive.value.id)
  for (const a of gridItems.value) seq.push(a.id)
  const idx = seq.indexOf(archive.id)
  const nextId = idx >= 0 && idx < seq.length - 1 ? seq[idx + 1] : null
  const prevId = idx > 0 ? seq[idx - 1] : null
  try {
    sessionStorage.setItem(
      ARCHIVE_RETURN_KEY,
      JSON.stringify({
        id: archive.id,
        page: browsePage.value,
        startPage: startPage.value,
        scrollTop: mainEl.value?.scrollTop ?? 0,
        savedAt: Date.now(),
        nextId,
        prevId,
        loaded: gridItems.value.length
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
      startPage:
        typeof saved.startPage === 'number' && saved.startPage > 0
          ? saved.startPage
          : saved.page,
      scrollTop: saved.scrollTop,
      savedAt: saved.savedAt,
      nextId: typeof saved.nextId === 'number' ? saved.nextId : null,
      prevId: typeof saved.prevId === 'number' ? saved.prevId : null,
      loaded: typeof saved.loaded === 'number' && saved.loaded > 0 ? saved.loaded : undefined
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

  // 按原窗口取回打开时已加载的条目；删除后总数变化也不会把列表清空。
  const windowStart = Math.max(1, saved.startPage ?? saved.page)
  const windowSize = Math.max(saved.loaded ?? pageSize.value, pageSize.value)
  if (saved.loaded) {
    await archives.refreshWindow(windowStart, windowSize)
    if (!items.value.length && total.value > 0 && windowStart > 1) {
      await archives.refreshWindow(pageCount.value, windowSize)
    }
  } else {
    await loadPage(Math.min(Math.max(Math.trunc(saved.page), 1), pageCount.value))
  }
  await nextTick()
  browsePage.value = Math.min(Math.max(1, saved.page), pageCount.value)

  // 目标 id 可能已被删除：按 nextId → prevId → 绝对 scrollTop 兜底定位。
  const candidates = [saved.id, saved.nextId, saved.prevId].filter(
    (id): id is number => typeof id === 'number' && id > 0
  )
  let target: HTMLElement | null = null
  let hitDeleted = false
  for (let attempt = 0; attempt < 20 && !target; attempt += 1) {
    for (const id of candidates) {
      const el = container.querySelector<HTMLElement>(`[data-archive-id="${id}"]`)
      if (el) {
        target = el
        hitDeleted = id !== saved.id
        break
      }
    }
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
  if (hitDeleted) {
    target.classList.add('is-resume-target')
    window.setTimeout(() => target?.classList.remove('is-resume-target'), 1800)
    showArchiveNotice('压缩包已删除 · 已定位到相邻项')
  }
}

async function changeSort(next: string) {
  await archives.setSort(next)
  browsePage.value = page.value
}

async function onJumpPage(target: number) {
  await loadPage(target)
  browsePage.value = page.value
}

async function toggleSortDir() {
  await archives.toggleDir()
  browsePage.value = page.value
}

async function clearFolder() {
  await archives.setFolder('')
  browsePage.value = page.value
}

let timer: ReturnType<typeof setTimeout> | null = null
watch(search, () => {
  if (timer) clearTimeout(timer)
  if (bootstrapping.value) return
  timer = setTimeout(async () => {
    await archives.reload()
    browsePage.value = page.value
  }, 260)
})

watch(generation, async () => {
  if (bootstrapping.value) return
  await archives.reload()
  browsePage.value = page.value
})

onMounted(async () => {
  bootstrapping.value = true
  mainEl.value = document.querySelector('.main-panel') as HTMLElement | null
  try {
    // 先拿设置默认排序，再应用 URL。有待恢复的打开状态时，由它决定列表窗口。
    await archives.ensureConfig()
    const hasReturn = import.meta.client && Boolean(sessionStorage.getItem(ARCHIVE_RETURN_KEY))
    if (hasReturn) {
      await restoreArchiveFocus()
    } else {
      listQuery.applyInitial()
      const initialPage = Math.max(1, page.value)
      await archives.load(true, undefined, undefined, { countRows: initialPage > 1 })
      if (page.value > pageCount.value) {
        page.value = pageCount.value
        await archives.load(true)
      }
      browsePage.value = page.value
    }
  } catch {
    bootError.value = '无法读取压缩包索引，请确认服务已启动并完成扫描。'
  } finally {
    await nextTick()
    bootstrapping.value = false
    listQuery.start()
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
        :page="browsePage"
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
        @jump="onJumpPage"
        @load-more="loadMoreArchives()"
      />
      <span v-if="archiveNotice" class="gallery-page-notice" role="status">{{ archiveNotice }}</span>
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
            <span class="archive-ext">{{ (featuredArchive.name.split('.').pop() || 'zip').toLowerCase() }} {{ formatCompactBytes(featuredArchive.size) }}</span>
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
              :count-text="archiveCountText(archiveAt(index))"
            :date-text="formatDateTime(new Date(archiveAt(index).mtime * 1000).toISOString())"
            @open="rememberArchiveOpen(archiveAt(index))"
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
          :count-text="archiveCountText(archive)"
          :date-text="formatDateTime(new Date(archive.mtime * 1000).toISOString())"
          @open="rememberArchiveOpen(archive)"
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
        已显示 {{ items.length }} / {{ total }} 个 · 下滑或点击继续加载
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

  </div>
</template>
