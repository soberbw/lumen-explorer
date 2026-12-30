use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

use sha2::{Digest, Sha256};

use crate::thumbs::{PreviewBitmap, load_preview_image};

#[cfg(windows)]
use std::os::windows::process::CommandExt;

#[cfg(windows)]
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

static BROWSER_EXE: OnceLock<Option<PathBuf>> = OnceLock::new();
static RENDER_MUTEX: Mutex<()> = Mutex::new(());
static TEMP_SEQ: AtomicU64 = AtomicU64::new(1);

fn find_headless_browser() -> Option<&'static Path> {
    BROWSER_EXE
        .get_or_init(|| {
            let mut candidates: Vec<PathBuf> = Vec::new();
            for env_var in ["ProgramFiles(x86)", "ProgramFiles", "LocalAppData"] {
                if let Ok(base) = std::env::var(env_var) {
                    let b = PathBuf::from(base);
                    candidates.push(b.join(r"Microsoft\Edge\Application\msedge.exe"));
                    candidates.push(b.join(r"Google\Chrome\Application\chrome.exe"));
                }
            }
            candidates.into_iter().find(|p| p.is_file())
        })
        .as_deref()
}

fn cache_root_dir() -> PathBuf {
    dirs::data_local_dir()
        .unwrap_or_else(std::env::temp_dir)
        .join("Lumen")
        .join("html_preview_cache")
}

fn profile_root_dir() -> PathBuf {
    dirs::data_local_dir()
        .unwrap_or_else(std::env::temp_dir)
        .join("Lumen")
        .join("EdgePreviewProfile")
}

fn path_to_file_uri(path: &Path) -> String {
    let raw = path.to_string_lossy();
    let stripped = raw.strip_prefix(r"\\?\").unwrap_or(&raw);
    let forward = stripped.replace('\\', "/");
    let mut out = String::with_capacity(forward.len() + 16);
    out.push_str("file:///");
    for b in forward.as_bytes() {
        let keep = matches!(
            *b,
            b'A'..=b'Z'
                | b'a'..=b'z'
                | b'0'..=b'9'
                | b'-'
                | b'_'
                | b'.'
                | b'~'
                | b'/'
                | b':'
        );
        if keep {
            out.push(*b as char);
        } else {
            out.push('%');
            out.push_str(&format!("{:02X}", b));
        }
    }
    out
}

fn prune_old_cache_files(dir: &Path) {
    let Ok(rd) = std::fs::read_dir(dir) else {
        return;
    };
    let mut files: Vec<(PathBuf, std::time::SystemTime)> = rd
        .flatten()
        .filter_map(|e| {
            let p = e.path();
            if p.extension().and_then(|x| x.to_str()) != Some("png") {
                return None;
            }
            let mtime = e
                .metadata()
                .ok()
                .and_then(|m| m.modified().ok())
                .unwrap_or(std::time::SystemTime::UNIX_EPOCH);
            Some((p, mtime))
        })
        .collect();
    if files.len() <= 48 {
        return;
    }
    files.sort_by_key(|(_, t)| *t);
    for (p, _) in files.into_iter().take(16) {
        let _ = std::fs::remove_file(p);
    }
}

fn render_uri_to_png(uri: &str, out_png: &Path, cancel: &AtomicBool) -> bool {
    if cancel.load(Ordering::Relaxed) {
        return false;
    }
    let Some(browser) = find_headless_browser() else {
        return false;
    };

    let Ok(_guard) = RENDER_MUTEX.lock() else {
        return false;
    };
    if cancel.load(Ordering::Relaxed) {
        return false;
    }
    if out_png.is_file() && out_png.metadata().map_or(false, |m| m.len() > 256) {
        return true;
    }

    let profile_dir = profile_root_dir();
    let _ = std::fs::create_dir_all(&profile_dir);
    let seq = TEMP_SEQ.fetch_add(1, Ordering::Relaxed);
    let tmp_png = out_png.with_file_name(format!(
        "part_{}_{seq}.png",
        std::process::id()
    ));
    let _ = std::fs::remove_file(&tmp_png);

    let mut cmd = Command::new(browser);
    cmd.args([
        "--headless=new",
        "--disable-gpu",
        "--no-first-run",
        "--no-default-browser-check",
        "--disable-background-networking",
        "--disable-sync",
        "--metrics-recording-only",
        "--hide-scrollbars",
        "--force-device-scale-factor=1.5",
        "--window-size=1060,1280",
        "--virtual-time-budget=350",
    ])
    .arg(format!("--user-data-dir={}", profile_dir.display()))
    .arg(format!("--screenshot={}", tmp_png.display()))
    .arg(uri)
    .stdin(Stdio::null())
    .stdout(Stdio::null())
    .stderr(Stdio::null());

    #[cfg(windows)]
    cmd.creation_flags(CREATE_NO_WINDOW);

    let Ok(mut child) = cmd.spawn() else {
        return false;
    };

    let start = Instant::now();
    let max_wait = Duration::from_secs(9);
    loop {
        if cancel.load(Ordering::Relaxed) || start.elapsed() > max_wait {
            let _ = child.kill();
            let _ = child.wait();
            let _ = std::fs::remove_file(&tmp_png);
            return false;
        }
        match child.try_wait() {
            Ok(Some(status)) => {
                if !status.success() {
                    let _ = std::fs::remove_file(&tmp_png);
                    return false;
                }
                break;
            }
            Ok(None) => std::thread::sleep(Duration::from_millis(40)),
            Err(_) => {
                let _ = child.kill();
                let _ = std::fs::remove_file(&tmp_png);
                return false;
            }
        }
    }

    if tmp_png.is_file() && tmp_png.metadata().map_or(false, |m| m.len() > 256) {
        let _ = std::fs::rename(&tmp_png, out_png);
        out_png.is_file()
    } else {
        let _ = std::fs::remove_file(&tmp_png);
        false
    }
}

/// Renders a local `.html` / `.htm` / `.xhtml` file headlessly via installed Edge/Chrome
/// with zero visible window or focus interruption, caching the PNG screenshot by file key.
pub fn render_html_file_preview(
    path: &Path,
    modified_ms: i64,
    size: u64,
    max_img_px: u32,
    cancel: &AtomicBool,
) -> Option<PreviewBitmap> {
    if cancel.load(Ordering::Relaxed) || !path.is_file() {
        return None;
    }
    let dir = cache_root_dir();
    let _ = std::fs::create_dir_all(&dir);

    let mut hasher = Sha256::new();
    hasher.update(b"html-v1:");
    hasher.update(path.to_string_lossy().as_bytes());
    hasher.update(modified_ms.to_le_bytes());
    hasher.update(size.to_le_bytes());
    let key = format!("{:x}", hasher.finalize());
    let cache_png = dir.join(format!("{}.png", &key[..24]));

    if !cache_png.is_file() {
        let uri = path_to_file_uri(path);
        if !render_uri_to_png(&uri, &cache_png, cancel) {
            return None;
        }
        prune_old_cache_files(&dir);
    }

    if cancel.load(Ordering::Relaxed) {
        return None;
    }
    load_preview_image(&cache_png, max_img_px)
}

/// Renders in-memory HTML bytes (for archive entries) via a temporary `.html` file cleanly.
pub fn render_html_bytes_preview(
    raw_html: &[u8],
    cache_tag: &str,
    max_img_px: u32,
    cancel: &AtomicBool,
) -> Option<PreviewBitmap> {
    if cancel.load(Ordering::Relaxed) || raw_html.is_empty() {
        return None;
    }
    let dir = cache_root_dir();
    let _ = std::fs::create_dir_all(&dir);

    let mut hasher = Sha256::new();
    hasher.update(b"html-bytes-v1:");
    hasher.update(cache_tag.as_bytes());
    hasher.update((raw_html.len() as u64).to_le_bytes());
    hasher.update(&raw_html[..raw_html.len().min(4096)]);
    let key = format!("{:x}", hasher.finalize());
    let cache_png = dir.join(format!("{}.png", &key[..24]));

    if !cache_png.is_file() {
        let seq = TEMP_SEQ.fetch_add(1, Ordering::Relaxed);
        let tmp_html = dir.join(format!("tmp_{}_{seq}.html", std::process::id()));
        if std::fs::write(&tmp_html, raw_html).is_err() {
            return None;
        }
        let uri = path_to_file_uri(&tmp_html);
        let ok = render_uri_to_png(&uri, &cache_png, cancel);
        let _ = std::fs::remove_file(&tmp_html);
        if !ok {
            return None;
        }
        prune_old_cache_files(&dir);
    }

    if cancel.load(Ordering::Relaxed) {
        return None;
    }
    load_preview_image(&cache_png, max_img_px)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn encodes_file_uri_with_unicode_paths() {
        let u = path_to_file_uri(Path::new(r"\\?\X:\漫威观影手册 V4.html"));
        assert!(u.starts_with("file:///X:/"));
        assert!(u.contains("%20V4.html"));
        assert!(!u.contains('\\'));
    }
}
