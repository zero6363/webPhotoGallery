/* 相册前端逻辑 */
"use strict";

// 接口返回 401（密码已变更 / 会话失效）时跳转到登录页
const _origFetch = window.fetch.bind(window);
window.fetch = async (...args) => {
  const r = await _origFetch(...args);
  if (r.status === 401) { location.href = "/login"; throw new Error("unauthorized"); }
  return r;
};

const $ = (id) => document.getElementById(id);
const grid = $("grid"), sentinel = $("sentinel");
const isMobile = () => window.matchMedia("(max-width: 768px)").matches;

const S = {
  view: "all",        // all | image | video | live | timeline | groups
  folder: null,       // 目录树选中的文件夹路径（含子目录）
  treeMode: true,     // 目录树筛选使用前缀匹配
  search: "",         // 文件名搜索关键字
  ym: "",             // 时间线跳转的年月（YYYY-MM）
  tlGroup: localStorage.getItem("gallery.tlGroup") || "month", // 时间线分组粒度 day|month|year，默认按月
  sort: "mtime",      // mtime 修改时间（默认）| name 文件名
  treeInclude: localStorage.getItem("gallery.treeInclude") !== "0", // 目录树点击是否含子目录
  selectMode: false,  // 列表多选模式
  selected: new Set(),// 已选中的媒体 id
  items: [],          // 当前已加载的媒体
  offset: 0, limit: 50, total: 0,
  busy: false, done: false,
  lbIdx: -1,
};

const esc = (s) => String(s).replace(/&/g, "&amp;").replace(/</g, "&lt;")
  .replace(/>/g, "&gt;").replace(/"/g, "&quot;");

const fmtSize = (n) => {
  if (n === undefined || n === null) return "";
  if (n < 1024) return n + " B";
  if (n < 1048576) return (n / 1024).toFixed(1) + " KB";
  if (n < 1073741824) return (n / 1048576).toFixed(1) + " MB";
  return (n / 1073741824).toFixed(2) + " GB";
};
const fmtDur = (d) => {
  if (!d) return "";
  const s = Math.round(d);
  return Math.floor(s / 60) + ":" + String(s % 60).padStart(2, "0");
};
const fmtDate = (t) => {
  if (!t) return "未知时间";
  const d = new Date(t.replace(" ", "T"));
  if (isNaN(d)) return t.slice(0, 10);
  const wk = "日一二三四五六"[d.getDay()];
  return `${d.getFullYear()}年${d.getMonth() + 1}月${d.getDate()}日 · 周${wk}`;
};

function toast(msg, ms = 2200) {
  const t = $("toast");
  t.textContent = msg;
  t.classList.remove("hidden");
  clearTimeout(t._tm);
  t._tm = setTimeout(() => t.classList.add("hidden"), ms);
}

/* ---------------- 初始化 ---------------- */

(async function init() {
  try {
    const cfg = await (await fetch("/api/config")).json();
    S.limit = cfg.page_size || 50;
    if (cfg.has_ffmpeg === false) {
      toast("未检测到系统 ffmpeg：视频封面与时长不可用，图片浏览不受影响", 5000);
    }
  } catch (e) { /* 用默认值 */ }

  initCols();
  initTlBar();
  fetchTree();
  loadMore();
  syncTopbarH();
  window.addEventListener("resize", syncTopbarH);
})();

/* 顶栏两行高度动态同步（侧栏贴顶定位依赖 --topbar-h） */
function syncTopbarH() {
  document.documentElement.style.setProperty("--topbar-h", $("topbar").offsetHeight + "px");
}

/* ---------------- 列数滑块与文件名搜索 ---------------- */

function initCols() {
  const slider = $("colSlider");
  let cols = parseInt(localStorage.getItem("gallery.cols") || "5", 10);
  if (!(cols >= 2 && cols <= 10)) cols = 5;
  slider.value = cols;
  const apply = () => {
    document.documentElement.style.setProperty("--cols", cols);
    $("colLabel").textContent = cols + " 列";
    localStorage.setItem("gallery.cols", String(cols));
  };
  slider.addEventListener("input", () => { cols = +slider.value; apply(); });
  apply();
}

let searchTimer = null;
$("searchInput").addEventListener("input", (e) => {
  clearTimeout(searchTimer);
  const v = e.target.value.trim();
  $("searchClear").classList.toggle("hidden", !v);
  searchTimer = setTimeout(() => {
    if (S.search !== v) { S.search = v; applyView(); }
  }, 350);
});
$("searchClear").addEventListener("click", () => {
  $("searchInput").value = "";
  $("searchClear").classList.add("hidden");
  if (S.search) { S.search = ""; applyView(); }
  $("searchInput").focus();
});

/* 排序：修改时间（默认）/ 文件名 / 文件大小；升序降序可切换；时间线固定按拍摄时间 */
$("sortSel").value = S.sort = localStorage.getItem("gallery.sort") || "mtime";
$("sortSel").addEventListener("change", (e) => {
  S.sort = e.target.value;
  localStorage.setItem("gallery.sort", S.sort);
  applyView();
});
S.sortDir = localStorage.getItem("gallery.sortDir") === "asc" ? "asc" : "desc";
const syncSortDirBtn = () => { $("sortDir").textContent = S.sortDir === "asc" ? "升序 ▴" : "降序 ▾"; };
syncSortDirBtn();
$("sortDir").addEventListener("click", () => {
  S.sortDir = S.sortDir === "asc" ? "desc" : "asc";
  localStorage.setItem("gallery.sortDir", S.sortDir);
  syncSortDirBtn();
  applyView();
});

/* 目录树点击是否包含子文件夹 */
$("treeChk").checked = S.treeInclude;
$("treeChk").addEventListener("change", (e) => {
  S.treeInclude = e.target.checked;
  localStorage.setItem("gallery.treeInclude", S.treeInclude ? "1" : "0");
  if (S.folder) applyView();  // 有目录筛选时立即生效
});

/* ---------------- 视图切换与加载 ---------------- */

function resetGrid() {
  grid.innerHTML = "";
  S.items = []; S.offset = 0; S.total = 0; S.busy = false; S.done = false;
  tlLastKey = null; tlSection = null;
  setSelectMode(false);
  // 时间线/分组模式下外层容器是普通块流，避免多列碎片化布局错乱
  grid.classList.toggle("timeline-mode", S.view === "timeline");
  grid.classList.toggle("flow-mode", S.view === "groups");
  $("empty").classList.add("hidden");
  $("folderBar").classList.toggle("hidden", !S.folder);
  $("selToggle").classList.toggle("hidden", S.view === "groups");
  if (S.folder) {
    $("folderName").textContent = S.folder;
    $("folderName").title = S.folder;
  }
}

function applyView() {
  resetGrid();
  $("tlBar").classList.toggle("hidden", S.view !== "timeline");
  if (S.view === "groups") loadFolders(); else loadMore();
  highlightTree();
}

/* 时间线跳转某年/某月（年月下拉，全平台可用，含数量显示） */
let TL_YEARS = [];

async function initTlBar() {
  try {
    TL_YEARS = await (await fetch("/api/months")).json();
  } catch (e) { return; }
  const ySel = $("tlYear");
  ySel.innerHTML = `<option value="">全部年份</option>` +
    TL_YEARS.map(y => `<option value="${y.year}">${y.year}年 · ${y.count} 项</option>`).join("");
  syncTlSelection();
}

function syncMonthOptions() {
  const y = $("tlYear").value, mSel = $("tlMonthSel");
  const rec = TL_YEARS.find(t => t.year === y);
  mSel.disabled = !y || !rec;
  mSel.innerHTML = `<option value="">整年</option>` +
    (rec ? rec.months.map(m =>
      `<option value="${m.m}">${parseInt(m.m, 10)}月 · ${m.count} 项</option>`).join("") : "");
}

function syncTlSelection() {
  const parts = S.ym ? S.ym.split("-") : ["", ""];
  $("tlYear").value = parts[0] || "";
  syncMonthOptions();
  if (parts[1]) $("tlMonthSel").value = parts[1];
}

$("tlYear").addEventListener("change", () => {
  syncMonthOptions();
  const y = $("tlYear").value, m = $("tlMonthSel").value;
  S.ym = y ? (y + (m ? "-" + m : "")) : "";
  applyView();
});
$("tlMonthSel").addEventListener("change", () => {
  const y = $("tlYear").value, m = $("tlMonthSel").value;
  S.ym = y ? (y + (m ? "-" + m : "")) : "";
  applyView();
});
$("tlLatest").addEventListener("click", () => {
  $("tlYear").value = ""; syncMonthOptions();
  if (S.ym) { S.ym = ""; applyView(); }
});

/* 时间线分组粒度：按日 / 按月（默认）/ 按年 */
if (!["day", "month", "year"].includes(S.tlGroup)) S.tlGroup = "month";
$("tlGroup").value = S.tlGroup;
$("tlGroup").addEventListener("change", (e) => {
  S.tlGroup = e.target.value;
  localStorage.setItem("gallery.tlGroup", S.tlGroup);
  applyView();
});

function setActiveTab(view) {
  document.querySelectorAll("#tabs button").forEach(b =>
    b.classList.toggle("active", b.dataset.view === view));
}

$("tabs").addEventListener("click", (e) => {
  const btn = e.target.closest("button[data-view]");
  if (!btn) return;
  if (S.view === btn.dataset.view) {
    S.folder = null; // 重复点击同一 tab 清除目录筛选
    applyView();
    return;
  }
  setActiveTab(btn.dataset.view);
  S.view = btn.dataset.view;
  // 切换 tab 保留左侧目录筛选（后端支持 view+folder 组合查询）；
  // 仅收藏/分组视图不支持目录条件，需要清除
  if (S.view === "favorite" || S.view === "groups") S.folder = null;
  refreshTreeCounts();  // 目录树计数跟随当前 tab（如图片 40、视频 60）
  applyView();
});

/* 目录筛选条 */
$("folderClear").addEventListener("click", () => {
  S.folder = null;
  applyView();
});

/* 翻页 */
function updatePager() {
  const totalPages = Math.max(1, Math.ceil(S.total / S.limit));
  const cur = Math.min(totalPages, Math.max(1, Math.ceil(S.items.length / S.limit)));
  $("pgInfo").textContent = `${cur} / ${totalPages}`;
  $("pgPrev").disabled = cur <= 1;
  $("pgNext").disabled = S.items.length >= S.total || S.view === "groups";
}

async function jumpPage(p) {
  if (S.view === "groups") return;
  const totalPages = Math.max(1, Math.ceil(S.total / S.limit));
  p = Math.min(Math.max(1, p), totalPages);
  resetGrid();
  S.offset = (p - 1) * S.limit;
  window.scrollTo({ top: 0 });
  await loadMore();
  updatePager();
}
$("pgPrev").addEventListener("click", () => {
  const cur = Math.max(1, Math.ceil(S.items.length / S.limit));
  jumpPage(cur - 1);
});
$("pgNext").addEventListener("click", () => {
  const cur = Math.max(1, Math.ceil(S.items.length / S.limit));
  jumpPage(cur + 1);
});

async function loadMore() {
  if (S.busy || S.done) return;
  S.busy = true;
  try {
    const view = S.view === "timeline" ? "timeline" : S.view;
    let url = `/api/photos?view=${view}&offset=${S.offset}&limit=${S.limit}`;
    if (S.folder) {
      url += `&folder=${encodeURIComponent(S.folder)}`;
      if (S.treeInclude) url += `&tree=1`;  // 勾选「含子目录」时按前缀匹配
    }
    if (S.search) url += `&search=${encodeURIComponent(S.search)}`;
    if (S.view === "timeline") {
      if (S.ym) url += `&ym=${S.ym}`;
    } else {
      if (S.sort !== "mtime") url += `&sort=${S.sort}`;
      url += `&dir=${S.sortDir}`;  // 升序/降序
    }
    const r = await fetch(url);
    const d = await r.json();
    S.total = d.total;
    if (S.view === "timeline") appendTimeline(d.items);
    else appendItems(d.items, grid);
    S.offset += d.items.length;
    if (S.offset >= d.total || d.items.length === 0) S.done = true;
    updateCount();
    updatePager();
  } finally {
    S.busy = false;
    updateEmpty();
    maybeLoadMore();  // 加载后仍未触底则继续加载，直到填满一屏
  }
}

/* 兜底：内容不足一屏时 sentinel 始终可见，IntersectionObserver 不再触发，
   主动检测并继续加载（所有列表视图统一走这里） */
function maybeLoadMore() {
  if (S.busy || S.done || S.view === "groups") return;
  const r = sentinel.getBoundingClientRect();
  if (r.top < window.innerHeight + 600) loadMore();
}

function updateCount() {
  $("dbCount").textContent = S.view === "groups" ? "" : (S.total ? `${S.total} 项` : "");
}

function updateEmpty() {
  const has = grid.children.length > 0;
  $("empty").classList.toggle("hidden", has);
}

/* ---------------- 渲染 ---------------- */

function itemNode(it) {
  const el = document.createElement("div");
  el.className = "item";
  el.dataset.id = it.id;
  const ar = (it.w > 0 && it.h > 0) ? (it.w / it.h) : (it.type === "video" ? 4 / 3 : 1);
  el.style.aspectRatio = ar;
  let badges = "";
  if (it.type === "video") {
    badges += `<div class="play-icon"></div><div class="chip vid">${it.duration ? fmtDur(it.duration) : "视频"}</div>`;
  } else if (it.is_live) {
    badges += `<div class="chip live">实况</div>`;
  }
  el.innerHTML = `<img loading="lazy" decoding="async" src="/thumb/${it.id}" title="${esc(it.name)}">${badges}<div class="tick"></div>`;
  const img = el.querySelector("img");
  img.onload = () => {
    // 未入库尺寸的视频（如缺 ffprobe）：加载后按真实图片比例修正占位
    if (!it.w || !it.h) el.style.aspectRatio = `${img.naturalWidth} / ${img.naturalHeight}`;
    img.classList.add("loaded");
  };
  img.onerror = () => { el.classList.add("err"); img.remove(); };
  el.addEventListener("click", () => {
    if (S.selectMode) { toggleSel(it.id); return; }  // 多选模式：点选/取消
    const idx = S.items.findIndex(x => x.id === it.id);
    if (idx >= 0) openLB(idx);
  });
  return el;
}

function appendItems(items, container) {
  for (const it of items) {
    S.items.push(it);
    container.appendChild(itemNode(it));
  }
}

/* 时间线：服务端已按拍摄时间倒序，这里按所选粒度（日/月/年）分组渲染 */
let tlLastKey = null, tlSection = null;

function tlGroupKey(it) {
  const t = it.taken_at || "";
  if (!t) return "unknown";
  return t.slice(0, S.tlGroup === "year" ? 4 : S.tlGroup === "month" ? 7 : 10);
}

function tlGroupLabel(key) {
  if (key === "unknown") return "未知时间";
  if (S.tlGroup === "year") return `${key}年`;
  if (S.tlGroup === "month") {
    const [y, m] = key.split("-");
    return `${y}年${parseInt(m, 10)}月`;
  }
  return fmtDate(key);
}

function appendTimeline(items) {
  let cnt = 0, cntSpan = null;
  for (const it of items) {
    const key = tlGroupKey(it);
    if (key !== tlLastKey) {
      tlLastKey = key;
      cnt = 0;
      const head = document.createElement("div");
      head.className = "tl-head";
      head.innerHTML = `${esc(tlGroupLabel(key))}<span class="cnt"></span>`;
      cntSpan = head.querySelector(".cnt");
      const selAll = document.createElement("button");
      selAll.className = "tl-select-all";
      selAll.textContent = "全选本组";
      selAll.title = "多选模式下：选中该分组的全部内容（含未加载部分）";
      const dstr = key;
      const label = tlGroupLabel(key);
      selAll.addEventListener("click", async () => {
        if (!S.selectMode) return;
        try {
          const p = new URLSearchParams({ view: S.view });
          if (S.folder) { p.set("folder", S.folder); if (S.treeInclude) p.set("tree", "1"); }
          if (S.search) p.set("search", S.search);
          if (S.ym) p.set("ym", S.ym);
          p.set("date", dstr === "unknown" ? "unknown" : dstr);
          const ids = await (await fetch("/api/ids?" + p)).json();
          for (const id of ids) {
            S.selected.add(id);
            const node = grid.querySelector(`.item[data-id="${id}"]`);
            if (node) node.classList.add("selected");
          }
          updateSelBar();
          toast(`已选中 ${label} 的 ${ids.length} 项`);
        } catch (e) { toast("全选失败"); }
      });
      head.appendChild(selAll);
      grid.appendChild(head);
      tlSection = document.createElement("div");
      tlSection.className = "masonry tl-masonry";
      grid.appendChild(tlSection);
    }
    S.items.push(it);
    tlSection.appendChild(itemNode(it));
    cntSpan.textContent = `${++cnt} 项`;
  }
}

/* 分组视图：分组文件夹（groups_dir）下的子文件夹卡片 */
async function loadFolders() {
  const wrap = document.createElement("div");
  wrap.className = "cards";

  // 新建分组卡片
  const addCard = document.createElement("div");
  addCard.className = "card new-card";
  addCard.innerHTML = `<div class="cover new-cover">＋</div><div class="meta"><div class="name">新建分组</div><div class="sub">在分组文件夹下创建子文件夹</div></div>`;
  addCard.addEventListener("click", createGroup);
  wrap.appendChild(addCard);

  let groups = [];
  try { groups = await (await fetch("/api/groups")).json(); } catch (e) { /* ignore */ }
  for (const g of groups) {
    const c = document.createElement("div");
    c.className = "card";
    c.innerHTML = `
      <div class="cover">${g.cover ? `<img loading="lazy" src="/thumb/${g.cover}">` : ""}</div>
      <div class="meta">
        <div class="name" title="${esc(g.path)}">${esc(g.name)}</div>
        <div class="sub">${g.count} 项</div>
      </div>`;
    c.addEventListener("click", () => setFolder(g.path, true));
    wrap.appendChild(c);
  }
  grid.appendChild(wrap);
  updateCount();
  updatePager();
  updateEmpty();
}

async function createGroup() {
  const name = (prompt("输入新分组名称（将创建同名子文件夹）：") || "").trim();
  if (!name) return;
  const r = await fetch("/api/group/create", {
    method: "POST",
    headers: { "Content-Type": "application/json" },
    body: JSON.stringify({ name }),
  });
  if (!r.ok) { toast("创建失败：名称不能包含 \\/:*?\"<>| 等字符"); return; }
  toast("分组已创建：" + name);
  applyView();  // 先清空再重新加载分组卡片，避免重复显示
}

/* 无限滚动：到底自动加载下一页 */
new IntersectionObserver((ents) => {
  if (ents.some(e => e.isIntersecting) && S.view !== "groups") loadMore();
}, { rootMargin: "600px" }).observe(sentinel);

/* 滚动兜底（iOS 上部分场景 IntersectionObserver 不触发） */
window.addEventListener("scroll", () => maybeLoadMore(), { passive: true });

/* ---------------- 目录树 ---------------- */

async function fetchTree() {
  try {
    const tree = await (await fetch(`/api/tree?view=${S.view}`)).json();
    renderTree(tree);
  } catch (e) { /* ignore */ }
}

/* 切换顶部 tab 时只更新目录树各节点的计数（全部/图片/视频…分别统计），
   不重建整棵树，保留用户展开的节点与当前选中高亮 */
async function refreshTreeCounts() {
  try {
    const tree = await (await fetch(`/api/tree?view=${S.view}`)).json();
    const counts = new Map();
    (function walk(n) {
      counts.set(n.path || "", n.count || 0);
      // 叶子节点 children 可能是 {} 而不是数组，必须按数组判断，否则 walk 抛错被吞、计数永远不更新
      (Array.isArray(n.children) ? n.children : []).forEach(walk);
    })(tree);
    document.querySelectorAll(".node-row").forEach(r => {
      const el = r.querySelector(".node-count");
      // 当前 tab 下没有文件的目录按 0 显示；查不到就跳过会一直显示旧的总数
      if (el) el.textContent = counts.get(r.dataset.path) ?? 0;
    });
  } catch (e) { /* ignore */ }
}

function renderTree(root) {
  const el = $("tree");
  el.innerHTML = "";
  el.appendChild(treeNode(root, 0));
  highlightTree();
}

function treeNode(n, depth) {
  const wrap = document.createElement("div");
  wrap.className = "node";
  const hasKids = Array.isArray(n.children) && n.children.length > 0;
  const row = document.createElement("div");
  row.className = "node-row";
  row.dataset.path = n.path;
  row.innerHTML = `<span class="tw">${hasKids ? "▶" : ""}</span>` +
    `<span class="nm">${esc(n.name)}</span>` +
    `<span class="node-count">${n.count}</span>`;
  wrap.appendChild(row);

  if (hasKids) {
    const kids = document.createElement("div");
    kids.className = "node-children";
    for (const c of n.children) kids.appendChild(treeNode(c, depth + 1));
    wrap.appendChild(kids);
    if (depth === 0) wrap.classList.add("open"); // 根节点默认展开
    row.querySelector(".tw").addEventListener("click", (e) => {
      e.stopPropagation();
      wrap.classList.toggle("open");
    });
  }
  row.addEventListener("click", () => {
    if (hasKids && !wrap.classList.contains("open")) wrap.classList.add("open");
    setFolder(n.path || null, true);
  });
  return wrap;
}

function highlightTree() {
  document.querySelectorAll(".node-row").forEach(r =>
    r.classList.toggle("active", r.dataset.path === (S.folder || "")));
}

function setFolder(path, fromTree) {
  S.folder = path || null;
  S.treeMode = !!fromTree;
  if (S.view === "groups") { // 分组卡片视图不支持筛选，切回全部
    S.view = "all";
    setActiveTab("all");
  }
  applyView();
  if (isMobile()) closeSidebarMobile();
}

/* ---------------- 侧栏 / 顶栏 收起 ---------------- */

function closeSidebarMobile() {
  $("sidebar").classList.remove("mobile-open");
  $("sbBackdrop").classList.add("hidden");
}

$("sbToggle").addEventListener("click", () => {
  if (isMobile()) {
    $("sidebar").classList.add("mobile-open");
    $("sbBackdrop").classList.remove("hidden");
  } else {
    $("sidebar").classList.toggle("collapsed");
  }
});
$("sbClose").addEventListener("click", () => {
  if (isMobile()) closeSidebarMobile();
  else $("sidebar").classList.add("collapsed");
});
$("sbBackdrop").addEventListener("click", closeSidebarMobile);

/* 顶栏收起：只保留翻页器；刷新页面后恢复完整顶栏 */
$("barToggle").addEventListener("click", () => {
  const col = $("topbar").classList.toggle("collapsed");
  $("barToggle").textContent = col ? "筛选 ▾" : "筛选 ▴";
  $("barToggle").title = col ? "展开筛选栏" : "收起筛选栏（只保留翻页）";
  syncTopbarH();
});
$("barToggle").textContent = "筛选 ▴";

/* ---------------- 扫描 ---------------- */
/* 数据逐文件增量入库；页面加载只查一次状态、绝不弹窗；
   点击「扫描」按钮（无论是否已在扫描）才打开进度弹窗并轮询；
   「后台运行」= 关闭弹窗并停止轮询，扫描在服务器后台继续 */

let scanModalOpen = false, scanPollTimer = null;

function hideScanModal(stopPoll = true) {
  $("scanModal").classList.add("hidden");
  scanModalOpen = false;
  if (stopPoll && scanPollTimer) { clearTimeout(scanPollTimer); scanPollTimer = null; }
}

$("scanBtn").addEventListener("click", async () => {
  const r = await fetch("/api/scan", { method: "POST" });
  const d = await r.json();
  scanModalOpen = true;
  $("scanModal").classList.remove("hidden");
  if (d.started) {  // 新启动：重置进度显示
    $("scanBar").style.width = "0%";
    $("scanStats").innerHTML = "";
    $("scanCurrent").textContent = "";
  }
  pollScan();
});

$("scanHide").addEventListener("click", () => hideScanModal());

async function pollScan() {
  if (scanPollTimer) { clearTimeout(scanPollTimer); scanPollTimer = null; }
  let d;
  try {
    d = await (await fetch("/api/scan/status")).json();
  } catch (e) {
    if (scanModalOpen) scanPollTimer = setTimeout(pollScan, 2000);
    return;
  }
  $("scanBtn").querySelector(".spin").classList.toggle("hidden", !d.scanning);

  if (!d.scanning) {  // 空闲
    $("dbCount").textContent = `${d.total_media} 项`;
    if (scanModalOpen) {  // 弹窗打开期间扫描刚结束：总结 + 刷新 + 自动关闭
      $("scanBar").style.width = "100%";
      const skipped = d.skipped_paths || [];
      let msg = d.phase === "error"
        ? `扫描失败：${d.last_error}`
        : `扫描完成：新增 ${d.added}，更新 ${d.updated}，移除 ${d.removed}，清理缓存 ${d.cache_cleaned || 0}` +
          (d.errors ? `，错误 ${d.errors}` : "");
      if (skipped.length) msg += `。注意：${skipped.length} 个路径不存在已跳过：${skipped.join("；")}`;
      $("scanCurrent").textContent = msg;
      fetchTree();
      initTlBar();
      applyView();
      const stay = d.phase === "error" || skipped.length;
      setTimeout(() => { if (scanModalOpen && !stay) hideScanModal(false); }, stay ? 6000 : 2500);
    }
    return;  // 不继续轮询
  }

  // 扫描中：仅当弹窗打开时更新进度并继续轮询；后台运行时不打扰
  if (scanModalOpen) {
    const pct = d.total ? Math.round(d.processed / d.total * 100) : 0;
    $("scanBar").style.width = pct + "%";
    $("scanStats").innerHTML =
      `<span>进度 <b>${d.processed}</b> / ${d.total}（${pct}%）</span>` +
      `<span>新增 <b>${d.added}</b></span><span>更新 <b>${d.updated}</b></span>` +
      `<span>移除 <b>${d.removed}</b></span>` +
      `<span>清缓存 <b>${d.cache_cleaned || 0}</b></span>` +
      (d.errors ? `<span style="color:var(--danger)">错误 <b>${d.errors}</b></span>` : "");
    $("scanCurrent").textContent = d.current ? `正在处理：${d.current}` : "";
    scanPollTimer = setTimeout(pollScan, 800);
  }
}
pollScan();  // 页面加载：查一次状态（同步按钮转圈/数量），不弹窗

/* ---------------- 多选批量操作（收藏 / 删除） ---------------- */

function setSelectMode(on) {
  S.selectMode = on;
  document.body.classList.toggle("selecting", on);
  $("selToggle").textContent = on ? "退出多选" : "多选";
  S.selected.clear();
  document.querySelectorAll(".item.selected").forEach(n => n.classList.remove("selected"));
  updateSelBar();
}

function toggleSel(id) {
  if (S.selected.has(id)) S.selected.delete(id);
  else S.selected.add(id);
  const node = grid.querySelector(`.item[data-id="${id}"]`);
  if (node) node.classList.toggle("selected", S.selected.has(id));
  updateSelBar();
}

function updateSelBar() {
  $("selCount").textContent = `已选 ${S.selected.size}`;
  $("selBar").classList.toggle("hidden", !(S.selectMode && S.selected.size > 0));
  $("selFav").classList.toggle("hidden", S.view === "favorite");
}

$("selToggle").addEventListener("click", () => setSelectMode(!S.selectMode));
$("selCancel").addEventListener("click", () => setSelectMode(false));

/* 清理时间线里已删空的分组（标题+空容器）；
   若当前分组节点被移除，必须复位分组游标，否则后续加载会追加进已脱离文档的节点 */
function cleanupEmptyTlGroups() {
  for (const sec of [...grid.querySelectorAll(".tl-masonry")]) {
    if (!sec.querySelector(".item")) {
      const head = sec.previousElementSibling;
      if (head && head.classList.contains("tl-head")) head.remove();
      sec.remove();
    }
  }
  if (tlSection && !grid.contains(tlSection)) { tlLastKey = null; tlSection = null; }
}

/* Windows：正在播放/加载中的文件被系统占用，无法移动或删除（WinError 32）。
   删除/收藏/分组这类会移动文件的操作前，先断开灯箱和网格里对应媒体的视频播放，
   浏览器放弃拉流后服务端才能释放文件句柄 */
function releaseMediaFor(ids) {
  const idSet = new Set(ids);
  lbMedia.querySelectorAll("video").forEach((v) => {
    v.pause(); v.removeAttribute("src"); v.load();
  });
  for (const node of grid.querySelectorAll(".item")) {
    if (!idSet.has(+node.dataset.id)) continue;
    const v = node.querySelector("video");
    if (v) { v.pause(); v.removeAttribute("src"); v.load(); }
  }
}

let batchBusy = false;
async function performBatch(action, ids, extra = {}) {
  if (batchBusy) { toast("上一个批量操作还在进行中，请稍候…"); return null; }
  batchBusy = true;
  releaseMediaFor(ids);  // 先释放可能正在播放的文件，避免移动时被占用
  try {
    const r = await fetch("/api/batch", {
      method: "POST",
      headers: { "Content-Type": "application/json" },
      body: JSON.stringify({ action, ids, ...extra }),
    });
    if (!r.ok) { toast("操作失败"); return null; }
    const d = await r.json();
    const okIds = new Set((d.results || []).filter(x => x.ok).map(x => x.id));
    const failMsg = (d.results || []).filter(x => !x.ok)
      .map(x => `${(S.items.find(i => i.id === x.id) || {}).name || "#" + x.id}（${x.error || "失败"}）`);
    if (action === "delete") {
      for (const id of okIds) {
        const node = grid.querySelector(`.item[data-id="${id}"]`);
        if (node) node.remove();
        const i = S.items.findIndex(x => x.id === id);
        if (i >= 0) S.items.splice(i, 1);
      }
      // 已加载内容减少后整体前移：校准翻页偏移，否则下一页会跳过部分内容
      S.offset = S.items.length;
      S.total = Math.max(0, S.total - okIds.size);
      cleanupEmptyTlGroups();
    } else if (S.folder || S.view === "favorite") {
      // favorite / move_to_group：文件换了位置，按目录过滤的视图需要重新加载
      applyView();
    }
    updateCount(); updatePager(); updateEmpty();
    if (okIds.size && action !== "redo_thumb") refreshTreeCounts();  // 文件增删/移动后目录树计数同步
    return { d, okIds, failMsg };
  } finally {
    batchBusy = false;
  }
}

async function batchAction(action, extra = {}) {
  const list = [...S.selected];
  if (!list.length) return;
  const verb = action === "delete" ? "删除" : action === "favorite" ? "收藏" : "移入分组";
  const tip = action === "delete"
    ? `删除所选 ${list.length} 项？\n文件将移动到回收文件夹（trash_dir）。`
    : action === "favorite"
      ? `收藏所选 ${list.length} 项？\n文件将移动到收藏文件夹（favorite_dir）。`
      : `将所选 ${list.length} 项移入分组「${extra.group}」？\n相当于剪切到 分组/${extra.group}/ 下。`;
  if (!confirm(tip)) return;
  const res = await performBatch(action, list, extra);
  if (!res) return;
  const { okIds, failMsg, d } = res;
  S.selected.clear();
  updateSelBar(); fetchTree();
  if (failMsg.length) {
    toast(`${verb}完成：成功 ${okIds.size} 项，失败 ${failMsg.length} 项：${failMsg.join("；")}`, 6000);
  } else {
    toast(`${verb}完成：成功 ${d.success} 项`);
  }
}
$("selFav").addEventListener("click", () => batchAction("favorite"));
$("selDel").addEventListener("click", () => batchAction("delete"));

/* 重做缩略图：删除所选内容的缩略图缓存并按当前规则重新生成，刷新网格显示 */
$("selRegen").addEventListener("click", async () => {
  const list = [...S.selected];
  if (!list.length) return;
  if (!confirm(`重新生成所选 ${list.length} 项的缩略图？\n用于修复显示异常的缩略图（如 HEIC 格式）。`)) return;
  const btn = $("selRegen");
  btn.disabled = true;
  toast(`正在重新生成 ${list.length} 项的缩略图...`, 15000);
  try {
    const r = await fetch("/api/regen_thumb", {
      method: "POST",
      headers: { "Content-Type": "application/json" },
      body: JSON.stringify({ ids: list }),
    });
    if (!r.ok) { toast("操作失败"); return; }
    const d = await r.json();
    const okIds = new Set((d.results || []).filter(x => x.ok).map(x => x.id));
    const failMsg = (d.results || []).filter(x => !x.ok)
      .map(x => `${(S.items.find(i => i.id === x.id) || {}).name || "#" + x.id}（${x.error || "失败"}）`);
    const bust = Date.now();
    for (const id of okIds) {
      // 缩略图 URL 被浏览器缓存（max_age=3600），加时间戳强制重新加载
      const node = grid.querySelector(`.item[data-id="${id}"]`);
      const img = node && node.querySelector("img");
      if (img) {
        img.classList.remove("loaded");
        img.onload = () => img.classList.add("loaded");
        img.src = `/thumb/${id}?v=${bust}`;
      }
    }
    S.selected.clear();
    updateSelBar();
    if (failMsg.length) {
      toast(`重新生成完成：成功 ${okIds.size} 项，失败 ${failMsg.length} 项：${failMsg.join("；")}`, 6000);
    } else {
      toast(`缩略图已重新生成：${okIds.size} 项`);
    }
  } finally {
    btn.disabled = false;
  }
});

/* 移入分组：弹窗选择已有分组或新建 */
$("selGroup").addEventListener("click", () => { if (S.selected.size) openGroupModal(); });

function openGroupModal() {
  $("groupModal").classList.remove("hidden");
  $("newGroupName").value = "";
  const list = $("groupList");
  list.innerHTML = "<span class='tree-empty'>加载中...</span>";
  fetch("/api/groups").then(r => r.json()).then(groups => {
    list.innerHTML = "";
    if (!groups.length) list.innerHTML = "<span class='tree-empty'>还没有分组，用下方输入框新建</span>";
    for (const g of groups) {
      const b = document.createElement("button");
      b.className = "btn group-item";
      b.textContent = `${g.name}（${g.count}）`;
      b.addEventListener("click", () => closeGroupModal(g.name));
      list.appendChild(b);
    }
  }).catch(() => { list.innerHTML = "<span class='tree-empty'>加载失败</span>"; });
}

function closeGroupModal(name) {
  $("groupModal").classList.add("hidden");
  if (name) batchAction("move_to_group", { group: name });
}
$("groupCancel").addEventListener("click", () => closeGroupModal(null));
$("newGroupGo").addEventListener("click", () => {
  const name = $("newGroupName").value.trim();
  if (!name) { toast("请输入分组名称"); return; }
  closeGroupModal(name);
});
$("newGroupName").addEventListener("keydown", (e) => {
  if (e.key === "Enter") $("newGroupGo").click();
});

/* ---------------- 灯箱 ---------------- */

const lb = $("lightbox"), lbMedia = $("lbMedia");

function lbItem() { return S.items[S.lbIdx] || null; }

async function openLB(idx) {
  if (idx < 0 || idx >= S.items.length) return;
  S.lbIdx = idx;
  lb.classList.remove("hidden");
  document.body.style.overflow = "hidden";
  lbRender();
}

function lbClose() {
  lb.classList.add("hidden");
  lbMedia.innerHTML = "";
  document.body.style.overflow = "";
  S.lbIdx = -1;
}

/* 倍速：记住上次选择（localStorage），视频/实况视频通用 */
const RATE_KEY = "gallery.rate";
const RATE_VALUES = ["0.5", "0.75", "1", "1.25", "1.5", "2", "3"];
let savedRate = localStorage.getItem(RATE_KEY);
if (!RATE_VALUES.includes(savedRate)) savedRate = "1";
$("lbRate").value = savedRate;

$("lbRate").addEventListener("change", (e) => {
  savedRate = e.target.value;
  localStorage.setItem(RATE_KEY, savedRate);
  const v = lbMedia.querySelector("video");
  if (v) v.playbackRate = parseFloat(savedRate);
});

function attachRate(v) {
  const apply = () => { v.playbackRate = parseFloat(savedRate); };
  apply();
  v.addEventListener("loadedmetadata", apply);
  v.addEventListener("play", apply);  // 部分浏览器在 play 时重置倍速
}

function lbRender() {
  const it = lbItem();
  if (!it) { lbClose(); return; }
  lbMedia.innerHTML = "";
  lbZoom = 1;

  const content = document.createElement("div");
  content.className = "lb-content";
  if (it.type === "video") {
    const v = document.createElement("video");
    v.src = `/file/${it.id}`;
    v.controls = true; v.autoplay = true; v.playsInline = true;
    attachRate(v);
    content.appendChild(v);
  } else {
    const img = document.createElement("img");
    img.src = `/preview/${it.id}`;
    img.alt = it.name;
    // 记录 100%（适应窗口）时的显示尺寸，作为缩放基准
    img.onload = () => {
      const r = img.getBoundingClientRect();
      img._fitW = r.width; img._fitH = r.height;
      lbZoomApply();
    };
    content.appendChild(img);
  }
  lbMedia.appendChild(content);

  const liveBtn = $("lbLive");
  liveBtn.classList.toggle("hidden", !it.is_live);
  liveBtn.classList.remove("playing");
  liveBtn.textContent = "实况 ▶";
  $("lbRate").classList.toggle("hidden", it.type !== "video");
  // 缩放按钮仅图片显示；视频（含实况播放）恢复默认大小
  $("lbZoomIn").classList.toggle("hidden", it.type !== "image");
  $("lbZoomOut").classList.toggle("hidden", it.type !== "image");
  $("lbZoomReset").classList.toggle("hidden", it.type !== "image");
  $("lbZoomReset").textContent = "100%";

  const dl = $("lbDownload");
  dl.href = `/file/${it.id}?dl=1`;
  dl.setAttribute("download", it.name);

  const favBtn = $("lbFav");
  favBtn.disabled = false;
  favBtn.textContent = "收藏";
  favBtn.classList.toggle("hidden", S.view === "favorite");

  $("lbPrev").disabled = S.lbIdx <= 0;
  $("lbNext").disabled = S.lbIdx >= S.items.length - 1;

  const info = [it.name, fmtDate(it.taken_at)];
  if (it.w && it.h) info.push(`${it.w} × ${it.h}`);
  info.push(fmtSize(it.size));
  info.push(it.folder);
  $("lbInfo").innerHTML = info.map(s => `<span>${esc(s)}</span>`)
    .join('<span class="sep">·</span>');
}

/* 图片缩放：100% = 适应窗口，范围 20% ~ 800%，每档 ×1.25 */
let lbZoom = 1;

function lbZoomApply() {
  const content = lbMedia.querySelector(".lb-content");
  const img = content && content.querySelector("img");
  if (!img) return;
  if (lbZoom === 1 || !img._fitW) {
    img.style.maxWidth = ""; img.style.maxHeight = "";
    img.style.width = ""; img.style.height = "";
    content.classList.remove("zoomed");
  } else {
    img.style.maxWidth = "none"; img.style.maxHeight = "none";
    img.style.width = Math.round(img._fitW * lbZoom) + "px";
    img.style.height = "auto";
    content.classList.add("zoomed");
  }
  $("lbZoomReset").textContent = Math.round(lbZoom * 100) + "%";
}

function lbZoomSet(z) {
  lbZoom = Math.min(8, Math.max(0.2, z));
  lbZoomApply();
}

$("lbZoomIn").addEventListener("click", (e) => { e.stopPropagation(); lbZoomSet(lbZoom * 1.25); });
$("lbZoomOut").addEventListener("click", (e) => { e.stopPropagation(); lbZoomSet(lbZoom / 1.25); });
$("lbZoomReset").addEventListener("click", (e) => { e.stopPropagation(); lbZoomSet(1); });

/* 放大后按住拖动平移（触摸设备直接滑动滚动） */
lbMedia.addEventListener("mousedown", (e) => {
  const content = lbMedia.querySelector(".lb-content.zoomed");
  if (!content || e.target.tagName !== "IMG") return;
  e.preventDefault();
  const start = { x: e.clientX, y: e.clientY, sl: content.scrollLeft, st: content.scrollTop };
  const move = (ev) => {
    content.scrollLeft = start.sl - (ev.clientX - start.x);
    content.scrollTop = start.st - (ev.clientY - start.y);
  };
  const up = () => {
    document.removeEventListener("mousemove", move);
    document.removeEventListener("mouseup", up);
  };
  document.addEventListener("mousemove", move);
  document.addEventListener("mouseup", up);
});

/* 实况图播放：图片 <-> 内嵌/成对视频 切换 */
$("lbLive").addEventListener("click", () => {
  const it = lbItem();
  if (!it) return;
  const content = lbMedia.querySelector(".lb-content");
  if (!content) return;
  if (content.querySelector("video")) { lbRender(); return; } // 回到静态图
  const v = document.createElement("video");
  v.src = `/live/${it.id}`;
  v.controls = true; v.autoplay = true; v.loop = true; v.playsInline = true;
  attachRate(v);
  content.innerHTML = "";
  content.appendChild(v);
  $("lbRate").classList.remove("hidden");
  $("lbLive").textContent = "停止 ◼";
  $("lbLive").classList.add("playing");
});

function lbStep(d) {
  const n = S.lbIdx + d;
  if (n < 0 || n >= S.items.length) return;
  S.lbIdx = n;
  lbRender();
}
$("lbPrev").addEventListener("click", (e) => { e.stopPropagation(); lbStep(-1); });
$("lbNext").addEventListener("click", (e) => { e.stopPropagation(); lbStep(1); });
$("lbClose").addEventListener("click", lbClose);

/* 点击空白关闭 */
lb.addEventListener("click", (e) => {
  if (e.target === lb || e.target === lbMedia) lbClose();
});

/* 键盘 */
document.addEventListener("keydown", (e) => {
  if (lb.classList.contains("hidden")) {
    if (e.key === "Escape" && scanModalOpen) hideScanModal();
    return;
  }
  if (e.key === "Escape") lbClose();
  else if (e.key === "ArrowLeft") lbStep(-1);
  else if (e.key === "ArrowRight") lbStep(1);
  else if (e.key === "+" || e.key === "=") lbZoomSet(lbZoom * 1.25);
  else if (e.key === "-" || e.key === "_") lbZoomSet(lbZoom / 1.25);
  else if (e.key === "0") lbZoomSet(1);
});

/* 触摸滑动切换 */
let touchX = 0, touchY = 0, touching = false;
lb.addEventListener("touchstart", (e) => {
  touchX = e.touches[0].clientX; touchY = e.touches[0].clientY; touching = true;
}, { passive: true });
lb.addEventListener("touchend", (e) => {
  if (!touching) return;
  touching = false;
  // 放大状态下滑动用于平移图片，不切换上一张/下一张
  if (e.target.closest && e.target.closest(".lb-content.zoomed")) return;
  const dx = e.changedTouches[0].clientX - touchX;
  const dy = e.changedTouches[0].clientY - touchY;
  if (Math.abs(dx) > 60 && Math.abs(dx) > Math.abs(dy) * 1.5) {
    if (dx < 0) lbStep(1); else lbStep(-1);
  }
}, { passive: true });

/* 收藏：当前项移动到收藏文件夹 */
$("lbFav").addEventListener("click", async () => {
  const it = lbItem();
  if (!it) return;
  releaseMediaFor([it.id]);  // 收藏要移动文件，先断开播放释放占用
  const r = await fetch("/api/batch", {
    method: "POST",
    headers: { "Content-Type": "application/json" },
    body: JSON.stringify({ action: "favorite", ids: [it.id] }),
  });
  if (!r.ok) { toast("收藏失败"); return; }
  const d = await r.json();
  if (!d.success) {
    const err = (d.results || []).find((x) => !x.ok);
    toast(`收藏失败：${(err && err.error) || "文件可能已不在原位"}`);
    return;
  }
  $("lbFav").textContent = "已收藏";
  $("lbFav").disabled = true;
  toast("已收藏（文件已移动到收藏文件夹，实况图连同视频一并移动）");
});

/* 删除：移动到回收文件夹 */
$("lbDelete").addEventListener("click", async () => {
  const it = lbItem();
  if (!it) return;
  if (!confirm(`删除「${it.name}」？\n文件将移动到配置的回收文件夹（trash_dir）。`)) return;
  releaseMediaFor([it.id]);  // 先断开播放：正在播放的视频会锁住源文件
  const r = await fetch("/api/delete", {
    method: "POST",
    headers: { "Content-Type": "application/json" },
    body: JSON.stringify({ id: it.id }),
  });
  if (!r.ok) { toast("删除失败"); return; }
  const d = await r.json();
  if (!d.ok) { toast(`删除失败：${d.error || "文件被占用"}`); return; }
  toast("已删除（实况图连同视频一并移动）");
  const node = grid.querySelector(`.item[data-id="${it.id}"]`);
  if (node) node.remove();
  const idx = S.items.findIndex(x => x.id === it.id);
  if (idx >= 0) S.items.splice(idx, 1);
  S.offset = S.items.length;  // 校准翻页偏移
  S.total = Math.max(0, S.total - 1);
  cleanupEmptyTlGroups();
  updateCount();
  updatePager();
  refreshTreeCounts();  // 目录树计数同步
  if (!S.items.length) { lbClose(); updateEmpty(); }
  else {
    if (S.lbIdx >= S.items.length) S.lbIdx = S.items.length - 1;
    lbRender();
  }
});
