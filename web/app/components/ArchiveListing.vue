<script setup lang="ts">
import { trapTabKey } from '~/utils/focusTrap'

interface ListingEntry {
  index: number
  name: string
  size: number
  mtime: number
  is_image: boolean
  encrypted?: boolean
}

interface ListingData {
  name: string
  path: string
  files: number
  images: number
  bytes: number
  truncated: boolean
  entries: ListingEntry[]
}

interface TreeNode {
  name: string
  path: string
  isDir: boolean
  isMore?: boolean
  size: number
  mtime: number
  isImage: boolean
  index: number
  files: number
  bytes: number
  children?: TreeNode[]
}

const props = withDefaults(
  defineProps<{
    open: boolean
    archiveId: number
    archiveName?: string
  }>(),
  { archiveName: '' }
)

const emit = defineEmits<{ close: [] }>()
const api = useApi()
const loading = ref(false)
const error = ref('')
const data = ref<ListingData | null>(null)
const query = ref('')
const expanded = ref<Set<string>>(new Set())
const cardRef = ref<HTMLElement | null>(null)
const closeButton = ref<HTMLButtonElement | null>(null)
const listRef = ref<HTMLElement | null>(null)
let opener: HTMLElement | null = null
let previousOverflow = ''

/** 一个目录最多直接铺 300 行，超出部分提示用搜索定位，避免大包一次渲染上万行。 */
const FOLDER_ROW_LIMIT = 300
const SEARCH_LIMIT = 300

function sortNodes(nodes: TreeNode[]) {
  nodes.sort((a, b) => {
    if (a.isDir !== b.isDir) return a.isDir ? -1 : 1
    return a.name.localeCompare(b.name, 'zh-Hans-CN', { numeric: true, sensitivity: 'base' })
  })
}

function buildTree(entries: ListingEntry[]): TreeNode[] {
  const root: TreeNode = {
    name: '',
    path: '',
    isDir: true,
    size: 0,
    mtime: 0,
    isImage: false,
    index: -1,
    files: 0,
    bytes: 0,
    children: []
  }
  const dirs = new Map<string, TreeNode>([['', root]])
  const ensureDir = (path: string): TreeNode => {
    const cached = dirs.get(path)
    if (cached) return cached
    const slash = path.lastIndexOf('/')
    const parent = slash >= 0 ? ensureDir(path.slice(0, slash)) : root
    const node: TreeNode = {
      name: slash >= 0 ? path.slice(slash + 1) : path,
      path,
      isDir: true,
      size: 0,
      mtime: 0,
      isImage: false,
      index: -1,
      files: 0,
      bytes: 0,
      children: []
    }
    parent.children!.push(node)
    dirs.set(path, node)
    return node
  }
  for (const entry of entries) {
    const parts = entry.name.split('/').filter(Boolean)
    if (!parts.length) continue
    const dirPath = parts.slice(0, -1).join('/')
    const parent = dirPath ? ensureDir(dirPath) : root
    parent.children!.push({
      name: parts[parts.length - 1],
      path: parts.join('/'),
      isDir: false,
      size: entry.size,
      mtime: entry.mtime,
      isImage: entry.is_image,
      index: entry.index,
      files: 0,
      bytes: entry.size
    })
  }
  const finalize = (node: TreeNode) => {
    if (!node.children?.length) return
    sortNodes(node.children)
    for (const child of node.children) {
      finalize(child)
      node.files += child.isDir ? child.files : 1
      node.bytes += child.isDir ? child.bytes : child.size
    }
  }
  finalize(root)
  return root.children || []
}

const tree = computed(() => buildTree(data.value?.entries || []))

function collectDirs(nodes: TreeNode[], out: Set<string>) {
  for (const node of nodes) {
    if (!node.isDir) continue
    out.add(node.path)
    collectDirs(node.children || [], out)
  }
}

const rows = computed<{ node: TreeNode; depth: number; search: boolean }[]>(() => {
  const keyword = query.value.trim().toLowerCase()
  if (keyword) {
    return (data.value?.entries || [])
      .filter((entry) => entry.name.toLowerCase().includes(keyword))
      .slice(0, SEARCH_LIMIT)
      .map((entry) => ({
        depth: 0,
        search: true,
        node: {
          name: entry.name,
          path: entry.name,
          isDir: false,
          size: entry.size,
          mtime: entry.mtime,
          isImage: entry.is_image,
          index: entry.index,
          files: 0,
          bytes: entry.size
        } as TreeNode
      }))
  }
  const out: { node: TreeNode; depth: number; search: boolean }[] = []
  const walk = (nodes: TreeNode[], depth: number) => {
    for (const node of nodes) {
      out.push({ node, depth, search: false })
      if (!node.isDir || !expanded.value.has(node.path)) continue
      const children = node.children || []
      if (children.length > FOLDER_ROW_LIMIT) {
        walk(children.slice(0, FOLDER_ROW_LIMIT), depth + 1)
        out.push({
          depth: depth + 1,
          search: false,
          node: {
            name: `…还有 ${children.length - FOLDER_ROW_LIMIT} 项，用上方搜索定位`,
            path: `${node.path}#more`,
            isDir: false,
            isMore: true,
            size: 0,
            mtime: 0,
            isImage: false,
            index: -1,
            files: 0,
            bytes: 0
          }
        })
      } else {
        walk(children, depth + 1)
      }
    }
  }
  walk(tree.value, 0)
  return out
})

const searchTruncated = computed(
  () => !!query.value.trim() && (data.value?.entries.length || 0) >= SEARCH_LIMIT
)

function fileIcon(node: TreeNode) {
  if (node.isImage) return 'i-lucide-image'
  const ext = node.name.split('.').pop()?.toLowerCase() || ''
  if (['mp4', 'mkv', 'mov', 'avi', 'webm', 'm4v', 'wmv'].includes(ext)) return 'i-lucide-film'
  if (['zip', 'rar', '7z', 'cbz', 'cbr', 'tar', 'gz'].includes(ext)) return 'i-lucide-file-archive'
  if (['txt', 'md', 'json', 'nfo', 'srt', 'ass', 'ssa', 'xml', 'csv'].includes(ext)) return 'i-lucide-file-text'
  if (ext === 'pdf') return 'i-lucide-file-text'
  return 'i-lucide-file'
}

function toggle(node: TreeNode) {
  if (!node.isDir) return
  const next = new Set(expanded.value)
  if (next.has(node.path)) next.delete(node.path)
  else next.add(node.path)
  expanded.value = next
}

function fileDate(node: TreeNode) {
  if (!node.mtime) return ''
  return formatDateTime(new Date(node.mtime * 1000).toISOString())
}

async function load() {
  if (!props.archiveId) return
  loading.value = true
  error.value = ''
  data.value = null
  try {
    const res = await api<ListingData>(`/api/archives/${props.archiveId}/listing`)
    data.value = res
    // 小包直接展开全部目录，大包保持折叠，避免一次渲染几千行。
    if (res.files <= 150) {
      const all = new Set<string>()
      collectDirs(buildTree(res.entries), all)
      expanded.value = all
    }
  } catch (e: any) {
    error.value = e?.data?.message || e?.message || '无法读取压缩包目录'
  } finally {
    loading.value = false
  }
}

function onKey(event: KeyboardEvent) {
  if (!props.open) return
  if (event.key === 'Escape') {
    event.preventDefault()
    emit('close')
  } else if (event.key === 'Tab') {
    trapTabKey(event, cardRef.value)
  }
}

watch(
  () => props.open,
  async (value) => {
    if (!import.meta.client) return
    if (value) {
      opener = document.activeElement instanceof HTMLElement ? document.activeElement : null
      previousOverflow = document.body.style.overflow
      document.body.style.overflow = 'hidden'
      query.value = ''
      expanded.value = new Set()
      data.value = null
      error.value = ''
      await nextTick()
      closeButton.value?.focus()
      await load()
    } else {
      document.body.style.overflow = previousOverflow
      const target = opener
      opener = null
      await nextTick()
      target?.focus()
    }
  },
  { immediate: true }
)

onMounted(() => window.addEventListener('keydown', onKey))
onBeforeUnmount(() => {
  window.removeEventListener('keydown', onKey)
  if (props.open) document.body.style.overflow = previousOverflow
})
</script>

<template>
  <Teleport to="body">
    <Transition name="confirm">
      <div v-if="open" class="archive-listing-root" @click.self="emit('close')">
        <div
          ref="cardRef"
          class="archive-listing-card"
          role="dialog"
          aria-modal="true"
          aria-label="压缩包目录"
          tabindex="-1"
        >
          <header class="archive-listing-head">
            <div class="archive-listing-title">
              <p class="page-eyebrow"><UIcon name="i-lucide-folder-tree" /> 压缩包目录</p>
              <h2 :title="archiveName || data?.name || ''">{{ archiveName || data?.name || '读取中…' }}</h2>
              <p v-if="data" class="archive-listing-sub">
                共 {{ data.files }} 个文件 · 图片 {{ data.images }} 张 · 合计 {{ formatBytes(data.bytes) }}
              </p>
            </div>
            <button ref="closeButton" type="button" class="icon-btn" aria-label="关闭目录查看" @click="emit('close')">
              <UIcon name="i-lucide-x" />
            </button>
          </header>

          <label class="archive-listing-search">
            <UIcon name="i-lucide-search" />
            <input v-model="query" type="search" placeholder="搜索文件或文件夹" aria-label="搜索压缩包内文件" />
          </label>

          <div ref="listRef" class="archive-listing-body" role="tree" aria-label="压缩包文件列表">
            <div v-if="loading" class="archive-listing-status">
              <UIcon name="i-lucide-loader-circle" class="animate-spin" /> 正在读取中央目录…
            </div>
            <div v-else-if="error" class="archive-listing-status is-error">
              <UIcon name="i-lucide-circle-alert" /> {{ error }}
            </div>
            <div v-else-if="!rows.length" class="archive-listing-status">
              {{ query ? '没有匹配的文件' : '压缩包里没有可显示的文件' }}
            </div>
            <template v-else>
              <button
                v-for="row in rows"
                :key="row.node.path"
                type="button"
                class="archive-listing-row"
                :class="{
                  'is-folder': row.node.isDir,
                  'is-image': !row.node.isDir && row.node.isImage,
                  'is-more': row.node.isMore
                }"
                :style="{ paddingLeft: `${12 + row.depth * 16}px` }"
                :title="row.node.path"
                :disabled="row.node.isMore"
                :aria-expanded="row.node.isDir ? expanded.has(row.node.path) : undefined"
                @click="toggle(row.node)"
              >
                <UIcon
                  v-if="row.node.isDir"
                  name="i-lucide-chevron-right"
                  class="archive-listing-chevron"
                  :class="{ 'is-open': expanded.has(row.node.path) }"
                />
                <span v-else class="archive-listing-indent" aria-hidden="true"></span>
                <UIcon
                  :name="row.node.isDir ? 'i-lucide-folder' : fileIcon(row.node)"
                  class="archive-listing-icon"
                />
                <span class="archive-listing-name">{{ row.node.name }}</span>
                <span v-if="row.node.isDir" class="archive-listing-count">{{ row.node.files }} 项</span>
                <span v-else-if="!row.node.isMore" class="archive-listing-size">{{ formatBytes(row.node.size) }}</span>
                <span v-if="row.node.isDir" class="archive-listing-date">{{ fileDate(row.node) }}</span>
              </button>
              <p v-if="searchTruncated" class="archive-listing-status">
                匹配结果过多，只显示前 {{ SEARCH_LIMIT }} 项，试试更精确的关键词。
              </p>
            </template>
          </div>

          <footer class="archive-listing-foot">
            <span class="archive-listing-hint">
              <UIcon name="i-lucide-info" />
              {{ data?.truncated ? `条目过多，只列出前 ${data.entries.length} 个文件` : '只读取中央目录，不解压文件' }}
            </span>
            <button type="button" class="ghost-btn" @click="emit('close')">关闭</button>
          </footer>
        </div>
      </div>
    </Transition>
  </Teleport>
</template>