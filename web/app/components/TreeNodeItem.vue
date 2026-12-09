<script setup lang="ts">
const props = defineProps<{
  node: TreeNode
  level: number
  activePath: string
  forceExpanded?: boolean
}>()

const emit = defineEmits<{ select: [path: string] }>()
const tree = useTree()

const hasChildren = computed(() => props.node.children.length > 0)
const expanded = computed(() => Boolean(props.forceExpanded) || tree.isExpanded(props.node.path))
const active = computed(() => props.activePath === props.node.path)
</script>

<template>
  <div>
    <div
      class="tree-row"
      :class="{ 'is-active': active }"
      :style="{ paddingLeft: `${8 + level * 14}px` }"
      @click="emit('select', node.path)"
    >
      <button
        v-if="hasChildren"
        class="tree-chevron"
        type="button"
        :aria-label="`${expanded ? '折叠' : '展开'} ${node.name}`"
        :aria-expanded="expanded"
        @click.stop="tree.toggle(node.path)"
      >
        <UIcon :name="expanded ? 'i-lucide-chevron-down' : 'i-lucide-chevron-right'" />
      </button>
      <span v-else class="tree-chevron is-empty" />
      <UIcon name="i-lucide-folder" class="tree-folder" />
      <span class="tree-name" :title="node.path">{{ node.name }}</span>
      <span class="tree-count">{{ node.count }}</span>
    </div>
    <div v-if="hasChildren && expanded">
      <TreeNodeItem
        v-for="child in node.children"
        :key="child.path"
        :node="child"
        :level="level + 1"
        :active-path="activePath"
        :force-expanded="forceExpanded"
        @select="emit('select', $event)"
      />
    </div>
  </div>
</template>
