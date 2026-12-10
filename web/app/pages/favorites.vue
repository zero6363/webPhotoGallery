<script setup lang="ts">
import type { PhotoItem } from '~/composables/useGallery'

useHead({ title: '收藏目录 · 相屿' })

const gallery = useFavoriteGallery()
const shared = useGallery()
const { imageLayout } = useImageLayout()
const { items, total, loading, hasMore, search, sort, dir } = gallery
const { columns: sharedColumns } = shared
const maxColumns = 16
const FAVORITES_COLUMNS_KEY = 'favorites.columns'
const columns = useState<number>('favorites.columns', () => {
  if (import.meta.client) {
    const saved = Number(localStorage.getItem(FAVORITES_COLUMNS_KEY) || 0)
    if (Number.isFinite(saved) && saved >= 1) {
      return Math.min(maxColumns, Math.max(1, Math.trunc(saved)))
    }
  }
  return Math.min(maxColumns, Math.max(1, sharedColumns.value || 5))
})
if (import.meta.client) {
  watch(columns, (value) => {
    const next = Math.min(maxColumns, Math.max(1, Math.trunc(Number(value) || 1)))
    if (next !== value) {
      columns.value = next
      return
    }
    localStorage.setItem(FAVORITES_COLUMNS_KEY, String(next))
  })
}
function normalizeColumns() {
  columns.value = Math.min(
    maxColumns,
    Math.max(1, Math.trunc(Number(columns.value) || 1))
  )
}
const displayColumns = computed(() => {
  const n = items.value.length
  if (!n) return Math.min(columns.value, 2)
  let cols = Math.min(columns.value, Math.max(1, n))
  // 5 张落在 4 列会只剩一张孤行；收一列后变成 3 + 2，仍保持左对齐。
  if (cols > 2 && n > cols && n % cols === 1) cols -= 1
  return cols
})
const { generation } = useScan()

const lightboxOpen = ref(false)
const lightboxIndex = ref(0)
const bootError = ref('')
const mainEl = ref<HTMLElement | null>(null)
const lightboxNavBusy = ref(false)
const loadedCount = computed(() => items.value.length)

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
  { value: 'taken_at', label: '按拍摄时间' },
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

watch(lightboxOpen, (open, wasOpen) => {
  if (open || !wasOpen) return
  const id = items.value[lightboxIndex.value]?.id
  if (id === undefined) return
  window.setTimeout(() => {
    const card = mainEl.value?.querySelector<HTMLElement>(
      `.photo-grid .photo-card[data-photo-id="${id}"]`
    )
    if (!card) return
    card.scrollIntoView({ block: 'center' })
    card.classList.add('is-resume-target')
    window.setTimeout(() => card.classList.remove('is-resume-target'), 1800)
    card.focus({ preventScroll: true })
  }, 120)
})

async function navigateLightbox(delta: number) {
  if (lightboxNavBusy.value || !items.value.length) return
  const next = lightboxIndex.value + delta
  if (next >= 0 && next < items.value.length) {
    lightboxIndex.value = next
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

async function onDeleted() {
  await gallery.refreshCurrentPage()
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

      <div class="toolbar-right">
        <label class="search-box">
          <UIcon name="i-lucide-search" />
          <input
            v-model="search"
            type="search"
            placeholder="搜索收藏文件名"
            aria-label="搜索收藏文件名"
          />
          <button
            v-if="search"
            type="button"
            class="search-clear"
            aria-label="清空搜索"
            @click="search = ''"
          >
            <UIcon name="i-lucide-x" />
          </button>
        </label>

        <div class="sort-box">
          <select v-model="sort" aria-label="排序方式" @change="gallery.setSort(sort)">
            <option v-for="entry in sortItems" :key="entry.value" :value="entry.value">
              {{ entry.label }}
            </option>
          </select>
          <button type="button" class="sort-dir" :aria-label="dir === 'desc' ? '降序排列' : '升序排列'" :title="dir === 'desc' ? '降序' : '升序'" @click="gallery.toggleDir()">
            <UIcon :name="dir === 'desc' ? 'i-lucide-arrow-down-wide-narrow' : 'i-lucide-arrow-up-narrow-wide'" />
          </button>
        </div>

        <div
          class="column-control"
          :title="imageLayout === 'justified'
            ? '调整图片密度（实际列数随横竖比例变化）'
            : (displayColumns !== columns ? `短列表自动收窄为 ${displayColumns} 列；列数设置为 ${columns}` : '调整列数')"
        >
          <button type="button" aria-label="减少列数" :disabled="columns <= 1" @click="columns = Math.max(1, columns - 1)">
            <UIcon name="i-lucide-minus" />
          </button>
          <input
            v-model.number="columns"
            class="column-number"
            type="number"
            min="1"
            :max="maxColumns"
            step="1"
            aria-label="收藏目录列数（1–16）"
            title="收藏目录列数，可设置 1–16"
            @change="normalizeColumns"
            @blur="normalizeColumns"
          />
          <small v-if="displayColumns !== columns" class="column-auto" title="短列表自动收窄">自动</small>
          <button type="button" aria-label="增加列数" :disabled="columns >= maxColumns" @click="columns = Math.min(maxColumns, columns + 1)">
            <UIcon name="i-lucide-plus" />
          </button>
        </div>

      </div>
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
        :empty-action="true"
        :empty-title="emptyTitle"
        :empty-hint="emptyHint"
        @open="openAt"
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
        继续下滑加载更多
        <button type="button" class="infinite-more" @click="gallery.loadMore()">立即加载</button>
      </span>
      <span v-else>已加载全部 {{ items.length }} 项</span>
    </div>

    <Lightbox
      v-model:open="lightboxOpen"
      v-model:index="lightboxIndex"
      :items="items"
      :total="total"
      :start="0"
      :navigating="lightboxNavBusy"
      delete-mode="unfavorite"
      @navigate="navigateLightbox"
      @favorite="onFavoriteChanged"
      @deleted="onDeleted"
    />
  </div>
</template>
