const LIST_COLUMNS_MAX = 16

function clampColumns(value: number, fallback: number) {
  const raw = Number(value)
  if (!Number.isFinite(raw) || raw < 1) return Math.min(LIST_COLUMNS_MAX, Math.max(1, fallback))
  return Math.min(LIST_COLUMNS_MAX, Math.max(1, Math.trunc(raw)))
}

/**
 * 列表列数状态：1-16、按 key 持久化到 localStorage。
 *
 * 之前图库用 useState + watch、收藏页另写了一套 useState + watch，
 * 初始值来源也不同；统一到这里，保证五个列表的列数行为一致。
 */
export function useListColumns(key: string, fallback: () => number = () => 5) {
  const columns = useState<number>(key, () => {
    if (import.meta.client) {
      const saved = Number(localStorage.getItem(key) || 0)
      if (Number.isFinite(saved) && saved >= 1) return clampColumns(saved, fallback())
    }
    return clampColumns(fallback(), 5)
  })

  if (import.meta.client) {
    watch(columns, (value) => {
      const next = clampColumns(value, 5)
      if (next !== value) {
        columns.value = next
        return
      }
      localStorage.setItem(key, String(next))
    })
  }

  return columns
}
