<script setup lang="ts">
function breakPath(path?: string) {
  return (path || '').replace(/([\\/])/g, '$1\u200B')
}

import { trapTabKey } from '~/utils/focusTrap'

interface DirEntry {
  name: string
  path: string
}

interface DirListing {
  path: string
  parent: string | null
  roots: DirEntry[]
  dirs: DirEntry[]
}

const props = withDefaults(
  defineProps<{
    open: boolean
    initialPath?: string
    title?: string
    hint?: string
  }>(),
  {
    initialPath: '',
    title: '选择文件夹',
    hint: '只能选择已存在的文件夹'
  }
)

const emit = defineEmits<{ close: []; select: [path: string] }>()
const api = useApi()
const listing = ref<DirListing | null>(null)
const loading = ref(false)
const error = ref('')
const closeButton = ref<HTMLButtonElement | null>(null)
const cardRef = ref<HTMLElement | null>(null)
const showHidden = ref(false)
const dirQuery = ref('')
let opener: HTMLElement | null = null

const visibleDirs = computed(() => {
  const query = dirQuery.value.trim().toLowerCase()
  return (listing.value?.dirs || []).filter((dir) => {
    if (!showHidden.value && dir.name.startsWith('.')) return false
    return !query || dir.name.toLowerCase().includes(query)
  })
})

function isDrive(path: string) {
  return /^[a-zA-Z]:[\\/]?$/.test(path.trim())
}

async function load(path = '') {
  loading.value = true
  error.value = ''
  try {
    listing.value = await api<DirListing>('/api/fs/list', {
      query: path ? { path } : {}
    })
  } catch (e: any) {
    error.value = e?.data?.message || e?.message || '无法读取这个目录'
  } finally {
    loading.value = false
  }
}

function go(path: string) {
  if (!path) return
  dirQuery.value = ''
  load(path)
}

function selectCurrent() {
  const current = listing.value
  if (!current || loading.value) return
  emit('select', current.path)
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
      showHidden.value = false
      dirQuery.value = ''
      await nextTick()
      closeButton.value?.focus()
      await load(props.initialPath)
    } else {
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
      <div v-if="open" class="picker-root" @click.self="emit('close')">
        <div
          ref="cardRef"
          class="picker-card"
          role="dialog"
          aria-modal="true"
          :aria-label="title"
          tabindex="-1"
        >
          <header class="picker-head">
            <div>
              <p class="page-eyebrow"><UIcon name="i-lucide-folder-open" /> 本机目录</p>
              <h2>{{ title }}</h2>
            </div>
            <button ref="closeButton" type="button" class="icon-btn" aria-label="关闭目录选择" @click="emit('close')">
              <UIcon name="i-lucide-x" />
            </button>
          </header>

          <div class="picker-path">
            <button type="button" class="picker-up" :disabled="!listing?.parent" aria-label="上一级目录" @click="go(listing?.parent || '')">
              <UIcon name="i-lucide-arrow-up" />
            </button>
            <span :title="listing?.path || ''">{{ breakPath(listing?.path) || '正在读取…' }}</span>
          </div>

          <div v-if="listing?.roots?.length" class="picker-roots">
            <button
              v-for="root in listing.roots"
              :key="root.path"
              type="button"
              class="picker-root-chip"
              :class="{ 'is-home': !isDrive(root.path) }"
              :title="root.path"
              @click="go(root.path)"
            >
              <UIcon :name="isDrive(root.path) ? 'i-lucide-hard-drive' : 'i-lucide-user'" />
              <span>{{ isDrive(root.path) ? root.name : '用户目录' }}</span>
            </button>
          </div>

          <label class="picker-search">
            <UIcon name="i-lucide-search" />
            <input v-model="dirQuery" type="search" placeholder="筛选当前目录" aria-label="筛选当前目录" />
          </label>

          <div class="picker-list">
            <div v-if="loading" class="picker-status">
              <UIcon name="i-lucide-loader-circle" class="animate-spin" /> 正在读取目录…
            </div>
            <div v-else-if="error" class="picker-status is-error">
              <UIcon name="i-lucide-circle-alert" /> {{ error }}
            </div>
            <button
              v-for="dir in visibleDirs"
              :key="dir.path"
              type="button"
              class="picker-item"
              @click="go(dir.path)"
            >
              <UIcon name="i-lucide-folder" />
              <span class="picker-name" :title="dir.name">{{ dir.name }}</span>
              <UIcon name="i-lucide-chevron-right" class="picker-arrow" />
            </button>
            <p v-if="!loading && !error && !visibleDirs.length" class="picker-status">
              {{ dirQuery ? '没有匹配的文件夹' : listing?.dirs?.length ? '没有可显示的文件夹（已隐藏以 . 开头的目录）' : '这个目录下没有子文件夹' }}
            </p>
          </div>

          <footer class="picker-foot">
            <span class="picker-hint">{{ hint }}</span>
            <div class="picker-hidden-toggle" @click="showHidden = !showHidden">
              <ToggleSwitch v-model="showHidden" label="显示隐藏目录" @click.stop />
              <span>显示隐藏目录</span>
            </div>
            <div class="picker-actions">
              <button type="button" class="ghost-btn" @click="emit('close')">取消</button>
              <button type="button" class="confirm-primary" :disabled="loading || !listing" @click="selectCurrent">
                选择此目录
              </button>
            </div>
          </footer>
        </div>
      </div>
    </Transition>
  </Teleport>
</template>
