use std::io::Read;
use std::os::windows::process::CommandExt;
use std::path::Path;
use std::process::{Command, Stdio};

use lumen_formats::archive::{
    ArchiveEntryInfo, extract_archive_preview_images, is_previewable_archive_image,
    list_archive_entries_with_decoder, read_archive_entry_bytes,
};

use crate::wide::decode_windows_ansi;

const CREATE_NO_WINDOW: u32 = 0x0800_0000;

fn tar_exe_path() -> &'static str {
    r"C:\Windows\System32\tar.exe"
}

fn list_via_bsdtar(archive_path: &Path) -> anyhow::Result<Vec<ArchiveEntryInfo>> {
    let out = Command::new(tar_exe_path())
        .arg("-tf")
        .arg(archive_path)
        .creation_flags(CREATE_NO_WINDOW)
        .output()?;
    if !out.status.success() {
        let stderr = decode_windows_ansi(&out.stderr).unwrap_or_default();
        anyhow::bail!("无法读取压缩包内容：{}", stderr.trim());
    }
    let text = decode_windows_ansi(&out.stdout)
        .unwrap_or_else(|| String::from_utf8_lossy(&out.stdout).into_owned());
    let mut entries = Vec::new();
    for line in text.lines() {
        let trimmed = line.trim_end_matches(['\r', '\n']);
        if trimmed.is_empty() {
            continue;
        }
        let is_dir = trimmed.ends_with(['/', '\\']);
        let norm = trimmed.replace('\\', "/").trim_matches('/').to_owned();
        if norm.is_empty() {
            continue;
        }
        let name = norm.rsplit('/').next().unwrap_or(&norm).to_owned();
        entries.push(ArchiveEntryInfo {
            full_path: norm,
            name,
            is_dir,
            size: 0,
            compressed_size: 0,
        });
    }
    Ok(entries)
}

fn read_via_bsdtar(archive_path: &Path, inner_path: &str, max_bytes: usize) -> anyhow::Result<Vec<u8>> {
    let norm = inner_path.replace('\\', "/").trim_matches('/').to_owned();
    let mut child = Command::new(tar_exe_path())
        .arg("-xOf")
        .arg(archive_path)
        .arg("--")
        .arg(&norm)
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .creation_flags(CREATE_NO_WINDOW)
        .spawn()?;
    let mut buf = Vec::new();
    if let Some(stdout) = child.stdout.take() {
        stdout.take(max_bytes as u64).read_to_end(&mut buf)?;
    }
    let status = child.wait()?;
    if !status.success() || buf.is_empty() {
        anyhow::bail!("无法从压缩包读取条目：{norm}");
    }
    Ok(buf)
}

/// Lists archive entries using pure-Rust codecs + Windows ANSI filename decoding first,
/// falling back to `bsdtar` (`tar.exe`) for `.rar`, `.cab`, `.iso`, `.tar.xz`, `.tar.bz2`, `.tar.zst`, etc.
pub fn list_archive_smart(archive_path: &Path) -> anyhow::Result<Vec<ArchiveEntryInfo>> {
    match list_archive_entries_with_decoder(archive_path, Some(decode_windows_ansi)) {
        Ok(entries) => Ok(entries),
        Err(rust_err) => list_via_bsdtar(archive_path).map_err(|_| rust_err),
    }
}

/// Reads single archive entry bytes via pure-Rust codecs first, falling back to `bsdtar` (`tar.exe`)
/// for Zstd/BZip2/Deflate64 `.zip`, `.rar`, `.tar.xz`, `.tar.zst`, etc.
pub fn read_archive_entry_bytes_smart(
    archive_path: &Path,
    inner_path: &str,
    max_bytes: usize,
) -> anyhow::Result<Vec<u8>> {
    match read_archive_entry_bytes(archive_path, inner_path, max_bytes, Some(decode_windows_ansi)) {
        Ok(bytes) => Ok(bytes),
        Err(rust_err) => read_via_bsdtar(archive_path, inner_path, max_bytes).map_err(|_| rust_err),
    }
}

/// Extracts up to `max_images` preview images from an archive (pure-Rust single-pass first,
/// then `bsdtar` fallback for `.rar`, Zstd/Deflate64 `.zip`, `.tar.xz`, etc.).
pub fn extract_archive_preview_images_smart(
    archive_path: &Path,
    max_images: usize,
    max_bytes_per_img: usize,
) -> Vec<(String, u64, Vec<u8>)> {
    let direct = extract_archive_preview_images(
        archive_path,
        max_images,
        max_bytes_per_img,
        Some(decode_windows_ansi),
    );
    if !direct.is_empty() {
        return direct;
    }
    let Ok(entries) = list_archive_smart(archive_path) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for e in entries {
        if out.len() >= max_images {
            break;
        }
        if e.is_dir || !is_previewable_archive_image(&e.full_path) {
            continue;
        }
        if e.size > max_bytes_per_img as u64 {
            continue;
        }
        if let Ok(bytes) = read_archive_entry_bytes_smart(archive_path, &e.full_path, max_bytes_per_img) {
            if !bytes.is_empty() {
                let sz = bytes.len() as u64;
                out.push((e.full_path, if e.size > 0 { e.size } else { sz }, bytes));
            }
        }
    }
    out
}
