use std::sync::Arc;

use gpui::{
    AnyElement, AnimationExt, App, ClickEvent, Div, ElementId, ParentElement, SharedString,
    SpringAnimation, SpringConfig, Stateful, Styled, Window, div, prelude::*,
};

use crate::icons::{UiIcon, ui_icon};
use crate::theme::{FW_MEDIUM, ThemePalette, scaled_px};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ButtonTone {
    Primary,
    Secondary,
    Ghost,
    Danger,
}

pub fn action_button(
    id: impl Into<ElementId>,
    label: impl Into<SharedString>,
    tone: ButtonTone,
    disabled: bool,
    pal: &ThemePalette,
) -> Stateful<Div> {
    let label: SharedString = label.into();
    let (bg, fg, border, hover_bg) = match (tone, disabled) {
        (_, true) => (pal.wash, pal.text_disabled, pal.line, pal.wash),
        (ButtonTone::Primary, false) => (pal.accent, pal.on_accent, pal.accent, pal.accent_hover),
        (ButtonTone::Secondary, false) => (pal.surface, pal.text, pal.line_strong, pal.wash),
        (ButtonTone::Ghost, false) => (pal.surface.opacity(0.0), pal.text, pal.surface.opacity(0.0), pal.wash),
        (ButtonTone::Danger, false) => (pal.danger, pal.on_accent, pal.danger, pal.danger),
    };

    let mut btn = div()
        .id(id)
        .h(scaled_px(30.0))
        .px(scaled_px(12.0))
        .rounded(scaled_px(6.0))
        .flex()
        .items_center()
        .justify_center()
        .flex_shrink_0()
        .whitespace_nowrap()
        .text_size(scaled_px(13.0))
        .font_weight(FW_MEDIUM)
        .bg(bg)
        .text_color(fg)
        .border_1()
        .border_color(border)
        .child(label);

    if !disabled {
        let press_bg = match tone {
            ButtonTone::Primary => pal.accent_hover,
            ButtonTone::Danger => pal.danger,
            _ => pal.wash_strong,
        };
        btn = btn
            .cursor_pointer()
            .hover(move |s| s.bg(hover_bg))
            .active(move |s| s.bg(press_bg).opacity(0.86));
    }
    btn
}

pub fn icon_btn(
    id: impl Into<ElementId>,
    glyph: impl Into<SharedString>,
    active: bool,
    disabled: bool,
    pal: &ThemePalette,
) -> Stateful<Div> {
    let glyph: SharedString = glyph.into();
    let bg = if active { pal.wash_strong } else { pal.surface.opacity(0.0) };
    let fg = if disabled {
        pal.text_disabled
    } else if active {
        pal.accent
    } else {
        pal.text
    };

    let mut btn = div()
        .id(id)
        .h(scaled_px(28.0))
        .min_w(scaled_px(28.0))
        .px(scaled_px(6.0))
        .rounded(scaled_px(6.0))
        .flex()
        .items_center()
        .justify_center()
        .flex_shrink_0()
        .whitespace_nowrap()
        .text_size(scaled_px(13.0))
        .bg(bg)
        .text_color(fg)
        .child(glyph);

    if !disabled {
        let hover = pal.wash;
        let press = pal.wash_strong;
        btn = btn
            .cursor_pointer()
            .hover(move |s| s.bg(hover))
            .active(move |s| s.bg(press).opacity(0.85));
    }
    btn
}

pub fn icon_svg_btn(
    id: impl Into<ElementId>,
    icon: UiIcon,
    icon_px: f32,
    active: bool,
    disabled: bool,
    pal: &ThemePalette,
) -> Stateful<Div> {
    let bg = if active { pal.wash_strong } else { pal.surface.opacity(0.0) };
    let fg = if disabled {
        pal.text_disabled
    } else if active {
        pal.accent
    } else {
        pal.text_muted
    };

    let mut btn = div()
        .id(id)
        .h(scaled_px(28.0))
        .w(scaled_px(28.0))
        .rounded(scaled_px(6.0))
        .flex()
        .items_center()
        .justify_center()
        .flex_shrink_0()
        .bg(bg)
        .child(ui_icon(icon, icon_px, fg));

    if !disabled {
        let hover = pal.wash;
        let press = pal.wash_strong;
        btn = btn
            .cursor_pointer()
            .hover(move |s| s.bg(hover))
            .active(move |s| s.bg(press).opacity(0.85));
    }
    btn
}

pub fn toolbar_chip(
    id: impl Into<ElementId>,
    label: impl Into<SharedString>,
    active: bool,
    pal: &ThemePalette,
) -> Stateful<Div> {
    let label: SharedString = label.into();
    let bg = if active { pal.accent_soft } else { pal.surface.opacity(0.0) };
    let fg = if active { pal.accent } else { pal.text_muted };
    let border = if active { pal.selection_border } else { pal.line };
    let hover = pal.wash;
    let press = pal.wash_strong;

    div()
        .id(id)
        .h(scaled_px(26.0))
        .px(scaled_px(10.0))
        .rounded(scaled_px(6.0))
        .flex()
        .items_center()
        .justify_center()
        .flex_shrink_0()
        .whitespace_nowrap()
        .text_size(scaled_px(12.0))
        .font_weight(FW_MEDIUM)
        .bg(bg)
        .text_color(fg)
        .border_1()
        .border_color(border)
        .cursor_pointer()
        .hover(move |s| s.bg(hover))
        .active(move |s| s.bg(press).opacity(0.86))
        .child(label)
}

pub fn switch_control(
    id: impl Into<ElementId>,
    on: bool,
    pal: &ThemePalette,
) -> Stateful<Div> {
    let eid: ElementId = id.into();
    let knob_id = ElementId::NamedChild(Arc::new(eid.clone()), SharedString::from("knob"));
    let track_bg = if on { pal.accent } else { pal.wash_strong };
    let knob_bg = pal.on_accent;
    div()
        .id(eid)
        .w(scaled_px(38.0))
        .h(scaled_px(20.0))
        .p(scaled_px(2.0))
        .rounded_full()
        .flex()
        .items_center()
        .justify_start()
        .bg(track_bg)
        .cursor_pointer()
        .active(|s| s.opacity(0.84))
        .child(
            div()
                .w(scaled_px(16.0))
                .h(scaled_px(16.0))
                .rounded_full()
                .bg(knob_bg)
                .with_spring(
                    knob_id,
                    SpringAnimation::new(SpringConfig::new(540.0, 40.0, 1.0))
                        .to(if on { 1.0f32 } else { 0.0f32 }),
                    |d, t| d.ml(scaled_px(18.0 * t.clamp(0.0, 1.0))),
                ),
        )
}

pub fn hairline_h(pal: &ThemePalette) -> Div {
    div().w_full().h(gpui::px(1.0)).bg(pal.line).flex_shrink_0()
}

pub fn hairline_v(pal: &ThemePalette) -> Div {
    div().h_full().w(gpui::px(1.0)).bg(pal.line).flex_shrink_0()
}

pub fn empty_state(
    icon: &'static str,
    title: impl Into<SharedString>,
    subtitle: impl Into<SharedString>,
    action: Option<AnyElement>,
    pal: &ThemePalette,
) -> Div {
    let title: SharedString = title.into();
    let subtitle: SharedString = subtitle.into();
    div()
        .size_full()
        .flex()
        .flex_col()
        .items_center()
        .justify_center()
        .gap(scaled_px(8.0))
        .p(scaled_px(24.0))
        .child(
            div()
                .text_size(scaled_px(28.0))
                .text_color(pal.text_subtle)
                .child(icon),
        )
        .child(
            div()
                .text_size(scaled_px(15.0))
                .font_weight(FW_MEDIUM)
                .text_color(pal.text_muted)
                .child(title),
        )
        .child(
            div()
                .text_center()
                .text_size(scaled_px(12.0))
                .text_color(pal.text_subtle)
                .child(subtitle),
        )
        .when_some(action, |d, el| d.child(div().pt(scaled_px(6.0)).child(el)))
}

pub fn empty_state_svg(
    icon: UiIcon,
    title: impl Into<SharedString>,
    subtitle: impl Into<SharedString>,
    action: Option<AnyElement>,
    pal: &ThemePalette,
) -> Div {
    let title: SharedString = title.into();
    let subtitle: SharedString = subtitle.into();
    div()
        .size_full()
        .flex()
        .flex_col()
        .items_center()
        .justify_center()
        .gap(scaled_px(8.0))
        .p(scaled_px(24.0))
        .child(ui_icon(icon, 28.0, pal.text_subtle))
        .child(
            div()
                .text_size(scaled_px(15.0))
                .font_weight(FW_MEDIUM)
                .text_color(pal.text_muted)
                .child(title),
        )
        .child(
            div()
                .text_center()
                .text_size(scaled_px(12.0))
                .text_color(pal.text_subtle)
                .child(subtitle),
        )
        .when_some(action, |d, el| d.child(div().pt(scaled_px(6.0)).child(el)))
}

#[allow(dead_code)]
pub type ClickHandler = Box<dyn Fn(&ClickEvent, &mut Window, &mut App)>;
