<script setup lang="ts">
import { useId } from 'vue'
import { trapTabKey } from '~/utils/focusTrap'

const props = withDefaults(
  defineProps<{
    open: boolean
    title?: string
    message: string
    confirmLabel?: string
    cancelLabel?: string
    busy?: boolean
    danger?: boolean
  }>(),
  {
    title: '请确认',
    confirmLabel: '确认',
    cancelLabel: '取消',
    busy: false,
    danger: false
  }
)

const emit = defineEmits<{ confirm: []; cancel: [] }>()
const messageId = useId()
const titleId = useId()
const cardRef = ref<HTMLElement | null>(null)
const cancelButton = ref<HTMLButtonElement | null>(null)
const confirmButton = ref<HTMLButtonElement | null>(null)
let opener: HTMLElement | null = null
let previousOverflow = ''

function cancel() {
  if (!props.busy) emit('cancel')
}

function onKey(event: KeyboardEvent) {
  if (!props.open) return
  if (event.key === 'Escape') {
    event.preventDefault()
    cancel()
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
      await nextTick()
      cancelButton.value?.focus()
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
onBeforeUnmount(() => window.removeEventListener('keydown', onKey))
</script>

<template>
  <Teleport to="body">
    <Transition name="confirm">
      <div v-if="open" class="confirm-root" @click.self="cancel">
        <div
          ref="cardRef"
          class="confirm-card"
          role="alertdialog"
          aria-modal="true"
          :aria-label="title"
          :aria-labelledby="titleId"
          :aria-describedby="messageId"
          tabindex="-1"
        >
          <div class="confirm-icon" :class="{ 'is-danger': danger }">
            <UIcon :name="danger ? 'i-lucide-triangle-alert' : 'i-lucide-circle-help'" />
          </div>
          <h2 :id="titleId">{{ title }}</h2>
          <p :id="messageId">{{ message }}</p>
          <div class="confirm-actions">
            <button ref="cancelButton" type="button" class="ghost-btn" :disabled="busy" @click="cancel">{{ cancelLabel }}</button>
            <button
              ref="confirmButton"
              type="button"
              class="confirm-primary"
              :class="{ 'is-danger': danger }"
              :disabled="busy"
              @click="emit('confirm')"
            >
              <UIcon v-if="busy" name="i-lucide-loader-circle" class="animate-spin" />
              {{ busy ? '处理中…' : confirmLabel }}
            </button>
          </div>
        </div>
      </div>
    </Transition>
  </Teleport>
</template>
