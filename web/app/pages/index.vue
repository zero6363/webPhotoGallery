<script setup lang="ts">
useHead({ title: '文件夹图库 · 光影库' })

const gallery = useGallery()
const { view, folder, items, total, loading, hasMore, columns, search, sort, dir } = gallery
const { generation } = useScan()

const lightboxOpen = ref(false)
const lightboxIndex = ref(0)
const bootError = ref('')
const mainEl = ref<HTMLElement | null>(null)

const views = [
  { value: 'all', label: '全部', icon: 'i-lucide-layout-grid' },
  { value: 'image', label: '照片', icon: 'i-lucide-image' },
  { value: 'video', label: '视频', icon: 'i-lucide-clapperboard' },
  { value: 'live', label: '实况', icon: 'i-lucide-radio' },
  { value: 'timeline', label: '时间线', icon: 'i-lucide-calendar-days' }
] as const

const sortItems = [
  { value: 'mtime', label: '按修改时间' },
  { value: 'taken_at', label: '按拍摄时间' },
  { value: 'name', label: '按文件名' },
  { value: 'size', label: '按文件大小' }
]

const title = computed(() => {
  if (view.value === 'timeline') return '时间线'
  if (!folder.value) return '全部照片'
  const parts = folder.value.split(/[\\/]/).filter(Boolean)
  return parts[parts.length - 1] || '全部照片'
})

const subtitle = computed(() => {
  if (folder.value) return folder.value
  if (view.value === 'timeline') return '按拍摄日期串起本地图片与视频'
  return '本地文件夹里的图片、视频与实况照片'
})

const timelineGroups = computed(() => {
  const map = new Map<string, PhotoItem[]>()
  for (const item of items.value) {
    const raw = item.taken_at || new Date(item.mtime * 1000).toISOString()
    const key = raw.slice(0, 10)
    const list = map.get(key)
    if (list) list.push(item)
    else map.set(key, [item])
  }
  return [...map.entries()]
    .map(([date, its]) => ({ date, items: its }))
    .sort((a, b) => b.date.localeCompare(a.date))
})

let searchTimer: ReturnType<typeof setTimeout> | null = null

watch(search, () => {
  if (searchTimer) clearTimeout(searchTimer)
  searchTimer = setTimeout(() => gallery.load(true), 260)
})

watch([view, folder], () => {
  mainEl.value?.scrollTo({ top: 0, behavior: 'smooth' })
})

watch(generation, async () => {
  await gallery.ensureConfig(true)
  await gallery.load(true)
})

function onScroll() {
  const el = mainEl.value
  if (!el) return
  if (el.scrollTop + el.clientHeight >= el.scrollHeight - 700) gallery.loadMore()
}

function openAt(index: number) {
  lightboxIndex.value = index
  lightboxOpen.value = true
}

function openInGroup(groupItems: PhotoItem[], groupIndex: number) {
  const item = groupItems[groupIndex]
  const index = items.value.findIndex((x) => x.id === item.id)
  openAt(index >= 0 ? index : 0)
}

onMounted(async () => {
  mainEl.value = document.querySelector('.main-panel') as HTMLElement | null
  mainEl.value?.addEventListener('scroll', onScroll, { passive: true })
  try {
    await gallery.load(true)
  } catch {
    bootError.value = '无法连接本地图库服务，请确认后端已启动后刷新页面。'
  }
})

onBeforeUnmount(() => {
  mainEl.value?.removeEventListener('scroll', onScroll)
  if (searchTimer) clearTimeout(searchTimer)
})
</script>

<template>
  <div class="page">
    <header class="page-head">
      <div class="page-heading">
        <p class="page-eyebrow">
          <UIcon name="i-lucide-folder-open" />
          文件夹图库
        </p>
        <h1 class="page-title">{{ title }}</h1>
        <p class="page-sub" :title="subtitle">{{ subtitle }}</p>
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
      <div class="view-tabs" role="tablist">
        <button
          v-for="entry in views"
          :key="entry.value"
          type="button"
          role="tab"
          :aria-selected="view === entry.value"
          :class="{ 'is-active': view === entry.value }"
          @click="gallery.setView(entry.value)"
        >
          <UIcon :name="entry.icon" />
          <span>{{ entry.label }}</span>
        </button>
      </div>

      <div class="toolbar-right">
        <label class="search-box">
          <UIcon name="i-lucide-search" />
          <input
            v-model="search"
            type="search"
            placeholder="搜索文件名"
            aria-label="搜索文件名"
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

    <div v-if="folder" class="folder-chip-row">
      <button type="button" class="folder-chip" @click="gallery.setFolder('')">
        <UIcon name="i-lucide-folder" />
        <span>{{ folder }}</span>
        <UIcon name="i-lucide-circle-x" />
      </button>
    </div>

    <div v-if="bootError" class="notice-error">
      <UIcon name="i-lucide-plug-zap" />
      <span>{{ bootError }}</span>
      <button type="button" @click="gallery.load(true)">重试</button>
    </div>

    <template v-if="view === 'timeline'">
      <section v-for="group in timelineGroups" :key="group.date" class="timeline-group">
        <div class="timeline-head">
          <span class="timeline-day">{{ formatDay(`${group.date}T00:00:00`) }}</span>
          <span class="timeline-count">{{ group.items.length }} 项</span>
        </div>
        <PhotoGrid
          :items="group.items"
          :columns="columns"
          @open="openInGroup(group.items, $event)"
        />
      </section>
    </template>

    <PhotoGrid
      v-else
      :items="items"
      :loading="loading"
      :columns="columns"
      :empty-title="search ? '没有匹配的文件' : folder ? '这个文件夹还没有内容' : '图库还是空的'"
      :empty-hint="search ? '换个关键词，或清空搜索条件。' : '点击右上角“扫描”，把本地目录加入图库。'"
      @open="openAt"
    />

    <div v-if="items.length" class="load-sentinel">
      <span v-if="loading"><UIcon name="i-lucide-loader-circle" class="animate-spin" /> 正在加载…</span>
      <span v-else-if="hasMore">继续向下滚动</span>
      <span v-else>已经到底了 · 共 {{ total }} 项</span>
    </div>

    <Lightbox
      v-model:open="lightboxOpen"
      v-model:index="lightboxIndex"
      :items="items"
    />
  </div>
</template>
