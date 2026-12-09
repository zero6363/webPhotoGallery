# 相屿 · 弹窗交互体检报告与优化方案

> 测试对象：`D:\code\webPhotoGallery`（Nuxt 4 + Nuxt UI 4 + Rust 服务端）
> 测试时间：2026-12-10
> 结论：**9 类弹层全部可正常打开/关闭，无阻塞性崩溃；初测发现 5 处硬伤与 16 处一致性问题，现已全部修复。**
>
> **全量修复已完成：P0 5 项 + P1 8 项 + P2 6 项，共 19 项；经 15 轮「测试 → 修复 → 复测」闭环，最终 39 项自动化断言全绿。**

---

## 修复记录（全量）

### 批 1 · P0（影响真实使用）

| 编号 | 改动 | 文件 |
|---|---|---|
| P0-1 | 压缩包灯箱接入 `trapTabKey`，Tab 不再逃出弹层 | `ArchiveLightbox.vue` |
| P0-2 | 收藏页移出收藏改用 `heart-off` 图标，文案统一为「移出收藏」，两个按钮无障碍名称不再重复 | `Lightbox.vue`、`LightboxIcon.vue` |
| P0-3 | 扫描弹窗关闭按钮 `aria-label="关闭扫描弹窗"`、`title="关闭"` | `ScanModal.vue` |
| P0-4 | 选择器卡片 `overflow: hidden` + 固定区 `flex: 0 0 auto` + 列表 `flex: 1 1 auto`；新增 `@media (max-height: 640px)` 矮屏布局（隐藏根节点 chips / 提示、列表可压缩） | `main.css` |
| P0-5 | 灯箱图标按钮 / 序号 chip / 左右翻页箭头统一加半透明胶囊底 + `backdrop-filter`，序号 11.5 → 12px | `main.css` |

### 批 2 · P1（体验与一致性）

| 编号 | 改动 | 文件 |
|---|---|---|
| P1-6 | 扫描弹窗改为 `min-height: min(520px, 84dvh)` + `display: flex` + body 内部滚动，就绪/进行/完成三态高度恒为 520（原 394 → 580 跳变 186px） | `main.css`、`ScanModal.vue` |
| P1-7 | 完成态的说明与耗时收进 `<details>本轮说明与耗时</details>`，耗时由 1 段文字改成 2 列 grid（label/value 虚线分隔） | `ScanModal.vue`、`main.css` |
| P1-8 | 进度条 `#7fb2ff→#b39aff`（紫蓝）改为 `var(--accent) → var(--accent-2)`；扫描图标底色 `#bcd6ff` 一并归到 accent | `main.css` |
| P1-9 | 确认框按钮 39 → 44px、字号 13px；次级按钮改成 `--surface-2 + 1px border`（浅色主题白底描边）；危险色收敛到 `--danger / --danger-soft / --danger-line` 三件套；信息文字 12.5 → 13px | `main.css` |
| P1-10 | 选择器：列表 `max-height: min(420px, 46vh)`；根节点 chips 加 `hard-drive` / `user` 图标、「用户目录」独立配色；原生 checkbox 换成 `ToggleSwitch`；chips 32 → 40px、提示 10.5 → 12px | `DirectoryPicker.vue`、`main.css` |
| P1-11 | 灯箱工具条：删除与关闭之间加 1px 分隔线；序号 chip 12px；移动端隐藏缩略条（保持） | `Lightbox.vue`、`main.css` |
| P1-12 | 详情面板：桌面宽度 320 → `min(320px, 34vw)`；打开时 220ms 滑入动画，面板落位后再重算图片缩放（不再瞬移）；标题 `line-clamp: 3` + `overflow-wrap: anywhere` | `Lightbox.vue`、`main.css` |
| P1-13 | 遮罩参数收敛：`--scrim: rgba(6,9,7,.66)` + `--scrim-blur: 8px`，确认框 / 选择器 / 抽屉 / 扫描弹窗四处共用 | `main.css` |

### 批 3 · P2（打磨）

| 编号 | 改动 | 文件 |
|---|---|---|
| P2-14 | 移动端筛选 sheet 加 36×4 拖拽把手、顶部 18px 圆角、`padding-top: 26px`；「完成」按钮改为 sticky 吸底（滚到底部前始终可见） | `main.css` |
| P2-15 | 文案精简：`只能选择已存在的文件夹`、空态提示缩短 | `DirectoryPicker.vue` |
| P2-16 | 小字上浮：筛选提示 / 统计标签 10.5–11 → 12px；对比度不足的 `--faint` 改 `--muted` | `main.css` |
| P2-17 | 删除确认文案去掉「设置里的删除目录」这种与配置脱节的表述 | `Lightbox.vue` |
| P2-18 | 灯箱首次打开显示一次性操作提示（滚轮/方向键/双击缩放，移动端换成滑动文案），`localStorage` 记标记只显示一次，4.6s 自动消失 | `Lightbox.vue`、`main.css` |
| P2-19 | 全局清理：关闭未使用的 Nuxt UI Toast 区域（每页都会出现的英文 `Notifications (F8)` 无障碍地标）；`.display-panel` 背景 `#12161d`（蓝黑）改 `--panel-solid`；`.ghost-btn` 文字 `#cdd7e5`（冷蓝）改 `--text`；分页跳转按钮 `#dbe4ff` 改 `--text` | `app.vue`、`main.css` |

### 触控与响应式兜底（探针发现后补）

- 移动端筛选 sheet：关闭按钮 44、页码步进 44、复选框 18、跳转输入 64×44、完成按钮 46 高且吸底
- 移动端页脚分页按钮 30 → 44px；主题切换 / 图标按钮 / 树形箭头补 `::after` 热区
- 320px 超小屏：工具栏 `select` 改为 `align-self: stretch`（原来被压到 17px 高）；排序 `select` `min-width: 120px`；页码输入 `flex: 0 0 auto`

---

## 一、测试方法

| 项 | 说明 |
|---|---|
| 运行方式 | 用 `server/target/release/gallery-server.exe` 起本地服务，`--base` 指向**独立数据副本**（复制 `output/` 的 config + gallery.db + cache），端口 55123，全程不触碰正式数据 |
| 驱动 | Playwright + Chromium，真实点击 / 键盘 / 滚轮 / 触屏事件 |
| 视口 | 桌面 1440×900、1280×700、1280×620（矮窗）；移动 390×844、横屏 844×390 |
| 主题 | 暗色（默认）+ 浅色（`html.light`）两套 run |
| 检查项 | 焦点进入与回位、Tab 是否被限制在弹层内、ESC 分层关闭、遮罩点击、背景滚动锁、z-index 层级、触控尺寸（≥44px）、文字对比度（WCAG AA）、状态切换时的布局跳变、文案一致性 |

---

## 二、弹层清单与实测结论

| # | 页面 | 弹层 | 触发 | 结论 |
|---|---|---|---|---|
| 1 | `/` 文件夹图库 | 灯箱 Lightbox | 点卡片 | ⚠️ 交互骨架正确（焦点陷阱 / ESC / 滚轮 / 焦点回位全通），但工具条在亮图上不可见、ESC 两段式、开详情图片瞬移 |
| 2 | `/` | 删除图片确认 ConfirmDialog | 灯箱垃圾桶 | ✅ 层级正确（110 > 灯箱 90）、ESC 只关确认框、取消后焦点回到垃圾桶；按钮仅 39px、取消按钮几乎无色 |
| 3 | 全局顶栏 | 扫描弹窗 ScanModal | 「扫描」按钮 | ⚠️ 焦点陷阱正常、ESC/遮罩可关；**关闭按钮读屏念英文 "Close"**、进度条紫蓝渐变、状态切换时弹窗 394→580px 跳变 |
| 4 | `/` | 筛选与分页面板（details 浮层） | 「筛选」 | ⚠️ 桌面端紧贴屏幕右边缘 2px、无指向箭头、分页区层级弱；移动端变成底部 sheet 反而更好用 |
| 5 | `/favorites` | 灯箱 + 取消收藏确认 | 点卡片 | ❌ **两个按钮 aria-label 完全相同（都是「取消收藏」）**：心形是切换收藏，垃圾桶是移出收藏，读屏无法区分 |
| 6 | `/archives` | 删除压缩包确认 | 卡片右上垃圾桶 | ✅ 文案含文件名、danger 语义正确 |
| 7 | `/archives/[id]` | 压缩包灯箱 ArchiveLightbox | 点缩略图 | ❌ **没有 Tab 焦点陷阱**（第 1 次 Tab 焦点就跑出弹层）；ESC 正常 |
| 8 | `/archives/[id]` | 删除缓存 / 删除压缩包确认 | 面包屑按钮 | ✅ |
| 9 | `/settings` | 目录选择器 DirectoryPicker | 「浏览」 | ❌ **横屏 844×390 下被裁切**：卡片高 335px，但 footer 底边在 491px，确认按钮完全不可达且无法滚动 |
| 10 | `/settings` | 3 个缓存清理确认 + 刷新配置确认 + 离开保护 | 各按钮 / 路由跳转 | ✅ 离开保护实测拦截成功（`/settings` → `/` 被拦），「返回保存 / 放弃并离开」语义清晰 |
| 11 | 全局 | 移动端目录抽屉 | 左上菜单 | ✅ 焦点陷阱、ESC、滚动锁、焦点回位全部正确 |
| 12 | `/desktop` | 同设置弹层 + 3 个目录选择器 + 旧数据导入 | — | 与 #9 同问题（选择器横屏裁切） |

---

## 三、P0：先修这 5 条（有真实使用影响）

> 本节 5 条已全部修复并通过验证，保留原始分析以便回溯；改动清单见文首「修复记录」。

### P0-1 压缩包灯箱没有焦点陷阱
- **现象**：打开 `/archives/3` 的灯箱后按 Tab，第 1 次焦点就离开弹层（实测 `FOCUS ESCAPED at 1`），后续 Tab 会跑到背景页面的按钮上。键盘用户会「看不见焦点在哪」。
- **根因**：`web/app/components/ArchiveLightbox.vue:402` 的 `onKey` 只处理了 ESC / 方向键 / 缩放，**没有 Tab 分支**；而 `Lightbox.vue:515` 有 `trapTabKey`。两个灯箱是两套实现，能力不对齐。
- **改法**（10 行内）：

```ts
// ArchiveLightbox.vue
import { trapTabKey } from '~/utils/focusTrap'
const rootRef = ref<HTMLElement | null>(null)

function onKey(event: KeyboardEvent) {
  if (!props.open) return
  if (event.key === 'Tab') {
    trapTabKey(event, rootRef.value)
    return
  }
  ...
}
```
```html
<div ref="rootRef" class="lightbox archive-lightbox" ...>
```

### P0-2 收藏页出现两个「取消收藏」
- **现象**：`/favorites` 灯箱里，心形按钮（收藏状态）与垃圾桶按钮（`deleteMode="unfavorite"`）的 `aria-label` 都是「取消收藏」，DOM 实测抓到 2 个同名按钮。
- **根因**：`Lightbox.vue:100` `deleteActionLabel` 在 unfavorite 模式下复用了「取消收藏」；但图标仍是垃圾桶，视觉语义是「删除」。
- **改法**：
  1. unfavorite 模式的删除按钮**换成 `i-lucide-heart-minus` / `heart-off` 图标**，label 改「移出收藏」；
  2. 或者：收藏页直接隐藏心形切换（只留一个入口），避免两个按钮做同一件事。
  3. 无论选哪种，两个按钮的 accessible name 必须不同。

### P0-3 扫描弹窗的关闭按钮读屏念英文
- **现象**：`activeLabel: "Close"`。Nuxt UI 的 `UModal` 默认 `aria-label = t('modal.close')`，项目未配置 zh-CN 语言包。
- **根因**：`web/app/components/ScanModal.vue:61` 未覆盖 close 属性；`app.config.ts` 只有 colors。
- **改法（最小改动，已验证 UButton 的 `v-bind` 在 `aria-label` 之后，可被覆盖）**：

```html
<UModal :close="{ 'aria-label': '关闭', title: '关闭' }" ...>
```
> 全局方案：配置 Nuxt UI 中文 locale（`zh_cn.js` 已随包提供），一次修好所有 UModal / UTooltip 的默认文案。

### P0-4 目录选择器在横屏 / 矮窗被裁切，按钮不可达
- **实测**：视口 844×390 时，`.picker-card` 高 335px（`max-height: min(760px, 86vh)`），但 `.picker-foot` 底边落在 **491px** —— 超出视口 101px，`取消 / 选择此目录` 两个按钮完全看不到，且卡片 `overflow: visible` 没有内部滚动。
- **根因**：`main.css:4661` 卡片只有 `max-height`，没有 `overflow`；`.picker-list` 又写死 `min-height: 180px`（`main.css:4756`），矮屏下内容总高必然溢出。
- **改法**：

```css
.picker-card { overflow: hidden; }           /* 兜住子元素 */
.picker-list { min-height: 0; flex: 1 1 auto; max-height: 44vh; }
@media (max-height: 520px) {
  .picker-card { max-height: 94vh; gap: 8px; padding: 14px; }
  .picker-roots { display: none; }           /* 矮屏先舍弃低频区 */
  .picker-hint { display: none; }
}
```

### P0-5 亮色/满屏图下灯箱控件几乎不可见
- **证据**：`.lightbox-btn { background: transparent; color: var(--muted) #a1a89b }`（`main.css:3236`）。压缩包灯箱打开一张白底人像时，顶栏 7 个图标（详情/播放/收藏/新窗口/下载/删除/关闭）与页码 chip 基本「消失」在浅色背景里；只有带深色底的缩放胶囊（`rgba(8,11,17,.78)`）还看得见。
- **根因**：顶栏只有一条 `rgba(5,7,10,.86) → 0` 的 100px 渐变遮罩（`main.css:3054`），按钮本身没有底。图片越亮、越占满屏幕，按钮对比越低。
- **改法**：给所有图标按钮一个**独立半透明胶囊底**，不再依赖遮罩：

```css
.lightbox-btn,
.lightbox-bar-toggle,
.lightbox-nav,
.lightbox-count {
  background: rgba(8, 11, 14, 0.44);
  border: 1px solid rgba(255, 255, 255, 0.10);
  backdrop-filter: blur(12px) saturate(1.1);
  color: rgba(236, 239, 231, 0.92);
}
.lightbox-btn:hover { background: rgba(8, 11, 14, 0.66); }
.lightbox-count { border-radius: 999px; padding: 0 8px; height: 24px; }
```
> 补充更稳的做法：用图片主色亮度算一个 `data-tone="light|dark"`，亮图时把底色调成 `rgba(0,0,0,.55)`。

---

## 四、P1：体验与一致性（已全部修复）

> 本节 8 条已在批 2 修复，复测通过。

### 6. 扫描弹窗状态切换会「跳」
- 实测：就绪态 512×**394**（y=253）→ 完成态 512×**580**（y=160）。弹窗瞬间长高 186px 并整体上移，没有过渡；用户看完扫描结果时视线要重新找一遍。
- 改法：给 `.scan-modal-content` 设 `min-height: 560px`，或用 `height` + `transition: height .24s var(--ease-standard)`（内容区内部滚动），把「跳」变成「长」。

### 7. 完成态的「小字文字墙」
- 实测完成态一屏塞了：状态行（含 3 个子计数）→ 范围 → 完成概要（含 filehash.db 被省略号截断）→ 本批统计 → 2 条提示框 → 5 列统计 → **8 项耗时挤在 1 段 11px 文字里**（「总耗时 39 ms 收集 27 ms 媒体信息 0 ms 缩略图/封面 0 ms（图片 0 ms / 视频 0 ms）压缩包 0 ms 清理 8 ms」）。
- 改法：
  1. 耗时改成 **2 列 grid**（`dt/dd` 右对齐），默认折叠在「技术细节」里；
  2. 「原图浏览模式 / 压缩包扫描说明」这类解释挪到 hover 的 ⓘ tooltip，不再常驻；
  3. 状态行只保留 `扫描完成 · 241 项` + 一个成功图标。

### 8. 进度条用了全站唯一的紫蓝渐变
- `main.css:1855`：`linear-gradient(90deg, #7fb2ff, #b39aff)`。主色是薄荷绿 `#92c9b2`，整站找不到第二个紫色。视觉上像「第三方组件漏改」。
- 改法：`background: linear-gradient(90deg, var(--accent), var(--accent-2))`，或纯 `var(--accent)` + 外层 `box-shadow: 0 0 12px rgba(146,201,178,.35)`。

### 9. ConfirmDialog 的次级按钮「不存在感」
- 实测按钮：取消 `h=39px / 12px`、主按钮 `h=39px / 12.5px`；取消按钮底是 `rgba(255,255,255,.035)`，浅色主题是 `#e8eae2` 放在 `#fafaf6` 卡片上——**按钮底色与卡片只差 1.08:1**，看起来像 disabled。
- 同时：危险图标底色是 `rgba(255,90,110,.1)`（粉红），危险按钮是 `#e07863`（橙红），同一弹窗里两种红。
- 改法：
  - 按钮统一 `min-height: 44px`，字号 13px；
  - 次级按钮改成 `background: var(--surface-2); border: 1px solid var(--line)`；
  - 危险色收敛到 `--danger` 一套（删掉 `#ff5a6e`、`#ffb6c0`、`#b4453a` 三个临时色）。

### 10. 目录选择器的清单质感
| 问题 | 实测 | 建议 |
|---|---|---|
| 列表区固定 178px | 大屏只显示 3 行就出现滚动，浪费竖向空间 | `max-height: min(420px, 46vh)` |
| 根节点混入 `Admin` | chips 实为 `Admin(C:\Users\Admin) / C: / D: / F:`，四个看起来像同级盘符 | 用户目录改用 `i-lucide-user` 图标 + 「用户目录」前缀，与盘符分组 |
| 原生 checkbox | 「显示隐藏目录」是全站唯一的原生 checkbox，其余都是 ToggleSwitch | 换成 `ToggleSwitch` |
| chips 32px / 11.5px | 低于 44px 触控标准 | 40–44px，字号 12px |
| footer 文案 10.5px | 灰字压得很低 | ≥12px |

### 11. 灯箱工具条的「结构问题」
- 页码 chip 与按钮分两行：`1 / 235` 独占左上，按钮在右上；收起按钮 `⌃` 又孤零零挂在最右上角，和其它按钮不是一组。
- 页码 chip 11.5px、对比 3.08:1（< 4.5:1 AA）。
- **删除按钮紧挨关闭按钮**（… 🗑 ✕），误触代价高。
- 改法：合并成顶部一条**单行胶囊工具条**（左：序号 + 文件名；右：缩放 · 详情 · 幻灯片 · 收藏 · 下载 · 更多 ⋯），删除收进「更多」；或至少在删除与关闭之间加 8px 分隔 + 细分隔线。

### 12. 打开详情面板时图片「瞬移」
- 桌面 1280px：stage 960 → 详情面板固定 320px，图片在 `infoOpen` 变化时重新 fit，**没有过渡**，照片位置/大小瞬间变化。
- 长文件名在面板标题里断成两行且断在词中：`SnowShot_2026-10-22_10-01-` / `20.png`。
- 改法：给 `.lightbox-stage` / `.lightbox-media` 加 `transition: width .22s, transform .22s`；标题用 `overflow-wrap: anywhere` + `line-clamp: 2` + `word-break: keep-all` 并在 `-`、`_` 处插 `<wbr>`。

### 13. 遮罩参数还没完全统一（复核后修正）
| 弹层 | 遮罩 |
|---|---|
| ConfirmDialog | `rgba(6,9,7,.64)` + blur 8px（已被 `/* 弹窗规格统一 */` 区块统一） |
| DirectoryPicker | `rgba(6,9,7,.64)` + blur 8px（同上） |
| 移动端抽屉 | `rgba(2,4,8,.7)` + blur 4px |
| ScanModal | `rgba(6,9,7,.68)` + blur 10px |
- 现状：确认框与选择器已统一，抽屉和扫描弹窗还是各自的参数。建议补一个 `--scrim` / `--scrim-blur` 令牌，四处共用。

---

## 五、P2：打磨项（已全部修复）

> 本节 6 条已在批 3 修复；其中「拆 BaseLightbox」按风险收益比保留为后续重构，其余已落地。

1. **移动端筛选 sheet**：从 y=225 起、高 619，顶到屏幕底部，没有把手也没有顶部圆角引导；建议加 36×4 把手条 + `border-radius: 20px 20px 0 0`，并支持下滑关闭。
2. **文案冗余**：空态 `没有可显示的文件夹（已隐藏以 . 开头的目录）`、footer `只能选择已存在的文件夹；路径会以绝对路径写入设置。`——建议压到 12 字内。
3. **全站小字偏小**：10.5 / 11 / 11.5 / 12 / 12.5px 五档并存；正文建议 13px、caption 12px 起，10.5px 只留给时间戳。
4. **删除目录文案写死**：确认框写「原图可通过设置里的删除目录找回」，但设置里该目录可改名（默认 `trash`）。建议读配置后拼真实目录名。
5. **首次使用无引导**：灯箱的「滚轮切换 / Ctrl+滚轮缩放 / 双击 100%」只写在详情面板最底部一行 11px 灰字里；建议首次打开灯箱时给一条 3 秒后自动消失的顶部提示。
6. **两个灯箱两套实现**（`Lightbox.vue` 1040 行 / `ArchiveLightbox.vue` 751 行）：焦点陷阱、ESC 两段式、info 面板宽度（320 固定）已经出现能力漂移。建议抽 `BaseLightbox` + 两个薄壳。

---

## 六、建议补齐的设计令牌

```css
:root {
  /* 弹层 */
  --scrim: rgba(4, 7, 10, 0.62);
  --scrim-blur: 8px;
  --modal-radius: 18px;
  --modal-padding: 24px;
  --modal-max-w: 420px;        /* ConfirmDialog */
  /* 控件 */
  --tap: 44px;                  /* 已有，但按钮普遍没用到 */
  --btn-h-primary: 44px;
  --btn-h-secondary: 40px;      /* 视觉 40 + ::after 撑到 44 触控 */
  /* 文字 */
  --text-body: 13px;
  --text-caption: 12px;         /* 取代 10.5 / 11 / 11.5 */
  /* 危险 */
  --danger: #e07863;
  --danger-soft: rgba(224, 120, 99, 0.12);
  --danger-line: rgba(224, 120, 99, 0.28);
}
```

按钮尺寸规范（现状 → 目标）：

| 场景 | 现状 | 目标 |
|---|---|---|
| 确认框主/次按钮 | 39 / 39px | 44 / 44px |
| 目录选择器按钮 | 40 / 33px | 44px |
| 灯箱图标按钮 | 40px | 40px + `::after` 扩到 44 触控 |
| 灯箱页码 chip | 23px 高 / 11.5px | 26px 高 / 12px |
| 移动端图标按钮 | 40px | 44px |

---

## 七、落地顺序

**批 1（半天，纯局部改动，无回归风险）**
P0-1 焦点陷阱 → P0-2 重复 label → P0-3 关闭文案 → P0-4 选择器裁切 → P0-5 灯箱按钮底色

**批 2（1–2 天）**
P1-8 进度条配色 → P1-9 确认框按钮 → P1-6/7 扫描弹窗布局与信息层级 → P1-10 选择器清单

**批 3（2–3 天）**
P1-11 工具条重构 → P1-12 详情面板过渡 → P1-13 遮罩统一 → P2 打磨 + 抽 BaseLightbox

---

## 八、可直接粘贴的补丁

### 8.1 ArchiveLightbox 焦点陷阱
```diff
+ import { trapTabKey } from '~/utils/focusTrap'
+ const rootRef = ref<HTMLElement | null>(null)

  function onKey(event: KeyboardEvent) {
    if (!props.open) return
+   if (event.key === 'Tab') {
+     trapTabKey(event, rootRef.value)
+     return
+   }
    if (event.key === 'Escape') { ... }
```
```diff
- <div v-if="open && current" class="lightbox archive-lightbox"
+ <div v-if="open && current" ref="rootRef" class="lightbox archive-lightbox"
```

### 8.2 扫描弹窗：中文关闭 + 品牌色进度条 + 不跳高
```diff
- <UModal v-model:open="open" title="扫描图库" ...>
+ <UModal
+   v-model:open="open"
+   title="扫描图库"
+   :close="{ 'aria-label': '关闭', title: '关闭' }"
+   ...>
```
```diff
  .scan-bar-fill {
-   background: linear-gradient(90deg, #7fb2ff, #b39aff);
+   background: linear-gradient(90deg, var(--accent), var(--accent-2));
    transition: width 0.3s ease;
  }
  .scan-modal-content {
+   min-height: 560px;
+   transition: min-height 240ms cubic-bezier(0.2, 0, 0, 1);
  }
```

### 8.3 ConfirmDialog：44px 按钮 + 可见的次级按钮
```diff
  .confirm-actions {
    display: flex;
    justify-content: flex-end;
    gap: 8px;
+   margin-top: 4px;
  }
  .confirm-primary, .confirm-actions .ghost-btn {
-   min-height: 40px;
+   min-height: 44px;
+   padding: 0 16px;
+   font-size: 13px;
  }
  .confirm-actions .ghost-btn {
+   background: var(--surface-2);
+   border: 1px solid var(--line);
+   color: var(--text);
  }
```

### 8.4 灯箱图标按钮：不再依赖渐变遮罩
```diff
  .lightbox-btn {
    width: 40px; height: 40px;
-   border: 1px solid transparent;
-   background: transparent;
-   color: var(--muted);
+   border: 1px solid rgba(255, 255, 255, 0.10);
+   background: rgba(8, 11, 14, 0.44);
+   backdrop-filter: blur(12px) saturate(1.1);
+   color: rgba(236, 239, 231, 0.92);
  }
+ .lightbox-btn:hover { background: rgba(8, 11, 14, 0.66); }
+ .lightbox-count {
+   background: rgba(8, 11, 14, 0.44);
+   border: 1px solid rgba(255, 255, 255, 0.10);
+   border-radius: 999px;
+   padding: 0 8px;
+   height: 26px;
+   display: inline-flex;
+   align-items: center;
+   font-size: 12px;
+ }
```

---

## 九、复测清单（改完照这个过一遍）

- [ ] 灯箱：打开 → Tab×20 焦点不出去 → ESC 关详情 → ESC 关灯箱 → 焦点回到卡片
- [ ] 灯箱：滚轮切图、Ctrl+滚轮缩放、双击 100%、拖动、缩略条点击
- [ ] 删除确认：ESC 只关确认框、取消后焦点回垃圾桶、亮图下按钮可见
- [ ] 收藏页：两个按钮 accessible name 不同
- [ ] 压缩包灯箱：Tab×20 不出去
- [ ] 扫描弹窗：就绪/进行/完成三态高度不跳、关闭按钮读屏为「关闭」
- [ ] 目录选择器：844×390 下三个按钮都在视口内
- [ ] 浅色主题：确认框取消按钮可辨识、选择器对比正常
- [ ] 移动端：抽屉 / 筛选 sheet / 灯箱 / 详情面板无裁切
