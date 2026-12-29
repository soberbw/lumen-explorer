use std::cell::Cell;
use std::path::Path;
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use gpui::{
    App, Bounds, IntoElement, MouseButton, ObjectFit, ParentElement, Pixels, Point, RenderImage,
    ScrollDelta, Styled, Window, canvas, div, img, prelude::*, relative,
};
use lumen_core::format::{format_duration_ms, format_exact_bytes, format_size, format_timestamp_full_ms};
use lumen_core::{Entry, FileCategory};
use lumen_formats::archive::ArchiveEntryInfo;
use lumen_formats::highlight::{HighlightedLine, highlight_code};
use lumen_formats::text::read_text_preview;
use lumen_platform::foldersize::compute_folder_size;
use lumen_platform::thumbs::{
    is_pdf_header, load_cloud_thumbnail_priority, load_preview_image, load_thumbnail,
    read_media_metadata, read_media_metadata_safe, render_pdf_page,
};
use lumen_ui::theme::{FW_MEDIUM, FW_SEMIBOLD, MONO_FONT, ThemePalette, hex, scaled_px};

use crate::state::{bgra_to_render_image, rgba_to_render_image};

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
    },
    Folder {
        files: u64,
        folders: u64,
        bytes: u64,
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
}

#[derive(Clone)]
pub struct PreviewMediaHooks {
    pub on_toggle_play: Rc<dyn Fn(&mut Window, &mut App) + 'static>,
    pub on_seek_ratio: Rc<dyn Fn(f32, &mut Window, &mut App) + 'static>,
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
            viewport_bounds: Arc::new(Cell::new(None)),
        }
    }
}

pub fn load_preview_sync(
    entry: &Entry,
    pdf_page: u32,
    dark: bool,
    max_img_px: u32,
    cancel: &AtomicBool,
) -> PreviewContent {
    if cancel.load(Ordering::Relaxed) {
        return PreviewContent::Empty;
    }

    if entry.is_cloud_placeholder() {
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

    if matches!(
        ext.as_str(),
        "docx"
            | "docm"
            | "xlsx"
            | "xlsm"
            | "pptx"
            | "pptm"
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
                })
                .or_else(|| load_thumbnail(&entry.path, 512).and_then(|t| rgba_to_render_image(&t)));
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
        FileCategory::Video | FileCategory::Audio => {
            let meta = read_media_metadata(&entry.path).unwrap_or_default();
            let thumb = load_thumbnail(&entry.path, max_img_px)
                .and_then(|t| rgba_to_render_image(&t));
            PreviewContent::MediaThumb {
                image: thumb,
                width: meta.width,
                height: meta.height,
                duration_ms: meta.duration_ms,
                fps_milli: meta.fps_milli,
            }
        }
        FileCategory::Archive => match lumen_formats::archive::list_archive_entries(&entry.path) {
            Ok(entries) => PreviewContent::Archive { entries },
            Err(e) => PreviewContent::BinaryOrFallback {
                image: None,
                note: e.to_string(),
            },
        },
        FileCategory::Code | FileCategory::Document => {
            match read_text_preview(&entry.path, 128 * 1024) {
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
            if let Ok(tp) = read_text_preview(&entry.path, 64 * 1024) {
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
    box_h: gpui::Pixels,
    pad: gpui::Pixels,
    framed_page: Option<&ThemePalette>,
    zoom_ctx: Option<(&PreviewState, &PreviewImageHooks, &ThemePalette)>,
) -> gpui::AnyElement {
    let Some((state, hooks, pal)) = zoom_ctx else {
        return div()
            .w_full()
            .h(box_h)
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

    div()
        .id(hooks.box_id)
        .relative()
        .w_full()
        .h(box_h)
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

pub fn render_preview_body(
    state: &PreviewState,
    pal: &ThemePalette,
    large: bool,
    max_media_h: Option<f32>,
    img_hooks: Option<&PreviewImageHooks>,
    media_hooks: Option<&PreviewMediaHooks>,
    on_pdf_prev: Option<Box<dyn Fn(&mut Window, &mut App) + 'static>>,
    on_pdf_next: Option<Box<dyn Fn(&mut Window, &mut App) + 'static>>,
    on_open_external: Option<Box<dyn Fn(&Path, &mut Window, &mut App) + 'static>>,
) -> gpui::AnyElement {
    let Some(ref entry) = state.target else {
        return lumen_ui::empty_state_svg(
            lumen_ui::UiIcon::Eye,
            "未选择项目",
            "点击文件可查看详情与预览，按空格全屏快览",
            None,
            pal,
        )
        .into_any_element();
    };

    let media_h_val = max_media_h.unwrap_or(if large { 580.0 } else { 320.0 });
    let media_max_h = scaled_px(media_h_val);

    let content_block = match &state.content {
        PreviewContent::Empty => div().into_any_element(),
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
        PreviewContent::Image { image, width, height } => div()
            .flex()
            .flex_col()
            .gap(scaled_px(8.0))
            .child(preview_image_box(
                image.clone(),
                media_max_h,
                if large { scaled_px(0.0) } else { scaled_px(4.0) },
                None,
                img_hooks.map(|h| (state, h, pal)),
            ))
            .when(!large, |d| {
                d.child(
                    div()
                        .text_size(scaled_px(12.0))
                        .text_color(pal.text_muted)
                        .child(format!("分辨率：{width} × {height} px")),
                )
            })
            .into_any_element(),
        PreviewContent::MediaThumb {
            image,
            width,
            height,
            duration_ms,
            fps_milli,
        } => {
            let is_video = entry.category == FileCategory::Video;
            let live_frame = if is_video {
                state.media.frame.clone().or_else(|| image.clone())
            } else {
                image.clone()
            };
            let player_reserve = if media_hooks.is_some() { 92.0 } else { 42.0 };
            let visual_h_val = (media_h_val - player_reserve).max(160.0);
            let visual_el = if is_video {
                if let Some(ri) = live_frame {
                    preview_image_box(ri, scaled_px(visual_h_val), scaled_px(4.0), None, None)
                } else {
                    div()
                        .w_full()
                        .h(scaled_px(if large { 240.0 } else { 140.0 }))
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
            } else if let Some(ri) = live_frame {
                let art_h = visual_h_val.clamp(110.0, if large { 280.0 } else { 150.0 });
                preview_image_box(ri, scaled_px(art_h), scaled_px(6.0), None, None)
            } else {
                let ext_label = if entry.ext.is_empty() {
                    "AUDIO".to_owned()
                } else {
                    entry.ext.to_ascii_uppercase()
                };
                div()
                    .w_full()
                    .h(scaled_px(if large { 156.0 } else { 96.0 }))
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
                            .text_size(scaled_px(if large { 36.0 } else { 28.0 }))
                            .text_color(pal.category_color(FileCategory::Audio))
                            .child(pal.category_glyph(FileCategory::Audio)),
                    )
                    .child(
                        div()
                            .text_size(scaled_px(11.0))
                            .font_weight(FW_SEMIBOLD)
                            .text_color(pal.text_subtle)
                            .child(ext_label),
                    )
                    .into_any_element()
            };

            let mut meta_parts = Vec::new();
            if *width > 0 && *height > 0 {
                meta_parts.push(format!("{width} × {height}"));
            }
            let total_ms = state.media.duration_ms.max(*duration_ms);
            if total_ms > 0 {
                meta_parts.push(format!("时长 {}", format_duration_ms(total_ms)));
            }
            if *fps_milli > 0 {
                meta_parts.push(format!("{:.2} fps", *fps_milli as f32 / 1000.0));
            }
            let pos_ms = state.media.position_ms.min(total_ms.max(state.media.position_ms));
            let frac = if total_ms > 0 {
                (pos_ms as f32 / total_ms as f32).clamp(0.0, 1.0)
            } else {
                0.0
            };
            let time_text = if total_ms > 0 {
                format!("{} / {}", format_duration_ms(pos_ms), format_duration_ms(total_ms))
            } else if state.media.playing {
                format_duration_ms(pos_ms)
            } else {
                "准备就绪".to_owned()
            };

            let p_clone = entry.path.clone();
            let controls_el = media_hooks.map(|mh| {
                let on_toggle = mh.on_toggle_play.clone();
                let on_seek = mh.on_seek_ratio.clone();
                let on_mute = mh.on_toggle_mute.clone();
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
                            .gap(scaled_px(8.0))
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
                                    .text_size(scaled_px(11.5))
                                    .font_weight(FW_MEDIUM)
                                    .text_color(pal.text_muted)
                                    .truncate()
                                    .child(time_text),
                            )
                            .child(
                                lumen_ui::action_button(
                                    "media-toggle-mute",
                                    mute_label,
                                    lumen_ui::ButtonTone::Secondary,
                                    false,
                                    pal,
                                )
                                .on_click(move |_, w, cx| on_mute(w, cx)),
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
                                    on_seek(ratio, window, cx);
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
                .flex()
                .flex_col()
                .gap(scaled_px(8.0))
                .child(visual_el)
                .when_some(controls_el, |d, c| d.child(c))
                .when(!large && !meta_parts.is_empty(), |d| {
                    d.child(
                        div()
                            .text_size(scaled_px(12.0))
                            .text_color(pal.text_muted)
                            .child(meta_parts.join(" · ")),
                    )
                })
                .when_some(on_open_external, |d, cb| {
                    d.child(
                        lumen_ui::action_button(
                            "preview-play-ext",
                            "使用默认播放器打开",
                            lumen_ui::ButtonTone::Secondary,
                            false,
                            pal,
                        )
                        .on_click(move |_, window, cx| cb(&p_clone, window, cx)),
                    )
                })
                .into_any_element()
        }
        PreviewContent::Pdf {
            page_index,
            page_count,
            image,
        } => div()
            .flex()
            .flex_col()
            .gap(scaled_px(8.0))
            .when_some(image.clone(), |d, ri| {
                d.child(preview_image_box(
                    ri,
                    media_max_h,
                    scaled_px(4.0),
                    Some(pal),
                    img_hooks.map(|h| (state, h, pal)),
                ))
            })
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(scaled_px(8.0))
                    .child(
                        div()
                            .text_size(scaled_px(12.0))
                            .text_color(pal.text_muted)
                            .child(format!("第 {} / {} 页", page_index + 1, (*page_count).max(1))),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(scaled_px(6.0))
                            .when_some(on_pdf_prev, |d, cb| {
                                let dis = *page_index == 0;
                                let mut b = lumen_ui::action_button(
                                    "pdf-prev",
                                    "上一页",
                                    lumen_ui::ButtonTone::Secondary,
                                    dis,
                                    pal,
                                );
                                if !dis {
                                    b = b.on_click(move |_, w, cx| cb(w, cx));
                                }
                                d.child(b)
                            })
                            .when_some(on_pdf_next, |d, cb| {
                                let dis = page_index + 1 >= *page_count;
                                let mut b = lumen_ui::action_button(
                                    "pdf-next",
                                    "下一页",
                                    lumen_ui::ButtonTone::Secondary,
                                    dis,
                                    pal,
                                );
                                if !dis {
                                    b = b.on_click(move |_, w, cx| cb(w, cx));
                                }
                                d.child(b)
                            }),
                    ),
            )
            .into_any_element(),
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
            div()
                .flex()
                .flex_col()
                .gap(scaled_px(8.0))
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
                                .text_color(pal.text_muted)
                                .child(kind_label.clone()),
                        )
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap(scaled_px(6.0))
                                .when(has_text, |d| {
                                    d.child(
                                        lumen_ui::icon_btn(
                                            "pv-copy-doc",
                                            "复制文本",
                                            false,
                                            false,
                                            pal,
                                        )
                                        .on_click(move |_, _, _| {
                                            let _ = lumen_platform::clipboard::copy_text_to_clipboard(
                                                &txt_for_copy,
                                            );
                                        }),
                                    )
                                })
                                .when_some(on_open_external, |d, cb| {
                                    d.child(
                                        lumen_ui::icon_btn(
                                            "pv-open-doc",
                                            "外部打开",
                                            false,
                                            false,
                                            pal,
                                        )
                                        .on_click(move |_, w, cx| cb(&p_clone, w, cx)),
                                    )
                                }),
                        ),
                )
                .when_some(image.clone(), |d, ri| {
                    let h_img = if has_text {
                        if large { 180.0 } else { 110.0 }
                    } else {
                        media_h_val.clamp(180.0, 520.0)
                    };
                    d.child(preview_image_box(
                        ri,
                        scaled_px(h_img),
                        scaled_px(4.0),
                        Some(pal),
                        None,
                    ))
                })
                .when(has_text, |d| {
                    d.child(
                        div()
                            .id("doc-preview-scroll")
                            .w_full()
                            .max_h(media_max_h)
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
                            .children(doc_lines.into_iter().map(|ln| {
                                div()
                                    .w_full()
                                    .child(if ln.trim().is_empty() {
                                        " ".to_owned()
                                    } else {
                                        ln
                                    })
                            })),
                    )
                })
                .into_any_element()
        }
        PreviewContent::Code {
            encoding,
            truncated,
            lines,
            raw_text,
        } => {
            let max_show = if large { 360 } else { 75 };
            let txt_for_copy = raw_text.clone();
            div()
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
                                .text_size(scaled_px(11.0))
                                .text_color(pal.text_subtle)
                                .child(if *truncated {
                                    format!("{encoding} · 已截取前段预览")
                                } else {
                                    format!("{encoding} · {} 行", lines.len())
                                }),
                        )
                        .child(
                            lumen_ui::icon_btn("pv-copy-code", "复制文本", false, false, pal).on_click(
                                move |_, _, _| {
                                    let _ = lumen_platform::clipboard::copy_text_to_clipboard(
                                        &txt_for_copy,
                                    );
                                },
                            ),
                        ),
                )
                .child(
                    div()
                        .id("code-preview-scroll")
                        .w_full()
                        .max_h(media_max_h)
                        .overflow_y_scroll()
                        .p(scaled_px(8.0))
                        .rounded(scaled_px(6.0))
                        .bg(pal.input_bg)
                        .font_family(MONO_FONT)
                        .text_size(scaled_px(12.0))
                        .flex()
                        .flex_col()
                        .gap(scaled_px(2.0))
                        .children(lines.iter().take(max_show).map(|line| {
                            div()
                                .flex()
                                .items_start()
                                .gap(scaled_px(8.0))
                                .child(
                                    div()
                                        .w(scaled_px(30.0))
                                        .flex_shrink_0()
                                        .text_color(pal.text_subtle)
                                        .child(format!("{:>3}", line.line_no)),
                                )
                                .child(
                                    div()
                                        .flex_1()
                                        .min_w_0()
                                        .overflow_hidden()
                                        .flex()
                                        .flex_wrap()
                                        .children(line.spans.iter().map(|sp| {
                                            div()
                                                .max_w_full()
                                                .text_color(hex(sp.rgb))
                                                .child(sp.text.clone())
                                        })),
                                )
                        })),
                )
                .into_any_element()
        }
        PreviewContent::Archive { entries } => div()
            .flex()
            .flex_col()
            .gap(scaled_px(6.0))
            .child(
                div()
                    .text_size(scaled_px(12.0))
                    .text_color(pal.text_muted)
                    .child(format!("压缩包内共 {} 个条目（双击可进入浏览）", entries.len())),
            )
            .child(
                div()
                    .id("archive-preview-list")
                    .max_h(media_max_h)
                    .overflow_y_scroll()
                    .rounded(scaled_px(6.0))
                    .bg(pal.input_bg)
                    .p(scaled_px(6.0))
                    .flex()
                    .flex_col()
                    .gap(scaled_px(3.0))
                    .children(entries.iter().take(60).map(|ae| {
                        div()
                            .flex()
                            .items_center()
                            .justify_between()
                            .text_size(scaled_px(12.0))
                            .child(
                                div()
                                    .truncate()
                                    .text_color(pal.text)
                                    .child(ae.full_path.clone()),
                            )
                            .child(
                                div()
                                    .flex_shrink_0()
                                    .text_color(pal.text_subtle)
                                    .child(if ae.is_dir {
                                        "文件夹".to_owned()
                                    } else {
                                        format_size(ae.size)
                                    }),
                            )
                    })),
            )
            .into_any_element(),
        PreviewContent::Folder {
            files,
            folders,
            bytes,
        } => div()
            .p(scaled_px(10.0))
            .rounded(scaled_px(8.0))
            .bg(pal.input_bg)
            .flex()
            .flex_col()
            .gap(scaled_px(4.0))
            .text_size(scaled_px(12.0))
            .text_color(pal.text_muted)
            .child(format!("总大小：{} ({})", format_size(*bytes), format_exact_bytes(*bytes)))
            .child(format!("包含：{folders} 个子文件夹，{files} 个文件"))
            .into_any_element(),
        PreviewContent::BinaryOrFallback { image, note } => {
            let p_clone = entry.path.clone();
            div()
                .flex()
                .flex_col()
                .gap(scaled_px(8.0))
                .when_some(image.clone(), |d, ri| {
                    let box_h = if large { scaled_px(320.0) } else { scaled_px(160.0) };
                    let pad = if large { scaled_px(20.0) } else { scaled_px(14.0) };
                    d.child(preview_image_box(ri, box_h, pad, None, None))
                })
                .child(
                    div()
                        .text_size(scaled_px(12.0))
                        .text_color(pal.text_subtle)
                        .child(note.clone()),
                )
                .when_some(on_open_external, |d, cb| {
                    d.child(
                        lumen_ui::action_button(
                            "preview-open-ext",
                            "使用默认软件打开",
                            lumen_ui::ButtonTone::Secondary,
                            false,
                            pal,
                        )
                        .on_click(move |_, window, cx| cb(&p_clone, window, cx)),
                    )
                })
                .into_any_element()
        }
    };

    if large {
        return content_block;
    }

    let mut rows = vec![
        ("类型", entry.category.label_zh().to_owned()),
        (
            "大小",
            if entry.is_dir() {
                entry
                    .computed_dir_size
                    .map(format_size)
                    .unwrap_or_else(|| "文件夹".to_owned())
            } else {
                format_size(entry.size)
            },
        ),
        ("修改时间", format_timestamp_full_ms(entry.modified_ms)),
    ];
    if let Some(m) = entry.media {
        if m.width > 0 && m.height > 0 {
            rows.insert(1, ("尺寸", format!("{} × {}", m.width, m.height)));
        }
        if m.duration_ms > 0 {
            rows.insert(2, ("时长", format_duration_ms(m.duration_ms)));
        }
    }

    div()
        .flex()
        .flex_col()
        .gap(scaled_px(12.0))
        .child(
            div()
                .flex()
                .items_center()
                .gap(scaled_px(8.0))
                .child(
                    div()
                        .text_size(scaled_px(18.0))
                        .text_color(pal.category_color(entry.category))
                        .child(pal.category_glyph(entry.category)),
                )
                .child(
                    div()
                        .min_w_0()
                        .text_size(scaled_px(14.0))
                        .font_weight(FW_SEMIBOLD)
                        .text_color(pal.text)
                        .truncate()
                        .child(entry.shown_name().to_owned()),
                ),
        )
        .child(content_block)
        .child(lumen_ui::hairline_h(pal))
        .child(
            div()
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
