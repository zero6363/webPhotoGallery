/** 后端 /api/media/batch 单次最多处理 500 项。 */
export const BATCH_LIMIT = 500

export function chunkIds(ids: number[], size = BATCH_LIMIT): number[][] {
  const step = Math.max(1, Math.trunc(size) || BATCH_LIMIT)
  const chunks: number[][] = []
  for (let i = 0; i < ids.length; i += step) chunks.push(ids.slice(i, i + step))
  return chunks
}
