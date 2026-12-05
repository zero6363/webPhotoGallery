<script setup lang="ts">
useHead({ title: '收藏目录 · 光影库' })

const gallery = useFavoriteGallery()
const shared = useGallery()
const { items, total, loading, page, pageCount, search, sort, dir } = gallery
const { columns } = shared
const { generation } = useScan()

const lightboxOpen = ref(false)
const lightboxIndex = ref(0)
const bootError = ref('')
const mainEl = ref<HTMLElement | null>(null)
const pageInput = ref(1)
const lightboxNavBusy = ref(false)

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
  searchTimer = setTimeout(() => gallery.reload(), 260)
})

watch(page, (value) => {
  pageInput.value = value
  mainEl.value?.scrollTo({ top: 0, behavior: 'smooth' })
})

watch(generation, async () => {
  await gallery.reload()
  await shared.ensureConfig(true)
})

function jumpToPage() {
  gallery.goToPage(Number(pageInput.value)).then(() => {
    pageInput.value = page.value
  })
}

function openAt(index: number) {
  lightboxIndex.value = index
  lightboxOpen.value = true
}

async function navigateLightbox(delta: number) {
  if (lightboxNavBusy.value || !items.value.length) return
  const next = lightboxIndex.value + delta
  if (next >= 0 && next < items.value.length) {
    lightboxIndex.value = next
    return
  }

  if (pageCount.value <= 1) {
    lightboxIndex.value = (next + items.value.length) % items.value.length
    return
  }

  lightboxNavBusy.value = true
  try {
    if (delta > 0 && page.value < pageCount.value) {
      await gallery.goToPage(page.value + 1)
      lightboxIndex.value = 0
    } else if (delta < 0 && page.value > 1) {
      await gallery.goToPage(page.value - 1)
      lightboxIndex.value = Math.max(0, items.value.length - 1)
    } else if (delta > 0) {
      await gallery.goToPage(1)
      lightboxIndex.value = 0
    } else {
      await gallery.goToPage(pageCount.value)
      lightboxIndex.value = Math.max(0, items.value.length - 1)
    }
  } finally {
    lightboxNavBusy.value = false
  }
}

async function onDeleted() {
  await gallery.refreshCurrentPage()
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
})
</script>

<template>
  <div class="page">
    <header class="page-head">
      <div class="page-heading">
        <p class="page-eyebrow">
          <UIcon name="i-lucide-heart" />
          收藏图库
        </p>
        <h1 class="page-title">收藏目录</h1>
        <p class="page-sub">单独扫描设置里的收藏目录，不与文件夹图库混在一起显示。</p>
      </div>
      <div class="page-figures">
        <div class="figure">
          <b>{{ total }}</b>
          <span>项目</span>
        </div>
        <div class="figure">
          <b>{{ items.length }}</b>
          <span>已加载</span>
        </div>
      </div>
    </header>

    <div class="toolbar">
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
            @keyup.enter="gallery.load(true)"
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
          <button type="button" class="sort-dir" :title="dir === 'desc' ? '降序' : '升序'" @click="gallery.toggleDir()">
            <UIcon :name="dir === 'desc' ? 'i-lucide-arrow-down-wide-narrow' : 'i-lucide-arrow-up-narrow-wide'" />
          </button>
        </div>

        <div class="column-control desktop-only" title="调整列数">
          <button type="button" :disabled="columns <= 2" @click="columns = Math.max(2, columns - 1)">
            <UIcon name="i-lucide-minus" />
          </button>
          <span>{{ columns }}</span>
          <button type="button" :disabled="columns >= 8" @click="columns = Math.min(8, columns + 1)">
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

    <PhotoGrid
      :items="items"
      :loading="loading"
      :columns="columns"
      :empty-title="emptyTitle"
      :empty-hint="emptyHint"
      @open="openAt"
    />

    <div v-if="total > 0" class="pager">
      <div class="pager-info">
        第 <b>{{ page }}</b> / {{ pageCount }} 页
        <span>· 共 {{ total }} 项</span>
      </div>
      <div class="pager-actions">
        <button type="button" class="pager-btn" :disabled="page <= 1" @click="gallery.goToPage(1)">
          首页
        </button>
        <button type="button" class="pager-btn" :disabled="page <= 1" @click="gallery.goToPage(page - 1)">
          <UIcon name="i-lucide-chevron-left" /> 上一页
        </button>
        <label class="pager-jump">
          跳至
          <input v-model.number="pageInput" type="number" min="1" :max="pageCount" @keyup.enter="jumpToPage" />
          页
        </label>
        <button type="button" class="pager-btn" :disabled="page >= pageCount" @click="gallery.goToPage(page + 1)">
          下一页 <UIcon name="i-lucide-chevron-right" />
        </button>
        <button type="button" class="pager-btn" :disabled="page >= pageCount" @click="gallery.goToPage(pageCount)">
          末页
        </button>
      </div>
    </div>

    <Lightbox
      v-model:open="lightboxOpen"
      v-model:index="lightboxIndex"
      :items="items"
      :total="total"
      :navigating="lightboxNavBusy"
      :show-favorite="false"
      @navigate="navigateLightbox"
      @deleted="onDeleted"
    />
  </div>
</template>
