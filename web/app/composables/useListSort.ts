export type ListSortDir = 'asc' | 'desc'

function readStorage(key: string): string | null {
  if (!import.meta.client) return null
  try {
    return localStorage.getItem(key)
  } catch {
    return null
  }
}

function writeStorage(key: string, value: string) {
  if (!import.meta.client) return
  try {
    localStorage.setItem(key, value)
  } catch {
    // 本地偏好不可用时只保留当前会话内的选择
  }
}

/**
 * 每个列表独立的排序状态：
 * - 用户改过排序后写入 `${namespace}.sort/.dir` 并标记 custom，之后不再被设置页的默认排序覆盖；
 * - 没改过的列表每次进入时跟随设置里的默认排序。
 */
export function useListSort(
  namespace: string,
  fallbackSort = 'mtime',
  fallbackDir: ListSortDir = 'desc'
) {
  const sortKey = `${namespace}.sort`
  const dirKey = `${namespace}.dir`
  const customKey = `${namespace}.sort.custom`

  const sort = useState<string>(sortKey, () => readStorage(sortKey) || fallbackSort)
  const dir = useState<ListSortDir>(dirKey, () => {
    const saved = readStorage(dirKey)
    if (saved === 'asc' || saved === 'desc') return saved
    return fallbackDir
  })

  if (import.meta.client) {
    watch(sort, (value) => writeStorage(sortKey, value))
    watch(dir, (value) => writeStorage(dirKey, value))
  }

  function isCustomized() {
    return readStorage(customKey) === '1'
  }

  function markCustomized() {
    writeStorage(customKey, '1')
  }

  /** 设置页的默认排序只作用于还没单独调整过的列表。 */
  function applyDefault(nextSort?: string | null, nextDir?: string | null) {
    if (!import.meta.client || isCustomized()) return
    if (nextSort) sort.value = nextSort
    if (nextDir === 'asc' || nextDir === 'desc') dir.value = nextDir
  }

  function setSort(next: string) {
    markCustomized()
    sort.value = next
  }

  function toggleDir() {
    markCustomized()
    dir.value = dir.value === 'asc' ? 'desc' : 'asc'
  }

  return { sort, dir, applyDefault, setSort, toggleDir }
}
