use std::cell::{Cell, RefCell};
use std::ffi::c_void;
use std::mem::{ManuallyDrop, size_of};
use std::os::windows::ffi::OsStrExt;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};

use windows::Win32::Foundation::{
    COLORREF, DATA_S_SAMEFORMATETC, DRAGDROP_S_CANCEL, DRAGDROP_S_DROP,
    DRAGDROP_S_USEDEFAULTCURSORS, DV_E_FORMATETC, E_INVALIDARG, E_NOTIMPL, FALSE, HGLOBAL,
    HWND, LPARAM, POINT, S_FALSE, S_OK, SIZE, TRUE, WPARAM,
};
use windows::Win32::Graphics::Gdi::{
    BI_RGB, BITMAPINFO, BITMAPINFOHEADER, CreateDIBSection, DIB_RGB_COLORS, DeleteObject, HBITMAP,
};
use windows::Win32::System::Com::{
    CLSCTX_INPROC_SERVER, CoCreateInstance, DATADIR_GET, DVASPECT_CONTENT, FORMATETC, IAdviseSink,
    IDataObject, IDataObject_Impl, IEnumFORMATETC, IEnumFORMATETC_Impl, IEnumSTATDATA, STGMEDIUM,
    STGMEDIUM_0, TYMED_HGLOBAL,
};
use windows::Win32::System::Memory::{
    GMEM_MOVEABLE, GMEM_ZEROINIT, GlobalAlloc, GlobalLock, GlobalSize, GlobalUnlock,
};
use windows::Win32::System::Ole::{
    CF_HDROP, DROPEFFECT, DROPEFFECT_COPY, DROPEFFECT_LINK, DoDragDrop, IDropSource,
    IDropSource_Impl, OleInitialize, OleUninitialize, ReleaseStgMedium,
};
use windows::Win32::System::SystemServices::{MK_LBUTTON, MODIFIERKEYS_FLAGS};
use windows::Win32::UI::Input::KeyboardAndMouse::{GetAsyncKeyState, ReleaseCapture, VK_LBUTTON};
use windows::Win32::UI::Shell::{CLSID_DragDropHelper, DROPFILES, IDragSourceHelper, SHDRAGIMAGE};
use windows::Win32::UI::WindowsAndMessaging::{
    GA_ROOT, GetAncestor, GetCursorPos, KillTimer, PostMessageW, SetTimer, WM_LBUTTONUP,
    WindowFromPoint,
};
use windows::core::{BOOL, HRESULT, Ref, implement};

const EXTERNAL_DRAG_TIMER_ID: usize = 0x4C4D;
static EXTERNAL_DRAG_ACTIVE: AtomicBool = AtomicBool::new(false);

thread_local! {
    static PENDING_DRAG: RefCell<Option<(isize, Vec<PathBuf>)>> = const { RefCell::new(None) };
}

fn clean_drag_path(path: &PathBuf) -> Vec<u16> {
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
    fn Next(
        &self,
        celt: u32,
        rgelt: *mut FORMATETC,
        pceltfetched: *mut u32,
    ) -> HRESULT {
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

#[implement(IDataObject)]
struct FileDataObject {
    hdrop_bytes: Vec<u8>,
    extra: RefCell<Vec<StoredFormat>>,
}

impl FileDataObject {
    fn new(hdrop_bytes: Vec<u8>) -> Self {
        Self {
            hdrop_bytes,
            extra: RefCell::new(Vec::new()),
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

#[implement(IDropSource)]
struct FileDropSource;

#[allow(non_snake_case)]
impl IDropSource_Impl for FileDropSource_Impl {
    fn QueryContinueDrag(
        &self,
        fescapepressed: BOOL,
        grfkeystate: MODIFIERKEYS_FLAGS,
    ) -> HRESULT {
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

unsafe fn rgba_to_premultiplied_hbitmap(
    width: u32,
    height: u32,
    rgba: &[u8],
) -> Option<(HBITMAP, SIZE)> {
    if width == 0 || height == 0 || rgba.len() < (width as usize * height as usize * 4) {
        return None;
    }
    let bmi = BITMAPINFO {
        bmiHeader: BITMAPINFOHEADER {
            biSize: size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: width as i32,
            biHeight: -(height as i32), // top-down DIB
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB.0,
            ..Default::default()
        },
        ..Default::default()
    };
    let mut bits: *mut c_void = std::ptr::null_mut();
    let hbmp = unsafe {
        CreateDIBSection(None, &bmi, DIB_RGB_COLORS, &mut bits, None, 0).ok()?
    };
    if bits.is_null() {
        let _ = unsafe { DeleteObject(hbmp.into()) };
        return None;
    }
    let px_count = (width as usize) * (height as usize);
    let dst = unsafe { std::slice::from_raw_parts_mut(bits as *mut u8, px_count * 4) };
    for (s, d) in rgba.chunks_exact(4).zip(dst.chunks_exact_mut(4)) {
        let a = s[3] as u32;
        d[0] = ((s[2] as u32 * a + 127) / 255) as u8; // B
        d[1] = ((s[1] as u32 * a + 127) / 255) as u8; // G
        d[2] = ((s[0] as u32 * a + 127) / 255) as u8; // R
        d[3] = a as u8;                               // A
    }
    Some((
        hbmp,
        SIZE {
            cx: width as i32,
            cy: height as i32,
        },
    ))
}

unsafe fn attach_drag_icon_ghost(data_obj: &IDataObject, paths: &[PathBuf]) {
    let Some(first) = paths.first() else {
        return;
    };
    let thumb = crate::thumbs::load_thumbnail(first, 48)
        .or_else(|| crate::thumbs::extract_shell_icon(first, 48));
    let Some(img) = thumb else {
        return;
    };
    let Some((hbmp, sz)) = (unsafe { rgba_to_premultiplied_hbitmap(img.width, img.height, &img.rgba) }) else {
        return;
    };
    let helper: windows::core::Result<IDragSourceHelper> =
        unsafe { CoCreateInstance(&CLSID_DragDropHelper, None, CLSCTX_INPROC_SERVER) };
    if let Ok(helper) = helper {
        let shdi = SHDRAGIMAGE {
            sizeDragImage: sz,
            ptOffset: POINT {
                x: sz.cx / 2,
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
        let job = PENDING_DRAG.with(|cell| cell.borrow_mut().take());
        let Some((hwnd_raw, paths)) = job else {
            EXTERNAL_DRAG_ACTIVE.store(false, Ordering::Relaxed);
            return;
        };

        if !paths.is_empty() && (GetAsyncKeyState(VK_LBUTTON.0 as i32) & (0x8000u16 as i16)) != 0 {
            let hdrop_bytes = build_hdrop_bytes(&paths);
            let ole_init = OleInitialize(None).is_ok();
            let _ = ReleaseCapture();
            let data_obj: IDataObject = FileDataObject::new(hdrop_bytes).into();
            attach_drag_icon_ghost(&data_obj, &paths);
            let drop_src: IDropSource = FileDropSource.into();
            let mut effect = DROPEFFECT(0);
            let _ = DoDragDrop(
                &data_obj,
                &drop_src,
                DROPEFFECT_COPY | DROPEFFECT_LINK,
                &mut effect,
            );
            if ole_init {
                OleUninitialize();
            }
        }

        EXTERNAL_DRAG_ACTIVE.store(false, Ordering::Relaxed);
        if hwnd_raw != 0 {
            let target = HWND(hwnd_raw as *mut c_void);
            let _ = PostMessageW(Some(target), WM_LBUTTONUP, WPARAM(0), LPARAM(0));
        }
    }
}

/// Schedules a native Win32 OLE `DoDragDrop` (`CF_HDROP`) on the next clean `DispatchMessageW`
/// tick outside GPUI's `AppCell` borrow so dragging files out of Lumen into external apps never
/// triggers a re-entrant borrow panic.
pub fn start_external_file_drag_deferred(hwnd_raw: isize, paths: Vec<PathBuf>) {
    if hwnd_raw == 0 || paths.is_empty() {
        return;
    }
    if EXTERNAL_DRAG_ACTIVE.swap(true, Ordering::SeqCst) {
        return;
    }
    PENDING_DRAG.with(|cell| {
        *cell.borrow_mut() = Some((hwnd_raw, paths));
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
        assert_eq!(decoded, "C:\\Temp\\a.txt\0C:\\Temp\\中文.png\0\0");
    }

    #[test]
    fn com_data_object_serves_cf_hdrop_medium_and_enumerates_format() {
        let paths = vec![
            PathBuf::from(r"C:\Temp\first.txt"),
            PathBuf::from(r"C:\Temp\second dir\测试.png"),
        ];
        let hdrop_bytes = build_hdrop_bytes(&paths);
        let obj: IDataObject = FileDataObject::new(hdrop_bytes).into();

        let fmt = FORMATETC {
            cfFormat: CF_HDROP.0,
            ptd: std::ptr::null_mut(),
            dwAspect: DVASPECT_CONTENT.0,
            lindex: -1,
            tymed: TYMED_HGLOBAL.0 as u32,
        };
        unsafe {
            assert!(obj.QueryGetData(&fmt).is_ok());

            let enum_fmt = obj.EnumFormatEtc(DATADIR_GET.0 as u32).unwrap();
            let mut fetched = 0u32;
            let mut out = [FORMATETC::default(); 2];
            assert!(enum_fmt.Next(&mut out, Some(&mut fetched)).is_ok());
            assert_eq!(fetched, 1);
            assert_eq!(out[0].cfFormat, CF_HDROP.0);

            let mut medium = obj.GetData(&fmt).unwrap();
            assert_eq!(medium.tymed, TYMED_HGLOBAL.0 as u32);
            let hglobal = medium.u.hGlobal;
            let ptr = GlobalLock(hglobal) as *const u8;
            assert!(!ptr.is_null());
            let p_files = u32::from_le_bytes(*(ptr as *const [u8; 4])) as usize;
            assert_eq!(p_files, size_of::<DROPFILES>());
            let wide_ptr = ptr.add(p_files) as *const u16;
            let mut wides = Vec::new();
            let mut i = 0usize;
            loop {
                let u = *wide_ptr.add(i);
                let next = *wide_ptr.add(i + 1);
                wides.push(u);
                if u == 0 && next == 0 {
                    wides.push(0);
                    break;
                }
                i += 1;
            }
            let _ = GlobalUnlock(hglobal);
            let hdrop = HDROP(hglobal.0);
            let count = DragQueryFileW(hdrop, 0xFFFF_FFFF, None);
            assert_eq!(count, 2);
            let len0 = DragQueryFileW(hdrop, 0, None) as usize;
            let mut buf0 = vec![0u16; len0 + 1];
            assert_eq!(DragQueryFileW(hdrop, 0, Some(&mut buf0)) as usize, len0);
            assert_eq!(String::from_utf16_lossy(&buf0[..len0]), r"C:\Temp\first.txt");
            let len1 = DragQueryFileW(hdrop, 1, None) as usize;
            let mut buf1 = vec![0u16; len1 + 1];
            assert_eq!(DragQueryFileW(hdrop, 1, Some(&mut buf1)) as usize, len1);
            assert_eq!(
                String::from_utf16_lossy(&buf1[..len1]),
                r"C:\Temp\second dir\测试.png"
            );
            ReleaseStgMedium(&mut medium);
            assert_eq!(
                String::from_utf16_lossy(&wides),
                "C:\\Temp\\first.txt\0C:\\Temp\\second dir\\测试.png\0\0"
            );
        }
    }

    #[test]
    fn drop_source_and_enum_follow_ole_drag_contract() {
        let drop_src: IDropSource = FileDropSource.into();
        unsafe {
            assert_eq!(drop_src.QueryContinueDrag(true, MK_LBUTTON), DRAGDROP_S_CANCEL);
            assert_eq!(
                drop_src.QueryContinueDrag(false, MODIFIERKEYS_FLAGS(0)),
                DRAGDROP_S_DROP
            );
            assert_eq!(drop_src.QueryContinueDrag(false, MK_LBUTTON), S_OK);
            assert_eq!(
                drop_src.GiveFeedback(DROPEFFECT_COPY),
                DRAGDROP_S_USEDEFAULTCURSORS
            );

            let obj: IDataObject = FileDataObject::new(build_hdrop_bytes(&[PathBuf::from(r"C:\Temp\a.txt")])).into();
            let mut canonical = FORMATETC::default();
            assert_eq!(
                obj.GetCanonicalFormatEtc(&hdrop_formatetc(), &mut canonical),
                DATA_S_SAMEFORMATETC
            );
            assert!(canonical.ptd.is_null());

            let e1 = obj.EnumFormatEtc(DATADIR_GET.0 as u32).unwrap();
            let e2 = e1.Clone().unwrap();
            let mut empty = [];
            assert_eq!(e1.Next(&mut empty, None), S_OK);
            let mut out = [FORMATETC::default(); 2];
            assert_eq!(e1.Next(&mut out, None), E_INVALIDARG);
            let mut fetched = 0u32;
            assert_eq!(e1.Next(&mut out, Some(&mut fetched)), S_FALSE);
            assert_eq!(fetched, 1);
            assert!(e1.Reset().is_ok());
            assert!(e2.Skip(1).is_ok());
            let mut after_skip = 99u32;
            assert_eq!(e2.Next(&mut out, Some(&mut after_skip)), S_FALSE);
            assert_eq!(after_skip, 0);

            // Verify SetData + GetData + EnumFormatEtc for IDragSourceHelper custom formats
            let custom_fmt = FORMATETC {
                cfFormat: 0xC123,
                ptd: std::ptr::null_mut(),
                dwAspect: DVASPECT_CONTENT.0,
                lindex: -1,
                tymed: TYMED_HGLOBAL.0 as u32,
            };
            let payload = [1u8, 2, 3, 4];
            let hmem = alloc_hglobal(&payload).unwrap();
            let med = STGMEDIUM {
                tymed: TYMED_HGLOBAL.0 as u32,
                u: STGMEDIUM_0 { hGlobal: hmem },
                pUnkForRelease: ManuallyDrop::new(None),
            };
            obj.SetData(&custom_fmt, &med, true).unwrap();
            assert_eq!(obj.QueryGetData(&custom_fmt), S_OK);
            let mut got = obj.GetData(&custom_fmt).unwrap();
            assert_eq!(hglobal_to_bytes(got.u.hGlobal).unwrap(), payload);
            ReleaseStgMedium(&mut got);

            let e3 = obj.EnumFormatEtc(DATADIR_GET.0 as u32).unwrap();
            let mut list = [FORMATETC::default(); 3];
            let mut nf = 0u32;
            assert_eq!(e3.Next(&mut list, Some(&mut nf)), S_FALSE);
            assert_eq!(nf, 2);
            assert_eq!(list[0].cfFormat, CF_HDROP.0);
            assert_eq!(list[1].cfFormat, 0xC123);

            // Verify premultiplied RGBA -> HBITMAP conversion
            let rgba = vec![200u8, 100, 50, 128, 255, 0, 0, 255];
            let (hbmp, sz) = rgba_to_premultiplied_hbitmap(2, 1, &rgba).unwrap();
            assert_eq!((sz.cx, sz.cy), (2, 1));
            assert!(DeleteObject(hbmp.into()).as_bool());
        }
    }
}
