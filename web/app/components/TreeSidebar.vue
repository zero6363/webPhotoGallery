<script setup lang="ts">
const props = defineProps<{ library: 'photos' | 'archives' }>()
const gallery = useGallery()
const archives = useArchiveGallery()
const { tree: nodes, loading: treeLoading, total: treeTotal, load } = useTree()
const scan = useScan()

const activePath = computed(() =>
  props.library === 'photos' ? gallery.folder.value : archives.folder.value
)
const total = computed(() => treeTotal.value)

async function loadTree() {
  await load(props.library, props.library === 'photos' ? gallery.view.value : 'all')
}

function select(path: string) {
  if (props.library === 'photos') gallery.setFolder(path)
  else archives.setFolder(path)
}

onMounted(loadTree)
watch(() => props.library, loadTree)
watch(
  () => gallery.view.value,
  () => {
    if (props.library === 'photos') loadTree()
  }
)
watch(() => scan.generation.value, loadTree)
</script>

<template>
  <div class="tree-sidebar">
    <div class="sidebar-heading">
      <span>{{ library === 'photos' ? '文件夹' : '压缩包目录' }}</span>
      <span class="sidebar-total">{{ total }}</span>
    </div>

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
        v-for="node in nodes"
        :key="node.path"
        :node="node"
        :level="0"
        :active-path="activePath"
        @select="select"
      />
      <p v-if="!treeLoading && !nodes.length" class="tree-empty">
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
