//! 轻量、容错的 ZIP / ZIP64 读取器。
//!
//! 压缩包图库只需要中央目录里的条目元数据，以及按条目读取图片。`zip` crate
//! 在部分大于 4GB、由第三方工具生成、ZIP64 字段顺序不规范的包上会直接拒绝
//! 整个目录，用户看到的就是“扫描失败 / 一直读取条目”。这里直接解析 EOCD、
//! ZIP64 EOCD 和中央目录，读取时再定位本地文件头，避免为了拿条目数量而
//! 把整个大文件读一遍，也避免异常目录长度导致的内存/IO 卡死。

use anyhow::{anyhow, bail, Context, Result};
use chrono::{Local, TimeZone};
use flate2::read::DeflateDecoder;
use std::fs::File;
use std::io::{BufReader, BufWriter, Read, Seek, SeekFrom, Write};
use std::path::Path;

const EOCD_SIG: u32 = 0x0605_4b50;
const ZIP64_EOCD_SIG: u32 = 0x0606_4b50;
const ZIP64_LOCATOR_SIG: u32 = 0x0706_4b50;
const CENTRAL_SIG: u32 = 0x0201_4b50;
const LOCAL_SIG: u32 = 0x0403_4b50;
const MAX_CENTRAL_ENTRIES: u64 = 2_000_000;
const MAX_TAIL: u64 = 128 * 1024;

#[derive(Debug, Clone)]
pub(crate) struct ZipEntryMeta {
    /// 在原始中央目录中的位置。数据库沿用这个值，不能用过滤后的序号。
    pub index: usize,
    pub name: String,
    pub is_dir: bool,
    pub size: u64,
    pub compressed_size: u64,
    pub crc32: u32,
    pub header_offset: u64,
    pub method: u16,
    pub flags: u16,
    /// 中央目录里的 DOS 最后修改时间；0 表示该条目没有可用时间。
    pub mtime: i64,
}

impl ZipEntryMeta {
    pub fn is_encrypted(&self) -> bool {
        self.flags & 0x0001 != 0
    }
}

pub(crate) struct ZipFile {
    file: File,
    file_len: u64,
    entries: Vec<ZipEntryMeta>,
}

impl ZipFile {
    pub fn open(path: &Path) -> Result<Self> {
        let file = File::open(path)
            .with_context(|| format!("打开压缩包失败: {}", path.display()))?;
        let file_len = file.metadata()?.len();
        let entries = read_central_directory(&file, file_len)?;
        Ok(Self {
            file,
            file_len,
            entries,
        })
    }

    pub fn entries(&self) -> &[ZipEntryMeta] {
        &self.entries
    }

    pub fn entry(&self, index: i64) -> Option<&ZipEntryMeta> {
        let index = usize::try_from(index).ok()?;
        // 正常情况下中央目录条目索引就是它在 Vec 中的位置。只有目录损坏、
        // 个别条目被跳过时索引才会不稠密，此时回退二分查找。
        if let Some(entry) = self.entries.get(index) {
            if entry.index == index {
                return Some(entry);
            }
        }
        self.entries
            .binary_search_by_key(&index, |entry| entry.index)
            .ok()
            .map(|position| &self.entries[position])
    }

    /// 读取一个条目并解压到内存。`max_bytes` 是解压后的硬上限，防止
    /// 异常 ZIP64 尺寸把进程内存打满。
    pub fn read_entry(&mut self, index: i64, max_bytes: u64) -> Result<Vec<u8>> {
        let entry = self
            .entry(index)
            .cloned()
            .ok_or_else(|| anyhow!("压缩包条目不存在: {}", index))?;
        let data_offset = self.prepare_entry_meta(&entry, max_bytes)?;
        self.file.seek(SeekFrom::Start(data_offset))?;
        let reader = (&mut self.file).take(entry.compressed_size);
        let mut output = Vec::with_capacity(
            usize::try_from(entry.size.min(max_bytes))
                .unwrap_or(0)
                .min(8 * 1024 * 1024),
        );
        match entry.method {
            0 => {
                read_limited(reader, &mut output, max_bytes)?;
            }
            8 => {
                read_limited(DeflateDecoder::new(reader), &mut output, max_bytes)?;
            }
            other => bail!("压缩包条目使用了暂不支持的压缩方式 {}: {}", other, entry.name),
        }
        Ok(output)
    }

    /// 读取并流式写入目标文件。用于解压缓存和收藏复制；失败时由调用方清理半成品。
    pub fn extract_entry_to_file(
        &mut self,
        index: i64,
        dest: &Path,
        max_bytes: u64,
    ) -> Result<u64> {
        let entry = self
            .entry(index)
            .cloned()
            .ok_or_else(|| anyhow!("压缩包条目不存在: {}", index))?;
        self.extract_entry_meta_to_file(&entry, dest, max_bytes)
    }

    /// 已经持有条目元数据时直接解压，避免再次按索引查找。
    pub fn extract_entry_meta_to_file(
        &mut self,
        entry: &ZipEntryMeta,
        dest: &Path,
        max_bytes: u64,
    ) -> Result<u64> {
        let data_offset = self.prepare_entry_meta(entry, max_bytes)?;
        self.file.seek(SeekFrom::Start(data_offset))?;
        let reader = (&mut self.file).take(entry.compressed_size);
        let mut writer = BufWriter::new(File::create(dest)?);
        let written = match entry.method {
            0 => copy_limited(reader, &mut writer, max_bytes)?,
            8 => copy_limited(DeflateDecoder::new(reader), &mut writer, max_bytes)?,
            other => bail!("压缩包条目使用了暂不支持的压缩方式 {}: {}", other, entry.name),
        };
        writer.flush()?;
        Ok(written)
    }

    /// 校验条目元数据并定位本地文件头之后的数据起点，供内存读取和流式读取共用。
    fn prepare_entry_meta(&mut self, entry: &ZipEntryMeta, max_bytes: u64) -> Result<u64> {
        if entry.is_dir {
            bail!("这是目录条目，不能读取: {}", entry.name);
        }
        if entry.is_encrypted() {
            bail!("压缩包条目已加密，暂不支持读取: {}", entry.name);
        }
        if entry.size > max_bytes {
            bail!("压缩包条目过大: {}（{} 字节）", entry.name, entry.size);
        }
        if entry.compressed_size > max_bytes.saturating_add(1024 * 1024) {
            bail!(
                "压缩包条目压缩体积异常: {}（{} 字节）",
                entry.name,
                entry.compressed_size
            );
        }

        self.file.seek(SeekFrom::Start(entry.header_offset))?;
        let mut header = [0u8; 30];
        self.file
            .read_exact(&mut header)
            .context("读取 ZIP 本地文件头失败")?;
        if le_u32(&header[0..4]) != LOCAL_SIG {
            bail!("ZIP 本地文件头损坏: {}", entry.name);
        }
        let name_len = le_u16(&header[26..28]) as u64;
        let extra_len = le_u16(&header[28..30]) as u64;
        let data_offset = entry
            .header_offset
            .checked_add(30)
            .and_then(|value| value.checked_add(name_len))
            .and_then(|value| value.checked_add(extra_len))
            .ok_or_else(|| anyhow!("ZIP 条目偏移溢出: {}", entry.name))?;
        let data_end = data_offset
            .checked_add(entry.compressed_size)
            .ok_or_else(|| anyhow!("ZIP 条目长度溢出: {}", entry.name))?;
        if data_offset > self.file_len || data_end > self.file_len {
            bail!("ZIP 条目数据超出文件范围: {}", entry.name);
        }
        Ok(data_offset)
    }
}

fn read_limited(mut reader: impl Read, output: &mut Vec<u8>, max_bytes: u64) -> Result<()> {
    let mut limited = (&mut reader).take(max_bytes.saturating_add(1));
    limited.read_to_end(output)?;
    if output.len() as u64 > max_bytes {
        bail!("压缩包条目解压后超过大小限制（{} 字节）", max_bytes);
    }
    Ok(())
}

fn copy_limited(mut reader: impl Read, writer: &mut impl Write, max_bytes: u64) -> Result<u64> {
    let mut limited = (&mut reader).take(max_bytes.saturating_add(1));
    let copied = std::io::copy(&mut limited, writer)?;
    if copied > max_bytes {
        bail!("压缩包条目解压后超过大小限制（{} 字节）", max_bytes);
    }
    Ok(copied)
}

#[derive(Debug, Clone, Copy)]
struct CentralDirectoryInfo {
    entries: u64,
    size: u64,
    offset: u64,
}

fn read_central_directory(file: &File, file_len: u64) -> Result<Vec<ZipEntryMeta>> {
    let end = read_end_record(file, file_len)?;
    if end.entries > MAX_CENTRAL_ENTRIES {
        bail!(
            "压缩包条目数量异常（{} 个），已停止读取以保护内存",
            end.entries
        );
    }
    if end.offset > file_len
        || end.size > file_len
        || end
            .offset
            .checked_add(end.size)
            .map(|value| value > file_len)
            .unwrap_or(true)
    {
        bail!(
            "ZIP 中央目录范围异常：offset={} size={} file={}",
            end.offset,
            end.size,
            file_len
        );
    }

    let mut reader = BufReader::with_capacity(256 * 1024, ReaderAt {
        file,
        pos: end.offset,
    });
    let mut remaining = end.size;
    let mut entries = Vec::with_capacity(usize::try_from(end.entries).unwrap_or(0).min(4096));
    for index in 0..end.entries {
        if remaining < 46 {
            break;
        }
        let mut fixed = [0u8; 46];
        if reader.read_exact(&mut fixed).is_err() {
            break;
        }
        remaining = remaining.saturating_sub(46);
        if le_u32(&fixed[0..4]) != CENTRAL_SIG {
            // 有些工具在中央目录末尾附加数字签名；不是条目就停止。
            break;
        }
        let flags = le_u16(&fixed[8..10]);
        let method = le_u16(&fixed[10..12]);
        let mtime = dos_datetime_to_unix(le_u16(&fixed[12..14]), le_u16(&fixed[14..16]));
        let crc32 = le_u32(&fixed[16..20]);
        let mut compressed_size = le_u32(&fixed[20..24]) as u64;
        let mut size = le_u32(&fixed[24..28]) as u64;
        let name_len = le_u16(&fixed[28..30]) as usize;
        let extra_len = le_u16(&fixed[30..32]) as usize;
        let comment_len = le_u16(&fixed[32..34]) as usize;
        let mut header_offset = le_u32(&fixed[42..46]) as u64;
        let external_attrs = le_u32(&fixed[38..42]);

        if (name_len + extra_len + comment_len) as u64 > remaining {
            break;
        }
        let mut name_raw = vec![0u8; name_len];
        let mut extra = vec![0u8; extra_len];
        let mut comment = vec![0u8; comment_len];
        if reader.read_exact(&mut name_raw).is_err()
            || reader.read_exact(&mut extra).is_err()
            || reader.read_exact(&mut comment).is_err()
        {
            break;
        }
        remaining = remaining.saturating_sub((name_len + extra_len + comment_len) as u64);

        // ZIP64 extra 只在对应 32 位字段为哨兵值时出现，字段顺序固定：
        // uncompressed, compressed, local header offset, disk start。
        if size == 0xFFFF_FFFF
            || compressed_size == 0xFFFF_FFFF
            || header_offset == 0xFFFF_FFFF
        {
            if let Some(zip64) = find_extra_field(&extra, 0x0001) {
                let mut pos = 0usize;
                if size == 0xFFFF_FFFF {
                    if pos + 8 > zip64.len() {
                        continue;
                    }
                    size = le_u64(&zip64[pos..pos + 8]);
                    pos += 8;
                }
                if compressed_size == 0xFFFF_FFFF {
                    if pos + 8 > zip64.len() {
                        continue;
                    }
                    compressed_size = le_u64(&zip64[pos..pos + 8]);
                    pos += 8;
                }
                if header_offset == 0xFFFF_FFFF {
                    if pos + 8 > zip64.len() {
                        continue;
                    }
                    header_offset = le_u64(&zip64[pos..pos + 8]);
                }
            }
        }

        let name = decode_name(&name_raw, flags);
        let normalized = name.replace('\\', "/");
        let is_dir = normalized.ends_with('/') || (external_attrs & 0x10 != 0);
        entries.push(ZipEntryMeta {
            index: usize::try_from(index).unwrap_or(usize::MAX),
            name: normalized,
            is_dir,
            size,
            compressed_size,
            crc32,
            header_offset,
            method,
            flags,
            mtime,
        });
        if remaining == 0 {
            break;
        }
    }

    if entries.is_empty() && end.entries > 0 {
        bail!("ZIP 中央目录无法解析");
    }
    Ok(entries)
}

fn read_end_record(file: &File, file_len: u64) -> Result<CentralDirectoryInfo> {
    if file_len < 22 {
        bail!("ZIP 文件太小，缺少 EOCD 目录");
    }
    let tail_len = file_len.min(MAX_TAIL);
    let tail_start = file_len.saturating_sub(tail_len);
    let mut tail = vec![0u8; tail_len as usize];
    let mut reader = File::try_clone(file)?;
    reader.seek(SeekFrom::Start(tail_start))?;
    reader.read_exact(&mut tail)?;

    let eocd = find_eocd(&tail).ok_or_else(|| anyhow!("ZIP 缺少 EOCD 目录"))?;
    let mut entries = le_u16(&tail[eocd + 10..eocd + 12]) as u64;
    let mut size = le_u32(&tail[eocd + 12..eocd + 16]) as u64;
    let mut offset = le_u32(&tail[eocd + 16..eocd + 20]) as u64;

    let needs_zip64 = entries == 0xFFFF || size == 0xFFFF_FFFF || offset == 0xFFFF_FFFF;
    if needs_zip64 || has_zip64_locator(&tail, eocd) {
        if let Some(zip64) = read_zip64_end(file, tail_start, &tail, eocd)? {
            entries = zip64.entries;
            size = zip64.size;
            offset = zip64.offset;
        } else if needs_zip64 {
            bail!("ZIP64 目录缺失或损坏");
        }
    }

    Ok(CentralDirectoryInfo {
        entries,
        size,
        offset,
    })
}

fn has_zip64_locator(tail: &[u8], eocd: usize) -> bool {
    eocd >= 20 && le_u32(&tail[eocd - 20..eocd - 16]) == ZIP64_LOCATOR_SIG
}

fn read_zip64_end(
    file: &File,
    tail_start: u64,
    tail: &[u8],
    eocd: usize,
) -> Result<Option<CentralDirectoryInfo>> {
    let locator_pos = if has_zip64_locator(tail, eocd) {
        Some(eocd - 20)
    } else {
        (0..eocd.saturating_sub(4))
            .rev()
            .find(|pos| le_u32(&tail[*pos..*pos + 4]) == ZIP64_LOCATOR_SIG)
    };
    let Some(locator_pos) = locator_pos else {
        return Ok(None);
    };
    let zip64_offset = le_u64(&tail[locator_pos + 8..locator_pos + 16]);
    if zip64_offset > file.metadata()?.len().saturating_sub(56) {
        return Ok(None);
    }

    let mut reader = File::try_clone(file)?;
    reader.seek(SeekFrom::Start(zip64_offset))?;
    let mut fixed = [0u8; 56];
    reader.read_exact(&mut fixed)?;
    if le_u32(&fixed[0..4]) != ZIP64_EOCD_SIG {
        return Ok(None);
    }
    let record_size = le_u64(&fixed[4..12]);
    if record_size < 44 {
        return Ok(None);
    }
    let entries = le_u64(&fixed[32..40]);
    let size = le_u64(&fixed[40..48]);
    let offset = le_u64(&fixed[48..56]);
    let _ = (tail_start, zip64_offset);
    Ok(Some(CentralDirectoryInfo {
        entries,
        size,
        offset,
    }))
}

fn find_eocd(tail: &[u8]) -> Option<usize> {
    let mut search_end = tail.len();
    let mut fallback = None;
    while search_end >= 22 {
        let Some(pos) = tail[..search_end]
            .windows(4)
            .rposition(|window| le_u32(window) == EOCD_SIG)
        else {
            break;
        };
        if pos + 22 <= tail.len() {
            let comment_len = le_u16(&tail[pos + 20..pos + 22]) as usize;
            if pos + 22 + comment_len == tail.len() {
                return Some(pos);
            }
            if pos + 22 + comment_len <= tail.len() {
                fallback.get_or_insert(pos);
            }
        }
        search_end = pos;
    }
    fallback
}

fn find_extra_field<'a>(extra: &'a [u8], wanted: u16) -> Option<&'a [u8]> {
    let mut pos = 0usize;
    while pos + 4 <= extra.len() {
        let id = le_u16(&extra[pos..pos + 2]);
        let len = le_u16(&extra[pos + 2..pos + 4]) as usize;
        let start = pos + 4;
        let end = start.checked_add(len)?;
        if end > extra.len() {
            return None;
        }
        if id == wanted {
            return Some(&extra[start..end]);
        }
        pos = end;
    }
    None
}

fn decode_name(raw: &[u8], flags: u16) -> String {
    let bytes = raw.strip_suffix(&[0]).unwrap_or(raw);
    if flags & 0x0800 != 0 {
        return String::from_utf8_lossy(bytes).into_owned();
    }
    if let Ok(name) = std::str::from_utf8(bytes) {
        return name.to_string();
    }
    let (decoded, _, _) = encoding_rs::GBK.decode(bytes);
    decoded.into_owned()
}

/// ZIP 中央目录使用 DOS 日期/时间，精度 2 秒且没有时区。这里按本机时区
/// 转成 Unix 时间戳；非法日期返回 0，排序时再回退到文件名。
fn dos_datetime_to_unix(dos_time: u16, dos_date: u16) -> i64 {
    if dos_date == 0 {
        return 0;
    }
    let year = 1980 + ((dos_date >> 9) & 0x7f) as i32;
    let month = ((dos_date >> 5) & 0x0f) as u32;
    let day = (dos_date & 0x1f) as u32;
    let hour = ((dos_time >> 11) & 0x1f) as u32;
    let minute = ((dos_time >> 5) & 0x3f) as u32;
    let second = ((dos_time & 0x1f) as u32) * 2;
    let Some(date) = chrono::NaiveDate::from_ymd_opt(year, month, day) else {
        return 0;
    };
    let Some(time) = chrono::NaiveTime::from_hms_opt(hour, minute, second) else {
        return 0;
    };
    Local
        .from_local_datetime(&date.and_time(time))
        .single()
        .map(|value| value.timestamp())
        .unwrap_or(0)
}

fn le_u16(bytes: &[u8]) -> u16 {
    u16::from_le_bytes([bytes[0], bytes[1]])
}

fn le_u32(bytes: &[u8]) -> u32 {
    u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]])
}

fn le_u64(bytes: &[u8]) -> u64 {
    u64::from_le_bytes([
        bytes[0], bytes[1], bytes[2], bytes[3], bytes[4], bytes[5], bytes[6], bytes[7],
    ])
}

/// `BufReader` 需要 `Read`，而中央目录解析需要从指定偏移开始读，不能改变
/// `ZipFile` 后续读取条目的文件游标。`ReaderAt` 用独立的 `&File` 定位。
struct ReaderAt<'a> {
    file: &'a File,
    pos: u64,
}

impl Read for ReaderAt<'_> {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        let mut file = self.file.try_clone()?;
        file.seek(SeekFrom::Start(self.pos))?;
        let read = file.read(buf)?;
        self.pos = self.pos.saturating_add(read as u64);
        Ok(read)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Seek, SeekFrom, Write};
    use std::time::{SystemTime, UNIX_EPOCH};

    fn temp_zip_path(tag: &str) -> std::path::PathBuf {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        std::env::temp_dir().join(format!(
            "gallery-zip-read-{}-{}-{}.zip",
            tag,
            std::process::id(),
            nanos
        ))
    }

    fn local_header(name: &[u8], size: u64, compressed: u64, zip64: bool) -> Vec<u8> {
        let mut out = Vec::new();
        out.extend_from_slice(&LOCAL_SIG.to_le_bytes());
        out.extend_from_slice(&45u16.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&0u32.to_le_bytes());
        if zip64 {
            out.extend_from_slice(&u32::MAX.to_le_bytes());
            out.extend_from_slice(&u32::MAX.to_le_bytes());
        } else {
            out.extend_from_slice(&(compressed as u32).to_le_bytes());
            out.extend_from_slice(&(size as u32).to_le_bytes());
        }
        out.extend_from_slice(&(name.len() as u16).to_le_bytes());
        let extra_len = if zip64 { 20u16 } else { 0 };
        out.extend_from_slice(&extra_len.to_le_bytes());
        out.extend_from_slice(name);
        if zip64 {
            out.extend_from_slice(&0x0001u16.to_le_bytes());
            out.extend_from_slice(&16u16.to_le_bytes());
            out.extend_from_slice(&size.to_le_bytes());
            out.extend_from_slice(&compressed.to_le_bytes());
        }
        out
    }

    fn central_header(
        name: &[u8],
        size: u64,
        compressed: u64,
        offset: u64,
        zip64_size: bool,
        zip64_offset: bool,
    ) -> Vec<u8> {
        let mut out = Vec::new();
        out.extend_from_slice(&CENTRAL_SIG.to_le_bytes());
        out.extend_from_slice(&45u16.to_le_bytes());
        out.extend_from_slice(&45u16.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&0u32.to_le_bytes());
        if zip64_size {
            out.extend_from_slice(&u32::MAX.to_le_bytes());
            out.extend_from_slice(&u32::MAX.to_le_bytes());
        } else {
            out.extend_from_slice(&(compressed as u32).to_le_bytes());
            out.extend_from_slice(&(size as u32).to_le_bytes());
        }
        out.extend_from_slice(&(name.len() as u16).to_le_bytes());
        let mut extra = Vec::new();
        if zip64_size {
            extra.extend_from_slice(&size.to_le_bytes());
            extra.extend_from_slice(&compressed.to_le_bytes());
        }
        if zip64_offset {
            extra.extend_from_slice(&offset.to_le_bytes());
        }
        let extra_len = if extra.is_empty() { 0 } else { 4 + extra.len() };
        out.extend_from_slice(&(extra_len as u16).to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&0u32.to_le_bytes());
        if zip64_offset {
            out.extend_from_slice(&u32::MAX.to_le_bytes());
        } else {
            out.extend_from_slice(&(offset as u32).to_le_bytes());
        }
        out.extend_from_slice(name);
        if !extra.is_empty() {
            out.extend_from_slice(&0x0001u16.to_le_bytes());
            out.extend_from_slice(&(extra.len() as u16).to_le_bytes());
            out.extend_from_slice(&extra);
        }
        out
    }

    fn end_records(cd_offset: u64, cd_size: u64, entries: u64) -> Vec<u8> {
        let zip64_offset = cd_offset + cd_size;
        let mut out = Vec::new();
        out.extend_from_slice(&ZIP64_EOCD_SIG.to_le_bytes());
        out.extend_from_slice(&44u64.to_le_bytes());
        out.extend_from_slice(&45u16.to_le_bytes());
        out.extend_from_slice(&45u16.to_le_bytes());
        out.extend_from_slice(&0u32.to_le_bytes());
        out.extend_from_slice(&0u32.to_le_bytes());
        out.extend_from_slice(&entries.to_le_bytes());
        out.extend_from_slice(&entries.to_le_bytes());
        out.extend_from_slice(&cd_size.to_le_bytes());
        out.extend_from_slice(&cd_offset.to_le_bytes());

        out.extend_from_slice(&ZIP64_LOCATOR_SIG.to_le_bytes());
        out.extend_from_slice(&0u32.to_le_bytes());
        out.extend_from_slice(&zip64_offset.to_le_bytes());
        out.extend_from_slice(&1u32.to_le_bytes());

        out.extend_from_slice(&EOCD_SIG.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&0xFFFFu16.to_le_bytes());
        out.extend_from_slice(&0xFFFFu16.to_le_bytes());
        out.extend_from_slice(&u32::MAX.to_le_bytes());
        out.extend_from_slice(&u32::MAX.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out
    }

    #[test]
    fn reads_zip64_directory() {
        let path = temp_zip_path("small");
        let data = b"small payload";
        let name = b"image.jpg";
        let local = local_header(name, data.len() as u64, data.len() as u64, false);
        let mut file = File::create(&path).unwrap();
        file.write_all(&local).unwrap();
        file.write_all(data).unwrap();
        let cd_offset = (local.len() + data.len()) as u64;
        let central = central_header(name, data.len() as u64, data.len() as u64, 0, false, false);
        file.write_all(&central).unwrap();
        file.write_all(&end_records(cd_offset, central.len() as u64, 1))
            .unwrap();
        drop(file);

        let mut zip = ZipFile::open(&path).unwrap();
        assert_eq!(zip.entries().len(), 1);
        assert_eq!(zip.entries()[0].name, "image.jpg");
        assert_eq!(zip.read_entry(0, 1024).unwrap(), data);
        let extracted = temp_zip_path("extracted");
        let written = zip.extract_entry_to_file(0, &extracted, 1024).unwrap();
        assert_eq!(written, data.len() as u64);
        assert_eq!(std::fs::read(&extracted).unwrap(), data);
        let _ = std::fs::remove_file(extracted);
        let _ = std::fs::remove_file(path);
    }

    #[test]
    #[ignore = "需要创建 4GB 稀疏文件，手动执行以验证 ZIP64 大包"]
    fn reads_zip64_offsets_past_four_gigabytes() {
        const HUGE: u64 = 4 * 1024 * 1024 * 1024 + 1024 * 1024;
        let path = temp_zip_path("huge");
        let huge_name = b"huge.bin";
        let small_name = b"portrait.jpg";
        let small_data = b"portrait payload";

        let huge_local = local_header(huge_name, HUGE, HUGE, true);
        let huge_data_start = huge_local.len() as u64;
        let small_offset = huge_data_start + HUGE;
        let small_local = local_header(
            small_name,
            small_data.len() as u64,
            small_data.len() as u64,
            false,
        );

        let mut file = File::create(&path).unwrap();
        file.write_all(&huge_local).unwrap();
        file.seek(SeekFrom::Start(small_offset)).unwrap();
        file.write_all(&small_local).unwrap();
        file.write_all(small_data).unwrap();
        let cd_offset = small_offset + small_local.len() as u64 + small_data.len() as u64;
        file.seek(SeekFrom::Start(cd_offset)).unwrap();

        let huge_central = central_header(huge_name, HUGE, HUGE, 0, true, false);
        let small_central = central_header(
            small_name,
            small_data.len() as u64,
            small_data.len() as u64,
            small_offset,
            false,
            true,
        );
        file.write_all(&huge_central).unwrap();
        file.write_all(&small_central).unwrap();
        let cd_size = (huge_central.len() + small_central.len()) as u64;
        file.write_all(&end_records(cd_offset, cd_size, 2)).unwrap();
        file.sync_all().unwrap();
        drop(file);

        let file_len = std::fs::metadata(&path).unwrap().len();
        assert!(file_len > HUGE);
        let mut zip = ZipFile::open(&path).unwrap();
        assert_eq!(zip.entries().len(), 2);
        assert_eq!(zip.entries()[0].size, HUGE);
        assert_eq!(zip.entries()[1].header_offset, small_offset);
        assert_eq!(zip.read_entry(1, 1024).unwrap(), small_data);
        assert!(zip.read_entry(0, 1024).is_err());
        let _ = std::fs::remove_file(path);
    }
}

