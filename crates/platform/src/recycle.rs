use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use lumen_core::format::filetime_to_unix_ms;
use lumen_core::undo::RecycledPair;
use windows::Win32::Foundation::LocalFree;
use windows::Win32::Security::Authorization::ConvertSidToStringSidW;
use windows::Win32::Security::{GetTokenInformation, TOKEN_QUERY, TOKEN_USER, TokenUser};
use windows::Win32::Storage::FileSystem::{GetVolumeInformationW, MOVE_FILE_FLAGS, MoveFileExW};
use windows::Win32::System::Com::{CLSCTX_ALL, CoCreateInstance, CoTaskMemFree};
use windows::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};
use windows::Win32::UI::Shell::{
    FOF_ALLOWUNDO, FOF_NOCONFIRMATION, FOF_NOERRORUI, FOF_SILENT, FOFX_RECYCLEONDELETE,
    FileOperation, IFileOperation, IShellFolder, IShellItem, SHCreateItemFromParsingName,
    SHEmptyRecycleBinW, SHERB_NOCONFIRMATION, SHERB_NOPROGRESSUI, SHERB_NOSOUND,
    SHGetDesktopFolder, SHGetKnownFolderItem, FOLDERID_RecycleBinFolder, KF_FLAG_DEFAULT,
};
use windows::core::{PCWSTR, PWSTR};

use crate::drives::volume_root;
use crate::shell::ensure_com;
use crate::wide::{from_wide, long_path, wide};

static SEQ: AtomicU64 = AtomicU64::new(1);

#[derive(Debug, Clone)]
pub struct RecycleBinItem {
    pub name: String,
    pub original_path: String,
    pub parsing_name: String,
    pub size: u64,
    pub deleted_ms: i64,
    pub is_dir: bool,
}

pub fn build_info_v2_bytes(size: u64, deleted_filetime: u64, original_path: &str) -> Vec<u8> {
    let utf16: Vec<u16> = original_path
        .encode_utf16()
        .chain(std::iter::once(0))
        .collect();
    let mut out = Vec::with_capacity(28 + utf16.len() * 2);
    out.extend_from_slice(&2u64.to_le_bytes());
    out.extend_from_slice(&size.to_le_bytes());
    out.extend_from_slice(&deleted_filetime.to_le_bytes());
    out.extend_from_slice(&(utf16.len() as u32).to_le_bytes());
    for unit in utf16 {
        out.extend_from_slice(&unit.to_le_bytes());
    }
    out
}

fn current_user_sid_string() -> Option<String> {
    unsafe {
        let mut token = windows::Win32::Foundation::HANDLE::default();
        OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token).ok()?;
        struct TokenGuard(windows::Win32::Foundation::HANDLE);
        impl Drop for TokenGuard {
            fn drop(&mut self) {
                unsafe {
                    let _ = windows::Win32::Foundation::CloseHandle(self.0);
                }
            }
        }
        let _tg = TokenGuard(token);
        let mut needed = 0u32;
        let _ = GetTokenInformation(token, TokenUser, None, 0, &mut needed);
        if needed == 0 {
            return None;
        }
        let mut buf = vec![0u8; needed as usize];
        GetTokenInformation(
            token,
            TokenUser,
            Some(buf.as_mut_ptr() as *mut _),
            needed,
            &mut needed,
        )
        .ok()?;
        let user = &*(buf.as_ptr() as *const TOKEN_USER);
        let mut sid_ptr = PWSTR::null();
        ConvertSidToStringSidW(user.User.Sid, &mut sid_ptr).ok()?;
        let s = sid_ptr.to_string().ok();
        let _ = LocalFree(Some(windows::Win32::Foundation::HLOCAL(sid_ptr.0 as *mut _)));
        s
    }
}

fn now_filetime() -> u64 {
    const EPOCH_DIFF_100NS: u64 = 116_444_736_000_000_000;
    let d = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default();
    (d.as_nanos() as u64 / 100) + EPOCH_DIFF_100NS
}

fn six_code(mut n: u64) -> String {
    const ALPHABET: &[u8; 36] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789";
    (0..6)
        .map(|_| {
            let ch = ALPHABET[(n % 36) as usize] as char;
            n /= 36;
            ch
        })
        .collect()
}

fn is_fixed_ntfs_volume(root: &Path) -> bool {
    let w = wide(root);
    let mut fs_name = [0u16; 32];
    let ok = unsafe {
        GetVolumeInformationW(
            PCWSTR(w.as_ptr()),
            None,
            None,
            None,
            None,
            Some(&mut fs_name),
        )
    }
    .is_ok();
    ok && from_wide(&fs_name).eq_ignore_ascii_case("NTFS")
}

fn quick_tree_size(p: &Path) -> u64 {
    let Ok(m) = fs::symlink_metadata(p) else { return 0 };
    if !m.is_dir() {
        return m.len();
    }
    let mut sum = 0u64;
    let mut stack = vec![p.to_path_buf()];
    while let Some(d) = stack.pop() {
        let Ok(rd) = fs::read_dir(&d) else { continue };
        for entry in rd.flatten() {
            let Ok(em) = entry.metadata() else { continue };
            if em.is_dir() && !em.file_type().is_symlink() {
                stack.push(entry.path());
            } else {
                sum += em.len();
            }
        }
    }
    sum
}

/// Attempts fast atomic NTFS `$Recycle.Bin` rename; falls back to Windows Shell `IFileOperation` for any edge case.
pub fn move_to_recycle_bin(paths: &[PathBuf]) -> anyhow::Result<Vec<RecycledPair>> {
    let sid = current_user_sid_string();
    let mut recycled = Vec::new();
    let mut fallback = Vec::new();

    for path in paths {
        let Some(ref sid_str) = sid else {
            fallback.push(path.clone());
            continue;
        };
        let Some(root) = volume_root(path) else {
            fallback.push(path.clone());
            continue;
        };
        if !is_fixed_ntfs_volume(&root) {
            fallback.push(path.clone());
            continue;
        }
        let bin_dir = root.join("$Recycle.Bin").join(sid_str);
        if !bin_dir.is_dir() {
            fallback.push(path.clone());
            continue;
        }
        let Ok(meta) = fs::symlink_metadata(path) else {
            fallback.push(path.clone());
            continue;
        };
        if meta.file_type().is_symlink() {
            fallback.push(path.clone());
            continue;
        }

        let ext = path
            .extension()
            .map(|e| format!(".{}", e.to_string_lossy()))
            .unwrap_or_default();
        let seed = now_filetime() ^ SEQ.fetch_add(1, Ordering::Relaxed).wrapping_mul(0x9E37_79B9);
        let code = six_code(seed);
        let r_path = bin_dir.join(format!("$R{code}{ext}"));
        let i_path = bin_dir.join(format!("$I{code}{ext}"));

        let item_size = if meta.is_dir() {
            quick_tree_size(path)
        } else {
            meta.len()
        };
        let abs_orig = path.to_string_lossy().into_owned();
        let info_bytes = build_info_v2_bytes(item_size, now_filetime(), &abs_orig);

        if fs::write(&i_path, &info_bytes).is_err() {
            fallback.push(path.clone());
            continue;
        }

        let src_w = long_path(path);
        let dst_w = long_path(&r_path);
        let moved = unsafe {
            MoveFileExW(
                PCWSTR(src_w.as_ptr()),
                PCWSTR(dst_w.as_ptr()),
                MOVE_FILE_FLAGS(0),
            )
        };
        if moved.is_ok() {
            recycled.push(RecycledPair {
                original_path: path.clone(),
                bin_data_path: r_path,
                bin_info_path: i_path,
            });
        } else {
            let _ = fs::remove_file(&i_path);
            fallback.push(path.clone());
        }
    }

    if !fallback.is_empty() {
        shell_delete_items(&fallback, true)?;
    }

    Ok(recycled)
}

pub fn restore_fast_recycled(pairs: &[RecycledPair]) -> anyhow::Result<usize> {
    let mut restored = 0usize;
    for pair in pairs {
        if !pair.bin_data_path.exists() {
            continue;
        }
        if let Some(parent) = pair.original_path.parent() {
            let _ = fs::create_dir_all(parent);
        }
        if pair.original_path.exists() {
            anyhow::bail!("目标位置已存在同名项：{}", pair.original_path.display());
        }
        let src_w = long_path(&pair.bin_data_path);
        let dst_w = long_path(&pair.original_path);
        unsafe { MoveFileExW(PCWSTR(src_w.as_ptr()), PCWSTR(dst_w.as_ptr()), MOVE_FILE_FLAGS(0)) }?;
        let _ = fs::remove_file(&pair.bin_info_path);
        restored += 1;
    }
    Ok(restored)
}

pub fn delete_permanently(paths: &[PathBuf]) -> anyhow::Result<()> {
    shell_delete_items(paths, false)
}

pub fn shell_delete_items(paths: &[PathBuf], to_recycle_bin: bool) -> anyhow::Result<()> {
    if paths.is_empty() {
        return Ok(());
    }
    let list = paths.to_vec();
    crate::shell::call_sta(move || unsafe {
        let op: IFileOperation = CoCreateInstance(&FileOperation, None, CLSCTX_ALL)?;
        let flags = if to_recycle_bin {
            FOF_ALLOWUNDO | FOFX_RECYCLEONDELETE | FOF_NOCONFIRMATION | FOF_NOERRORUI | FOF_SILENT
        } else {
            FOF_NOCONFIRMATION | FOF_NOERRORUI | FOF_SILENT
        };
        op.SetOperationFlags(flags)?;
        for p in &list {
            let w = wide(p);
            let item: IShellItem = SHCreateItemFromParsingName(PCWSTR(w.as_ptr()), None)?;
            op.DeleteItem(&item, None)?;
        }
        op.PerformOperations()?;
        let aborted = op.GetAnyOperationsAborted().map(|b| b.as_bool()).unwrap_or(false);
        if aborted {
            anyhow::bail!("系统文件操作被中止");
        }
        Ok(())
    })?
}

/// Lists items stored in the Windows Recycle Bin by reading `$I*` metadata files directly across local fixed NTFS drives.
pub fn list_recycle_bin_items() -> Vec<RecycleBinItem> {
    let Some(sid) = current_user_sid_string() else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for drive in crate::drives::list_drives() {
        if !drive.is_ntfs() {
            continue;
        }
        let bin_dir = drive.root.join("$Recycle.Bin").join(&sid);
        let Ok(rd) = fs::read_dir(&bin_dir) else {
            continue;
        };
        for entry in rd.flatten() {
            let fname = entry.file_name().to_string_lossy().into_owned();
            if !fname.starts_with("$I") {
                continue;
            }
            let Ok(bytes) = fs::read(entry.path()) else {
                continue;
            };
            if bytes.len() < 28 {
                continue;
            }
            let ver = u64::from_le_bytes(bytes[0..8].try_into().unwrap_or([0; 8]));
            if ver != 2 {
                continue;
            }
            let size = u64::from_le_bytes(bytes[8..16].try_into().unwrap_or([0; 8]));
            let ft = u64::from_le_bytes(bytes[16..24].try_into().unwrap_or([0; 8]));
            let deleted_ms = filetime_to_unix_ms(ft as u32, (ft >> 32) as u32);
            let char_len = u32::from_le_bytes(bytes[24..28].try_into().unwrap_or([0; 4])) as usize;
            let raw_u16: Vec<u16> = bytes[28..]
                .chunks_exact(2)
                .take(char_len)
                .map(|c| u16::from_le_bytes([c[0], c[1]]))
                .collect();
            let orig = from_wide(&raw_u16);
            let r_name = format!("$R{}", &fname[2..]);
            let r_path = bin_dir.join(&r_name);
            let is_dir = r_path.is_dir();
            let display_name = Path::new(&orig)
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_else(|| orig.clone());

            out.push(RecycleBinItem {
                name: display_name,
                original_path: orig,
                parsing_name: r_path.to_string_lossy().into_owned(),
                size,
                deleted_ms,
                is_dir,
            });
        }
    }
    out.sort_by(|a, b| b.deleted_ms.cmp(&a.deleted_ms));
    out
}

pub fn restore_bin_item(parsing_name: &str, original_path: &str) -> anyhow::Result<()> {
    let r_path = Path::new(parsing_name);
    let fname = r_path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    if let Some(suffix) = fname.strip_prefix("$R") {
        if let Some(parent) = r_path.parent() {
            let i_path = parent.join(format!("$I{suffix}"));
            let orig = PathBuf::from(original_path);
            if orig.exists() {
                anyhow::bail!("原位置已存在同名文件：{original_path}");
            }
            if let Some(p) = orig.parent() {
                let _ = fs::create_dir_all(p);
            }
            let src_w = long_path(r_path);
            let dst_w = long_path(&orig);
            unsafe {
                MoveFileExW(
                    PCWSTR(src_w.as_ptr()),
                    PCWSTR(dst_w.as_ptr()),
                    MOVE_FILE_FLAGS(0),
                )
            }?;
            let _ = fs::remove_file(i_path);
            return Ok(());
        }
    }
    anyhow::bail!("无法定位回收站条目")
}

pub fn delete_bin_item_permanently(parsing_name: &str) -> anyhow::Result<()> {
    let r_path = Path::new(parsing_name);
    let fname = r_path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    if let Some(suffix) = fname.strip_prefix("$R") {
        if let Some(parent) = r_path.parent() {
            let i_path = parent.join(format!("$I{suffix}"));
            let mut list = vec![r_path.to_path_buf()];
            if i_path.exists() {
                list.push(i_path);
            }
            return shell_delete_items(&list, false);
        }
    }
    anyhow::bail!("无效的回收站路径")
}

pub fn empty_recycle_bin() -> anyhow::Result<()> {
    ensure_com();
    let _ = unsafe {
        let _: IShellItem = SHGetKnownFolderItem(&FOLDERID_RecycleBinFolder, KF_FLAG_DEFAULT, None)?;
        let _: IShellFolder = SHGetDesktopFolder()?;
        CoTaskMemFree(None);
    };
    unsafe {
        SHEmptyRecycleBinW(
            None,
            PCWSTR::null(),
            SHERB_NOCONFIRMATION | SHERB_NOPROGRESSUI | SHERB_NOSOUND,
        )?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    #[test]
    fn info_v2_header_encodes_version_size_and_utf16_path() {
        let bytes = build_info_v2_bytes(1024, 133_000_000_000_000_000, r"C:\Temp\测试.txt");
        assert_eq!(u64::from_le_bytes(bytes[0..8].try_into().unwrap()), 2);
        assert_eq!(u64::from_le_bytes(bytes[8..16].try_into().unwrap()), 1024);
        assert!(bytes.len() > 28);
    }

    #[test]
    fn recycle_and_restore_isolated_temp_file() {
        let tmp = TempDir::new().unwrap();
        let file = tmp.path().join("recycle_test_中文.txt");
        fs::write(&file, b"safe restore payload").unwrap();

        let pairs = move_to_recycle_bin(&[file.clone()]).unwrap();
        assert!(!file.exists());
        if !pairs.is_empty() {
            restore_fast_recycled(&pairs).unwrap();
            assert_eq!(fs::read(&file).unwrap(), b"safe restore payload");
        }
    }
}
