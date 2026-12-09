<script setup lang="ts">
const props = defineProps<{
  node: TreeNode
  level: number
  activePath: string
  includeChildren: boolean
  forceExpanded?: boolean
}>()

const emit = defineEmits<{ select: [path: string] }>()
const tree = useTree()

const hasChildren = computed(() => props.node.children.length > 0)
const expanded = computed(() => Boolean(props.forceExpanded) || tree.isExpanded(props.node.path))
const active = computed(() => props.activePath === props.node.path)

function focusRow(row: HTMLElement, direction: 1 | -1) {
  const rows = [...document.querySelectorAll<HTMLElement>('.tree-row')]
  const index = rows.indexOf(row)
  const next = rows[index + direction]
  next?.focus()
}

function onKeydown(event: KeyboardEvent) {
  const row = event.currentTarget as HTMLElement
  if (event.key === 'Enter' || event.key === ' ') {
    event.preventDefault()
    emit('select', props.node.path)
    return
  }
  if (event.key === 'ArrowRight' && hasChildren.value && !expanded.value) {
    event.preventDefault()
    tree.toggle(props.node.path)
    return
  }
  if (event.key === 'ArrowLeft' && hasChildren.value && expanded.value) {
    event.preventDefault()
    tree.toggle(props.node.path)
    return
  }
  if (event.key === 'ArrowDown') {
    event.preventDefault()
    focusRow(row, 1)
  } else if (event.key === 'ArrowUp') {
    event.preventDefault()
    focusRow(row, -1)
  }
}
</script>

<template>
  <div>
    <div
      class="tree-row"
      :class="{ 'is-active': active }"
      :style="{ paddingLeft: `${8 + level * 14}px` }"
      role="treeitem"
      tabindex="0"
      :aria-level="level + 1"
      :aria-selected="active"
      :aria-expanded="hasChildren ? expanded : undefined"
      @click="emit('select', node.path)"
      @keydown="onKeydown"
    >
      <button
        v-if="hasChildren"
        class="tree-chevron"
        type="button"
        tabindex="-1"
        :aria-label="`${expanded ? '折叠' : '展开'} ${node.name}`"
        :aria-expanded="expanded"
        @click.stop="tree.toggle(node.path)"
      >
        <UIcon :name="expanded ? 'i-lucide-chevron-down' : 'i-lucide-chevron-right'" />
      </button>
      <span v-else class="tree-chevron is-empty" />
      <UIcon name="i-lucide-folder" class="tree-folder" />
      <span class="tree-name" :title="node.path">{{ node.name }}</span>
      <span class="tree-count">{{ includeChildren ? node.count : (node.direct_count ?? node.count) }}</span>
    </div>
    <div v-if="hasChildren && expanded">
      <TreeNodeItem
        v-for="child in node.children"
        :key="child.path"
        :node="child"
        :level="level + 1"
        :active-path="activePath"
        :include-children="includeChildren"
        :force-expanded="forceExpanded"
        @select="emit('select', $event)"
      />
    </div>
  </div>
</template>
