const IMAGE_LAYOUTS = ['masonry', 'crop', 'contain', 'justified'] as const

export type ImageLayout = (typeof IMAGE_LAYOUTS)[number]

/**
 * 文件夹图库与压缩包网格共用的展示方式。
 *
 * 两处列表必须从同一份后端配置和同一套 class 生成逻辑读取，
 * 避免只改到其中一个页面。
 */
export function useImageLayout() {
  const gallery = useGallery()
  const imageLayout = computed<ImageLayout>(() => {
    const value = gallery.clientConfig.value.image_layout
    return IMAGE_LAYOUTS.includes(value as ImageLayout)
      ? (value as ImageLayout)
      : 'justified'
  })
  const layoutClass = computed(() => `is-layout-${imageLayout.value}`)
  const frameStyleFor = (ratio: number) => {
    if (imageLayout.value !== 'masonry') return undefined
    const safeRatio = Number.isFinite(ratio) && ratio > 0 ? ratio : 4 / 3
    return { aspectRatio: safeRatio }
  }

  return { imageLayout, layoutClass, frameStyleFor }
}
