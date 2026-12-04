# -*- coding: utf-8 -*-
"""端到端验证 /api/regen_thumb：清缓存 + 按新规则重建（含 HEIC 样本）。"""
import json
import shutil
import sys
import tempfile
from pathlib import Path

BASE = Path(__file__).resolve().parent
tmp = Path(tempfile.mkdtemp(prefix="gallery_regen_test_"))

# 临时环境：src 目录放样本，独立 config/数据库/缓存
src = tmp / "src"
src.mkdir()
from pillow_heif import register_heif_opener
register_heif_opener()
from PIL import Image

# 生成一个真 HEIC（带渐变内容，体积可到几百 KB，低于 3MB 阈值以复现原始 bug 场景）
heic_master = Image.new("RGB", (1600, 1200))
for x in range(0, 1600, 8):
    for y in range(0, 1200, 8):
        pass
heic_master = Image.effect_noise((1600, 1200), 60).convert("RGB")
samples = {}
for ext in (".heif", ".jpg"):
    name = f"heic_sample{ext}"
    heic_master.save(src / name, "HEIF", quality=75)
    samples[ext] = src / name

# 再造一张真 JPEG 小图（浏览器原生格式、小于阈值）
small = src / "small_real.jpg"
Image.new("RGB", (80, 60), (200, 100, 50)).save(small, "JPEG")
# 一段真视频（若系统有 ffmpeg 造 1 秒测试片，否则跳过视频项）
import shutil as _sh
video = None
if _sh.which("ffmpeg"):
    import subprocess
    video = src / "clip.mp4"
    subprocess.run(["ffmpeg", "-y", "-loglevel", "error", "-f", "lavfi",
                    "-i", "testsrc=duration=1:size=320x240:rate=10", str(video)],
                   check=True, capture_output=True)

cfg = tmp / "config.json"
cfg.write_text(json.dumps({
    "paths_file": str(tmp / "paths.txt"),
    "db_file": str(tmp / "db.sqlite"),
    "thumb_dir": str(tmp / "thumbs"),
    "favorite_dir": str(tmp / "fav"),
    "trash_dir": str(tmp / "trash"),
    "groups_dir": str(tmp / "groups"),
    "thumb_min_size_mb": 3,
    "auto_open_browser": False,
    "password_enabled": False,
}, ensure_ascii=False), encoding="utf-8")
(tmp / "paths.txt").write_text(str(src), encoding="utf-8")

sys.path.insert(0, str(BASE))
import app as gallery  # noqa: E402

gallery.load_config(cfg)
gallery.init_db()
gallery.HAS_FFMPEG = bool(_sh.which("ffmpeg"))
gallery.HAS_FFPROBE = bool(_sh.which("ffprobe"))
gallery.set_meta("scan_done", "1")  # 跳过自动扫描，手动触发并等待

gallery.start_scan()
while gallery.SCAN_STATE["scanning"]:
    import time
    time.sleep(0.1)

rows = gallery.get_db().execute("SELECT id, name, type, is_live FROM media ORDER BY id").fetchall()
print("=== 扫描入库 ===")
for r in rows:
    print(dict(r))

client = gallery.app.test_client()

def id_of(name_frag):
    return next(r["id"] for r in rows if name_frag in r["name"])

print("\n=== /api/regen_thumb 全量重做 ===")
resp = client.post("/api/regen_thumb", json={"ids": [r["id"] for r in rows]})
d = resp.get_json()
print("status:", resp.status_code, "->", json.dumps(d, ensure_ascii=False))
assert resp.status_code == 200 and d["failed"] == 0, d

print("\n=== 重做后缓存文件与路由 ===")
ok = True
for r in rows:
    tok = gallery.get_db().execute("SELECT thumb_token FROM media WHERE id=?", (r["id"],)).fetchone()["thumb_token"]
    thumb = gallery._cache_file(tok, "thumb")
    # 清掉缓存再调 /thumb，验证路由能用新缓存兜底（而非吃旧缓存）
    thumb.unlink(missing_ok=True)
    rt = client.get(f"/thumb/{r['id']}")
    rp = client.get(f"/preview/{r['id']}") if r["type"] == "image" else None
    line = (f"{r['name']:<20} type={r['type']:<5} live={r['is_live']} "
            f"thumb={rt.status_code}/{rt.content_type} size={len(rt.data)}")
    if rp is not None:
        line += f" preview={rp.status_code}/{rp.content_type} size={len(rp.data)}"
    print(line)
    if rt.status_code != 200 or "image" not in rt.content_type:
        ok = False
    if rp is not None and rp.status_code != 200:
        ok = False

print("\n=== 边界：不存在的 id / 不存在的文件 ===")
resp = client.post("/api/regen_thumb", json={"ids": [99999]})
d = resp.get_json()
print("missing id:", d)
assert d["failed"] == 1 and d["results"][0]["error"] == "记录不存在"

ghost = src / "ghost.jpg"
Image.new("RGB", (10, 10)).save(ghost, "JPEG")
gallery.start_scan()
while gallery.SCAN_STATE["scanning"]:
    import time
    time.sleep(0.1)
gid = gallery.get_db().execute("SELECT id FROM media WHERE name='ghost.jpg'").fetchone()["id"]
ghost.unlink()
resp = client.post("/api/regen_thumb", json={"ids": [gid]})
d = resp.get_json()
print("missing file:", d)
assert d["failed"] == 1 and "不在原位" in d["results"][0]["error"]

# 清理
shutil.rmtree(tmp, ignore_errors=True)
print("\n结果:", "PASS" if ok else "FAIL")
sys.exit(0 if ok else 1)
