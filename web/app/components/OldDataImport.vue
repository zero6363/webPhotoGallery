<script setup lang="ts">
interface DatabaseInfo {
  kind: string
  path: string
  count: number
}

interface OldConfigInfo {
  path: string
  database: string | null
  thumbnail_dir: string | null
  scan_roots: string[]
}

interface Preview {
  source: string
  config: OldConfigInfo | null
  databases: DatabaseInfo[]
  media_count: number
  archive_count: number
  thumb_count: number
  thumb_dirs: string[]
  scan_roots: string[]
  notes: string[]
  target_base: string
}

interface Stats {
  media_seen: number
  media_imported: number
  media_existing: number
  media_missing: number
  archives_seen: number
  archives_imported: number
  archives_existing: number
  thumbs_moved: number
  thumbs_failed: number
  notes: string[]
}

interface Status {
  running: boolean
  phase: string
  message: string
  error: string | null
  source: string
  target: string
  started_at: string | null
  finished_at: string | null
  stats: Stats
}

const props = withDefaults(defineProps<{ collapsed?: boolean, scopeLabel?: string }>(), {
  collapsed: false,
  scopeLabel: ''
})

const api = useApi()
const source = ref('')
const thumbDir = ref('')
const target = ref('')
const pickerOpen = ref(false)
const thumbPickerOpen = ref(false)
const targetPickerOpen = ref(false)
const detecting = ref(false)
const running = ref(false)
const preview = ref<Preview | null>(null)
const status = ref<Status | null>(null)
const error = ref('')
const moveThumbnails = ref(true)
const keepMissing = ref(false)
let pollTimer: ReturnType<typeof setInterval> | null = null

const foundText = computed(() => {
  if (!preview.value) return ''
  const names = preview.value.databases.map((db) => kindLabel(db.kind)).join('、')
  const archives = preview.value.archive_count
    ? `，${preview.value.archive_count.toLocaleString()} 个压缩包`
    : ''
  return `${names}：${preview.value.media_count.toLocaleString()} 条媒体记录${archives}，${preview.value.thumb_count.toLocaleString()} 张旧缩略图。`
})

const stats = computed(() => status.value?.stats)
const finished = computed(() => Boolean(status.value && !status.value.running))
const hasStatus = computed(() =>
  Boolean(status.value && (status.value.running || status.value.message || status.value.error || status.value.finished_at))
)
const targetBase = computed(() => preview.value?.target_base || '')
const targetChanged = computed(() => {
  if (!status.value?.target || !targetBase.value) return false
  return status.value.target.toLowerCase() !== targetBase.value.toLowerCase()
})

function kindLabel(kind: string) {
  if (kind === 'album') return '早期相册'
  if (kind === 'gallery') return '旧版图库'
  if (kind === 'gally') return 'Gally 压缩包'
  return kind
}

function resetPreview() {
  preview.value = null
  error.value = ''
  if (!running.value) status.value = null
}

async function detect() {
  const value = source.value.trim()
  if (!value) {
    error.value = '请先选择旧数据文件夹'
    return
  }
  detecting.value = true
  error.value = ''
  preview.value = null
  try {
    preview.value = await api<Preview>('/api/migrate/preview', {
      method: 'POST',
      body: { source: value, thumb_dir: thumbDir.value.trim() || undefined }
    })
  } catch (e: any) {
    error.value = e?.data?.message || e?.message || '无法读取旧数据'
  } finally {
    detecting.value = false
  }
}

function stopPolling() {
  if (pollTimer) {
    clearInterval(pollTimer)
    pollTimer = null
  }
}

async function refreshStatus() {
  try {
    status.value = await api<Status>('/api/migrate/status')
    if (status.value?.running) {
      running.value = true
      startPolling()
    } else {
      running.value = false
      stopPolling()
    }
  } catch {
    // Keep the current status if polling temporarily fails.
  }
}

function startPolling() {
  if (pollTimer) return
  pollTimer = setInterval(async () => {
    try {
      status.value = await api<Status>('/api/migrate/status')
      if (!status.value?.running) {
        running.value = false
        stopPolling()
      }
    } catch {
      // Transient error; the next poll retries.
    }
  }, 700)
}

async function start() {
  const value = source.value.trim()
  if (!value || !preview.value) return
  running.value = true
  error.value = ''
  try {
    status.value = await api<Status>('/api/migrate/start', {
      method: 'POST',
      body: {
        source: value,
        thumb_dir: thumbDir.value.trim() || undefined,
        target: target.value.trim() || undefined,
        move_thumbnails: moveThumbnails.value,
        keep_missing: keepMissing.value
      }
    })
    startPolling()
  } catch (e: any) {
    running.value = false
    error.value = e?.data?.message || e?.message || '无法启动导入'
  }
}

onMounted(refreshStatus)
onBeforeUnmount(stopPolling)
</script>

<template>
  <section id="settings-migrate" class="settings-section" :class="{ 'is-mobile-collapsed': props.collapsed }">
    <div class="settings-section-head">
      <h2>导入旧数据 <span v-if="props.scopeLabel" class="settings-scope-tag is-client">{{ props.scopeLabel }}</span></h2>
      <p>读取旧版 config.json 里的数据库和缩略图位置，再把索引和缩略图迁移到指定目录。原图仍需在原路径存在，否则记录会被跳过。</p>
    </div>
    <div class="settings-card">
      <div class="settings-row is-stack">
        <div class="settings-label">
          <strong>旧数据位置</strong>
          <span>选择旧版图库目录，或直接填写 config.json 路径；会自动读取 DB_PATH / THUMBNAIL_DIR，找不到配置时再查找 album.db、gallery.db、gally.db。</span>
        </div>
        <div class="field-browse-row">
          <input
            v-model="source"
            class="field-input"
            type="text"
            placeholder="例如 D:\旧版图库 或 D:\旧版图库\config.json"
            aria-label="旧数据文件夹或配置文件路径"
            spellcheck="false"
            @input="resetPreview"
            @keyup.enter="detect"
          />
          <button type="button" class="ghost-btn" @click="pickerOpen = true">
            <UIcon name="i-lucide-folder-open" /> 浏览
          </button>
        </div>
        <div class="settings-label">
          <strong>旧缩略图目录（可选）</strong>
          <span>优先使用旧配置里的 THUMBNAIL_DIR；这里可再补充一个单独的缩略图目录，留空则自动查找 thumbnails、cache/thumbs。</span>
        </div>
        <div class="field-browse-row">
          <input
            v-model="thumbDir"
            class="field-input"
            type="text"
            placeholder="例如 D:\旧版图库\thumbnails"
            aria-label="旧缩略图目录路径"
            spellcheck="false"
            @input="resetPreview"
            @keyup.enter="detect"
          />
          <button type="button" class="ghost-btn" @click="thumbPickerOpen = true">
            <UIcon name="i-lucide-folder-open" /> 浏览
          </button>
        </div>
        <div class="settings-label">
          <strong>迁移到（可选）</strong>
          <span>留空迁移到当前数据目录；填写新目录会创建一套独立的 gallery.db 和缩略图缓存，不会自动切换当前客户端。</span>
        </div>
        <div class="field-browse-row">
          <input
            v-model="target"
            class="field-input"
            type="text"
            placeholder="例如 D:\相屿数据；留空 = 当前数据目录"
            aria-label="迁移目标目录"
            spellcheck="false"
            @keyup.enter="detect"
          />
          <button type="button" class="ghost-btn" @click="targetPickerOpen = true">
            <UIcon name="i-lucide-folder-open" /> 浏览
          </button>
        </div>
        <p v-if="targetBase" class="migrate-hint">
          当前数据目录：{{ targetBase }}
        </p>
        <div class="migrate-actions">
          <UButton
            color="primary"
            variant="soft"
            :loading="detecting"
            :disabled="!source.trim() || running"
            @click="detect"
          >
            检测旧数据
          </UButton>
          <span v-if="preview" class="migrate-found">{{ foundText }}</span>
        </div>
      </div>

      <div v-if="preview" class="settings-row is-stack">
        <div v-if="preview.config" class="migrate-config">
          <p>
            <UIcon name="i-lucide-file-json" />
            <strong>已读取旧配置</strong>
            <code>{{ preview.config.path }}</code>
          </p>
          <p v-if="preview.config.database">
            数据库：<code>{{ preview.config.database }}</code>
          </p>
          <p v-if="preview.config.thumbnail_dir">
            缩略图：<code>{{ preview.config.thumbnail_dir }}</code>
          </p>
        </div>
        <div class="migrate-db-list">
          <span v-for="db in preview.databases" :key="db.path" class="migrate-db" :title="db.path">
            <UIcon name="i-lucide-database" />
            <span>{{ kindLabel(db.kind) }} · {{ db.count.toLocaleString() }} 条</span>
          </span>
        </div>
        <div v-if="preview.notes.length" class="migrate-notes">
          <p v-for="note in preview.notes" :key="note">{{ note }}</p>
        </div>
        <div class="migrate-options">
          <label class="migrate-check">
            <input v-model="moveThumbnails" type="checkbox" />
            <span>移动旧缩略图（推荐）</span>
          </label>
          <label class="migrate-check">
            <input v-model="keepMissing" type="checkbox" />
            <span>保留找不到原图的记录</span>
          </label>
        </div>
        <p class="migrate-hint">
          移动会直接把旧缩略图移到目标缓存，比复制更快；旧目录中的文件会消失，目标已有同名文件时保留旧文件。原图不存在时记录不会显示在图库中。
        </p>
        <div class="migrate-actions">
          <UButton
            color="primary"
            variant="solid"
            :loading="running"
            :disabled="running"
            @click="start"
          >
            {{ running ? '正在导入…' : '开始导入' }}
          </UButton>
          <span class="migrate-hint">不会删除现有记录；目标目录已有同名路径时保留现有数据。</span>
        </div>
      </div>

      <div v-if="error" class="notice-error migrate-notice">
        <UIcon name="i-lucide-triangle-alert" />
        <span>{{ error }}</span>
      </div>

      <div v-if="hasStatus" class="migrate-status" aria-live="polite">
        <div class="migrate-status-head">
          <UIcon
            :name="status.running ? 'i-lucide-loader-circle' : status.error ? 'i-lucide-triangle-alert' : 'i-lucide-circle-check'"
            :class="{ 'animate-spin': status.running }"
          />
          <strong>{{ status.running ? status.phase : status.error ? '导入失败' : '导入完成' }}</strong>
          <span v-if="status.message">{{ status.message }}</span>
        </div>
        <div v-if="stats && (running || finished)" class="migrate-stats">
          <span>读取 {{ stats.media_seen.toLocaleString() }}</span>
          <span>新增 {{ stats.media_imported.toLocaleString() }}</span>
          <span>已存在 {{ stats.media_existing.toLocaleString() }}</span>
          <span>跳过不存在 {{ stats.media_missing.toLocaleString() }}</span>
          <span>移动缩略图 {{ stats.thumbs_moved.toLocaleString() }}</span>
          <span v-if="stats.thumbs_failed">缩略图失败 {{ stats.thumbs_failed.toLocaleString() }}</span>
          <span v-if="stats.archives_seen">
            压缩包 读取 {{ stats.archives_seen.toLocaleString() }} / 新增
            {{ stats.archives_imported.toLocaleString() }} / 已存在
            {{ stats.archives_existing.toLocaleString() }}
          </span>
        </div>
        <p v-if="status.target" class="migrate-hint">
          目标目录：{{ status.target }}
        </p>
        <div v-if="finished && stats?.notes?.length" class="migrate-notes">
          <p v-for="note in stats.notes" :key="note">{{ note }}</p>
        </div>
        <div v-if="status.error" class="migrate-error">{{ status.error }}</div>
        <p v-else-if="finished && stats && stats.media_imported === 0 && stats.media_missing > 0" class="migrate-hint">
          没有导入记录：旧库里的原图路径都不存在。请确认照片目录；或勾选「保留找不到原图的记录」先保留索引。
        </p>
        <p v-else-if="finished && targetChanged" class="migrate-hint">
          已写入独立目录。请用该目录启动客户端（或把该目录设置为数据目录）后再查看；当前窗口仍指向原数据。
        </p>
        <p v-else-if="finished" class="migrate-hint">
          导入已完成。若图库页面仍显示旧列表，刷新一次页面即可看到新记录。
        </p>
      </div>
    </div>

    <DirectoryPicker
      :open="pickerOpen"
      :initial-path="source"
      @close="pickerOpen = false"
      @select="(path) => { source = path; pickerOpen = false; resetPreview() }"
    />
    <DirectoryPicker
      :open="thumbPickerOpen"
      :initial-path="thumbDir || source"
      @close="thumbPickerOpen = false"
      @select="(path) => { thumbDir = path; thumbPickerOpen = false; resetPreview() }"
    />
    <DirectoryPicker
      :open="targetPickerOpen"
      :initial-path="target || targetBase"
      @close="targetPickerOpen = false"
      @select="(path) => { target = path; targetPickerOpen = false }"
    />
  </section>
</template>
