<script setup lang="ts">
/** 多选悬浮操作栏：只负责展示与派发动作，确认弹窗/目录选择由页面控制。 */
const props = withDefaults(
  defineProps<{
    count: number
    /** 允许的动作，顺序固定：收藏 / 删除 / 移动。 */
    actions?: Array<'favorite' | 'unfavorite' | 'delete' | 'move'>
    busy?: boolean
    /** 已选但不在当前已加载列表里的条目数（用于提示批量范围）。 */
    hidden?: number
  }>(),
  {
    actions: () => ['favorite', 'delete', 'move'],
    busy: false,
    hidden: 0
  }
)

const emit = defineEmits<{
  favorite: []
  unfavorite: []
  delete: []
  move: []
  done: []
}>()

function onKey(event: KeyboardEvent) {
  if (event.key === 'Escape') {
    event.preventDefault()
    emit('done')
  }
}

onMounted(() => window.addEventListener('keydown', onKey))
onBeforeUnmount(() => window.removeEventListener('keydown', onKey))

const actionLabels = {
  favorite: { label: '收藏', icon: 'i-lucide-heart', tone: 'accent' },
  unfavorite: { label: '取消收藏', icon: 'i-lucide-heart-off', tone: 'accent' },
  delete: { label: '删除', icon: 'i-lucide-trash-2', tone: 'danger' },
  move: { label: '移动', icon: 'i-lucide-folder-input', tone: 'neutral' }
} as const
</script>

<template>
  <Transition name="selection-bar">
    <div v-if="count > 0" class="selection-bar" role="toolbar" aria-label="批量操作">
      <span class="selection-count" aria-live="polite">
        <b>{{ count }}</b> 项已选
        <span v-if="hidden > 0" class="selection-hidden">（含其他页 {{ hidden }} 项）</span>
      </span>
      <span class="selection-divider" aria-hidden="true" />
      <button
        v-for="action in props.actions"
        :key="action"
        type="button"
        class="selection-action"
        :class="`is-${actionLabels[action].tone}`"
        :disabled="props.busy"
        :title="actionLabels[action].label"
        @click="emit(action)"
      >
        <UIcon :name="actionLabels[action].icon" />
        <span>{{ actionLabels[action].label }}</span>
      </button>
      <span class="selection-divider" aria-hidden="true" />
      <button
        type="button"
        class="selection-action is-done"
        title="取消选择（Esc）"
        :disabled="props.busy"
        @click="emit('done')"
      >
        <UIcon name="i-lucide-x" />
        <span>完成</span>
      </button>
    </div>
  </Transition>
</template>
