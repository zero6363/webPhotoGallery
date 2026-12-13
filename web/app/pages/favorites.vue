<script setup lang="ts">
import type { PhotoItem } from '~/composables/useGallery'

useHead({ title: '收藏目录 · 相屿' })

const gallery = useFavoriteGallery()
const shared = useGallery()
const api = useApi()
const { imageLayout } = useImageLayout()
const { items, total, loading, hasMore, search, sort, dir, page, startPage, pageSize, pageCount } = gallery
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
  searchTimer = setTimeout(() => {
    gallery.reload()
    mainEl.value?.scrollTo({ top: 0 })
  }, 260)
})

watch(generation, async () => {
  await gallery.reload()
  await shared.ensureConfig(true)
})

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
  pendingDeleteRestoreId = anchorId
  try {
    await gallery.refreshCurrentPage()
    await nextTick()
    if (anchorId !== null) {
      revealFavoriteCard(anchorId)
      showDeleteNotice('已取消收藏 · 已定位到相邻图片')
    } else if (items.value.length) {
      revealFavoriteCard(items.value[items.value.length - 1].id)
      showDeleteNotice('已取消收藏')
    } else {
      showDeleteNotice('已取消收藏')
    }
  } finally {
    pendingDeleteRestoreId = null
  }
}

/** 批量取消收藏：走后端删除收藏副本，完成后按相邻 id 恢复视口。 */
async function runBatchUnfavorite() {
  const ids = Array.from(selection.selected.value)
  if (!ids.length || batchBusy.value) return
  // 全选取消收藏后，refreshCurrentPage 从 offset=0 取回剩余第一批（原下一页）。
  const isFullSelection = ids.length >= items.value.length && items.value.length > 0
  const seq = items.value.map((x) => x.id)
  const topCard = document.querySelector<HTMLElement>('.main-panel .photo-card[data-photo-id]')
  const topId = topCard ? Number(topCard.dataset.photoId) : NaN
  const idx = Number.isInteger(topId) ? seq.indexOf(topId) : -1
  const neighborId = idx >= 0 ? seq[idx + 1] ?? seq[idx - 1] : null

  batchBusy.value = true
  try {
    const result = await api<{ succeeded: number; failed: unknown[] }>('/api/media/batch', {
      method: 'POST',
      body: { ids, action: 'unfavorite' }
    })
    await gallery.refreshCurrentPage()
    await nextTick()
    const target = isFullSelection
      ? items.value[0]?.id
      : [topId, neighborId].find(
          (id) => typeof id === 'number' && id > 0 && items.value.some((x) => x.id === id)
        ) ?? items.value[0]?.id
    let landedNextPage = false
    if (target) {
      revealFavoriteCard(target)
      landedNextPage = isFullSelection
    }
    const failed = result.failed?.length || 0
    const suffix = landedNextPage ? ' · 已定位到下一页' : ''
    showDeleteNotice(
      failed
        ? `已取消收藏 ${result.succeeded} 项，失败 ${failed} 项${suffix}`
        : `已取消收藏 ${result.succeeded} 项${suffix}`
    )
    selection.exit()
  } catch (e: any) {
    showDeleteNotice(e?.data?.message || e?.message || '取消收藏失败')
  } finally {
    batchBusy.value = false
  }
}

/** 卡片点击：仅选择模式处理；修饰键点击进入多选，普通点击交给 @open。 */
function onCardClick(id: number, event: MouseEvent) {
  if (!selectActive.value) {
    if (event.ctrlKey || event.metaKey || event.shiftKey) {
      selection.enter(id)
    }
    return
  }
  selection.handleClick(id, event)
}

function onFavoriteChanged(item: PhotoItem, value: boolean) {
  if (value) return
  const index = items.value.findIndex((entry) => entry.id === item.id)
  if (index < 0) return
  items.value.splice(index, 1)
  total.value = Math.max(0, total.value - 1)
  if (!items.value.length) {
    lightboxOpen.value = false
    return
  }
  if (lightboxIndex.value > index) lightboxIndex.value -= 1
  else if (lightboxIndex.value >= items.value.length) lightboxIndex.value = items.value.length - 1
}

onMounted(async () => {
  mainEl.value = document.querySelector('.main-panel') as HTMLElement | null
  try {
    await gallery.reload()
    await shared.ensureConfig()
  } catch {
    bootError.value = '无法读取收藏目录，请确认图库服务已启动。'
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
        :page="page"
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
        @sort="gallery.setSort($event)"
        @toggle-dir="gallery.toggleDir()"
        @jump="gallery.loadPage"
        @load-more="gallery.loadMore()"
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
      :actions="['unfavorite']"
      :busy="batchBusy"
      @unfavorite="runBatchUnfavorite"
      @done="selection.exit()"
    />
  </div>
</template>
