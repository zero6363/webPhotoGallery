<script setup lang="ts">
import type { TreeNode } from '~/composables/useTree'

const props = defineProps<{ library: 'photos' | 'archives' }>()
const emit = defineEmits<{ navigate: [] }>()
const gallery = useGallery()
const archives = useArchiveGallery()
const { tree: nodes, loading: treeLoading, total: treeTotal, load } = useTree()
const scan = useScan()

const activePath = computed(() =>
  props.library === 'photos' ? gallery.folder.value : archives.folder.value
)
const includeChildren = computed(() =>
  props.library === 'photos' ? gallery.treeMode.value : archives.treeMode.value
)
const total = computed(() => treeTotal.value)
const query = ref('')
const searching = computed(() => Boolean(query.value.trim()))

function setIncludeChildren(event: Event) {
  const checked = (event.target as HTMLInputElement).checked
  if (props.library === 'photos') void gallery.setTreeMode(checked)
  else void archives.setTreeMode(checked)
}

function filterNodes(list: TreeNode[]): TreeNode[] {
  const needle = query.value.trim().toLowerCase()
  if (!needle) return list
  return list.flatMap((node) => {
    const children = filterNodes(node.children)
    if (node.name.toLowerCase().includes(needle)) return [node]
    if (children.length) return [{ ...node, children }]
    return []
  })
}

const visibleNodes = computed(() => filterNodes(nodes.value))

async function loadTree() {
  await load(props.library, 'all')
}

function select(path: string) {
  if (props.library === 'photos') gallery.setFolder(path)
  else archives.setFolder(path)
  emit('navigate')
}

onMounted(loadTree)
watch(() => props.library, loadTree)
watch(() => scan.generation.value, loadTree)
</script>

<template>
  <div class="tree-sidebar">
    <div class="sidebar-heading">
      <span>{{ library === 'photos' ? '文件夹' : '压缩包目录' }}</span>
      <span class="sidebar-total">{{ total }}</span>
    </div>

    <label class="tree-search">
      <UIcon name="i-lucide-search" />
      <input v-model="query" type="search" placeholder="筛选目录" aria-label="筛选目录" />
      <button v-if="query" type="button" aria-label="清空目录筛选" @click="query = ''">
        <UIcon name="i-lucide-x" />
      </button>
    </label>

    <label
      class="tree-scope"
      title="勾选后，选中父目录会同时显示其子目录内容；关闭后只显示当前目录本身的内容"
    >
      <input type="checkbox" :checked="includeChildren" @change="setIncludeChildren" />
      <span class="tree-scope-box" aria-hidden="true">
        <UIcon name="i-lucide-check" />
      </span>
      <span class="tree-scope-text">包含子目录</span>
      <span class="tree-scope-state">{{ includeChildren ? '含子级' : '仅本级' }}</span>
    </label>

    <button
      type="button"
      class="tree-row tree-root"
      :class="{ 'is-active': activePath === '' }"
      @click="select('')"
    >
      <UIcon
        :name="library === 'photos' ? 'i-lucide-images' : 'i-lucide-archive'"
        class="tree-folder"
      />
      <span class="tree-name">{{ library === 'photos' ? '全部照片' : '全部压缩包' }}</span>
      <span class="tree-count">{{ total }}</span>
    </button>

    <div class="tree-scroll">
      <TreeNodeItem
        v-for="node in visibleNodes"
        :key="node.path"
        :node="node"
        :level="0"
        :active-path="activePath"
        :include-children="includeChildren"
        :force-expanded="searching"
        @select="select"
      />
      <p v-if="!treeLoading && query.trim() && !visibleNodes.length" class="tree-empty">
        没有匹配的目录
      </p>
      <p v-else-if="!treeLoading && !nodes.length" class="tree-empty">
        还没有扫描到内容
      </p>
    </div>

    <div class="sidebar-foot">
      <UIcon name="i-lucide-hard-drive" />
      <span>本地目录</span>
      <NuxtLink to="/settings" class="sidebar-foot-link">管理</NuxtLink>
    </div>
  </div>
</template>
