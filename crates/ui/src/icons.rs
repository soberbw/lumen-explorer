use gpui::{AnyElement, Hsla, IntoElement, ParentElement, Svg, Styled, div, svg};
use lumen_core::FileCategory;

use crate::theme::{ThemePalette, hex, scaled_px};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UiIcon {
    Sidebar,
    ArrowLeft,
    ArrowRight,
    ArrowUp,
    Refresh,
    Settings,
    Home,
    Trash,
    Folder,
    Desktop,
    Downloads,
    Documents,
    Pictures,
    Videos,
    Music,
    Star,
    Drive,
    Eye,
    Close,
    ChevronLeft,
    ChevronRight,
    Check,
    Search,
    WinMin,
    WinMax,
    WinRestore,
}

impl UiIcon {
    pub const fn svg_bytes(self) -> &'static [u8] {
        match self {
            UiIcon::Sidebar => br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="#000" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round"><rect x="3" y="4" width="18" height="16" rx="3"/><line x1="9" y1="4" x2="9" y2="20"/></svg>"##,
            UiIcon::ArrowLeft => br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="#000" stroke-width="1.9" stroke-linecap="round" stroke-linejoin="round"><line x1="19" y1="12" x2="5" y2="12"/><polyline points="12 19 5 12 12 5"/></svg>"##,
            UiIcon::ArrowRight => br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="#000" stroke-width="1.9" stroke-linecap="round" stroke-linejoin="round"><line x1="5" y1="12" x2="19" y2="12"/><polyline points="12 5 19 12 12 19"/></svg>"##,
            UiIcon::ArrowUp => br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="#000" stroke-width="1.9" stroke-linecap="round" stroke-linejoin="round"><line x1="12" y1="19" x2="12" y2="5"/><polyline points="5 12 12 5 19 12"/></svg>"##,
            UiIcon::Refresh => br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="#000" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round"><path d="M21 12a9 9 0 1 1-2.64-6.36"/><polyline points="21 3 21 9 15 9"/></svg>"##,
            UiIcon::Settings => br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="#000" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round"><circle cx="12" cy="12" r="3"/><path d="M19.4 15a1.65 1.65 0 0 0 .33 1.82l.06.06a2 2 0 1 1-2.83 2.83l-.06-.06a1.65 1.65 0 0 0-1.82-.33 1.65 1.65 0 0 0-1 1.51V21a2 2 0 1 1-4 0v-.09A1.65 1.65 0 0 0 9 19.4a1.65 1.65 0 0 0-1.82.33l-.06.06a2 2 0 1 1-2.83-2.83l.06-.06a1.65 1.65 0 0 0 .33-1.82 1.65 1.65 0 0 0-1.51-1H3a2 2 0 1 1 0-4h.09A1.65 1.65 0 0 0 4.6 9a1.65 1.65 0 0 0-.33-1.82l-.06-.06a2 2 0 1 1 2.83-2.83l.06.06a1.65 1.65 0 0 0 1.82.33H9a1.65 1.65 0 0 0 1-1.51V3a2 2 0 1 1 4 0v.09a1.65 1.65 0 0 0 1 1.51 1.65 1.65 0 0 0 1.82-.33l.06-.06a2 2 0 1 1 2.83 2.83l-.06.06a1.65 1.65 0 0 0-.33 1.82V9c.26.6.78 1 1.51 1H21a2 2 0 1 1 0 4h-.09a1.65 1.65 0 0 0-1.51 1z"/></svg>"##,
            UiIcon::Home => br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="#000" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round"><path d="M3 10.5 12 3l9 7.5"/><path d="M5 9.5V20a1 1 0 0 0 1 1h4v-6h4v6h4a1 1 0 0 0 1-1V9.5"/></svg>"##,
            UiIcon::Trash => br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="#000" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round"><polyline points="3 6 5 6 21 6"/><path d="M19 6l-1 14a2 2 0 0 1-2 2H8a2 2 0 0 1-2-2L5 6"/><path d="M10 11v6"/><path d="M14 11v6"/><path d="M9 6V4a1 1 0 0 1 1-1h4a1 1 0 0 1 1 1v2"/></svg>"##,
            UiIcon::Folder => br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="#000" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round"><path d="M3 6a2 2 0 0 1 2-2h4.2l2 2.4H19a2 2 0 0 1 2 2V18a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2z"/></svg>"##,
            UiIcon::Desktop => br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="#000" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round"><rect x="2.5" y="4" width="19" height="13" rx="2.5"/><line x1="8" y1="20.5" x2="16" y2="20.5"/><line x1="12" y1="17" x2="12" y2="20.5"/></svg>"##,
            UiIcon::Downloads => br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="#000" stroke-width="1.85" stroke-linecap="round" stroke-linejoin="round"><path d="M21 15.5v3.5a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2v-3.5"/><polyline points="7.5 10.5 12 15 16.5 10.5"/><line x1="12" y1="15" x2="12" y2="3"/></svg>"##,
            UiIcon::Documents => br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="#000" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round"><path d="M14 2.5H6.5a2 2 0 0 0-2 2v15a2 2 0 0 0 2 2h11a2 2 0 0 0 2-2V8z"/><polyline points="14 2.5 14 8 19.5 8"/><line x1="8.5" y1="13" x2="15.5" y2="13"/><line x1="8.5" y1="17" x2="13" y2="17"/></svg>"##,
            UiIcon::Pictures => br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="#000" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round"><rect x="3" y="4" width="18" height="16" rx="2.5"/><circle cx="8.5" cy="9.5" r="1.5"/><path d="m21 16-4.5-4.5L7.5 20"/></svg>"##,
            UiIcon::Videos => br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="#000" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round"><rect x="2.5" y="4.5" width="19" height="15" rx="3"/><polygon points="10 8.8 16.2 12 10 15.2 10 8.8"/></svg>"##,
            UiIcon::Music => br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="#000" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round"><path d="M9 18V6l11-2v12"/><circle cx="6.5" cy="18" r="2.5"/><circle cx="17.5" cy="16" r="2.5"/></svg>"##,
            UiIcon::Star => br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="#000" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round"><polygon points="12 3 14.9 8.8 21.3 9.7 16.6 14.2 17.7 20.6 12 17.6 6.3 20.6 7.4 14.2 2.7 9.7 9.1 8.8 12 3"/></svg>"##,
            UiIcon::Drive => br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="#000" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round"><rect x="3" y="6" width="18" height="12" rx="3"/><line x1="7" y1="14" x2="13" y2="14"/><circle cx="17" cy="14" r="1"/></svg>"##,
            UiIcon::Eye => br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="#000" stroke-width="1.7" stroke-linecap="round" stroke-linejoin="round"><path d="M2 12s3.8-6.5 10-6.5S22 12 22 12s-3.8 6.5-10 6.5S2 12 2 12z"/><circle cx="12" cy="12" r="3"/></svg>"##,
            UiIcon::Close => br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="#000" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><line x1="18" y1="6" x2="6" y2="18"/><line x1="6" y1="6" x2="18" y2="18"/></svg>"##,
            UiIcon::ChevronLeft => br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="#000" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><polyline points="15 18 9 12 15 6"/></svg>"##,
            UiIcon::ChevronRight => br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="#000" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><polyline points="9 18 15 12 9 6"/></svg>"##,
            UiIcon::Check => br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="#000" stroke-width="2.4" stroke-linecap="round" stroke-linejoin="round"><polyline points="5 12.5 10 17.5 19 6.5"/></svg>"##,
            UiIcon::Search => br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="#000" stroke-width="1.9" stroke-linecap="round" stroke-linejoin="round"><circle cx="11" cy="11" r="7"/><line x1="20" y1="20" x2="16.2" y2="16.2"/></svg>"##,
            UiIcon::WinMin => br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="#000" stroke-width="1.9" stroke-linecap="round"><line x1="5" y1="12" x2="19" y2="12"/></svg>"##,
            UiIcon::WinMax => br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="#000" stroke-width="1.9" stroke-linecap="round" stroke-linejoin="round"><rect x="5.5" y="5.5" width="13" height="13" rx="1.8"/></svg>"##,
            UiIcon::WinRestore => br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="#000" stroke-width="1.9" stroke-linecap="round" stroke-linejoin="round"><rect x="5" y="8" width="11" height="11" rx="1.6"/><path d="M8.5 8V6.2A1.7 1.7 0 0 1 10.2 4.5H17.8A1.7 1.7 0 0 1 19.5 6.2V13.8A1.7 1.7 0 0 1 17.8 15.5H16"/></svg>"##,
        }
    }
}

pub fn ui_icon(icon: UiIcon, size_px: f32, color: Hsla) -> Svg {
    svg()
        .data(icon.svg_bytes())
        .size(scaled_px(size_px))
        .flex_shrink_0()
        .text_color(color)
}

const ARCHIVE_BOX_SVG: &[u8] = br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="#000" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round"><path d="M21 8v11a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2V8"/><path d="M3 8l1.6-3.6A2 2 0 0 1 6.4 3h11.2a2 2 0 0 1 1.8 1.4L21 8z"/><line x1="12" y1="3" x2="12" y2="14"/><rect x="10" y="13" width="4" height="3" rx="0.8"/></svg>"##;
const BINARY_CHIP_SVG: &[u8] = br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="#000" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round"><rect x="6" y="6" width="12" height="12" rx="2"/><rect x="9.5" y="9.5" width="5" height="5" rx="0.8"/><line x1="9" y1="2.5" x2="9" y2="6"/><line x1="15" y1="2.5" x2="15" y2="6"/><line x1="9" y1="18" x2="9" y2="21.5"/><line x1="15" y1="18" x2="15" y2="21.5"/><line x1="2.5" y1="9" x2="6" y2="9"/><line x1="2.5" y1="15" x2="6" y2="15"/><line x1="18" y1="9" x2="21.5" y2="9"/><line x1="18" y1="15" x2="21.5" y2="15"/></svg>"##;
const SHORTCUT_LINK_SVG: &[u8] = br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="#000" stroke-width="1.9" stroke-linecap="round" stroke-linejoin="round"><rect x="3.5" y="3.5" width="17" height="17" rx="4"/><path d="M9 15L15 9"/><polyline points="10 9 15 9 15 14"/></svg>"##;
const CODE_DOC_SVG: &[u8] = br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="#000" stroke-width="1.9" stroke-linecap="round" stroke-linejoin="round"><polyline points="8.5 8.5 4.5 12 8.5 15.5"/><polyline points="15.5 8.5 19.5 12 15.5 15.5"/><line x1="13.5" y1="6.5" x2="10.5" y2="17.5"/></svg>"##;

fn badge_pill(label: &'static str, accent: Hsla, size_px: f32) -> AnyElement {
    let font_ratio = match label.len() {
        1 => 0.52,
        2 => 0.44,
        3 => 0.34,
        _ => 0.29,
    };
    div()
        .w(scaled_px(size_px))
        .h(scaled_px(size_px))
        .flex_shrink_0()
        .rounded(scaled_px((size_px * 0.22).max(3.5)))
        .bg(accent.opacity(0.15))
        .border_1()
        .border_color(accent.opacity(0.32))
        .flex()
        .items_center()
        .justify_center()
        .text_size(scaled_px((size_px * font_ratio).clamp(7.0, 18.0)))
        .font_weight(gpui::FontWeight::BOLD)
        .text_color(accent)
        .child(label)
        .into_any_element()
}

/// Renders a crisp, theme-aware file/folder icon covering code, font, archive, binary,
/// shortcut, and document formats cleanly (avoiding blank white OS paper icons).
pub fn entry_type_icon(
    name: &str,
    ext: &str,
    cat: FileCategory,
    size_px: f32,
    pal: &ThemePalette,
) -> AnyElement {
    let low_ext = ext.to_ascii_lowercase();
    let low_name = name.to_ascii_lowercase();

    match low_ext.as_str() {
        "js" | "cjs" | "mjs" => return badge_pill("JS", hex(if pal.dark { 0xFACC15 } else { 0xCA8A04 }), size_px),
        "ts" | "mts" | "cts" => return badge_pill("TS", hex(if pal.dark { 0x38BDF8 } else { 0x0284C7 }), size_px),
        "tsx" | "jsx" => return badge_pill("JSX", hex(if pal.dark { 0x22D3EE } else { 0x0891B2 }), size_px),
        "json" | "jsonc" => return badge_pill("{}", hex(if pal.dark { 0xFBBF24 } else { 0xD97706 }), size_px),
        "css" | "scss" | "less" => return badge_pill("#", hex(if pal.dark { 0x60A5FA } else { 0x2563EB }), size_px),
        "html" | "htm" | "xhtml" => return badge_pill("<>", hex(if pal.dark { 0xFB7185 } else { 0xE11D48 }), size_px),
        "vue" | "svelte" => return badge_pill("UI", hex(if pal.dark { 0x34D399 } else { 0x059669 }), size_px),
        "py" | "pyw" => return badge_pill("PY", hex(if pal.dark { 0x60A5FA } else { 0x2563EB }), size_px),
        "rs" => return badge_pill("RS", hex(if pal.dark { 0xFB923C } else { 0xEA580C }), size_px),
        "go" => return badge_pill("GO", hex(if pal.dark { 0x22D3EE } else { 0x0891B2 }), size_px),
        "java" | "kt" => return badge_pill("JV", hex(if pal.dark { 0xF87171 } else { 0xDC2626 }), size_px),
        "c" | "cpp" | "cc" | "h" | "hpp" | "cs" => return badge_pill("C+", hex(if pal.dark { 0x60A5FA } else { 0x2563EB }), size_px),
        "sql" | "db" | "sqlite" => return badge_pill("DB", hex(if pal.dark { 0x34D399 } else { 0x059669 }), size_px),
        "md" | "markdown" | "mdx" => return badge_pill("MD", hex(if pal.dark { 0x818CF8 } else { 0x4F46E5 }), size_px),
        "pdf" => return badge_pill("PDF", hex(if pal.dark { 0xF87171 } else { 0xDC2626 }), size_px),
        "doc" | "docx" | "docm" | "wps" => return badge_pill("W", hex(if pal.dark { 0x60A5FA } else { 0x2563EB }), size_px),
        "xls" | "xlsx" | "xlsm" | "csv" | "tsv" | "et" => return badge_pill("X", hex(if pal.dark { 0x4ADE80 } else { 0x16A34A }), size_px),
        "ppt" | "pptx" | "pptm" | "dps" => return badge_pill("P", hex(if pal.dark { 0xFB923C } else { 0xEA580C }), size_px),
        "ttf" | "otf" | "woff" | "woff2" | "ttc" | "eot" => {
            return badge_pill("Aa", hex(if pal.dark { 0xC084FC } else { 0x9333EA }), size_px);
        }
        "lnk" | "url" => {
            let accent = hex(if pal.dark { 0x38BDF8 } else { 0x0284C7 });
            return div()
                .w(scaled_px(size_px))
                .h(scaled_px(size_px))
                .flex_shrink_0()
                .flex()
                .items_center()
                .justify_center()
                .child(
                    svg()
                        .data(SHORTCUT_LINK_SVG)
                        .size(scaled_px(size_px * 0.92))
                        .text_color(accent),
                )
                .into_any_element();
        }
        "pak" | "asar" | "zip" | "7z" | "rar" | "tar" | "gz" | "xz" | "bz2" | "zst" | "tgz"
        | "iso" | "cab" => {
            let accent = pal.category_color(FileCategory::Archive);
            return div()
                .w(scaled_px(size_px))
                .h(scaled_px(size_px))
                .flex_shrink_0()
                .flex()
                .items_center()
                .justify_center()
                .child(
                    svg()
                        .data(ARCHIVE_BOX_SVG)
                        .size(scaled_px(size_px * 0.92))
                        .text_color(accent),
                )
                .into_any_element();
        }
        "bin" | "dat" | "wasm" | "node" | "dll" | "sys" | "lib" | "so" | "pdb" | "exe"
        | "msi" => {
            let accent = if matches!(low_ext.as_str(), "exe" | "msi") {
                pal.category_color(FileCategory::Executable)
            } else {
                hex(if pal.dark { 0x94A3B8 } else { 0x64748B })
            };
            return div()
                .w(scaled_px(size_px))
                .h(scaled_px(size_px))
                .flex_shrink_0()
                .flex()
                .items_center()
                .justify_center()
                .child(
                    svg()
                        .data(BINARY_CHIP_SVG)
                        .size(scaled_px(size_px * 0.92))
                        .text_color(accent),
                )
                .into_any_element();
        }
        "yml" | "yaml" | "toml" | "xml" | "ini" | "conf" | "cfg" | "env" | "sh" | "ps1"
        | "bat" | "cmd" => {
            return div()
                .w(scaled_px(size_px))
                .h(scaled_px(size_px))
                .flex_shrink_0()
                .flex()
                .items_center()
                .justify_center()
                .child(
                    svg()
                        .data(CODE_DOC_SVG)
                        .size(scaled_px(size_px * 0.92))
                        .text_color(pal.category_color(FileCategory::Code)),
                )
                .into_any_element();
        }
        _ => {}
    }

    if matches!(
        low_name.as_str(),
        "license" | "license.txt" | "readme" | "changelog" | "version" | "notice" | "authors"
            | "makefile" | "dockerfile" | ".gitignore" | ".gitattributes" | ".npmrc"
    ) {
        return div()
            .w(scaled_px(size_px))
            .h(scaled_px(size_px))
            .flex_shrink_0()
            .flex()
            .items_center()
            .justify_center()
            .child(ui_icon(
                UiIcon::Documents,
                size_px * 0.92,
                hex(if pal.dark { 0x94A3B8 } else { 0x64748B }),
            ))
            .into_any_element();
    }

    match cat {
        FileCategory::Folder => div()
            .w(scaled_px(size_px))
            .h(scaled_px(size_px))
            .flex_shrink_0()
            .flex()
            .items_center()
            .justify_center()
            .text_size(scaled_px(size_px * 0.88))
            .text_color(pal.category_color(cat))
            .child(pal.category_glyph(cat))
            .into_any_element(),
        FileCategory::Image => ui_icon(UiIcon::Pictures, size_px * 0.92, pal.category_color(cat)).into_any_element(),
        FileCategory::Video => ui_icon(UiIcon::Videos, size_px * 0.92, pal.category_color(cat)).into_any_element(),
        FileCategory::Audio => ui_icon(UiIcon::Music, size_px * 0.92, pal.category_color(cat)).into_any_element(),
        FileCategory::Code => div()
            .w(scaled_px(size_px))
            .h(scaled_px(size_px))
            .flex_shrink_0()
            .flex()
            .items_center()
            .justify_center()
            .child(
                svg()
                    .data(CODE_DOC_SVG)
                    .size(scaled_px(size_px * 0.92))
                    .text_color(pal.category_color(cat)),
            )
            .into_any_element(),
        FileCategory::Font => badge_pill("Aa", pal.category_color(cat), size_px),
        FileCategory::Archive => div()
            .w(scaled_px(size_px))
            .h(scaled_px(size_px))
            .flex_shrink_0()
            .flex()
            .items_center()
            .justify_center()
            .child(
                svg()
                    .data(ARCHIVE_BOX_SVG)
                    .size(scaled_px(size_px * 0.92))
                    .text_color(pal.category_color(cat)),
            )
            .into_any_element(),
        FileCategory::Document | FileCategory::Other => div()
            .w(scaled_px(size_px))
            .h(scaled_px(size_px))
            .flex_shrink_0()
            .flex()
            .items_center()
            .justify_center()
            .child(ui_icon(
                UiIcon::Documents,
                size_px * 0.92,
                hex(if pal.dark { 0x94A3B8 } else { 0x64748B }),
            ))
            .into_any_element(),
        FileCategory::Executable => div()
            .w(scaled_px(size_px))
            .h(scaled_px(size_px))
            .flex_shrink_0()
            .flex()
            .items_center()
            .justify_center()
            .child(
                svg()
                    .data(BINARY_CHIP_SVG)
                    .size(scaled_px(size_px * 0.92))
                    .text_color(pal.category_color(cat)),
            )
            .into_any_element(),
    }
}
