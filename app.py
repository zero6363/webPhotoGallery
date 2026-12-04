#!/usr/bin/env python3
# -*- coding: utf-8 -*-
"""Web 瀑布流相册（Flask + SQLite）。

- 配置读 config.json，扫描目录列表读 paths.txt（一行一个 Windows 路径）
- SQLite 存索引：仅首次启动自动扫描，之后手动扫描；扫描中弹窗显示进度
- 支持图片 / 视频 / 实况图（安卓动态照片：内嵌视频或同名 jpg+mp4 成对）
- 缩略图/预览图缓存到 config.json 指定目录
- 灯箱详情：点击空白关闭、滑动切换、下载原图、删除（移动到回收文件夹）

用法: python app.py [--config config.json]
"""

import argparse
import errno
import hashlib
import hmac
import json
import logging
import os
import re
import secrets
import shutil
import sqlite3
import string
import subprocess
import sys
import threading
import time
import webbrowser
from concurrent.futures import ThreadPoolExecutor
from datetime import datetime
from pathlib import Path

from flask import Flask, abort, jsonify, redirect, render_template, request, send_file
from PIL import Image, ImageOps

try:
    import pillow_heif

    pillow_heif.register_heif_opener()
    if hasattr(pillow_heif, "register_avif_opener"):
        pillow_heif.register_avif_opener()
    HAS_HEIF = True
except Exception:
    HAS_HEIF = False

BASE_DIR = Path(__file__).resolve().parent

DEFAULT_CONFIG = {
    "host": "127.0.0.1",
    "port": 8765,
    "debug": False,
    "auto_open_browser": True,
    "paths_file": "paths.txt",
    "db_path": "gallery.db",
    "thumb_dir": "cache/thumbs",
    "trash_dir": "cache/trash",
    "favorite_dir": "收藏",
    "groups_dir": "分组",
    "thumb_size": 1024,
    "preview_size": 2560,
    "scan_workers": 1,
    "exclude_dirs": ["$RECYCLE.BIN", "System Volume Information"],
    "image_exts": [".jpg", ".jpeg", ".png", ".gif", ".bmp", ".webp",
                   ".heic", ".heif", ".avif", ".tif", ".tiff"],
    "video_exts": [".mp4", ".mov", ".m4v", ".3gp", ".avi", ".mkv",
                   ".webm", ".wmv", ".mts", ".m2ts", ".ts", ".flv"],
    "page_size": 50,
    "password_enabled": True,
    "password": "6666",
    "server_threads": 4,
    "thumb_min_size_mb": 3,
}

# PyInstaller 打包后：数据文件在 _MEIPASS 临时目录，可写文件放在 exe 所在目录
if getattr(sys, "frozen", False):
    BASE_DIR = Path(sys.executable).resolve().parent
    RESOURCE_DIR = Path(getattr(sys, "_MEIPASS", BASE_DIR))
else:
    BASE_DIR = Path(__file__).resolve().parent
    RESOURCE_DIR = BASE_DIR

CONFIG = dict(DEFAULT_CONFIG)
DB_PATH = Path()
THUMB_DIR = Path()
TRASH_DIR = Path()
FAVORITE_DIR = Path()
GROUPS_DIR = Path()
IMAGE_EXTS = set()
VIDEO_EXTS = set()
# 实况图成对视频（图片与同名视频文件在同一目录）
LIVE_PAIR_EXTS = {".mp4", ".mov", ".m4v", ".3gp"}

HAS_FFMPEG = False
HAS_FFPROBE = False

app = Flask(__name__, template_folder=str(RESOURCE_DIR / "templates"),
            static_folder=str(RESOURCE_DIR / "static"))

# 前端会高频轮询状态与缩略图，过滤掉这些访问日志，避免控制台刷屏
class _QuietFilter(logging.Filter):
    QUIET = ("/api/scan/status", "/thumb/", "/preview/", "/api/config")

    def filter(self, record):
        msg = record.getMessage()
        return not any(s in msg for s in self.QUIET)


logging.getLogger("werkzeug").addFilter(_QuietFilter())
# 线程数较小时浏览器并发加载图片会触发该无害警告，静音处理
logging.getLogger("waitress.queue").setLevel(logging.ERROR)

# 静态资源版本号（每次重启变化），强制浏览器拉取最新 JS/CSS，避免旧缓存
STATIC_VER = str(int(time.time()))


@app.context_processor
def _static_ver():
    return {"sv": STATIC_VER}

# ---------------------------------------------------------------- 访问密码

AUTH_COOKIE = "gallery_auth"
_auth_cache = {"token": ""}

LOGIN_HTML = """<!doctype html>
<html lang="zh-CN"><head><meta charset="utf-8">
<meta name="viewport" content="width=device-width, initial-scale=1, viewport-fit=cover">
<title>相册 - 访问验证</title>
<style>
*{box-sizing:border-box;margin:0;padding:0}
body{min-height:100vh;display:flex;align-items:center;justify-content:center;
  background:#0f1115;color:#e8eaee;font-family:"Segoe UI","Microsoft YaHei",sans-serif}
.card{width:min(340px,90vw);background:#1a1d24;border:1px solid #2a2f3a;
  border-radius:14px;padding:32px 28px;text-align:center}
h1{font-size:22px;letter-spacing:4px;margin-bottom:8px}
.tip{color:#9aa3b2;font-size:13px;margin-bottom:22px}
input{width:100%;padding:11px 14px;border-radius:9px;border:1px solid #2a2f3a;
  background:#12141a;color:#e8eaee;font-size:15px;outline:none;text-align:center}
input:focus{border-color:#4f8cff}
button{width:100%;margin-top:14px;padding:11px;border:none;border-radius:9px;
  background:#4f8cff;color:#fff;font-size:15px;cursor:pointer}
button:hover{filter:brightness(1.1)}
.err{color:#ff7b7b;font-size:13px;min-height:18px;margin-top:10px}
</style></head><body>
<form class="card" method="post" action="/login">
  <h1>相 册</h1>
  <p class="tip">请输入访问密码</p>
  <input type="password" name="password" placeholder="访问密码" autofocus required>
  <div class="err">{{error}}</div>
  <button type="submit">进 入</button>
</form>
</body></html>"""


def auth_token() -> str:
    """登录态令牌：由持久化密钥 + 当前密码派生，修改密码后自动失效。"""
    if not _auth_cache["token"]:
        secret = get_meta("auth_secret")
        if not secret:
            secret = secrets.token_hex(16)
            set_meta("auth_secret", secret)
        _auth_cache["token"] = hashlib.sha256(
            (secret + "\x00" + str(CONFIG.get("password", ""))).encode()).hexdigest()
    return _auth_cache["token"]


@app.before_request
def auth_gate():
    if not CONFIG.get("password_enabled", False):
        return None
    if request.endpoint in ("login", "static"):
        return None
    if request.cookies.get(AUTH_COOKIE) == auth_token():
        return None
    if request.path.startswith("/api/") or request.method not in ("GET", "HEAD"):
        return jsonify({"error": "unauthorized"}), 401
    return redirect("/login")


@app.route("/login", methods=["GET", "POST"])
def login():
    error = ""
    if request.method == "POST":
        pw = request.form.get("password", "")
        if hmac.compare_digest(pw, str(CONFIG.get("password", ""))):
            resp = redirect("/")
            resp.set_cookie(AUTH_COOKIE, auth_token(), max_age=60 * 60 * 24 * 30,
                            httponly=True, samesite="Lax")
            return resp
        error = "密码错误，请重试"
    return LOGIN_HTML.replace("{{error}}", error)

# ---------------------------------------------------------------- 基础工具


def _abs(p) -> Path:
    pp = Path(p)
    return pp if pp.is_absolute() else (BASE_DIR / pp)


def load_config(path: Path):
    global CONFIG, DB_PATH, THUMB_DIR, TRASH_DIR, FAVORITE_DIR, GROUPS_DIR, IMAGE_EXTS, VIDEO_EXTS
    if path.exists():
        with open(path, "r", encoding="utf-8-sig") as f:
            user = json.load(f)
        CONFIG = {**DEFAULT_CONFIG, **user}
        missing = {k: v for k, v in DEFAULT_CONFIG.items() if k not in user}
        if missing:  # 升级后新增的默认配置项，自动补写回文件
            with open(path, "w", encoding="utf-8") as f:
                json.dump(CONFIG, f, ensure_ascii=False, indent=2)
            log(f"[init] 已补充新配置项: {', '.join(missing)}")
    else:
        CONFIG = dict(DEFAULT_CONFIG)
        with open(path, "w", encoding="utf-8") as f:
            json.dump(CONFIG, f, ensure_ascii=False, indent=2)
        print(f"[init] 已生成默认配置 {path}，请编辑 paths.txt 后重新扫描")

    DB_PATH = _abs(CONFIG["db_path"])
    THUMB_DIR = _abs(CONFIG["thumb_dir"])
    TRASH_DIR = _abs(CONFIG["trash_dir"])
    FAVORITE_DIR = _abs(CONFIG.get("favorite_dir", "收藏"))
    GROUPS_DIR = _abs(CONFIG.get("groups_dir", "分组"))
    IMAGE_EXTS = {e.lower() for e in CONFIG["image_exts"]}
    VIDEO_EXTS = {e.lower() for e in CONFIG["video_exts"]}
    THUMB_DIR.mkdir(parents=True, exist_ok=True)
    TRASH_DIR.mkdir(parents=True, exist_ok=True)
    FAVORITE_DIR.mkdir(parents=True, exist_ok=True)
    GROUPS_DIR.mkdir(parents=True, exist_ok=True)


def log(msg: str):
    print(f"[{datetime.now().strftime('%H:%M:%S')}] {msg}", flush=True)


# ---------------------------------------------------------------- 数据库

_local = threading.local()


def get_db() -> sqlite3.Connection:
    conn = getattr(_local, "conn", None)
    if conn is None:
        # isolation_level=None: 自动提交，多线程扫描时避免长事务阻塞
        conn = sqlite3.connect(str(DB_PATH), timeout=30, isolation_level=None)
        conn.row_factory = sqlite3.Row
        conn.execute("PRAGMA journal_mode=WAL")
        conn.execute("PRAGMA synchronous=NORMAL")
        conn.execute("PRAGMA busy_timeout=10000")
        _local.conn = conn
    return conn


def init_db():
    get_db().executescript(
        """
        CREATE TABLE IF NOT EXISTS media (
            id          INTEGER PRIMARY KEY AUTOINCREMENT,
            path        TEXT UNIQUE NOT NULL,
            name        TEXT NOT NULL,
            folder      TEXT NOT NULL,
            type        TEXT NOT NULL,            -- image | video
            is_live     INTEGER DEFAULT 0,
            live_kind   TEXT,                     -- embedded | pair
            live_path   TEXT,
            live_offset INTEGER,
            size        INTEGER DEFAULT 0,
            mtime       REAL DEFAULT 0,
            taken_at    TEXT,
            width       INTEGER DEFAULT 0,
            height      INTEGER DEFAULT 0,
            duration    REAL,
            thumb_token TEXT                  -- 缓存文件标识（随机8位_时间戳）
        );
        CREATE INDEX IF NOT EXISTS idx_media_type   ON media(type);
        CREATE INDEX IF NOT EXISTS idx_media_taken  ON media(taken_at);
        CREATE INDEX IF NOT EXISTS idx_media_folder ON media(folder);
        CREATE TABLE IF NOT EXISTS meta (
            key   TEXT PRIMARY KEY,
            value TEXT
        );
        """
    )
    try:  # 旧库升级：补充 thumb_token 列
        get_db().execute("ALTER TABLE media ADD COLUMN thumb_token TEXT")
    except sqlite3.OperationalError:
        pass
    get_db().commit()


def get_meta(key, default=None):
    row = get_db().execute("SELECT value FROM meta WHERE key=?", (key,)).fetchone()
    return row["value"] if row else default


def set_meta(key, value):
    get_db().execute(
        "INSERT INTO meta(key,value) VALUES(?,?) "
        "ON CONFLICT(key) DO UPDATE SET value=excluded.value", (key, str(value)))
    get_db().commit()


# ---------------------------------------------------------------- 扫描

SCAN_STATE = {
    "scanning": False, "phase": "", "total": 0, "processed": 0,
    "current": "", "added": 0, "updated": 0, "removed": 0, "errors": 0,
    "cache_cleaned": 0, "skipped_paths": [], "last_error": "",
    "started_at": None, "finished_at": None,
}
_scan_lock = threading.Lock()

# 实况图检测/缓存规则版本：升级后强制重新处理所有文件（忽略 mtime/size 未变化跳过）
PROCESS_VERSION = "6"

_ALPHABET = string.ascii_lowercase + string.digits


def _new_token() -> str:
    """缓存文件标识：8 位随机字符_微秒时间戳，如 0n00iw_1785201474883991。"""
    rand = "".join(secrets.choice(_ALPHABET) for _ in range(8))
    return f"{rand}_{int(time.time() * 1e6)}"


def _cache_file(token: str, kind: str) -> Path:
    """kind: thumb | preview | live。存放在 token 前两位的子目录中。"""
    return THUMB_DIR / token[:2] / f"{token}_{kind}{'.mp4' if kind == 'live' else '.jpg'}"


def _ensure_token(row) -> str:
    """取媒体项的缓存 token；没有则生成并持久化。"""
    tok = row["thumb_token"]
    if tok:
        return tok
    tok = _new_token()
    get_db().execute("UPDATE media SET thumb_token=? WHERE id=?", (tok, row["id"]))
    return tok


def read_roots():
    """读取 paths.txt，返回 (有效根目录列表, 无效路径列表)。
    收藏夹与分组文件夹是两个特殊目录，默认始终包含在扫描范围内。"""
    paths_file = _abs(CONFIG["paths_file"])
    if not paths_file.exists():
        paths_file.write_text(
            "# 一行一个要扫描的文件夹路径，# 开头为注释，例如：\n"
            "# D:\\Photos\n# E:\\手机备份\\DCIM\n", encoding="utf-8")
        user_roots, skipped = [], []
    else:
        user_roots, skipped = [], []
        for line in paths_file.read_text(encoding="utf-8-sig").splitlines():
            line = line.strip().strip('"').strip("'").strip()
            if not line or line.startswith("#"):
                continue
            p = Path(line)
            if not p.exists():
                log(f"[scan] 路径不存在，跳过: {line}")
                skipped.append(line)
                continue
            user_roots.append(str(p.resolve()))

    roots = list(user_roots)
    seen = {_normcase(r) for r in roots}
    for special in (FAVORITE_DIR, GROUPS_DIR):  # 特殊目录始终扫描
        sp = str(special)
        if _normcase(sp) not in seen:
            roots.append(sp)
            seen.add(_normcase(sp))
    return roots, skipped


def _normcase(p) -> str:
    return os.path.normcase(str(p))


def collect_files(roots):
    """遍历所有根目录，收集图片/视频文件路径（跳过隐藏、排除和缓存目录）。"""
    thumb_p, trash_p = _normcase(THUMB_DIR) + os.sep, _normcase(TRASH_DIR) + os.sep
    excludes = {_normcase(_abs(x)) + os.sep for x in CONFIG.get("exclude_dirs", [])}
    files = []
    for root in roots:
        root_p = _normcase(root) + os.sep
        for dirpath, dirnames, filenames in os.walk(root):
            dirnames[:] = [
                d for d in dirnames
                if not d.startswith(".")
                and _normcase(os.path.join(dirpath, d)) + os.sep not in excludes
                and _normcase(os.path.join(dirpath, d)) + os.sep not in (thumb_p, trash_p)
            ]
            for fn in filenames:
                if fn.startswith("."):
                    continue
                p = Path(dirpath) / fn
                np = _normcase(p)
                if np.startswith(thumb_p) or np.startswith(trash_p):
                    continue
                if p.suffix.lower() in IMAGE_EXTS or p.suffix.lower() in VIDEO_EXTS:
                    files.append(p)
    return files


def parse_exif_dt(value):
    if not value:
        return None
    s = str(value).strip()
    for fmt in ("%Y:%m:%d %H:%M:%S", "%Y-%m-%d %H:%M:%S", "%Y/%m/%d %H:%M:%S"):
        try:
            return datetime.strptime(s[:19], fmt).strftime("%Y-%m-%d %H:%M:%S")
        except ValueError:
            continue
    return None


def image_meta(p: Path):
    """返回 (width, height, taken_at)，含 EXIF 方向修正与拍摄时间。"""
    w = h = 0
    taken = None
    try:
        with Image.open(p) as im:
            w, h = im.size
            try:
                exif = im.getexif()
                ori = exif.get(274, 1) or 1
                if ori in (5, 6, 7, 8):
                    w, h = h, w
                try:
                    dt = exif.get_ifd(0x8769).get(36868) or exif.get(306)
                except Exception:
                    dt = exif.get(306)
                taken = parse_exif_dt(dt)
            except Exception:
                pass
    except Exception:
        pass
    return w, h, taken


def probe_video(p: Path):
    """ffprobe 探测视频时长与分辨率（含旋转修正）。"""
    if not HAS_FFPROBE:
        return None, 0, 0
    try:
        r = subprocess.run(
            ["ffprobe", "-v", "error", "-select_streams", "v:0",
             "-show_entries", "stream=width,height,tags,side_data_list:format=duration",
             "-of", "json", str(p)],
            capture_output=True, timeout=20,
            creationflags=getattr(subprocess, "CREATE_NO_WINDOW", 0))
        d = json.loads(r.stdout.decode(errors="replace") or "{}")
        stream = (d.get("streams") or [{}])[0]
        w, h = int(stream.get("width") or 0), int(stream.get("height") or 0)
        rot = 0
        try:
            rot = int((stream.get("tags") or {}).get("rotate") or 0)
        except (TypeError, ValueError):
            pass
        for sd in stream.get("side_data_list") or []:
            try:
                rot = int(sd.get("rotation") or rot)
            except (TypeError, ValueError):
                pass
        if abs(rot) % 180 == 90:
            w, h = h, w
        dur = d.get("format", {}).get("duration")
        return (round(float(dur), 2) if dur else None), w, h
    except Exception:
        return None, 0, 0


def _clear_cache(token):
    if not token:
        return
    for kind in ("thumb.jpg", "preview.jpg", "live.mp4"):
        try:
            _cache_file(token, kind.split(".")[0]).unlink(missing_ok=True)
        except Exception:
            pass


def _sweep_cache():
    """清理缓存目录：删除不属于任何现存记录 token 的文件与旧格式（按 id 命名）文件。"""
    removed = 0
    try:
        entries = list(THUMB_DIR.iterdir())
    except Exception:
        return 0
    valid = set()
    for r in get_db().execute("SELECT thumb_token t FROM media WHERE thumb_token IS NOT NULL"):
        t = r["t"]
        valid.update({f"{t}_thumb.jpg", f"{t}_preview.jpg", f"{t}_live.mp4"})
    for entry in entries:
        try:
            if entry.is_dir():
                if re.fullmatch(r"[0-9a-z]{2}", entry.name):  # 缓存子目录
                    for f in entry.iterdir():
                        if f.name not in valid and not f.name.startswith("."):
                            f.unlink()
                            removed += 1
                    try:
                        entry.rmdir()  # 空目录顺手删掉
                    except OSError:
                        pass
            elif re.fullmatch(r"(\d+|preview_\d+)\.jpg", entry.name) or \
                    re.fullmatch(r"live_\d+\.mp4", entry.name) or entry.name.startswith("."):
                entry.unlink()  # 旧格式(按 id 命名)与残留临时文件
                removed += 1
        except Exception:
            pass
    return removed


def _check_mp4_at(p: Path, start: int) -> bool:
    try:
        with open(p, "rb") as f:
            f.seek(start)
            head = f.read(12)
        if len(head) < 12 or head[4:8] != b"ftyp":
            return False
        box = int.from_bytes(head[:4], "big")
        return 8 <= box <= 4096
    except Exception:
        return False


def _find_ftyp_tail(p: Path, size: int):
    """从文件尾部反向查找内嵌 MP4 的起始位置（ftyp box 的 size 字段处）。"""
    chunk, overlap = 4 * 1024 * 1024, 16
    pos = size
    with open(p, "rb") as f:
        while pos > 0:
            start = max(0, pos - chunk)
            f.seek(start)
            data = f.read(pos - start)
            idx = data.rfind(b"ftyp")
            while idx != -1:
                if idx >= 4 and start + idx - 4 > 0:
                    box = int.from_bytes(data[idx - 4:idx], "big")
                    if 8 <= box <= size:
                        return start + idx - 4
                idx = data.rfind(b"ftyp", 0, idx)
            if start == 0:
                break
            pos = start + overlap
    return None


def detect_embedded_live(p: Path, size: int):
    """检测 JPEG 中内嵌的动态照片视频，返回视频起始偏移或 None。
    仅对真实 JPEG 生效——扩展名是 .jpg 但内容不是的（如 HEIC）直接跳过。"""
    if size < 16 * 1024:
        return None
    try:
        with open(p, "rb") as f:
            head = f.read(262144)
        if head[:2] != b"\xff\xd8":  # 非 JPEG 魔数：无内嵌视频可言
            return None
        xmp = None
        i = head.find(b"<x:xmpmeta")
        if i != -1:
            j = head.find(b"</x:xmpmeta>", i)
            if j != -1:
                xmp = head[i:j + 12]

        if xmp:  # 老版 Pixel: GCamera:MicroVideoOffset / MicroVideo:Offset
            m = re.search(rb'MicroVideo:?Offset="(\d+)"', xmp)
            if m:
                start = size - int(m.group(1))
                if start > 0 and _check_mp4_at(p, start):
                    return start
            # 新版 GCamera MotionPhoto / 各厂商兼容: 视频数据在文件末尾，Length 为其大小
            m = re.search(rb'Semantics="(?:MotionPhoto|MotionPhoto_Video)"'
                          rb'.{0,600}?Length="(\d+)"', xmp, re.S)
            if m:
                start = size - int(m.group(1))
                if start > 0 and _check_mp4_at(p, start):
                    return start

        if size < 64 * 1024:
            return None

        # 三星 SEF trailer 或带标记但没解析到长度：反向找 ftyp
        with open(p, "rb") as f:
            f.seek(max(0, size - 65536))
            tail = f.read()
        if b"SEFT" in tail or (xmp and (b"MotionPhoto" in xmp or b"MicroVideo" in xmp)):
            return _find_ftyp_tail(p, size)
    except Exception:
        pass
    return None


def _browser_native(p: Path) -> bool:
    """按文件头嗅探浏览器能否直接显示（扩展名可能造假，如 .jpg 结尾的 HEIC）。
    读不到内容时按 True 处理，保持与旧行为一致（直接返回原图）。"""
    try:
        with open(p, "rb") as f:
            head = f.read(16)
    except OSError:
        return True
    if head[:2] in (b"\xff\xd8", b"BM") or head[:3] == b"GIF" \
            or head[:8] == b"\x89PNG\r\n\x1a\n":
        return True
    if head[:4] == b"RIFF" and head[8:12] == b"WEBP":
        return True
    if head[4:8] == b"ftyp":  # ISOBMFF 家族：AVIF 浏览器可解码，HEIC/HEIF 不行
        return head[8:12] in (b"avif", b"avis", b"av01")
    return False  # TIFF 等其余格式一律转码


def _needs_thumb(mtype, size, p: Path = None) -> bool:
    """该文件是否需要网格缩略图缓存。
    图片除了看大小，浏览器不能直接显示的格式（HEIC/HEIF/TIFF 等）
    无论多小都要转缓存——小图直接返回原图的前提是浏览器能解码。"""
    if mtype == "video":
        return HAS_FFMPEG
    return size > thumb_min_bytes() or (p is not None and not _browser_native(p))


def _process_file(p: Path, pair_video, counter):
    try:
        st = p.stat()
        size, mtime = st.st_size, st.st_mtime
        ext = p.suffix.lower()
        folder = str(p.parent)
        row = get_db().execute("SELECT id, type, mtime, size, thumb_token FROM media WHERE path=?",
                               (str(p),)).fetchone()
        if (row and row["mtime"] == mtime and row["size"] == size
                and get_meta("live_ver") == PROCESS_VERSION):
            # 未变化：不需要缓存的，或缓存缩略图仍在的，完全跳过不更新
            if not _needs_thumb(row["type"], size, p):
                return
            if row["thumb_token"] and _cache_file(row["thumb_token"], "thumb").exists():
                return

        taken = datetime.fromtimestamp(mtime).strftime("%Y-%m-%d %H:%M:%S")
        is_live, live_kind, live_path, live_offset = 0, None, None, None

        if ext in IMAGE_EXTS:
            w, h, exif_taken = image_meta(p)
            if exif_taken:
                taken = exif_taken
            if ext in (".jpg", ".jpeg") and pair_video is None:
                off = detect_embedded_live(p, size)
                if off:
                    is_live, live_kind, live_offset = 1, "embedded", off
            w = w or 0
            h = h or 0
            duration = None
            mtype = "image"
        else:
            duration, w, h = probe_video(p)
            mtype = "video"

        if pair_video is not None:  # 同名成对实况图
            is_live, live_kind, live_path = 1, "pair", str(pair_video)

        tok = row["thumb_token"] if (row and row["thumb_token"]) else _new_token()
        params = (str(p), p.name, folder, mtype, is_live, live_kind, live_path,
                  live_offset, size, mtime, taken, w, h, duration)
        with counter["lock"]:
            if row:
                get_db().execute(
                    """UPDATE media SET name=?,folder=?,type=?,is_live=?,live_kind=?,
                       live_path=?,live_offset=?,size=?,mtime=?,taken_at=?,width=?,
                       height=?,duration=?,thumb_token=? WHERE id=?""",
                    (*params[1:], tok, row["id"]))
                mid = row["id"]
                counter["updated"] += 1
                _clear_cache(tok)  # 文件已变化，作废旧缓存
            else:
                cur = get_db().execute(
                    """INSERT INTO media(path,name,folder,type,is_live,live_kind,
                       live_path,live_offset,size,mtime,taken_at,width,height,duration,thumb_token)
                       VALUES(?,?,?,?,?,?,?,?,?,?,?,?,?,?,?)""", (*params, tok))
                mid = cur.lastrowid
                counter["added"] += 1
        # 缓存规则：大于 thumb_min_size_mb 的图片，或浏览器不能直接显示的
        # 格式（HEIC/HEIF/TIFF，含扩展名造假的），都生成缩略图缓存
        try:
            if mtype == "image":
                if _needs_thumb(mtype, size, p):
                    make_scaled(p, _cache_file(tok, "thumb"), int(CONFIG["thumb_size"]))
            elif HAS_FFMPEG:
                make_video_thumb(p, _cache_file(tok, "thumb"))
        except Exception:
            pass
    except Exception as e:
        with counter["lock"]:
            counter["errors"] += 1
            counter["last_error"] = f"{p.name}: {e}"


def _scan_worker():
    with _scan_lock:
        if SCAN_STATE["scanning"]:
            return
        SCAN_STATE.update(scanning=True, phase="collect", total=0, processed=0,
                          current="", added=0, updated=0, removed=0, errors=0,
                          cache_cleaned=0, skipped_paths=[], last_error="",
                          started_at=time.time(), finished_at=None)
    try:
        roots, skipped = read_roots()
        SCAN_STATE["skipped_paths"] = skipped
        if not roots:
            SCAN_STATE.update(phase="done", scanning=False, finished_at=time.time())
            set_meta("scan_done", "1")
            msg = "没有可扫描的路径"
            if skipped:
                msg += f"（{len(skipped)} 个路径无效，请检查 paths.txt）"
            log(f"[scan] {msg}，请编辑 paths.txt")
            return
        log(f"[scan] 开始扫描 {len(roots)} 个目录 ...")
        SCAN_STATE["phase"] = "collect"

        files = collect_files(roots)
        # 按目录分组，匹配同名成对实况图（xxx.jpg + xxx.mp4）
        by_dir = {}
        for f in files:
            by_dir.setdefault(f.parent, []).append(f)
        tasks, found = [], set()
        for d, fs in by_dir.items():
            imgs = [f for f in fs if f.suffix.lower() in IMAGE_EXTS]
            vids = {f: f for f in fs if f.suffix.lower() in VIDEO_EXTS}
            for img in imgs:
                pair = None
                if img.suffix.lower() in (".jpg", ".jpeg", ".heic", ".heif"):
                    for ve in LIVE_PAIR_EXTS:
                        cand = d / (img.stem + ve)
                        if cand in vids:
                            pair = cand
                            break
                tasks.append((img, pair))
                found.add(_normcase(img))
                if pair:
                    found.add(_normcase(pair))
                    vids.pop(pair, None)
            for v in vids:
                tasks.append((v, None))
                found.add(_normcase(v))

        SCAN_STATE.update(phase="process", total=len(tasks))
        log(f"[scan] 发现 {len(tasks)} 个媒体文件，开始处理")
        counter = {"lock": threading.Lock(), "added": 0, "updated": 0,
                   "errors": 0, "last_error": ""}

        def _task(args):
            p, pair = args
            _process_file(p, pair, counter)
            with _scan_lock:
                SCAN_STATE["processed"] += 1
                SCAN_STATE["current"] = p.name
                SCAN_STATE["added"] = counter["added"]
                SCAN_STATE["updated"] = counter["updated"]
                SCAN_STATE["errors"] = counter["errors"]
                SCAN_STATE["last_error"] = counter["last_error"]

        workers = max(1, int(CONFIG.get("scan_workers", 4)))
        with ThreadPoolExecutor(max_workers=workers) as ex:
            list(ex.map(_task, tasks, chunksize=8))

        # 清理失效记录：扫描范围内本次未发现的，以及磁盘上文件已不存在的
        SCAN_STATE["phase"] = "cleanup"
        roots_n = [_normcase(r) + os.sep for r in roots]
        removed_ids = []
        for row in get_db().execute(
                "SELECT id, path, mtime, size, is_live, live_kind, thumb_token FROM media").fetchall():
            np = _normcase(row["path"])
            if np in found:
                continue
            under_root = any(np.startswith(rn) for rn in roots_n)
            # 范围内未发现 → 已删除/移走；范围外（收藏/分组等）→ 检查文件是否还在
            if under_root or not os.path.exists(row["path"]):
                removed_ids.append(row["id"])
                continue
            # 范围外且文件还在：同步变化的元数据，刷新缓存，处理配对视频丢失
            try:
                st = os.stat(row["path"])
                if abs(st.st_mtime - (row["mtime"] or 0)) > 1 or st.st_size != (row["size"] or 0):
                    get_db().execute("UPDATE media SET size=?, mtime=? WHERE id=?",
                                     (st.st_size, st.st_mtime, row["id"]))
                    _clear_cache(row["thumb_token"])
            except OSError:
                pass
            if row["is_live"] and row["live_kind"] == "pair" and row["live_path"] \
                    and not os.path.exists(row["live_path"]):
                get_db().execute(
                    "UPDATE media SET is_live=0, live_kind=NULL, live_path=NULL WHERE id=?",
                    (row["id"],))
        for i in range(0, len(removed_ids), 500):
            batch = removed_ids[i:i + 500]
            marks = ",".join("?" * len(batch))
            get_db().execute(f"DELETE FROM media WHERE id IN ({marks})", batch)
            for mid in batch:  # 旧格式缓存（按 id 命名）；token 缓存由 _sweep_cache 统一清理
                for f in (THUMB_DIR / f"{mid}.jpg", THUMB_DIR / f"preview_{mid}.jpg",
                          THUMB_DIR / f"live_{mid}.mp4"):
                    try:
                        f.unlink(missing_ok=True)
                    except Exception:
                        pass
        get_db().commit()

        # 清理缓存目录中不再属于任何记录的孤儿缓存
        cleaned = _sweep_cache()

        SCAN_STATE.update(removed=len(removed_ids), cache_cleaned=cleaned,
                          phase="done", scanning=False, finished_at=time.time())
        set_meta("scan_done", "1")
        set_meta("live_ver", PROCESS_VERSION)
        log(f"[scan] 完成：新增 {counter['added']}，更新 {counter['updated']}，"
            f"移除 {len(removed_ids)}，清理缓存 {cleaned}，错误 {counter['errors']}")
    except Exception as e:
        SCAN_STATE.update(phase="error", scanning=False, finished_at=time.time(),
                          last_error=str(e))
        log(f"[scan] 失败: {e}")


def start_scan():
    with _scan_lock:
        if SCAN_STATE["scanning"]:
            return False
        threading.Thread(target=_scan_worker, daemon=True).start()
        return True


# ---------------------------------------------------------------- 缩略图 / 视频提取


def make_scaled(src: Path, out: Path, maxsize: int):
    out.parent.mkdir(parents=True, exist_ok=True)
    tmp = out.parent / f"{out.stem}.{os.getpid()}.{threading.get_ident()}.tmp"
    with Image.open(src) as im:
        try:
            im = ImageOps.exif_transpose(im) or im
        except Exception:
            pass
        if im.mode in ("RGBA", "LA") or (im.mode == "P" and "transparency" in im.info):
            im = im.convert("RGBA")
            bg = Image.new("RGB", im.size, (24, 26, 31))
            bg.paste(im, mask=im.split()[-1])
            im = bg
        else:
            im = im.convert("RGB")
        im.thumbnail((maxsize, maxsize), Image.LANCZOS)
        im.save(tmp, "JPEG", quality=88)
    os.replace(tmp, out)


def make_video_thumb(src: Path, out: Path):
    out.parent.mkdir(parents=True, exist_ok=True)
    # 临时文件必须以 .jpg 结尾，ffmpeg 依赖扩展名判断输出格式
    tmp = out.parent / f"{out.stem}.{os.getpid()}.{threading.get_ident()}.tmp.jpg"
    for seek in ("1", "0"):
        r = subprocess.run(
            ["ffmpeg", "-y", "-loglevel", "error", "-ss", seek, "-i", str(src),
             "-frames:v", "1", "-vf", "scale='min(iw,1024)':-2", str(tmp)],
            capture_output=True, timeout=60,
            creationflags=getattr(subprocess, "CREATE_NO_WINDOW", 0))
        if r.returncode == 0 and tmp.exists() and tmp.stat().st_size > 0:
            os.replace(tmp, out)
            return True
    try:
        tmp.unlink(missing_ok=True)
    except Exception:
        pass
    return False


def get_row(mid):
    return get_db().execute("SELECT * FROM media WHERE id=?", (mid,)).fetchone()


# ---------------------------------------------------------------- 路由


@app.get("/")
def index():
    return render_template("index.html")


@app.get("/api/config")
def api_config():
    return jsonify({
        "page_size": max(10, int(CONFIG.get("page_size", 50))),
        "thumb_size": int(CONFIG.get("thumb_size", 1024)),
        "has_ffmpeg": HAS_FFMPEG,
    })


@app.get("/api/tree")
def api_tree():
    """按数据库中的文件夹路径构建目录树（含计数）。
    view=image/video/live 时只统计对应类型，与顶部 tab 的筛选口径一致；
    其余视图（all/favorite/groups/timeline）统计全部。"""
    view = request.args.get("view", "all")
    type_cond = {"image": "type='image' AND is_live=0",
                 "video": "type='video'",
                 "live": "is_live=1"}.get(view)
    if type_cond:
        rows = get_db().execute(
            f"SELECT folder, COUNT(*) c FROM media WHERE {type_cond} GROUP BY folder").fetchall()
    else:
        rows = get_db().execute(
            "SELECT folder, COUNT(*) c FROM media GROUP BY folder").fetchall()
    root = {"name": "全部", "path": "", "count": 0, "children": {}}
    nodes = {"": root}
    for r in rows:
        cur_path, node = "", root
        for part in Path(r["folder"]).parts:
            child_path = part if not cur_path else os.path.join(cur_path, part)
            if child_path not in nodes:
                nodes[child_path] = {"name": part, "path": child_path,
                                     "count": 0, "children": {}}
                node["children"][part] = nodes[child_path]
            nodes[child_path]["count"] += r["c"]
            node = nodes[child_path]
            cur_path = child_path
        root["count"] += r["c"]

    def dump(n):
        kids = n.get("children")
        # 无子节点时统一输出 []（而不是 {}），前端按数组遍历才不会报错
        n["children"] = [dump(c) for _, c in sorted(kids.items())] \
            if isinstance(kids, dict) and kids else []
        return n

    return jsonify(dump(root))


def _photo_where(view, folder, tree, search, ym="", date=""):
    """构建照片查询的 WHERE 条件。date: YYYY / YYYY-MM / YYYY-MM-DD（前缀匹配）或 unknown（未知时间）。"""
    where, args = [], []
    if view == "image":
        where.append("type='image' AND is_live=0")
    elif view == "video":
        where.append("type='video'")
    elif view == "live":
        where.append("is_live=1")
    elif view == "favorite":  # 收藏夹：folder 前缀 = favorite_dir
        fav = str(FAVORITE_DIR)
        esc = fav.replace("\\", "\\\\").replace("%", "\\%").replace("_", "\\_")
        where.append("(folder=? OR folder LIKE ? ESCAPE '\\')")
        args.extend([fav, esc + os.sep * 2 + "%"])
    elif view not in ("all", "timeline"):
        abort(400)
    if search:  # 文件名模糊搜索
        esc = search.replace("\\", "\\\\").replace("%", "\\%").replace("_", "\\_")
        where.append("name LIKE ? ESCAPE '\\'")
        args.append("%" + esc + "%")
    if re.fullmatch(r"\d{4}(?:-\d{2})?", ym or ""):  # 时间线跳转某年/某月
        where.append("taken_at LIKE ?")
        args.append(ym + "%")
    if date == "unknown":
        where.append("taken_at IS NULL")
    elif re.fullmatch(r"\d{4}(?:-\d{2}(?:-\d{2})?)?", date or ""):
        # 年/月/日三种分组粒度统一用前缀匹配
        where.append("taken_at LIKE ?")
        args.append(date + "%")
    if folder:
        if tree:  # 目录树点击：包含子目录
            esc = folder.replace("\\", "\\\\").replace("%", "\\%").replace("_", "\\_")
            # LIKE 模式中反斜杠是转义符（ESCAPE '\'），目录分隔符必须写成两个
            where.append("(folder=? OR folder LIKE ? ESCAPE '\\')")
            args.extend([folder, esc + os.sep * 2 + "%"])
        else:
            where.append("folder=?")
            args.append(folder)
    return where, args


@app.get("/api/photos")
def api_photos():
    view = request.args.get("view", "all")
    folder = request.args.get("folder", "").strip()
    tree = request.args.get("tree") == "1"
    search = request.args.get("search", "").strip()
    ym = request.args.get("ym", "").strip()  # 时间线跳转某年/某月
    offset = max(0, int(request.args.get("offset", 0)))
    limit = min(500, max(1, int(request.args.get("limit", 120))))
    where, args = _photo_where(view, folder, tree, search, ym)
    # 时间线必须按拍摄时间排（前端按日期分组）；其余视图可切换排序
    if view == "timeline":
        order = "(taken_at IS NULL), taken_at DESC, id DESC"
    else:
        # dir=asc/desc 控制升序/降序（默认降序）；同向排 id，键值相同时顺序稳定
        sort = request.args.get("sort", "mtime")
        d = "ASC" if request.args.get("dir") == "asc" else "DESC"
        key = {"name": "name COLLATE NOCASE", "size": "size"}.get(sort, "mtime")
        order = f"{key} {d}, id {d}"
    cond = ("WHERE " + " AND ".join(where)) if where else ""
    total = get_db().execute(f"SELECT COUNT(*) c FROM media {cond}", args).fetchone()["c"]
    rows = get_db().execute(
        f"""SELECT * FROM media {cond}
            ORDER BY {order} LIMIT ? OFFSET ?""",
        (*args, limit, offset)).fetchall()
    return jsonify({"total": total, "offset": offset, "items": [_row_json(r) for r in rows]})


def _row_json(r):
    return {
        "id": r["id"], "name": r["name"], "type": r["type"], "is_live": bool(r["is_live"]),
        "w": r["width"], "h": r["height"], "taken_at": r["taken_at"], "size": r["size"],
        "folder": r["folder"], "duration": r["duration"],
    }


@app.get("/api/ids")
def api_ids():
    """按当前筛选条件（可加 date 限定某一天）返回全部媒体 id，供时间线全选本组。"""
    view = request.args.get("view", "all")
    folder = request.args.get("folder", "").strip()
    tree = request.args.get("tree") == "1"
    search = request.args.get("search", "").strip()
    ym = request.args.get("ym", "").strip()
    date = request.args.get("date", "").strip()
    where, args = _photo_where(view, folder, tree, search, ym, date)
    cond = ("WHERE " + " AND ".join(where)) if where else ""
    rows = get_db().execute(
        f"SELECT id FROM media {cond} ORDER BY id LIMIT 2000", args).fetchall()
    return jsonify([r["id"] for r in rows])


@app.get("/api/months")
def api_months():
    """时间线跳转：有媒体存在的年份与月份（含数量）。"""
    rows = get_db().execute(
        "SELECT substr(taken_at,1,4) y, substr(taken_at,6,2) m, COUNT(*) c "
        "FROM media WHERE taken_at IS NOT NULL GROUP BY y, m ORDER BY y DESC, m DESC").fetchall()
    years, order = {}, []
    for r in rows:
        if r["y"] not in years:
            years[r["y"]] = {"year": r["y"], "count": 0, "months": []}
            order.append(r["y"])
        years[r["y"]]["count"] += r["c"]
        years[r["y"]]["months"].append({"m": r["m"], "count": r["c"]})
    return jsonify([years[y] for y in order])


@app.get("/api/folders")
def api_folders():
    rows = get_db().execute(
        """SELECT folder, COUNT(*) c, SUM(type='video') v, SUM(is_live) l
           FROM media GROUP BY folder ORDER BY folder""").fetchall()
    out = []
    for r in rows:
        cover = get_db().execute(
            "SELECT id FROM media WHERE folder=? ORDER BY (taken_at IS NULL), taken_at DESC LIMIT 1",
            (r["folder"],)).fetchone()
        out.append({"folder": r["folder"], "name": Path(r["folder"]).name or r["folder"],
                    "count": r["c"], "videos": r["v"] or 0, "live": r["l"] or 0,
                    "cover": cover["id"] if cover else None})
    return jsonify(out)


@app.post("/api/scan")
def api_scan():
    started = start_scan()
    return jsonify({"started": started, "state": SCAN_STATE})


@app.get("/api/scan/status")
def api_scan_status():
    st = dict(SCAN_STATE)
    st["total_media"] = get_db().execute("SELECT COUNT(*) c FROM media").fetchone()["c"]
    st["scan_done"] = get_meta("scan_done") is not None
    return jsonify(st)


def _unique_dest(directory: Path, name: str) -> Path:
    """找一个不存在的目标名：原名优先，重名则追加时间戳与序号，绝不覆盖。"""
    dest = directory / name
    if not dest.exists():
        return dest
    base = f"{Path(name).stem}_{int(time.time() * 1000)}"
    dest = directory / f"{base}{Path(name).suffix}"
    n = 1
    while dest.exists():
        dest = directory / f"{base}_{n}{Path(name).suffix}"
        n += 1
    return dest


def _safe_move(src: Path, dest_dir: Path, tries: int = 30) -> Path:
    """安全移动：目标重名自动改名、绝不覆盖；跨盘自动复制+校验；
    源被占用（Windows 下缩略图/预览读取中）时自动等待重试。返回实际落点。"""
    dest_dir.mkdir(parents=True, exist_ok=True)
    src_size = src.stat().st_size
    name = src.name
    last_exc = None
    for _ in range(tries):
        dest = _unique_dest(dest_dir, name)
        try:
            try:
                os.rename(str(src), str(dest))  # 同盘原子改名；目标存在则抛 FileExistsError
            except OSError as e:
                if e.errno != errno.EXDEV:  # 18: 跨盘
                    raise
                tmp = dest_dir / f".tmp_{int(time.time() * 1e6)}_{secrets.token_hex(4)}{src.suffix}"
                try:
                    with open(src, "rb") as f1, open(tmp, "xb") as f2:  # xb 独占创建，不覆盖
                        shutil.copyfileobj(f1, f2, 1024 * 1024)
                    if tmp.stat().st_size != src_size:
                        raise OSError("跨盘复制大小校验失败")
                    try:
                        os.rename(str(tmp), str(dest))
                    except FileExistsError:
                        raise  # 外层换名重试
                finally:
                    tmp.unlink(missing_ok=True)
            if dest.stat().st_size != src_size:
                raise OSError("移动后大小校验失败")
            return dest
        except FileExistsError as e:  # 目标名竞态 → 换个名字重来
            last_exc = e
            name = f"{Path(name).stem}_{secrets.token_hex(3)}{src.suffix}"
        except PermissionError as e:  # 源被占用 → 等待重试
            last_exc = e
            time.sleep(0.2)
    raise last_exc or OSError("移动失败")


def _delete_row(row) -> list:
    """删除：文件（实况图连同视频）移入回收文件夹并移除记录。"""
    # str()：_safe_move 返回 Path，直接放进 jsonify 会序列化失败（500）
    moved = [str(_safe_move(Path(row["path"]), TRASH_DIR))]
    if row["live_kind"] == "pair" and row["live_path"] and os.path.exists(row["live_path"]):
        moved.append(str(_safe_move(Path(row["live_path"]), TRASH_DIR)))
    tok = row["thumb_token"]
    get_db().execute("DELETE FROM media WHERE id=?", (row["id"],))
    _clear_cache(tok)
    for f in (THUMB_DIR / f"{row['id']}.jpg", THUMB_DIR / f"preview_{row['id']}.jpg",
              THUMB_DIR / f"live_{row['id']}.mp4"):  # 旧格式缓存
        try:
            f.unlink(missing_ok=True)
        except Exception:
            pass
    return moved


def _move_row_to(row, dest_dir: Path) -> list:
    """把文件（实况图连同配对视频）安全移动到 dest_dir，数据库记录跟随更新。"""
    dest = _safe_move(Path(row["path"]), dest_dir)
    moved = [str(dest)]
    new_live = row["live_path"]
    if row["live_kind"] == "pair" and row["live_path"] and os.path.exists(row["live_path"]):
        pd = _safe_move(Path(row["live_path"]), dest_dir)
        moved.append(str(pd))
        new_live = str(pd)
    get_db().execute("UPDATE media SET path=?, name=?, folder=?, live_path=? WHERE id=?",
                     (str(dest), dest.name, str(dest_dir), new_live, row["id"]))
    return moved


def _favorite_row(row) -> list:
    """收藏：移入收藏夹。已在收藏夹内的不重复移动。"""
    if os.path.normcase(str(Path(row["path"]).parent)) == os.path.normcase(str(FAVORITE_DIR)):
        return []
    return _move_row_to(row, FAVORITE_DIR)


def _valid_group_name(name: str) -> bool:
    return bool(name) and len(name) <= 80 and \
        not re.search(r'[\\/:*?"<>|]', name) and ".." not in name


@app.get("/api/groups")
def api_groups():
    """分组列表：groups_dir 下的子文件夹（名称/数量/封面）。"""
    groups = []
    if GROUPS_DIR.exists():
        for d in sorted(GROUPS_DIR.iterdir(), key=lambda p: p.name):
            if not d.is_dir() or d.name.startswith("."):
                continue
            esc = str(d).replace("\\", "\\\\").replace("%", "\\%").replace("_", "\\_")
            pat = esc + os.sep * 2 + "%"
            cnt = get_db().execute(
                "SELECT COUNT(*) c FROM media WHERE folder=? OR folder LIKE ? ESCAPE '\\'",
                (str(d), pat)).fetchone()["c"]
            cover = get_db().execute(
                """SELECT id FROM media WHERE folder=? OR folder LIKE ? ESCAPE '\\'
                   ORDER BY (taken_at IS NULL), taken_at DESC LIMIT 1""",
                (str(d), pat)).fetchone()
            groups.append({"name": d.name, "path": str(d), "count": cnt,
                           "cover": cover["id"] if cover else None})
    return jsonify(groups)


@app.post("/api/group/create")
def api_group_create():
    """新建分组：在 groups_dir 下创建同名子文件夹。"""
    name = (request.json or {}).get("name", "").strip()
    if not _valid_group_name(name):
        abort(400)
    d = GROUPS_DIR / name
    existed = d.exists()
    d.mkdir(parents=True, exist_ok=True)
    return jsonify({"ok": True, "name": name, "path": str(d), "existed": existed})


def _move_err(e: Exception) -> str:
    """移动/删除文件失败时的用户可读提示（批量结果与单条删除共用）。"""
    if isinstance(e, PermissionError):
        return "文件被占用（可能正在播放或被其他程序使用），请稍后重试"
    return str(e) or e.__class__.__name__


@app.post("/api/batch")
def api_batch():
    """批量操作：action = favorite | delete | move_to_group（group=分组名）。"""
    payload = request.json or {}
    action = payload.get("action")
    if action not in ("favorite", "delete", "move_to_group"):
        abort(400)
    ids = [int(i) for i in payload.get("ids", [])][:2000]
    dest_dir = None
    if action == "move_to_group":
        group = (payload.get("group") or "").strip()
        if not _valid_group_name(group):
            abort(400)
        dest_dir = GROUPS_DIR / group
    ok, failed, moved, results = 0, 0, [], []
    for mid in ids:
        row = get_row(mid)
        if not row:
            if action == "delete":
                # 删除是幂等的：记录已不存在多半是上次批量已删成功（文件已在回收目录），视为成功
                ok += 1
                results.append({"id": mid, "ok": True, "note": "已不存在"})
            else:
                results.append({"id": mid, "ok": False, "error": "记录不存在"})
                failed += 1
            continue
        try:
            if action == "favorite":
                m = _favorite_row(row)
            elif action == "move_to_group":
                m = _move_row_to(row, dest_dir)
            else:
                m = _delete_row(row)
            ok += 1
            moved.extend(m)
            results.append({"id": mid, "ok": True})
        except Exception as e:
            failed += 1
            results.append({"id": mid, "ok": False, "error": _move_err(e)})
    return jsonify({"ok": True, "success": ok, "failed": failed,
                    "moved": moved, "results": results})


@app.post("/api/delete")
def api_delete():
    mid = int(request.json.get("id", 0))
    row = get_row(mid)
    if not row:
        # 与批量删除一致：记录已不存在视为删除成功（幂等）
        return jsonify({"ok": True, "moved": [], "note": "已不存在"})
    try:
        moved = _delete_row(row)
    except Exception as e:
        # 文件被占用等：返回明确原因（HTTP 200，前端按 ok 字段提示，避免 500 白屏报错）
        return jsonify({"ok": False, "error": _move_err(e)})
    return jsonify({"ok": True, "moved": moved})


@app.post("/api/regen_thumb")
def api_regen_thumb():
    """手动重建所选媒体的缩略图缓存（修复显示异常/规则变更后的旧缓存）。
    预览图与实况视频缓存一并作废，下次访问时按需重新生成。"""
    payload = request.json or {}
    ids = [int(i) for i in payload.get("ids", [])][:500]
    ok, failed, results = 0, 0, []
    for mid in ids:
        row = get_row(mid)
        if not row:
            results.append({"id": mid, "ok": False, "error": "记录不存在"})
            failed += 1
            continue
        try:
            src = Path(row["path"])
            if not src.exists():
                raise FileNotFoundError("文件不在原位")
            tok = _ensure_token(row)
            _clear_cache(tok)
            if row["type"] == "video":
                if not (HAS_FFMPEG or shutil.which("ffmpeg")):
                    raise RuntimeError("系统未安装 ffmpeg")
                if not make_video_thumb(src, _cache_file(tok, "thumb")):
                    raise RuntimeError("ffmpeg 提取封面失败")
            elif _needs_thumb(row["type"], src.stat().st_size, src):
                make_scaled(src, _cache_file(tok, "thumb"), int(CONFIG["thumb_size"]))
            ok += 1
            results.append({"id": mid, "ok": True})
        except Exception as e:
            failed += 1
            results.append({"id": mid, "ok": False, "error": str(e)})
    return jsonify({"ok": True, "success": ok, "failed": failed, "results": results})


def thumb_min_bytes() -> int:
    """缩略图缓存阈值：超过该大小的图片才生成缓存，小图直接返回原图。"""
    try:
        return int(float(CONFIG.get("thumb_min_size_mb", 3)) * 1024 * 1024)
    except Exception:
        return 3 * 1024 * 1024


@app.get("/thumb/<int:mid>")
def thumb(mid):
    row = get_row(mid)
    if not row:
        abort(404)
    src = Path(row["path"])
    if row["type"] == "video":
        if not src.exists():
            abort(404)
        if not (HAS_FFMPEG or shutil.which("ffmpeg")):
            abort(404)
        tok = _ensure_token(row)
        cache = _cache_file(tok, "thumb")
        if not cache.exists() and not make_video_thumb(src, cache):
            abort(404)
        return send_file(cache, mimetype="image/jpeg", conditional=True, max_age=3600)
    # 图片：小图且浏览器可直接显示的格式才直接返回原图，否则用缓存缩略图
    if not src.exists():
        abort(404)
    if src.stat().st_size <= thumb_min_bytes() and _browser_native(src):
        return send_file(src, conditional=True)
    tok = _ensure_token(row)
    cache = _cache_file(tok, "thumb")
    if not cache.exists():
        try:
            make_scaled(src, cache, int(CONFIG["thumb_size"]))
        except Exception:
            abort(404)
    return send_file(cache, mimetype="image/jpeg", conditional=True, max_age=3600)


# 详情图原图预览：按文件头判断浏览器能否直接显示（.jpg 后缀可能是 HEIC）
@app.get("/preview/<int:mid>")
def preview(mid):
    row = get_row(mid)
    if not row or row["type"] == "video":
        abort(404)
    src = Path(row["path"])
    if not src.exists():
        abort(404)
    if _browser_native(src):
        return send_file(src, conditional=True)
    # 浏览器不支持的格式（HEIC/HEIF/TIFF 等）用大尺寸缓存预览图
    tok = _ensure_token(row)
    cache = _cache_file(tok, "preview")
    if not cache.exists():
        try:
            make_scaled(src, cache, int(CONFIG["preview_size"]))
        except Exception:
            abort(404)
    return send_file(cache, mimetype="image/jpeg", conditional=True, max_age=3600)


@app.get("/live/<int:mid>")
def live_video(mid):
    row = get_row(mid)
    if not row or not row["is_live"]:
        abort(404)
    if row["live_kind"] == "pair" and row["live_path"] and os.path.exists(row["live_path"]):
        return send_file(row["live_path"], conditional=True)
    tok = _ensure_token(row)
    cache = _cache_file(tok, "live")
    if not cache.exists():
        off = row["live_offset"]
        if off is None or not os.path.exists(row["path"]):
            abort(404)
        cache.parent.mkdir(parents=True, exist_ok=True)
        tmp = THUMB_DIR / f"{tok}.{os.getpid()}.tmp.mp4"
        with open(row["path"], "rb") as fin, open(tmp, "wb") as fout:
            fin.seek(off)
            shutil.copyfileobj(fin, fout, 1024 * 1024)
        os.replace(tmp, cache)
    return send_file(cache, mimetype="video/mp4", conditional=True)


@app.get("/file/<int:mid>")
def file_route(mid):
    row = get_row(mid)
    if not row:
        abort(404)
    return send_file(row["path"], conditional=True,
                     as_attachment=bool(request.args.get("dl")),
                     download_name=row["name"])


# ---------------------------------------------------------------- 启动


def main():
    global HAS_FFMPEG, HAS_FFPROBE
    parser = argparse.ArgumentParser(description="Web 瀑布流相册")
    parser.add_argument("--config", default=str(BASE_DIR / "config.json"))
    args = parser.parse_args()

    load_config(Path(args.config))
    init_db()
    HAS_FFMPEG = bool(shutil.which("ffmpeg"))
    HAS_FFPROBE = bool(shutil.which("ffprobe"))
    log(f"环境检测 - pillow-heif: {HAS_HEIF}, ffmpeg: {HAS_FFMPEG}, ffprobe: {HAS_FFPROBE}")
    if not HAS_FFMPEG:
        log("警告: 未检测到系统 ffmpeg，视频封面与时长不可用（不影响图片浏览；"
            "安装 ffmpeg 后重新扫描即可生成视频封面）")

    if not get_meta("scan_done"):
        log("首次运行，自动执行一次扫描（之后请在页面中手动扫描）")
        start_scan()
    else:
        log("已有数据库，跳过自动扫描（可在页面右上角手动扫描）")

    if CONFIG.get("auto_open_browser"):
        url = f"http://{CONFIG['host']}:{CONFIG['port']}"
        threading.Timer(1.5, lambda: webbrowser.open(url)).start()

    host, port = CONFIG["host"], int(CONFIG["port"])
    try:
        from waitress import serve  # 生产级 WSGI 服务器，无开发服务器警告
        log(f"服务已启动: http://{host}:{port}")
        serve(app, host=host, port=port,
              threads=max(1, int(CONFIG.get("server_threads", 1))))
    except ImportError:
        log("未安装 waitress，回退到 Flask 开发服务器（建议: pip install waitress）")
        log(f"服务已启动: http://{host}:{port}")
        app.run(host=host, port=port, debug=CONFIG["debug"],
                use_reloader=False, threaded=True)


if __name__ == "__main__":
    main()
