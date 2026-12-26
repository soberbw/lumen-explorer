use std::net::{TcpStream, ToSocketAddrs};
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use lumen_core::entry::{categorize_extension, split_extension};
use lumen_core::format::filetime_to_unix_ms;
use lumen_core::{attrs, Entry, EntryKind};
use windows::Win32::Foundation::{
    ERROR_ACCESS_DENIED, ERROR_BAD_NETPATH, ERROR_FILE_NOT_FOUND, ERROR_INVALID_NAME,
    ERROR_NOT_READY, ERROR_NO_MORE_FILES, ERROR_PATH_NOT_FOUND, GetLastError,
};
use windows::Win32::Storage::FileSystem::{
    FIND_FIRST_EX_LARGE_FETCH, FindClose, FindExInfoBasic, FindExSearchNameMatch,
    FindFirstFileExW, FindNextFileW, WIN32_FIND_DATAW,
};
use windows::core::PCWSTR;

use crate::wide::{from_wide, long_path};

#[derive(Debug, thiserror::Error)]
pub enum ListError {
    #[error("目录不存在或已被移除")]
    NotFound,
    #[error("权限不足，无法访问该目录")]
    AccessDenied,
    #[error("路径格式无效")]
    InvalidName,
    #[error("设备尚未就绪")]
    NotReady,
    #[error("网络共享不可达或已离线")]
    NetworkOffline,
    #[error("读取目录失败 (错误码 {0})")]
    OsError(u32),
    #[error("已取消")]
    Cancelled,
}

fn is_unc_network_path(dir: &Path) -> bool {
    let s = dir.to_string_lossy();
    s.starts_with(r"\\") && !s.starts_with(r"\\?\")
}

fn unc_server(dir: &Path) -> Option<String> {
    let s = dir.to_string_lossy();
    let rest = s.strip_prefix(r"\\")?;
    let host = rest.split(['\\', '/']).next()?.trim();
    (!host.is_empty()).then(|| host.to_owned())
}

fn smb_server_reachable(host: &str) -> bool {
    let target = format!("{host}:445");
    let Ok(addrs) = target.to_socket_addrs() else {
        return false;
    };
    for addr in addrs {
        if TcpStream::connect_timeout(&addr, Duration::from_millis(1200)).is_ok() {
            return true;
        }
    }
    false
}

fn to_entry(dir: &Path, data: &WIN32_FIND_DATAW) -> Option<Entry> {
    let name = from_wide(&data.cFileName);
    if name == "." || name == ".." || name.is_empty() {
        return None;
    }

    let raw_attrs = data.dwFileAttributes;
    let is_dir = raw_attrs & attrs::DIRECTORY != 0;
    let is_reparse = raw_attrs & attrs::REPARSE_POINT != 0;
    let is_symlink = is_reparse && (data.dwReserved0 == 0xA000_000C || data.dwReserved0 == 0xA000_0003);

    let kind = match (is_dir, is_symlink) {
        (true, true) => EntryKind::SymlinkDir,
        (true, false) => EntryKind::Dir,
        (false, true) => EntryKind::SymlinkFile,
        (false, false) => EntryKind::File,
    };

    let size = if is_dir {
        0
    } else {
        ((data.nFileSizeHigh as u64) << 32) | (data.nFileSizeLow as u64)
    };
    let ext: Arc<str> = Arc::from(split_extension(&name, is_dir));
    let category = categorize_extension(&ext, is_dir);

    Some(Entry {
        path: dir.join(&name),
        name: Arc::from(name),
        display_name: None,
        ext,
        kind,
        category,
        size,
        modified_ms: filetime_to_unix_ms(data.ftLastWriteTime.dwLowDateTime, data.ftLastWriteTime.dwHighDateTime),
        created_ms: filetime_to_unix_ms(data.ftCreationTime.dwLowDateTime, data.ftCreationTime.dwHighDateTime),
        attrs: raw_attrs,
        media: None,
        computed_dir_size: None,
    })
}

/// Inspects a single path via Win32 `FindFirstFileExW`, returning `None` if missing or unreadable.
pub fn entry_from_path(path: &Path) -> Option<Entry> {
    let parent = path.parent()?;
    let w = long_path(path);
    let mut data = WIN32_FIND_DATAW::default();
    let handle = unsafe {
        FindFirstFileExW(
            PCWSTR(w.as_ptr()),
            FindExInfoBasic,
            &mut data as *mut _ as *mut _,
            FindExSearchNameMatch,
            None,
            Default::default(),
        )
    }
    .ok()?;
    let _ = unsafe { FindClose(handle) };
    to_entry(parent, &data)
}

/// Fast Win32 batched directory enumeration (`FindExInfoBasic` + `FIND_FIRST_EX_LARGE_FETCH`).
pub fn list_dir_batched(
    dir: &Path,
    batch_size: usize,
    cancelled: &dyn Fn() -> bool,
    on_batch: &mut dyn FnMut(Vec<Entry>),
) -> Result<usize, ListError> {
    if is_unc_network_path(dir) {
        if let Some(host) = unc_server(dir) {
            if !smb_server_reachable(&host) {
                return Err(ListError::NetworkOffline);
            }
        }
    }

    let mut pattern = long_path(dir);
    pattern.pop(); // remove trailing NUL
    if pattern.last() != Some(&(b'\\' as u16)) {
        pattern.push(b'\\' as u16);
    }
    pattern.push(b'*' as u16);
    pattern.push(0);

    let mut data = WIN32_FIND_DATAW::default();
    let handle = unsafe {
        FindFirstFileExW(
            PCWSTR(pattern.as_ptr()),
            FindExInfoBasic,
            &mut data as *mut _ as *mut _,
            FindExSearchNameMatch,
            None,
            FIND_FIRST_EX_LARGE_FETCH,
        )
    };

    let handle = match handle {
        Ok(h) => h,
        Err(_) => {
            let err = unsafe { GetLastError() };
            return Err(match err {
                ERROR_FILE_NOT_FOUND | ERROR_PATH_NOT_FOUND => ListError::NotFound,
                ERROR_ACCESS_DENIED => ListError::AccessDenied,
                ERROR_INVALID_NAME => ListError::InvalidName,
                ERROR_NOT_READY => ListError::NotReady,
                ERROR_BAD_NETPATH => ListError::NetworkOffline,
                _ => ListError::OsError(err.0),
            });
        }
    };

    let mut total = 0usize;
    let mut batch = Vec::with_capacity(batch_size.min(4096));

    let res = loop {
        if cancelled() {
            break Err(ListError::Cancelled);
        }
        if let Some(entry) = to_entry(dir, &data) {
            batch.push(entry);
            if batch.len() >= batch_size {
                total += batch.len();
                let chunk = std::mem::replace(&mut batch, Vec::with_capacity(batch_size.min(4096)));
                on_batch(chunk);
            }
        }
        if unsafe { FindNextFileW(handle, &mut data) }.is_err() {
            let err = unsafe { GetLastError() };
            if err == ERROR_NO_MORE_FILES {
                break Ok(());
            }
            break Err(ListError::OsError(err.0));
        }
    };

    unsafe {
        let _ = FindClose(handle);
    }

    if !batch.is_empty() && res.is_ok() {
        total += batch.len();
        on_batch(batch);
    }

    res.map(|_| total)
}

pub fn list_dir_all(dir: &Path) -> Result<Vec<Entry>, ListError> {
    let mut all = Vec::new();
    list_dir_batched(dir, 2048, &|| false, &mut |chunk| all.extend(chunk))?;
    Ok(all)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use tempfile::TempDir;

    #[test]
    fn lists_unicode_entries_and_reports_missing_dir() {
        let tmp = TempDir::new().unwrap();
        fs::create_dir_all(tmp.path().join("新建目录")).unwrap();
        fs::write(tmp.path().join("测试文档.txt"), b"abc").unwrap();

        let items = list_dir_all(tmp.path()).unwrap();
        assert_eq!(items.len(), 2);
        assert!(items.iter().any(|e| e.name.as_ref() == "新建目录" && e.is_dir()));
        assert!(items.iter().any(|e| e.name.as_ref() == "测试文档.txt" && e.size == 3));

        let missing = tmp.path().join("does_not_exist_xyz");
        assert!(matches!(list_dir_all(&missing), Err(ListError::NotFound)));
    }
}
