export interface TreeNode {
  name: string
  path: string
  count: number
  direct_count?: number
  children: TreeNode[]
}

export function useTree() {
  const api = useApi()
  const tree = useState<TreeNode[]>('tree.items', () => [])
  const loading = useState<boolean>('tree.loading', () => false)
  const expanded = useState<string[]>('tree.expanded', () => [])
  const total = useState<number>('tree.total', () => 0)

  async function load(library: 'photos' | 'archives', view = 'all') {
    loading.value = true
    try {
      const data = await api<{ tree: TreeNode[]; total: number }>('/api/tree', {
        query: { library, view }
      })
      tree.value = data.tree
      total.value = data.total
      if (!expanded.value.length) {
        expanded.value = data.tree.map((n) => n.path)
      }
    } finally {
      loading.value = false
    }
  }

  function isExpanded(path: string) {
    return expanded.value.includes(path)
  }

  function toggle(path: string) {
    if (isExpanded(path)) expanded.value = expanded.value.filter((p) => p !== path)
    else expanded.value = [...expanded.value, path]
  }

  return { tree, loading, total, expanded, load, isExpanded, toggle }
}
