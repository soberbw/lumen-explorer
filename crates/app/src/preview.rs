use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use gpui::{
    App, IntoElement, ObjectFit, ParentElement, RenderImage, Styled, Window, div, img, prelude::*,
};
use lumen_core::format::{format_attrs, format_duration_ms, format_exact_bytes, format_size, format_timestamp_full_ms};
use lumen_core::{Entry, FileCategory};
use lumen_formats::archive::ArchiveEntryInfo;
use lumen_formats::highlight::{HighlightedLine, highlight_code};
use lumen_formats::text::read_text_preview;
use lumen_platform::foldersize::compute_folder_size;
use lumen_platform::thumbs::{
    load_cloud_thumbnail_priority, load_thumbnail, read_media_metadata, read_media_metadata_safe,
    render_pdf_page,
};
use lumen_ui::theme::{FW_SEMIBOLD, MONO_FONT, ThemePalette, hex, scaled_px};

use crate::state::rgba_to_render_image;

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
pub struct PreviewState {
    pub target: Option<Entry>,
    pub generation: u64,
    pub cancel: Arc<AtomicBool>,
    pub content: PreviewContent,
    pub pdf_page: u32,
}

impl Default for PreviewState {
    fn default() -> Self {
        Self {
            target: None,
            generation: 0,
            cancel: Arc::new(AtomicBool::new(false)),
            content: PreviewContent::Empty,
            pdf_page: 0,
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
    if ext == "pdf" {
        return match render_pdf_page(&entry.path, pdf_page) {
            Ok(info) => PreviewContent::Pdf {
                page_index: pdf_page,
                page_count: info.page_count,
                image: info.page_rgba.and_then(|r| rgba_to_render_image(&r)),
            },
            Err(e) => PreviewContent::Error(format!("PDF 预览失败：{e}")),
        };
    }

    match entry.category {
        FileCategory::Image => {
            if cancel.load(Ordering::Relaxed) {
                return PreviewContent::Empty;
            }
            let meta = read_media_metadata(&entry.path);
            let thumb = load_thumbnail(&entry.path, max_img_px);
            if let Some(t) = thumb {
                let (w, h) = (
                    meta.map_or(t.width, |m| if m.width > 0 { m.width } else { t.width }),
                    meta.map_or(t.height, |m| if m.height > 0 { m.height } else { t.height }),
                );
                if let Some(ri) = rgba_to_render_image(&t) {
                    return PreviewContent::Image {
                        image: ri,
                        width: w,
                        height: h,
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
                    let lines = highlight_code(&entry.path, &tp.text, dark, 180);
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

pub fn render_preview_body(
    state: &PreviewState,
    pal: &ThemePalette,
    large: bool,
    on_pdf_prev: Option<Box<dyn Fn(&mut Window, &mut App) + 'static>>,
    on_pdf_next: Option<Box<dyn Fn(&mut Window, &mut App) + 'static>>,
    on_open_external: Option<Box<dyn Fn(&Path, &mut Window, &mut App) + 'static>>,
) -> gpui::AnyElement {
    let Some(ref entry) = state.target else {
        return lumen_ui::empty_state(
            "👁",
            "未选择项目",
            "点击文件可查看详情与预览，按空格全屏快览",
            None,
            pal,
        )
        .into_any_element();
    };

    let media_max_h = if large { scaled_px(260.0) } else { scaled_px(200.0) };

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
            .child(
                div()
                    .w_full()
                    .h(media_max_h)
                    .rounded(scaled_px(8.0))
                    .bg(pal.input_bg)
                    .flex()
                    .items_center()
                    .justify_center()
                    .overflow_hidden()
                    .child(
                        img(gpui::ImageSource::Render(image.clone()))
                            .size_full()
                            .object_fit(ObjectFit::Contain),
                    ),
            )
            .child(
                div()
                    .text_size(scaled_px(12.0))
                    .text_color(pal.text_muted)
                    .child(format!("分辨率：{width} × {height} px")),
            )
            .into_any_element(),
        PreviewContent::MediaThumb {
            image,
            width,
            height,
            duration_ms,
            fps_milli,
        } => {
            let mut meta_parts = Vec::new();
            if *width > 0 && *height > 0 {
                meta_parts.push(format!("{width} × {height}"));
            }
            if *duration_ms > 0 {
                meta_parts.push(format!("时长 {}", format_duration_ms(*duration_ms)));
            }
            if *fps_milli > 0 {
                meta_parts.push(format!("{:.2} fps", *fps_milli as f32 / 1000.0));
            }
            let p_clone = entry.path.clone();
            div()
                .flex()
                .flex_col()
                .gap(scaled_px(8.0))
                .when_some(image.clone(), |d, ri| {
                    d.child(
                        div()
                            .w_full()
                            .h(media_max_h)
                            .rounded(scaled_px(8.0))
                            .bg(pal.input_bg)
                            .overflow_hidden()
                            .child(
                                img(gpui::ImageSource::Render(ri))
                                    .size_full()
                                    .object_fit(ObjectFit::Contain),
                            ),
                    )
                })
                .when(!meta_parts.is_empty(), |d| {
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
                d.child(
                    div()
                        .w_full()
                        .h(media_max_h)
                        .rounded(scaled_px(8.0))
                        .bg(pal.input_bg)
                        .overflow_hidden()
                        .child(
                            img(gpui::ImageSource::Render(ri))
                                .size_full()
                                .object_fit(ObjectFit::Contain),
                        ),
                )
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
        PreviewContent::Code {
            encoding,
            truncated,
            lines,
            raw_text,
        } => {
            let max_show = if large { 140 } else { 65 };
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
                        .max_h(if large { scaled_px(440.0) } else { scaled_px(260.0) })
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
                                        .flex()
                                        .flex_wrap()
                                        .min_w_0()
                                        .children(line.spans.iter().map(|sp| {
                                            div().text_color(hex(sp.rgb)).child(sp.text.clone())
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
                    .max_h(scaled_px(240.0))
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
        PreviewContent::BinaryOrFallback { image, note } => div()
            .flex()
            .flex_col()
            .gap(scaled_px(8.0))
            .when_some(image.clone(), |d, ri| {
                d.child(
                    div()
                        .w_full()
                        .h(scaled_px(160.0))
                        .rounded(scaled_px(8.0))
                        .bg(pal.input_bg)
                        .overflow_hidden()
                        .child(
                            img(gpui::ImageSource::Render(ri))
                                .size_full()
                                .object_fit(ObjectFit::Contain),
                        ),
                )
            })
            .child(
                div()
                    .text_size(scaled_px(12.0))
                    .text_color(pal.text_subtle)
                    .child(note.clone()),
            )
            .into_any_element(),
    };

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
                format!("{} ({})", format_size(entry.size), format_exact_bytes(entry.size))
            },
        ),
        ("修改时间", format_timestamp_full_ms(entry.modified_ms)),
        ("创建时间", format_timestamp_full_ms(entry.created_ms)),
        ("属性", format_attrs(entry.attrs)),
        ("位置", entry.path.parent().map_or_else(String::new, |p| p.to_string_lossy().into_owned())),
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
                                .text_color(pal.text_muted)
                                .child(v),
                        )
                })),
        )
        .into_any_element()
}
