export interface CardDisplay {
  name: boolean
  size: boolean
  dimensions: boolean
  /// 是否显示时间（统一为文件修改时间）
  time: boolean
  folder: boolean
}

/**
 * 列表卡片共享显示配置。所有图库卡片只读设置页，不再维护各自的“显示”菜单
 * 或本地覆盖，保证文件夹、收藏、压缩包库和压缩包阅读页的卡片信息一致。
 */
export function useCardDisplay() {
  const { clientConfig } = useGallery()
  return computed<CardDisplay>(() => ({
    name: clientConfig.value.show_file_name !== false,
    size: clientConfig.value.show_file_size !== false,
    dimensions: clientConfig.value.show_dimensions !== false,
    time: clientConfig.value.show_taken_at !== false,
    folder: clientConfig.value.show_folder !== false
  }))
}
