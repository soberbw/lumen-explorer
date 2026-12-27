//! Silent, zero-prompt, atomic self-updater for Lumen (`soberbw/lumen-explorer`).
//!
//! Design:
//! 1. Avoids GitHub REST API rate limits by resolving `HEAD /releases/latest` redirect -> `/releases/tag/vX.Y.Z`.
//! 2. Verifies downloaded `Lumen-Portable-x64.zip` against `SHA256SUMS.txt` from the exact same release tag.
//! 3. Extracts & verifies `lumen.exe.staged` inside `<exe_dir>/.lumen_update/` (same volume for atomic NTFS rename).
//! 4. Applies seamlessly on exit (`apply_staged_on_exit`) OR on next launch (`prepare_and_apply_on_startup`)
//!    OR immediately on user click (`restart_with_staged_update`) with automatic rollback if rename fails.
//! 5. Automatically updates WinGlow's sibling `installation.json` when installed inside WinGlow's directory.

use std::fs::{self, File};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use parking_lot::RwLock;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

pub const CURRENT_VERSION: &str = env!("CARGO_PKG_VERSION");
const LATEST_RELEASE_URL: &str = "https://github.com/soberbw/lumen-explorer/releases/latest";
const PORTABLE_ZIP_NAME: &str = "Lumen-Portable-x64.zip";
const CHECKSUM_FILE_NAME: &str = "SHA256SUMS.txt";
const STAGING_DIR_NAME: &str = ".lumen_update";
const STAGED_BIN_NAME: &str = "lumen.exe.staged";
const STAGED_META_NAME: &str = "staged.json";

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UpdateStatus {
    Idle,
    Checking,
    Downloading { version: String },
    ReadyToApply { version: String },
    UpToDate,
    Skipped(String),
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StagedManifest {
    pub version: String,
    pub tag: String,
    pub sha256_exe: String,
}

pub fn parse_semver(raw: &str) -> Option<(u32, u32, u32)> {
    let trimmed = raw.trim().trim_start_matches(['v', 'V']);
    let core = trimmed.split(['-', '+']).next()?.trim();
    let mut parts = core.split('.');
    let major = parts.next()?.parse::<u32>().ok()?;
    let minor = parts.next().unwrap_or("0").parse::<u32>().ok()?;
    let patch = parts.next().unwrap_or("0").parse::<u32>().ok()?;
    Some((major, minor, patch))
}

pub fn is_newer_version(candidate: &str, current: &str) -> bool {
    match (parse_semver(candidate), parse_semver(current)) {
        (Some(c), Some(cur)) => c > cur,
        _ => false,
    }
}

pub fn extract_tag_from_release_url(url: &str) -> Option<String> {
    let marker = "/releases/tag/";
    let idx = url.rfind(marker)?;
    let tail = &url[idx + marker.len()..];
    let tag = tail.split(['?', '#', '/']).next()?.trim();
    if tag.is_empty() || parse_semver(tag).is_none() {
        return None;
    }
    Some(tag.to_owned())
}

pub fn parse_sha256sums_entry(text: &str, asset_name: &str) -> Option<String> {
    for raw_line in text.lines() {
        let line = raw_line.trim().trim_start_matches('\u{feff}');
        if line.is_empty() {
            continue;
        }
        let mut split = line.split_whitespace();
        let hash = split.next()?;
        let name = split.next()?.trim_start_matches('*');
        if name.eq_ignore_ascii_case(asset_name)
            && hash.len() == 64
            && hash.bytes().all(|b| b.is_ascii_hexdigit())
        {
            return Some(hash.to_ascii_lowercase());
        }
    }
    None
}

pub fn is_dev_cargo_target(exe_path: &Path) -> bool {
    let s = exe_path.to_string_lossy().to_ascii_lowercase();
    s.contains(r"\target\debug\") || s.contains(r"\target\release\")
}

fn sha256_file_hex(path: &Path) -> anyhow::Result<String> {
    let mut f = File::open(path)?;
    let mut hasher = Sha256::new();
    let mut buf = [0u8; 64 * 1024];
    loop {
        let n = f.read(&mut buf)?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    let digest = hasher.finalize();
    let mut hex = String::with_capacity(64);
    for b in digest {
        use std::fmt::Write;
        let _ = write!(hex, "{b:02x}");
    }
    Ok(hex)
}

fn verify_pe_binary(path: &Path) -> bool {
    let Ok(meta) = fs::metadata(path) else {
        return false;
    };
    if meta.len() < 1_000_000 {
        return false;
    }
    let Ok(mut f) = File::open(path) else {
        return false;
    };
    let mut magic = [0u8; 2];
    f.read_exact(&mut magic).is_ok() && magic == *b"MZ"
}

fn staging_dir_for(exe_dir: &Path) -> PathBuf {
    exe_dir.join(STAGING_DIR_NAME)
}

fn cleanup_old_binaries(exe_dir: &Path) {
    let Ok(rd) = fs::read_dir(exe_dir) else {
        return;
    };
    for ent in rd.flatten() {
        let name = ent.file_name().to_string_lossy().to_ascii_lowercase();
        if name.starts_with("lumen.exe.") && name.ends_with(".old") {
            let _ = fs::remove_file(ent.path());
        }
    }
}

/// Syncs WinGlow's `installation.json` if `lumen.exe` resides in `<winglow_pkg>/current/lumen.exe`.
pub fn sync_winglow_installation_json(exe_dir: &Path, new_version: &str) {
    let Some(parent) = exe_dir.parent() else {
        return;
    };
    let meta_path = parent.join("installation.json");
    let Ok(bytes) = fs::read(&meta_path) else {
        return;
    };
    let clean = bytes.strip_prefix(b"\xEF\xBB\xBF").unwrap_or(&bytes);
    let Ok(mut val) = serde_json::from_slice::<serde_json::Value>(clean) else {
        return;
    };
    if let Some(obj) = val.as_object_mut() {
        let now_unix = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0);
        obj.insert("version".into(), serde_json::json!(new_version));
        obj.insert("pendingVersion".into(), serde_json::Value::Null);
        obj.insert("lastCheckedUnix".into(), serde_json::json!(now_unix));
        obj.insert(
            "lastUpdateNote".into(),
            serde_json::json!(format!("已自动更新至 v{new_version}")),
        );
        if let Ok(serialized) = serde_json::to_vec_pretty(&val) {
            let tmp = meta_path.with_extension("json.tmp");
            if fs::write(&tmp, &serialized).is_ok() {
                let _ = fs::rename(&tmp, &meta_path);
            }
        }
    }
}

fn try_swap_staged_binary(current_exe: &Path) -> Option<String> {
    let exe_dir = current_exe.parent()?;
    let st_dir = staging_dir_for(exe_dir);
    let meta_path = st_dir.join(STAGED_META_NAME);
    let staged_exe = st_dir.join(STAGED_BIN_NAME);
    if !meta_path.is_file() || !staged_exe.is_file() {
        return None;
    }
    let meta_bytes = fs::read(&meta_path).ok()?;
    let manifest: StagedManifest = serde_json::from_slice(&meta_bytes).ok()?;
    if !is_newer_version(&manifest.version, CURRENT_VERSION) {
        let _ = fs::remove_file(&meta_path);
        let _ = fs::remove_file(&staged_exe);
        return None;
    }
    if !verify_pe_binary(&staged_exe) {
        let _ = fs::remove_file(&meta_path);
        let _ = fs::remove_file(&staged_exe);
        return None;
    }
    let actual_sha = sha256_file_hex(&staged_exe).ok()?;
    if !actual_sha.eq_ignore_ascii_case(&manifest.sha256_exe) {
        let _ = fs::remove_file(&meta_path);
        let _ = fs::remove_file(&staged_exe);
        return None;
    }

    let backup_exe = exe_dir.join(format!("lumen.exe.{}.old", std::process::id()));
    if fs::rename(current_exe, &backup_exe).is_err() {
        return None;
    }
    if fs::rename(&staged_exe, current_exe).is_err() {
        // Rollback immediately if placing the staged binary failed.
        let _ = fs::rename(&backup_exe, current_exe);
        return None;
    }
    let _ = fs::remove_file(&meta_path);
    sync_winglow_installation_json(exe_dir, &manifest.version);
    Some(manifest.version)
}

/// Runs at the very start of `main()` before opening any GPUI window.
/// Cleans up old backups; if a verified newer binary is already staged, swaps it atomically,
/// relaunches the new version with the exact original CLI arguments, and returns `true` so caller exits.
pub fn prepare_and_apply_on_startup(original_args: &[String]) -> bool {
    let Ok(current_exe) = std::env::current_exe() else {
        return false;
    };
    let Some(exe_dir) = current_exe.parent() else {
        return false;
    };
    cleanup_old_binaries(exe_dir);
    if is_dev_cargo_target(&current_exe) {
        return false;
    }
    if try_swap_staged_binary(&current_exe).is_some() {
        if std::process::Command::new(&current_exe)
            .args(original_args)
            .spawn()
            .is_ok()
        {
            return true;
        }
    }
    false
}

/// Runs right after `app.run(...)` exits cleanly when the user closes the window.
/// Replaces `lumen.exe` on disk so the very next launch is already on the new version.
pub fn apply_staged_on_exit() {
    let Ok(current_exe) = std::env::current_exe() else {
        return;
    };
    if is_dev_cargo_target(&current_exe) {
        return;
    }
    let _ = try_swap_staged_binary(&current_exe);
}

/// Immediately swaps in the staged update and relaunches Lumen (restoring the user's session tabs).
pub fn restart_with_staged_update() -> bool {
    let Ok(current_exe) = std::env::current_exe() else {
        return false;
    };
    if is_dev_cargo_target(&current_exe) {
        return false;
    }
    if try_swap_staged_binary(&current_exe).is_some() {
        if std::process::Command::new(&current_exe).spawn().is_ok() {
            std::process::exit(0);
        }
    }
    false
}

pub fn has_staged_update_ready() -> Option<String> {
    let current_exe = std::env::current_exe().ok()?;
    if is_dev_cargo_target(&current_exe) {
        return None;
    }
    let st_dir = staging_dir_for(current_exe.parent()?);
    let meta_bytes = fs::read(st_dir.join(STAGED_META_NAME)).ok()?;
    let manifest: StagedManifest = serde_json::from_slice(&meta_bytes).ok()?;
    if is_newer_version(&manifest.version, CURRENT_VERSION) && st_dir.join(STAGED_BIN_NAME).is_file() {
        Some(manifest.version)
    } else {
        None
    }
}

pub struct UpdaterService {
    status: Arc<RwLock<UpdateStatus>>,
    enabled: Arc<AtomicBool>,
    stop: Arc<AtomicBool>,
}

impl UpdaterService {
    pub fn start(enabled: bool) -> Self {
        let initial_status = if let Some(ver) = has_staged_update_ready() {
            UpdateStatus::ReadyToApply { version: ver }
        } else {
            UpdateStatus::Idle
        };
        let status = Arc::new(RwLock::new(initial_status));
        let enabled_flag = Arc::new(AtomicBool::new(enabled));
        let stop_flag = Arc::new(AtomicBool::new(false));

        #[cfg(windows)]
        {
            let st_c = status.clone();
            let en_c = enabled_flag.clone();
            let stop_c = stop_flag.clone();
            let _ = std::thread::Builder::new()
                .name("lumen-updater".to_owned())
                .spawn(move || {
                    run_updater_worker(st_c, en_c, stop_c);
                });
        }

        Self {
            status,
            enabled: enabled_flag,
            stop: stop_flag,
        }
    }

    pub fn set_enabled(&self, enabled: bool) {
        self.enabled.store(enabled, Ordering::Relaxed);
    }

    pub fn status(&self) -> UpdateStatus {
        self.status.read().clone()
    }
}

impl Drop for UpdaterService {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
    }
}

#[cfg(windows)]
fn is_dir_writable(dir: &Path) -> bool {
    let probe = dir.join(format!(".lumen_write_probe_{}.tmp", std::process::id()));
    if fs::write(&probe, b"1").is_ok() {
        let _ = fs::remove_file(&probe);
        true
    } else {
        false
    }
}

#[cfg(windows)]
fn sleep_interruptible(stop: &AtomicBool, total: Duration) -> bool {
    let step = Duration::from_millis(500);
    let mut waited = Duration::ZERO;
    while waited < total {
        if stop.load(Ordering::Relaxed) {
            return false;
        }
        let d = step.min(total - waited);
        std::thread::sleep(d);
        waited += d;
    }
    !stop.load(Ordering::Relaxed)
}

#[cfg(windows)]
fn run_updater_worker(
    status: Arc<RwLock<UpdateStatus>>,
    enabled: Arc<AtomicBool>,
    stop: Arc<AtomicBool>,
) {
    // Wait briefly after cold boot so foreground rendering & directory listing get full CPU/IO priority.
    if !sleep_interruptible(&stop, Duration::from_secs(3)) {
        return;
    }

    loop {
        if stop.load(Ordering::Relaxed) {
            return;
        }
        if enabled.load(Ordering::Relaxed) {
            check_and_stage_once(&status, &stop);
        }
        // Re-check quietly every 6 hours while Lumen stays open.
        if !sleep_interruptible(&stop, Duration::from_secs(6 * 3600)) {
            return;
        }
    }
}

#[cfg(windows)]
fn check_and_stage_once(status: &Arc<RwLock<UpdateStatus>>, stop: &AtomicBool) {
    let Ok(current_exe) = std::env::current_exe() else {
        return;
    };
    if is_dev_cargo_target(&current_exe) {
        *status.write() = UpdateStatus::Skipped("开发调试目录跳过更新".to_owned());
        return;
    }
    let Some(exe_dir) = current_exe.parent() else {
        return;
    };
    if let Some(ver) = has_staged_update_ready() {
        *status.write() = UpdateStatus::ReadyToApply { version: ver };
        return;
    }
    if !is_dir_writable(exe_dir) {
        *status.write() = UpdateStatus::Skipped("安装目录无写入权限".to_owned());
        return;
    }

    *status.write() = UpdateStatus::Checking;
    let Ok(latest_tag) = win_http::resolve_latest_tag(LATEST_RELEASE_URL) else {
        *status.write() = UpdateStatus::Idle;
        return;
    };
    let latest_ver = latest_tag.trim_start_matches(['v', 'V']).to_owned();
    if !is_newer_version(&latest_ver, CURRENT_VERSION) {
        *status.write() = UpdateStatus::UpToDate;
        return;
    }

    if stop.load(Ordering::Relaxed) {
        return;
    }
    *status.write() = UpdateStatus::Downloading {
        version: latest_ver.clone(),
    };

    let base = format!("https://github.com/soberbw/lumen-explorer/releases/download/{latest_tag}");
    let sums_url = format!("{base}/{CHECKSUM_FILE_NAME}");
    let zip_url = format!("{base}/{PORTABLE_ZIP_NAME}");

    let Ok(sums_bytes) = win_http::download_bytes(&sums_url, 128 * 1024) else {
        *status.write() = UpdateStatus::Idle;
        return;
    };
    let sums_txt = String::from_utf8_lossy(&sums_bytes);
    let Some(expected_zip_sha) = parse_sha256sums_entry(&sums_txt, PORTABLE_ZIP_NAME) else {
        *status.write() = UpdateStatus::Idle;
        return;
    };

    let st_dir = staging_dir_for(exe_dir);
    if fs::create_dir_all(&st_dir).is_err() {
        *status.write() = UpdateStatus::Idle;
        return;
    }

    let zip_part = st_dir.join(format!("{PORTABLE_ZIP_NAME}.part"));
    let zip_path = st_dir.join(PORTABLE_ZIP_NAME);
    let _ = fs::remove_file(&zip_part);

    let dl_ok = win_http::download_to_file(&zip_url, &zip_part, 128 * 1024 * 1024, stop)
        .ok()
        .is_some_and(|actual_sha| actual_sha.eq_ignore_ascii_case(&expected_zip_sha));
    if !dl_ok {
        let _ = fs::remove_file(&zip_part);
        *status.write() = UpdateStatus::Idle;
        return;
    }
    let _ = fs::remove_file(&zip_path);
    if fs::rename(&zip_part, &zip_path).is_err() {
        let _ = fs::remove_file(&zip_part);
        *status.write() = UpdateStatus::Idle;
        return;
    }

    let extract_dir = st_dir.join("extract");
    let _ = fs::remove_dir_all(&extract_dir);
    let cancel = AtomicBool::new(false);
    if lumen_formats::archive::extract_archive(&zip_path, &extract_dir, &cancel).is_err() {
        let _ = fs::remove_file(&zip_path);
        let _ = fs::remove_dir_all(&extract_dir);
        *status.write() = UpdateStatus::Idle;
        return;
    }

    let extracted_exe = extract_dir.join("lumen.exe");
    let staged_exe = st_dir.join(STAGED_BIN_NAME);
    if !verify_pe_binary(&extracted_exe) {
        let _ = fs::remove_file(&zip_path);
        let _ = fs::remove_dir_all(&extract_dir);
        *status.write() = UpdateStatus::Idle;
        return;
    }
    let _ = fs::remove_file(&staged_exe);
    if fs::rename(&extracted_exe, &staged_exe).is_err() {
        let _ = fs::remove_file(&zip_path);
        let _ = fs::remove_dir_all(&extract_dir);
        *status.write() = UpdateStatus::Idle;
        return;
    }
    let _ = fs::remove_file(&zip_path);
    let _ = fs::remove_dir_all(&extract_dir);

    let Ok(sha256_exe) = sha256_file_hex(&staged_exe) else {
        let _ = fs::remove_file(&staged_exe);
        *status.write() = UpdateStatus::Idle;
        return;
    };

    let manifest = StagedManifest {
        version: latest_ver.clone(),
        tag: latest_tag,
        sha256_exe,
    };
    let meta_tmp = st_dir.join("staged.json.tmp");
    let meta_final = st_dir.join(STAGED_META_NAME);
    if serde_json::to_vec_pretty(&manifest)
        .ok()
        .is_some_and(|b| fs::write(&meta_tmp, b).is_ok() && fs::rename(&meta_tmp, &meta_final).is_ok())
    {
        *status.write() = UpdateStatus::ReadyToApply {
            version: latest_ver,
        };
    } else {
        let _ = fs::remove_file(&meta_tmp);
        let _ = fs::remove_file(&staged_exe);
        *status.write() = UpdateStatus::Idle;
    }
}

#[cfg(windows)]
mod win_http {
    use super::*;
    use std::ffi::c_void;

    use windows::Win32::Networking::WinHttp::{
        INTERNET_DEFAULT_HTTPS_PORT, WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY,
        WINHTTP_FLAG_SECURE, WINHTTP_OPTION_URL, WINHTTP_QUERY_FLAG_NUMBER,
        WINHTTP_QUERY_STATUS_CODE, WinHttpCloseHandle, WinHttpConnect, WinHttpOpen,
        WinHttpOpenRequest, WinHttpQueryDataAvailable, WinHttpQueryHeaders, WinHttpQueryOption,
        WinHttpReadData, WinHttpReceiveResponse, WinHttpSendRequest, WinHttpSetTimeouts,
    };
    use windows::core::PCWSTR;

    use crate::wide::wide;

    struct HInternet(*mut c_void);
    impl Drop for HInternet {
        fn drop(&mut self) {
            if !self.0.is_null() {
                unsafe {
                    let _ = WinHttpCloseHandle(self.0);
                }
            }
        }
    }

    fn parse_https_url(url: &str) -> anyhow::Result<(String, String)> {
        let rest = url
            .strip_prefix("https://")
            .ok_or_else(|| anyhow::anyhow!("only https supported"))?;
        match rest.split_once('/') {
            Some((host, path)) => Ok((host.to_owned(), format!("/{path}"))),
            None => Ok((rest.to_owned(), "/".to_owned())),
        }
    }

    fn open_session() -> anyhow::Result<HInternet> {
        let ua = wide(&format!("Lumen-Updater/{}", CURRENT_VERSION));
        let h = unsafe {
            WinHttpOpen(
                PCWSTR(ua.as_ptr()),
                WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY,
                PCWSTR::null(),
                PCWSTR::null(),
                0,
            )
        };
        if h.is_null() {
            anyhow::bail!("WinHttpOpen failed");
        }
        unsafe {
            let _ = WinHttpSetTimeouts(h, 8_000, 10_000, 15_000, 30_000);
        }
        Ok(HInternet(h))
    }

    fn open_request(
        session: &HInternet,
        verb: &str,
        url: &str,
    ) -> anyhow::Result<(HInternet, HInternet)> {
        let (host, path) = parse_https_url(url)?;
        let whost = wide(&host);
        let hconn = unsafe {
            WinHttpConnect(
                session.0,
                PCWSTR(whost.as_ptr()),
                INTERNET_DEFAULT_HTTPS_PORT,
                0,
            )
        };
        if hconn.is_null() {
            anyhow::bail!("WinHttpConnect failed");
        }
        let conn = HInternet(hconn);
        let wverb = wide(verb);
        let wpath = wide(&path);
        let hreq = unsafe {
            WinHttpOpenRequest(
                conn.0,
                PCWSTR(wverb.as_ptr()),
                PCWSTR(wpath.as_ptr()),
                PCWSTR::null(),
                PCWSTR::null(),
                std::ptr::null(),
                WINHTTP_FLAG_SECURE,
            )
        };
        if hreq.is_null() {
            anyhow::bail!("WinHttpOpenRequest failed");
        }
        Ok((conn, HInternet(hreq)))
    }

    fn send_and_receive(req: &HInternet) -> anyhow::Result<u32> {
        unsafe {
            WinHttpSendRequest(req.0, None, None, 0, 0, 0)?;
            WinHttpReceiveResponse(req.0, std::ptr::null_mut())?;
            let mut status: u32 = 0;
            let mut sz = std::mem::size_of::<u32>() as u32;
            WinHttpQueryHeaders(
                req.0,
                WINHTTP_QUERY_STATUS_CODE | WINHTTP_QUERY_FLAG_NUMBER,
                PCWSTR::null(),
                Some(&mut status as *mut u32 as *mut c_void),
                &mut sz,
                std::ptr::null_mut(),
            )?;
            Ok(status)
        }
    }

    pub fn resolve_latest_tag(url: &str) -> anyhow::Result<String> {
        let sess = open_session()?;
        let (_conn, req) = open_request(&sess, "HEAD", url)?;
        let code = send_and_receive(&req)?;
        if !(200..400).contains(&code) {
            anyhow::bail!("HTTP {code}");
        }
        let mut needed: u32 = 0;
        let _ = unsafe { WinHttpQueryOption(req.0, WINHTTP_OPTION_URL, None, &mut needed) };
        if needed == 0 {
            anyhow::bail!("empty resolved URL");
        }
        let mut buf = vec![0u16; (needed as usize / 2) + 2];
        unsafe {
            WinHttpQueryOption(
                req.0,
                WINHTTP_OPTION_URL,
                Some(buf.as_mut_ptr() as *mut c_void),
                &mut needed,
            )?;
        }
        let final_url = crate::wide::from_wide(&buf);
        extract_tag_from_release_url(&final_url)
            .ok_or_else(|| anyhow::anyhow!("no release tag in {final_url}"))
    }

    pub fn download_bytes(url: &str, max_bytes: usize) -> anyhow::Result<Vec<u8>> {
        let sess = open_session()?;
        let (_conn, req) = open_request(&sess, "GET", url)?;
        let code = send_and_receive(&req)?;
        if !(200..300).contains(&code) {
            anyhow::bail!("HTTP {code}");
        }
        let mut out = Vec::new();
        let mut chunk = [0u8; 32 * 1024];
        loop {
            let mut avail: u32 = 0;
            unsafe {
                WinHttpQueryDataAvailable(req.0, &mut avail)?;
            }
            if avail == 0 {
                break;
            }
            let to_read = (avail as usize).min(chunk.len());
            let mut read_len: u32 = 0;
            unsafe {
                WinHttpReadData(
                    req.0,
                    chunk.as_mut_ptr() as *mut c_void,
                    to_read as u32,
                    &mut read_len,
                )?;
            }
            if read_len == 0 {
                break;
            }
            if out.len() + (read_len as usize) > max_bytes {
                anyhow::bail!("response exceeds max_bytes");
            }
            out.extend_from_slice(&chunk[..read_len as usize]);
        }
        Ok(out)
    }

    pub fn download_to_file(
        url: &str,
        dest: &Path,
        max_bytes: u64,
        stop: &AtomicBool,
    ) -> anyhow::Result<String> {
        let sess = open_session()?;
        let (_conn, req) = open_request(&sess, "GET", url)?;
        let code = send_and_receive(&req)?;
        if !(200..300).contains(&code) {
            anyhow::bail!("HTTP {code}");
        }
        let mut file = File::create(dest)?;
        let mut hasher = Sha256::new();
        let mut total: u64 = 0;
        let mut chunk = [0u8; 64 * 1024];
        loop {
            if stop.load(Ordering::Relaxed) {
                anyhow::bail!("cancelled");
            }
            let mut avail: u32 = 0;
            unsafe {
                WinHttpQueryDataAvailable(req.0, &mut avail)?;
            }
            if avail == 0 {
                break;
            }
            let to_read = (avail as usize).min(chunk.len());
            let mut read_len: u32 = 0;
            unsafe {
                WinHttpReadData(
                    req.0,
                    chunk.as_mut_ptr() as *mut c_void,
                    to_read as u32,
                    &mut read_len,
                )?;
            }
            if read_len == 0 {
                break;
            }
            total += read_len as u64;
            if total > max_bytes {
                anyhow::bail!("download exceeds max_bytes");
            }
            let slice = &chunk[..read_len as usize];
            file.write_all(slice)?;
            hasher.update(slice);
        }
        file.flush()?;
        let digest = hasher.finalize();
        let mut hex = String::with_capacity(64);
        for b in digest {
            use std::fmt::Write;
            let _ = write!(hex, "{b:02x}");
        }
        Ok(hex)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn semver_parsing_and_comparison_work() {
        assert_eq!(parse_semver("v0.2.1"), Some((0, 2, 1)));
        assert_eq!(parse_semver("0.2.10-rc1"), Some((0, 2, 10)));
        assert!(is_newer_version("v0.2.2", "0.2.1"));
        assert!(is_newer_version("0.3.0", "0.2.99"));
        assert!(!is_newer_version("v0.2.1", "0.2.1"));
        assert!(!is_newer_version("0.2.0", "0.2.1"));
    }

    #[test]
    fn parses_release_tag_and_sha256sums() {
        assert_eq!(
            extract_tag_from_release_url("https://github.com/soberbw/lumen-explorer/releases/tag/v0.2.2"),
            Some("v0.2.2".to_owned())
        );
        assert_eq!(
            extract_tag_from_release_url("https://github.com/soberbw/lumen-explorer/releases/latest"),
            None
        );

        let sums = "\u{feff}0231e2362efcf4b9bc4b69745ab8ebc69d35d5e349eaed3421a47ac140f979ad  Lumen-Portable-x64.zip\n024b01d29f359530135f86eaaa3aae8dd8337c5d6de1de2797dd153c782ec7f5  Lumen-Setup-x64.exe\n";
        assert_eq!(
            parse_sha256sums_entry(sums, "Lumen-Portable-x64.zip").as_deref(),
            Some("0231e2362efcf4b9bc4b69745ab8ebc69d35d5e349eaed3421a47ac140f979ad")
        );
        assert_eq!(parse_sha256sums_entry(sums, "other.zip"), None);
    }

    #[test]
    fn sync_winglow_json_updates_sibling_metadata() {
        let dir = tempfile::tempdir().unwrap();
        let meta = dir.path().join("installation.json");
        let cur = dir.path().join("current");
        fs::create_dir_all(&cur).unwrap();
        fs::write(
            &meta,
            r#"{"installedByWinglow":true,"pendingVersion":"0.2.2","version":"0.2.1","lastCheckedUnix":1}"#,
        )
        .unwrap();

        sync_winglow_installation_json(&cur, "0.2.2");
        let updated: serde_json::Value =
            serde_json::from_slice(&fs::read(&meta).unwrap()).unwrap();
        assert_eq!(updated["version"], "0.2.2");
        assert!(updated["pendingVersion"].is_null());
    }

    #[test]
    fn staged_swap_replaces_exe_verifies_sha_and_cleans_manifest() {
        let root = tempfile::tempdir().unwrap();
        let cur = root.path().join("current");
        let st = cur.join(STAGING_DIR_NAME);
        fs::create_dir_all(&st).unwrap();

        let live_exe = cur.join("lumen.exe");
        let mut old_bytes = vec![0u8; 1_100_000];
        old_bytes[0..2].copy_from_slice(b"MZ");
        fs::write(&live_exe, &old_bytes).unwrap();

        let staged_exe = st.join(STAGED_BIN_NAME);
        let mut new_bytes = vec![7u8; 1_200_000];
        new_bytes[0..2].copy_from_slice(b"MZ");
        fs::write(&staged_exe, &new_bytes).unwrap();
        let sha = sha256_file_hex(&staged_exe).unwrap();

        let manifest = StagedManifest {
            version: "9.9.9".to_owned(),
            tag: "v9.9.9".to_owned(),
            sha256_exe: sha,
        };
        fs::write(
            st.join(STAGED_META_NAME),
            serde_json::to_vec(&manifest).unwrap(),
        )
        .unwrap();

        assert_eq!(try_swap_staged_binary(&live_exe).as_deref(), Some("9.9.9"));
        assert!(!st.join(STAGED_META_NAME).exists());
        assert!(!staged_exe.exists());
        assert_eq!(fs::read(&live_exe).unwrap().len(), 1_200_000);

        cleanup_old_binaries(&cur);
        let leftovers: Vec<_> = fs::read_dir(&cur)
            .unwrap()
            .flatten()
            .filter(|e| e.file_name().to_string_lossy().ends_with(".old"))
            .collect();
        assert!(leftovers.is_empty());
    }

    #[cfg(windows)]
    #[test]
    #[ignore]
    fn live_winhttp_resolves_latest_release_and_checksum() {
        let tag = win_http::resolve_latest_tag(LATEST_RELEASE_URL).expect("resolve latest tag");
        assert!(parse_semver(&tag).is_some(), "tag={tag}");
        let sums_url = format!(
            "https://github.com/soberbw/lumen-explorer/releases/download/{tag}/{CHECKSUM_FILE_NAME}"
        );
        let sums_bytes = win_http::download_bytes(&sums_url, 128 * 1024).expect("download sums");
        let sums_txt = String::from_utf8_lossy(&sums_bytes);
        let hash = parse_sha256sums_entry(&sums_txt, PORTABLE_ZIP_NAME).expect("zip hash");
        let zip_url = format!(
            "https://github.com/soberbw/lumen-explorer/releases/download/{tag}/{PORTABLE_ZIP_NAME}"
        );
        let tmp = tempfile::tempdir().unwrap();
        let dest = tmp.path().join(PORTABLE_ZIP_NAME);
        let stop = AtomicBool::new(false);
        let actual = win_http::download_to_file(&zip_url, &dest, 128 * 1024 * 1024, &stop)
            .expect("download portable zip");
        assert_eq!(actual, hash);
    }
}
