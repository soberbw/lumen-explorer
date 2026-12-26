use std::path::Path;
use std::sync::Arc;

use lumen_core::MediaMeta;
use windows::Data::Pdf::PdfDocument;
use windows::Storage::StorageFile;
use windows::Storage::Streams::{DataReader, InMemoryRandomAccessStream};
use windows::Win32::Foundation::PROPERTYKEY;
use windows::Win32::Graphics::Gdi::{
    BI_RGB, BITMAP, BITMAPINFO, BITMAPINFOHEADER, CreateCompatibleDC, DIB_RGB_COLORS, DeleteDC,
    DeleteObject, GetDIBits, GetObjectW, HBITMAP,
};
use windows::Win32::UI::Shell::PropertiesSystem::{GPS_FASTPROPERTIESONLY, IPropertyStore};
use windows::Win32::UI::Shell::{
    IShellItem2, IShellItemImageFactory, SHCreateItemFromParsingName, SIIGBF_BIGGERSIZEOK,
    SIIGBF_ICONONLY, SIIGBF_INCACHEONLY, SIIGBF_RESIZETOFIT, SIIGBF_THUMBNAILONLY,
};
use windows::core::{GUID, PCWSTR};

use crate::shell::ensure_com;
use crate::wide::wide;

#[derive(Debug, Clone)]
pub struct ThumbnailRgba {
    pub width: u32,
    pub height: u32,
    pub rgba: Arc<Vec<u8>>,
}

/// Converts BGRA pixels (top-down) into RGBA (`gpui::RenderImage` expects BGRA on Windows or RGBA depending on API).
/// Here we preserve BGRA premultiplied/straight or convert cleanly for `image::RgbaImage`.
fn hbitmap_to_rgba(hbmp: HBITMAP) -> Option<ThumbnailRgba> {
    unsafe {
        let mut bm = BITMAP::default();
        if GetObjectW(
            hbmp.into(),
            std::mem::size_of::<BITMAP>() as i32,
            Some(&mut bm as *mut _ as *mut _),
        ) == 0
        {
            return None;
        }
        let w = bm.bmWidth.max(0) as u32;
        let h = bm.bmHeight.max(0) as u32;
        if w == 0 || h == 0 {
            return None;
        }

        let hdc = CreateCompatibleDC(None);
        if hdc.is_invalid() {
            return None;
        }

        let mut bi = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: w as i32,
                biHeight: -(h as i32), // top-down
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB.0,
                ..Default::default()
            },
            ..Default::default()
        };

        let mut buf = vec![0u8; (w * h * 4) as usize];
        let scanlines = GetDIBits(
            hdc,
            hbmp,
            0,
            h,
            Some(buf.as_mut_ptr() as *mut _),
            &mut bi,
            DIB_RGB_COLORS,
        );
        let _ = DeleteDC(hdc);
        if scanlines == 0 {
            return None;
        }

        // Convert BGRA -> RGBA
        for px in buf.chunks_exact_mut(4) {
            px.swap(0, 2);
        }

        Some(ThumbnailRgba {
            width: w,
            height: h,
            rgba: Arc::new(buf),
        })
    }
}

/// Extracts a system thumbnail (for images, videos, PDFs, Office docs, executables) off the UI thread.
pub fn extract_shell_thumbnail(path: &Path, size: i32, thumb_only: bool) -> Option<ThumbnailRgba> {
    let flags = if thumb_only {
        SIIGBF_RESIZETOFIT | SIIGBF_THUMBNAILONLY
    } else {
        SIIGBF_RESIZETOFIT | SIIGBF_BIGGERSIZEOK
    };
    extract_shell_image_with_flags(path, size, flags)
}

/// Extracts thumbnails for cloud placeholders (OneDrive / iCloud Drive) without hydrating full files.
/// Tries Explorer's local thumbcache first (`SIIGBF_INCACHEONLY`), then bounds concurrent
/// `SIIGBF_THUMBNAILONLY` requests so cloud providers cannot stall background workers.
pub fn load_cloud_thumbnail(path: &Path, target_px: u32) -> Option<ThumbnailRgba> {
    use std::sync::{Condvar, Mutex, OnceLock};

    struct CloudGate {
        in_flight: Mutex<usize>,
        cv: Condvar,
    }
    struct Guard<'a>(&'a CloudGate);
    impl Drop for Guard<'_> {
        fn drop(&mut self) {
            let mut n = self.0.in_flight.lock().unwrap();
            *n = n.saturating_sub(1);
            self.0.cv.notify_one();
        }
    }
    static GATE: OnceLock<CloudGate> = OnceLock::new();

    if let Some(cached) = load_cloud_cached_thumbnail(path, target_px) {
        return Some(cached);
    }

    let sz = target_px.clamp(32, 1280) as i32;
    let gate = GATE.get_or_init(|| CloudGate {
        in_flight: Mutex::new(0),
        cv: Condvar::new(),
    });
    {
        let mut n = gate.in_flight.lock().unwrap();
        while *n >= 8 {
            n = gate.cv.wait(n).unwrap();
        }
        *n += 1;
    }
    let _guard = Guard(gate);
    extract_shell_image_with_flags(path, sz, SIIGBF_RESIZETOFIT | SIIGBF_THUMBNAILONLY)
}

/// Fast-path cached cloud thumbnail lookup (`SIIGBF_INCACHEONLY`); never hits network/cloud RPC.
pub fn load_cloud_cached_thumbnail(path: &Path, target_px: u32) -> Option<ThumbnailRgba> {
    let sz = target_px.clamp(32, 1280) as i32;
    extract_shell_image_with_flags(
        path,
        sz,
        SIIGBF_RESIZETOFIT | SIIGBF_THUMBNAILONLY | SIIGBF_INCACHEONLY,
    )
}

/// Priority cloud thumbnail loader for QuickLook / preview pane: bypasses grid throttling.
pub fn load_cloud_thumbnail_priority(path: &Path, target_px: u32) -> Option<ThumbnailRgba> {
    let sz = target_px.clamp(32, 1280) as i32;
    load_cloud_cached_thumbnail(path, target_px)
        .or_else(|| extract_shell_image_with_flags(path, sz, SIIGBF_RESIZETOFIT | SIIGBF_THUMBNAILONLY))
}

/// Extracts the crisp Windows file/shortcut/app icon (`SIIGBF_ICONONLY`).
pub fn extract_shell_icon(path: &Path, size: i32) -> Option<ThumbnailRgba> {
    extract_shell_image_with_flags(
        path,
        size,
        SIIGBF_ICONONLY | SIIGBF_RESIZETOFIT | SIIGBF_BIGGERSIZEOK,
    )
}

fn extract_shell_image_with_flags(
    path: &Path,
    size: i32,
    flags: windows::Win32::UI::Shell::SIIGBF,
) -> Option<ThumbnailRgba> {
    ensure_com();
    let w = wide(path);
    unsafe {
        let factory: IShellItemImageFactory =
            SHCreateItemFromParsingName(PCWSTR(w.as_ptr()), None).ok()?;
        let sz = windows::Win32::Foundation::SIZE { cx: size, cy: size };
        let hbmp = factory.GetImage(sz, flags).ok()?;
        let out = hbitmap_to_rgba(hbmp);
        let _ = DeleteObject(hbmp.into());
        out
    }
}

/// Decodes image thumbnail directly (with fast scaling) or extracts Windows Shell thumbnail / icon.
pub fn load_thumbnail(path: &Path, target_px: u32) -> Option<ThumbnailRgba> {
    let ext = path
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();

    if matches!(
        ext.as_str(),
        "lnk" | "exe" | "url" | "msi" | "ico" | "bat" | "cmd" | "ps1" | "reg" | "dll"
    ) {
        return extract_shell_icon(path, target_px as i32)
            .or_else(|| extract_shell_thumbnail(path, target_px as i32, false));
    }

    if matches!(
        ext.as_str(),
        "png" | "jpg" | "jpeg" | "webp" | "bmp" | "gif" | "tif" | "tiff" | "ico"
    ) {
        if let Ok(meta) = std::fs::metadata(path) {
            if meta.len() <= 48 * 1024 * 1024 {
                if let Ok(reader) = image::ImageReader::open(path) {
                    if let Ok(guessed) = reader.with_guessed_format() {
                        if let Ok(img) = guessed.decode() {
                            let thumb = img.thumbnail(target_px, target_px).into_rgba8();
                            let (w, h) = thumb.dimensions();
                            return Some(ThumbnailRgba {
                                width: w,
                                height: h,
                                rgba: Arc::new(thumb.into_raw()),
                            });
                        }
                    }
                }
            }
        }
    }

    extract_shell_thumbnail(path, target_px as i32, true)
        .or_else(|| extract_shell_thumbnail(path, target_px as i32, false))
}

#[derive(Debug, Clone)]
pub struct PdfRenderInfo {
    pub page_count: u32,
    pub page_rgba: Option<ThumbnailRgba>,
}

/// Renders a single PDF page natively via `Windows.Data.Pdf` WinRT API (zero external PDF dependency).
pub fn render_pdf_page(path: &Path, page_index: u32) -> anyhow::Result<PdfRenderInfo> {
    let h_path = windows::core::HSTRING::from(path.to_string_lossy().as_ref());
    let file = StorageFile::GetFileFromPathAsync(&h_path)?.join()?;
    let doc = PdfDocument::LoadFromFileAsync(&file)?.join()?;
    let page_count = doc.PageCount()?;
    if page_index >= page_count {
        return Ok(PdfRenderInfo {
            page_count,
            page_rgba: None,
        });
    }
    let page = doc.GetPage(page_index)?;
    let stream = InMemoryRandomAccessStream::new()?;
    page.RenderToStreamAsync(&stream)?.join()?;
    let size = stream.Size()? as usize;
    let input = stream.GetInputStreamAt(0)?;
    let reader = DataReader::CreateDataReader(&input)?;
    reader.LoadAsync(size as u32)?.join()?;
    let mut png_bytes = vec![0u8; size];
    reader.ReadBytes(&mut png_bytes)?;

    let img = image::load_from_memory(&png_bytes)?.into_rgba8();
    let (w, h) = img.dimensions();
    Ok(PdfRenderInfo {
        page_count,
        page_rgba: Some(ThumbnailRgba {
            width: w,
            height: h,
            rgba: Arc::new(img.into_raw()),
        }),
    })
}

/// Reads Windows Shell media metadata (`System.Media.Duration`, `System.Video.FrameWidth/Height`, etc.).
pub fn read_media_metadata(path: &Path) -> Option<MediaMeta> {
    read_media_metadata_safe(path, false)
}

/// Reads lightweight image/video metadata. For cloud placeholders (`is_cloud == true`),
/// never opens the file stream and queries `GPS_FASTPROPERTIESONLY` shell properties only.
pub fn read_media_metadata_safe(path: &Path, is_cloud: bool) -> Option<MediaMeta> {
    // Fast header probe first for common local images
    if !is_cloud {
        if let Some(dims) = lumen_formats::photo_header::probe_image_dims(path) {
            return Some(MediaMeta {
                width: dims.width,
                height: dims.height,
                duration_ms: 0,
                fps_milli: 0,
            });
        }
    }

    ensure_com();
    let w = wide(path);
    unsafe {
        let item: IShellItem2 = SHCreateItemFromParsingName(PCWSTR(w.as_ptr()), None).ok()?;
        let store: IPropertyStore = item.GetPropertyStore(GPS_FASTPROPERTIESONLY).ok()?;

        // PKEY_Media_Duration: {64440490-4C8B-11D1-8B70-080036B11A03}, pid 3 (100ns units)
        let pkey_duration = PROPERTYKEY {
            fmtid: GUID::from_u128(0x64440490_4C8B_11D1_8B70_080036B11A03),
            pid: 3,
        };
        // PKEY_Video_FrameWidth: {64440491-4C8B-11D1-8B70-080036B11A03}, pid 3
        let pkey_vw = PROPERTYKEY {
            fmtid: GUID::from_u128(0x64440491_4C8B_11D1_8B70_080036B11A03),
            pid: 3,
        };
        // PKEY_Video_FrameHeight: {64440491-4C8B-11D1-8B70-080036B11A03}, pid 4
        let pkey_vh = PROPERTYKEY {
            fmtid: GUID::from_u128(0x64440491_4C8B_11D1_8B70_080036B11A03),
            pid: 4,
        };
        // PKEY_Video_FrameRate: {64440491-4C8B-11D1-8B70-080036B11A03}, pid 6 (frames per 1000s)
        let pkey_fps = PROPERTYKEY {
            fmtid: GUID::from_u128(0x64440491_4C8B_11D1_8B70_080036B11A03),
            pid: 6,
        };

        let dur_100ns = prop_u64(&store, &pkey_duration).unwrap_or(0);
        let vw = prop_u64(&store, &pkey_vw).unwrap_or(0) as u32;
        let vh = prop_u64(&store, &pkey_vh).unwrap_or(0) as u32;
        let fps_milli = prop_u64(&store, &pkey_fps).unwrap_or(0) as u32;

        if dur_100ns == 0 && vw == 0 && vh == 0 {
            return None;
        }
        Some(MediaMeta {
            width: vw,
            height: vh,
            duration_ms: dur_100ns / 10_000,
            fps_milli,
        })
    }
}

unsafe fn prop_u64(store: &IPropertyStore, key: &PROPERTYKEY) -> Option<u64> {
    let val = unsafe { store.GetValue(key) }.ok()?;
    let vt = unsafe { val.Anonymous.Anonymous.vt.0 };
    match vt {
        19 => Some(unsafe { val.Anonymous.Anonymous.Anonymous.ulVal } as u64), // VT_UI4
        21 => Some(unsafe { val.Anonymous.Anonymous.Anonymous.uhVal }),        // VT_UI8
        3 => Some(unsafe { val.Anonymous.Anonymous.Anonymous.lVal }.max(0) as u64), // VT_I4
        20 => Some(unsafe { val.Anonymous.Anonymous.Anonymous.hVal }.max(0) as u64), // VT_I8
        _ => None,
    }
}
