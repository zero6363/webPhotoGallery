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
 * 按指定列数做行式等高布局（定列 Justified）：
 * - 每满 N 张换一行，列数严格等于指定值；
 * - 行内图片高度一致，宽度按各自原始宽高比分配，不裁剪、不拉伸；
 * - 顺序为原始顺序、从左到右逐行阅读（DOM 顺序 = 视觉顺序）；
 * - 最后一行不足 N 张时限制高度，避免少量图片被放大铺满整行。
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

  // 末行（不足 N 张）的高度上限：按 N 列、4:3 估算的目标高度，
  // 防止只剩 1-2 张时被放大到占满整行。满行不受此上限约束。
  const lastRowMaxHeight = justifiedTargetHeight(width, safeColumns, gap)

  const rows: JustifiedRow[] = []
  for (let start = 0; start < safeRatios.length; start += safeColumns) {
    const slice = safeRatios.slice(start, start + safeColumns)
    const ratioSum = slice.reduce((sum, ratio) => sum + ratio, 0)
    const available = Math.max(1, width - gap * (slice.length - 1))
    const fillHeight = available / ratioSum
    // 满行按可用宽度铺满；末行限高后左对齐，右侧留白不拉伸。
    const height =
      slice.length === safeColumns ? fillHeight : Math.min(fillHeight, lastRowMaxHeight)
    rows.push({
      mediaHeight: Math.round(height * 100) / 100,
      cells: slice.map((ratio, offset) => ({
        index: start + offset,
        width: Math.round(height * ratio * 100) / 100
      }))
    })
  }
  return rows
}
