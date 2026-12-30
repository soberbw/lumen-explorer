use std::path::Path;
use std::sync::Arc;

use lumen_core::MediaMeta;
use windows::Data::Pdf::PdfDocument;
use windows::Storage::StorageFile;
use windows::Storage::Streams::{DataReader, InMemoryRandomAccessStream};
use windows::Win32::Foundation::{GENERIC_READ, PROPERTYKEY};
use windows::Win32::Graphics::Gdi::{
    BI_RGB, BITMAP, BITMAPINFO, BITMAPINFOHEADER, CreateCompatibleDC, DIB_RGB_COLORS, DeleteDC,
    DeleteObject, GetDIBits, GetObjectW, HBITMAP,
};
use windows::Win32::Graphics::Imaging::{
    CLSID_WICImagingFactory, GUID_WICPixelFormat32bppBGRA, IWICBitmapFlipRotator,
    IWICBitmapScaler, IWICBitmapSource, IWICFormatConverter, IWICImagingFactory,
    WICBitmapDitherTypeNone, WICBitmapInterpolationModeFant, WICBitmapPaletteTypeCustom,
    WICBitmapTransformFlipHorizontal, WICBitmapTransformFlipVertical, WICBitmapTransformOptions,
    WICBitmapTransformRotate0, WICBitmapTransformRotate180, WICBitmapTransformRotate270,
    WICBitmapTransformRotate90, WICDecodeMetadataCacheOnDemand,
};
use windows::Win32::System::Com::StructuredStorage::PROPVARIANT;
use windows::Win32::System::Com::{CLSCTX_INPROC_SERVER, CoCreateInstance};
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

#[derive(Debug, Clone)]
pub struct PreviewBitmap {
    pub orig_width: u32,
    pub orig_height: u32,
    pub width: u32,
    pub height: u32,
    pub bgra: Arc<Vec<u8>>,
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

fn exif_orientation_to_wic(orientation: u16) -> (WICBitmapTransformOptions, bool) {
    match orientation {
        2 => (WICBitmapTransformFlipHorizontal, false),
        3 => (WICBitmapTransformRotate180, false),
        4 => (WICBitmapTransformFlipVertical, false),
        5 => (
            WICBitmapTransformOptions(
                WICBitmapTransformRotate270.0 | WICBitmapTransformFlipHorizontal.0,
            ),
            true,
        ),
        6 => (WICBitmapTransformRotate90, true),
        7 => (
            WICBitmapTransformOptions(
                WICBitmapTransformRotate90.0 | WICBitmapTransformFlipHorizontal.0,
            ),
            true,
        ),
        8 => (WICBitmapTransformRotate270, true),
        _ => (WICBitmapTransformRotate0, false),
    }
}

unsafe fn read_wic_orientation(frame: &windows::Win32::Graphics::Imaging::IWICBitmapFrameDecode) -> u16 {
    let Ok(reader) = (unsafe { frame.GetMetadataQueryReader() }) else {
        return 1;
    };
    for query in ["/app1/ifd/{ushort=274}", "/ifd/{ushort=274}"] {
        let wq = wide(query);
        let mut pv = PROPVARIANT::default();
        if unsafe { reader.GetMetadataByName(PCWSTR(wq.as_ptr()), &mut pv) }.is_ok() {
            let vt = unsafe { pv.Anonymous.Anonymous.vt.0 };
            let val = match vt {
                18 => unsafe { pv.Anonymous.Anonymous.Anonymous.uiVal }, // VT_UI2
                19 => unsafe { pv.Anonymous.Anonymous.Anonymous.ulVal as u16 }, // VT_UI4
                2 => unsafe { pv.Anonymous.Anonymous.Anonymous.iVal.max(1) as u16 }, // VT_I2
                _ => 1,
            };
            let _ = unsafe { windows::Win32::System::Com::StructuredStorage::PropVariantClear(&mut pv) };
            if (1..=8).contains(&val) {
                return val;
            }
        }
    }
    1
}

/// Fast SIMD native Windows Imaging Component (WIC) decoder returning premultiplied-ready 32bpp BGRA
/// directly (no RGBA->BGRA swap loop), with EXIF orientation support and IDCT/Fant scaling.
pub fn decode_image_wic_bgra(path: &Path, max_px: u32) -> Option<PreviewBitmap> {
    ensure_com();
    let wpath = wide(path);
    unsafe {
        let factory: IWICImagingFactory =
            CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER).ok()?;
        let decoder = factory
            .CreateDecoderFromFilename(
                PCWSTR(wpath.as_ptr()),
                None,
                GENERIC_READ,
                WICDecodeMetadataCacheOnDemand,
            )
            .ok()?;
        let frame = decoder.GetFrame(0).ok()?;
        let mut raw_w = 0u32;
        let mut raw_h = 0u32;
        frame.GetSize(&mut raw_w, &mut raw_h).ok()?;
        if raw_w == 0 || raw_h == 0 {
            return None;
        }

        let orient = read_wic_orientation(&frame);
        let (transform_opt, swaps_axes) = exif_orientation_to_wic(orient);
        let (orig_w, orig_h) = if swaps_axes {
            (raw_h, raw_w)
        } else {
            (raw_w, raw_h)
        };

        let target = max_px.max(32);
        let max_side = raw_w.max(raw_h);
        let mut source: IWICBitmapSource = windows_core::Interface::cast(&frame).ok()?;

        if max_side > target {
            let scale = target as f64 / max_side as f64;
            let sw = ((raw_w as f64 * scale).round() as u32).max(1);
            let sh = ((raw_h as f64 * scale).round() as u32).max(1);
            let scaler: IWICBitmapScaler = factory.CreateBitmapScaler().ok()?;
            scaler
                .Initialize(&source, sw, sh, WICBitmapInterpolationModeFant)
                .ok()?;
            source = windows_core::Interface::cast(&scaler).ok()?;
        }

        if transform_opt != WICBitmapTransformRotate0 {
            let rotator: IWICBitmapFlipRotator = factory.CreateBitmapFlipRotator().ok()?;
            rotator.Initialize(&source, transform_opt).ok()?;
            source = windows_core::Interface::cast(&rotator).ok()?;
        }

        let mut out_w = 0u32;
        let mut out_h = 0u32;
        source.GetSize(&mut out_w, &mut out_h).ok()?;
        if out_w == 0 || out_h == 0 {
            return None;
        }

        let needs_conv = source
            .GetPixelFormat()
            .map(|fmt| fmt != GUID_WICPixelFormat32bppBGRA)
            .unwrap_or(true);
        if needs_conv {
            let conv: IWICFormatConverter = factory.CreateFormatConverter().ok()?;
            conv.Initialize(
                &source,
                &GUID_WICPixelFormat32bppBGRA,
                WICBitmapDitherTypeNone,
                None,
                0.0,
                WICBitmapPaletteTypeCustom,
            )
            .ok()?;
            source = windows_core::Interface::cast(&conv).ok()?;
        }

        let stride = out_w.checked_mul(4)?;
        let len = (stride as usize).checked_mul(out_h as usize)?;
        let mut bgra = vec![0u8; len];
        source.CopyPixels(std::ptr::null(), stride, &mut bgra).ok()?;

        Some(PreviewBitmap {
            orig_width: orig_w,
            orig_height: orig_h,
            width: out_w,
            height: out_h,
            bgra: Arc::new(bgra),
        })
    }
}

/// Decodes an image from an in-memory buffer (e.g. extracted archive entry or base64 data URI)
/// directly into GPUI-ready premultiplied/straight BGRA pixels scaled to `max_px`.
pub fn load_preview_image_from_bytes(ext: &str, bytes: &[u8], max_px: u32) -> Option<PreviewBitmap> {
    if bytes.is_empty() {
        return None;
    }
    let ext_low = ext.trim_start_matches('.').to_ascii_lowercase();
    if matches!(ext_low.as_str(), "svg" | "svgz") {
        let svg = lumen_formats::vector::render_svg_bytes_to_bgra(
            bytes,
            ext_low == "svgz",
            None,
            max_px,
        )?;
        return Some(PreviewBitmap {
            orig_width: svg.orig_width,
            orig_height: svg.orig_height,
            width: svg.width,
            height: svg.height,
            bgra: Arc::new(svg.bgra),
        });
    }
    if matches!(ext_low.as_str(), "psd" | "psb") {
        let psd = lumen_formats::psd::decode_psd_bytes(bytes, max_px)?;
        return Some(PreviewBitmap {
            orig_width: psd.orig_width,
            orig_height: psd.orig_height,
            width: psd.width,
            height: psd.height,
            bgra: Arc::new(psd.bgra),
        });
    }
    if let Ok(img) = image::load_from_memory(bytes) {
        let (orig_w, orig_h) = (img.width(), img.height());
        if orig_w == 0 || orig_h == 0 {
            return None;
        }
        let target = max_px.max(32);
        let scaled = if orig_w.max(orig_h) > target {
            img.thumbnail(target, target).into_rgba8()
        } else {
            img.into_rgba8()
        };
        let (w, h) = scaled.dimensions();
        let mut bgra = scaled.into_raw();
        for px in bgra.chunks_exact_mut(4) {
            px.swap(0, 2);
        }
        return Some(PreviewBitmap {
            orig_width: orig_w,
            orig_height: orig_h,
            width: w,
            height: h,
            bgra: Arc::new(bgra),
        });
    }
    None
}

/// Fast-path preview image loader (SVG/PSD native -> WIC SIMD primary -> pure-Rust fallback -> Shell thumbnail).
pub fn load_preview_image(path: &Path, max_px: u32) -> Option<PreviewBitmap> {
    let ext = path
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    if matches!(ext.as_str(), "svg" | "svgz") {
        if let Some(svg) = lumen_formats::vector::render_svg_to_bgra(path, max_px) {
            return Some(PreviewBitmap {
                orig_width: svg.orig_width,
                orig_height: svg.orig_height,
                width: svg.width,
                height: svg.height,
                bgra: Arc::new(svg.bgra),
            });
        }
    }
    if matches!(ext.as_str(), "psd" | "psb") {
        if let Some(psd) = lumen_formats::psd::decode_psd_preview(path, max_px) {
            return Some(PreviewBitmap {
                orig_width: psd.orig_width,
                orig_height: psd.orig_height,
                width: psd.width,
                height: psd.height,
                bgra: Arc::new(psd.bgra),
            });
        }
    }
    if let Some(bmp) = decode_image_wic_bgra(path, max_px) {
        return Some(bmp);
    }
    if let Ok(reader) = image::ImageReader::open(path) {
        if let Ok(guessed) = reader.with_guessed_format() {
            if let Ok(img) = guessed.decode() {
                let (orig_w, orig_h) = (img.width(), img.height());
                let scaled = if orig_w.max(orig_h) > max_px {
                    img.thumbnail(max_px, max_px).into_rgba8()
                } else {
                    img.into_rgba8()
                };
                let (w, h) = scaled.dimensions();
                let mut bgra = scaled.into_raw();
                for px in bgra.chunks_exact_mut(4) {
                    px.swap(0, 2);
                }
                return Some(PreviewBitmap {
                    orig_width: orig_w,
                    orig_height: orig_h,
                    width: w,
                    height: h,
                    bgra: Arc::new(bgra),
                });
            }
        }
    }
    let thumb = extract_shell_thumbnail(path, max_px as i32, true)
        .or_else(|| extract_shell_thumbnail(path, max_px as i32, false))?;
    let mut bgra = (*thumb.rgba).clone();
    for px in bgra.chunks_exact_mut(4) {
        px.swap(0, 2);
    }
    Some(PreviewBitmap {
        orig_width: thumb.width,
        orig_height: thumb.height,
        width: thumb.width,
        height: thumb.height,
        bgra: Arc::new(bgra),
    })
}

fn rgba_thumb_to_bgra(thumb: ThumbnailRgba) -> PreviewBitmap {
    let mut bgra = match Arc::try_unwrap(thumb.rgba) {
        Ok(v) => v,
        Err(a) => (*a).clone(),
    };
    for px in bgra.chunks_exact_mut(4) {
        px.swap(0, 2);
    }
    PreviewBitmap {
        orig_width: thumb.width,
        orig_height: thumb.height,
        width: thumb.width,
        height: thumb.height,
        bgra: Arc::new(bgra),
    }
}

fn is_blank_white_shell_icon(thumb: &ThumbnailRgba) -> bool {
    let mut opaque = 0usize;
    let mut near_white_neutral = 0usize;
    let mut colorful_or_dark = 0usize;
    for px in thumb.rgba.chunks_exact(4) {
        if px[3] < 40 {
            continue;
        }
        opaque += 1;
        let max_c = px[0].max(px[1]).max(px[2]);
        let min_c = px[0].min(px[1]).min(px[2]);
        if max_c >= 210 && (max_c - min_c) <= 20 {
            near_white_neutral += 1;
        } else if (max_c - min_c) > 28 || max_c < 170 {
            colorful_or_dark += 1;
        }
    }
    if opaque == 0 {
        return true;
    }
    // Windows default blank dog-ear page icon is ~85%+ pale white/light-gray with almost no accent/dark art
    (near_white_neutral * 100 / opaque) >= 72 && (colorful_or_dark * 100 / opaque) < 12
}

/// Decodes image thumbnail directly into BGRA (WIC SIMD / native SVG / native PSD with zero
/// double pixel-swap) or converts Windows Shell thumbnail / icon once for direct GPUI upload.
pub fn load_thumbnail_bgra(path: &Path, target_px: u32) -> Option<PreviewBitmap> {
    let ext = path
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();

    if matches!(
        ext.as_str(),
        "lnk" | "exe" | "url" | "msi" | "ico" | "dll" | "bat" | "cmd" | "ps1" | "reg"
    ) {
        let thumb = extract_shell_icon(path, target_px as i32)
            .or_else(|| extract_shell_thumbnail(path, target_px as i32, false))?;
        if is_blank_white_shell_icon(&thumb) {
            return None;
        }
        return Some(rgba_thumb_to_bgra(thumb));
    }

    if matches!(ext.as_str(), "svg" | "svgz") {
        if let Some(svg) = lumen_formats::vector::render_svg_to_bgra(path, target_px) {
            return Some(PreviewBitmap {
                orig_width: svg.orig_width,
                orig_height: svg.orig_height,
                width: svg.width,
                height: svg.height,
                bgra: Arc::new(svg.bgra),
            });
        }
    }

    if matches!(ext.as_str(), "psd" | "psb") {
        if let Some(psd) = lumen_formats::psd::decode_psd_preview(path, target_px) {
            return Some(PreviewBitmap {
                orig_width: psd.orig_width,
                orig_height: psd.orig_height,
                width: psd.width,
                height: psd.height,
                bgra: Arc::new(psd.bgra),
            });
        }
    }

    if matches!(
        ext.as_str(),
        "png" | "jpg" | "jpeg" | "webp" | "bmp" | "gif" | "tif" | "tiff" | "heic" | "heif" | "avif"
    ) {
        if let Some(bmp) = decode_image_wic_bgra(path, target_px) {
            return Some(bmp);
        }
        if let Ok(meta) = std::fs::metadata(path) {
            if meta.len() <= 48 * 1024 * 1024 {
                if let Ok(reader) = image::ImageReader::open(path) {
                    if let Ok(guessed) = reader.with_guessed_format() {
                        if let Ok(img) = guessed.decode() {
                            let (orig_w, orig_h) = (img.width(), img.height());
                            let thumb = img.thumbnail(target_px, target_px).into_rgba8();
                            let (w, h) = thumb.dimensions();
                            let mut bgra = thumb.into_raw();
                            for px in bgra.chunks_exact_mut(4) {
                                px.swap(0, 2);
                            }
                            return Some(PreviewBitmap {
                                orig_width: orig_w,
                                orig_height: orig_h,
                                width: w,
                                height: h,
                                bgra: Arc::new(bgra),
                            });
                        }
                    }
                }
            }
        }
    }

    if let Some(shell_thumb) = extract_shell_thumbnail(path, target_px as i32, true)
        .or_else(|| extract_shell_thumbnail(path, target_px as i32, false))
    {
        if is_blank_white_shell_icon(&shell_thumb) {
            return None;
        }
        return Some(rgba_thumb_to_bgra(shell_thumb));
    }

    if ext == "pdf" || (ext == "ai" && is_pdf_header(path)) {
        if let Ok(info) = render_pdf_page(path, 0) {
            if let Some(rgba) = info.page_rgba {
                if rgba.width.max(rgba.height) <= target_px {
                    return Some(rgba_thumb_to_bgra(rgba));
                }
                if let Some(img) = image::RgbaImage::from_raw(rgba.width, rgba.height, (*rgba.rgba).clone()) {
                    let thumb = image::DynamicImage::ImageRgba8(img).thumbnail(target_px, target_px).into_rgba8();
                    let (w, h) = thumb.dimensions();
                    let mut bgra = thumb.into_raw();
                    for px in bgra.chunks_exact_mut(4) {
                        px.swap(0, 2);
                    }
                    return Some(PreviewBitmap {
                        orig_width: rgba.width,
                        orig_height: rgba.height,
                        width: w,
                        height: h,
                        bgra: Arc::new(bgra),
                    });
                }
            }
        }
    }

    None
}

/// Decodes image thumbnail directly (WIC SIMD first, fast scaling) or extracts Windows Shell thumbnail / icon.
pub fn load_thumbnail(path: &Path, target_px: u32) -> Option<ThumbnailRgba> {
    let bmp = load_thumbnail_bgra(path, target_px)?;
    let mut rgba = match Arc::try_unwrap(bmp.bgra) {
        Ok(v) => v,
        Err(a) => (*a).clone(),
    };
    for px in rgba.chunks_exact_mut(4) {
        px.swap(0, 2);
    }
    Some(ThumbnailRgba {
        width: bmp.width,
        height: bmp.height,
        rgba: Arc::new(rgba),
    })
}

/// Checks whether a file starts with `%PDF-` (e.g. `.pdf` or PDF-compatible `.ai`).
pub fn is_pdf_header(path: &Path) -> bool {
    use std::io::Read;
    let Ok(mut f) = std::fs::File::open(path) else {
        return false;
    };
    let mut head = [0u8; 8];
    let Ok(n) = f.read(&mut head) else {
        return false;
    };
    head[..n].starts_with(b"%PDF-")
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
        let raw_ms = dur_100ns / 10_000;
        let mut duration_ms = if raw_ms >= 365 * 86_400_000 { 0 } else { raw_ms };
        if duration_ms == 0 && !is_cloud {
            if let Some(ms) = crate::media_player::probe_mp4_fragment_duration_ms(path) {
                duration_ms = ms;
            }
        }
        let vw = prop_u64(&store, &pkey_vw).unwrap_or(0) as u32;
        let vh = prop_u64(&store, &pkey_vh).unwrap_or(0) as u32;
        let fps_milli = prop_u64(&store, &pkey_fps).unwrap_or(0) as u32;

        if duration_ms == 0 && vw == 0 && vh == 0 {
            return None;
        }
        Some(MediaMeta {
            width: vw,
            height: vh,
            duration_ms,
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wic_decoder_scales_and_returns_bgra_pixels() {
        let dir = tempfile::tempdir().unwrap();
        let img_path = dir.path().join("sample.png");
        let mut img = image::RgbaImage::new(400, 200);
        for p in img.pixels_mut() {
            *p = image::Rgba([255, 20, 10, 255]); // R=255, G=20, B=10, A=255
        }
        img.save(&img_path).unwrap();

        let bmp = decode_image_wic_bgra(&img_path, 200).expect("WIC decode should succeed");
        assert_eq!((bmp.orig_width, bmp.orig_height), (400, 200));
        assert_eq!((bmp.width, bmp.height), (200, 100));
        assert_eq!(bmp.bgra.len(), 200 * 100 * 4);
        // 32bppBGRA pixel layout: B, G, R, A
        assert_eq!(bmp.bgra[0], 10);
        assert_eq!(bmp.bgra[1], 20);
        assert_eq!(bmp.bgra[2], 255);
        assert_eq!(bmp.bgra[3], 255);
    }
}
