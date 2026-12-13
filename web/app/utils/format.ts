export function formatBytes(bytes: number | null | undefined) {
  const n = Number(bytes || 0)
  if (n < 1024) return `${n} B`
  if (n < 1024 * 1024) return `${(n / 1024).toFixed(0)} KB`
  if (n < 1024 * 1024 * 1024) return `${(n / 1024 / 1024).toFixed(1)} MB`
  return `${(n / 1024 / 1024 / 1024).toFixed(2)} GB`
}

/** 紧凑体积，供卡片角标使用，如 2.2g、844m、320k。 */
export function formatCompactBytes(bytes: number | null | undefined) {
  const n = Math.max(0, Number(bytes || 0))
  if (n < 1024) return `${Math.round(n)}b`
  if (n < 1024 * 1024) return `${Math.round(n / 1024)}k`
  const trim = (value: number, digits: number) =>
    value.toFixed(digits).replace(/\.0+$/, '')
  if (n < 1024 * 1024 * 1024) {
    const m = n / 1024 / 1024
    return `${trim(m, m >= 100 ? 0 : 1)}m`
  }
  const g = n / 1024 / 1024 / 1024
  return `${trim(g, g >= 100 ? 0 : 1)}g`
}

export function parseLocalDate(value: string | null | undefined): Date | null {
  if (!value) return null
  const d = new Date(value)
  return Number.isNaN(d.getTime()) ? null : d
}

export function formatDateTime(value: string | null | undefined) {
  const d = parseLocalDate(value)
  if (!d) return ''
  return new Intl.DateTimeFormat('zh-CN', {
    year: 'numeric',
    month: '2-digit',
    day: '2-digit',
    hour: '2-digit',
    minute: '2-digit'
  }).format(d)
}

export function formatDay(value: string | null | undefined) {
  const d = parseLocalDate(value)
  if (!d) return '未知日期'
  return new Intl.DateTimeFormat('zh-CN', {
    year: 'numeric',
    month: 'long',
    day: 'numeric',
    weekday: 'short'
  }).format(d)
}

export function dayKey(value: string | null | undefined) {
  if (!value) return 'unknown'
  return value.slice(0, 10)
}

export type TimelineSpan = 'day' | 'week' | 'month' | 'year'

function pad2(value: number) {
  return String(value).padStart(2, '0')
}

function startOfLocalDay(value: Date) {
  const d = new Date(value)
  d.setHours(0, 0, 0, 0)
  return d
}

function startOfLocalWeek(value: Date) {
  const d = startOfLocalDay(value)
  const offset = (d.getDay() + 6) % 7
  d.setDate(d.getDate() - offset)
  return d
}

function startOfLocalMonth(value: Date) {
  const d = startOfLocalDay(value)
  d.setDate(1)
  return d
}

function startOfLocalYear(value: Date) {
  const d = startOfLocalMonth(value)
  d.setMonth(0)
  return d
}

function localDateKey(value: Date) {
  return `${value.getFullYear()}-${pad2(value.getMonth() + 1)}-${pad2(value.getDate())}`
}

function fullDate(value: Date) {
  return `${value.getFullYear()}年${value.getMonth() + 1}月${value.getDate()}日`
}

function yearMonth(value: Date) {
  return `${value.getFullYear()}年${value.getMonth() + 1}月`
}

function hourMoment(value: Date) {
  return `${fullDate(value)} ${pad2(value.getHours())}:00`
}

function diffLocalDays(from: Date, to: Date) {
  return Math.floor(
    (startOfLocalDay(to).getTime() - startOfLocalDay(from).getTime()) / 86_400_000
  )
}

function weekCountText(count: number) {
  if (count === 1) return '一周'
  if (count === 2) return '两周'
  if (count === 3) return '三周'
  return `${count}周`
}

/** 时间线分组起点；按本地时区计算，周从周一开始。 */
export function timelineGroupStart(value: Date, span: TimelineSpan) {
  if (span === 'week') return startOfLocalWeek(value)
  if (span === 'month') return startOfLocalMonth(value)
  if (span === 'year') return startOfLocalYear(value)
  return startOfLocalDay(value)
}

/** 时间线分组 key；日跨度下可选把“当天”再拆成小时。 */
export function timelineGroupKey(
  value: Date,
  span: TimelineSpan,
  hourDetail = false,
  now = new Date()
) {
  if (span === 'day' && hourDetail && localDateKey(value) === localDateKey(now)) {
    return `${localDateKey(value)}T${pad2(value.getHours())}`
  }
  const start = timelineGroupStart(value, span)
  if (span === 'month') return localDateKey(start).slice(0, 7)
  if (span === 'year') return String(start.getFullYear())
  return localDateKey(start)
}

/** 时间线分组标题；越久远越接近绝对日期。 */
export function formatTimelineGroupLabel(
  start: Date,
  span: TimelineSpan,
  options: { hourDetail?: boolean; now?: Date } = {}
) {
  const now = options.now ?? new Date()
  const days = diffLocalDays(start, now)

  if (span === 'day') {
    if (days <= 0) {
      if (options.hourDetail) {
        const hours = Math.max(0, Math.floor((now.getTime() - start.getTime()) / 3_600_000))
        return `${hours === 0 ? '刚刚' : `${hours}小时前`}（${hourMoment(start)}）`
      }
      return days === 0 ? `今天（${fullDate(start)}）` : fullDate(start)
    }
    if (days === 1) return `1天前（${fullDate(start)}）`
    if (days < 7) return `${days}天前（${fullDate(start)}）`
    if (days < 30) return `${weekCountText(Math.floor(days / 7))}前（${fullDate(start)}）`
    if (days < 365) return fullDate(start)
    return yearMonth(start)
  }

  if (span === 'week') {
    if (days >= 365) return yearMonth(start)
    if (days >= 30) return fullDate(start)
    const currentWeek = startOfLocalWeek(now).getTime()
    const groupWeek = startOfLocalWeek(start).getTime()
    const weeks = Math.max(0, Math.round((currentWeek - groupWeek) / (7 * 86_400_000)))
    if (weeks === 0) {
      const end = new Date(start)
      end.setDate(end.getDate() + 6)
      return `本周（${fullDate(start)}–${fullDate(end)}）`
    }
    if (weeks === 1) return `一周前（${fullDate(start)}）`
    return `${weekCountText(weeks)}前（${fullDate(start)}）`
  }

  if (span === 'month') {
    const months =
      (now.getFullYear() - start.getFullYear()) * 12 +
      (now.getMonth() - start.getMonth())
    if (months <= 0) return `本月（${yearMonth(start)}）`
    if (months === 1) return `一个月前（${yearMonth(start)}）`
    if (months < 12) return `${months}月前（${yearMonth(start)}）`
    return yearMonth(start)
  }

  const years = now.getFullYear() - start.getFullYear()
  if (years <= 0) return `今年（${start.getFullYear()}年）`
  if (years === 1) return `一年前（${start.getFullYear()}年）`
  return `${start.getFullYear()}年`
}

export function formatDuration(seconds: number | null | undefined) {
  const s = Math.max(0, Math.round(Number(seconds || 0)))
  const m = Math.floor(s / 60)
  const sec = s % 60
  return `${m}:${String(sec).padStart(2, '0')}`
}

/** 图片宽高比：优先匹配常见比例（4:3、3:2、16:9…），否则用化简比。 */
export function aspectRatioText(width: number | null | undefined, height: number | null | undefined) {
  const w = Number(width || 0)
  const h = Number(height || 0)
  if (w <= 0 || h <= 0) return ''
  const common: Array<[number, number]> = [
    [1, 1], [4, 3], [3, 2], [16, 9], [16, 10], [5, 4], [3, 4], [2, 3], [9, 16], [10, 16], [4, 5]
  ]
  const ratio = w / h
  for (const [cw, ch] of common) {
    if (Math.abs(ratio - cw / ch) / (cw / ch) < 0.02) return `${cw}:${ch}`
  }
  const gcd = (a: number, b: number): number => (b ? gcd(b, a % b) : a)
  const g = gcd(Math.round(w), Math.round(h))
  return `${Math.round(w) / g}:${Math.round(h) / g}`
}

export function fileName(path: string | null | undefined) {
  if (!path) return ''
  const parts = path.split(/[\\/]/)
  return parts[parts.length - 1] || path
}

export function sizeText(bytes: number | null | undefined) {
  return formatBytes(bytes)
}
