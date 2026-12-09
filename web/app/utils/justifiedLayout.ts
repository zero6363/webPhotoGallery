export interface JustifiedCell {
  index: number
  width: number
}

export interface JustifiedRow {
  mediaHeight: number
  cells: JustifiedCell[]
}

export const JUSTIFIED_GAP = 8
export const JUSTIFIED_MIN_MEDIA_HEIGHT = 56
export const JUSTIFIED_MAX_MEDIA_HEIGHT = 380

// 只用于估算行宽。极端比例仍完整显示，但会得到一个带补白的格子，
// 避免一张 1:5 的竖图或 5:1 的全景图把整行压成一条细线。
const MIN_ASPECT = 0.5
const MAX_ASPECT = 3
const FALLBACK_ASPECT = 4 / 3
const COLUMN_ASPECT = 4 / 3

function clamp(value: number, min: number, max: number) {
  return Math.min(max, Math.max(min, value))
}

export function justifiedAspect(width: number, height: number) {
  if (!Number.isFinite(width) || !Number.isFinite(height) || width <= 0 || height <= 0) {
    return FALLBACK_ASPECT
  }
  return clamp(width / height, MIN_ASPECT, MAX_ASPECT)
}

export function justifiedTargetHeight(
  width: number,
  columns: number,
  gap = JUSTIFIED_GAP
) {
  const safeColumns = Math.max(1, Math.trunc(columns || 1))
  const available = Math.max(1, width - gap * (safeColumns - 1))
  return clamp(
    available / safeColumns / COLUMN_ASPECT,
    JUSTIFIED_MIN_MEDIA_HEIGHT,
    JUSTIFIED_MAX_MEDIA_HEIGHT
  )
}

/**
 * 按图片原始顺序做行式等高布局：
 * - 行内图片高度一致，宽度按比例分配，铺满当前行；
 * - 最后一行不拉伸，保持目标高度并从左侧开始；
 * - 1 列时退回单张满宽，避免单图被目标行高缩小。
 */
export function buildJustifiedRows(
  ratios: number[],
  width: number,
  columns: number,
  gap = JUSTIFIED_GAP
): JustifiedRow[] {
  if (!ratios.length || !Number.isFinite(width) || width <= 0) return []

  const safeColumns = Math.max(1, Math.trunc(columns || 1))
  const safeRatios = ratios.map((ratio) =>
    Number.isFinite(ratio) && ratio > 0 ? clamp(ratio, MIN_ASPECT, MAX_ASPECT) : FALLBACK_ASPECT
  )

  if (safeColumns === 1) {
    return safeRatios.map((ratio, index) => ({
      mediaHeight: width / ratio,
      cells: [{ index, width }]
    }))
  }

  const targetHeight = justifiedTargetHeight(width, safeColumns, gap)
  const rows: JustifiedRow[] = []
  let pending: { index: number; ratio: number }[] = []
  let ratioSum = 0

  const flush = (height: number) => {
    if (!pending.length) return
    rows.push({
      mediaHeight: height,
      cells: pending.map(({ index, ratio }) => ({
        index,
        width: Math.round(height * ratio * 100) / 100
      }))
    })
    pending = []
    ratioSum = 0
  }

  for (let index = 0; index < safeRatios.length; index += 1) {
    const ratio = safeRatios[index]
    pending.push({ index, ratio })
    ratioSum += ratio

    const available = Math.max(1, width - gap * (pending.length - 1))
    const rowHeight = available / ratioSum
    if (rowHeight <= targetHeight) flush(rowHeight)
  }

  if (pending.length) flush(targetHeight)
  return rows
}
