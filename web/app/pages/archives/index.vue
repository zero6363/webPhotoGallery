<script setup lang="ts">
useHead({ title: '压缩包图库 · 光影库' })

const archives = useArchiveGallery()
const { folder, search, sort, dir, items, total, loading } = archives
const { generation } = useScan()
const bootError = ref('')

const sortItems = [
  { value: 'name', label: '按文件名' },
  { value: 'mtime', label: '按修改时间' },
  { value: 'size', label: '按文件大小' }
]

const imageTotal = computed(() => items.value.reduce((sum, a) => sum + (a.image_count || 0), 0))

let timer: ReturnType<typeof setTimeout> | null = null
watch(search, () => {
  if (timer) clearTimeout(timer)
  timer = setTimeout(() => archives.load(), 260)
})

watch(generation, () => archives.load())

onMounted(async () => {
  try {
    await archives.load()
  } catch {
    bootError.value = '无法读取压缩包索引，请确认服务已启动并完成扫描。'
  }
})
onBeforeUnmount(() => {
  if (timer) clearTimeout(timer)
})
</script>

<template>
  <div class="page">
    <header class="page-head">
      <div class="page-heading">
        <p class="page-eyebrow">
          <UIcon name="i-lucide-archive" />
          压缩包图库
        </p>
        <h1 class="page-title">{{ folder ? '压缩包目录' : '全部压缩包' }}</h1>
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
          <b>{{ imageTotal }}</b>
          <span>封面图</span>
        </div>
      </div>
    </header>

    <div class="toolbar">
      <div class="view-tabs">
        <button type="button" class="is-active">
          <UIcon name="i-lucide-library" />
          <span>书架</span>
        </button>
      </div>

      <div class="toolbar-right">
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

        <div class="sort-box">
          <select v-model="sort" aria-label="排序方式" @change="archives.setSort(sort)">
            <option v-for="entry in sortItems" :key="entry.value" :value="entry.value">
              {{ entry.label }}
            </option>
          </select>
          <button type="button" class="sort-dir" :title="dir === 'desc' ? '降序' : '升序'" @click="archives.toggleDir()">
            <UIcon :name="dir === 'desc' ? 'i-lucide-arrow-down-wide-narrow' : 'i-lucide-arrow-up-narrow-wide'" />
          </button>
        </div>
      </div>
    </div>

    <div v-if="folder" class="folder-chip-row">
      <button type="button" class="folder-chip" @click="archives.setFolder('')">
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

    <div v-if="loading && !items.length" class="archive-grid">
      <div v-for="n in 8" :key="n" class="archive-card is-skeleton">
        <div class="archive-cover" />
        <div class="archive-body">
          <div class="skeleton-line is-title" />
          <div class="skeleton-line" />
        </div>
      </div>
    </div>

    <div v-else-if="items.length" class="archive-grid">
      <NuxtLink
        v-for="archive in items"
        :key="archive.id"
        :to="`/archives/${archive.id}`"
        class="archive-card"
      >
        <div class="archive-cover">
          <img v-if="archive.cover" :src="archive.cover" :alt="archive.name" loading="lazy" />
          <UIcon v-else name="i-lucide-file-archive" class="archive-icon" />
          <span class="archive-ext">{{ (archive.name.split('.').pop() || 'zip').toUpperCase() }}</span>
          <span class="archive-shine" />
        </div>
        <div class="archive-body">
          <strong class="archive-title" :title="archive.name">{{ archive.name }}</strong>
          <p class="archive-meta">{{ formatBytes(archive.size) }} · {{ archive.entry_count }} 个条目</p>
          <div class="archive-foot">
            <span><UIcon name="i-lucide-images" /> {{ archive.image_count }} 张图</span>
            <span>{{ formatDateTime(new Date(archive.mtime * 1000).toISOString()) }}</span>
          </div>
        </div>
      </NuxtLink>
    </div>

    <div v-else class="empty-state">
      <div class="empty-icon"><UIcon name="i-lucide-archive" /></div>
      <strong>{{ search ? '没有匹配的压缩包' : '还没有发现压缩包' }}</strong>
      <p>{{ search ? '换个关键词试试。' : '扫描目录里的 zip / cbz 会自动出现在这里。' }}</p>
    </div>
  </div>
</template>
