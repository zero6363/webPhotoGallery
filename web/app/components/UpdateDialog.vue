<script setup lang="ts">
import { useId } from 'vue'
import { trapTabKey } from '~/utils/focusTrap'

interface UpdateProgress {
  active: boolean
  stage: string
  downloaded: number
  total: number
  message: string
}

const props = withDefaults(
  defineProps<{
    open: boolean
    current: string
    latest: string
    releaseName?: string
    publishedAt?: string | null
    assetName?: string | null
    assetSize?: number | null
    applying?: boolean
    restarting?: boolean
    progress?: UpdateProgress | null
    error?: string
    successMessage?: string
  }>(),
  {
    releaseName: '',
    publishedAt: null,
    assetName: null,
    assetSize: null,
    applying: false,
    restarting: false,
    progress: null,
    error: '',
    successMessage: ''
  }
)

const emit = defineEmits<{ cancel: []; confirm: [] }>()
const titleId = useId()
const descriptionId = useId()
const cardRef = ref<HTMLElement | null>(null)
const cancelButton = ref<HTMLButtonElement | null>(null)
const primaryButton = ref<HTMLButtonElement | null>(null)
let opener: HTMLElement | null = null
let previousOverflow = ''

const phase = computed(() => {
  if (props.restarting) return 'restarting'
  if (props.applying) return 'applying'
  if (props.error) return 'error'
  return 'confirm'
})

const title = computed(() => {
  if (phase.value === 'restarting') return '更新已就绪'
  if (phase.value === 'applying') return '正在下载更新'
  if (phase.value === 'error') return '更新未完成'
  return '发现新版本'
})

const kicker = computed(() =>
  phase.value === 'confirm' ? 'NEW VERSION' : phase.value === 'error' ? 'UPDATE PAUSED' : 'UPDATE IN PROGRESS'
)

const icon = computed(() => {
  if (phase.value === 'restarting') return 'i-lucide-circle-check'
  if (phase.value === 'error') return 'i-lucide-triangle-alert'
  if (phase.value === 'applying') return 'i-lucide-loader-circle'
  return 'i-lucide-download'
})

const primaryLabel = computed(() => {
  if (phase.value === 'restarting') return '正在重启…'
  if (phase.value === 'applying') return percent.value == null ? '正在下载…' : `下载中 ${percent.value}%`
  if (phase.value === 'error') return '重试下载'
  return '下载并更新'
})

const secondaryLabel = computed(() => {
  if (phase.value === 'applying') return '后台下载'
  if (phase.value === 'error') return '关闭'
  return '稍后'
})

const showSecondary = computed(() => phase.value !== 'restarting')
const busy = computed(() => props.applying || props.restarting)

const percent = computed(() => {
  if (props.restarting) return 100
  const value = props.progress
  if (!value?.total) return null
  return Math.max(0, Math.min(100, Math.floor((value.downloaded / value.total) * 100)))
})

const progressMessage = computed(() => {
  if (props.restarting) return props.successMessage || '新版已下载并校验通过，客户端即将重启…'
  return props.progress?.message || '正在准备下载…'
})

const progressDetail = computed(() => {
  const value = props.progress
  if (!value?.total) return ''
  return `${formatSize(value.downloaded)} / ${formatSize(value.total)}`
})

function formatSize(bytes?: number | null) {
  if (!bytes || bytes <= 0) return '大小未知'
  return `${(bytes / 1024 / 1024).toFixed(1)} MB`
}

function publishedLabel() {
  return props.publishedAt ? props.publishedAt.slice(0, 10) : ''
}

function cancel() {
  if (props.restarting) return
  emit('cancel')
}

function confirm() {
  if (busy.value) return
  emit('confirm')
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
      ;(cancelButton.value || primaryButton.value)?.focus()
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
      <div v-if="open" class="confirm-root update-dialog-root" @click.self="cancel">
        <div
          ref="cardRef"
          class="confirm-card update-dialog"
          :class="`is-${phase}`"
          role="alertdialog"
          aria-modal="true"
          :aria-labelledby="titleId"
          :aria-describedby="descriptionId"
          tabindex="-1"
        >
          <div class="update-dialog-hero">
            <div class="confirm-icon update-dialog-icon" :class="{ 'is-danger': phase === 'error' }">
              <UIcon :name="icon" :class="{ 'animate-spin': applying }" />
            </div>
            <div class="update-dialog-heading">
              <span class="update-dialog-kicker">{{ kicker }}</span>
              <h2 :id="titleId">{{ title }}</h2>
              <p class="update-dialog-version">
                <span>当前 v{{ current }}</span>
                <UIcon name="i-lucide-arrow-right" />
                <strong>v{{ latest }}</strong>
              </p>
            </div>
          </div>

          <div class="update-dialog-body">
            <div class="update-dialog-meta">
              <div>
                <span>版本</span>
                <strong :title="releaseName || `v${latest}`">{{ releaseName || `v${latest}` }}</strong>
              </div>
              <div>
                <span>发布时间</span>
                <strong>{{ publishedLabel() || '未知' }}</strong>
              </div>
              <div class="is-wide">
                <span>安装包</span>
                <strong :title="assetName || '未找到'">{{ assetName || '未找到' }} · {{ formatSize(assetSize) }}</strong>
              </div>
            </div>

            <div v-if="phase === 'confirm'" class="update-dialog-note">
              <UIcon name="i-lucide-info" />
              <span>下载后校验并自动重启，旧版备份为 <code>相屿.exe.bak</code>；扫描、解压或导入旧数据时更新会被拒绝。</span>
            </div>

            <div v-if="phase === 'applying' || phase === 'restarting'" class="update-dialog-progress" aria-live="polite">
              <div class="update-dialog-progress-head">
                <span>{{ phase === 'restarting' ? '安装完成' : '下载进度' }}</span>
                <strong>{{ percent == null ? '准备中' : `${percent}%` }}</strong>
              </div>
              <div
                class="update-dialog-track"
                :class="{ 'is-indeterminate': percent == null && phase === 'applying' }"
                role="progressbar"
                :aria-valuemin="0"
                :aria-valuemax="100"
                :aria-valuenow="percent == null ? undefined : percent"
              >
                <span :style="{ width: percent == null ? undefined : `${percent}%` }"></span>
              </div>
              <div class="update-dialog-progress-meta">
                <span>{{ progressMessage }}</span>
                <span v-if="progressDetail" class="update-dialog-progress-detail">{{ progressDetail }}</span>
              </div>
            </div>

            <div v-if="phase === 'error'" class="update-dialog-error" :id="descriptionId">
              <UIcon name="i-lucide-triangle-alert" />
              <span>{{ error || '更新没有完成，请重试。' }}</span>
            </div>
            <p v-else class="update-dialog-hint" :id="descriptionId">
              {{ phase === 'applying' ? '请保持客户端运行；可以关闭此窗口，下载会在后台继续。' : phase === 'restarting' ? '客户端即将退出并重新启动，请稍候。' : '下载和重启需要手动确认，自动检查不会静默安装。' }}
            </p>
          </div>

          <div class="update-dialog-actions">
            <button
              v-if="showSecondary"
              ref="cancelButton"
              type="button"
              class="ghost-btn update-dialog-btn"
              @click="cancel"
            >
              {{ secondaryLabel }}
            </button>
            <button
              ref="primaryButton"
              type="button"
              class="confirm-primary update-dialog-btn update-dialog-primary"
              :disabled="busy"
              @click="confirm"
            >
              <UIcon v-if="busy" name="i-lucide-loader-circle" class="animate-spin" />
              <UIcon v-else-if="phase === 'error'" name="i-lucide-refresh-cw" />
              <UIcon v-else name="i-lucide-download" />
              {{ primaryLabel }}
            </button>
          </div>
        </div>
      </div>
    </Transition>
  </Teleport>
</template>
