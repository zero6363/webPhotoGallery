<script setup lang="ts">
interface SortOption {
  value: string
  label: string
}

const props = withDefaults(
  defineProps<{
    search: string
    sort?: string
    dir?: string
    columns?: number
    page?: number
    pageCount?: number
    pageSize?: number
    total?: number
    loaded?: number
    sortOptions?: SortOption[]
    placeholder?: string
    searchLabel?: string
    showSearch?: boolean
    showSort?: boolean
    showColumns?: boolean
    showPageJump?: boolean
    showPageSummary?: boolean
    maxColumns?: number
    columnTitle?: string
    pageLabel?: string
  }>(),
  {
    sort: 'mtime',
    dir: 'desc',
    columns: 4,
    page: 1,
    pageCount: 1,
    pageSize: 60,
    total: 0,
    loaded: 0,
    sortOptions: () => [],
    placeholder: '搜索文件名',
    searchLabel: '搜索文件名',
    showSearch: true,
    showSort: true,
    showColumns: true,
    showPageJump: true,
    showPageSummary: true,
    maxColumns: 16,
    columnTitle: '调整列数',
    pageLabel: ''
  }
)

const emit = defineEmits<{
  'update:search': [value: string]
  'update:columns': [value: number]
  sort: [value: string]
  toggleDir: []
  jump: [page: number]
  loadMore: []
  searchSubmit: []
}>()

const pageInput = ref(String(props.page || 1))

watch(
  () => props.page,
  (page) => {
    pageInput.value = String(page || 1)
  }
)

function clampColumns(value: number) {
  return Math.min(props.maxColumns, Math.max(1, Math.trunc(Number(value) || 1)))
}

function changeColumns(delta: number) {
  emit('update:columns', clampColumns((props.columns || 1) + delta))
}

function onSearchInput(event: Event) {
  emit('update:search', (event.target as HTMLInputElement).value)
}

function onSortChange(event: Event) {
  emit('sort', (event.target as HTMLSelectElement).value)
}

function jump() {
  const parsed = Number.parseInt(pageInput.value, 10)
  if (!Number.isFinite(parsed)) {
    pageInput.value = String(props.page || 1)
    return
  }
  emit('jump', Math.min(Math.max(parsed, 1), Math.max(1, props.pageCount || 1)))
}
</script>

<template>
  <div class="toolbar-right gallery-list-toolbar-right">
    <label v-if="showSearch" class="search-box">
      <UIcon name="i-lucide-search" />
      <input
        :value="search"
        type="search"
        :placeholder="placeholder"
        :aria-label="searchLabel"
        @input="onSearchInput"
        @keyup.enter="$emit('searchSubmit')"
      />
      <button
        v-if="search"
        type="button"
        class="search-clear"
        aria-label="清空搜索"
        @click="$emit('update:search', '')"
      >
        <UIcon name="i-lucide-x" />
      </button>
    </label>

    <div v-if="showSort" class="sort-box">
      <select :value="sort" aria-label="排序方式" @change="onSortChange">
        <option v-for="entry in sortOptions" :key="entry.value" :value="entry.value">
          {{ entry.label }}
        </option>
      </select>
      <button
        type="button"
        class="sort-dir"
        :aria-label="dir === 'desc' ? '降序排列' : '升序排列'"
        :title="dir === 'desc' ? '降序' : '升序'"
        @click="$emit('toggleDir')"
      >
        <UIcon :name="dir === 'desc' ? 'i-lucide-arrow-down-wide-narrow' : 'i-lucide-arrow-up-narrow-wide'" />
      </button>
    </div>

    <div v-if="showColumns" class="column-control" :title="columnTitle">
      <button
        type="button"
        aria-label="减少列数"
        :disabled="columns <= 1"
        @click="changeColumns(-1)"
      >
        <UIcon name="i-lucide-minus" />
      </button>
      <span>{{ columns }}</span>
      <button
        type="button"
        aria-label="增加列数"
        :disabled="columns >= maxColumns"
        @click="changeColumns(1)"
      >
        <UIcon name="i-lucide-plus" />
      </button>
    </div>

    <slot name="append" />

    <div v-if="showPageSummary && pageCount > 1" class="archive-page-summary gallery-page-summary">
      <b>{{ pageLabel || `第 ${page}` }}</b>
      <template v-if="!pageLabel"> / {{ pageCount }} 页</template>
      <span v-if="total > 0" class="archive-loaded-count">
        已显示 {{ loaded }} / {{ total }} 项
      </span>
    </div>

    <label v-if="showPageJump && pageCount > 1" class="archive-page-jump gallery-page-jump">
      <span>跳至</span>
      <input
        v-model="pageInput"
        type="text"
        inputmode="numeric"
        :max="pageCount"
        aria-label="跳转到页码"
        @keyup.enter="jump"
      />
      <span>页</span>
      <button type="button" @click="jump">跳转</button>
    </label>
  </div>
</template>
