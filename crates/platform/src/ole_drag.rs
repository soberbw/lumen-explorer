use std::cell::{Cell, RefCell};
use std::ffi::c_void;
use std::mem::{ManuallyDrop, size_of};
use std::os::windows::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};

use windows::Win32::Foundation::{
    COLORREF, DATA_S_SAMEFORMATETC, DRAGDROP_S_CANCEL, DRAGDROP_S_DROP,
    DRAGDROP_S_USEDEFAULTCURSORS, DV_E_FORMATETC, E_INVALIDARG, E_NOTIMPL, FALSE, HGLOBAL,
    HWND, LPARAM, POINT, RECT, S_FALSE, S_OK, SIZE, TRUE, WPARAM,
};
use windows::Win32::Graphics::Gdi::{
    BI_RGB, BITMAP, BITMAPINFO, BITMAPINFOHEADER, CLEARTYPE_QUALITY, CLIP_DEFAULT_PRECIS,
    CreateCompatibleDC, CreateDIBSection, CreateFontIndirectW, CreateSolidBrush,
    DEFAULT_CHARSET, DIB_RGB_COLORS, DT_END_ELLIPSIS, DT_SINGLELINE, DT_VCENTER, DeleteDC,
    DeleteObject, DrawTextW, FF_SWISS, FillRect, GetDIBits, GetObjectW, GetTextExtentPoint32W,
    HBITMAP, InvalidateRect, LOGFONTW, OUT_DEFAULT_PRECIS, SelectObject, SetBkColor, SetTextColor,
};
use windows::Win32::Storage::FileSystem::{FILE_ATTRIBUTE_DIRECTORY, FILE_ATTRIBUTE_NORMAL};
use windows::Win32::System::Com::{
    CLSCTX_INPROC_SERVER, CoCreateInstance, DATADIR_GET, DVASPECT_CONTENT, FORMATETC, IAdviseSink,
    IBindCtx, IDataObject, IDataObject_Impl, IEnumFORMATETC, IEnumFORMATETC_Impl, IEnumSTATDATA,
    STGMEDIUM, STGMEDIUM_0, TYMED_HGLOBAL,
};
use windows::Win32::System::Memory::{
    GMEM_MOVEABLE, GMEM_ZEROINIT, GlobalAlloc, GlobalLock, GlobalSize, GlobalUnlock,
};
use windows::Win32::System::Ole::{
    CF_HDROP, DROPEFFECT, DROPEFFECT_COPY, DROPEFFECT_LINK, DROPEFFECT_MOVE, DoDragDrop,
    IDropSource, IDropSource_Impl, OleInitialize, OleUninitialize, ReleaseStgMedium,
};
use windows::Win32::System::SystemServices::{MK_LBUTTON, MODIFIERKEYS_FLAGS};
use windows::Win32::UI::HiDpi::GetDpiForWindow;
use windows::Win32::UI::Input::KeyboardAndMouse::{GetAsyncKeyState, ReleaseCapture, VK_LBUTTON};
use windows::Win32::UI::Shell::{
    CLSID_DragDropHelper, DROPFILES, DSH_ALLOWDROPDESCRIPTIONTEXT, IDataObjectAsyncCapability,
    IDataObjectAsyncCapability_Impl, IDragSourceHelper, IDragSourceHelper2, SHDRAGIMAGE,
    SHFILEINFOW, SHGFI_ICON, SHGFI_LARGEICON, SHGFI_USEFILEATTRIBUTES, SHGetFileInfoW,
};
use windows::Win32::UI::WindowsAndMessaging::{
    DestroyIcon, GA_ROOT, GetAncestor, GetCursorPos, GetIconInfo, ICONINFO, KillTimer,
    PostMessageW, SetTimer, WM_LBUTTONUP, WindowFromPoint,
};
use windows::core::{BOOL, HRESULT, Interface, PCWSTR, Ref, implement};

const EXTERNAL_DRAG_TIMER_ID: usize = 0x4C4D;
static EXTERNAL_DRAG_ACTIVE: AtomicBool = AtomicBool::new(false);

#[derive(Debug, Clone)]
pub struct DragVisualInfo {
    pub label: String,
    pub is_dir: bool,
    pub count: usize,
    pub dark_mode: bool,
    /// Optional cached BGRA thumbnail `(width, height, bgra_bytes)` from RAM (zero disk/SMB I/O).
    pub cached_bgra: Option<(u32, u32, Vec<u8>)>,
}

struct PendingExternalDrag {
    hwnd_raw: isize,
    paths: Vec<PathBuf>,
    visual: DragVisualInfo,
}

static FINISHED_MOVED_PATHS: Mutex<Vec<PathBuf>> = Mutex::new(Vec::new());
static FINISHED_DROPPED_PATHS: Mutex<Vec<PathBuf>> = Mutex::new(Vec::new());

thread_local! {
    static PENDING_DRAG: RefCell<Option<PendingExternalDrag>> = const { RefCell::new(None) };
}

pub fn take_finished_drag_moved_paths() -> Vec<PathBuf> {
    if let Ok(mut guard) = FINISHED_MOVED_PATHS.lock() {
        std::mem::take(&mut *guard)
    } else {
        Vec::new()
    }
}

pub fn take_finished_drag_dropped_paths() -> Vec<PathBuf> {
    if let Ok(mut guard) = FINISHED_DROPPED_PATHS.lock() {
        std::mem::take(&mut *guard)
    } else {
        Vec::new()
    }
}

fn clean_drag_path(path: &Path) -> Vec<u16> {
    let raw = path.to_string_lossy();
    if let Some(stripped) = raw.strip_prefix(r"\\?\UNC\") {
        let mut unc = String::from(r"\\");
        unc.push_str(stripped);
        return unc.encode_utf16().chain(Some(0)).collect();
    }
    if let Some(stripped) = raw.strip_prefix(r"\\?\") {
        return stripped.encode_utf16().chain(Some(0)).collect();
    }
    path.as_os_str().encode_wide().chain(Some(0)).collect()
}

/// Encodes a `DROPFILES` + double-null-terminated UTF-16 path block for `CF_HDROP`.
pub fn build_hdrop_bytes(paths: &[PathBuf]) -> Vec<u8> {
    let header = DROPFILES {
        pFiles: size_of::<DROPFILES>() as u32,
        pt: POINT { x: 0, y: 0 },
        fNC: FALSE,
        fWide: TRUE,
    };

    let mut wide_chars: Vec<u16> = Vec::new();
    for p in paths {
        wide_chars.extend(clean_drag_path(p));
    }
    wide_chars.push(0); // extra null terminator ends HDROP list

    let header_len = size_of::<DROPFILES>();
    let mut out = vec![0u8; header_len + wide_chars.len() * 2];
    unsafe {
        std::ptr::copy_nonoverlapping(
            &header as *const DROPFILES as *const u8,
            out.as_mut_ptr(),
            header_len,
        );
        std::ptr::copy_nonoverlapping(
            wide_chars.as_ptr() as *const u8,
            out.as_mut_ptr().add(header_len),
            wide_chars.len() * 2,
        );
    }
    out
}

unsafe fn alloc_hglobal(bytes: &[u8]) -> windows::core::Result<HGLOBAL> {
    unsafe {
        let hmem = GlobalAlloc(GMEM_MOVEABLE | GMEM_ZEROINIT, bytes.len())?;
        let ptr = GlobalLock(hmem);
        if ptr.is_null() {
            return Err(windows::core::Error::from_thread());
        }
        std::ptr::copy_nonoverlapping(bytes.as_ptr(), ptr as *mut u8, bytes.len());
        let _ = GlobalUnlock(hmem);
        Ok(hmem)
    }
}

fn hdrop_formatetc() -> FORMATETC {
    FORMATETC {
        cfFormat: CF_HDROP.0,
        ptd: std::ptr::null_mut(),
        dwAspect: DVASPECT_CONTENT.0,
        lindex: -1,
        tymed: TYMED_HGLOBAL.0 as u32,
    }
}

#[implement(IEnumFORMATETC)]
struct FormatEtcEnum {
    formats: Vec<FORMATETC>,
    index: Cell<usize>,
}

#[allow(non_snake_case)]
impl IEnumFORMATETC_Impl for FormatEtcEnum_Impl {
    fn Next(&self, celt: u32, rgelt: *mut FORMATETC, pceltfetched: *mut u32) -> HRESULT {
        if celt == 0 {
            if !pceltfetched.is_null() {
                unsafe {
                    *pceltfetched = 0;
                }
            }
            return S_OK;
        }
        if rgelt.is_null() || (celt > 1 && pceltfetched.is_null()) {
            return E_INVALIDARG;
        }
        let mut fetched = 0u32;
        let mut idx = self.index.get();
        while fetched < celt && idx < self.formats.len() {
            unsafe {
                *rgelt.add(fetched as usize) = self.formats[idx];
            }
            idx += 1;
            fetched += 1;
        }
        self.index.set(idx);
        if !pceltfetched.is_null() {
            unsafe {
                *pceltfetched = fetched;
            }
        }
        if fetched == celt { S_OK } else { S_FALSE }
    }

    fn Skip(&self, celt: u32) -> windows::core::Result<()> {
        let cur = self.index.get();
        let next = cur.saturating_add(celt as usize);
        if next > self.formats.len() {
            self.index.set(self.formats.len());
            Err(S_FALSE.into())
        } else {
            self.index.set(next);
            Ok(())
        }
    }

    fn Reset(&self) -> windows::core::Result<()> {
        self.index.set(0);
        Ok(())
    }

    fn Clone(&self) -> windows::core::Result<IEnumFORMATETC> {
        Ok(FormatEtcEnum {
            formats: self.formats.clone(),
            index: Cell::new(self.index.get()),
        }
        .into())
    }
}

struct StoredFormat {
    fmt: FORMATETC,
    bytes: Option<Vec<u8>>,
    medium: Option<STGMEDIUM>,
}

impl Drop for StoredFormat {
    fn drop(&mut self) {
        if let Some(mut m) = self.medium.take() {
            unsafe {
                ReleaseStgMedium(&mut m);
            }
        }
    }
}

#[implement(IDataObject, IDataObjectAsyncCapability)]
struct FileDataObject {
    hdrop_bytes: Vec<u8>,
    extra: RefCell<Vec<StoredFormat>>,
    async_mode: Cell<bool>,
    in_operation: Cell<bool>,
    notify_hwnd: isize,
    notify_paths: Vec<PathBuf>,
}

impl FileDataObject {
    #[allow(dead_code)]
    fn new(hdrop_bytes: Vec<u8>) -> Self {
        Self::with_notify(hdrop_bytes, 0, Vec::new())
    }

    fn with_notify(hdrop_bytes: Vec<u8>, notify_hwnd: isize, notify_paths: Vec<PathBuf>) -> Self {
        Self {
            hdrop_bytes,
            extra: RefCell::new(Vec::new()),
            // Allow Explorer / Shell drop targets to run network/large drops asynchronously
            // on their own thread instead of blocking Lumen's UI loop inside DoDragDrop.
            async_mode: Cell::new(true),
            in_operation: Cell::new(false),
            notify_hwnd,
            notify_paths,
        }
    }

    fn matches_hdrop(fmt: &FORMATETC) -> bool {
        fmt.cfFormat == CF_HDROP.0
            && (fmt.tymed & TYMED_HGLOBAL.0 as u32) != 0
            && (fmt.dwAspect == DVASPECT_CONTENT.0 || fmt.dwAspect == 0)
            && (fmt.lindex == -1 || fmt.lindex == 0)
    }

    fn matches_extra(stored: &FORMATETC, req: &FORMATETC) -> bool {
        stored.cfFormat == req.cfFormat
            && (stored.tymed & req.tymed) != 0
            && (stored.dwAspect == req.dwAspect || req.dwAspect == 0 || stored.dwAspect == 0)
    }
}

unsafe fn hglobal_to_bytes(hmem: HGLOBAL) -> Option<Vec<u8>> {
    if hmem.is_invalid() {
        return None;
    }
    unsafe {
        let sz = GlobalSize(hmem);
        if sz == 0 {
            return Some(Vec::new());
        }
        let ptr = GlobalLock(hmem) as *const u8;
        if ptr.is_null() {
            return None;
        }
        let out = std::slice::from_raw_parts(ptr, sz).to_vec();
        let _ = GlobalUnlock(hmem);
        Some(out)
    }
}

#[allow(non_snake_case)]
impl IDataObject_Impl for FileDataObject_Impl {
    fn GetData(&self, pformatetcin: *const FORMATETC) -> windows::core::Result<STGMEDIUM> {
        let fmt = unsafe { pformatetcin.as_ref().ok_or(E_INVALIDARG)? };
        if FileDataObject::matches_hdrop(fmt) {
            let hmem = unsafe { alloc_hglobal(&self.hdrop_bytes)? };
            return Ok(STGMEDIUM {
                tymed: TYMED_HGLOBAL.0 as u32,
                u: STGMEDIUM_0 { hGlobal: hmem },
                pUnkForRelease: ManuallyDrop::new(None),
            });
        }
        let extra = self.extra.borrow();
        if let Some(entry) = extra.iter().find(|s| FileDataObject::matches_extra(&s.fmt, fmt)) {
            if let Some(bytes) = &entry.bytes {
                let hmem = unsafe { alloc_hglobal(bytes)? };
                return Ok(STGMEDIUM {
                    tymed: TYMED_HGLOBAL.0 as u32,
                    u: STGMEDIUM_0 { hGlobal: hmem },
                    pUnkForRelease: ManuallyDrop::new(None),
                });
            }
        }
        Err(DV_E_FORMATETC.into())
    }

    fn GetDataHere(
        &self,
        _pformatetc: *const FORMATETC,
        _pmedium: *mut STGMEDIUM,
    ) -> windows::core::Result<()> {
        Err(E_NOTIMPL.into())
    }

    fn QueryGetData(&self, pformatetc: *const FORMATETC) -> HRESULT {
        let Some(fmt) = (unsafe { pformatetc.as_ref() }) else {
            return E_INVALIDARG;
        };
        if FileDataObject::matches_hdrop(fmt)
            || self
                .extra
                .borrow()
                .iter()
                .any(|s| FileDataObject::matches_extra(&s.fmt, fmt))
        {
            S_OK
        } else {
            DV_E_FORMATETC
        }
    }

    fn GetCanonicalFormatEtc(
        &self,
        pformatectin: *const FORMATETC,
        pformatetcout: *mut FORMATETC,
    ) -> HRESULT {
        if pformatetcout.is_null() {
            return E_INVALIDARG;
        }
        unsafe {
            if let Some(in_fmt) = pformatectin.as_ref() {
                *pformatetcout = *in_fmt;
            } else {
                *pformatetcout = hdrop_formatetc();
            }
            (*pformatetcout).ptd = std::ptr::null_mut();
        }
        DATA_S_SAMEFORMATETC
    }

    fn SetData(
        &self,
        pformatetc: *const FORMATETC,
        pmedium: *const STGMEDIUM,
        frelease: BOOL,
    ) -> windows::core::Result<()> {
        let fmt = unsafe { pformatetc.as_ref().ok_or(E_INVALIDARG)? };
        let med = unsafe { pmedium.as_ref().ok_or(E_INVALIDARG)? };

        let bytes = if (med.tymed & TYMED_HGLOBAL.0 as u32) != 0 {
            unsafe { hglobal_to_bytes(med.u.hGlobal) }
        } else {
            None
        };

        let owned_medium = if frelease.as_bool() {
            Some(unsafe { std::ptr::read(med) })
        } else {
            None
        };

        if bytes.is_none() && owned_medium.is_none() {
            return Err(E_NOTIMPL.into());
        }

        let mut extra = self.extra.borrow_mut();
        extra.retain(|s| s.fmt.cfFormat != fmt.cfFormat || s.fmt.dwAspect != fmt.dwAspect);
        extra.push(StoredFormat {
            fmt: *fmt,
            bytes,
            medium: owned_medium,
        });
        Ok(())
    }

    fn EnumFormatEtc(&self, dwdirection: u32) -> windows::core::Result<IEnumFORMATETC> {
        if dwdirection != DATADIR_GET.0 as u32 {
            return Err(E_NOTIMPL.into());
        }
        let mut formats = vec![hdrop_formatetc()];
        for s in self.extra.borrow().iter() {
            formats.push(s.fmt);
        }
        Ok(FormatEtcEnum {
            formats,
            index: Cell::new(0),
        }
        .into())
    }

    fn DAdvise(
        &self,
        _pformatetc: *const FORMATETC,
        _advf: u32,
        _padvsink: Ref<'_, IAdviseSink>,
    ) -> windows::core::Result<u32> {
        Err(E_NOTIMPL.into())
    }

    fn DUnadvise(&self, _dwconnection: u32) -> windows::core::Result<()> {
        Err(E_NOTIMPL.into())
    }

    fn EnumDAdvise(&self) -> windows::core::Result<IEnumSTATDATA> {
        Err(E_NOTIMPL.into())
    }
}

#[allow(non_snake_case)]
impl IDataObjectAsyncCapability_Impl for FileDataObject_Impl {
    fn SetAsyncMode(&self, fdoopasync: BOOL) -> windows::core::Result<()> {
        self.async_mode.set(fdoopasync.as_bool());
        Ok(())
    }

    fn GetAsyncMode(&self) -> windows::core::Result<BOOL> {
        Ok(BOOL::from(self.async_mode.get()))
    }

    fn StartOperation(&self, _pbcreserved: Ref<'_, IBindCtx>) -> windows::core::Result<()> {
        self.in_operation.set(true);
        Ok(())
    }

    fn InOperation(&self) -> windows::core::Result<BOOL> {
        Ok(BOOL::from(self.in_operation.get()))
    }

    fn EndOperation(
        &self,
        hresult: HRESULT,
        _pbcreserved: Ref<'_, IBindCtx>,
        dweffects: u32,
    ) -> windows::core::Result<()> {
        self.in_operation.set(false);
        if hresult.is_ok() && !self.notify_paths.is_empty() {
            if (dweffects & DROPEFFECT_MOVE.0) != 0 {
                if let Ok(mut guard) = FINISHED_MOVED_PATHS.lock() {
                    guard.extend(self.notify_paths.iter().cloned());
                }
            }
            if let Ok(mut guard) = FINISHED_DROPPED_PATHS.lock() {
                guard.extend(self.notify_paths.iter().cloned());
            }
            if self.notify_hwnd != 0 {
                let target = HWND(self.notify_hwnd as *mut c_void);
                unsafe {
                    let _ = InvalidateRect(Some(target), None, false);
                }
            }
        }
        Ok(())
    }
}

#[implement(IDropSource)]
struct FileDropSource;

#[allow(non_snake_case)]
impl IDropSource_Impl for FileDropSource_Impl {
    fn QueryContinueDrag(&self, fescapepressed: BOOL, grfkeystate: MODIFIERKEYS_FLAGS) -> HRESULT {
        if fescapepressed.as_bool() {
            return DRAGDROP_S_CANCEL;
        }
        if (grfkeystate.0 & MK_LBUTTON.0) == 0 {
            return DRAGDROP_S_DROP;
        }
        S_OK
    }

    fn GiveFeedback(&self, _dweffect: DROPEFFECT) -> HRESULT {
        DRAGDROP_S_USEDEFAULTCURSORS
    }
}

/// Returns true when the current Win32 cursor sits over a window other than `hwnd_raw`
/// (e.g. Desktop, Explorer, WeChat, browser, taskbar, or another app overlapping Lumen).
pub fn cursor_outside_window(hwnd_raw: isize) -> bool {
    if hwnd_raw == 0 {
        return false;
    }
    unsafe {
        let mut pt = POINT::default();
        if GetCursorPos(&mut pt).is_err() {
            return false;
        }
        let hit = WindowFromPoint(pt);
        if hit.0.is_null() {
            return true;
        }
        let root = GetAncestor(hit, GA_ROOT);
        let target_hwnd = HWND(hwnd_raw as *mut c_void);
        root != target_hwnd && hit != target_hwnd
    }
}

pub fn is_external_drag_active() -> bool {
    EXTERNAL_DRAG_ACTIVE.load(Ordering::Relaxed)
}

/// Looks up the shell icon purely by extension/attribute (`SHGFI_USEFILEATTRIBUTES`),
/// never touching slow disks or network SMB shares. Returns top-down BGRA `(w, h, bytes)`.
fn instant_shell_icon_bgra(path: &Path, is_dir: bool) -> Option<(u32, u32, Vec<u8>)> {
    let query_name: Vec<u16> = if is_dir {
        "folder".encode_utf16().chain(Some(0)).collect()
    } else {
        path.file_name()
            .map(|n| n.encode_wide().chain(Some(0)).collect())
            .unwrap_or_else(|| "file.bin".encode_utf16().chain(Some(0)).collect())
    };
    let attrs = if is_dir {
        FILE_ATTRIBUTE_DIRECTORY.0
    } else {
        FILE_ATTRIBUTE_NORMAL.0
    };
    let mut sfi = SHFILEINFOW::default();
    let res = unsafe {
        SHGetFileInfoW(
            PCWSTR(query_name.as_ptr()),
            windows::Win32::Storage::FileSystem::FILE_FLAGS_AND_ATTRIBUTES(attrs),
            Some(&mut sfi),
            size_of::<SHFILEINFOW>() as u32,
            SHGFI_ICON | SHGFI_LARGEICON | SHGFI_USEFILEATTRIBUTES,
        )
    };
    if res == 0 || sfi.hIcon.is_invalid() {
        return None;
    }

    struct IconGuard(windows::Win32::UI::WindowsAndMessaging::HICON);
    impl Drop for IconGuard {
        fn drop(&mut self) {
            unsafe {
                let _ = DestroyIcon(self.0);
            }
        }
    }
    let _guard = IconGuard(sfi.hIcon);

    unsafe {
        let mut ii = ICONINFO::default();
        if GetIconInfo(sfi.hIcon, &mut ii).is_err() {
            return None;
        }
        let hbm_color = ii.hbmColor;
        let hbm_mask = ii.hbmMask;
        let out = if !hbm_color.is_invalid() {
            let mut bm = BITMAP::default();
            if GetObjectW(
                hbm_color.into(),
                size_of::<BITMAP>() as i32,
                Some(&mut bm as *mut _ as *mut _),
            ) != 0
            {
                let w = bm.bmWidth.max(0) as u32;
                let h = bm.bmHeight.max(0) as u32;
                if w > 0 && h > 0 {
                    let hdc = CreateCompatibleDC(None);
                    if !hdc.is_invalid() {
                        let mut bi = BITMAPINFO {
                            bmiHeader: BITMAPINFOHEADER {
                                biSize: size_of::<BITMAPINFOHEADER>() as u32,
                                biWidth: w as i32,
                                biHeight: -(h as i32),
                                biPlanes: 1,
                                biBitCount: 32,
                                biCompression: BI_RGB.0,
                                ..Default::default()
                            },
                            ..Default::default()
                        };
                        let mut buf = vec![0u8; (w * h * 4) as usize];
                        let lines = GetDIBits(
                            hdc,
                            hbm_color,
                            0,
                            h,
                            Some(buf.as_mut_ptr() as *mut _),
                            &mut bi,
                            DIB_RGB_COLORS,
                        );
                        if lines > 0 {
                            let has_alpha = buf.chunks_exact(4).any(|px| px[3] != 0);
                            if !has_alpha {
                                if !hbm_mask.is_invalid() {
                                    let mut mask_buf = vec![0u8; (w * h * 4) as usize];
                                    let mlines = GetDIBits(
                                        hdc,
                                        hbm_mask,
                                        0,
                                        h,
                                        Some(mask_buf.as_mut_ptr() as *mut _),
                                        &mut bi,
                                        DIB_RGB_COLORS,
                                    );
                                    if mlines > 0 {
                                        for (px, mpx) in buf.chunks_exact_mut(4).zip(mask_buf.chunks_exact(4)) {
                                            px[3] = if mpx[0] == 0 { 255 } else { 0 };
                                        }
                                    } else {
                                        for px in buf.chunks_exact_mut(4) {
                                            px[3] = 255;
                                        }
                                    }
                                } else {
                                    for px in buf.chunks_exact_mut(4) {
                                        px[3] = 255;
                                    }
                                }
                            }
                            let _ = DeleteDC(hdc);
                            Some((w, h, buf))
                        } else {
                            let _ = DeleteDC(hdc);
                            None
                        }
                    } else {
                        None
                    }
                } else {
                    None
                }
            } else {
                None
            }
        } else {
            None
        };
        if !hbm_color.is_invalid() {
            let _ = DeleteObject(hbm_color.into());
        }
        if !hbm_mask.is_invalid() {
            let _ = DeleteObject(hbm_mask.into());
        }
        out
    }
}

fn rasterize_label_alpha(text: &str, font_px: i32, bold: bool, max_w: i32, max_h: i32) -> (i32, i32, Vec<u8>) {
    let w = max_w.max(16);
    let h = max_h.max(14);
    let mut wtxt: Vec<u16> = text.encode_utf16().collect();
    if wtxt.is_empty() {
        return (0, 0, Vec::new());
    }

    unsafe {
        let hdc = CreateCompatibleDC(None);
        if hdc.is_invalid() {
            return (0, 0, Vec::new());
        }

        let face: Vec<u16> = "HarmonyOS Sans SC".encode_utf16().chain(Some(0)).collect();
        let mut face_buf = [0u16; 32];
        let copy_n = face.len().min(31);
        face_buf[..copy_n].copy_from_slice(&face[..copy_n]);
        let lf = LOGFONTW {
            lfHeight: -font_px,
            lfWeight: if bold { 600 } else { 500 },
            lfCharSet: DEFAULT_CHARSET,
            lfOutPrecision: OUT_DEFAULT_PRECIS,
            lfClipPrecision: CLIP_DEFAULT_PRECIS,
            lfQuality: CLEARTYPE_QUALITY,
            lfPitchAndFamily: FF_SWISS.0 as u8,
            lfFaceName: face_buf,
            ..Default::default()
        };
        let hfont = CreateFontIndirectW(&lf);

        let bmi = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: w,
                biHeight: -h,
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB.0,
                ..Default::default()
            },
            ..Default::default()
        };
        let mut bits: *mut c_void = std::ptr::null_mut();
        let Ok(hbmp) = CreateDIBSection(Some(hdc), &bmi, DIB_RGB_COLORS, &mut bits, None, 0) else {
            if !hfont.0.is_null() {
                let _ = DeleteObject(hfont.into());
            }
            let _ = DeleteDC(hdc);
            return (0, 0, Vec::new());
        };

        let old_bmp = SelectObject(hdc, hbmp.into());
        let old_font = SelectObject(hdc, hfont.into());
        let black = CreateSolidBrush(COLORREF(0));
        let mut full = RECT {
            left: 0,
            top: 0,
            right: w,
            bottom: h,
        };
        FillRect(hdc, &full, black);
        let _ = DeleteObject(black.into());

        let mut sz = SIZE::default();
        let _ = GetTextExtentPoint32W(hdc, &wtxt, &mut sz);
        let used_w = sz.cx.min(w);

        SetBkColor(hdc, COLORREF(0));
        SetTextColor(hdc, COLORREF(0x00FF_FFFF));
        let _ = DrawTextW(
            hdc,
            &mut wtxt,
            &mut full,
            DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS,
        );

        let mut alphas = vec![0u8; (w * h) as usize];
        if !bits.is_null() {
            let raw = std::slice::from_raw_parts(bits as *const u8, (w * h * 4) as usize);
            for (dst, px) in alphas.iter_mut().zip(raw.chunks_exact(4)) {
                *dst = px[0].max(px[1]).max(px[2]);
            }
        }

        SelectObject(hdc, old_font);
        SelectObject(hdc, old_bmp);
        if !hfont.0.is_null() {
            let _ = DeleteObject(hfont.into());
        }
        let _ = DeleteObject(hbmp.into());
        let _ = DeleteDC(hdc);
        (used_w, h, alphas)
    }
}

fn blend_pixel_bgra(
    buf: &mut [u8],
    stride_w: i32,
    x: i32,
    y: i32,
    r: u8,
    g: u8,
    b: u8,
    a: u8,
) {
    if x < 0 || y < 0 || a == 0 || x >= stride_w {
        return;
    }
    let idx = ((y * stride_w + x) * 4) as usize;
    if idx + 3 >= buf.len() {
        return;
    }
    // `buf` holds premultiplied BGRA.
    let sa = a as u32;
    let inv = 255 - sa;
    let sb = (b as u32 * sa + 127) / 255;
    let sg = (g as u32 * sa + 127) / 255;
    let sr = (r as u32 * sa + 127) / 255;
    buf[idx] = (sb + (buf[idx] as u32 * inv + 127) / 255).min(255) as u8;
    buf[idx + 1] = (sg + (buf[idx + 1] as u32 * inv + 127) / 255).min(255) as u8;
    buf[idx + 2] = (sr + (buf[idx + 2] as u32 * inv + 127) / 255).min(255) as u8;
    buf[idx + 3] = (sa + (buf[idx + 3] as u32 * inv + 127) / 255).min(255) as u8;
}

/// Builds a crisp, anti-aliased premultiplied BGRA Drag Card (`图标/缩略图 + 文件名 + 数量提示`)
/// for `SHDRAGIMAGE`, scaled cleanly by `dpi`.
pub fn build_drag_card_hbitmap(
    visual: &DragVisualInfo,
    icon_bgra: Option<&(u32, u32, Vec<u8>)>,
    dpi: u32,
) -> Option<(HBITMAP, SIZE)> {
    let scale = (dpi.max(96) as f32 / 96.0).clamp(1.0, 2.5);
    let icon_sz = (32.0 * scale).round() as i32;
    let pad_x = (12.0 * scale).round() as i32;
    let pad_y = (10.0 * scale).round() as i32;
    let gap_x = (10.0 * scale).round() as i32;
    let card_h = icon_sz + pad_y * 2;
    let radius = 10.0 * scale;

    let display_title = if visual.count > 1 {
        format!("{} 等 {} 项", visual.label, visual.count)
    } else {
        visual.label.clone()
    };
    let font_px = (13.0 * scale).round() as i32;
    let max_text_w = (195.0 * scale).round() as i32;
    let (used_text_w, text_h, text_alphas) =
        rasterize_label_alpha(&display_title, font_px, true, max_text_w, icon_sz);

    let card_w = (pad_x + icon_sz + gap_x + used_text_w.max((48.0 * scale).round() as i32) + pad_x)
        .clamp((130.0 * scale).round() as i32, (290.0 * scale).round() as i32);

    let (bg_r, bg_g, bg_b, bd_r, bd_g, bd_b, fg_r, fg_g, fg_b) = if visual.dark_mode {
        (36u8, 41u8, 50u8, 72u8, 82u8, 99u8, 236u8, 242u8, 250u8)
    } else {
        (255u8, 255u8, 255u8, 203u8, 213u8, 225u8, 24u8, 32u8, 44u8)
    };

    let bmi = BITMAPINFO {
        bmiHeader: BITMAPINFOHEADER {
            biSize: size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: card_w,
            biHeight: -card_h,
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB.0,
            ..Default::default()
        },
        ..Default::default()
    };
    let mut bits: *mut c_void = std::ptr::null_mut();
    let hbmp = unsafe { CreateDIBSection(None, &bmi, DIB_RGB_COLORS, &mut bits, None, 0).ok()? };
    if bits.is_null() {
        let _ = unsafe { DeleteObject(hbmp.into()) };
        return None;
    }

    let px_count = (card_w as usize) * (card_h as usize);
    let dst = unsafe { std::slice::from_raw_parts_mut(bits as *mut u8, px_count * 4) };
    dst.fill(0);

    // Paint anti-aliased rounded card background + crisp 1px border (premultiplied BGRA).
    let half_w = card_w as f32 * 0.5;
    let half_h = card_h as f32 * 0.5;
    let rx = half_w - radius;
    let ry = half_h - radius;
    for y in 0..card_h {
        let py = y as f32 + 0.5 - half_h;
        for x in 0..card_w {
            let px = x as f32 + 0.5 - half_w;
            let dx = (px.abs() - rx).max(0.0);
            let dy = (py.abs() - ry).max(0.0);
            let dist = (dx * dx + dy * dy).sqrt() + (px.abs() - rx).min(py.abs() - ry).min(0.0) - radius;
            if dist <= 0.5 {
                let cov = (0.5 - dist).clamp(0.0, 1.0);
                let card_alpha = (242.0 * cov).round() as u8;
                let border_mix = if dist > -1.35 * scale.min(1.5) { 1.0 } else { 0.0 };
                let r = if border_mix > 0.5 { bd_r } else { bg_r };
                let g = if border_mix > 0.5 { bd_g } else { bg_g };
                let b = if border_mix > 0.5 { bd_b } else { bg_b };
                blend_pixel_bgra(dst, card_w, x, y, r, g, b, card_alpha);
            }
        }
    }

    // Nearest/bilinear blit of thumbnail or shell icon (BGRA) on left.
    if let Some((sw, sh, sbuf)) = visual.cached_bgra.as_ref().or(icon_bgra) {
        if *sw > 0 && *sh > 0 && sbuf.len() >= (*sw as usize * *sh as usize * 4) {
            for dy in 0..icon_sz {
                let sy = ((dy as u64 * *sh as u64) / icon_sz as u64).min(*sh as u64 - 1) as usize;
                for dx in 0..icon_sz {
                    let sx = ((dx as u64 * *sw as u64) / icon_sz as u64).min(*sw as u64 - 1) as usize;
                    let si = (sy * *sw as usize + sx) * 4;
                    let b = sbuf[si];
                    let g = sbuf[si + 1];
                    let r = sbuf[si + 2];
                    let a = sbuf[si + 3];
                    if a > 0 {
                        // Un-premultiply if needed or composite directly (cached GPUI RenderImage & GDI icon are BGRA).
                        blend_pixel_bgra(dst, card_w, pad_x + dx, pad_y + dy, r, g, b, a);
                    }
                }
            }
        }
    }

    // Composite text mask cleanly.
    if !text_alphas.is_empty() && text_h > 0 {
        let tx0 = pad_x + icon_sz + gap_x;
        let ty0 = pad_y + ((icon_sz - text_h) / 2);
        let clip_w = (card_w - tx0 - pad_x).min(max_text_w).max(0);
        for row in 0..text_h {
            for col in 0..clip_w {
                let a = text_alphas[(row * max_text_w + col) as usize];
                if a > 0 {
                    blend_pixel_bgra(dst, card_w, tx0 + col, ty0 + row, fg_r, fg_g, fg_b, a);
                }
            }
        }
    }

    Some((
        hbmp,
        SIZE {
            cx: card_w,
            cy: card_h,
        },
    ))
}

unsafe fn attach_drag_icon_ghost(
    hwnd: HWND,
    data_obj: &IDataObject,
    paths: &[PathBuf],
    visual: &DragVisualInfo,
) {
    let icon_bgra = if visual.cached_bgra.is_none() {
        paths
            .first()
            .and_then(|p| instant_shell_icon_bgra(p, visual.is_dir))
    } else {
        None
    };
    let dpi = unsafe { GetDpiForWindow(hwnd) }.max(96);
    let Some((hbmp, sz)) = build_drag_card_hbitmap(visual, icon_bgra.as_ref(), dpi) else {
        return;
    };
    let helper: windows::core::Result<IDragSourceHelper> =
        unsafe { CoCreateInstance(&CLSID_DragDropHelper, None, CLSCTX_INPROC_SERVER) };
    if let Ok(helper) = helper {
        if let Ok(h2) = helper.cast::<IDragSourceHelper2>() {
            unsafe {
                let _ = h2.SetFlags(DSH_ALLOWDROPDESCRIPTIONTEXT.0 as u32);
            }
        }
        let shdi = SHDRAGIMAGE {
            sizeDragImage: sz,
            ptOffset: POINT {
                x: (22.0 * (dpi as f32 / 96.0)).round() as i32,
                y: sz.cy / 2,
            },
            hbmpDragImage: hbmp,
            crColorKey: COLORREF(0xFFFF_FFFF),
        };
        if unsafe { helper.InitializeFromBitmap(&shdi, data_obj) }.is_err() {
            let _ = unsafe { DeleteObject(hbmp.into()) };
        }
    } else {
        let _ = unsafe { DeleteObject(hbmp.into()) };
    }
}

unsafe extern "system" fn drag_timer_proc(hwnd: HWND, _msg: u32, id: usize, _time: u32) {
    unsafe {
        let _ = KillTimer(Some(hwnd), id);
        let _ = ReleaseCapture();
        let job = PENDING_DRAG.with(|cell| cell.borrow_mut().take());
        let Some(job) = job else {
            EXTERNAL_DRAG_ACTIVE.store(false, Ordering::Relaxed);
            return;
        };

        if !job.paths.is_empty()
            && (GetAsyncKeyState(VK_LBUTTON.0 as i32) & (0x8000u16 as i16)) != 0
        {
            let hdrop_bytes = build_hdrop_bytes(&job.paths);
            let ole_init = OleInitialize(None).is_ok();
            let data_obj: IDataObject =
                FileDataObject::with_notify(hdrop_bytes, job.hwnd_raw, job.paths.clone()).into();
            attach_drag_icon_ghost(hwnd, &data_obj, &job.paths, &job.visual);
            let drop_src: IDropSource = FileDropSource.into();
            let mut effect = DROPEFFECT(0);
            let hr = DoDragDrop(
                &data_obj,
                &drop_src,
                DROPEFFECT_COPY | DROPEFFECT_MOVE | DROPEFFECT_LINK,
                &mut effect,
            );
            if hr == DRAGDROP_S_DROP {
                if (effect.0 & DROPEFFECT_MOVE.0) != 0 {
                    if let Ok(mut guard) = FINISHED_MOVED_PATHS.lock() {
                        guard.extend(job.paths.iter().cloned());
                    }
                }
                if let Ok(mut guard) = FINISHED_DROPPED_PATHS.lock() {
                    guard.extend(job.paths);
                }
            }
            if ole_init {
                OleUninitialize();
            }
        }

        EXTERNAL_DRAG_ACTIVE.store(false, Ordering::Relaxed);
        if job.hwnd_raw != 0 {
            let target = HWND(job.hwnd_raw as *mut c_void);
            let _ = PostMessageW(Some(target), WM_LBUTTONUP, WPARAM(0), LPARAM(0));
        }
    }
}

/// Schedules a native Win32 OLE `DoDragDrop` (`CF_HDROP`) on the next clean `DispatchMessageW`
/// tick outside GPUI's `AppCell` borrow so dragging files out of Lumen into external apps never
/// triggers a re-entrant borrow panic and supports Move/Copy/Link + Async Shell drop.
pub fn start_external_file_drag_deferred(
    hwnd_raw: isize,
    paths: Vec<PathBuf>,
    visual: DragVisualInfo,
) {
    if hwnd_raw == 0 || paths.is_empty() {
        return;
    }
    if EXTERNAL_DRAG_ACTIVE.swap(true, Ordering::SeqCst) {
        return;
    }
    PENDING_DRAG.with(|cell| {
        *cell.borrow_mut() = Some(PendingExternalDrag {
            hwnd_raw,
            paths,
            visual,
        });
    });
    unsafe {
        let hwnd = HWND(hwnd_raw as *mut c_void);
        if SetTimer(Some(hwnd), EXTERNAL_DRAG_TIMER_ID, 1, Some(drag_timer_proc)) == 0 {
            EXTERNAL_DRAG_ACTIVE.store(false, Ordering::Relaxed);
            PENDING_DRAG.with(|cell| {
                cell.borrow_mut().take();
            });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows::Win32::UI::Shell::{DragQueryFileW, HDROP};

    #[test]
    fn hdrop_payload_encodes_dropfiles_header_and_double_null_utf16() {
        let paths = vec![
            PathBuf::from(r"\\?\C:\Temp\a.txt"),
            PathBuf::from(r"\\?\UNC\server\share\共享文件.png"),
            PathBuf::from(r"C:\Temp\中文.png"),
        ];
        let bytes = build_hdrop_bytes(&paths);
        let hdr_sz = size_of::<DROPFILES>();
        assert!(bytes.len() > hdr_sz + 8);
        let p_files = u32::from_le_bytes(bytes[0..4].try_into().unwrap());
        let f_wide = i32::from_le_bytes(bytes[16..20].try_into().unwrap());
        assert_eq!(p_files as usize, hdr_sz);
        assert_eq!(f_wide, 1);

        let utf16: Vec<u16> = bytes[hdr_sz..]
            .chunks_exact(2)
            .map(|c| u16::from_le_bytes([c[0], c[1]]))
            .collect();
        let decoded = String::from_utf16_lossy(&utf16);
        assert_eq!(
            decoded,
            "C:\\Temp\\a.txt\0\\\\server\\share\\共享文件.png\0C:\\Temp\\中文.png\0\0"
        );
    }

    #[test]
    fn com_data_object_supports_async_capability_and_hdrop() {
        let paths = vec![
            PathBuf::from(r"\\server\share\remote.txt"),
            PathBuf::from(r"C:\Temp\second dir\测试.png"),
        ];
        let hdrop_bytes = build_hdrop_bytes(&paths);
        let obj: IDataObject = FileDataObject::new(hdrop_bytes).into();

        unsafe {
            let async_cap: IDataObjectAsyncCapability = obj.cast().unwrap();
            assert!(async_cap.GetAsyncMode().unwrap().as_bool());
            async_cap.StartOperation(None).unwrap();
            assert!(async_cap.InOperation().unwrap().as_bool());
            async_cap.EndOperation(S_OK, None, DROPEFFECT_MOVE.0).unwrap();
            assert!(!async_cap.InOperation().unwrap().as_bool());

            let fmt = hdrop_formatetc();
            assert!(obj.QueryGetData(&fmt).is_ok());

            let mut medium = obj.GetData(&fmt).unwrap();
            let hdrop = HDROP(medium.u.hGlobal.0);
            assert_eq!(DragQueryFileW(hdrop, 0xFFFF_FFFF, None), 2);
            let len0 = DragQueryFileW(hdrop, 0, None) as usize;
            let mut buf0 = vec![0u16; len0 + 1];
            assert_eq!(DragQueryFileW(hdrop, 0, Some(&mut buf0)) as usize, len0);
            assert_eq!(
                String::from_utf16_lossy(&buf0[..len0]),
                r"\\server\share\remote.txt"
            );
            ReleaseStgMedium(&mut medium);
        }
    }

    #[test]
    fn drop_source_and_drag_card_bitmap_work_cleanly() {
        let drop_src: IDropSource = FileDropSource.into();
        unsafe {
            assert_eq!(drop_src.QueryContinueDrag(true, MK_LBUTTON), DRAGDROP_S_CANCEL);
            assert_eq!(
                drop_src.QueryContinueDrag(false, MODIFIERKEYS_FLAGS(0)),
                DRAGDROP_S_DROP
            );
            assert_eq!(drop_src.QueryContinueDrag(false, MK_LBUTTON), S_OK);
            assert_eq!(
                drop_src.GiveFeedback(DROPEFFECT_MOVE),
                DRAGDROP_S_USEDEFAULTCURSORS
            );

            let visual = DragVisualInfo {
                label: "共享设计稿.png".to_owned(),
                is_dir: false,
                count: 3,
                dark_mode: false,
                cached_bgra: None,
            };
            let icon = instant_shell_icon_bgra(Path::new(r"\\server\share\共享设计稿.png"), false);
            assert!(icon.is_some(), "instant shell icon should resolve pixels");
            if let Some((_, _, ref bytes)) = icon {
                assert!(
                    bytes.chunks_exact(4).any(|px| px[3] > 0),
                    "icon must have visible alpha pixels"
                );
            }
            let (hbmp, sz) = build_drag_card_hbitmap(&visual, icon.as_ref(), 144).unwrap();
            assert!(sz.cx > 120 && sz.cy > 40);

            let ole_init = OleInitialize(None).is_ok();
            let hdrop_bytes = build_hdrop_bytes(&[PathBuf::from(r"C:\Temp\a.png")]);
            let data_obj: IDataObject = FileDataObject::new(hdrop_bytes).into();
            let helper: IDragSourceHelper =
                CoCreateInstance(&CLSID_DragDropHelper, None, CLSCTX_INPROC_SERVER).unwrap();
            let shdi = SHDRAGIMAGE {
                sizeDragImage: sz,
                ptOffset: POINT { x: 20, y: sz.cy / 2 },
                hbmpDragImage: hbmp,
                crColorKey: COLORREF(0xFFFF_FFFF),
            };
            let init_res = helper.InitializeFromBitmap(&shdi, &data_obj);
            assert!(init_res.is_ok(), "InitializeFromBitmap failed: {init_res:?}");

            let enum_fmt = data_obj.EnumFormatEtc(DATADIR_GET.0 as u32).unwrap();
            let mut fmts = [FORMATETC::default(); 8];
            let mut fetched = 0u32;
            let _ = enum_fmt.Next(&mut fmts, Some(&mut fetched));
            assert!(fetched >= 2, "expected HDROP + DragImage formats stored, got {fetched}");
            if ole_init {
                OleUninitialize();
            }
        }
    }
}
