use std::ffi::OsStr;
use std::os::windows::ffi::{OsStrExt, OsStringExt};
use std::path::Path;

use windows::Win32::Globalization::{CP_ACP, MB_ERR_INVALID_CHARS, MultiByteToWideChar};

pub fn decode_windows_ansi(bytes: &[u8]) -> Option<String> {
    if bytes.is_empty() {
        return Some(String::new());
    }
    if let Ok(utf8) = std::str::from_utf8(bytes) {
        return Some(utf8.to_owned());
    }
    for cp in [CP_ACP, 936u32] {
        unsafe {
            let needed = MultiByteToWideChar(cp, MB_ERR_INVALID_CHARS, bytes, None);
            if needed <= 0 {
                continue;
            }
            let mut wbuf = vec![0u16; needed as usize];
            let written = MultiByteToWideChar(cp, MB_ERR_INVALID_CHARS, bytes, Some(&mut wbuf));
            if written > 0 {
                return Some(String::from_utf16_lossy(&wbuf[..written as usize]));
            }
        }
    }
    None
}

pub fn wide(s: impl AsRef<OsStr>) -> Vec<u16> {
    s.as_ref()
        .encode_wide()
        .chain(std::iter::once(0))
        .collect()
}

pub fn long_path(path: &Path) -> Vec<u16> {
    let raw = path.to_string_lossy();
    if raw.starts_with(r"\\?\") || raw.starts_with(r"\\.\") {
        return wide(path);
    }
    if let Some(unc) = raw.strip_prefix(r"\\") {
        let mut s = String::with_capacity(raw.len() + 8);
        s.push_str(r"\\?\UNC\");
        s.push_str(unc);
        return wide(s);
    }
    if raw.len() >= 2 && raw.as_bytes()[1] == b':' {
        let mut s = String::with_capacity(raw.len() + 4);
        s.push_str(r"\\?\");
        s.push_str(&raw);
        return wide(s);
    }
    wide(path)
}

pub fn from_wide(buf: &[u16]) -> String {
    let end = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
    std::ffi::OsString::from_wide(&buf[..end])
        .to_string_lossy()
        .into_owned()
}
