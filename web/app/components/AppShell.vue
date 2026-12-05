<script setup lang="ts">
const route = useRoute()
const currentPath = computed(() => route.path.replace(/\/+$/, '') || '/')
const api = useApi()
const { required, logout } = useAuth()
const { status: scanStatus, openModal, ensure, generation } = useScan()
const colorMode = useColorMode()
const isDark = computed(() => colorMode.value !== 'light')

function toggleTheme() {
  colorMode.preference = isDark.value ? 'light' : 'dark'
}

const summary = useState('shell.summary', () => ({
  photos: 0,
  videos: 0,
  live: 0,
  archives: 0,
  favorites: 0,
  total: 0
}))
const mobileOpen = ref(false)

const showSidebar = computed(() => currentPath.value === '/' || currentPath.value === '/archives')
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
  await Promise.all([refreshSummary(), ensure()])
  window.addEventListener('focus', refreshSummary)
})
onBeforeUnmount(() => window.removeEventListener('focus', refreshSummary))
watch(generation, refreshSummary)
watch(
  () => route.path,
  () => {
    mobileOpen.value = false
    refreshSummary()
  }
)
</script>

<template>
  <div class="app-shell">
    <header class="topbar">
      <button class="icon-btn mobile-only" type="button" aria-label="打开目录" @click="mobileOpen = true">
        <UIcon name="i-lucide-menu" />
      </button>

      <NuxtLink to="/" class="brand" aria-label="光影库首页">
        <span class="brand-mark"><UIcon name="i-lucide-aperture" /></span>
        <span class="brand-text">
          <strong>光影库</strong>
          <small>LOCAL GALLERY</small>
        </span>
      </NuxtLink>

      <nav class="mode-switch" aria-label="图库类型">
        <NuxtLink to="/" class="mode-link" :class="{ 'is-active': currentPath === '/' }" aria-label="文件夹图库">
          <UIcon name="i-lucide-images" />
          <span class="mode-label">文件夹图库</span>
          <em>{{ summary.total }}</em>
        </NuxtLink>
        <NuxtLink
          to="/archives"
          class="mode-link"
          :class="{ 'is-active': currentPath === '/archives' }"
          aria-label="压缩包图库"
        >
          <UIcon name="i-lucide-archive" />
          <span class="mode-label">压缩包图库</span>
          <em>{{ summary.archives }}</em>
        </NuxtLink>
        <NuxtLink
          to="/favorites"
          class="mode-link"
          :class="{ 'is-active': currentPath === '/favorites' }"
          aria-label="收藏目录"
        >
          <UIcon name="i-lucide-heart" />
          <span class="mode-label">收藏目录</span>
          <em>{{ summary.favorites }}</em>
        </NuxtLink>
      </nav>

      <div class="top-actions">
        <UButton
          color="primary"
          variant="soft"
          size="sm"
          class="scan-btn"
          aria-label="扫描图库"
          @click="openModal"
        >
          <UIcon
            :name="scanStatus.running ? 'i-lucide-loader-circle' : 'i-lucide-scan-line'"
            :class="{ 'animate-spin': scanStatus.running }"
          />
          <span class="scan-label">{{ scanStatus.running ? '扫描中' : '扫描' }}</span>
        </UButton>

        <UTooltip :text="isDark ? '切换到浅色主题' : '切换到深色主题'">
          <button class="icon-btn" type="button" :aria-label="isDark ? '切换到浅色主题' : '切换到深色主题'" @click="toggleTheme">
            <UIcon :name="isDark ? 'i-lucide-sun' : 'i-lucide-moon'" />
          </button>
        </UTooltip>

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
      </div>
    </header>

    <div class="app-body">
      <aside v-if="showSidebar" class="sidebar desktop-only">
        <TreeSidebar :library="library" />
      </aside>

      <main class="main-panel">
        <slot />
      </main>
    </div>

    <Teleport to="body">
      <Transition name="drawer">
        <div v-if="mobileOpen" class="drawer-root">
          <div class="drawer-backdrop" @click="mobileOpen = false" />
          <aside class="drawer-panel">
            <div class="drawer-head">
              <span>图库目录</span>
              <button class="icon-btn" type="button" aria-label="关闭" @click="mobileOpen = false">
                <UIcon name="i-lucide-x" />
              </button>
            </div>
            <TreeSidebar :library="library" />
          </aside>
        </div>
      </Transition>
    </Teleport>

    <ScanModal />
  </div>
</template>
