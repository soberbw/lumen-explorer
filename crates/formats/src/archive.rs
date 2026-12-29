use std::fs::{self, File};
use std::io::{self, Read};
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};

use flate2::read::GzDecoder;
use sevenz_rust2::ArchiveReader as SevenZReader;
use tar::Archive as TarArchive;
use zip::ZipArchive;

#[derive(Debug, Clone)]
pub struct ArchiveEntryInfo {
    pub full_path: String,
    pub name: String,
    pub is_dir: bool,
    pub size: u64,
    pub compressed_size: u64,
}

pub fn is_previewable_archive_image(path_or_name: &str) -> bool {
    let base = path_or_name.rsplit(['/', '\\']).next().unwrap_or(path_or_name);
    if base.starts_with("._") {
        return false;
    }
    let ext = base.rsplit('.').next().unwrap_or("").to_ascii_lowercase();
    matches!(
        ext.as_str(),
        "png"
            | "jpg"
            | "jpeg"
            | "webp"
            | "gif"
            | "bmp"
            | "ico"
            | "svg"
            | "svgz"
            | "tif"
            | "tiff"
            | "psd"
            | "avif"
    )
}

fn normalize_inner_path(raw: &str) -> String {
    let s = raw.replace('\\', "/");
    s.trim_matches('/').trim_start_matches("./").to_owned()
}

fn decode_zip_entry_name(
    raw_bytes: &[u8],
    fallback_str: &str,
    decoder: Option<fn(&[u8]) -> Option<String>>,
) -> String {
    if let Ok(utf8) = std::str::from_utf8(raw_bytes) {
        return utf8.to_owned();
    }
    if let Some(dec) = decoder {
        if let Some(decoded) = dec(raw_bytes) {
            return decoded;
        }
    }
    fallback_str.to_owned()
}

fn sanitize_rel_path(raw: &str) -> Option<PathBuf> {
    let normalized = raw.replace('\\', "/");
    let mut rel = PathBuf::new();
    for comp in Path::new(&normalized).components() {
        match comp {
            Component::Normal(p) => rel.push(p),
            Component::CurDir => {}
            Component::ParentDir | Component::RootDir | Component::Prefix(_) => return None,
        }
    }
    (!rel.as_os_str().is_empty()).then_some(rel)
}

pub fn list_archive_entries(archive_path: &Path) -> anyhow::Result<Vec<ArchiveEntryInfo>> {
    list_archive_entries_with_decoder(archive_path, None)
}

pub fn list_archive_entries_with_decoder(
    archive_path: &Path,
    raw_decoder: Option<fn(&[u8]) -> Option<String>>,
) -> anyhow::Result<Vec<ArchiveEntryInfo>> {
    let ext = archive_path
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    let name_lower = archive_path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();

    if ext == "zip" {
        let f = File::open(archive_path)?;
        let mut zip = ZipArchive::new(f)?;
        let mut out = Vec::with_capacity(zip.len());
        for i in 0..zip.len() {
            let Ok(entry) = zip.by_index_raw(i) else {
                continue;
            };
            let decoded = decode_zip_entry_name(entry.name_raw(), entry.name(), raw_decoder);
            let raw = decoded.trim_end_matches(['/', '\\']).to_owned();
            if raw.is_empty() {
                continue;
            }
            let name = raw.rsplit(['/', '\\']).next().unwrap_or(&raw).to_owned();
            out.push(ArchiveEntryInfo {
                full_path: raw.replace('\\', "/"),
                name,
                is_dir: entry.is_dir(),
                size: entry.size(),
                compressed_size: entry.compressed_size(),
            });
        }
        return Ok(out);
    }

    if ext == "7z" {
        let f = File::open(archive_path)?;
        let reader = SevenZReader::new(f, sevenz_rust2::Password::empty())?;
        let mut out = Vec::new();
        for entry in &reader.archive().files {
            let raw = entry.name().trim_end_matches(['/', '\\']).to_owned();
            if raw.is_empty() {
                continue;
            }
            let name = raw.rsplit(['/', '\\']).next().unwrap_or(&raw).to_owned();
            out.push(ArchiveEntryInfo {
                full_path: raw.replace('\\', "/"),
                name,
                is_dir: entry.is_directory(),
                size: entry.size(),
                compressed_size: 0,
            });
        }
        return Ok(out);
    }

    if ext == "tar" || name_lower.ends_with(".tar.gz") || name_lower.ends_with(".tgz") {
        let f = File::open(archive_path)?;
        let mut out = Vec::new();
        if ext == "tar" {
            let mut ar = TarArchive::new(f);
            for e in ar.entries()? {
                let e = e?;
                let p = e.path()?.to_string_lossy().replace('\\', "/");
                let raw = p.trim_end_matches('/').to_owned();
                if raw.is_empty() {
                    continue;
                }
                let name = raw.rsplit('/').next().unwrap_or(&raw).to_owned();
                out.push(ArchiveEntryInfo {
                    full_path: raw,
                    name,
                    is_dir: e.header().entry_type().is_dir(),
                    size: e.size(),
                    compressed_size: e.size(),
                });
            }
        } else {
            let gz = GzDecoder::new(f);
            let mut ar = TarArchive::new(gz);
            for e in ar.entries()? {
                let e = e?;
                let p = e.path()?.to_string_lossy().replace('\\', "/");
                let raw = p.trim_end_matches('/').to_owned();
                if raw.is_empty() {
                    continue;
                }
                let name = raw.rsplit('/').next().unwrap_or(&raw).to_owned();
                out.push(ArchiveEntryInfo {
                    full_path: raw,
                    name,
                    is_dir: e.header().entry_type().is_dir(),
                    size: e.size(),
                    compressed_size: e.size(),
                });
            }
        }
        return Ok(out);
    }

    anyhow::bail!("暂不支持直览该压缩格式：.{ext}")
}

/// Reads up to `max_bytes` for a single archive entry in memory.
pub fn read_archive_entry_bytes(
    archive_path: &Path,
    inner_path: &str,
    max_bytes: usize,
    raw_decoder: Option<fn(&[u8]) -> Option<String>>,
) -> anyhow::Result<Vec<u8>> {
    let target = normalize_inner_path(inner_path);
    if target.is_empty() {
        anyhow::bail!("目标路径为空");
    }
    let ext = archive_path
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    let name_lower = archive_path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();

    if ext == "zip" {
        let f = File::open(archive_path)?;
        let mut zip = ZipArchive::new(f)?;
        for i in 0..zip.len() {
            let matches_idx = {
                let Ok(raw_ent) = zip.by_index_raw(i) else {
                    continue;
                };
                if raw_ent.is_dir() {
                    false
                } else {
                    let decoded = decode_zip_entry_name(raw_ent.name_raw(), raw_ent.name(), raw_decoder);
                    normalize_inner_path(&decoded) == target
                }
            };
            if matches_idx {
                let entry = zip.by_index(i)?;
                let mut buf = Vec::with_capacity((entry.size() as usize).min(max_bytes));
                entry.take(max_bytes as u64).read_to_end(&mut buf)?;
                return Ok(buf);
            }
        }
        anyhow::bail!("压缩包中未找到文件：{target}");
    }

    if ext == "7z" {
        let f = File::open(archive_path)?;
        let mut reader = SevenZReader::new(f, sevenz_rust2::Password::empty())?;
        let mut found: Option<Vec<u8>> = None;
        reader.for_each_entries(|entry, r| {
            if found.is_none() && !entry.is_directory() && normalize_inner_path(entry.name()) == target {
                let mut buf = Vec::with_capacity((entry.size() as usize).min(max_bytes));
                r.take(max_bytes as u64)
                    .read_to_end(&mut buf)
                    .map_err(|e| sevenz_rust2::Error::Io(e, "".into()))?;
                found = Some(buf);
                return Ok(false);
            }
            Ok(true)
        })?;
        return found.ok_or_else(|| anyhow::anyhow!("7z 压缩包中未找到文件：{target}"));
    }

    if ext == "tar" || name_lower.ends_with(".tar.gz") || name_lower.ends_with(".tgz") {
        let f = File::open(archive_path)?;
        let mut found: Option<Vec<u8>> = None;
        if ext == "tar" {
            let mut ar = TarArchive::new(f);
            for e in ar.entries()? {
                let e = e?;
                let p = normalize_inner_path(&e.path()?.to_string_lossy());
                if !e.header().entry_type().is_dir() && p == target {
                    let mut buf = Vec::with_capacity((e.size() as usize).min(max_bytes));
                    e.take(max_bytes as u64).read_to_end(&mut buf)?;
                    found = Some(buf);
                    break;
                }
            }
        } else {
            let gz = GzDecoder::new(f);
            let mut ar = TarArchive::new(gz);
            for e in ar.entries()? {
                let e = e?;
                let p = normalize_inner_path(&e.path()?.to_string_lossy());
                if !e.header().entry_type().is_dir() && p == target {
                    let mut buf = Vec::with_capacity((e.size() as usize).min(max_bytes));
                    e.take(max_bytes as u64).read_to_end(&mut buf)?;
                    found = Some(buf);
                    break;
                }
            }
        }
        return found.ok_or_else(|| anyhow::anyhow!("TAR 压缩包中未找到文件：{target}"));
    }

    anyhow::bail!("暂不支持从 .{ext} 读取单个条目")
}

/// Extracts up to `max_images` small/medium preview images inside an archive in a single pass.
pub fn extract_archive_preview_images(
    archive_path: &Path,
    max_images: usize,
    max_bytes_per_img: usize,
    raw_decoder: Option<fn(&[u8]) -> Option<String>>,
) -> Vec<(String, u64, Vec<u8>)> {
    let mut out = Vec::new();
    if max_images == 0 {
        return out;
    }
    let ext = archive_path
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    let name_lower = archive_path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();

    if ext == "zip" {
        let Ok(f) = File::open(archive_path) else {
            return out;
        };
        let Ok(mut zip) = ZipArchive::new(f) else {
            return out;
        };
        for i in 0..zip.len() {
            if out.len() >= max_images {
                break;
            }
            let meta = {
                let Ok(raw_ent) = zip.by_index_raw(i) else {
                    continue;
                };
                if raw_ent.is_dir() || raw_ent.size() == 0 || raw_ent.size() > max_bytes_per_img as u64 {
                    continue;
                }
                let decoded = decode_zip_entry_name(raw_ent.name_raw(), raw_ent.name(), raw_decoder);
                let norm = normalize_inner_path(&decoded);
                if !is_previewable_archive_image(&norm) {
                    continue;
                }
                (norm, raw_ent.size())
            };
            if let Ok(entry) = zip.by_index(i) {
                let mut buf = Vec::with_capacity((meta.1 as usize).min(max_bytes_per_img));
                if entry.take(max_bytes_per_img as u64).read_to_end(&mut buf).is_ok() && !buf.is_empty() {
                    out.push((meta.0, meta.1, buf));
                }
            }
        }
        return out;
    }

    if ext == "7z" {
        let Ok(f) = File::open(archive_path) else {
            return out;
        };
        let Ok(mut reader) = SevenZReader::new(f, sevenz_rust2::Password::empty()) else {
            return out;
        };
        let _ = reader.for_each_entries(|entry, r| {
            if out.len() >= max_images {
                return Ok(false);
            }
            let norm = normalize_inner_path(entry.name());
            if !entry.is_directory()
                && entry.size() > 0
                && entry.size() <= max_bytes_per_img as u64
                && is_previewable_archive_image(&norm)
            {
                let mut buf = Vec::with_capacity(entry.size() as usize);
                if r.take(max_bytes_per_img as u64).read_to_end(&mut buf).is_ok() && !buf.is_empty() {
                    out.push((norm, entry.size(), buf));
                }
            }
            Ok(true)
        });
        return out;
    }

    if ext == "tar" || name_lower.ends_with(".tar.gz") || name_lower.ends_with(".tgz") {
        let Ok(f) = File::open(archive_path) else {
            return out;
        };
        if ext == "tar" {
            let mut ar = TarArchive::new(f);
            if let Ok(entries) = ar.entries() {
                for e in entries.flatten() {
                    if out.len() >= max_images {
                        break;
                    }
                    let Ok(p) = e.path() else { continue };
                    let norm = normalize_inner_path(&p.to_string_lossy());
                    let sz = e.size();
                    if !e.header().entry_type().is_dir()
                        && sz > 0
                        && sz <= max_bytes_per_img as u64
                        && is_previewable_archive_image(&norm)
                    {
                        let mut buf = Vec::with_capacity(sz as usize);
                        if e.take(max_bytes_per_img as u64).read_to_end(&mut buf).is_ok() && !buf.is_empty() {
                            out.push((norm, sz, buf));
                        }
                    }
                }
            }
        } else {
            let gz = GzDecoder::new(f);
            let mut ar = TarArchive::new(gz);
            if let Ok(entries) = ar.entries() {
                for e in entries.flatten() {
                    if out.len() >= max_images {
                        break;
                    }
                    let Ok(p) = e.path() else { continue };
                    let norm = normalize_inner_path(&p.to_string_lossy());
                    let sz = e.size();
                    if !e.header().entry_type().is_dir()
                        && sz > 0
                        && sz <= max_bytes_per_img as u64
                        && is_previewable_archive_image(&norm)
                    {
                        let mut buf = Vec::with_capacity(sz as usize);
                        if e.take(max_bytes_per_img as u64).read_to_end(&mut buf).is_ok() && !buf.is_empty() {
                            out.push((norm, sz, buf));
                        }
                    }
                }
            }
        }
    }

    out
}

/// Safely extracts archive into `dest_dir` with path-traversal protection and cancellation.
pub fn extract_archive(
    archive_path: &Path,
    dest_dir: &Path,
    cancel: &AtomicBool,
) -> anyhow::Result<usize> {
    fs::create_dir_all(dest_dir)?;
    let ext = archive_path
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    let name_lower = archive_path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();

    if ext == "zip" {
        let f = File::open(archive_path)?;
        let mut zip = ZipArchive::new(f)?;
        let mut count = 0usize;
        for i in 0..zip.len() {
            if cancel.load(Ordering::Relaxed) {
                anyhow::bail!("已取消解压");
            }
            let mut entry = zip.by_index(i)?;
            let Some(rel) = sanitize_rel_path(entry.name()) else {
                continue;
            };
            let out_path = dest_dir.join(rel);
            if entry.is_dir() {
                fs::create_dir_all(&out_path)?;
            } else {
                if let Some(parent) = out_path.parent() {
                    fs::create_dir_all(parent)?;
                }
                let mut out_f = File::create(&out_path)?;
                io::copy(&mut entry, &mut out_f)?;
                count += 1;
            }
        }
        return Ok(count);
    }

    if ext == "7z" {
        let f = File::open(archive_path)?;
        let mut reader = SevenZReader::new(f, sevenz_rust2::Password::empty())?;
        let mut count = 0usize;
        reader.for_each_entries(|entry, r| {
            if cancel.load(Ordering::Relaxed) {
                return Err(sevenz_rust2::Error::Other("已取消解压".into()));
            }
            let Some(rel) = sanitize_rel_path(entry.name()) else {
                return Ok(true);
            };
            let target = dest_dir.join(rel);
            if entry.is_directory() {
                fs::create_dir_all(&target).map_err(|e| sevenz_rust2::Error::Io(e, "".into()))?;
            } else {
                if let Some(parent) = target.parent() {
                    fs::create_dir_all(parent).map_err(|e| sevenz_rust2::Error::Io(e, "".into()))?;
                }
                let mut out_f = File::create(&target).map_err(|e| sevenz_rust2::Error::Io(e, "".into()))?;
                io::copy(r, &mut out_f).map_err(|e| sevenz_rust2::Error::Io(e, "".into()))?;
                count += 1;
            }
            Ok(true)
        })?;
        return Ok(count);
    }

    if ext == "tar" || name_lower.ends_with(".tar.gz") || name_lower.ends_with(".tgz") {
        let f = File::open(archive_path)?;
        let mut count = 0usize;
        if ext == "tar" {
            let mut ar = TarArchive::new(f);
            for e in ar.entries()? {
                if cancel.load(Ordering::Relaxed) {
                    anyhow::bail!("已取消解压");
                }
                let mut e = e?;
                let p = e.path()?.to_string_lossy().into_owned();
                let Some(rel) = sanitize_rel_path(&p) else {
                    continue;
                };
                let target = dest_dir.join(rel);
                if e.header().entry_type().is_dir() {
                    fs::create_dir_all(&target)?;
                } else {
                    if let Some(parent) = target.parent() {
                        fs::create_dir_all(parent)?;
                    }
                    let mut out_f = File::create(&target)?;
                    io::copy(&mut e, &mut out_f)?;
                    count += 1;
                }
            }
        } else {
            let gz = GzDecoder::new(f);
            let mut ar = TarArchive::new(gz);
            for e in ar.entries()? {
                if cancel.load(Ordering::Relaxed) {
                    anyhow::bail!("已取消解压");
                }
                let mut e = e?;
                let p = e.path()?.to_string_lossy().into_owned();
                let Some(rel) = sanitize_rel_path(&p) else {
                    continue;
                };
                let target = dest_dir.join(rel);
                if e.header().entry_type().is_dir() {
                    fs::create_dir_all(&target)?;
                } else {
                    if let Some(parent) = target.parent() {
                        fs::create_dir_all(parent)?;
                    }
                    let mut out_f = File::create(&target)?;
                    io::copy(&mut e, &mut out_f)?;
                    count += 1;
                }
            }
        }
        return Ok(count);
    }

    anyhow::bail!("暂不支持解压该格式：.{ext}")
}

/// Compresses `sources` into a `.zip` file atomically (temp file -> rename).
pub fn create_zip_archive(sources: &[PathBuf], zip_path: &Path, cancel: &AtomicBool) -> anyhow::Result<usize> {
    let tmp_path = zip_path.with_extension("zip.lumen_tmp");
    let f = File::create(&tmp_path)?;
    let mut writer = zip::ZipWriter::new(f);
    let opts = zip::write::SimpleFileOptions::default()
        .compression_method(zip::CompressionMethod::Deflated);

    let mut count = 0usize;
    let mut buf = vec![0u8; 64 * 1024];

    for src in sources {
        if cancel.load(Ordering::Relaxed) {
            drop(writer);
            let _ = fs::remove_file(&tmp_path);
            anyhow::bail!("已取消压缩");
        }
        let base_name = src
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| "item".to_owned());

        if src.is_file() {
            writer.start_file(&base_name, opts)?;
            let mut rf = File::open(src)?;
            loop {
                let n = rf.read(&mut buf)?;
                if n == 0 {
                    break;
                }
                io::Write::write_all(&mut writer, &buf[..n])?;
            }
            count += 1;
        } else if src.is_dir() {
            let mut stack = vec![(src.clone(), base_name)];
            while let Some((dir, rel_prefix)) = stack.pop() {
                if cancel.load(Ordering::Relaxed) {
                    drop(writer);
                    let _ = fs::remove_file(&tmp_path);
                    anyhow::bail!("已取消压缩");
                }
                writer.add_directory(format!("{rel_prefix}/"), opts)?;
                let Ok(rd) = fs::read_dir(&dir) else { continue };
                for entry in rd.flatten() {
                    let p = entry.path();
                    let name = entry.file_name().to_string_lossy().into_owned();
                    let rel = format!("{rel_prefix}/{name}");
                    if p.is_dir() {
                        stack.push((p, rel));
                    } else if p.is_file() {
                        writer.start_file(&rel, opts)?;
                        let mut rf = File::open(&p)?;
                        loop {
                            let n = rf.read(&mut buf)?;
                            if n == 0 {
                                break;
                            }
                            io::Write::write_all(&mut writer, &buf[..n])?;
                        }
                        count += 1;
                    }
                }
            }
        }
    }

    writer.finish()?;
    if zip_path.exists() {
        let _ = fs::remove_file(zip_path);
    }
    fs::rename(&tmp_path, zip_path)?;
    Ok(count)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;
    use tempfile::TempDir;

    #[test]
    fn create_list_and_extract_zip_roundtrip() {
        let tmp = TempDir::new().unwrap();
        let src_dir = tmp.path().join("素材目录");
        let sub = src_dir.join("子文件夹");
        fs::create_dir_all(&sub).unwrap();
        fs::write(src_dir.join("说明.txt"), b"hello lumen \xe4\xb8\xad\xe6\x96\x87").unwrap();
        fs::write(sub.join("data.bin"), &[42u8; 4096]).unwrap();

        let zip_path = tmp.path().join("打包测试.zip");
        let cancel = AtomicBool::new(false);
        let packed = create_zip_archive(&[src_dir.clone()], &zip_path, &cancel).unwrap();
        assert_eq!(packed, 2);

        let entries = list_archive_entries(&zip_path).unwrap();
        assert!(entries.iter().any(|e| e.full_path.contains("说明.txt")));
        assert!(entries.iter().any(|e| e.full_path.contains("data.bin")));

        let bytes = read_archive_entry_bytes(&zip_path, "素材目录/说明.txt", 4096, None).unwrap();
        assert_eq!(bytes, b"hello lumen \xe4\xb8\xad\xe6\x96\x87");

        let out_dir = tmp.path().join("解压目标");
        let extracted = extract_archive(&zip_path, &out_dir, &cancel).unwrap();
        assert!(extracted >= 2);
        assert_eq!(
            fs::read(out_dir.join("素材目录").join("说明.txt")).unwrap(),
            b"hello lumen \xe4\xb8\xad\xe6\x96\x87"
        );
        assert_eq!(
            fs::read(out_dir.join("素材目录").join("子文件夹").join("data.bin")).unwrap(),
            vec![42u8; 4096]
        );
    }

    #[test]
    fn zip_slip_traversal_entries_are_rejected() {
        let tmp = TempDir::new().unwrap();
        let zip_path = tmp.path().join("malicious.zip");
        let f = File::create(&zip_path).unwrap();
        let mut zw = zip::ZipWriter::new(f);
        let opts = zip::write::SimpleFileOptions::default();
        zw.start_file("../escape.txt", opts).unwrap();
        zw.write_all(b"escaped").unwrap();
        zw.start_file("safe/inside.txt", opts).unwrap();
        zw.write_all(b"ok").unwrap();
        zw.finish().unwrap();

        let dest = tmp.path().join("sandbox_extract");
        let cancel = AtomicBool::new(false);
        let _ = extract_archive(&zip_path, &dest, &cancel).unwrap();
        assert!(!tmp.path().join("escape.txt").exists());
        assert_eq!(fs::read_to_string(dest.join("safe/inside.txt")).unwrap(), "ok");
    }
}
