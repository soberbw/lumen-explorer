use std::path::PathBuf;

use windows::Win32::Foundation::{HANDLE, HGLOBAL};
use windows::Win32::System::DataExchange::{
    CloseClipboard, EmptyClipboard, GetClipboardData, IsClipboardFormatAvailable, OpenClipboard,
    RegisterClipboardFormatW, SetClipboardData,
};
use windows::Win32::System::Memory::{GMEM_MOVEABLE, GlobalAlloc, GlobalLock, GlobalUnlock};
use windows::Win32::System::Ole::CF_HDROP;
use windows::Win32::UI::Shell::{DROPFILES, DragQueryFileW, HDROP};
use windows::core::PCWSTR;

use crate::wide::wide;

#[derive(Debug, Clone)]
pub struct ClipboardFiles {
    pub paths: Vec<PathBuf>,
    pub is_cut: bool,
}

const DROPEFFECT_COPY: u32 = 1;
const DROPEFFECT_MOVE: u32 = 2;

pub fn copy_text_to_clipboard(text: &str) -> anyhow::Result<()> {
    let w = wide(text);
    let byte_len = w.len() * 2;
    unsafe {
        OpenClipboard(None)?;
        struct Guard;
        impl Drop for Guard {
            fn drop(&mut self) {
                unsafe {
                    let _ = CloseClipboard();
                }
            }
        }
        let _g = Guard;
        EmptyClipboard()?;
        let hmem = GlobalAlloc(GMEM_MOVEABLE, byte_len)?;
        let ptr = GlobalLock(hmem) as *mut u16;
        if ptr.is_null() {
            anyhow::bail!("GlobalLock failed");
        }
        std::ptr::copy_nonoverlapping(w.as_ptr(), ptr, w.len());
        let _ = GlobalUnlock(hmem);
        const CF_UNICODETEXT_ID: u32 = 13;
        SetClipboardData(CF_UNICODETEXT_ID, Some(HANDLE(hmem.0)))?;
    }
    Ok(())
}

pub fn write_files_to_clipboard(paths: &[PathBuf], is_cut: bool) -> anyhow::Result<()> {
    if paths.is_empty() {
        return Ok(());
    }
    let mut wide_list: Vec<u16> = Vec::new();
    for p in paths {
        wide_list.extend(p.to_string_lossy().encode_utf16());
        wide_list.push(0);
    }
    wide_list.push(0); // double NUL terminator

    let drop_size = std::mem::size_of::<DROPFILES>();
    let total_bytes = drop_size + wide_list.len() * 2;

    unsafe {
        OpenClipboard(None)?;
        struct Guard;
        impl Drop for Guard {
            fn drop(&mut self) {
                unsafe {
                    let _ = CloseClipboard();
                }
            }
        }
        let _g = Guard;
        EmptyClipboard()?;

        let hdrop = GlobalAlloc(GMEM_MOVEABLE, total_bytes)?;
        let ptr = GlobalLock(hdrop) as *mut u8;
        if ptr.is_null() {
            anyhow::bail!("GlobalLock failed");
        }
        let df = DROPFILES {
            pFiles: drop_size as u32,
            pt: windows::Win32::Foundation::POINT { x: 0, y: 0 },
            fNC: false.into(),
            fWide: true.into(),
        };
        std::ptr::write(ptr as *mut DROPFILES, df);
        std::ptr::copy_nonoverlapping(
            wide_list.as_ptr() as *const u8,
            ptr.add(drop_size),
            wide_list.len() * 2,
        );
        let _ = GlobalUnlock(hdrop);
        SetClipboardData(CF_HDROP.0 as u32, Some(HANDLE(hdrop.0)))?;

        let fmt_name = wide("Preferred DropEffect");
        let fmt_id = RegisterClipboardFormatW(PCWSTR(fmt_name.as_ptr()));
        if fmt_id != 0 {
            let heff = GlobalAlloc(GMEM_MOVEABLE, 4)?;
            let eptr = GlobalLock(heff) as *mut u32;
            if !eptr.is_null() {
                *eptr = if is_cut { DROPEFFECT_MOVE } else { DROPEFFECT_COPY };
                let _ = GlobalUnlock(heff);
                let _ = SetClipboardData(fmt_id, Some(HANDLE(heff.0)));
            }
        }
    }
    Ok(())
}

pub fn read_files_from_clipboard() -> Option<ClipboardFiles> {
    unsafe {
        if IsClipboardFormatAvailable(CF_HDROP.0 as u32).is_err() {
            return None;
        }
        OpenClipboard(None).ok()?;
        struct Guard;
        impl Drop for Guard {
            fn drop(&mut self) {
                unsafe {
                    let _ = CloseClipboard();
                }
            }
        }
        let _g = Guard;

        let handle = GetClipboardData(CF_HDROP.0 as u32).ok()?;
        let hdrop = HDROP(handle.0);
        let count = DragQueryFileW(hdrop, u32::MAX, None);
        let mut paths = Vec::with_capacity(count as usize);
        for i in 0..count {
            let len = DragQueryFileW(hdrop, i, None);
            if len == 0 {
                continue;
            }
            let mut buf = vec![0u16; len as usize + 1];
            let got = DragQueryFileW(hdrop, i, Some(&mut buf));
            if got > 0 {
                paths.push(PathBuf::from(crate::wide::from_wide(&buf[..got as usize])));
            }
        }

        let mut is_cut = false;
        let fmt_name = wide("Preferred DropEffect");
        let fmt_id = RegisterClipboardFormatW(PCWSTR(fmt_name.as_ptr()));
        if fmt_id != 0 {
            if let Ok(eff_h) = GetClipboardData(fmt_id) {
                let hglob = HGLOBAL(eff_h.0);
                let ptr = GlobalLock(hglob) as *const u32;
                if !ptr.is_null() {
                    is_cut = (*ptr & DROPEFFECT_MOVE) != 0;
                    let _ = GlobalUnlock(hglob);
                }
            }
        }

        (!paths.is_empty()).then_some(ClipboardFiles { paths, is_cut })
    }
}
