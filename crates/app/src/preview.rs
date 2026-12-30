use std::cell::Cell;
use std::collections::HashMap;
use std::path::{Component, Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use gpui::{
    App, Bounds, HighlightStyle, IntoElement, MouseButton, ObjectFit, ParentElement, Pixels, Point,
    RenderImage, ScrollDelta, Styled, StyledText, Window, canvas, div, img, prelude::*, relative,
};
use lumen_core::format::{format_duration_ms, format_size, format_timestamp_full_ms};
use lumen_core::{Entry, FileCategory};
use lumen_formats::archive::{ArchiveEntryInfo, is_previewable_archive_image};
use lumen_formats::highlight::{HighlightedLine, highlight_code};
use lumen_formats::html::html_to_markdown_doc;
use lumen_formats::markdown::{MdBlock, MdDocument, MdSpan, decode_data_image_uri, parse_markdown};
use lumen_formats::office::{
    extract_presentation_preview, extract_presentation_preview_from_bytes,
    read_pptx_media_entries, read_pptx_media_entries_from_bytes,
};
use lumen_formats::text::{TextEncoding, TextPreview, decode_text_bytes, read_text_preview};
use lumen_platform::archive_cli::{
    extract_archive_preview_images_smart, list_archive_smart, read_archive_entry_bytes_smart,
};
use lumen_platform::foldersize::compute_folder_size;
use lumen_platform::listing::is_cloud_unhydrated;
use lumen_platform::thumbs::{
    PreviewBitmap, is_pdf_header, load_cloud_thumbnail_priority, load_preview_image,
    load_preview_image_from_bytes, load_thumbnail, read_media_metadata, read_media_metadata_safe,
    render_pdf_page,
};
use lumen_platform::wide::decode_windows_ansi;
use lumen_ui::theme::{FW_MEDIUM, FW_SEMIBOLD, MONO_FONT, ThemePalette, hex, scaled_px};

use crate::state::{bgra_to_render_image, rgba_to_render_image};

#[derive(Debug, Clone)]
pub struct ArchiveImagePreview {
    pub full_path: String,
    pub size: u64,
    pub image: Arc<RenderImage>,
    pub width: u32,
    pub height: u32,
    pub hi_res: bool,
}

#[derive(Debug, Clone)]
pub struct MdImageAsset {
    pub image: Arc<RenderImage>,
    pub width: u32,
    pub height: u32,
}

#[derive(Debug, Clone)]
pub struct PptSlidePreview {
    pub number: u32,
    pub title: String,
    pub text: String,
    pub notes: String,
    pub image_paths: Vec<String>,
}

#[derive(Clone, Default)]
pub struct PreviewExtraHooks {
    pub on_toggle_md_source: Option<Rc<dyn Fn(&mut Window, &mut App) + 'static>>,
    pub on_select_archive_img: Option<Rc<dyn Fn(usize, &mut Window, &mut App) + 'static>>,
    pub on_load_archive_img: Option<Rc<dyn Fn(&Path, &str, u64, &mut Window, &mut App) + 'static>>,
    pub on_open_archive_dir: Option<Rc<dyn Fn(&Path, &str, &mut Window, &mut App) + 'static>>,
    pub on_select_ppt_slide: Option<Rc<dyn Fn(usize, &mut Window, &mut App) + 'static>>,
    pub on_select_ppt_img: Option<Rc<dyn Fn(usize, &mut Window, &mut App) + 'static>>,
    pub on_open_archive: Option<Rc<dyn Fn(&Path, &mut Window, &mut App) + 'static>>,
    pub on_extract_archive: Option<Rc<dyn Fn(&Path, &mut Window, &mut App) + 'static>>,
    pub on_copied: Option<Rc<dyn Fn(&mut Window, &mut App) + 'static>>,
}

#[derive(Debug, Clone)]
pub enum PreviewContent {
    Empty,
    Loading(String),
    Image {
        image: Arc<RenderImage>,
        width: u32,
        height: u32,
    },
    MediaThumb {
        image: Option<Arc<RenderImage>>,
        waveform: Vec<f32>,
        width: u32,
        height: u32,
        duration_ms: u64,
        fps_milli: u32,
    },
    Pdf {
        page_index: u32,
        page_count: u32,
        image: Option<Arc<RenderImage>>,
    },
    Markdown {
        doc_label: &'static str,
        doc: MdDocument,
        images: HashMap<String, MdImageAsset>,
        rendered_page: Option<Arc<RenderImage>>,
        raw_text: String,
        lines: Vec<HighlightedLine>,
        encoding: String,
        truncated: bool,
    },
    Presentation {
        slides: Vec<PptSlidePreview>,
        active_slide: usize,
        active_images: Vec<MdImageAsset>,
        copy_all_text: String,
    },
    Code {
        encoding: String,
        truncated: bool,
        lines: Vec<HighlightedLine>,
        raw_text: String,
    },
    Document {
        kind_label: String,
        text: String,
        image: Option<Arc<RenderImage>>,
    },
    Archive {
        entries: Vec<ArchiveEntryInfo>,
        images: Vec<ArchiveImagePreview>,
    },
    Folder {
        files: u64,
        folders: u64,
        bytes: u64,
    },
    MultiSelection {
        title: String,
        folder_count: usize,
        file_count: usize,
        total_file_bytes: u64,
        latest_modified_ms: i64,
        items: Vec<(String, bool)>,
    },
    BinaryOrFallback {
        image: Option<Arc<RenderImage>>,
        note: String,
    },
    Error(String),
}

#[derive(Clone)]
pub struct PreviewImageHooks {
    pub box_id: &'static str,
    pub on_zoom: Rc<dyn Fn(f32, Point<Pixels>, &mut Window, &mut App) + 'static>,
    pub on_pan_start: Rc<dyn Fn(Point<Pixels>, usize, &mut Window, &mut App) + 'static>,
    pub on_reset: Rc<dyn Fn(&mut Window, &mut App) + 'static>,
}

#[derive(Clone, Copy, PartialEq, Eq, Default)]
pub enum MediaScrubSource {
    #[default]
    Bar,
    Waveform,
}

#[derive(Clone, Default)]
pub struct PreviewMediaState {
    pub ready: bool,
    pub playing: bool,
    pub ended: bool,
    pub position_ms: u64,
    pub duration_ms: u64,
    pub muted: bool,
    pub frame: Option<Arc<RenderImage>>,
    pub frame_seq: u64,
    pub error: Option<String>,
    pub seek_bounds: Arc<Cell<Option<Bounds<Pixels>>>>,
    pub wave_bounds: Arc<Cell<Option<Bounds<Pixels>>>>,
}

#[derive(Clone)]
pub struct PreviewMediaHooks {
    pub on_toggle_play: Rc<dyn Fn(&mut Window, &mut App) + 'static>,
    pub on_scrub_start: Rc<dyn Fn(MediaScrubSource, f32, &mut Window, &mut App) + 'static>,
    pub on_toggle_mute: Rc<dyn Fn(&mut Window, &mut App) + 'static>,
}

#[derive(Clone)]
pub struct PreviewState {
    pub target: Option<Entry>,
    pub generation: u64,
    pub cancel: Arc<AtomicBool>,
    pub content: PreviewContent,
    pub media: PreviewMediaState,
    pub pdf_page: u32,
    pub img_zoom: f32,
    pub img_pan: (f32, f32),
    pub detail_requested: bool,
    pub loaded_max_px: u32,
    pub md_show_source: bool,
    pub archive_img_idx: usize,
    pub ppt_slide_idx: usize,
    pub ppt_img_idx: usize,
    pub viewport_bounds: Arc<Cell<Option<Bounds<Pixels>>>>,
}

impl Default for PreviewState {
    fn default() -> Self {
        Self {
            target: None,
            generation: 0,
            cancel: Arc::new(AtomicBool::new(false)),
            content: PreviewContent::Empty,
            media: PreviewMediaState::default(),
            pdf_page: 0,
            img_zoom: 1.0,
            img_pan: (0.0, 0.0),
            detail_requested: false,
            loaded_max_px: 0,
            md_show_source: false,
            archive_img_idx: 0,
            ppt_slide_idx: 0,
            ppt_img_idx: 0,
            viewport_bounds: Arc::new(Cell::new(None)),
        }
    }
}

fn preview_bmp_to_render(bmp: &PreviewBitmap) -> Option<Arc<RenderImage>> {
    bgra_to_render_image(bmp.width, bmp.height, &bmp.bgra)
}

fn decode_text_smart_bytes(raw: &[u8], max_bytes: usize) -> TextPreview {
    let total_bytes = raw.len() as u64;
    let truncated = raw.len() > max_bytes;
    let slice = &raw[..raw.len().min(max_bytes)];
    let (mut encoding, mut text, is_binary) = decode_text_bytes(slice);
    if !is_binary && encoding == TextEncoding::LossyUtf8 {
        if let Some(ansi) = decode_windows_ansi(slice) {
            encoding = TextEncoding::Utf8;
            text = ansi;
        }
    }
    TextPreview {
        encoding,
        text,
        total_bytes,
        truncated,
        is_binary,
    }
}

fn read_text_smart(path: &Path, max_bytes: usize) -> std::io::Result<TextPreview> {
    let mut tp = read_text_preview(path, max_bytes)?;
    if !tp.is_binary && tp.encoding == TextEncoding::LossyUtf8 {
        use std::io::Read;
        if let Ok(mut f) = std::fs::File::open(path) {
            let cap = max_bytes.min(tp.total_bytes as usize);
            let mut buf = vec![0u8; cap];
            if let Ok(n) = f.read(&mut buf) {
                buf.truncate(n);
                if let Some(ansi) = decode_windows_ansi(&buf) {
                    tp.text = ansi;
                }
            }
        }
    }
    Ok(tp)
}

fn resolve_relative_posix(base_file: &str, rel: &str) -> Option<String> {
    let rel_norm = rel.replace('\\', "/");
    if rel_norm.contains("://") {
        return None;
    }
    let mut parts: Vec<String> = Vec::new();
    if let Some(parent) = base_file.replace('\\', "/").rsplit_once('/').map(|(p, _)| p) {
        if !rel_norm.starts_with('/') {
            for seg in parent.split('/') {
                if !seg.is_empty() && seg != "." {
                    parts.push(seg.to_owned());
                }
            }
        }
    }
    for seg in rel_norm.split('/') {
        match seg {
            "" | "." => {}
            ".." => {
                parts.pop();
            }
            s => parts.push(s.to_owned()),
        }
    }
    (!parts.is_empty()).then(|| parts.join("/"))
}

fn resolve_disk_image_path(md_path: &Path, url: &str) -> Option<PathBuf> {
    if url.starts_with("http://") || url.starts_with("https://") || url.starts_with("data:") {
        return None;
    }
    let raw = if let Some(rest) = url.strip_prefix("file:///") {
        rest.replace('/', "\\")
    } else if let Some(rest) = url.strip_prefix("file://") {
        rest.replace('/', "\\")
    } else {
        url.replace('/', "\\")
    };
    let candidate = Path::new(&raw);
    if candidate.is_absolute() {
        return candidate.is_file().then(|| candidate.to_path_buf());
    }
    let base = md_path.parent()?;
    let joined = base.join(candidate);
    let mut clean = PathBuf::new();
    for c in joined.components() {
        match c {
            Component::ParentDir => {
                clean.pop();
            }
            Component::CurDir => {}
            other => clean.push(other),
        }
    }
    clean.is_file().then_some(clean)
}

fn build_rich_doc_preview(
    doc_label: &'static str,
    doc: MdDocument,
    display_path: &Path,
    tp: TextPreview,
    dark: bool,
    archive_ctx: Option<(&Path, &str)>,
    rendered_page: Option<Arc<RenderImage>>,
    cancel: &AtomicBool,
) -> PreviewContent {
    let lines = highlight_code(display_path, &tp.text, dark, 420);
    let mut images = HashMap::new();

    for url in doc.image_urls.iter().take(24) {
        if cancel.load(Ordering::Relaxed) {
            break;
        }
        let bmp = if let Some((ext, raw)) = decode_data_image_uri(url) {
            load_preview_image_from_bytes(&ext, &raw, 1400)
        } else if let Some((archive_path, md_inner)) = archive_ctx {
            resolve_relative_posix(md_inner, url).and_then(|target_inner| {
                let bytes =
                    read_archive_entry_bytes_smart(archive_path, &target_inner, 16 * 1024 * 1024)
                        .ok()?;
                let ext = target_inner.rsplit('.').next().unwrap_or("");
                load_preview_image_from_bytes(ext, &bytes, 1400)
            })
        } else {
            resolve_disk_image_path(display_path, url)
                .and_then(|img_path| load_preview_image(&img_path, 1400))
        };

        if let Some(bmp) = bmp {
            if let Some(ri) = preview_bmp_to_render(&bmp) {
                images.insert(
                    url.clone(),
                    MdImageAsset {
                        image: ri,
                        width: bmp.orig_width,
                        height: bmp.orig_height,
                    },
                );
            }
        }
    }

    PreviewContent::Markdown {
        doc_label,
        doc,
        images,
        rendered_page,
        raw_text: tp.text,
        lines,
        encoding: tp.encoding.label().to_owned(),
        truncated: tp.truncated,
    }
}

pub fn load_single_archive_image(
    archive_path: &Path,
    inner_path: &str,
    size: u64,
) -> Option<ArchiveImagePreview> {
    let bytes = read_archive_entry_bytes_smart(archive_path, inner_path, 24 * 1024 * 1024).ok()?;
    let ext = inner_path.rsplit('.').next().unwrap_or("");
    let bmp = load_preview_image_from_bytes(ext, &bytes, 1400)?;
    let ri = preview_bmp_to_render(&bmp)?;
    Some(ArchiveImagePreview {
        full_path: inner_path.to_owned(),
        size,
        image: ri,
        width: bmp.orig_width,
        height: bmp.orig_height,
        hi_res: true,
    })
}

pub fn sort_pptx_slide_assets(assets: &mut [MdImageAsset]) {
    assets.sort_by(|a, b| {
        let is_strip = |img: &MdImageAsset| img.width >= img.height.saturating_mul(4) && img.height < 240;
        let sa = is_strip(a);
        let sb = is_strip(b);
        sa.cmp(&sb).then_with(|| {
            let area_a = u64::from(a.width) * u64::from(a.height);
            let area_b = u64::from(b.width) * u64::from(b.height);
            area_b.cmp(&area_a)
        })
    });
}

pub fn load_pptx_slide_assets_named(
    path: &Path,
    archive_source: Option<&(PathBuf, String)>,
    image_paths: &[String],
    max_img_px: u32,
) -> Vec<(String, MdImageAsset)> {
    if image_paths.is_empty() {
        return Vec::new();
    }
    let raw_pairs = if let Some((archive_path, inner_path)) = archive_source {
        let Ok(outer_bytes) = read_archive_entry_bytes_smart(archive_path, inner_path, 48 * 1024 * 1024) else {
            return Vec::new();
        };
        read_pptx_media_entries_from_bytes(&outer_bytes, image_paths, 24 * 1024 * 1024)
    } else {
        read_pptx_media_entries(path, image_paths, 24 * 1024 * 1024)
    };

    let mut out = Vec::with_capacity(raw_pairs.len());
    for (img_name, bytes) in raw_pairs {
        let ext = img_name.rsplit('.').next().unwrap_or("");
        if let Some(bmp) = load_preview_image_from_bytes(ext, &bytes, max_img_px) {
            if let Some(ri) = preview_bmp_to_render(&bmp) {
                out.push((
                    img_name,
                    MdImageAsset {
                        image: ri,
                        width: bmp.orig_width,
                        height: bmp.orig_height,
                    },
                ));
            }
        }
    }
    out
}

pub fn load_pptx_slide_assets(
    path: &Path,
    archive_source: Option<&(PathBuf, String)>,
    image_paths: &[String],
    max_img_px: u32,
) -> Vec<MdImageAsset> {
    let mut out: Vec<MdImageAsset> = load_pptx_slide_assets_named(path, archive_source, image_paths, max_img_px)
        .into_iter()
        .map(|(_, a)| a)
        .collect();
    sort_pptx_slide_assets(&mut out);
    out
}

fn build_presentation_preview(
    pres: lumen_formats::office::PresentationPreview,
    path: &Path,
    archive_source: Option<&(PathBuf, String)>,
    max_img_px: u32,
) -> PreviewContent {
    let slides: Vec<PptSlidePreview> = pres
        .slides
        .into_iter()
        .map(|s| PptSlidePreview {
            number: s.number,
            title: s.title,
            text: s.text,
            notes: s.notes,
            image_paths: s.image_paths,
        })
        .collect();
    let active_images = slides
        .first()
        .map(|s| load_pptx_slide_assets(path, archive_source, &s.image_paths, max_img_px))
        .unwrap_or_default();
    let copy_all_text = slides
        .iter()
        .map(|s| {
            if s.text.is_empty() {
                format!("第 {} 页", s.number)
            } else {
                format!("── 第 {} 页 ──\n{}", s.number, s.text)
            }
        })
        .collect::<Vec<_>>()
        .join("\n\n");
    PreviewContent::Presentation {
        slides,
        active_slide: 0,
        active_images,
        copy_all_text,
    }
}

pub fn load_preview_sync(
    entry: &Entry,
    pdf_page: u32,
    dark: bool,
    max_img_px: u32,
    cancel: &AtomicBool,
    archive_source: Option<&(PathBuf, String)>,
) -> PreviewContent {
    if cancel.load(Ordering::Relaxed) {
        return PreviewContent::Empty;
    }

    let ext = entry.ext.to_ascii_lowercase();
    let is_md = matches!(ext.as_str(), "md" | "markdown" | "mdx");
    let is_html = matches!(ext.as_str(), "html" | "htm" | "xhtml");

    if let Some((archive_path, inner_path)) = archive_source {
        if entry.is_dir() {
            return PreviewContent::BinaryOrFallback {
                image: None,
                note: "压缩包内文件夹（双击进入浏览）".into(),
            };
        }
        let max_read = if entry.category == FileCategory::Image
            || matches!(
                ext.as_str(),
                "docx" | "docm" | "xlsx" | "xlsm" | "pptx" | "pptm" | "ppsx" | "potx" | "ppt" | "odt" | "ods" | "odp" | "epub"
            )
        {
            64 * 1024 * 1024
        } else {
            512 * 1024
        };
        let bytes = match read_archive_entry_bytes_smart(archive_path, inner_path, max_read) {
            Ok(b) => b,
            Err(e) => return PreviewContent::BinaryOrFallback {
                image: None,
                note: format!("无法从压缩包读取内容：{e}"),
            },
        };
        if cancel.load(Ordering::Relaxed) {
            return PreviewContent::Empty;
        }
        if entry.category == FileCategory::Image {
            if let Some(bmp) = load_preview_image_from_bytes(&ext, &bytes, max_img_px) {
                if let Some(ri) = preview_bmp_to_render(&bmp) {
                    return PreviewContent::Image {
                        image: ri,
                        width: bmp.orig_width,
                        height: bmp.orig_height,
                    };
                }
            }
            return PreviewContent::Error("无法解码压缩包内的图片格式".into());
        }
        if is_md {
            let tp = decode_text_smart_bytes(&bytes, 256 * 1024);
            if !tp.is_binary {
                let doc = parse_markdown(&tp.text, 500);
                return build_rich_doc_preview(
                    "Markdown",
                    doc,
                    &entry.path,
                    tp,
                    dark,
                    Some((archive_path, inner_path)),
                    None,
                    cancel,
                );
            }
        }
        if is_html {
            let rendered_page = lumen_platform::html_render::render_html_bytes_preview(
                &bytes,
                inner_path,
                max_img_px.max(1800),
                cancel,
            )
            .and_then(|bmp| preview_bmp_to_render(&bmp));
            let tp = decode_text_smart_bytes(&bytes, 384 * 1024);
            if !tp.is_binary {
                let doc = html_to_markdown_doc(&tp.text, 500);
                return build_rich_doc_preview(
                    "HTML",
                    doc,
                    &entry.path,
                    tp,
                    dark,
                    Some((archive_path, inner_path)),
                    rendered_page,
                    cancel,
                );
            }
        }
        if matches!(ext.as_str(), "pptx" | "pptm" | "ppsx" | "potx") {
            if let Some(pres) = extract_presentation_preview_from_bytes(&ext, &bytes) {
                return build_presentation_preview(pres, &entry.path, archive_source, 1400);
            }
        }
        if matches!(
            ext.as_str(),
            "docx" | "docm" | "xlsx" | "xlsm" | "pptx" | "pptm" | "ppsx" | "potx" | "ppt" | "odt" | "ods" | "odp" | "epub" | "rtf" | "csv" | "tsv"
        ) {
            if let Some(doc) = lumen_formats::office::extract_document_preview_from_bytes(&ext, &bytes) {
                let thumb = doc
                    .thumbnail_jpeg
                    .as_deref()
                    .and_then(|tb| load_preview_image_from_bytes("jpg", tb, 512))
                    .and_then(|bmp| preview_bmp_to_render(&bmp));
                if !doc.text.trim().is_empty() || thumb.is_some() {
                    return PreviewContent::Document {
                        kind_label: doc.kind_label,
                        text: doc.text,
                        image: thumb,
                    };
                }
            }
        }
        let tp = decode_text_smart_bytes(&bytes, 256 * 1024);
        if !tp.is_binary && !tp.text.is_empty() {
            let lines = highlight_code(&entry.path, &tp.text, dark, 360);
            return PreviewContent::Code {
                encoding: tp.encoding.label().to_owned(),
                truncated: tp.truncated,
                lines,
                raw_text: tp.text,
            };
        }
        return PreviewContent::BinaryOrFallback {
            image: None,
            note: "压缩包内暂不支持该二进制格式直览，可先解压后再打开".into(),
        };
    }

    if entry.is_cloud_placeholder() && is_cloud_unhydrated(&entry.path, entry.attrs, entry.size) {
        if matches!(entry.category, FileCategory::Image | FileCategory::Video) {
            let thumb = load_cloud_thumbnail_priority(&entry.path, max_img_px);
            if let Some(t) = thumb {
                if let Some(ri) = rgba_to_render_image(&t) {
                    let meta = read_media_metadata_safe(&entry.path, true);
                    if entry.category == FileCategory::Image {
                        let (w, h) = (
                            meta.map_or(t.width, |m| if m.width > 0 { m.width } else { t.width }),
                            meta.map_or(t.height, |m| if m.height > 0 { m.height } else { t.height }),
                        );
                        return PreviewContent::Image {
                            image: ri,
                            width: w,
                            height: h,
                        };
                    }
                    let m = meta.unwrap_or_default();
                    return PreviewContent::MediaThumb {
                        image: Some(ri),
                        waveform: Vec::new(),
                        width: m.width,
                        height: m.height,
                        duration_ms: m.duration_ms,
                        fps_milli: m.fps_milli,
                    };
                }
            }
            return PreviewContent::BinaryOrFallback {
                image: None,
                note: "云端占位文件（暂无可用缩略图，未下载到本地）\n双击或按 Enter 可由系统下载并打开".into(),
            };
        }
        return PreviewContent::BinaryOrFallback {
            image: None,
            note: "云端占位文件（未下载到本地），为避免触发下载已跳过内容预览".into(),
        };
    }

    if entry.is_dir() {
        return match compute_folder_size(&entry.path, cancel) {
            Some(s) => PreviewContent::Folder {
                files: s.files,
                folders: s.folders,
                bytes: s.bytes,
            },
            None => PreviewContent::Empty,
        };
    }

    let ext = entry.ext.to_ascii_lowercase();
    if is_md {
        match read_text_smart(&entry.path, 256 * 1024) {
            Ok(tp) if !tp.is_binary => {
                let doc = parse_markdown(&tp.text, 500);
                return build_rich_doc_preview("Markdown", doc, &entry.path, tp, dark, None, None, cancel);
            }
            Ok(_) => {}
            Err(e) => return PreviewContent::Error(format!("读取失败：{e}")),
        }
    }
    if is_html {
        let rendered_page = lumen_platform::html_render::render_html_file_preview(
            &entry.path,
            entry.modified_ms,
            entry.size,
            max_img_px.max(1800),
            cancel,
        )
        .and_then(|bmp| preview_bmp_to_render(&bmp));
        match read_text_smart(&entry.path, 384 * 1024) {
            Ok(tp) if !tp.is_binary => {
                let doc = html_to_markdown_doc(&tp.text, 500);
                return build_rich_doc_preview("HTML", doc, &entry.path, tp, dark, None, rendered_page, cancel);
            }
            Ok(_) => {}
            Err(e) => return PreviewContent::Error(format!("读取失败：{e}")),
        }
    }

    if ext == "pdf" || (ext == "ai" && is_pdf_header(&entry.path)) {
        return match render_pdf_page(&entry.path, pdf_page) {
            Ok(info) => PreviewContent::Pdf {
                page_index: pdf_page,
                page_count: info.page_count,
                image: info.page_rgba.and_then(|r| rgba_to_render_image(&r)),
            },
            Err(e) => PreviewContent::Error(format!("PDF 预览失败：{e}")),
        };
    }

    if matches!(ext.as_str(), "pptx" | "pptm" | "ppsx" | "potx") {
        if let Some(pres) = extract_presentation_preview(&entry.path) {
            return build_presentation_preview(pres, &entry.path, None, 1400);
        }
    }

    if matches!(
        ext.as_str(),
        "docx"
            | "docm"
            | "xlsx"
            | "xlsm"
            | "pptx"
            | "pptm"
            | "ppsx"
            | "potx"
            | "ppt"
            | "odt"
            | "ods"
            | "odp"
            | "epub"
            | "rtf"
            | "csv"
            | "tsv"
    ) {
        if let Some(doc) = lumen_formats::office::extract_document_preview(&entry.path) {
            let thumb = doc
                .thumbnail_jpeg
                .as_deref()
                .and_then(|bytes| image::load_from_memory(bytes).ok())
                .and_then(|dyn_img| {
                    let rgba = dyn_img.into_rgba8();
                    let (w, h) = rgba.dimensions();
                    rgba_to_render_image(&lumen_platform::thumbs::ThumbnailRgba {
                        width: w,
                        height: h,
                        rgba: Arc::new(rgba.into_raw()),
                    })
                });
            if !doc.text.trim().is_empty() || thumb.is_some() {
                return PreviewContent::Document {
                    kind_label: doc.kind_label,
                    text: doc.text,
                    image: thumb,
                };
            }
        }
    }

    match entry.category {
        FileCategory::Image => {
            if cancel.load(Ordering::Relaxed) {
                return PreviewContent::Empty;
            }
            if let Some(bmp) = load_preview_image(&entry.path, max_img_px) {
                if cancel.load(Ordering::Relaxed) {
                    return PreviewContent::Empty;
                }
                if let Some(ri) = bgra_to_render_image(bmp.width, bmp.height, &bmp.bgra) {
                    return PreviewContent::Image {
                        image: ri,
                        width: bmp.orig_width,
                        height: bmp.orig_height,
                    };
                }
            }
            PreviewContent::Error("无法解码该图片格式".into())
        }
        FileCategory::Video => {
            let meta = read_media_metadata(&entry.path).unwrap_or_default();
            let thumb = load_thumbnail(&entry.path, max_img_px)
                .and_then(|t| rgba_to_render_image(&t));
            PreviewContent::MediaThumb {
                image: thumb,
                waveform: Vec::new(),
                width: meta.width,
                height: meta.height,
                duration_ms: meta.duration_ms,
                fps_milli: meta.fps_milli,
            }
        }
        FileCategory::Audio => {
            let mut meta = read_media_metadata(&entry.path).unwrap_or_default();
            let waveform = match lumen_platform::media_player::extract_audio_waveform(
                &entry.path,
                84,
                cancel,
            ) {
                Some((bars, dur_ms)) => {
                    if meta.duration_ms == 0 && dur_ms > 0 {
                        meta.duration_ms = dur_ms;
                    }
                    bars
                }
                None => Vec::new(),
            };
            PreviewContent::MediaThumb {
                image: None,
                waveform,
                width: 0,
                height: 0,
                duration_ms: meta.duration_ms,
                fps_milli: 0,
            }
        }
        FileCategory::Archive => match list_archive_smart(&entry.path) {
            Ok(entries) => {
                let raw_imgs = if entries
                    .iter()
                    .any(|e| !e.is_dir && is_previewable_archive_image(&e.full_path))
                {
                    extract_archive_preview_images_smart(&entry.path, 48, 16 * 1024 * 1024)
                } else {
                    Vec::new()
                };
                let mut images = Vec::with_capacity(raw_imgs.len());
                for (img_i, (full_path, size, bytes)) in raw_imgs.into_iter().enumerate() {
                    if cancel.load(Ordering::Relaxed) {
                        break;
                    }
                    let ext = full_path.rsplit('.').next().unwrap_or("");
                    let hi_res = img_i == 0;
                    let decode_px = if hi_res { 1400 } else { 160 };
                    if let Some(bmp) = load_preview_image_from_bytes(ext, &bytes, decode_px) {
                        if let Some(ri) = preview_bmp_to_render(&bmp) {
                            images.push(ArchiveImagePreview {
                                full_path,
                                size,
                                image: ri,
                                width: bmp.orig_width,
                                height: bmp.orig_height,
                                hi_res,
                            });
                        }
                    }
                }
                PreviewContent::Archive { entries, images }
            }
            Err(e) => PreviewContent::BinaryOrFallback {
                image: None,
                note: format!("暂无法直览该压缩包：{e}"),
            },
        },
        FileCategory::Code | FileCategory::Document => {
            match read_text_smart(&entry.path, 128 * 1024) {
                Ok(tp) if !tp.is_binary => {
                    let lines = highlight_code(&entry.path, &tp.text, dark, 360);
                    PreviewContent::Code {
                        encoding: tp.encoding.label().to_owned(),
                        truncated: tp.truncated,
                        lines,
                        raw_text: tp.text,
                    }
                }
                Ok(_) => {
                    let thumb = load_thumbnail(&entry.path, max_img_px)
                        .and_then(|t| rgba_to_render_image(&t));
                    PreviewContent::BinaryOrFallback {
                        image: thumb,
                        note: "二进制或专用文档格式，可按回车用默认软件打开".into(),
                    }
                }
                Err(e) => PreviewContent::Error(format!("读取失败：{e}")),
            }
        }
        _ => {
            if let Ok(tp) = read_text_smart(&entry.path, 64 * 1024) {
                if !tp.is_binary && !tp.text.is_empty() {
                    let lines = highlight_code(&entry.path, &tp.text, dark, 120);
                    return PreviewContent::Code {
                        encoding: tp.encoding.label().to_owned(),
                        truncated: tp.truncated,
                        lines,
                        raw_text: tp.text,
                    };
                }
            }
            let thumb = load_thumbnail(&entry.path, max_img_px)
                .and_then(|t| rgba_to_render_image(&t));
            PreviewContent::BinaryOrFallback {
                image: thumb,
                note: "暂无内置内容预览，可使用默认软件打开".into(),
            }
        }
    }
}

fn preview_image_box(
    ri: Arc<RenderImage>,
    box_h: Option<gpui::Pixels>,
    pad: gpui::Pixels,
    framed_page: Option<&ThemePalette>,
    zoom_ctx: Option<(&PreviewState, &PreviewImageHooks, &ThemePalette)>,
) -> gpui::AnyElement {
    let apply_box_size = |d: gpui::Div| match box_h {
        Some(h) => d.w_full().h(h),
        None => d.w_full().flex_1().min_h_0(),
    };
    let apply_box_size_s = |d: gpui::Stateful<gpui::Div>| match box_h {
        Some(h) => d.w_full().h(h),
        None => d.w_full().flex_1().min_h_0(),
    };

    let Some((state, hooks, pal)) = zoom_ctx else {
        return apply_box_size(div())
            .p(pad)
            .rounded(scaled_px(8.0))
            .flex()
            .items_center()
            .justify_center()
            .overflow_hidden()
            .child(
                img(gpui::ImageSource::Render(ri))
                    .size_full()
                    .object_fit(ObjectFit::Contain)
                    .when_some(framed_page, |el, pal| {
                        el.rounded(scaled_px(4.0))
                            .border_1()
                            .border_color(pal.line)
                    }),
            )
            .into_any_element();
    };

    let zoom = state.img_zoom.clamp(1.0, 12.0);
    let (pan_x, pan_y) = if zoom > 1.01 { state.img_pan } else { (0.0, 0.0) };
    let bounds_cell = state.viewport_bounds.clone();
    let on_zoom = hooks.on_zoom.clone();
    let on_pan_start = hooks.on_pan_start.clone();
    let on_reset = hooks.on_reset.clone();
    let reset_id: gpui::SharedString = format!("{}-reset", hooks.box_id).into();

    apply_box_size_s(div().id(hooks.box_id))
        .relative()
        .when(zoom <= 1.01, |d| d.p(pad))
        .rounded(scaled_px(8.0))
        .overflow_hidden()
        .flex()
        .items_center()
        .justify_center()
        .when(zoom > 1.01, |d| d.cursor_grab())
        .on_scroll(move |ev, window, cx| {
            let lines_y = match ev.delta {
                ScrollDelta::Lines(p) => p.y,
                ScrollDelta::Pixels(p) => f32::from(p.y) / 28.0,
            };
            if lines_y.abs() > 0.001 {
                on_zoom(lines_y, ev.position, window, cx);
            }
            cx.stop_propagation();
        })
        .on_mouse_down(MouseButton::Left, move |ev, window, cx| {
            on_pan_start(ev.position, ev.click_count, window, cx);
            cx.stop_propagation();
        })
        .child(
            canvas(
                move |bounds, _, _| {
                    bounds_cell.set(Some(bounds));
                },
                |_, _, _, _| {},
            )
            .size_full()
            .absolute()
            .top_0()
            .left_0(),
        )
        .child(
            div()
                .relative()
                .left(scaled_px(pan_x))
                .top(scaled_px(pan_y))
                .size_full()
                .flex()
                .items_center()
                .justify_center()
                .child(
                    div()
                        .w(relative(zoom))
                        .h(relative(zoom))
                        .flex_shrink_0()
                        .flex()
                        .items_center()
                        .justify_center()
                        .child(
                            img(gpui::ImageSource::Render(ri))
                                .size_full()
                                .object_fit(ObjectFit::Contain)
                                .when_some(framed_page, |el, pal| {
                                    el.rounded(scaled_px(4.0))
                                        .border_1()
                                        .border_color(pal.line)
                                }),
                        ),
                ),
        )
        .when(zoom > 1.01, |d| {
            let pct = (zoom * 100.0).round() as u32;
            d.child(
                div()
                    .id(reset_id)
                    .absolute()
                    .top(scaled_px(8.0))
                    .right(scaled_px(8.0))
                    .px(scaled_px(8.0))
                    .py(scaled_px(4.0))
                    .rounded(scaled_px(999.0))
                    .bg(pal.elevated)
                    .border_1()
                    .border_color(pal.line_strong)
                    .text_size(scaled_px(11.0))
                    .font_weight(FW_SEMIBOLD)
                    .text_color(pal.text)
                    .cursor_pointer()
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .on_click(move |_, window, cx| on_reset(window, cx))
                    .child(format!("{pct}% · 还原")),
            )
        })
        .into_any_element()
}

fn wrap_copy_corner_box(
    copy_id: &'static str,
    raw_text: String,
    large: bool,
    pal: &ThemePalette,
    on_copied: Option<Rc<dyn Fn(&mut Window, &mut App) + 'static>>,
    inner: gpui::AnyElement,
) -> gpui::AnyElement {
    let hover = pal.wash;
    let press = pal.wash_strong;
    div()
        .relative()
        .w_full()
        .when(large, |d| d.flex().flex_col())
        .when(!large, |d| d.flex_1().min_h_0().flex().flex_col())
        .child(inner)
        .child(
            div()
                .id(copy_id)
                .absolute()
                .top(scaled_px(6.0))
                .right(scaled_px(8.0))
                .h(scaled_px(22.0))
                .px(scaled_px(8.0))
                .rounded(scaled_px(5.0))
                .bg(pal.elevated)
                .border_1()
                .border_color(pal.line_strong)
                .flex()
                .items_center()
                .justify_center()
                .whitespace_nowrap()
                .text_size(scaled_px(11.0))
                .font_weight(FW_MEDIUM)
                .text_color(pal.text_muted)
                .cursor_pointer()
                .hover(move |s| s.bg(hover).text_color(pal.text))
                .active(move |s| s.bg(press).opacity(0.85))
                .on_click(move |_, w, cx| {
                    let _ = lumen_platform::clipboard::copy_text_to_clipboard(&raw_text);
                    if let Some(ref cb) = on_copied {
                        cb(w, cx);
                    }
                })
                .child("复制"),
        )
        .into_any_element()
}

pub fn render_quicklook_header_meta(
    state: &PreviewState,
    pal: &ThemePalette,
    extra_hooks: Option<&PreviewExtraHooks>,
    on_ext_target: Option<Box<dyn Fn(&Path, &mut Window, &mut App) + 'static>>,
) -> Option<gpui::AnyElement> {
    let entry = state.target.as_ref()?;
    let subtle = |txt: String| {
        div()
            .whitespace_nowrap()
            .text_size(scaled_px(11.5))
            .text_color(pal.text_subtle)
            .child(txt)
            .into_any_element()
    };
    match &state.content {
        PreviewContent::Image { width, height, .. } => {
            let p_clone = entry.path.clone();
            let lbl = if *width > 0 && *height > 0 {
                format!("图片 · {width}×{height}")
            } else {
                "图片".to_owned()
            };
            Some(
                div()
                    .flex()
                    .items_center()
                    .gap(scaled_px(6.0))
                    .child(subtle(lbl))
                    .when_some(on_ext_target, |d, cb| {
                        d.child(
                            lumen_ui::icon_btn("ql-open-img", "默认打开", false, false, pal)
                                .on_click(move |_, w, cx| cb(&p_clone, w, cx)),
                        )
                    })
                    .into_any_element(),
            )
        }
        PreviewContent::MediaThumb {
            width,
            height,
            duration_ms,
            ..
        } => {
            let is_video = entry.category == FileCategory::Video;
            let dur = state.media.duration_ms.max(*duration_ms);
            let txt = if is_video && *width > 0 && *height > 0 && dur > 0 {
                format!("视频 · {width}×{height} · {}", format_duration_ms(dur))
            } else if is_video {
                "视频".to_owned()
            } else if dur > 0 {
                format!("音频 · {}", format_duration_ms(dur))
            } else {
                "音频".to_owned()
            };
            Some(subtle(txt))
        }
        PreviewContent::Pdf {
            page_index,
            page_count,
            ..
        } => Some(subtle(format!(
            "PDF · {}/{} 页",
            page_index + 1,
            (*page_count).max(1)
        ))),
        PreviewContent::Markdown {
            doc_label,
            images,
            rendered_page,
            lines,
            encoding,
            truncated,
            ..
        } => {
            let show_source = state.md_show_source;
            let meta_lbl = if rendered_page.is_some() && !show_source {
                format!("{doc_label} · 网页渲染")
            } else if !images.is_empty() && !show_source {
                format!(
                    "{doc_label} · {}图{}",
                    images.len(),
                    if *truncated { " · 截断" } else { "" }
                )
            } else if *truncated {
                format!("{doc_label} · {encoding}")
            } else {
                format!("{doc_label} · {}行", lines.len())
            };
            let on_toggle_src = extra_hooks.and_then(|h| h.on_toggle_md_source.clone());
            let p_clone = entry.path.clone();
            Some(
                div()
                    .flex()
                    .items_center()
                    .gap(scaled_px(6.0))
                    .child(subtle(meta_lbl))
                    .when_some(on_toggle_src, |d, cb| {
                        d.child(
                            lumen_ui::icon_btn(
                                "ql-md-mode",
                                if show_source {
                                    if *doc_label == "HTML" { "网页" } else { "渲染" }
                                } else {
                                    "源码"
                                },
                                show_source,
                                false,
                                pal,
                            )
                            .on_click(move |_, w, cx| cb(w, cx)),
                        )
                    })
                    .when_some(on_ext_target, |d, cb| {
                        d.child(
                            lumen_ui::icon_btn("ql-open-md", "外部", false, false, pal)
                                .on_click(move |_, w, cx| cb(&p_clone, w, cx)),
                        )
                    })
                    .into_any_element(),
            )
        }
        PreviewContent::Presentation {
            slides,
            active_slide,
            ..
        } => {
            let total = slides.len().max(1);
            let cur = (*active_slide).min(total - 1) + 1;
            let p_clone = entry.path.clone();
            Some(
                div()
                    .flex()
                    .items_center()
                    .gap(scaled_px(6.0))
                    .child(subtle(format!("PPT · {cur}/{total} 页")))
                    .when_some(on_ext_target, |d, cb| {
                        d.child(
                            lumen_ui::icon_btn("ql-open-ppt", "外部", false, false, pal)
                                .on_click(move |_, w, cx| cb(&p_clone, w, cx)),
                        )
                    })
                    .into_any_element(),
            )
        }
        PreviewContent::Document { kind_label, .. } => {
            let p_clone = entry.path.clone();
            Some(
                div()
                    .flex()
                    .items_center()
                    .gap(scaled_px(6.0))
                    .child(subtle(kind_label.clone()))
                    .when_some(on_ext_target, |d, cb| {
                        d.child(
                            lumen_ui::icon_btn("ql-open-doc", "外部", false, false, pal)
                                .on_click(move |_, w, cx| cb(&p_clone, w, cx)),
                        )
                    })
                    .into_any_element(),
            )
        }
        PreviewContent::Code {
            encoding,
            truncated,
            lines,
            ..
        } => Some(subtle(if *truncated {
            format!("代码 · {encoding} · 前段")
        } else {
            format!("代码 · {encoding} · {}行", lines.len())
        })),
        PreviewContent::Archive { entries, .. } => {
            let file_cnt = entries.iter().filter(|e| !e.is_dir).count();
            Some(subtle(format!("压缩包 · {file_cnt} 文件")))
        }
        PreviewContent::Folder { files, folders, .. } => {
            Some(subtle(format!("文件夹 · {folders}目录 {files}文件")))
        }
        PreviewContent::MultiSelection { .. } => Some(subtle("多选".into())),
        PreviewContent::BinaryOrFallback { .. } => {
            let ext = entry.ext.to_ascii_lowercase();
            let is_shortcut = matches!(ext.as_str(), "lnk" | "url");
            let tag = if is_shortcut {
                "快捷方式"
            } else {
                entry.category.label_zh()
            };
            let p_clone = entry.path.clone();
            Some(
                div()
                    .flex()
                    .items_center()
                    .gap(scaled_px(6.0))
                    .child(subtle(tag.to_owned()))
                    .when_some(on_ext_target, |d, cb| {
                        d.child(
                            lumen_ui::icon_btn("ql-open-bin", "默认打开", false, false, pal)
                                .on_click(move |_, w, cx| cb(&p_clone, w, cx)),
                        )
                    })
                    .into_any_element(),
            )
        }
        _ => None,
    }
}

pub fn render_preview_body(
    state: &PreviewState,
    pal: &ThemePalette,
    large: bool,
    max_media_h: Option<f32>,
    img_hooks: Option<&PreviewImageHooks>,
    media_hooks: Option<&PreviewMediaHooks>,
    extra_hooks: Option<&PreviewExtraHooks>,
    on_pdf_prev: Option<Box<dyn Fn(&mut Window, &mut App) + 'static>>,
    on_pdf_next: Option<Box<dyn Fn(&mut Window, &mut App) + 'static>>,
    on_open_external: Option<Box<dyn Fn(&Path, &mut Window, &mut App) + 'static>>,
) -> gpui::AnyElement {
    let open_ext_rc: Option<Rc<dyn Fn(&Path, &mut Window, &mut App) + 'static>> =
        on_open_external.map(Rc::from);

    if let PreviewContent::MultiSelection {
        title,
        folder_count,
        file_count,
        total_file_bytes,
        latest_modified_ms,
        items,
    } = &state.content
    {
        let mut parts = Vec::new();
        if *folder_count > 0 {
            parts.push(format!("{folder_count} 个文件夹"));
        }
        if *file_count > 0 {
            parts.push(format!("{file_count} 个文件"));
        }
        let summary_line = if *total_file_bytes > 0 {
            format!("{} · 共 {}", parts.join(" · "), format_size(*total_file_bytes))
        } else {
            parts.join(" · ")
        };
        let list_box = div()
            .id("multi-sel-scroll")
            .w_full()
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .p(scaled_px(10.0))
            .rounded(scaled_px(8.0))
            .bg(pal.input_bg)
            .border_1()
            .border_color(pal.line)
            .flex()
            .flex_col()
            .gap(scaled_px(5.0))
            .child(
                div()
                    .pb(scaled_px(4.0))
                    .border_b_1()
                    .border_color(pal.line)
                    .text_size(scaled_px(12.0))
                    .font_weight(FW_SEMIBOLD)
                    .text_color(pal.text_muted)
                    .child(summary_line),
            )
            .children(items.iter().take(40).map(|(nm, is_dir)| {
                div()
                    .flex()
                    .items_center()
                    .gap(scaled_px(6.0))
                    .text_size(scaled_px(12.0))
                    .child(
                        lumen_ui::ui_icon(
                            if *is_dir {
                                lumen_ui::UiIcon::Folder
                            } else {
                                lumen_ui::UiIcon::Eye
                            },
                            13.0,
                            if *is_dir { pal.accent } else { pal.text_subtle },
                        ),
                    )
                    .child(div().min_w_0().flex_1().truncate().text_color(pal.text).child(nm.clone()))
            }))
            .into_any_element();

        let mut rows: Vec<(&'static str, String)> = Vec::new();
        if *total_file_bytes > 0 {
            rows.push(("总大小", format_size(*total_file_bytes)));
        }
        if *latest_modified_ms > 0 {
            rows.push(("最新修改", format_timestamp_full_ms(*latest_modified_ms)));
        }

        return div()
            .size_full()
            .flex()
            .flex_col()
            .gap(scaled_px(10.0))
            .child(
                div()
                    .flex_shrink_0()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(scaled_px(8.0))
                    .child(
                        div()
                            .min_w_0()
                            .flex_1()
                            .flex()
                            .items_center()
                            .gap(scaled_px(7.0))
                            .child(lumen_ui::ui_icon(
                                if *file_count == 0 {
                                    lumen_ui::UiIcon::Folder
                                } else {
                                    lumen_ui::UiIcon::Eye
                                },
                                16.0,
                                pal.accent,
                            ))
                            .child(
                                div()
                                    .min_w_0()
                                    .flex_1()
                                    .text_size(scaled_px(14.0))
                                    .font_weight(FW_SEMIBOLD)
                                    .text_color(pal.text)
                                    .truncate()
                                    .child(title.clone()),
                            ),
                    )
                    .child(
                        div()
                            .flex_shrink_0()
                            .whitespace_nowrap()
                            .text_size(scaled_px(11.0))
                            .text_color(pal.text_subtle)
                            .child("多选"),
                    ),
            )
            .child(list_box)
            .when(!rows.is_empty(), |d| {
                d.child(lumen_ui::hairline_h(pal)).child(
                    div()
                        .flex_shrink_0()
                        .flex()
                        .flex_col()
                        .gap(scaled_px(3.0))
                        .children(rows.into_iter().map(|(k, v)| {
                            div()
                                .flex()
                                .items_start()
                                .justify_between()
                                .gap(scaled_px(10.0))
                                .text_size(scaled_px(12.0))
                                .child(
                                    div()
                                        .w(scaled_px(64.0))
                                        .flex_shrink_0()
                                        .text_color(pal.text_subtle)
                                        .child(k),
                                )
                                .child(
                                    div()
                                        .min_w_0()
                                        .flex_1()
                                        .font_features(lumen_ui::ui_font_features())
                                        .text_color(pal.text_muted)
                                        .child(v),
                                )
                        })),
                )
            })
            .into_any_element();
    }

    let Some(ref entry) = state.target else {
        return lumen_ui::empty_state_svg(
            lumen_ui::UiIcon::Eye,
            "未选择项目",
            "选中文件预览 · 空格全屏",
            None,
            pal,
        )
        .into_any_element();
    };

    let media_h_val = max_media_h.unwrap_or(if large { 580.0 } else { 320.0 });
    let media_max_h = scaled_px(media_h_val);
    let on_copied = extra_hooks.and_then(|h| h.on_copied.clone());
    let mut header_right: Option<gpui::AnyElement> = None;
    let subtle_tag = |txt: String, pal: &ThemePalette| -> gpui::AnyElement {
        div()
            .whitespace_nowrap()
            .text_size(scaled_px(11.0))
            .text_color(pal.text_subtle)
            .child(txt)
            .into_any_element()
    };

    let content_block = match &state.content {
        PreviewContent::Empty | PreviewContent::MultiSelection { .. } => div().into_any_element(),
        PreviewContent::Loading(name) => div()
            .p(scaled_px(16.0))
            .text_size(scaled_px(13.0))
            .text_color(pal.text_muted)
            .child(format!("正在加载预览：{name}…"))
            .into_any_element(),
        PreviewContent::Error(msg) => div()
            .p(scaled_px(12.0))
            .rounded(scaled_px(8.0))
            .bg(pal.danger_soft)
            .text_size(scaled_px(12.0))
            .text_color(pal.danger)
            .child(msg.clone())
            .into_any_element(),
        PreviewContent::Image { image, .. } => {
            let p_clone = entry.path.clone();
            let ext_btn = open_ext_rc.as_ref().map(|cb| {
                let cb = Rc::clone(cb);
                lumen_ui::icon_btn("pv-open-img", "默认打开", false, false, pal)
                    .on_click(move |_, w, cx| cb(&p_clone, w, cx))
            });
            header_right = Some(
                div()
                    .flex()
                    .items_center()
                    .gap(scaled_px(4.0))
                    .child(subtle_tag("图片".to_owned(), pal))
                    .when_some(ext_btn, |d, b| d.child(b))
                    .into_any_element(),
            );
            preview_image_box(
                image.clone(),
                None,
                if large { scaled_px(0.0) } else { scaled_px(2.0) },
                None,
                img_hooks.map(|h| (state, h, pal)),
            )
        }
        PreviewContent::MediaThumb {
            image,
            waveform,
            duration_ms,
            ..
        } => {
            let is_video = entry.category == FileCategory::Video;
            header_right = Some(subtle_tag(
                if is_video { "视频" } else { "音频" }.to_owned(),
                pal,
            ));
            let live_frame = if is_video {
                state.media.frame.clone().or_else(|| image.clone())
            } else {
                None
            };
            let total_ms = state.media.duration_ms.max(*duration_ms);
            let pos_ms = state.media.position_ms.min(total_ms.max(state.media.position_ms));
            let frac = if total_ms > 0 {
                (pos_ms as f32 / total_ms as f32).clamp(0.0, 1.0)
            } else {
                0.0
            };

            let visual_el = if is_video {
                if let Some(ri) = live_frame {
                    preview_image_box(
                        ri,
                        None,
                        scaled_px(2.0),
                        None,
                        None,
                    )
                } else {
                    div()
                        .w_full()
                        .flex_1()
                        .min_h(scaled_px(100.0))
                        .rounded(scaled_px(8.0))
                        .bg(pal.input_bg)
                        .border_1()
                        .border_color(pal.line)
                        .flex()
                        .flex_col()
                        .items_center()
                        .justify_center()
                        .gap(scaled_px(6.0))
                        .child(
                            div()
                                .text_size(scaled_px(32.0))
                                .text_color(pal.category_color(entry.category))
                                .child(pal.category_glyph(entry.category)),
                        )
                        .child(
                            div()
                                .text_size(scaled_px(12.0))
                                .text_color(pal.text_muted)
                                .child(if state.media.ready {
                                    "正在播放音频轨道"
                                } else {
                                    "正在准备视频画面…"
                                }),
                        )
                        .into_any_element()
                }
            } else {
                // Interactive scrubbable audio waveform card (click or drag anywhere to seek)
                let wave_bars: Vec<f32> = if waveform.is_empty() {
                    (0..64)
                        .map(|i| {
                            let t = i as f32 * 0.35;
                            0.18 + 0.14 * t.sin().abs()
                        })
                        .collect()
                } else {
                    waveform.clone()
                };
                let bar_count = wave_bars.len().max(1);
                let wave_h = if large { 188.0 } else { 126.0 };
                let bounds_cell = state.media.wave_bounds.clone();
                let bounds_click = state.media.wave_bounds.clone();
                let on_scrub = media_hooks.map(|mh| mh.on_scrub_start.clone());
                let played_bars = ((frac * bar_count as f32).round() as usize).min(bar_count);

                div()
                    .id("media-waveform-scrub")
                    .relative()
                    .w_full()
                    .h(scaled_px(wave_h))
                    .flex_shrink_0()
                    .px(scaled_px(14.0))
                    .py(scaled_px(16.0))
                    .rounded(scaled_px(10.0))
                    .bg(pal.input_bg)
                    .border_1()
                    .border_color(pal.line)
                    .cursor_pointer()
                    .when_some(on_scrub, |d, cb| {
                        d.on_mouse_down(MouseButton::Left, move |ev, window, cx| {
                            cx.stop_propagation();
                            if let Some(b) = bounds_click.get() {
                                let w = f32::from(b.size.width).max(1.0);
                                let ratio = ((f32::from(ev.position.x) - f32::from(b.origin.x)) / w)
                                    .clamp(0.0, 1.0);
                                cb(MediaScrubSource::Waveform, ratio, window, cx);
                            }
                        })
                    })
                    .child(
                        canvas(
                            move |bounds, _w, _cx| {
                                bounds_cell.set(Some(bounds));
                            },
                            |_, _, _, _| {},
                        )
                        .size_full()
                        .absolute()
                        .top_0()
                        .left_0(),
                    )
                    .child(
                        div()
                            .size_full()
                            .flex()
                            .items_center()
                            .gap(scaled_px(2.0))
                            .children(wave_bars.into_iter().enumerate().map(|(bi, amp)| {
                                let h_ratio = amp.clamp(0.08, 1.0);
                                let active = bi < played_bars || (total_ms > 0 && bi == played_bars && frac > 0.0);
                                div()
                                    .flex_1()
                                    .min_w(scaled_px(1.5))
                                    .h(relative(h_ratio))
                                    .rounded(scaled_px(999.0))
                                    .bg(if active { pal.accent } else { pal.line_strong })
                            })),
                    )
                    .into_any_element()
            };

            let pos_str = if pos_ms == 0 {
                "00:00".to_owned()
            } else {
                format_duration_ms(pos_ms)
            };
            let time_text = if total_ms > 0 {
                format!("{pos_str} / {}", format_duration_ms(total_ms))
            } else if state.media.playing {
                format!("{pos_str} · 播放中")
            } else if state.media.error.is_some() {
                "播放失败".to_owned()
            } else if state.media.ready {
                "准备就绪".to_owned()
            } else {
                "正在加载…".to_owned()
            };

            let p_clone = entry.path.clone();
            let controls_el = media_hooks.map(|mh| {
                let on_toggle = mh.on_toggle_play.clone();
                let on_scrub = mh.on_scrub_start.clone();
                let on_mute = mh.on_toggle_mute.clone();
                let ext_cb = open_ext_rc.clone();
                let bounds_cell = state.media.seek_bounds.clone();
                let bounds_click = state.media.seek_bounds.clone();
                let play_label = if state.media.playing { "暂停" } else { "播放" };
                let mute_label = if state.media.muted { "静音" } else { "声音" };

                div()
                    .w_full()
                    .p(scaled_px(10.0))
                    .rounded(scaled_px(8.0))
                    .bg(pal.input_bg)
                    .border_1()
                    .border_color(pal.line)
                    .flex()
                    .flex_col()
                    .gap(scaled_px(8.0))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_between()
                            .gap(scaled_px(6.0))
                            .child(
                                lumen_ui::action_button(
                                    "media-toggle-play",
                                    play_label,
                                    if state.media.playing {
                                        lumen_ui::ButtonTone::Secondary
                                    } else {
                                        lumen_ui::ButtonTone::Primary
                                    },
                                    false,
                                    pal,
                                )
                                .on_click(move |_, w, cx| on_toggle(w, cx)),
                            )
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .text_size(scaled_px(11.5))
                                    .font_weight(FW_MEDIUM)
                                    .text_color(pal.text_muted)
                                    .truncate()
                                    .child(time_text),
                            )
                            .child(
                                div()
                                    .flex_shrink_0()
                                    .flex()
                                    .items_center()
                                    .gap(scaled_px(6.0))
                                    .child(
                                        lumen_ui::action_button(
                                            "media-toggle-mute",
                                            mute_label,
                                            lumen_ui::ButtonTone::Secondary,
                                            false,
                                            pal,
                                        )
                                        .on_click(move |_, w, cx| on_mute(w, cx)),
                                    )
                                    .when_some(ext_cb, |d, cb| {
                                        let p_btn = p_clone.clone();
                                        d.child(
                                            lumen_ui::action_button(
                                                "preview-play-ext",
                                                "默认打开",
                                                lumen_ui::ButtonTone::Secondary,
                                                false,
                                                pal,
                                            )
                                            .on_click(move |_, w, cx| cb(&p_btn, w, cx)),
                                        )
                                    }),
                            ),
                    )
                    .child(
                        div()
                            .id("media-seek-bar")
                            .relative()
                            .w_full()
                            .h(scaled_px(16.0))
                            .flex()
                            .items_center()
                            .cursor_pointer()
                            .on_mouse_down(MouseButton::Left, move |ev, window, cx| {
                                cx.stop_propagation();
                                if let Some(b) = bounds_click.get() {
                                    let w = f32::from(b.size.width).max(1.0);
                                    let ratio = ((f32::from(ev.position.x) - f32::from(b.origin.x)) / w)
                                        .clamp(0.0, 1.0);
                                    on_scrub(MediaScrubSource::Bar, ratio, window, cx);
                                }
                            })
                            .child(
                                canvas(
                                    move |bounds, _w, _cx| {
                                        bounds_cell.set(Some(bounds));
                                    },
                                    |_, _, _, _| {},
                                )
                                .size_full()
                                .absolute()
                                .top_0()
                                .left_0(),
                            )
                            .child(
                                div()
                                    .w_full()
                                    .h(scaled_px(5.0))
                                    .rounded(scaled_px(999.0))
                                    .bg(pal.line_strong)
                                    .overflow_hidden()
                                    .child(
                                        div()
                                            .h_full()
                                            .w(relative(frac))
                                            .rounded(scaled_px(999.0))
                                            .bg(pal.accent),
                                    ),
                            ),
                    )
                    .when_some(state.media.error.clone(), |d, err| {
                        d.child(
                            div()
                                .text_size(scaled_px(11.0))
                                .text_color(pal.danger)
                                .child(err),
                        )
                    })
            });

            div()
                .w_full()
                .flex_1()
                .min_h_0()
                .flex()
                .flex_col()
                .gap(scaled_px(8.0))
                .child(visual_el)
                .when_some(controls_el, |d, c| d.child(div().flex_shrink_0().child(c)))
                .into_any_element()
        }
        PreviewContent::Pdf {
            page_index,
            page_count,
            image,
        } => {
            let p_clone = entry.path.clone();
            let has_prev = *page_index > 0;
            let has_next = page_index + 1 < *page_count;
            let pdf_nav = div()
                .flex()
                .items_center()
                .gap(scaled_px(4.0))
                .child(subtle_tag(
                    format!("PDF · {}/{}", page_index + 1, (*page_count).max(1)),
                    pal,
                ))
                .when_some(on_pdf_prev, |d, cb| {
                    let mut b = lumen_ui::icon_svg_btn(
                        "pdf-prev",
                        lumen_ui::UiIcon::ChevronLeft,
                        12.0,
                        false,
                        !has_prev,
                        pal,
                    );
                    if has_prev {
                        b = b.on_click(move |_, w, cx| cb(w, cx));
                    }
                    d.child(b)
                })
                .when_some(on_pdf_next, |d, cb| {
                    let mut b = lumen_ui::icon_svg_btn(
                        "pdf-next",
                        lumen_ui::UiIcon::ChevronRight,
                        12.0,
                        false,
                        !has_next,
                        pal,
                    );
                    if has_next {
                        b = b.on_click(move |_, w, cx| cb(w, cx));
                    }
                    d.child(b)
                })
                .when_some(open_ext_rc.clone(), |d, cb| {
                    d.child(
                        lumen_ui::icon_btn("pdf-open-ext", "外部", false, false, pal)
                            .on_click(move |_, w, cx| cb(&p_clone, w, cx)),
                    )
                });
            if !large {
                header_right = Some(pdf_nav.into_any_element());
                div()
                    .w_full()
                    .flex_1()
                    .min_h_0()
                    .flex()
                    .flex_col()
                    .when_some(image.clone(), |d, ri| {
                        d.child(preview_image_box(
                            ri,
                            None,
                            scaled_px(2.0),
                            Some(pal),
                            img_hooks.map(|h| (state, h, pal)),
                        ))
                    })
                    .into_any_element()
            } else {
                div()
                    .w_full()
                    .flex_1()
                    .min_h_0()
                    .flex()
                    .flex_col()
                    .gap(scaled_px(8.0))
                    .when_some(image.clone(), |d, ri| {
                        d.child(preview_image_box(
                            ri,
                            None,
                            scaled_px(2.0),
                            Some(pal),
                            img_hooks.map(|h| (state, h, pal)),
                        ))
                    })
                    .child(
                        div()
                            .flex()
                            .flex_shrink_0()
                            .items_center()
                            .justify_end()
                            .child(pdf_nav),
                    )
                    .into_any_element()
            }
        }
        PreviewContent::Document {
            kind_label,
            text,
            image,
        } => {
            let txt_for_copy = text.clone();
            let p_clone = entry.path.clone();
            let has_text = !text.trim().is_empty();
            let max_lines = if large { 420 } else { 140 };
            let doc_lines: Vec<String> = text.lines().take(max_lines).map(|s| s.to_owned()).collect();
            let ext_btn = open_ext_rc.as_ref().map(|cb| {
                let cb = Rc::clone(cb);
                lumen_ui::icon_btn("pv-open-doc", "外部", false, false, pal)
                    .on_click(move |_, w, cx| cb(&p_clone, w, cx))
            });
            header_right = Some(
                div()
                    .flex()
                    .items_center()
                    .gap(scaled_px(6.0))
                    .child(subtle_tag(kind_label.clone(), pal))
                    .when_some(ext_btn, |d, b| d.child(b))
                    .into_any_element(),
            );
            let inner_doc = has_text.then(|| {
                let scroll_box = div()
                    .id("doc-preview-scroll")
                    .w_full()
                    .when(large, |d| d.max_h(media_max_h))
                    .when(!large, |d| d.flex_1().min_h_0())
                    .overflow_y_scroll()
                    .p(scaled_px(10.0))
                    .rounded(scaled_px(8.0))
                    .bg(pal.input_bg)
                    .border_1()
                    .border_color(pal.line)
                    .text_size(scaled_px(12.5))
                    .line_height(scaled_px(19.0))
                    .text_color(pal.text)
                    .flex()
                    .flex_col()
                    .gap(scaled_px(4.0))
                    .children(doc_lines.into_iter().enumerate().map(|(li, ln)| {
                        div()
                            .w_full()
                            .when(li == 0, |d| d.pr(scaled_px(54.0)))
                            .child(if ln.trim().is_empty() {
                                " ".to_owned()
                            } else {
                                ln
                            })
                    }))
                    .into_any_element();
                wrap_copy_corner_box(
                    "pv-copy-doc",
                    txt_for_copy,
                    large,
                    pal,
                    on_copied.clone(),
                    scroll_box,
                )
            });

            div()
                .w_full()
                .when(!large, |d| d.flex_1().min_h_0())
                .flex()
                .flex_col()
                .gap(scaled_px(8.0))
                .when_some(image.clone(), |d, ri| {
                    let h_img = if has_text {
                        if large { 180.0 } else { 100.0 }
                    } else {
                        media_h_val.clamp(180.0, 520.0)
                    };
                    d.child(preview_image_box(
                        ri,
                        Some(scaled_px(h_img)),
                        scaled_px(4.0),
                        Some(pal),
                        None,
                    ))
                })
                .when_some(inner_doc, |d, box_el| d.child(box_el))
                .into_any_element()
        }
        PreviewContent::Markdown {
            doc_label,
            doc,
            images,
            rendered_page,
            raw_text,
            lines,
            encoding,
            truncated,
        } => {
            let txt_for_copy = raw_text.clone();
            let p_clone = entry.path.clone();
            let show_source = state.md_show_source;
            let on_toggle_src = extra_hooks.and_then(|h| h.on_toggle_md_source.clone());

            let meta_lbl = if rendered_page.is_some() && !show_source {
                format!("{doc_label} · 网页渲染")
            } else if !images.is_empty() && !show_source {
                format!(
                    "{doc_label} · {}图{}",
                    images.len(),
                    if *truncated { " · 截断" } else { "" }
                )
            } else if *truncated {
                format!("{doc_label} · {encoding}")
            } else {
                format!("{doc_label} · {}行", lines.len())
            };

            let action_controls = div()
                .flex()
                .items_center()
                .gap(scaled_px(4.0))
                .child(subtle_tag(meta_lbl, pal))
                .when_some(on_toggle_src, |d, cb| {
                    d.child(
                        lumen_ui::icon_btn(
                            "pv-md-mode",
                            if show_source {
                                if *doc_label == "HTML" { "网页" } else { "渲染" }
                            } else {
                                "源码"
                            },
                            show_source,
                            false,
                            pal,
                        )
                        .on_click(move |_, w, cx| cb(w, cx)),
                    )
                })
                .when_some(open_ext_rc.clone(), |d, cb| {
                    d.child(
                        lumen_ui::icon_btn("pv-open-md", "外部", false, false, pal)
                            .on_click(move |_, w, cx| cb(&p_clone, w, cx)),
                    )
                });

            let out_el = if !show_source {
                if let Some(page_ri) = rendered_page {
                    let zoom_ctx = img_hooks.map(|h| (state, h, pal));
                    preview_image_box(
                        page_ri.clone(),
                        if large { Some(media_max_h) } else { None },
                        scaled_px(4.0),
                        Some(pal),
                        zoom_ctx,
                    )
                } else {
                    let body_el = render_markdown_doc_box(doc, images, large, media_max_h, pal);
                    wrap_copy_corner_box(
                        "pv-copy-md",
                        txt_for_copy,
                        large,
                        pal,
                        on_copied.clone(),
                        body_el,
                    )
                }
            } else {
                let body_el =
                    render_code_lines_box(lines, *truncated, encoding, large, media_max_h, pal, false);
                wrap_copy_corner_box(
                    "pv-copy-md",
                    txt_for_copy,
                    large,
                    pal,
                    on_copied.clone(),
                    body_el,
                )
            };

            if large {
                out_el
            } else {
                header_right = Some(action_controls.into_any_element());
                out_el
            }
        }
        PreviewContent::Presentation {
            slides,
            active_slide,
            active_images,
            copy_all_text,
        } => {
            if slides.is_empty() {
                return div()
                    .p(scaled_px(16.0))
                    .text_size(scaled_px(13.0))
                    .text_color(pal.text_muted)
                    .child("（空演示文稿）")
                    .into_any_element();
            }
            let total = slides.len();
            let sel = (*active_slide).min(total - 1);
            let slide = &slides[sel];
            let on_sel_slide = extra_hooks.and_then(|h| h.on_select_ppt_slide.clone());
            let on_sel_img = extra_hooks.and_then(|h| h.on_select_ppt_img.clone());
            let p_clone = entry.path.clone();

            let copy_text = if !slide.text.trim().is_empty() {
                if slide.notes.trim().is_empty() {
                    slide.text.clone()
                } else {
                    format!("{}\n\n[演讲者备注]\n{}", slide.text, slide.notes)
                }
            } else {
                copy_all_text.clone()
            };

            let render_slide_images = |imgs: &[MdImageAsset], max_img_h: f32| -> Option<gpui::AnyElement> {
                if imgs.is_empty() {
                    return None;
                }
                let focus_idx = state.ppt_img_idx.min(imgs.len() - 1);
                let hero = &imgs[focus_idx];
                let mut el = div()
                    .w_full()
                    .flex_shrink_0()
                    .flex()
                    .flex_col()
                    .gap(scaled_px(6.0))
                    .child(preview_image_box(
                        hero.image.clone(),
                        Some(scaled_px(max_img_h)),
                        scaled_px(4.0),
                        Some(pal),
                        None,
                    ));
                if imgs.len() > 1 {
                    el = el.child(
                        div()
                            .id("ppt-extra-imgs")
                            .w_full()
                            .overflow_x_scroll()
                            .flex()
                            .items_center()
                            .gap(scaled_px(6.0))
                            .children(imgs.iter().enumerate().map(|(ii, asset)| {
                                let is_sel = ii == focus_idx;
                                let cb = on_sel_img.clone();
                                div()
                                    .id(("ppt-sub-img", ii))
                                    .h(scaled_px(if large { 68.0 } else { 48.0 }))
                                    .w(scaled_px(if large { 104.0 } else { 72.0 }))
                                    .flex_shrink_0()
                                    .p(scaled_px(2.0))
                                    .rounded(scaled_px(6.0))
                                    .bg(if is_sel { pal.selection } else { pal.surface })
                                    .border_1()
                                    .border_color(if is_sel { pal.accent } else { pal.line })
                                    .cursor_pointer()
                                    .hover(|s| s.border_color(pal.accent))
                                    .when_some(cb, |d, cb| {
                                        d.on_click(move |_, w, cx| cb(ii, w, cx))
                                    })
                                    .child(
                                        img(gpui::ImageSource::Render(asset.image.clone()))
                                            .size_full()
                                            .object_fit(ObjectFit::Contain)
                                            .rounded(scaled_px(4.0)),
                                    )
                            })),
                    );
                }
                Some(el.into_any_element())
            };

            let text_card = || -> gpui::AnyElement {
                let mut lines: Vec<String> = if slide.text.trim().is_empty() {
                    vec![if active_images.is_empty() {
                        "（本页暂无可提取的文字或图片）".to_owned()
                    } else {
                        "（本页为纯图像幻灯片）".to_owned()
                    }]
                } else {
                    slide.text.lines().map(|s| s.to_owned()).collect()
                };
                if !slide.notes.trim().is_empty() {
                    lines.push(String::new());
                    lines.push("── 演讲者备注 ──".to_owned());
                    lines.extend(slide.notes.lines().map(|s| s.to_owned()));
                }
                let scroll_box = div()
                    .id("ppt-slide-text-scroll")
                    .w_full()
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .p(scaled_px(if large { 12.0 } else { 10.0 }))
                    .rounded(scaled_px(8.0))
                    .bg(pal.input_bg)
                    .border_1()
                    .border_color(pal.line)
                    .text_size(scaled_px(if large { 13.0 } else { 12.5 }))
                    .line_height(scaled_px(20.0))
                    .text_color(pal.text)
                    .flex()
                    .flex_col()
                    .gap(scaled_px(4.0))
                    .children(lines.into_iter().enumerate().map(|(li, ln)| {
                        div()
                            .w_full()
                            .when(li == 0, |d| d.pr(scaled_px(54.0)))
                            .when(li == 0, |d| d.font_weight(FW_SEMIBOLD))
                            .child(if ln.trim().is_empty() {
                                " ".to_owned()
                            } else {
                                ln
                            })
                    }))
                    .into_any_element();
                wrap_copy_corner_box(
                    "pv-copy-ppt",
                    copy_text,
                    false,
                    pal,
                    on_copied.clone(),
                    scroll_box,
                )
            };

            if large {
                let hero_h = if slide.text.trim().is_empty() && slide.notes.trim().is_empty() {
                    (media_h_val - 40.0).clamp(260.0, 560.0)
                } else {
                    (media_h_val * 0.50).clamp(200.0, 340.0)
                };
                let imgs_el = render_slide_images(active_images, hero_h);
                let show_text_box = !slide.text.trim().is_empty() || !slide.notes.trim().is_empty() || active_images.is_empty();

                let left_rail = div()
                    .id("ppt-slide-rail")
                    .w(scaled_px(192.0))
                    .h_full()
                    .flex_shrink_0()
                    .overflow_y_scroll()
                    .pr(scaled_px(6.0))
                    .border_r_1()
                    .border_color(pal.line)
                    .flex()
                    .flex_col()
                    .gap(scaled_px(4.0))
                    .children(slides.iter().enumerate().map(|(si, sl)| {
                        let is_cur = si == sel;
                        let cb = on_sel_slide.clone();
                        let img_cnt = sl.image_paths.len();
                        let item_bg = if is_cur { pal.selection } else { pal.input_bg };
                        let item_bd = if is_cur { pal.accent } else { pal.line };
                        div()
                            .id(("ppt-nav-item", si))
                            .w_full()
                            .px(scaled_px(8.0))
                            .py(scaled_px(6.0))
                            .rounded(scaled_px(7.0))
                            .bg(item_bg)
                            .border_1()
                            .border_color(item_bd)
                            .cursor_pointer()
                            .hover(|s| s.border_color(pal.accent))
                            .when_some(cb, |d, cb| d.on_click(move |_, w, cx| cb(si, w, cx)))
                            .flex()
                            .flex_col()
                            .gap(scaled_px(2.0))
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .justify_between()
                                    .gap(scaled_px(4.0))
                                    .child(
                                        div()
                                            .text_size(scaled_px(11.0))
                                            .font_weight(FW_SEMIBOLD)
                                            .text_color(if is_cur { pal.accent } else { pal.text_subtle })
                                            .child(format!("第 {} 页", sl.number)),
                                    )
                                    .when(img_cnt > 0, |d| {
                                        d.child(
                                            div()
                                                .text_size(scaled_px(10.5))
                                                .text_color(pal.text_subtle)
                                                .child(format!("{img_cnt}图")),
                                        )
                                    }),
                            )
                            .child(
                                div()
                                    .w_full()
                                    .text_size(scaled_px(11.5))
                                    .text_color(pal.text)
                                    .truncate()
                                    .child(sl.title.clone()),
                            )
                    }));

                let right_stage = div()
                    .flex_1()
                    .min_w_0()
                    .h_full()
                    .pl(scaled_px(10.0))
                    .flex()
                    .flex_col()
                    .gap(scaled_px(8.0))
                    .when_some(imgs_el, |d, im| d.child(im))
                    .when(show_text_box, |d| d.child(text_card()));

                div()
                    .w_full()
                    .h(media_max_h)
                    .flex()
                    .overflow_hidden()
                    .child(left_rail)
                    .child(right_stage)
                    .into_any_element()
            } else {
                let on_prev_s = on_sel_slide.clone();
                let on_next_s = on_sel_slide;
                let has_prev = sel > 0;
                let has_next = sel + 1 < total;
                header_right = Some(
                    div()
                        .flex()
                        .items_center()
                        .gap(scaled_px(4.0))
                        .child(subtle_tag(format!("PPT · {}/{total}", sel + 1), pal))
                        .child({
                            let mut b = lumen_ui::icon_svg_btn(
                                "pv-ppt-prev",
                                lumen_ui::UiIcon::ChevronLeft,
                                12.0,
                                false,
                                !has_prev,
                                pal,
                            );
                            if has_prev {
                                if let Some(cb) = on_prev_s {
                                    b = b.on_click(move |_, w, cx| cb(sel - 1, w, cx));
                                }
                            }
                            b
                        })
                        .child({
                            let mut b = lumen_ui::icon_svg_btn(
                                "pv-ppt-next",
                                lumen_ui::UiIcon::ChevronRight,
                                12.0,
                                false,
                                !has_next,
                                pal,
                            );
                            if has_next {
                                if let Some(cb) = on_next_s {
                                    b = b.on_click(move |_, w, cx| cb(sel + 1, w, cx));
                                }
                            }
                            b
                        })
                        .when_some(open_ext_rc.clone(), |d, cb| {
                            d.child(
                                lumen_ui::icon_btn("pv-open-ppt", "外部", false, false, pal)
                                    .on_click(move |_, w, cx| cb(&p_clone, w, cx)),
                            )
                        })
                        .into_any_element(),
                );
                let side_img_h = if slide.text.trim().is_empty() { 220.0 } else { 140.0 };
                let imgs_el = render_slide_images(active_images, side_img_h);
                div()
                    .w_full()
                    .flex_1()
                    .min_h_0()
                    .flex()
                    .flex_col()
                    .gap(scaled_px(6.0))
                    .when_some(imgs_el, |d, im| d.child(im))
                    .child(text_card())
                    .into_any_element()
            }
        }
        PreviewContent::Code {
            encoding,
            truncated,
            lines,
            raw_text,
        } => {
            let txt_for_copy = raw_text.clone();
            let meta_lbl = if *truncated {
                format!("代码 · {encoding} · 前段")
            } else {
                format!("代码 · {encoding} · {}行", lines.len())
            };
            header_right = Some(subtle_tag(meta_lbl, pal));
            wrap_copy_corner_box(
                "pv-copy-code",
                txt_for_copy,
                large,
                pal,
                on_copied,
                render_code_lines_box(lines, *truncated, encoding, large, media_max_h, pal, true),
            )
        }
        PreviewContent::Archive { entries, images } => {
            let file_cnt = entries.iter().filter(|e| !e.is_dir).count();
            let dir_cnt = entries.iter().filter(|e| e.is_dir).count();
            let total_uncomp: u64 = entries.iter().filter(|e| !e.is_dir).map(|e| e.size).sum();
            let total_img_cnt = entries
                .iter()
                .filter(|e| !e.is_dir && is_previewable_archive_image(&e.full_path))
                .count();
            let p_open = entry.path.clone();
            let p_extract = entry.path.clone();
            let p_list_base = entry.path.clone();
            let on_open_arch = extra_hooks.and_then(|h| h.on_open_archive.clone());
            let on_extract_arch = extra_hooks.and_then(|h| h.on_extract_archive.clone());
            let on_sel_img = extra_hooks.and_then(|h| h.on_select_archive_img.clone());
            let on_load_img = extra_hooks.and_then(|h| h.on_load_archive_img.clone());
            let on_open_dir = extra_hooks.and_then(|h| h.on_open_archive_dir.clone());
            let thumb_map: HashMap<&str, (usize, Arc<RenderImage>)> = images
                .iter()
                .enumerate()
                .map(|(idx, im)| (im.full_path.as_str(), (idx, im.image.clone())))
                .collect();
            let active_img_path = images
                .get(state.archive_img_idx.min(images.len().saturating_sub(1)))
                .map(|im| im.full_path.as_str());

            let summary = if total_uncomp > 0 {
                format!(
                    "{file_cnt} 个文件 · {dir_cnt} 个文件夹 · 解压约 {}",
                    format_size(total_uncomp)
                )
            } else {
                format!("{file_cnt} 个文件 · {dir_cnt} 个文件夹")
            };

            let gallery_el = if !images.is_empty() {
                let sel_idx = state.archive_img_idx.min(images.len() - 1);
                let focus_img = &images[sel_idx];
                let hero_h = if large {
                    (media_h_val * 0.56).clamp(240.0, 440.0)
                } else {
                    185.0
                };
                let strip = if images.len() > 1 {
                    Some(
                        div()
                            .id("archive-img-strip")
                            .w_full()
                            .overflow_x_scroll()
                            .flex()
                            .items_center()
                            .gap(scaled_px(6.0))
                            .py(scaled_px(2.0))
                            .children(images.iter().enumerate().map(|(ii, item)| {
                                let is_sel = ii == sel_idx;
                                let cb = on_sel_img.clone();
                                div()
                                    .id(("arch-th", ii))
                                    .w(scaled_px(48.0))
                                    .h(scaled_px(48.0))
                                    .flex_shrink_0()
                                    .p(scaled_px(2.0))
                                    .rounded(scaled_px(6.0))
                                    .bg(if is_sel { pal.selection } else { pal.surface })
                                    .border_1()
                                    .border_color(if is_sel { pal.accent } else { pal.line })
                                    .cursor_pointer()
                                    .hover(|s| s.border_color(pal.accent))
                                    .when_some(cb, |d, cb| {
                                        d.on_click(move |_, w, cx| cb(ii, w, cx))
                                    })
                                    .child(
                                        img(gpui::ImageSource::Render(item.image.clone()))
                                            .size_full()
                                            .object_fit(ObjectFit::Contain)
                                            .rounded(scaled_px(4.0)),
                                    )
                            })),
                    )
                } else {
                    None
                };

                Some(
                    div()
                        .w_full()
                        .p(scaled_px(8.0))
                        .rounded(scaled_px(8.0))
                        .bg(pal.surface)
                        .border_1()
                        .border_color(pal.line)
                        .flex()
                        .flex_col()
                        .gap(scaled_px(6.0))
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .justify_between()
                                .gap(scaled_px(8.0))
                                .child(
                                    div()
                                        .text_size(scaled_px(11.5))
                                        .font_weight(FW_SEMIBOLD)
                                        .text_color(pal.accent)
                                        .child(if total_img_cnt > images.len() {
                                            format!("包内图片预览 ({}/{total_img_cnt})", sel_idx + 1)
                                        } else {
                                            format!("包内图片预览 ({}/{})", sel_idx + 1, images.len())
                                        }),
                                )
                                .child(
                                    div()
                                        .min_w_0()
                                        .text_size(scaled_px(11.0))
                                        .text_color(pal.text_subtle)
                                        .truncate()
                                        .child(if focus_img.size > 0 {
                                            format!(
                                                "{} · {}×{} · {}",
                                                focus_img.full_path,
                                                focus_img.width,
                                                focus_img.height,
                                                format_size(focus_img.size)
                                            )
                                        } else {
                                            format!(
                                                "{} · {}×{}",
                                                focus_img.full_path, focus_img.width, focus_img.height
                                            )
                                        }),
                                ),
                        )
                        .child(preview_image_box(
                            focus_img.image.clone(),
                            Some(scaled_px(hero_h)),
                            scaled_px(4.0),
                            None,
                            img_hooks.map(|h| (state, h, pal)),
                        ))
                        .when_some(strip, |d, s| d.child(s)),
                )
            } else {
                None
            };

            let arch_controls = div()
                .flex()
                .items_center()
                .gap(scaled_px(4.0))
                .child(subtle_tag(format!("{file_cnt}文件"), pal))
                .when_some(on_open_arch, |d, cb| {
                    d.child(
                        lumen_ui::icon_btn("pv-enter-arch", "浏览", false, false, pal)
                            .on_click(move |_, w, cx| cb(&p_open, w, cx)),
                    )
                })
                .when_some(on_extract_arch, |d, cb| {
                    d.child(
                        lumen_ui::icon_btn("pv-ext-arch", "解压", false, false, pal)
                            .on_click(move |_, w, cx| cb(&p_extract, w, cx)),
                    )
                });

            let list_max_h = if images.is_empty() {
                media_max_h
            } else {
                scaled_px(if large { 210.0 } else { 150.0 })
            };

            let list_box = div()
                .id("archive-preview-list")
                .w_full()
                .when(large, |d| d.max_h(list_max_h))
                .when(!large, |d| d.flex_1().min_h_0())
                .overflow_y_scroll()
                .rounded(scaled_px(6.0))
                .bg(pal.input_bg)
                .border_1()
                .border_color(pal.line)
                .p(scaled_px(6.0))
                .flex()
                .flex_col()
                .gap(scaled_px(3.0))
                .children(entries.iter().take(600).enumerate().map(|(ri, ae)| {
                    let is_img_row = !ae.is_dir && is_previewable_archive_image(&ae.full_path);
                    let decoded_entry = thumb_map.get(ae.full_path.as_str()).cloned();
                    let is_active_img = active_img_path == Some(ae.full_path.as_str());
                    let icon_el = if let Some((_, ref thumb_ri)) = decoded_entry {
                        div()
                            .w(scaled_px(18.0))
                            .h(scaled_px(18.0))
                            .flex_shrink_0()
                            .rounded(scaled_px(3.0))
                            .overflow_hidden()
                            .bg(pal.surface)
                            .child(
                                img(gpui::ImageSource::Render(thumb_ri.clone()))
                                    .size_full()
                                    .object_fit(ObjectFit::Contain),
                            )
                            .into_any_element()
                    } else {
                        let (ui_ic, ic_col) = if ae.is_dir {
                            (lumen_ui::UiIcon::Folder, pal.category_color(FileCategory::Folder))
                        } else if is_img_row {
                            (lumen_ui::UiIcon::Pictures, pal.category_color(FileCategory::Image))
                        } else {
                            (lumen_ui::UiIcon::Documents, pal.text_subtle)
                        };
                        div()
                            .w(scaled_px(18.0))
                            .h(scaled_px(18.0))
                            .flex_shrink_0()
                            .flex()
                            .items_center()
                            .justify_center()
                            .child(lumen_ui::ui_icon(ui_ic, 13.0, ic_col))
                            .into_any_element()
                    };

                    let can_click_row = is_img_row || ae.is_dir;
                    let row_path = ae.full_path.clone();
                    let row_size = ae.size;
                    let arch_p = p_list_base.clone();
                    let cb_sel = on_sel_img.clone();
                    let cb_load = on_load_img.clone();
                    let cb_dir = on_open_dir.clone();
                    let decoded_idx = decoded_entry.map(|(i, _)| i);

                    div()
                        .id(("arch-list-row", ri))
                        .px(scaled_px(6.0))
                        .py(scaled_px(3.0))
                        .rounded(scaled_px(5.0))
                        .bg(if is_active_img { pal.selection } else { pal.input_bg })
                        .when(can_click_row, |d| {
                            d.cursor_pointer().hover(|s| s.bg(pal.wash)).on_click(move |_, w, cx| {
                                if is_img_row {
                                    if let Some(idx) = decoded_idx {
                                        if let Some(ref cb) = cb_sel {
                                            cb(idx, w, cx);
                                        }
                                    } else if let Some(ref cb) = cb_load {
                                        cb(&arch_p, &row_path, row_size, w, cx);
                                    }
                                } else if let Some(ref cb) = cb_dir {
                                    cb(&arch_p, &row_path, w, cx);
                                }
                            })
                        })
                        .flex()
                        .items_center()
                        .justify_between()
                        .gap(scaled_px(8.0))
                        .text_size(scaled_px(12.0))
                        .child(
                            div()
                                .min_w_0()
                                .flex_1()
                                .flex()
                                .items_center()
                                .gap(scaled_px(6.0))
                                .child(icon_el)
                                .child(
                                    div()
                                        .min_w_0()
                                        .truncate()
                                        .font_weight(if is_active_img { FW_SEMIBOLD } else { FW_MEDIUM })
                                        .text_color(if is_active_img { pal.accent } else { pal.text })
                                        .child(ae.full_path.clone()),
                                ),
                        )
                        .child(
                            div()
                                .flex_shrink_0()
                                .text_color(pal.text_subtle)
                                .child(if ae.is_dir {
                                    "文件夹".to_owned()
                                } else if ae.size > 0 {
                                    format_size(ae.size)
                                } else {
                                    "-".to_owned()
                                }),
                        )
                }));

            if large {
                div()
                    .flex()
                    .flex_col()
                    .gap(scaled_px(8.0))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_between()
                            .gap(scaled_px(6.0))
                            .child(
                                div()
                                    .min_w_0()
                                    .text_size(scaled_px(11.5))
                                    .text_color(pal.text_muted)
                                    .truncate()
                                    .child(summary),
                            )
                            .child(arch_controls),
                    )
                    .when_some(gallery_el, |d, g| d.child(g))
                    .child(list_box)
                    .into_any_element()
            } else {
                header_right = Some(arch_controls.into_any_element());
                div()
                    .w_full()
                    .flex_1()
                    .min_h_0()
                    .flex()
                    .flex_col()
                    .gap(scaled_px(8.0))
                    .when_some(gallery_el, |d, g| d.child(div().flex_shrink_0().child(g)))
                    .child(list_box)
                    .into_any_element()
            }
        }
        PreviewContent::Folder {
            files,
            folders,
            bytes,
        } => {
            header_right = Some(subtle_tag("文件夹".to_owned(), pal));
            let summary_card = div()
                .w_full()
                .when(large, |d| d.max_w(scaled_px(380.0)))
                .p(scaled_px(if large { 18.0 } else { 10.0 }))
                .rounded(scaled_px(10.0))
                .bg(pal.input_bg)
                .border_1()
                .border_color(pal.line)
                .flex()
                .flex_col()
                .gap(scaled_px(5.0))
                .when(large, |d| {
                    d.items_center()
                        .child(lumen_ui::ui_icon(lumen_ui::UiIcon::Folder, 32.0, pal.accent))
                        .child(
                            div()
                                .pt(scaled_px(4.0))
                                .text_size(scaled_px(14.0))
                                .font_weight(FW_SEMIBOLD)
                                .text_color(pal.text)
                                .child(format_size(*bytes)),
                        )
                        .child(
                            div()
                                .text_size(scaled_px(12.0))
                                .text_color(pal.text_muted)
                                .child(format!("{folders} 个子文件夹 · {files} 个文件")),
                        )
                })
                .when(!large, |d| {
                    d.child(
                        div()
                            .text_size(scaled_px(12.0))
                            .font_weight(FW_MEDIUM)
                            .text_color(pal.text)
                            .child(format!("大小：{}", format_size(*bytes))),
                    )
                    .child(
                        div()
                            .text_size(scaled_px(12.0))
                            .text_color(pal.text_muted)
                            .child(format!("{folders} 个子文件夹 · {files} 个文件")),
                    )
                });

            if large {
                div()
                    .w_full()
                    .flex()
                    .items_center()
                    .justify_center()
                    .py(scaled_px(24.0))
                    .child(summary_card)
                    .into_any_element()
            } else {
                summary_card.into_any_element()
            }
        }
        PreviewContent::BinaryOrFallback { image, note } => {
            let ext_low = entry.ext.to_ascii_lowercase();
            let is_shortcut = matches!(ext_low.as_str(), "lnk" | "url");
            let tag_lbl = if is_shortcut {
                "快捷方式"
            } else {
                entry.category.label_zh()
            };
            let p_clone = entry.path.clone();
            let ext_btn = open_ext_rc.as_ref().map(|cb| {
                let cb = Rc::clone(cb);
                lumen_ui::icon_btn("preview-open-ext", "默认打开", false, false, pal)
                    .on_click(move |_, w, cx| cb(&p_clone, w, cx))
            });
            header_right = Some(
                div()
                    .flex()
                    .items_center()
                    .gap(scaled_px(4.0))
                    .child(subtle_tag(tag_lbl.to_owned(), pal))
                    .when_some(ext_btn, |d, b| d.child(b))
                    .into_any_element(),
            );
            div()
                .flex_1()
                .min_h_0()
                .flex()
                .flex_col()
                .gap(scaled_px(8.0))
                .child(if let Some(ri) = image.clone() {
                    let box_h = if large { scaled_px(280.0) } else { scaled_px(160.0) };
                    let pad = if large { scaled_px(20.0) } else { scaled_px(14.0) };
                    preview_image_box(ri, Some(box_h), pad, None, None)
                } else {
                    div()
                        .w_full()
                        .h(scaled_px(if large { 200.0 } else { 120.0 }))
                        .rounded(scaled_px(8.0))
                        .bg(pal.input_bg)
                        .border_1()
                        .border_color(pal.line)
                        .flex()
                        .items_center()
                        .justify_center()
                        .child(lumen_ui::entry_type_icon(
                            &entry.name,
                            &entry.ext,
                            entry.category,
                            if large { 68.0 } else { 48.0 },
                            pal,
                        ))
                        .into_any_element()
                })
                .when(!is_shortcut && !note.trim().is_empty(), |d| {
                    d.child(
                        div()
                            .text_size(scaled_px(12.0))
                            .text_color(pal.text_subtle)
                            .child(note.clone()),
                    )
                })
                .into_any_element()
        }
    };

    if large {
        return content_block;
    }

    let is_shortcut = matches!(entry.ext.to_ascii_lowercase().as_str(), "lnk" | "url");
    let mut rows: Vec<(&'static str, String)> = Vec::new();
    if !entry.is_dir() && !is_shortcut {
        rows.push(("大小", format_size(entry.size)));
    }
    rows.push(("修改时间", format_timestamp_full_ms(entry.modified_ms)));

    let (c_w, c_h, c_fps) = match &state.content {
        PreviewContent::Image { width, height, .. } => (*width, *height, 0u32),
        PreviewContent::MediaThumb {
            width,
            height,
            fps_milli,
            ..
        } => (*width, *height, *fps_milli),
        _ => (0, 0, 0),
    };
    let dim_w = if c_w > 0 { c_w } else { entry.media.map_or(0, |m| m.width) };
    let dim_h = if c_h > 0 { c_h } else { entry.media.map_or(0, |m| m.height) };
    let fps_milli = if c_fps > 0 { c_fps } else { entry.media.map_or(0, |m| m.fps_milli) };

    if dim_w > 0 && dim_h > 0 {
        let val = if fps_milli > 0 {
            format!("{dim_w} × {dim_h} · {:.2} fps", fps_milli as f32 / 1000.0)
        } else {
            format!("{dim_w} × {dim_h}")
        };
        rows.insert(0, ("尺寸", val));
    }

    div()
        .size_full()
        .flex()
        .flex_col()
        .gap(scaled_px(10.0))
        .child(
            div()
                .flex_shrink_0()
                .flex()
                .items_center()
                .justify_between()
                .gap(scaled_px(8.0))
                .child(
                    div()
                        .min_w_0()
                        .flex_1()
                        .flex()
                        .items_center()
                        .gap(scaled_px(7.0))
                        .child(lumen_ui::entry_type_icon(
                            &entry.name,
                            &entry.ext,
                            entry.category,
                            18.0,
                            pal,
                        ))
                        .child(
                            div()
                                .min_w_0()
                                .flex_1()
                                .text_size(scaled_px(14.0))
                                .font_weight(FW_SEMIBOLD)
                                .text_color(pal.text)
                                .truncate()
                                .child(entry.shown_name().to_owned()),
                        ),
                )
                .when_some(header_right, |d, r| d.child(div().flex_shrink_0().child(r))),
        )
        .child(
            div()
                .flex_1()
                .min_h_0()
                .w_full()
                .flex()
                .flex_col()
                .child(content_block),
        )
        .child(lumen_ui::hairline_h(pal))
        .child(
            div()
                .flex_shrink_0()
                .flex()
                .flex_col()
                .gap(scaled_px(3.0))
                .children(rows.into_iter().map(|(k, v)| {
                    div()
                        .flex()
                        .items_start()
                        .justify_between()
                        .gap(scaled_px(10.0))
                        .text_size(scaled_px(12.0))
                        .child(
                            div()
                                .w(scaled_px(64.0))
                                .flex_shrink_0()
                                .text_color(pal.text_subtle)
                                .child(k),
                        )
                        .child(
                            div()
                                .min_w_0()
                                .flex_1()
                                .font_features(lumen_ui::ui_font_features())
                                .text_color(pal.text_muted)
                                .child(v),
                        )
                })),
        )
        .into_any_element()
}

fn render_code_lines_box(
    lines: &[HighlightedLine],
    _truncated: bool,
    _encoding: &str,
    large: bool,
    max_h: gpui::Pixels,
    pal: &ThemePalette,
    show_all_cap: bool,
) -> gpui::AnyElement {
    let max_show = if large {
        400
    } else if show_all_cap {
        120
    } else {
        180
    };
    div()
        .id("code-preview-scroll")
        .w_full()
        .when(large, |d| d.max_h(max_h))
        .when(!large, |d| d.flex_1().min_h_0())
        .overflow_y_scroll()
        .p(scaled_px(8.0))
        .rounded(scaled_px(6.0))
        .bg(pal.input_bg)
        .border_1()
        .border_color(pal.line)
        .font_family(MONO_FONT)
        .text_size(scaled_px(12.0))
        .flex()
        .flex_col()
        .gap(scaled_px(2.0))
        .children(lines.iter().take(max_show).enumerate().map(|(li, line)| {
            let mut full = String::new();
            let mut hl_runs: Vec<(std::ops::Range<usize>, HighlightStyle)> = Vec::new();
            const MAX_VIS_BYTES: usize = 2400;
            for sp in &line.spans {
                if full.len() >= MAX_VIS_BYTES {
                    break;
                }
                let start = full.len();
                let rem = MAX_VIS_BYTES - start;
                if sp.text.len() <= rem {
                    full.push_str(&sp.text);
                } else {
                    let mut cut = rem;
                    while cut > 0 && !sp.text.is_char_boundary(cut) {
                        cut -= 1;
                    }
                    full.push_str(&sp.text[..cut]);
                    full.push('…');
                }
                let end = full.len();
                if end > start {
                    hl_runs.push((
                        start..end,
                        HighlightStyle {
                            color: Some(hex(sp.rgb)),
                            ..Default::default()
                        },
                    ));
                }
            }

            div()
                .flex()
                .items_start()
                .min_h(scaled_px(18.0))
                .when(li == 0, |d| d.pr(scaled_px(54.0)))
                .gap(scaled_px(8.0))
                .child(
                    div()
                        .w(scaled_px(30.0))
                        .flex_shrink_0()
                        .line_height(scaled_px(18.0))
                        .text_color(pal.text_subtle)
                        .child(format!("{:>3}", line.line_no)),
                )
                .child(if full.is_empty() {
                    div().flex_1().line_height(scaled_px(18.0)).child(" ").into_any_element()
                } else {
                    div()
                        .flex_1()
                        .min_w_0()
                        .line_height(scaled_px(18.0))
                        .child(StyledText::new(full).with_highlights(hl_runs))
                        .into_any_element()
                })
        }))
        .into_any_element()
}

fn render_md_inline(
    spans: &[MdSpan],
    font_size: f32,
    base_weight: gpui::FontWeight,
    base_color: gpui::Hsla,
    pal: &ThemePalette,
) -> gpui::AnyElement {
    let has_inline_code = spans.iter().any(|s| s.code);
    let all_bold = !spans.is_empty() && spans.iter().all(|s| s.bold);
    let all_link = !spans.is_empty() && spans.iter().all(|s| s.is_link);
    let all_strike = !spans.is_empty() && spans.iter().all(|s| s.strike);

    if !has_inline_code && (spans.len() <= 1 || all_bold || all_link || all_strike) {
        let mut combined = String::new();
        for s in spans {
            combined.push_str(&s.text);
        }
        return div()
            .w_full()
            .min_w_0()
            .text_size(scaled_px(font_size))
            .font_weight(if all_bold { gpui::FontWeight::BOLD } else { base_weight })
            .text_color(if all_link {
                pal.accent
            } else if all_strike {
                pal.text_subtle
            } else {
                base_color
            })
            .line_height(scaled_px((font_size * 1.55).max(19.0)))
            .child(combined)
            .into_any_element();
    }

    div()
        .w_full()
        .min_w_0()
        .flex()
        .flex_wrap()
        .items_baseline()
        .gap_x(scaled_px(2.0))
        .gap_y(scaled_px(2.0))
        .children(spans.iter().map(|sp| {
            if sp.code {
                div()
                    .px(scaled_px(5.0))
                    .py(scaled_px(1.0))
                    .rounded(scaled_px(4.0))
                    .bg(pal.surface)
                    .border_1()
                    .border_color(pal.line)
                    .font_family(MONO_FONT)
                    .text_size(scaled_px((font_size - 1.0).max(11.0)))
                    .text_color(pal.accent)
                    .child(sp.text.clone())
                    .into_any_element()
            } else {
                div()
                    .max_w_full()
                    .text_size(scaled_px(font_size))
                    .font_weight(if sp.bold { FW_SEMIBOLD } else { base_weight })
                    .text_color(if sp.is_link {
                        pal.accent
                    } else if sp.strike {
                        pal.text_subtle
                    } else {
                        base_color
                    })
                    .line_height(scaled_px((font_size * 1.55).max(19.0)))
                    .child(sp.text.clone())
                    .into_any_element()
            }
        }))
        .into_any_element()
}

fn render_markdown_doc_box(
    doc: &MdDocument,
    images: &HashMap<String, MdImageAsset>,
    large: bool,
    max_h: gpui::Pixels,
    pal: &ThemePalette,
) -> gpui::AnyElement {
    let max_blocks = if large { 360 } else { 160 };
    let img_max_h = if large { 360.0 } else { 210.0 };

    if doc.blocks.is_empty() {
        return div()
            .w_full()
            .p(scaled_px(12.0))
            .rounded(scaled_px(8.0))
            .bg(pal.input_bg)
            .border_1()
            .border_color(pal.line)
            .text_size(scaled_px(12.0))
            .text_color(pal.text_subtle)
            .child("（空白 Markdown 文档）")
            .into_any_element();
    }

    div()
        .id("md-preview-scroll")
        .w_full()
        .when(large, |d| d.max_h(max_h))
        .when(!large, |d| d.flex_1().min_h_0())
        .overflow_y_scroll()
        .p(scaled_px(if large { 14.0 } else { 10.0 }))
        .rounded(scaled_px(8.0))
        .bg(pal.input_bg)
        .border_1()
        .border_color(pal.line)
        .flex()
        .flex_col()
        .gap(scaled_px(if large { 10.0 } else { 8.0 }))
        .children(doc.blocks.iter().take(max_blocks).enumerate().map(|(bi, blk)| {
            let el = match blk {
            MdBlock::Heading { level, spans } => {
                let (sz, wt) = match level {
                    1 => (if large { 19.0 } else { 16.0 }, gpui::FontWeight::BOLD),
                    2 => (if large { 16.5 } else { 14.5 }, gpui::FontWeight::BOLD),
                    3 => (if large { 14.5 } else { 13.5 }, FW_SEMIBOLD),
                    _ => (13.0, FW_SEMIBOLD),
                };
                div()
                    .w_full()
                    .pt(scaled_px(if *level <= 2 { 4.0 } else { 2.0 }))
                    .when(*level == 1, |d| d.pb(scaled_px(4.0)).border_b_1().border_color(pal.line))
                    .child(render_md_inline(spans, sz, wt, pal.text, pal))
                    .into_any_element()
            }
            MdBlock::Paragraph(spans) => div()
                .w_full()
                .child(render_md_inline(spans, 12.5, FW_MEDIUM, pal.text, pal))
                .into_any_element(),
            MdBlock::ListItem {
                ordered,
                index,
                depth,
                checked,
                spans,
            } => {
                let marker = match checked {
                    Some(true) => "☑".to_owned(),
                    Some(false) => "☐".to_owned(),
                    None if *ordered => format!("{index}."),
                    None => "•".to_owned(),
                };
                let indent = (*depth).min(4) as f32 * 14.0;
                div()
                    .w_full()
                    .pl(scaled_px(indent))
                    .flex()
                    .items_start()
                    .gap(scaled_px(6.0))
                    .child(
                        div()
                            .flex_shrink_0()
                            .pt(scaled_px(1.0))
                            .text_size(scaled_px(12.0))
                            .font_weight(FW_SEMIBOLD)
                            .text_color(if matches!(checked, Some(true)) {
                                pal.accent
                            } else {
                                pal.text_subtle
                            })
                            .child(marker),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .child(render_md_inline(spans, 12.5, FW_MEDIUM, pal.text, pal)),
                    )
                    .into_any_element()
            }
            MdBlock::BlockQuote(spans) => div()
                .w_full()
                .pl(scaled_px(10.0))
                .py(scaled_px(4.0))
                .border_l_2()
                .border_color(pal.accent)
                .bg(pal.surface)
                .rounded_r(scaled_px(4.0))
                .child(render_md_inline(spans, 12.0, FW_MEDIUM, pal.text_muted, pal))
                .into_any_element(),
            MdBlock::CodeBlock { lang, code } => div()
                .w_full()
                .p(scaled_px(8.0))
                .rounded(scaled_px(6.0))
                .bg(pal.surface)
                .border_1()
                .border_color(pal.line)
                .flex()
                .flex_col()
                .gap(scaled_px(4.0))
                .when(!lang.is_empty(), |d| {
                    d.child(
                        div()
                            .text_size(scaled_px(10.5))
                            .font_weight(FW_SEMIBOLD)
                            .text_color(pal.text_subtle)
                            .child(lang.clone()),
                    )
                })
                .child(
                    div()
                        .w_full()
                        .font_family(MONO_FONT)
                        .text_size(scaled_px(11.5))
                        .line_height(scaled_px(17.0))
                        .text_color(pal.text)
                        .child(code.clone()),
                )
                .into_any_element(),
            MdBlock::Table { headers, rows } => div()
                .w_full()
                .rounded(scaled_px(6.0))
                .border_1()
                .border_color(pal.line)
                .bg(pal.surface)
                .overflow_hidden()
                .flex()
                .flex_col()
                .when(!headers.is_empty(), |d| {
                    d.child(
                        div()
                            .w_full()
                            .px(scaled_px(8.0))
                            .py(scaled_px(5.0))
                            .bg(pal.wash)
                            .border_b_1()
                            .border_color(pal.line)
                            .flex()
                            .gap(scaled_px(8.0))
                            .children(headers.iter().map(|h| {
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .text_size(scaled_px(11.5))
                                    .font_weight(FW_SEMIBOLD)
                                    .text_color(pal.text)
                                    .truncate()
                                    .child(h.clone())
                            })),
                    )
                })
                .children(rows.iter().take(40).map(|row| {
                    div()
                        .w_full()
                        .px(scaled_px(8.0))
                        .py(scaled_px(4.0))
                        .border_b_1()
                        .border_color(pal.line)
                        .flex()
                        .gap(scaled_px(8.0))
                        .children(row.iter().map(|cell| {
                            div()
                                .flex_1()
                                .min_w_0()
                                .text_size(scaled_px(11.5))
                                .text_color(pal.text_muted)
                                .child(cell.clone())
                        }))
                }))
                .into_any_element(),
            MdBlock::Image { alt, url } => {
                if let Some(asset) = images.get(url) {
                    let cap = if alt.trim().is_empty() {
                        format!("{}×{}", asset.width, asset.height)
                    } else {
                        format!("{alt} · {}×{}", asset.width, asset.height)
                    };
                    div()
                        .w_full()
                        .p(scaled_px(6.0))
                        .rounded(scaled_px(8.0))
                        .bg(pal.surface)
                        .border_1()
                        .border_color(pal.line)
                        .flex()
                        .flex_col()
                        .items_center()
                        .gap(scaled_px(4.0))
                        .child(
                            img(gpui::ImageSource::Render(asset.image.clone()))
                                .w_full()
                                .max_h(scaled_px(img_max_h))
                                .object_fit(ObjectFit::Contain)
                                .rounded(scaled_px(6.0)),
                        )
                        .child(
                            div()
                                .text_size(scaled_px(11.0))
                                .text_color(pal.text_subtle)
                                .truncate()
                                .child(cap),
                        )
                        .into_any_element()
                } else {
                    let label = if url.starts_with("http://") || url.starts_with("https://") {
                        format!("🌐 网络图片（已禁用远程加载）：{url}")
                    } else if alt.trim().is_empty() {
                        format!("🖼 未找到图片：{url}")
                    } else {
                        format!("🖼 {alt}（未找到：{url}）")
                    };
                    div()
                        .w_full()
                        .px(scaled_px(8.0))
                        .py(scaled_px(6.0))
                        .rounded(scaled_px(6.0))
                        .bg(pal.surface)
                        .border_1()
                        .border_color(pal.line)
                        .text_size(scaled_px(11.5))
                        .text_color(pal.text_subtle)
                        .child(label)
                        .into_any_element()
                }
            }
            MdBlock::Rule => div()
                .w_full()
                .h(scaled_px(1.0))
                .my(scaled_px(2.0))
                .bg(pal.line)
                .into_any_element(),
        };
        if bi == 0 {
            div().w_full().pr(scaled_px(54.0)).child(el).into_any_element()
        } else {
            el
        }
    }))
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    fn sample_png_bytes(w: u32, h: u32) -> Vec<u8> {
        let mut img = image::RgbaImage::new(w, h);
        for p in img.pixels_mut() {
            *p = image::Rgba([20, 140, 240, 255]);
        }
        let mut out = Vec::new();
        image::DynamicImage::ImageRgba8(img)
            .write_to(&mut std::io::Cursor::new(&mut out), image::ImageFormat::Png)
            .unwrap();
        out
    }

    fn mk_file_entry(path: PathBuf, ext: &str, cat: FileCategory) -> Entry {
        let name = path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        let size = std::fs::metadata(&path).map(|m| m.len()).unwrap_or(0);
        Entry {
            name: Arc::from(name),
            display_name: None,
            ext: Arc::from(ext),
            path,
            kind: lumen_core::EntryKind::File,
            category: cat,
            size,
            modified_ms: 0,
            created_ms: 0,
            attrs: 0,
            media: None,
            computed_dir_size: None,
        }
    }

    #[test]
    fn previews_markdown_with_sibling_image_and_archive_with_images() {
        let tmp = TempDir::new().unwrap();
        let assets = tmp.path().join("assets");
        std::fs::create_dir_all(&assets).unwrap();
        let png = sample_png_bytes(64, 48);
        std::fs::write(assets.join("preview.png"), &png).unwrap();

        let md_path = tmp.path().join("说明.md");
        std::fs::write(
            &md_path,
            "# 标题\n\n正文内容\n\n![效果图](assets/preview.png)\n",
        )
        .unwrap();

        let md_entry = mk_file_entry(md_path, "md", FileCategory::Document);
        let cancel = AtomicBool::new(false);
        let md_pv = load_preview_sync(&md_entry, 0, false, 1024, &cancel, None);
        match md_pv {
            PreviewContent::Markdown { doc, images, .. } => {
                assert_eq!(doc.image_urls, vec!["assets/preview.png".to_owned()]);
                let asset = images.get("assets/preview.png").expect("md local image loaded");
                assert_eq!((asset.width, asset.height), (64, 48));
            }
            other => panic!("expected Markdown preview, got {other:?}"),
        }

        let pkg_dir = tmp.path().join("pkg");
        std::fs::create_dir_all(pkg_dir.join("docs")).unwrap();
        std::fs::create_dir_all(pkg_dir.join("imgs")).unwrap();
        std::fs::write(
            pkg_dir.join("docs/README.md"),
            b"# Inside\n\n![pic](../imgs/shot.png)\n",
        )
        .unwrap();
        std::fs::write(pkg_dir.join("imgs/shot.png"), &png).unwrap();

        let zip_path = tmp.path().join("bundle.zip");
        lumen_formats::archive::create_zip_archive(&[pkg_dir], &zip_path, &cancel).unwrap();

        let zip_entry = mk_file_entry(zip_path.clone(), "zip", FileCategory::Archive);
        let zip_pv = load_preview_sync(&zip_entry, 0, false, 1024, &cancel, None);
        match zip_pv {
            PreviewContent::Archive { entries, images } => {
                assert!(entries.len() >= 2);
                assert_eq!(images.len(), 1);
                assert_eq!(images[0].full_path, "pkg/imgs/shot.png");
                assert_eq!((images[0].width, images[0].height), (64, 48));
            }
            other => panic!("expected Archive preview, got {other:?}"),
        }

        // Also test previewing the Markdown file & its sibling relative image INSIDE the ZIP
        let inner_md = mk_file_entry(
            zip_path.join("pkg/docs/README.md"),
            "md",
            FileCategory::Document,
        );
        let inner_src = (zip_path, "pkg/docs/README.md".to_owned());
        let inner_pv = load_preview_sync(&inner_md, 0, false, 1024, &cancel, Some(&inner_src));
        match inner_pv {
            PreviewContent::Markdown { images, .. } => {
                let asset = images.get("../imgs/shot.png").expect("in-zip md image loaded");
                assert_eq!((asset.width, asset.height), (64, 48));
            }
            other => panic!("expected in-archive Markdown preview, got {other:?}"),
        }
    }
}
