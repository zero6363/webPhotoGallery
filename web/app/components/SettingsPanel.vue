<script setup lang="ts">
const props = withDefaults(defineProps<{ mode?: 'web' | 'desktop' }>(), { mode: 'web' })
const isDesktopMode = computed(() => props.mode === 'desktop')
const openingGallery = ref(false)

interface Settings {
  host: string
  port: number
  scan_roots: string[]
  scan_photos: boolean
  scan_archives: boolean
  page_size: number
  thumb_size: number
  preview_size: number
  thumb_quality: number
  thumb_cache_dir: string
  zip_cache_dir: string
  trash_dir: string
  favorite_dir: string
  ffmpeg_path: string
  ffmpeg_version: string | null
  has_ffmpeg: boolean
  password_required: boolean
  autostart: boolean
  close_to_tray: boolean
  start_minimized: boolean
  version: string
}

interface FfmpegResult {
  ok: boolean
  message: string
  path: string
  version: string | null
}

const api = useApi()
const settings = ref<Settings | null>(null)
const loading = ref(true)
const saving = ref(false)
const message = ref('')
const error = ref('')
const newRoot = ref('')
const newPassword = ref('')
const passwordEnabled = ref(false)
const clearPassword = ref(false)
const testing = ref(false)
const ffmpegResult = ref<FfmpegResult | null>(null)
const cache = ref({ thumb_bytes: 0, thumb_mb: 0 })
const clearing = ref(false)

async function openGallery() {
  openingGallery.value = true
  try {
    await api('/api/app/open-browser', { method: 'POST' })
  } catch {
    error.value = '无法打开浏览器，请从托盘菜单选择「打开图库」。'
  } finally {
    openingGallery.value = false
  }
}

const form = reactive({
  host: '0.0.0.0',
  port: 55000,
  scan_roots: [] as string[],
  scan_photos: true,
  scan_archives: true,
  page_size: 60,
  thumb_size: 1024,
  preview_size: 1600,
  thumb_quality: 85,
  thumb_cache_dir: 'cache/thumbs',
  zip_cache_dir: 'cache/archives',
  trash_dir: 'trash',
  favorite_dir: '收藏',
  ffmpeg_path: '',
  autostart: false,
  close_to_tray: true,
  start_minimized: false
})

async function load() {
  loading.value = true
  error.value = ''
  try {
    const data = await api<Settings>('/api/settings')
    settings.value = data
    Object.assign(form, {
      host: data.host,
      port: data.port,
      scan_roots: [...data.scan_roots],
      scan_photos: data.scan_photos,
      scan_archives: data.scan_archives,
      page_size: data.page_size,
      thumb_size: data.thumb_size,
      preview_size: data.preview_size,
      thumb_quality: data.thumb_quality,
      thumb_cache_dir: data.thumb_cache_dir,
      zip_cache_dir: data.zip_cache_dir,
      trash_dir: data.trash_dir,
      favorite_dir: data.favorite_dir,
      ffmpeg_path: data.ffmpeg_path,
      autostart: data.autostart,
      close_to_tray: data.close_to_tray,
      start_minimized: data.start_minimized
    })
    passwordEnabled.value = data.password_required
    newPassword.value = ''
    clearPassword.value = false
    ffmpegResult.value = null
  } catch {
    error.value = '无法读取设置，请确认本地服务正在运行。'
  } finally {
    loading.value = false
  }
}

async function loadCache() {
  try {
    cache.value = await api('/api/cache')
  } catch {
    // 缓存信息不是关键路径
  }
}

function addRoot() {
  const path = newRoot.value.trim()
  if (!path) return
  if (!form.scan_roots.some((r) => r.toLowerCase() === path.toLowerCase())) {
    form.scan_roots.push(path)
  }
  newRoot.value = ''
}

function removeRoot(index: number) {
  form.scan_roots.splice(index, 1)
}

watch(passwordEnabled, (value) => {
  clearPassword.value = !value
  if (!value) newPassword.value = ''
})

async function testFfmpeg(path = form.ffmpeg_path) {
  testing.value = true
  ffmpegResult.value = null
  try {
    const result = await api<FfmpegResult>('/api/ffmpeg/test', {
      method: 'POST',
      body: { path }
    })
    ffmpegResult.value = result
    if (result.ok && result.path) form.ffmpeg_path = result.path
  } catch {
    ffmpegResult.value = { ok: false, message: '检测请求失败，请稍后重试', path: '', version: null }
  } finally {
    testing.value = false
  }
}

async function autoDetect() {
  form.ffmpeg_path = ''
  await testFfmpeg('')
}

async function save() {
  message.value = ''
  error.value = ''
  if (!form.host.trim()) {
    error.value = '监听地址不能为空'
    return
  }
  const port = Number(form.port)
  if (!Number.isInteger(port) || port < 1 || port > 65535) {
    error.value = '端口需要在 1–65535 之间'
    return
  }
  if (passwordEnabled.value && !settings.value?.password_required && !newPassword.value) {
    error.value = '开启访问密码时需要设置密码'
    return
  }

  const payload: Record<string, unknown> = {
    host: form.host.trim(),
    port,
    scan_roots: form.scan_roots,
    scan_photos: form.scan_photos,
    scan_archives: form.scan_archives,
    page_size: Number(form.page_size),
    thumb_size: Number(form.thumb_size),
    preview_size: Number(form.preview_size),
    thumb_quality: Number(form.thumb_quality),
    thumb_cache_dir: form.thumb_cache_dir.trim(),
    zip_cache_dir: form.zip_cache_dir.trim(),
    trash_dir: form.trash_dir.trim(),
    favorite_dir: form.favorite_dir.trim(),
    ffmpeg_path: form.ffmpeg_path.trim(),
    autostart: form.autostart,
    close_to_tray: form.close_to_tray,
    start_minimized: form.start_minimized
  }

  if (!passwordEnabled.value) payload.password = ''
  else if (newPassword.value) payload.password = newPassword.value
  else if (clearPassword.value) payload.password = ''

  saving.value = true
  try {
    const result = await api<{
      ok: boolean
      restart_required: boolean
      password_changed: boolean
      settings: Settings
    }>('/api/settings', { method: 'PUT', body: payload })

    settings.value = result.settings
    Object.assign(form, {
      host: result.settings.host,
      port: result.settings.port,
      scan_roots: [...result.settings.scan_roots],
      scan_photos: result.settings.scan_photos,
      scan_archives: result.settings.scan_archives,
      page_size: result.settings.page_size,
      thumb_size: result.settings.thumb_size,
      preview_size: result.settings.preview_size,
      thumb_quality: result.settings.thumb_quality,
      thumb_cache_dir: result.settings.thumb_cache_dir,
      zip_cache_dir: result.settings.zip_cache_dir,
      trash_dir: result.settings.trash_dir,
      favorite_dir: result.settings.favorite_dir,
      ffmpeg_path: result.settings.ffmpeg_path,
      autostart: result.settings.autostart,
      close_to_tray: result.settings.close_to_tray,
      start_minimized: result.settings.start_minimized
    })
    passwordEnabled.value = result.settings.password_required
    newPassword.value = ''
    clearPassword.value = false
    message.value = result.restart_required
      ? '设置已保存。监听地址或端口发生变化，重启应用后生效。'
      : '设置已保存。'
    await Promise.all([loadCache(), useScan().refresh()])
  } catch (e: any) {
    error.value = e?.data?.message || e?.message || '保存失败'
  } finally {
    saving.value = false
  }
}

async function clearCache() {
  if (!window.confirm('确定清空缩略图缓存吗？下次浏览会重新生成，不会影响原文件。')) return
  clearing.value = true
  try {
    await api('/api/cache/clear', { method: 'POST' })
    await loadCache()
    message.value = '缩略图缓存已清空'
  } finally {
    clearing.value = false
  }
}

onMounted(async () => {
  await Promise.all([load(), loadCache()])
})
</script>

<template>
  <div class="page settings-page">
    <header class="page-head">
      <div class="page-heading">
        <p class="page-eyebrow"><UIcon name="i-lucide-settings-2" /> {{ isDesktopMode ? '客户端' : '设置' }}</p>
        <h1 class="page-title">{{ isDesktopMode ? '客户端设置' : '应用设置' }}</h1>
        <p class="page-sub">
          {{ isDesktopMode ? '扫描目录、视频工具、访问方式与桌面行为；图库在浏览器中打开' : '扫描目录、视频工具和网络访问' }}
        </p>
      </div>
      <div class="page-head-actions">
        <span v-if="settings" class="version-tag">v{{ settings.version }}</span>
        <button v-if="isDesktopMode" type="button" class="ghost-btn" :disabled="openingGallery" @click="openGallery">
          <UIcon :name="openingGallery ? 'i-lucide-loader-circle' : 'i-lucide-external-link'" :class="{ 'animate-spin': openingGallery }" />
          打开图库
        </button>
        <UButton color="primary" :loading="saving" @click="save">保存设置</UButton>
      </div>
    </header>

    <div v-if="isDesktopMode" class="client-note">
      <UIcon name="i-lucide-panel-top" />
      <span>这里是桌面客户端；图库页面不会在客户端内渲染，点「打开图库」会调用系统浏览器。</span>
    </div>

    <div v-if="message" class="notice-success">
      <UIcon name="i-lucide-circle-check" />
      <span>{{ message }}</span>
    </div>
    <div v-if="error" class="notice-error">
      <UIcon name="i-lucide-triangle-alert" />
      <span>{{ error }}</span>
    </div>

    <div v-if="loading" class="settings-loading">
      <UIcon name="i-lucide-loader-circle" class="animate-spin" />
      <span>正在读取设置…</span>
    </div>

    <template v-else>
      <section class="settings-section">
        <div class="settings-section-head">
          <h2>图库与扫描</h2>
          <p>一次扫描会同时发现目录里的媒体文件和压缩包，扫描根目录可以添加多个。</p>
        </div>
        <div class="settings-card">
          <div class="settings-row is-stack">
            <div class="settings-label">
              <strong>扫描目录</strong>
              <span>服务器本机的绝对路径，扫描时递归读取子目录。</span>
            </div>
            <div class="path-list">
              <div v-for="(root, index) in form.scan_roots" :key="root" class="path-item">
                <UIcon name="i-lucide-folder" />
                <span :title="root">{{ root }}</span>
                <button type="button" class="path-remove" aria-label="移除目录" @click="removeRoot(index)">
                  <UIcon name="i-lucide-x" />
                </button>
              </div>
              <p v-if="!form.scan_roots.length" class="path-empty">还没有扫描目录，添加一个目录后才能扫描。</p>
            </div>
            <div class="path-add">
              <input
                v-model="newRoot"
                type="text"
                class="field-input"
                placeholder="例如 D:\Pictures 或 \\NAS\Photos"
                @keyup.enter="addRoot"
              />
              <button type="button" class="ghost-btn" @click="addRoot">
                <UIcon name="i-lucide-plus" /> 添加
              </button>
            </div>
          </div>

          <div class="settings-row">
            <div class="settings-label">
              <strong>扫描内容</strong>
              <span>可以只保留照片索引或只保留压缩包索引。</span>
            </div>
            <div class="settings-switches">
              <label class="switch-row">
                <span>文件夹图片与视频</span>
                <ToggleSwitch v-model="form.scan_photos" label="扫描文件夹媒体" />
              </label>
              <label class="switch-row">
                <span>压缩包（zip / cbz）</span>
                <ToggleSwitch v-model="form.scan_archives" label="扫描压缩包" />
              </label>
            </div>
          </div>
        </div>
      </section>

      <section class="settings-section">
        <div class="settings-section-head">
          <h2>显示与性能</h2>
          <p>缩略图尺寸影响加载速度和缓存占用，修改后新生成的缩略图会使用新尺寸。</p>
        </div>
        <div class="settings-card">
          <div class="settings-grid">
            <label class="field">
              <span>每页数量</span>
              <input v-model.number="form.page_size" type="number" min="10" max="500" class="field-input" />
              <small>一次请求返回的媒体数量，10–500。</small>
            </label>
            <label class="field">
              <span>网格缩略图宽度</span>
              <input v-model.number="form.thumb_size" type="number" min="240" max="2048" class="field-input" />
              <small>瀑布流使用，240–2048 像素。</small>
            </label>
            <label class="field">
              <span>大图预览宽度</span>
              <input v-model.number="form.preview_size" type="number" min="640" max="4096" class="field-input" />
              <small>灯箱预览使用，640–4096 像素。</small>
            </label>
            <label class="field">
              <span>JPEG 质量</span>
              <div class="range-row">
                <input v-model.number="form.thumb_quality" type="range" min="50" max="95" />
                <b>{{ form.thumb_quality }}</b>
              </div>
              <small>50–95，越高越清晰、文件越大。</small>
            </label>
          </div>
        </div>
      </section>

      <section class="settings-section">
        <div class="settings-section-head">
          <h2>视频与 ffmpeg</h2>
          <p>视频缩略图依赖 ffmpeg。可以自动检测系统 PATH，也可以指定 ffmpeg.exe 的位置。</p>
        </div>
        <div class="settings-card">
          <div class="ffmpeg-status" :class="{ 'is-ok': settings?.has_ffmpeg }">
            <span class="ffmpeg-dot" />
            <div>
              <strong>{{ settings?.has_ffmpeg ? '已检测到 ffmpeg' : '未检测到 ffmpeg' }}</strong>
              <small>
                {{ settings?.ffmpeg_version || '图片浏览不受影响；视频缩略图和时长信息不可用' }}
              </small>
            </div>
          </div>

          <div class="settings-row is-stack">
            <div class="settings-label">
              <strong>ffmpeg 路径</strong>
              <span>留空表示自动从 PATH 或常见安装位置查找。</span>
            </div>
            <div class="path-add">
              <input
                v-model="form.ffmpeg_path"
                type="text"
                class="field-input"
                placeholder="例如 C:\ffmpeg\bin\ffmpeg.exe"
              />
              <button type="button" class="ghost-btn" :disabled="testing" @click="testFfmpeg()">
                <UIcon :name="testing ? 'i-lucide-loader-circle' : 'i-lucide-stethoscope'" :class="{ 'animate-spin': testing }" />
                测试
              </button>
              <button type="button" class="ghost-btn" :disabled="testing" @click="autoDetect">
                <UIcon name="i-lucide-wand-sparkles" /> 自动检测
              </button>
            </div>
            <p v-if="ffmpegResult" class="ffmpeg-result" :class="{ 'is-ok': ffmpegResult.ok }">
              <UIcon :name="ffmpegResult.ok ? 'i-lucide-circle-check' : 'i-lucide-circle-x'" />
              {{ ffmpegResult.message }}
            </p>
          </div>
        </div>
      </section>

      <section class="settings-section">
        <div class="settings-section-head">
          <h2>访问与网络</h2>
          <p>修改监听地址或端口需要重启应用。设置为 0.0.0.0 可以让同一局域网内的手机访问。</p>
        </div>
        <div class="settings-card">
          <div class="settings-grid">
            <label class="field">
              <span>监听地址</span>
              <input v-model="form.host" type="text" class="field-input" placeholder="0.0.0.0" />
              <small>本机访问可用 127.0.0.1，局域网访问用 0.0.0.0。</small>
            </label>
            <label class="field">
              <span>端口</span>
              <input v-model.number="form.port" type="number" min="1" max="65535" class="field-input" />
              <small>默认 55000，修改后重启生效。</small>
            </label>
          </div>

          <div class="settings-row">
            <div class="settings-label">
              <strong>访问密码</strong>
              <span>{{ settings?.password_required ? '浏览器访问需要密码，客户端设置不需要' : '浏览器当前无需密码即可访问' }}</span>
            </div>
            <ToggleSwitch v-model="passwordEnabled" label="启用访问密码" />
          </div>

          <div v-if="passwordEnabled" class="settings-row is-stack">
            <label class="field">
              <span>{{ settings?.password_required ? '设置新密码' : '设置密码' }}</span>
              <input
                v-model="newPassword"
                type="password"
                class="field-input"
                :placeholder="settings?.password_required ? '留空则保持当前密码' : '输入访问密码'"
                autocomplete="new-password"
              />
              <small>密码只保护浏览器访问；本机客户端设置窗始终可以直接打开，修改后已登录的浏览器需要重新登录。</small>
            </label>
          </div>
          <p v-if="form.host === '0.0.0.0' && !passwordEnabled && !settings?.password_required" class="settings-warning">
            <UIcon name="i-lucide-triangle-alert" /> 当前监听所有网卡且没有访问密码，同一局域网内的设备可以直接打开图库。
          </p>
          <p v-if="!passwordEnabled && settings?.password_required" class="settings-warning">
            <UIcon name="i-lucide-unlock" /> 保存后会清除密码，局域网内任何人都可以访问。
          </p>
        </div>
      </section>

      <section v-if="isDesktopMode" class="settings-section">
        <div class="settings-section-head">
          <h2>桌面体验</h2>
          <p>以下选项由桌面壳接管；Web 模式下只保存配置，不会修改系统启动项。</p>
        </div>
        <div class="settings-card">
          <div class="settings-row">
            <div class="settings-label">
              <strong>开机自动启动</strong>
              <span>登录 Windows 后在后台启动图库服务。</span>
            </div>
            <div class="settings-inline">
              <span class="desktop-badge">桌面版</span>
              <ToggleSwitch v-model="form.autostart" label="开机自启动" />
            </div>
          </div>
          <div class="settings-row">
            <div class="settings-label">
              <strong>关闭窗口时最小化到托盘</strong>
              <span>点关闭按钮不退出，服务和扫描继续运行。</span>
            </div>
            <div class="settings-inline">
              <span class="desktop-badge">桌面版</span>
              <ToggleSwitch v-model="form.close_to_tray" label="关闭到托盘" />
            </div>
          </div>
          <div class="settings-row">
            <div class="settings-label">
              <strong>启动时最小化</strong>
              <span>开机自启时不弹出窗口，只显示托盘图标。</span>
            </div>
            <div class="settings-inline">
              <span class="desktop-badge">桌面版</span>
              <ToggleSwitch v-model="form.start_minimized" label="启动时最小化" />
            </div>
          </div>
        </div>
      </section>

      <section class="settings-section">
        <div class="settings-section-head">
          <h2>存储与缓存</h2>
          <p>缩略图、压缩包缓存以及收藏、删除目录都可以自定义；相对路径按数据目录解析。</p>
        </div>
        <div class="settings-card">
          <div class="settings-grid">
            <label class="field">
              <span>图片缩略图缓存</span>
              <input v-model="form.thumb_cache_dir" type="text" class="field-input" placeholder="cache/thumbs" />
              <small>瀑布流和大图预览缓存；可填相对或绝对路径。</small>
            </label>
            <label class="field">
              <span>压缩包缓存</span>
              <input v-model="form.zip_cache_dir" type="text" class="field-input" placeholder="cache/archives" />
              <small>压缩包封面和内页缩略图缓存。</small>
            </label>
            <label class="field">
              <span>收藏目录</span>
              <input v-model="form.favorite_dir" type="text" class="field-input" placeholder="收藏" />
              <small>收藏图片时复制一份到这里，原图保留在图库。</small>
            </label>
            <label class="field">
              <span>删除目录</span>
              <input v-model="form.trash_dir" type="text" class="field-input" placeholder="trash" />
              <small>删除图片时移动到这里的回收目录。</small>
            </label>
          </div>
          <div class="settings-row">
            <div class="settings-label">
              <strong>缓存占用</strong>
              <span>当前占用 {{ cache.thumb_mb }} MB（缩略图 + 压缩包）</span>
            </div>
            <button type="button" class="ghost-btn is-danger" :disabled="clearing" @click="clearCache">
              <UIcon :name="clearing ? 'i-lucide-loader-circle' : 'i-lucide-trash-2'" :class="{ 'animate-spin': clearing }" />
              清空缓存
            </button>
          </div>
        </div>
      </section>

      <section class="settings-section">
        <div class="settings-section-head">
          <h2>关于</h2>
          <p>本地优先的相册与压缩包图库，所有索引和缩略图都留在本机。</p>
        </div>
        <div class="settings-card about-card">
          <div>
            <strong>光影库</strong>
            <span>版本 {{ settings?.version }} · Rust + Nuxt UI</span>
          </div>
          <div class="about-links">
            <NuxtLink v-if="!isDesktopMode" to="/" class="ghost-btn"><UIcon name="i-lucide-images" /> 文件夹图库</NuxtLink>
            <NuxtLink v-if="!isDesktopMode" to="/archives" class="ghost-btn"><UIcon name="i-lucide-archive" /> 压缩包图库</NuxtLink>
            <button v-else type="button" class="ghost-btn" @click="openGallery">
              <UIcon name="i-lucide-external-link" /> 在浏览器打开图库
            </button>
          </div>
        </div>
      </section>

      <div class="settings-savebar">
        <span>修改后记得保存</span>
        <UButton color="primary" :loading="saving" @click="save">保存设置</UButton>
      </div>
    </template>
  </div>
</template>
