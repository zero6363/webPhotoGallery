<script setup lang="ts">
import type { PhotoItem } from '~/composables/useGallery'
import { chunkIds } from '~/utils/batch'

useHead({ title: '收藏目录 · 相屿' })

const gallery = useFavoriteGallery()
const shared = useGallery()
const api = useApi()
const { imageLayout } = useImageLayout()
const { items, total, loading, hasMore, search, sort, dir, page, startPage, pageSize, pageCount } = gallery
// Toolbar 显示“浏览页”；page 仍是分页窗口最后加载的页，供 loadMore 续取。
const browsePage = ref(page.value)
const bootstrapping = ref(true)
const { columns: sharedColumns } = shared
const maxColumns = 16
// 列数状态统一走 useListColumns：1-16、按 key 持久化，与图库行为一致。
const columns = useListColumns('favorites.columns', () => sharedColumns.value || 5)
// 严格按用户设置的列数展示：不再按条目数自动收窄，避免四个显示模式列数不一致。
const displayColumns = computed(() => Math.min(maxColumns, Math.max(1, columns.value)))
const { generation } = useScan()

const lightboxOpen = ref(false)
const lightboxIndex = ref(0)
const bootError = ref('')
// 多选：仅提供"取消收藏"批量动作（灯箱不显示移动按钮）。
const selection = useSelection({ items })
const { active: selectActive, selected: selectedIds } = selection
const hiddenSelectedCount = computed(() => {
  if (!selectActive.value) return 0
  const visible = new Set(items.value.map((item) => item.id))
  let hidden = 0
  for (const id of selectedIds.value) if (!visible.has(id)) hidden += 1
  return hidden
})
const batchBusy = ref(false)
const mainEl = ref<HTMLElement | null>(null)
const lightboxNavBusy = ref(false)
const loadedCount = computed(() => items.value.length)
const deleteNotice = ref('')
let deleteNoticeTimer: ReturnType<typeof setTimeout> | null = null
function showDeleteNotice(message: string) {
  deleteNotice.value = message
  if (deleteNoticeTimer) clearTimeout(deleteNoticeTimer)
  deleteNoticeTimer = setTimeout(() => {
    deleteNotice.value = ''
  }, 2600)
}
// 删除场景的恢复锚点（相邻图片 id）；watch(lightboxOpen) 看到它会跳过通用定位。
let pendingDeleteRestoreId: number | null = null

useLoadMoreOnScroll({
  container: mainEl,
  hasMore,
  loading,
  count: loadedCount,
  trigger: columns,
  loadMore: gallery.loadMore
})

/** 搜索/排序/页码写入 URL；刷新或分享后回到同一批收藏。 */
const listQuery = useListQuery({
  read: () => ({
    q: search.value.trim() || undefined,
    sort: sort.value !== 'mtime' ? sort.value : undefined,
    dir: dir.value !== 'desc' ? dir.value : undefined,
    page: browsePage.value > 1 ? browsePage.value : undefined,
    size: browsePage.value > 1 ? pageSize.value : undefined
  }),
  apply: (q) => {
    const nextSearch = queryText(q, 'q', '')
    const nextSort = q.sort
      ? queryEnum(q, 'sort', ['mtime', 'created_at', 'name', 'size'] as const, sort.value)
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

const sortItems = [
  { value: 'mtime', label: '按修改时间' },
  { value: 'created_at', label: '按创建时间' },
  { value: 'name', label: '按文件名' },
  { value: 'size', label: '按文件大小' }
]

const emptyTitle = computed(() => (search.value ? '没有匹配的收藏' : '收藏目录还是空的'))
const emptyHint = computed(() =>
  search.value
    ? '换个关键词，或清空搜索条件。'
    : '在文件夹图库点亮爱心，或把图片放进收藏目录后点右上角扫描。'
)

let searchTimer: ReturnType<typeof setTimeout> | null = null

watch(search, () => {
  if (searchTimer) clearTimeout(searchTimer)
  if (bootstrapping.value) return
  searchTimer = setTimeout(async () => {
    await gallery.reload()
    browsePage.value = gallery.page.value
    mainEl.value?.scrollTo({ top: 0 })
  }, 260)
})

watch(generation, async () => {
  if (bootstrapping.value) return
  await gallery.reload()
  browsePage.value = gallery.page.value
  await shared.ensureConfig(true)
})

async function onSortChange(next: string) {
  await gallery.setSort(next)
  browsePage.value = gallery.page.value
}

async function onToggleDir() {
  await gallery.toggleDir()
  browsePage.value = gallery.page.value
}

async function onJumpPage(target: number) {
  await gallery.loadPage(target)
  browsePage.value = gallery.page.value
}

async function onLoadMore() {
  await gallery.loadMore()
  browsePage.value = gallery.page.value
}

function openAt(index: number) {
  lightboxIndex.value = index
  lightboxOpen.value = true
}

function revealFavoriteCard(id: number) {
  const card = mainEl.value?.querySelector<HTMLElement>(
    `.photo-grid .photo-card[data-photo-id="${id}"]`
  )
  if (!card) return false
  card.scrollIntoView({ block: 'center' })
  card.classList.add('is-resume-target')
  window.setTimeout(() => card.classList.remove('is-resume-target'), 1800)
  card.focus({ preventScroll: true })
  return true
}

function topVisibleFavoriteId(): number | null {
  const container = mainEl.value
  if (!container) return null
  const cards = Array.from(
    container.querySelectorAll<HTMLElement>('.photo-grid .photo-card[data-photo-id]')
  )
  if (!cards.length) return null
  const top = container.getBoundingClientRect().top
  let best: { id: number; distance: number } | null = null
  for (const card of cards) {
    const rect = card.getBoundingClientRect()
    if (rect.bottom <= top + 8) continue
    const id = Number(card.dataset.photoId)
    if (!Number.isInteger(id) || id <= 0) continue
    const distance = Math.abs(rect.top - top)
    if (!best || distance < best.distance - 1) best = { id, distance }
  }
  return best?.id ?? null
}

/** 批量/单张取消收藏后按原窗口刷新，并用原视口锚点恢复位置。 */
async function refreshFavoritesAfterRemoval(options: {
  windowStart: number
  windowSize: number
  candidates: Array<number | null | undefined>
}) {
  const start = Math.max(1, options.windowStart)
  const size = Math.max(options.windowSize, pageSize.value)
  await gallery.refreshWindow(start, size)
  if (!items.value.length && total.value > 0 && start > 1) {
    await gallery.refreshWindow(pageCount.value, size)
  }
  await nextTick()
  const existing = new Set(items.value.map((x) => x.id))
  const target =
    options.candidates.find(
      (id): id is number => typeof id === 'number' && id > 0 && existing.has(id)
    ) ?? items.value[0]?.id ?? null
  if (target === null) {
    browsePage.value = 1
    return null
  }
  revealFavoriteCard(target)
  const index = items.value.findIndex((x) => x.id === target)
  if (index >= 0) {
    browsePage.value = Math.min(
      pageCount.value,
      Math.max(1, startPage.value + Math.floor(index / Math.max(1, pageSize.value)))
    )
  }
  return target
}

watch(lightboxOpen, (open, wasOpen) => {
  if (open || !wasOpen) return
  // 删除导致的关闭由 onDeleted 负责恢复，避免按旧索引定位到错误卡片。
  if (pendingDeleteRestoreId !== null) return
  const id = items.value[lightboxIndex.value]?.id
  if (id === undefined) return
  // 等灯箱把焦点还给 opener 之后再滚动，避免又被拉回最初打开的位置。
  window.setTimeout(() => revealFavoriteCard(id), 120)
})

async function navigateLightbox(delta: number) {
  if (lightboxNavBusy.value || !items.value.length) return
  const next = lightboxIndex.value + delta
  if (next >= 0 && next < items.value.length) {
    lightboxIndex.value = next
    return
  }

  if (delta < 0 && startPage.value > 1) {
    lightboxNavBusy.value = true
    try {
      await gallery.loadPage(startPage.value - 1)
      await nextTick()
      lightboxIndex.value = Math.max(0, items.value.length - 1)
    } catch {
      // 加载失败时保留当前图片，用户可以再次尝试
    } finally {
      lightboxNavBusy.value = false
    }
    return
  }

  if (delta > 0 && hasMore.value) {
    lightboxNavBusy.value = true
    try {
      await gallery.loadMore()
      await nextTick()
    } catch {
      // 加载失败时保留当前图片，用户可以再次尝试
    } finally {
      lightboxNavBusy.value = false
    }
    if (next < items.value.length) {
      lightboxIndex.value = next
      return
    }
  }

  lightboxIndex.value = Math.max(0, Math.min(next, items.value.length - 1))
}

async function onDeleted(deletedId: number) {
  const idx = items.value.findIndex((x) => x.id === deletedId)
  const anchorId =
    (idx >= 0 ? items.value[idx + 1]?.id : undefined) ??
    (idx >= 0 ? items.value[idx - 1]?.id : undefined) ??
    null
  const windowStart = startPage.value
  const windowSize = items.value.length
  pendingDeleteRestoreId = anchorId
  try {
    const target = await refreshFavoritesAfterRemoval({
      windowStart,
      windowSize,
      candidates: [anchorId]
    })
    showDeleteNotice(target !== null ? '已取消收藏 · 已定位到相邻图片' : '已取消收藏')
  } finally {
    pendingDeleteRestoreId = null
  }
}

/** 批量取消收藏：走后端删除收藏副本，完成后按原窗口与相邻 id 恢复视口。 */
async function runBatchUnfavorite() {
  const ids = Array.from(selection.selected.value)
  if (!ids.length || batchBusy.value) return
  const windowStart = startPage.value
  const windowSize = items.value.length
  const seq = items.value.map((x) => x.id)
  const topId = topVisibleFavoriteId()
  const idx = topId !== null ? seq.indexOf(topId) : -1
  const neighborId = idx >= 0 ? seq[idx + 1] ?? seq[idx - 1] : null

  batchBusy.value = true
  try {
    let succeeded = 0
    let failed = 0
    let failureMessage = ''
    for (const chunk of chunkIds(ids)) {
      try {
        const result = await api<{ succeeded: number; failed: unknown[] }>('/api/media/batch', {
          method: 'POST',
          body: { ids: chunk, action: 'unfavorite' }
        })
        succeeded += result.succeeded || 0
        failed += result.failed?.length || 0
      } catch (e: any) {
        failed += chunk.length
        if (!failureMessage) failureMessage = e?.data?.message || e?.message || ''
        break
      }
    }
    await refreshFavoritesAfterRemoval({
      windowStart,
      windowSize,
      candidates: [topId, neighborId]
    })
    const suffix = failureMessage ? `（${failureMessage}）` : ''
    showDeleteNotice(
      failed
        ? `已取消收藏 ${succeeded} 项，失败 ${failed} 项${suffix}`
        : `已取消收藏 ${succeeded} 项`
    )
    selection.exit()
  } catch (e: any) {
    showDeleteNotice(e?.data?.message || e?.message || '取消收藏失败')
  } finally {
    batchBusy.value = false
  }
}

/** 卡片点击：先走选择逻辑（含长按后 click 抑制）；普通点击交给 @open。 */
function onCardClick(id: number, event: MouseEvent) {
  if (selection.handleClick(id, event)) return
  if (!selectActive.value && (event.ctrlKey || event.metaKey || event.shiftKey)) {
    selection.enter(id)
  }
}

async function onFavoriteChanged(item: PhotoItem, value: boolean) {
  if (value) return
  const index = items.value.findIndex((entry) => entry.id === item.id)
  if (index < 0) return
  const windowStart = startPage.value
  const windowSize = items.value.length
  const neighborId = items.value[index + 1]?.id ?? items.value[index - 1]?.id ?? null
  items.value.splice(index, 1)
  total.value = Math.max(0, total.value - 1)
  browsePage.value = Math.min(browsePage.value, pageCount.value)
  if (!items.value.length) {
    lightboxOpen.value = false
    // 单张取消收藏也可能删空末页；和批量取消收藏一样退回新的最后一页，
    // 否则地址栏会停在空页，列表看起来像被清空了。
    if (total.value > 0) {
      await refreshFavoritesAfterRemoval({
        windowStart,
        windowSize,
        candidates: [neighborId]
      })
    } else {
      browsePage.value = 1
    }
    return
  }
  if (lightboxIndex.value > index) lightboxIndex.value -= 1
  else if (lightboxIndex.value >= items.value.length) lightboxIndex.value = items.value.length - 1
}

onMounted(async () => {
  bootstrapping.value = true
  mainEl.value = document.querySelector('.main-panel') as HTMLElement | null
  try {
    // 先拿设置默认排序，再应用 URL；最后按 URL 页码首次加载。
    await gallery.ensureConfig()
    listQuery.applyInitial()
    const initialPage = Math.max(1, page.value)
    await gallery.load(true, undefined, undefined, { countRows: initialPage > 1 })
    if (page.value > pageCount.value) {
      page.value = pageCount.value
      await gallery.load(true)
    }
    browsePage.value = page.value
  } catch {
    bootError.value = '无法读取收藏目录，请确认图库服务已启动。'
  } finally {
    await nextTick()
    bootstrapping.value = false
    listQuery.start()
  }
})

onBeforeUnmount(() => {
  if (searchTimer) clearTimeout(searchTimer)
  if (import.meta.client && window.innerWidth <= 760) document.body.style.overflow = ''
})
</script>

<template>
  <div class="page">
    <header class="page-head gallery-head">
      <div class="page-heading">
        <p class="page-eyebrow">
          LOCAL LIBRARY / FAVORITES
        </p>
        <h1 class="page-title">收藏目录</h1>
        <p class="page-sub">单独扫描设置里的收藏目录，不与文件夹图库混在一起显示。</p>
      </div>
      <div class="page-figures">
        <div class="figure">
          <b>{{ total }}</b>
          <span>项</span>
        </div>
      </div>
    </header>

    <div class="toolbar favorites-toolbar">
      <div class="favorites-source">
        <UIcon name="i-lucide-folder-heart" />
        <span>独立扫描 · 收藏目录</span>
      </div>

      <GalleryListToolbar
        :search="search"
        :sort="sort"
        :dir="dir"
        :columns="columns"
        :page="browsePage"
        :page-count="pageCount"
        :page-size="pageSize"
        :total="total"
        :loaded="items.length"
        :sort-options="sortItems"
        search-label="搜索收藏文件名"
        placeholder="搜索收藏文件名"
        :max-columns="maxColumns"
        :column-title="imageLayout === 'justified'
          ? '调整图片密度（实际列数随横竖比例变化）'
          : (displayColumns !== columns ? `短列表自动收窄为 ${displayColumns} 列；列数设置为 ${columns}` : '调整列数')"
        @update:search="search = $event"
        @update:columns="columns = $event"
        @sort="onSortChange"
        @toggle-dir="onToggleDir"
        @jump="onJumpPage"
        @load-more="onLoadMore()"
      />
      <span v-if="deleteNotice" class="gallery-page-notice" role="status">{{ deleteNotice }}</span>
    </div>

    <div v-if="bootError" class="notice-error">
      <UIcon name="i-lucide-plug-zap" />
      <span>{{ bootError }}</span>
      <button type="button" @click="gallery.reload()">重试</button>
    </div>

    <div class="favorites-grid" :class="{ 'is-sparse': items.length > 0 && items.length < columns }">
      <PhotoGrid
        :items="items"
        :loading="loading"
        :columns="displayColumns"
        :select-mode="selectActive"
        :selected-ids="selectedIds"
        :empty-action="true"
        :empty-title="emptyTitle"
        :empty-hint="emptyHint"
        @open="openAt"
        @card-click="onCardClick"
        @press-start="(id: number, ev: PointerEvent) => selection.beginPress(id, ev)"
        @press-move="(ev: PointerEvent) => selection.movePress(ev)"
        @press-end="selection.endPress()"
      >
        <template #empty-action>
          <UButton v-if="search" color="neutral" variant="outline" icon="i-lucide-x" class="empty-action" @click="search = ''">
            清空搜索
          </UButton>
          <UButton v-else to="/" color="primary" variant="solid" icon="i-lucide-images" class="empty-action">
            去文件夹图库
          </UButton>
        </template>
      </PhotoGrid>
    </div>

    <div v-if="items.length" class="infinite-foot" aria-live="polite">
      <span v-if="loading && hasMore">
        <UIcon name="i-lucide-loader-circle" class="animate-spin" />
        正在加载更多
      </span>
      <span v-else-if="hasMore">
        下滑或点击继续加载
        <button type="button" class="infinite-more" @click="gallery.loadMore()">立即加载</button>
      </span>
      <span v-else>已加载全部 {{ items.length }} 项</span>
    </div>

    <Lightbox
      v-model:open="lightboxOpen"
      v-model:index="lightboxIndex"
      :items="items"
      :total="total"
      :start="(startPage - 1) * pageSize"
      :navigating="lightboxNavBusy"
      delete-mode="unfavorite"
      @navigate="navigateLightbox"
      @favorite="onFavoriteChanged"
      @deleted="onDeleted"
    />

    <SelectionBar
      :count="selection.count.value"
      :hidden="hiddenSelectedCount"
      :actions="['unfavorite']"
      :busy="batchBusy"
      @unfavorite="runBatchUnfavorite"
      @done="selection.exit()"
    />
  </div>
</template>
