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
    busyLabel?: string
    busy?: boolean
    danger?: boolean
    success?: boolean
    showCancel?: boolean
  }>(),
  {
    title: '请确认',
    confirmLabel: '确认',
    cancelLabel: '取消',
    busyLabel: '处理中…',
    busy: false,
    danger: false,
    success: false,
    showCancel: true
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
  () => [props.busy, props.showCancel, props.success, props.danger],
  async () => {
    if (!import.meta.client || !props.open || props.busy) return
    await nextTick()
    const active = document.activeElement
    const activeInside = active instanceof HTMLElement && cardRef.value?.contains(active)
    if (activeInside && !(active as HTMLButtonElement).disabled) return
    ;(props.showCancel ? cancelButton.value : confirmButton.value)?.focus()
  }
)

watch(
  () => props.open,
  async (value) => {
    if (!import.meta.client) return
    if (value) {
      opener = document.activeElement instanceof HTMLElement ? document.activeElement : null
      previousOverflow = document.body.style.overflow
      document.body.style.overflow = 'hidden'
      await nextTick()
      ;(props.showCancel ? cancelButton.value : confirmButton.value)?.focus()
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
        <div class="confirm-icon" :class="{ 'is-danger': danger, 'is-success': success }">
          <UIcon :name="success ? 'i-lucide-circle-check' : danger ? 'i-lucide-triangle-alert' : 'i-lucide-circle-help'" />
        </div>
        <h2 :id="titleId">{{ title }}</h2>
        <p :id="messageId">{{ message }}</p>
        <div class="confirm-actions">
          <button v-if="showCancel" ref="cancelButton" type="button" class="ghost-btn" :disabled="busy" @click="cancel">{{ cancelLabel }}</button>
          <button
            ref="confirmButton"
            type="button"
            class="confirm-primary"
            :class="{ 'is-danger': danger }"
            :disabled="busy"
            @click="emit('confirm')"
          >
            <UIcon v-if="busy" name="i-lucide-loader-circle" class="animate-spin" />
            {{ busy ? busyLabel : confirmLabel }}
          </button>
        </div>
      </div>
    </div>
  </Teleport>
</template>
