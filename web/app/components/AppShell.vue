<script setup lang="ts">
import { trapTabKey } from '~/utils/focusTrap'

const route = useRoute()
const currentPath = computed(() => route.path.replace(/\/+$/, '') || '/')
const api = useApi()
const { required, logout } = useAuth()
const { summary: scanSummary, openModal, ensureSummary, generation } = useScan()

const scanBusy = computed(
  () =>
    scanSummary.value.running ||
    scanSummary.value.queued > 0 ||
    scanSummary.value.phase === 'queued'
)
const scanLabel = computed(() => {
  if (scanSummary.value.phase === 'cancelling') return '终止中'
  if (scanSummary.value.running) {
    if (scanSummary.value.total > 0) {
      const percent = Math.min(
        100,
        Math.round((scanSummary.value.done / scanSummary.value.total) * 100)
      )
      return `扫描 ${percent}%`
    }
    return '扫描中'
  }
  if (scanSummary.value.queued > 0) return `排队 ${scanSummary.value.queued}`
  if (scanSummary.value.phase === 'queued') return '准备扫描'
  if (scanSummary.value.phase === 'cancelled') return '已终止'
  return '扫描'
})

const summary = useState('shell.summary', () => ({
  photos: 0,
  videos: 0,
  live: 0,
  archives: 0,
  favorites: 0,
  total: 0
}))
const mobileOpen = ref(false)
const drawerRef = ref<HTMLElement | null>(null)
const drawerCloseRef = ref<HTMLButtonElement | null>(null)
let drawerReturnFocus: HTMLElement | null = null

function closeMobileDrawer() {
  mobileOpen.value = false
}

function onDrawerKeydown(event: KeyboardEvent) {
  if (event.key === 'Escape') {
    event.preventDefault()
    closeMobileDrawer()
    return
  }
  trapTabKey(event, drawerRef.value)
}

watch(mobileOpen, async (open) => {
  if (!import.meta.client) return
  if (open) {
    drawerReturnFocus = document.activeElement as HTMLElement | null
    document.body.style.overflow = 'hidden'
    await nextTick()
    drawerCloseRef.value?.focus()
    return
  }
  document.body.style.overflow = ''
  const target = drawerReturnFocus
  drawerReturnFocus = null
  if (target && document.contains(target)) target.focus()
})

const showSidebar = computed(() => currentPath.value === '/' || currentPath.value === '/archives')
const showBackToTop = computed(
  () =>
    currentPath.value === '/' ||
    currentPath.value === '/archives' ||
    currentPath.value === '/favorites' ||
    currentPath.value.startsWith('/archives/')
)
const library = computed<'photos' | 'archives'>(() =>
  currentPath.value.startsWith('/archives') ? 'archives' : 'photos'
)

async function refreshSummary() {
  try {
    summary.value = await api('/api/summary')
  } catch {
    // 后端未就绪时保持旧值
  }
}

onMounted(async () => {
  await Promise.all([refreshSummary(), ensureSummary()])
  window.addEventListener('focus', refreshSummary)
})
onBeforeUnmount(() => {
  window.removeEventListener('focus', refreshSummary)
  if (import.meta.client) document.body.style.overflow = ''
})
watch(generation, refreshSummary)
watch(
  () => route.path,
  () => {
    mobileOpen.value = false
    refreshSummary()
  }
)
const { clientConfig } = useGallery()
const gridStyle = computed(() => ({
  '--grid-gap': `${clientConfig.value.grid_gap ?? 8}px`,
  '--grid-radius': `${clientConfig.value.grid_radius ?? 3}px`
}))

</script>

<template>
  <div class="app-shell" :style="gridStyle">
    <a class="skip-link" href="#main-content">跳到主要内容</a>

    <header class="topbar">
      <button
        class="icon-btn mobile-only"
        type="button"
        aria-label="打开目录"
        aria-haspopup="dialog"
        aria-controls="mobile-directory-drawer"
        :aria-expanded="mobileOpen"
        @click="mobileOpen = true"
      >
        <UIcon name="i-lucide-menu" />
      </button>

      <NuxtLink to="/" class="brand">
        <span class="brand-mark" aria-hidden="true">
          <svg viewBox="0 0 32 32" fill="none">
            <circle cx="16" cy="7.4" r="1.7" fill="currentColor" />
            <path d="M5.8 22.3c3.3-1.5 6.7-2.2 10.2-2.2s6.9.7 10.2 2.2" stroke="currentColor" stroke-width="1.9" stroke-linecap="round" />
            <path d="M8.9 18.1c1.3-3.6 3.9-6.4 7.1-6.4s5.8 2.8 7.1 6.4" stroke="currentColor" stroke-width="1.9" stroke-linecap="round" />
            <path d="M10.8 25.1c1.7-.6 3.4-.9 5.2-.9s3.5.3 5.2.9" stroke="currentColor" stroke-width="1.5" stroke-linecap="round" opacity=".72" />
          </svg>
        </span>
        <span class="brand-text">
          <strong>相屿</strong>
          <small>LOCAL GALLERY</small>
        </span>
      </NuxtLink>

      <nav class="mode-switch" aria-label="图库类型">
        <NuxtLink
          to="/"
          class="mode-link"
          :class="{ 'is-active': currentPath === '/' }"
          :aria-current="currentPath === '/' ? 'page' : undefined"
          :aria-label="`文件夹图库，${summary.total} 项`"
          :title="`文件夹图库，${summary.total} 项`"
        >
          <UIcon name="i-lucide-images" />
          <span class="mode-label">文件夹图库</span>
          <em>{{ summary.total }}</em>
        </NuxtLink>
        <NuxtLink
          to="/archives"
          class="mode-link"
          :class="{ 'is-active': currentPath === '/archives' }"
          :aria-current="currentPath === '/archives' ? 'page' : undefined"
          :aria-label="`压缩包图库，${summary.archives} 个`"
          :title="`压缩包图库，${summary.archives} 个`"
        >
          <UIcon name="i-lucide-archive" />
          <span class="mode-label">压缩包图库</span>
          <em>{{ summary.archives }}</em>
        </NuxtLink>
        <NuxtLink
          to="/favorites"
          class="mode-link"
          :class="{ 'is-active': currentPath === '/favorites' }"
          :aria-current="currentPath === '/favorites' ? 'page' : undefined"
          :aria-label="`收藏目录，${summary.favorites} 项`"
          :title="`收藏目录，${summary.favorites} 项`"
        >
          <UIcon name="i-lucide-heart" />
          <span class="mode-label">收藏目录</span>
          <em>{{ summary.favorites }}</em>
        </NuxtLink>
      </nav>

      <div class="top-actions">
        <ThemeSwitch />

        <UTooltip text="设置">
          <NuxtLink to="/settings" class="icon-btn" aria-label="设置">
            <UIcon name="i-lucide-settings" />
          </NuxtLink>
        </UTooltip>

        <UTooltip v-if="required" text="退出登录">
          <button class="icon-btn" type="button" aria-label="退出登录" @click="logout">
            <UIcon name="i-lucide-log-out" />
          </button>
        </UTooltip>

        <UButton
          color="primary"
          variant="soft"
          size="sm"
          class="scan-btn"
          aria-label="扫描图库并查看进度"
          :title="scanSummary.running ? `扫描范围：${scanSummary.scope || '整个图库'}` : '扫描图库并查看进度'"
          :aria-busy="scanBusy"
          @click="openModal"
        >
          <UIcon
            :name="scanSummary.running ? 'i-lucide-loader-circle' : scanSummary.queued > 0 ? 'i-lucide-list-clock' : 'i-lucide-scan-line'"
            :class="{ 'animate-spin': scanSummary.running }"
          />
          <span class="scan-label" aria-live="polite">{{ scanLabel }}</span>
        </UButton>
      </div>
    </header>

    <div class="app-body">
      <aside v-if="showSidebar" class="sidebar desktop-only">
        <TreeSidebar :library="library" />
      </aside>

      <main id="main-content" class="main-panel" tabindex="-1">
        <slot />
      </main>
    </div>

    <BackToTop v-if="showBackToTop" />

    <Teleport to="body">
      <Transition name="drawer">
        <div v-if="mobileOpen" class="drawer-root">
          <div class="drawer-backdrop" @click="closeMobileDrawer" />
          <aside
            id="mobile-directory-drawer"
            ref="drawerRef"
            class="drawer-panel"
            role="dialog"
            aria-modal="true"
            aria-label="图库目录"
            @keydown="onDrawerKeydown"
          >
            <div class="drawer-head">
              <span>图库目录</span>
              <button ref="drawerCloseRef" class="icon-btn" type="button" aria-label="关闭" @click="closeMobileDrawer">
                <UIcon name="i-lucide-x" />
              </button>
            </div>
            <TreeSidebar :library="library" @navigate="closeMobileDrawer" />
            <div class="drawer-foot">
              <NuxtLink to="/settings" class="drawer-action" @click="closeMobileDrawer">
                <UIcon name="i-lucide-settings" />
                设置
              </NuxtLink>
              <button v-if="required" type="button" class="drawer-action is-danger" @click="logout">
                <UIcon name="i-lucide-log-out" />
                退出登录
              </button>
            </div>
          </aside>
        </div>
      </Transition>
    </Teleport>

    <nav class="mobile-tabbar" aria-label="移动端图库导航">
      <NuxtLink to="/" class="mobile-tab" :class="{ 'is-active': currentPath === '/' }" :aria-current="currentPath === '/' ? 'page' : undefined">
        <UIcon name="i-lucide-images" />
        <span>文件夹</span>
      </NuxtLink>
      <NuxtLink to="/archives" class="mobile-tab" :class="{ 'is-active': currentPath.startsWith('/archives') }" :aria-current="currentPath.startsWith('/archives') ? 'page' : undefined">
        <UIcon name="i-lucide-archive" />
        <span>压缩包</span>
      </NuxtLink>
      <NuxtLink to="/favorites" class="mobile-tab" :class="{ 'is-active': currentPath === '/favorites' }" :aria-current="currentPath === '/favorites' ? 'page' : undefined">
        <UIcon name="i-lucide-heart" />
        <span>收藏</span>
      </NuxtLink>
    </nav>

    <ScanModal />
  </div>
</template>
