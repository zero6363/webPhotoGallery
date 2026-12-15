# 灯箱双击手势排查与整改方案

- 状态：待确认（本文只给方案，未改代码）
- 日期：2026-12-14
- 实测版本：1.1.20 内嵌前端产物，`http://127.0.0.1:55123`
- 范围：`web/app/components/Lightbox.vue`（文件夹 / 收藏 / 时间线）、`web/app/components/ArchiveLightbox.vue`（压缩包阅读）
- 目标手势：双击放大 → 再双击原图 100% → 再双击回适应屏幕

## 1. 结论

1. **文件夹灯箱的桌面鼠标三档循环是成立的**。实测 `长图.jpg`（900×2400，适应屏幕 19%）连续双击：`19% → 200% → 100% → 19%`；单击图片不关闭。
2. **压缩包灯箱存在阻断级冲突**。图片一旦放大到超出舞台（`canPan = true`），单击图片、拖拽松手都会关闭灯箱；因此第二次、第三次双击根本走不到“原图 / 回适应屏幕”。用户看到的现象是“双击放大后，再双击闪一下回到适应屏幕”，实际是**第一击关闭灯箱、第二击落到底层卡片把同一张图重新打开**（回到适应屏幕）。
3. **移动端两个灯箱都没有显式双击识别**，依赖浏览器合成的 `dblclick`；在 `touch-action: none` 与放大后 `pointerdown` 里 `preventDefault()` 的组合下不可靠（iOS Safari 尤其），需要自己检测双击。
4. 另有 Esc 语义、提示文案、拖拽无阈值等次要问题，详见第 3 节。

## 2. 复现与证据

视口 634×610，鼠标事件通过 CDP `Input.dispatchMouseEvent` 发送；点击图片中心 (317,284)。压缩包样本 `截图1.png`（1920×1080，适应屏幕 33%）。

| 场景 | 操作 | 期望 | 实测 |
| --- | --- | --- | --- |
| 文件夹灯箱 | 适应屏幕双击 | 放大 | 200% ✅ |
| 文件夹灯箱 | 放大档双击 | 原图 100% | 100% ✅ |
| 文件夹灯箱 | 原图档双击 | 回适应屏幕 | 19% ✅ |
| 文件夹灯箱 | 200% 单击图片 | 不关闭 | 保持打开 ✅ |
| 文件夹灯箱 | 单击空白 | 关闭 | 关闭 ✅ |
| 文件夹灯箱 | 双击空白 | 关闭 | 第一击即关闭（符合“点背景关闭”） |
| 压缩包灯箱 | 适应屏幕双击 | 放大 | 200% ✅ |
| 压缩包灯箱 | 200% 单击图片 | 不关闭 | **关闭** ❌ |
| 压缩包灯箱 | 200% 拖拽后松手 | 保持打开 | **关闭** ❌ |
| 压缩包灯箱 | 200% 双击 | 回到 100% | **第一击关闭，第二击落到底层重新打开到 33%** ❌ |
| 压缩包灯箱 | 100% 单击图片 | 不关闭 | **关闭** ❌ |
| 压缩包灯箱 | 用键盘 `1` 到 100%，再双击 | 回适应屏幕 | 看起来回到 33%，实际也是关闭后重开 ❌ |

关键事件日志（压缩包灯箱 200% 时单击图片）：

```text
pointerdown  target = img.archive-viewer-img
pointerup    target = div.archive-viewer-media   ← 被 setPointerCapture 重定向
click        target = div.archive-viewer-media
dblclick     （没有产生）
```

根因链条：

1. `startPan()` 在 `pointerdown` 就对 `.archive-viewer-media` 调用了 `setPointerCapture()`；
2. 指针捕获后，`pointerup` / `click` 的目标被重定向到 `.archive-viewer-media`；
3. `.archive-viewer-media` 上绑定了 `@click.self="onBlankClick"`，此时 `event.target === currentTarget` 成立，误判为“点空白”，执行关闭；
4. 第二击落在关闭后的页面上，若坐标正好在卡片上，就会重新打开同一张图，看起来像“回到适应屏幕”。

`Lightbox.vue` 同样是“指针捕获 + 拖动”，但它的 `.lightbox-media` 用的是 `@click.stop`，不是 `.self`，所以不会误关；这也是两个灯箱行为不一致的原因。

## 3. 冲突清单

| 编号 | 位置 | 现象 | 根因 | 级别 |
| --- | --- | --- | --- | --- |
| C1 | `ArchiveLightbox.vue` | 放大/100% 时单击图片关闭灯箱 | 指针捕获把 click 目标重定向到 media，命中 `@click.self="onBlankClick"` | P0 |
| C2 | `ArchiveLightbox.vue` | 放大后拖拽平移，松手即关闭 | 同上，拖拽结束的 click 目标也是 media | P0 |
| C3 | `ArchiveLightbox.vue` | 第二次双击失效 | C1/C2 导致双击第一击先关闭 | P0 |
| C4 | 两个灯箱 | 移动端双击不可靠，放大档可能完全无反应 | 无显式双击检测；`touch-action: none`，放大后 `pointerdown` 被 `preventDefault` | P1 |
| C5 | 两个灯箱 | 轻微手抖就进入拖拽，双击/单击容易失败 | `startPan` 在 pointerdown 就 `preventDefault` + 捕获，无移动阈值 | P1 |
| C6 | 两个灯箱 | 双击空白第一击就关闭 | 舞台/media 的 `@click.self` 单击即关 | P2（建议保留） |
| C7 | 两个灯箱 | 图片适应屏幕小于 100% 时，按 Esc 在“原图 100%”档直接关闭 | 条件 `zoom > max(1, fit) + 0.005` 把 100% 当成“未放大” | P2 |
| C8 | `Lightbox.vue` | 图片 `title` 写“双击切换 100% / 适应屏幕”，实际三档 | 文案未随三档改造更新 | P2 |
| C9 | 两个灯箱 | 从 `custom`（滚轮/按钮/双指）双击直接回适应屏幕，跳过放大/原图 | 既有设计，但提示未说明 | P3 |
| C10 | 两个灯箱 | 极小图（`fit` 封顶 2）双击到“原图 100%”会明显变小 | `setZoom(1, 'original')` 对 fit>1 的图本就更小 | P3 |
| C11 | 两个灯箱 | 图片未加载时双击无反应 | `naturalWidth = 0` 时 `toggleZoom` 直接 return | P3（可接受） |

## 4. 方案对比

### 方案 A（推荐）：统一手势状态机

- `ArchiveLightbox` 去掉 media 上的 `@click.self`，改由显式 `onMediaClick` 判断“真正点在空白”才关闭。
- 两个灯箱的拖拽加 6px 阈值：`pointerdown` 只记录起点，不 `preventDefault`、不捕获；移动超过阈值才进入 panning 并捕获。
- 拖拽结束后抑制紧随其后的 `click`，避免“拖完就关”。
- 触摸端显式检测双击（两次 tap ≤300ms、位移 ≤10px、未进入拖拽），与桌面 `dblclick` 共用一个 `toggleZoom()`；触摸触发后短时间内忽略合成 `dblclick`，避免一次双击切两档。
- Esc 统一为“有缩放/有平移先复位，否则关闭”。
- 图片加 `draggable="false"`，避免去掉 `preventDefault` 后触发浏览器原生图片拖拽。
- 统一 `title` / 提示文案。

优点：一次把 P0、P1 全部收掉，桌面和移动端语义一致；缺点：两个组件都要改，回归面稍大。

### 方案 B（最小修补）：只修压缩包灯箱的关闭层级

- 去掉 `ArchiveLightbox` media 的 `@click.self`，加拖拽阈值与拖拽后抑制 click。
- 改文案与 Esc。
- 移动端仍依赖合成 `dblclick`，不保证。

优点：改动最小、风险最低；缺点：移动端双击仍是已知缺陷，且两个灯箱继续各自演化。

### 方案 C（保守）：只改文案与 Esc

- 接受“压缩包灯箱放大后单击会关闭”，只在提示里写明“双击仅在适应屏幕档生效”。
- 不推荐：与用户要的三档循环直接冲突。

**建议采用方案 A，分两步落地**：先做 A1（P0/P1 的桌面部分：关闭层级 + 拖拽阈值 + 抑制 click + Esc/文案），再做 A2（触摸双击）。共用逻辑抽取成 composable 可作为后续独立重构，不混进本次修补。

## 5. 具体改动

### 5.1 `ArchiveLightbox.vue`

模板 `.archive-viewer-media`：

```diff
- @click.self="onBlankClick"
+ ref="mediaRef"
+ @click="onMediaClick"
  @dblclick.stop="toggleZoom"
```

脚本：

```ts
const mediaRef = ref<HTMLElement | null>(null)
let panPending = false
let panMoved = false
let panPointerId = -1
let suppressClick = false

function startPan(event: PointerEvent) {
  if (!current.value || !canPan.value) return
  if (!(event.target as HTMLElement).closest('.archive-viewer-img')) return
  panPending = true
  panMoved = false
  panPointerId = event.pointerId
  panStart = { x: event.clientX, y: event.clientY, panX: panX.value, panY: panY.value }
}

function movePan(event: PointerEvent) {
  if (!panPending || event.pointerId !== panPointerId) return
  const dx = event.clientX - panStart.x
  const dy = event.clientY - panStart.y
  if (!panning.value && Math.hypot(dx, dy) < 6) return
  if (!panning.value) {
    event.preventDefault()
    ;(event.currentTarget as HTMLElement).setPointerCapture?.(event.pointerId)
    panning.value = true
    panMoved = true
  }
  const limit = panLimit()
  panX.value = Math.max(-limit.x, Math.min(limit.x, panStart.panX + dx))
  panY.value = Math.max(-limit.y, Math.min(limit.y, panStart.panY + dy))
}

function endPan(event: PointerEvent) {
  if (!panPending) return
  panPending = false
  if (panning.value) {
    panning.value = false
    ;(event.currentTarget as HTMLElement).releasePointerCapture?.(event.pointerId)
  }
  if (panMoved) {
    suppressClick = true
    setTimeout(() => { suppressClick = false }, 0)
  }
  panMoved = false
}

function onMediaClick(event: MouseEvent) {
  if (suppressClick) {
    suppressClick = false
    return
  }
  if (event.target === mediaRef.value) onBlankClick()
}
```

要点：

- 只有 `event.target === mediaRef` 才关闭，点击图片（target 为 `img`）不会关闭。
- 拖拽阈值内不捕获指针，click 目标保持为图片，`click.self` 不会再误命中。
- 拖拽结束的 click 被 `suppressClick` 吃掉。
- 舞台 `@click.self="onBlankClick"` 保留，用于舞台 padding 区（上下 72/92px）的空白点击。
- `.archive-viewer-img` 加 `draggable="false"`，CSS 加 `-webkit-user-drag: none`。

### 5.2 `Lightbox.vue`

- `startPan` 改成同样的 6px 阈值 + 移动时才捕获；`panning` 置真时才 `preventDefault`。`@click.stop` 保留。
- 图片 `<img class="lightbox-img">` 加 `draggable="false"`。
- 触摸双击（`onTouchEnd` 中、`pinch` 判断之后、`canPan` 早退之前）：

```ts
let lastTapAt = 0
let lastTapPos = { x: 0, y: 0 }
let lastTouchToggleAt = 0

function onTouchEnd(event: TouchEvent) {
  if (pinchStart) { if (event.touches.length < 2) pinchStart = null; return }
  const start = touchStart
  touchStart = null
  if (!start || !isImage.value) return
  const touch = event.changedTouches[0]
  if (!touch) return
  const dx = touch.clientX - start.x
  const dy = touch.clientY - start.y
  const moved = Math.hypot(dx, dy)
  const now = Date.now()
  if (moved < 10) {
    if (now - lastTapAt < 300 && Math.hypot(touch.clientX - lastTapPos.x, touch.clientY - lastTapPos.y) < 24) {
      event.preventDefault()
      lastTapAt = 0
      lastTouchToggleAt = now
      toggleZoom()
      return
    }
    lastTapAt = now
    lastTapPos = { x: touch.clientX, y: touch.clientY }
  }
  if (canPan.value) return
  if (Math.abs(dy) < 56 || Math.abs(dy) < Math.abs(dx) * 1.2) return
  go(dy < 0 ? 1 : -1)
}

function onDoubleClick() {
  if (Date.now() - lastTouchToggleAt < 400) return // 浏览器合成的 dblclick 与触摸双击二选一
  toggleZoom()
}
```

模板 `@dblclick.stop="toggleZoom"` 改为 `@dblclick.stop="onDoubleClick"`。`ArchiveLightbox` 用同一套（去掉 `isImage` 判断即可）。

- Esc：

```ts
const zoomActive = zoomStep.value !== 'fit' || panX.value !== 0 || panY.value !== 0
if (zoomActive) {
  resetView()
  return
}
close()
```

### 5.3 文案

`Lightbox.vue` 的 media `title`：

```text
双击图片：放大 → 原图 100% → 适应屏幕；放大后拖动查看；滚轮切换；Ctrl + 滚轮缩放
```

`ArchiveLightbox` 的提示如果只有图标按钮，至少在移动端帮助文案里加一句“双击图片切换缩放”，不要写“双击切换 100% / 适应屏幕”。

### 5.4 可选重构（不在本次修补内）

两个灯箱的缩放/平移/触摸逻辑高度重复，建议后续抽 `web/app/composables/useLightboxZoom.ts`，把 `zoom / zoomStep / fitScale / pan / toggleZoom / startPan / movePan / endPan / 双击检测` 收敛成一套。本次先不动，避免与 P0 修补混在一起扩大回归面。

## 6. 关键取舍

1. **双击空白是否也缩放**：不建议。要支持就得把空白单击关闭延迟约 250ms 等第二击，关闭会变迟钝，也违背“点背景关闭”的通用习惯。保持“空白单击关闭，双击只在图片上生效”。
2. **Esc 先复位还是直接关**：推荐先复位（从任意缩放档回适应屏幕，再按一次才关）。代价是放大后要按两次 Esc；主流看图工具都是这个语义。
3. **`custom` 档双击**：保持回适应屏幕，不回原图；滚轮/按钮/双指产生的是中间态，回到 fit 最符合预期，但提示要写明“三档循环只针对双击产生的档位”。
4. **触摸双击阈值**：300ms / 位移 10px，和 56px 的上下滑切图阈值留足距离；第二击命中后 `preventDefault` 压掉合成 click/dblclick，并用时间戳兜底。
5. **是否把“原图 100%”改成“原始像素 1:1”**：不建议改语义，100% 就是 `zoom=1`；极小图会变小是正常现象。

## 7. 回归清单

桌面（1280、1600 两档宽度）：

1. 文件夹灯箱：适应屏幕 → 双击 → 200% → 双击 → 100% → 双击 → 适应屏幕。
2. 三个阶段单击图片都不关闭；单击舞台空白关闭。
3. 200% 拖拽平移，松手保持打开，位置正确。
4. 压缩包灯箱重复 1–3（重点：拖拽松手不能关）。
5. 视频灯箱：单击/双击不触发缩放，播放控件正常。
6. Esc：适应屏幕关闭；放大/原图/平移状态先复位；信息面板打开时先关面板。
7. Ctrl+滚轮缩放、普通滚轮切图、`0` / `1` / `+` / `-` 快捷键。
8. 信息面板打开时点击图片/空白的行为不变。

移动端（Android Chrome 真机或模拟器，390×844；有 iOS 则补 Safari）：

1. 双击（tap-tap）适应屏幕 → 200%，再双击 → 100%，再双击 → 适应屏幕；不能一次双击跳两档。
2. 单击图片不关闭、不切图。
3. 放大后单指拖动平移，松手不关闭。
4. 放大后双指捏合缩放，双击能回适应屏幕。
5. 适应屏幕时上下滑仍能切上一张/下一张；横滑不误切。
6. 压缩包灯箱重复 1–5。

> 说明：本轮内置浏览器不支持 `Emulation.setTouchEmulationEnabled` / `Input.dispatchTouchEvent`（返回 `UNSUPPORTED_CAPABILITY`），触摸双击无法在桌面端验证，必须按上面的移动端清单在真机/模拟器复验。

## 8. 验收标准

- P0：压缩包灯箱在 200%/100% 单击图片、拖拽松手均不关闭；桌面三档循环完整。
- P1：移动端双击三档循环可用，且一次双击只切换一档。
- P2：Esc、文案、空白点击行为与本文一致。
- 不引入新的控制台报错；`npm run generate` 与 `cargo build --release` 通过。
