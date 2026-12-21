use std::sync::OnceLock;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};

use gpui::{FontFeatures, FontWeight, Hsla, Pixels, px, rgb};
use lumen_core::FileCategory;

pub const UI_FONT: &str = "Segoe UI Variable Text";
pub const MONO_FONT: &str = "Cascadia Mono";

static SCALE_PCT: AtomicU32 = AtomicU32::new(100);
static DARK_ACTIVE: AtomicBool = AtomicBool::new(false);

pub const SCALES: [u32; 6] = [80, 90, 100, 110, 125, 150];

pub fn set_scale_pct(pct: u32) {
    SCALE_PCT.store(pct.clamp(80, 150), Ordering::Relaxed);
}

pub fn scale_pct() -> u32 {
    SCALE_PCT.load(Ordering::Relaxed)
}

pub fn scaled_px(base: f32) -> Pixels {
    px(base * scale_pct() as f32 / 100.0)
}

pub fn set_dark_active(dark: bool) {
    DARK_ACTIVE.store(dark, Ordering::Relaxed);
}

pub fn is_dark_active() -> bool {
    DARK_ACTIVE.load(Ordering::Relaxed)
}

pub fn ui_font_features() -> FontFeatures {
    static FEAT: OnceLock<FontFeatures> = OnceLock::new();
    FEAT.get_or_init(|| FontFeatures(std::sync::Arc::new(vec![("tnum".to_owned(), 1)])))
        .clone()
}

pub fn hex(c: u32) -> Hsla {
    rgb(c).into()
}

pub fn hexa(c: u32, a: f32) -> Hsla {
    let mut h: Hsla = rgb(c).into();
    h.a = a;
    h
}

#[derive(Debug, Clone, Copy)]
pub struct ThemePalette {
    pub dark: bool,
    pub frame: Hsla,
    pub sidebar: Hsla,
    pub surface: Hsla,
    pub elevated: Hsla,
    pub input_bg: Hsla,
    pub wash: Hsla,
    pub wash_strong: Hsla,
    pub selection: Hsla,
    pub selection_border: Hsla,
    pub line: Hsla,
    pub line_strong: Hsla,
    pub text: Hsla,
    pub text_muted: Hsla,
    pub text_subtle: Hsla,
    pub text_disabled: Hsla,
    pub accent: Hsla,
    pub accent_hover: Hsla,
    pub accent_soft: Hsla,
    pub on_accent: Hsla,
    pub danger: Hsla,
    pub danger_soft: Hsla,
    pub warning: Hsla,
    pub success: Hsla,
    pub veil: Hsla,
    pub diff_left: Hsla,
    pub diff_right: Hsla,
    pub diff_changed: Hsla,
}

impl ThemePalette {
    pub fn current() -> Self {
        if is_dark_active() {
            Self::dark()
        } else {
            Self::light()
        }
    }

    pub fn light() -> Self {
        Self {
            dark: false,
            frame: hex(0xF3F4F6),
            sidebar: hex(0xF7F8FA),
            surface: hex(0xFFFFFF),
            elevated: hex(0xFFFFFF),
            input_bg: hex(0xEFF1F5),
            wash: hexa(0x0F172A, 0.045),
            wash_strong: hexa(0x0F172A, 0.09),
            selection: hexa(0x0F62FE, 0.11),
            selection_border: hexa(0x0F62FE, 0.45),
            line: hexa(0x0F172A, 0.085),
            line_strong: hexa(0x0F172A, 0.18),
            text: hex(0x14171C),
            text_muted: hex(0x525866),
            text_subtle: hex(0x858C9A),
            text_disabled: hex(0xB3B9C4),
            accent: hex(0x0F62FE),
            accent_hover: hex(0x0050E6),
            accent_soft: hexa(0x0F62FE, 0.12),
            on_accent: hex(0xFFFFFF),
            danger: hex(0xDC2626),
            danger_soft: hexa(0xDC2626, 0.10),
            warning: hex(0xD97706),
            success: hex(0x16A34A),
            veil: hexa(0x0B0F17, 0.32),
            diff_left: hexa(0x16A34A, 0.11),
            diff_right: hexa(0x2563EB, 0.11),
            diff_changed: hexa(0xD97706, 0.12),
        }
    }

    pub fn dark() -> Self {
        Self {
            dark: true,
            frame: hex(0x15171B),
            sidebar: hex(0x191C21),
            surface: hex(0x1E2127),
            elevated: hex(0x252932),
            input_bg: hex(0x262B34),
            wash: hexa(0xFFFFFF, 0.055),
            wash_strong: hexa(0xFFFFFF, 0.11),
            selection: hexa(0x3B82F6, 0.22),
            selection_border: hexa(0x60A5FA, 0.55),
            line: hexa(0xFFFFFF, 0.085),
            line_strong: hexa(0xFFFFFF, 0.18),
            text: hex(0xF1F3F5),
            text_muted: hex(0xA0A8B8),
            text_subtle: hex(0x6F7788),
            text_disabled: hex(0x4C5260),
            accent: hex(0x3B82F6),
            accent_hover: hex(0x60A5FA),
            accent_soft: hexa(0x3B82F6, 0.18),
            on_accent: hex(0xFFFFFF),
            danger: hex(0xEF4444),
            danger_soft: hexa(0xEF4444, 0.16),
            warning: hex(0xF59E0B),
            success: hex(0x22C55E),
            veil: hexa(0x000000, 0.55),
            diff_left: hexa(0x22C55E, 0.14),
            diff_right: hexa(0x3B82F6, 0.15),
            diff_changed: hexa(0xF59E0B, 0.15),
        }
    }

    pub fn category_color(&self, cat: FileCategory) -> Hsla {
        match cat {
            FileCategory::Folder => hex(if self.dark { 0xFBBF24 } else { 0xD97706 }),
            FileCategory::Image => hex(if self.dark { 0x2DD4BF } else { 0x0D9488 }),
            FileCategory::Video => hex(if self.dark { 0xA78BFA } else { 0x7C3AED }),
            FileCategory::Audio => hex(if self.dark { 0xFB7185 } else { 0xE11D48 }),
            FileCategory::Document => hex(if self.dark { 0x60A5FA } else { 0x2563EB }),
            FileCategory::Code => hex(if self.dark { 0x38BDF8 } else { 0x0284C7 }),
            FileCategory::Archive => hex(if self.dark { 0xFB923C } else { 0xEA580C }),
            FileCategory::Executable => hex(if self.dark { 0x4ADE80 } else { 0x16A34A }),
            FileCategory::Font => hex(if self.dark { 0xC084FC } else { 0x9333EA }),
            FileCategory::Other => self.text_muted,
        }
    }

    pub fn category_glyph(&self, cat: FileCategory) -> &'static str {
        match cat {
            FileCategory::Folder => "📁",
            FileCategory::Image => "🖼",
            FileCategory::Video => "🎬",
            FileCategory::Audio => "🎵",
            FileCategory::Document => "📄",
            FileCategory::Code => "⌘",
            FileCategory::Archive => "📦",
            FileCategory::Executable => "⚙",
            FileCategory::Font => "Aa",
            FileCategory::Other => "▫",
        }
    }
}

pub const FW_SEMIBOLD: FontWeight = FontWeight::SEMIBOLD;
pub const FW_MEDIUM: FontWeight = FontWeight::MEDIUM;
