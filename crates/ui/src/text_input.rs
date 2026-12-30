use std::ops::Range;

use gpui::{
    App, Bounds, ClipboardItem, Context, CursorStyle, ElementId, ElementInputHandler, Entity,
    EntityInputHandler, FocusHandle, Focusable, Hsla, InteractiveElement, IntoElement, KeyDownEvent,
    LayoutId, MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, PaintQuad, ParentElement,
    Pixels, Point, Render, ShapedLine, SharedString, Style, TextRun, UTF16Selection, Window, div,
    fill, point, prelude::*, px, size,
};
use unicode_segmentation::UnicodeSegmentation;

use crate::theme::{ThemePalette, UI_FONT, scaled_px, ui_font_features};

#[derive(Clone)]
pub struct TextField {
    focus_handle: FocusHandle,
    value: String,
    placeholder: SharedString,
    selected_range: Range<usize>,
    selection_reversed: bool,
    marked_range: Option<Range<usize>>,
    last_layout: Option<ShapedLine>,
    last_bounds: Option<Bounds<Pixels>>,
    is_selecting: bool,
    on_submit: Option<std::sync::Arc<dyn Fn(&str, &mut Window, &mut App) + Send + Sync>>,
    on_change: Option<std::sync::Arc<dyn Fn(&str, &mut Window, &mut App) + Send + Sync>>,
    on_escape: Option<std::sync::Arc<dyn Fn(&mut Window, &mut App) + Send + Sync>>,
}

impl TextField {
    pub fn new(cx: &mut Context<Self>, placeholder: impl Into<SharedString>) -> Self {
        Self {
            focus_handle: cx.focus_handle(),
            value: String::new(),
            placeholder: placeholder.into(),
            selected_range: 0..0,
            selection_reversed: false,
            marked_range: None,
            last_layout: None,
            last_bounds: None,
            is_selecting: false,
            on_submit: None,
            on_change: None,
            on_escape: None,
        }
    }

    pub fn set_on_submit(
        &mut self,
        f: impl Fn(&str, &mut Window, &mut App) + Send + Sync + 'static,
    ) {
        self.on_submit = Some(std::sync::Arc::new(f));
    }

    pub fn set_on_change(
        &mut self,
        f: impl Fn(&str, &mut Window, &mut App) + Send + Sync + 'static,
    ) {
        self.on_change = Some(std::sync::Arc::new(f));
    }

    pub fn set_on_escape(&mut self, f: impl Fn(&mut Window, &mut App) + Send + Sync + 'static) {
        self.on_escape = Some(std::sync::Arc::new(f));
    }

    pub fn text(&self) -> &str {
        &self.value
    }

    pub fn set_text(&mut self, text: impl Into<String>, cx: &mut Context<Self>) {
        self.value = text.into();
        let len = self.value.len();
        self.selected_range = len..len;
        self.marked_range = None;
        cx.notify();
    }

    pub fn select_range(&mut self, range: Range<usize>, cx: &mut Context<Self>) {
        let len = self.value.len();
        let start = range.start.min(len);
        let end = range.end.min(len);
        self.selected_range = start..end;
        self.selection_reversed = false;
        cx.notify();
    }

    pub fn select_all_text(&mut self, cx: &mut Context<Self>) {
        self.selected_range = 0..self.value.len();
        self.selection_reversed = false;
        cx.notify();
    }

    pub fn focus(&self, window: &mut Window, cx: &mut App) {
        self.focus_handle.focus(window, cx);
    }

    pub fn is_focused(&self, window: &Window) -> bool {
        self.focus_handle.is_focused(window)
    }

    fn cursor_offset(&self) -> usize {
        if self.selection_reversed {
            self.selected_range.start
        } else {
            self.selected_range.end
        }
    }

    fn move_to(&mut self, offset: usize, cx: &mut Context<Self>) {
        let offset = offset.min(self.value.len());
        self.selected_range = offset..offset;
        self.selection_reversed = false;
        cx.notify();
    }

    fn select_to(&mut self, offset: usize, cx: &mut Context<Self>) {
        let offset = offset.min(self.value.len());
        if self.selection_reversed {
            self.selected_range.start = offset;
        } else {
            self.selected_range.end = offset;
        }
        if self.selected_range.end < self.selected_range.start {
            self.selection_reversed = !self.selection_reversed;
            self.selected_range = self.selected_range.end..self.selected_range.start;
        }
        cx.notify();
    }

    fn prev_grapheme(&self, offset: usize) -> usize {
        self.value[..offset.min(self.value.len())]
            .grapheme_indices(true)
            .next_back()
            .map(|(i, _)| i)
            .unwrap_or(0)
    }

    fn next_grapheme(&self, offset: usize) -> usize {
        let offset = offset.min(self.value.len());
        self.value[offset..]
            .grapheme_indices(true)
            .nth(1)
            .map(|(i, _)| offset + i)
            .unwrap_or(self.value.len())
    }

    fn notify_change(&self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(ref cb) = self.on_change {
            cb(&self.value, window, cx);
        }
    }

    fn on_key_down(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let key = event.keystroke.key.as_str();
        let mods = event.keystroke.modifiers;

        if mods.control && !mods.alt {
            match key {
                "a" => {
                    self.select_all_text(cx);
                    cx.stop_propagation();
                    return;
                }
                "c" => {
                    if !self.selected_range.is_empty() {
                        cx.write_to_clipboard(ClipboardItem::new_string(
                            self.value[self.selected_range.clone()].to_owned(),
                        ));
                    }
                    cx.stop_propagation();
                    return;
                }
                "x" => {
                    if !self.selected_range.is_empty() {
                        cx.write_to_clipboard(ClipboardItem::new_string(
                            self.value[self.selected_range.clone()].to_owned(),
                        ));
                        self.replace_text_in_range(None, "", window, cx);
                    }
                    cx.stop_propagation();
                    return;
                }
                "v" => {
                    if let Some(item) = cx.read_from_clipboard() {
                        if let Some(text) = item.text() {
                            let clean = text.replace(['\r', '\n'], " ");
                            self.replace_text_in_range(None, &clean, window, cx);
                        }
                    }
                    cx.stop_propagation();
                    return;
                }
                _ => {}
            }
        }

        match key {
            "enter" => {
                if let Some(ref cb) = self.on_submit {
                    cb(&self.value, window, cx);
                }
                cx.stop_propagation();
            }
            "escape" => {
                if let Some(ref cb) = self.on_escape {
                    cb(window, cx);
                }
                cx.stop_propagation();
            }
            "backspace" => {
                if self.selected_range.is_empty() {
                    let prev = self.prev_grapheme(self.cursor_offset());
                    self.selected_range = prev..self.cursor_offset();
                }
                self.replace_text_in_range(None, "", window, cx);
                cx.stop_propagation();
            }
            "delete" => {
                if self.selected_range.is_empty() {
                    let next = self.next_grapheme(self.cursor_offset());
                    self.selected_range = self.cursor_offset()..next;
                }
                self.replace_text_in_range(None, "", window, cx);
                cx.stop_propagation();
            }
            "left" => {
                let target = self.prev_grapheme(self.cursor_offset());
                if mods.shift {
                    self.select_to(target, cx);
                } else if !self.selected_range.is_empty() {
                    self.move_to(self.selected_range.start, cx);
                } else {
                    self.move_to(target, cx);
                }
                cx.stop_propagation();
            }
            "right" => {
                let target = self.next_grapheme(self.cursor_offset());
                if mods.shift {
                    self.select_to(target, cx);
                } else if !self.selected_range.is_empty() {
                    self.move_to(self.selected_range.end, cx);
                } else {
                    self.move_to(target, cx);
                }
                cx.stop_propagation();
            }
            "home" => {
                if mods.shift {
                    self.select_to(0, cx);
                } else {
                    self.move_to(0, cx);
                }
                cx.stop_propagation();
            }
            "end" => {
                let len = self.value.len();
                if mods.shift {
                    self.select_to(len, cx);
                } else {
                    self.move_to(len, cx);
                }
                cx.stop_propagation();
            }
            _ => {}
        }
    }

    fn index_for_mouse(&self, pos: Point<Pixels>) -> usize {
        if self.value.is_empty() {
            return 0;
        }
        let (Some(bounds), Some(layout)) = (&self.last_bounds, &self.last_layout) else {
            return 0;
        };
        if pos.y < bounds.top() {
            return 0;
        }
        if pos.y > bounds.bottom() {
            return self.value.len();
        }
        layout.closest_index_for_x(pos.x - bounds.left())
    }

    fn on_mouse_down(&mut self, event: &MouseDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        cx.stop_propagation();
        self.focus_handle.focus(window, cx);
        self.is_selecting = true;
        let idx = self.index_for_mouse(event.position);
        if event.click_count == 2 {
            self.select_all_text(cx);
        } else if event.modifiers.shift {
            self.select_to(idx, cx);
        } else {
            self.move_to(idx, cx);
        }
    }

    fn on_mouse_move(&mut self, event: &MouseMoveEvent, _window: &mut Window, cx: &mut Context<Self>) {
        if self.is_selecting {
            let idx = self.index_for_mouse(event.position);
            self.select_to(idx, cx);
        }
    }

    fn on_mouse_up(&mut self, _: &MouseUpEvent, _window: &mut Window, _cx: &mut Context<Self>) {
        self.is_selecting = false;
    }

    fn offset_from_utf16(&self, utf16_idx: usize) -> usize {
        let mut count = 0usize;
        for (byte_idx, ch) in self.value.char_indices() {
            if count >= utf16_idx {
                return byte_idx;
            }
            count += ch.len_utf16();
        }
        self.value.len()
    }

    fn offset_to_utf16(&self, byte_idx: usize) -> usize {
        let byte_idx = byte_idx.min(self.value.len());
        self.value[..byte_idx].chars().map(|c| c.len_utf16()).sum()
    }

    fn range_from_utf16(&self, r: &Range<usize>) -> Range<usize> {
        self.offset_from_utf16(r.start)..self.offset_from_utf16(r.end)
    }

    fn range_to_utf16(&self, r: &Range<usize>) -> Range<usize> {
        self.offset_to_utf16(r.start)..self.offset_to_utf16(r.end)
    }
}

impl Focusable for TextField {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl EntityInputHandler for TextField {
    fn text_for_range(
        &mut self,
        range_utf16: Range<usize>,
        actual_range: &mut Option<Range<usize>>,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<String> {
        let range = self.range_from_utf16(&range_utf16);
        actual_range.replace(self.range_to_utf16(&range));
        Some(self.value[range].to_owned())
    }

    fn selected_text_range(
        &mut self,
        _ignore_disabled_input: bool,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<UTF16Selection> {
        Some(UTF16Selection {
            range: self.range_to_utf16(&self.selected_range),
            reversed: self.selection_reversed,
        })
    }

    fn marked_text_range(
        &self,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<Range<usize>> {
        self.marked_range.as_ref().map(|r| self.range_to_utf16(r))
    }

    fn unmark_text(&mut self, _window: &mut Window, _cx: &mut Context<Self>) {
        self.marked_range = None;
    }

    fn replace_text_in_range(
        &mut self,
        range_utf16: Option<Range<usize>>,
        new_text: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let range = range_utf16
            .as_ref()
            .map(|r| self.range_from_utf16(r))
            .or_else(|| self.marked_range.clone())
            .unwrap_or_else(|| self.selected_range.clone());

        let start = range.start.min(self.value.len());
        let end = range.end.min(self.value.len()).max(start);
        self.value = format!("{}{}{}", &self.value[..start], new_text, &self.value[end..]);
        let cursor = start + new_text.len();
        self.selected_range = cursor..cursor;
        self.marked_range = None;
        self.notify_change(window, cx);
        cx.notify();
    }

    fn replace_and_mark_text_in_range(
        &mut self,
        range_utf16: Option<Range<usize>>,
        new_text: &str,
        new_selected_range_utf16: Option<Range<usize>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let range = range_utf16
            .as_ref()
            .map(|r| self.range_from_utf16(r))
            .or_else(|| self.marked_range.clone())
            .unwrap_or_else(|| self.selected_range.clone());

        let start = range.start.min(self.value.len());
        let end = range.end.min(self.value.len()).max(start);
        self.value = format!("{}{}{}", &self.value[..start], new_text, &self.value[end..]);

        if !new_text.is_empty() {
            self.marked_range = Some(start..start + new_text.len());
        } else {
            self.marked_range = None;
        }

        self.selected_range = new_selected_range_utf16
            .as_ref()
            .map(|r| self.range_from_utf16(r))
            .map(|r| (start + r.start)..(start + r.end))
            .unwrap_or_else(|| (start + new_text.len())..(start + new_text.len()));

        self.notify_change(window, cx);
        cx.notify();
    }

    fn bounds_for_range(
        &mut self,
        range_utf16: Range<usize>,
        bounds: Bounds<Pixels>,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<Bounds<Pixels>> {
        let layout = self.last_layout.as_ref()?;
        let range = self.range_from_utf16(&range_utf16);
        Some(Bounds::from_corners(
            point(bounds.left() + layout.x_for_index(range.start), bounds.top()),
            point(bounds.left() + layout.x_for_index(range.end), bounds.bottom()),
        ))
    }

    fn character_index_for_point(
        &mut self,
        point: Point<Pixels>,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<usize> {
        let layout = self.last_layout.as_ref()?;
        let bounds = self.last_bounds?;
        let idx = layout.closest_index_for_x(point.x - bounds.left());
        Some(self.offset_to_utf16(idx))
    }
}

struct TextCanvas {
    entity: Entity<TextField>,
    pal: ThemePalette,
}

struct Prepaint {
    line: Option<ShapedLine>,
    cursor: Option<PaintQuad>,
    selection: Option<PaintQuad>,
}

impl gpui::Element for TextCanvas {
    type RequestLayoutState = ();
    type PrepaintState = Prepaint;

    fn id(&self) -> Option<ElementId> {
        None
    }

    fn source_location(&self) -> Option<&'static core::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _id: Option<&gpui::GlobalElementId>,
        _inspector_id: Option<&gpui::InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, Self::RequestLayoutState) {
        let mut style = Style::default();
        style.size.width = gpui::relative(1.0).into();
        style.size.height = window.line_height().into();
        (window.request_layout(style, [], cx), ())
    }

    fn prepaint(
        &mut self,
        _id: Option<&gpui::GlobalElementId>,
        _inspector_id: Option<&gpui::InspectorElementId>,
        bounds: Bounds<Pixels>,
        _req: &mut Self::RequestLayoutState,
        window: &mut Window,
        cx: &mut App,
    ) -> Self::PrepaintState {
        let field = self.entity.read(cx);
        let font_size = window.text_style().font_size.to_pixels(window.rem_size());
        let text = if field.value.is_empty() {
            field.placeholder.clone()
        } else {
            SharedString::from(field.value.clone())
        };
        let color: Hsla = if field.value.is_empty() {
            self.pal.text_subtle
        } else {
            self.pal.text
        };

        let mut style = window.text_style();
        style.font_family = UI_FONT.into();
        style.font_weight = crate::theme::FW_MEDIUM;
        style.font_features = ui_font_features();

        let run = TextRun {
            len: text.len(),
            font: style.font(),
            color,
            background_color: None,
            underline: None,
            strikethrough: None,
        };
        let line = window.text_system().shape_line(text, font_size, &[run], None);

        let cursor_pos = field.cursor_offset().min(field.value.len());
        let selection = if !field.selected_range.is_empty() && !field.value.is_empty() {
            let x1 = line.x_for_index(field.selected_range.start);
            let x2 = line.x_for_index(field.selected_range.end);
            Some(fill(
                Bounds::from_corners(
                    point(bounds.left() + x1, bounds.top()),
                    point(bounds.left() + x2, bounds.bottom()),
                ),
                self.pal.selection,
            ))
        } else {
            None
        };

        let cursor = if field.selected_range.is_empty() {
            let x = if field.value.is_empty() {
                px(0.0)
            } else {
                line.x_for_index(cursor_pos)
            };
            Some(fill(
                Bounds::new(
                    point(bounds.left() + x, bounds.top() + px(1.0)),
                    size(px(1.5), (bounds.size.height - px(2.0)).max(px(10.0))),
                ),
                self.pal.accent,
            ))
        } else {
            None
        };

        Prepaint {
            line: Some(line),
            cursor,
            selection,
        }
    }

    fn paint(
        &mut self,
        _id: Option<&gpui::GlobalElementId>,
        _inspector_id: Option<&gpui::InspectorElementId>,
        bounds: Bounds<Pixels>,
        _req: &mut Self::RequestLayoutState,
        prepaint: &mut Self::PrepaintState,
        window: &mut Window,
        cx: &mut App,
    ) {
        let fh = self.entity.read(cx).focus_handle.clone();
        window.handle_input(
            &fh,
            ElementInputHandler::new(bounds, self.entity.clone()),
            cx,
        );
        if let Some(sel) = prepaint.selection.take() {
            window.paint_quad(sel);
        }
        if let Some(line) = prepaint.line.take() {
            let _ = line.paint(
                bounds.origin,
                window.line_height(),
                gpui::TextAlign::Left,
                None,
                window,
                cx,
            );
            self.entity.update(cx, |this, _| {
                this.last_layout = Some(line);
                this.last_bounds = Some(bounds);
            });
        }
        if fh.is_focused(window) {
            if let Some(cursor) = prepaint.cursor.take() {
                window.paint_quad(cursor);
            }
        }
    }
}

impl Render for TextField {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let pal = ThemePalette::current();
        let focused = self.focus_handle.is_focused(window);

        div()
            .id("lumen-text-field")
            .track_focus(&self.focus_handle)
            .cursor(CursorStyle::IBeam)
            .w_full()
            .h(scaled_px(30.0))
            .px(scaled_px(9.0))
            .flex()
            .items_center()
            .rounded(scaled_px(6.0))
            .bg(if focused { pal.surface } else { pal.input_bg })
            .border_1()
            .border_color(if focused { pal.accent } else { pal.line })
            .text_size(scaled_px(13.0))
            .overflow_hidden()
            .on_key_down(cx.listener(Self::on_key_down))
            .on_mouse_down(MouseButton::Left, cx.listener(Self::on_mouse_down))
            .on_mouse_move(cx.listener(Self::on_mouse_move))
            .on_mouse_up(MouseButton::Left, cx.listener(Self::on_mouse_up))
            .child(TextCanvas {
                entity: cx.entity().clone(),
                pal,
            })
    }
}
