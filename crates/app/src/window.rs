use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use gpui::{
    Animation, AnimationExt as _, AnyElement, Context, ExternalPaths, FocusHandle, Focusable,
    InteractiveElement, IntoElement, KeyDownEvent, MouseButton, ObjectFit, ParentElement,
    ScrollStrategy, SharedString, StatefulInteractiveElement, Styled, TitlebarOptions, Window,
    WindowBounds, WindowControlArea, WindowDecorations, WindowOptions, div, ease_out_quint, img,
    prelude::*, px, size, uniform_list,
};
use lumen_core::compare::DiffKind;
use lumen_core::format::{format_duration_ms, format_size, format_timestamp_ms};
use lumen_core::history::Location;
use lumen_core::rename::{CaseMode, RenameInput, RenameMode, RenamePreviewItem, RenameSpec, plan_rename_steps, preview_rename};
use lumen_core::undo::UndoableAction;
use lumen_core::workspace::{FavoriteItem, FolderViewPref, SavedTab, SavedWorkspace, ThemeMode};
use lumen_core::{AspectFilter, ColorTag, Entry, FileCategory, SortDir, SortKey, ViewMode};
use lumen_index::SearchQuery;
use lumen_platform::clipboard::{copy_text_to_clipboard, read_files_from_clipboard, write_files_to_clipboard};
use lumen_platform::drives::{DriveKind, eject_drive, is_same_volume, list_drives};
use lumen_platform::foldersize::{analyze_directory_space, compute_folder_size};
use lumen_platform::listing::{entry_from_path, list_dir_batched};
use lumen_platform::ole_drag::{
    DragVisualInfo, cursor_outside_window, is_external_drag_active,
    start_external_file_drag_deferred, take_finished_drag_dropped_paths,
    take_finished_drag_moved_paths,
};
use lumen_platform::recycle::{
    delete_bin_item_permanently, delete_permanently, empty_recycle_bin, list_recycle_bin_items,
    move_to_recycle_bin, restore_bin_item, restore_fast_recycled,
};
use lumen_platform::shell::{
    apply_window_theme_and_backdrop, find_locking_processes, grant_directory_access,
    is_registered_as_default_explorer, open_terminal_in, open_with_default_app, open_with_dialog,
    set_default_explorer, show_native_context_menu, system_prefers_dark_mode,
};
use lumen_platform::thumbs::{
    extract_shell_icon, load_cloud_cached_thumbnail, load_cloud_thumbnail, load_preview_image,
    load_preview_image_from_bytes, load_thumbnail_bgra, read_media_metadata,
    read_media_metadata_safe,
};
use lumen_platform::transfer::{
    ConflictAction, TransferControl, TransferOp, build_transfer_plan, detect_conflicts,
    execute_transfer,
};
use lumen_platform::media_player::NativeMediaPlayer;
use lumen_platform::updater::UpdateStatus;
use lumen_ui::theme::{
    FW_MEDIUM, FW_SEMIBOLD, ThemePalette, UI_FONT, hex, scaled_px, set_dark_active, set_scale_pct,
};
use lumen_ui::{
    ButtonTone, TextField, UiIcon, action_button, empty_state, hairline_h, hairline_v, icon_btn,
    icon_svg_btn, toolbar_chip, ui_font_features, ui_icon,
};
use raw_window_handle::HasWindowHandle;
use sha2::{Digest, Sha256};

use crate::commands::CommandId;
use crate::dialog_views::render_active_dialog;
use crate::dialogs::{DialogInputs, DialogKind, compute_treemap_rects, recompute_batch_rename};
use crate::preview::{
    MediaScrubSource, PreviewContent, PreviewExtraHooks, PreviewImageHooks, PreviewMediaHooks,
    PreviewMediaState, PreviewState, load_preview_sync, render_preview_body,
};
use crate::settings::AppSettings;
use crate::state::{
    ActiveTransferJob, BoundedPreviewCache, ColumnNode, PaneSide, PaneState, SharedServices,
    TabState, bgra_to_render_image, build_archive_entries_for_dir, rgba_to_render_image,
};

fn favorite_place_icon(name: &str, path: &Path, pal: &ThemePalette) -> (UiIcon, gpui::Hsla) {
    static KNOWN: std::sync::OnceLock<Vec<(&'static str, PathBuf)>> = std::sync::OnceLock::new();
    let known = KNOWN.get_or_init(|| {
        lumen_platform::drives::system_quick_places()
            .into_iter()
            .map(|q| (q.id, q.path))
            .collect()
    });
    let matched_id = known
        .iter()
        .find(|(_, p)| p == path)
        .map(|(id, _)| *id)
        .or_else(|| match name {
            "桌面" | "Desktop" => Some("desktop"),
            "下载" | "Downloads" => Some("downloads"),
            "文档" | "Documents" => Some("documents"),
            "图片" | "Pictures" => Some("pictures"),
            "视频" | "Videos" => Some("videos"),
            "音乐" | "Music" => Some("music"),
            _ => None,
        });
    match matched_id {
        Some("desktop") => (UiIcon::Desktop, pal.accent),
        Some("downloads") => (UiIcon::Downloads, pal.accent),
        Some("documents") => (UiIcon::Documents, pal.accent),
        Some("pictures") => (UiIcon::Pictures, pal.accent),
        Some("videos") => (UiIcon::Videos, pal.accent),
        Some("music") => (UiIcon::Music, pal.accent),
        _ => (UiIcon::Folder, pal.category_color(FileCategory::Folder)),
    }
}

#[derive(Clone)]
pub struct ContextMenuState {
    pub x: f32,
    pub y: f32,
    pub target_entries: Vec<Entry>,
    pub dir_path: Option<PathBuf>,
    pub is_recycle_bin: bool,
}

#[derive(Clone)]
pub struct ToastMsg {
    pub id: u64,
    pub text: String,
    pub is_error: bool,
}

pub struct LumenWindow {
    pub focus_handle: FocusHandle,
    pub services: SharedServices,
    pub tabs: Vec<TabState>,
    pub active_tab: usize,
    pub closed_tabs: Vec<Location>,
    pub preview: PreviewState,
    pub dialog: Option<DialogKind>,
    pub dialog_inputs: DialogInputs,
    pub address_editing: bool,
    pub address_field: gpui::Entity<TextField>,
    pub filter_field: gpui::Entity<TextField>,
    pub inline_rename_target: Option<PathBuf>,
    pub inline_rename_field: gpui::Entity<TextField>,
    pub context_menu: Option<ContextMenuState>,
    pub tools_menu_open: bool,
    pub filter_bar_open: bool,
    pub shelf_open: bool,
    pub shelf_forced_open: bool,
    pub toast: Option<ToastMsg>,
    pub bounds_save_pending: bool,
    bounds_armed_at: Instant,
    marquee: Option<MarqueeState>,
    splitter: Option<ActiveSplitter>,
    preview_pan_drag: Option<(gpui::Point<gpui::Pixels>, (f32, f32))>,
    media_scrubbing: Option<MediaScrubSource>,
    active_media: Option<Arc<NativeMediaPlayer>>,
    active_media_path: Option<PathBuf>,
    active_media_gen: u64,
    active_media_quicklook: bool,
    active_media_polling: bool,
    last_vp_h: f32,
    columns_preview_offset: f32,
    item_mouse_down_consumed: bool,
    spring_hover: Option<(SpringTarget, u64)>,
    spring_gen: u64,
    ui_refresh_pending: bool,
    dialog_jump_dirty: AtomicBool,
    ppt_media_cache: Vec<((PathBuf, String), crate::preview::MdImageAsset)>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum SplitterTarget {
    Sidebar,
    Preview,
    ColModified,
    ColKind,
    ColMedia,
    ColSize,
}

#[derive(Clone, Copy)]
struct ActiveSplitter {
    target: SplitterTarget,
    start_x: f32,
    start_w: f32,
}

#[derive(Clone, PartialEq, Eq)]
enum SpringTarget {
    Dir {
        side: PaneSide,
        col_idx: Option<usize>,
        path: PathBuf,
    },
    Loc {
        side: PaneSide,
        loc: Location,
    },
}

fn render_tag_dots(tags: &[ColorTag], dot_px: f32) -> Option<AnyElement> {
    if tags.is_empty() {
        return None;
    }
    Some(
        div()
            .flex()
            .items_center()
            .flex_shrink_0()
            .gap(scaled_px(2.0))
            .children(tags.iter().take(3).map(|&t| {
                div()
                    .w(scaled_px(dot_px))
                    .h(scaled_px(dot_px))
                    .rounded_full()
                    .bg(hex(t.hex_color()))
            }))
            .into_any_element(),
    )
}

#[derive(Clone)]
struct MarqueeState {
    side: PaneSide,
    view_mode: ViewMode,
    col_idx: Option<usize>,
    anchor: gpui::Point<gpui::Pixels>,
    current: gpui::Point<gpui::Pixels>,
    base_selection: HashSet<PathBuf>,
}

#[derive(Clone)]
struct DraggedPaths {
    paths: Vec<PathBuf>,
    from_shelf: bool,
    primary_category: FileCategory,
    preview_thumb: Option<Arc<gpui::RenderImage>>,
}

struct DragBadge {
    label: SharedString,
    sublabel: Option<SharedString>,
    count: usize,
    category: FileCategory,
    thumb: Option<Arc<gpui::RenderImage>>,
    pal: ThemePalette,
}

impl gpui::Render for DragBadge {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let icon_el = if let Some(ri) = self.thumb.clone() {
            img(gpui::ImageSource::Render(ri))
                .w(scaled_px(28.0))
                .h(scaled_px(28.0))
                .rounded(scaled_px(4.0))
                .object_fit(ObjectFit::Contain)
                .into_any_element()
        } else {
            let ext = lumen_core::entry::split_extension(
                &self.label,
                self.category == FileCategory::Folder,
            );
            lumen_ui::entry_type_icon(&self.label, ext, self.category, 22.0, &self.pal)
        };

        div()
            .px(scaled_px(9.0))
            .py(scaled_px(6.0))
            .rounded(scaled_px(8.0))
            .bg(self.pal.elevated)
            .border_1()
            .border_color(self.pal.accent)
            .flex()
            .items_center()
            .gap(scaled_px(8.0))
            .child(
                div()
                    .relative()
                    .w(scaled_px(34.0))
                    .h(scaled_px(34.0))
                    .flex_shrink_0()
                    .rounded(scaled_px(6.0))
                    .bg(self.pal.input_bg)
                    .border_1()
                    .border_color(self.pal.line)
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(icon_el)
                    .when(self.count > 1, |d| {
                        d.child(
                            div()
                                .absolute()
                                .top(scaled_px(-5.0))
                                .right(scaled_px(-5.0))
                                .min_w(scaled_px(18.0))
                                .h(scaled_px(18.0))
                                .px(scaled_px(5.0))
                                .rounded(scaled_px(9.0))
                                .bg(self.pal.accent)
                                .text_size(scaled_px(10.0))
                                .font_weight(FW_SEMIBOLD)
                                .text_color(self.pal.on_accent)
                                .flex()
                                .items_center()
                                .justify_center()
                                .whitespace_nowrap()
                                .child(self.count.to_string()),
                        )
                    }),
            )
            .child(
                div()
                    .min_w_0()
                    .max_w(scaled_px(210.0))
                    .flex()
                    .flex_col()
                    .gap(scaled_px(1.0))
                    .child(
                        div()
                            .truncate()
                            .whitespace_nowrap()
                            .text_size(scaled_px(12.0))
                            .font_weight(FW_MEDIUM)
                            .text_color(self.pal.text)
                            .child(self.label.clone()),
                    )
                    .when_some(self.sublabel.clone(), |d, sub| {
                        d.child(
                            div()
                                .truncate()
                                .whitespace_nowrap()
                                .text_size(scaled_px(10.0))
                                .text_color(self.pal.text_muted)
                                .child(sub),
                        )
                    }),
            )
    }
}

fn default_drop_op(sources: &[PathBuf], dest_dir: &Path) -> TransferOp {
    if sources
        .first()
        .is_some_and(|src| is_same_volume(src, dest_dir))
    {
        TransferOp::Move
    } else {
        TransferOp::Copy
    }
}

fn drag_paths_for(entry_path: &Path, selection: &HashSet<PathBuf>) -> Vec<PathBuf> {
    if selection.contains(entry_path) && selection.len() > 1 {
        let mut out = Vec::with_capacity(selection.len());
        out.push(entry_path.to_path_buf());
        for p in selection {
            if p != entry_path {
                out.push(p.clone());
            }
        }
        out
    } else {
        vec![entry_path.to_path_buf()]
    }
}

fn make_dragged_paths(
    entry_path: &Path,
    category: FileCategory,
    preview_thumb: Option<Arc<gpui::RenderImage>>,
    selection: &HashSet<PathBuf>,
    from_shelf: bool,
) -> DraggedPaths {
    DraggedPaths {
        paths: drag_paths_for(entry_path, selection),
        from_shelf,
        primary_category: category,
        preview_thumb,
    }
}

fn build_drag_badge(dp: &DraggedPaths, pal: ThemePalette, cx: &mut gpui::App) -> gpui::Entity<DragBadge> {
    let count = dp.paths.len().max(1);
    let first_name = dp
        .paths
        .first()
        .and_then(|p| p.file_name())
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| "文件".to_owned());
    let (label, sublabel): (SharedString, Option<SharedString>) = if count > 1 {
        (
            format!("拖动 {count} 个项目").into(),
            Some(first_name.into()),
        )
    } else {
        (first_name.into(), None)
    };
    let thumb = dp.preview_thumb.clone().or_else(|| {
        dp.paths
            .first()
            .filter(|p| p.exists())
            .and_then(|p| extract_shell_icon(p, 40))
            .and_then(|rgba| crate::state::rgba_to_render_image(&rgba))
    });
    cx.new(|_| DragBadge {
        label,
        sublabel,
        count,
        category: dp.primary_category,
        thumb,
        pal,
    })
}

impl Focusable for LumenWindow {
    fn focus_handle(&self, _: &gpui::App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl LumenWindow {
    pub fn new(
        initial_paths: Vec<PathBuf>,
        settings: AppSettings,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let mut services = SharedServices::new(settings);
        let focus_handle = cx.focus_handle();

        let address_field = cx.new(|cx| TextField::new(cx, "输入路径、%APPDATA% 或 cmd / pwsh / wt…"));
        let filter_field = cx.new(|cx| TextField::new(cx, "搜索当前或回车全盘 (Ctrl+F)"));
        let inline_rename_field = cx.new(|cx| TextField::new(cx, ""));

        let palette_query = cx.new(|cx| TextField::new(cx, "搜索命令或快捷键…"));
        let new_item_name = cx.new(|cx| TextField::new(cx, "输入名称…"));
        let workspace_name = cx.new(|cx| TextField::new(cx, "输入工作区名称…"));
        let rename_find = cx.new(|cx| TextField::new(cx, "查找内容…"));
        let rename_replace = cx.new(|cx| TextField::new(cx, "替换为…"));
        let rename_pattern = cx.new(|cx| TextField::new(cx, "{name}_{n:03}"));
        let rename_prefix = cx.new(|cx| TextField::new(cx, "前缀…"));
        let rename_suffix = cx.new(|cx| TextField::new(cx, "后缀…"));

        let win_entity = cx.entity().clone();
        address_field.update(cx, |tf, _| {
            let ent = win_entity.clone();
            tf.set_on_submit(move |val, window, cx| {
                let txt = val.to_owned();
                ent.update(cx, |this, cx| {
                    this.address_editing = false;
                    this.submit_address(&txt, window, cx);
                });
            });
            let ent2 = win_entity.clone();
            tf.set_on_escape(move |window, cx| {
                ent2.update(cx, |this, cx| {
                    this.address_editing = false;
                    this.focus_handle.focus(window, cx);
                    cx.notify();
                });
            });
        });

        filter_field.update(cx, |tf, _| {
            let ent = win_entity.clone();
            tf.set_on_change(move |val, _w, cx| {
                let q = val.to_owned();
                ent.update(cx, |this, cx| {
                    this.apply_filter_query(&q, cx);
                });
            });
            let ent2 = win_entity.clone();
            tf.set_on_submit(move |val, window, cx| {
                let q = val.trim().to_owned();
                ent2.update(cx, |this, cx| {
                    if !q.is_empty() {
                        this.run_global_search(&q, cx);
                    }
                    this.focus_handle.focus(window, cx);
                });
            });
            let ent3 = win_entity.clone();
            tf.set_on_escape(move |window, cx| {
                ent3.update(cx, |this, cx| {
                    this.filter_field.update(cx, |f, cx| f.set_text("", cx));
                    this.apply_filter_query("", cx);
                    this.focus_handle.focus(window, cx);
                });
            });
        });

        inline_rename_field.update(cx, |tf, _| {
            let ent = win_entity.clone();
            tf.set_on_submit(move |val, window, cx| {
                let new_name = val.to_owned();
                ent.update(cx, |this, cx| {
                    this.commit_inline_rename(&new_name, window, cx);
                });
            });
            let ent2 = win_entity.clone();
            tf.set_on_escape(move |window, cx| {
                ent2.update(cx, |this, cx| {
                    this.inline_rename_target = None;
                    this.focus_handle.focus(window, cx);
                    cx.notify();
                });
            });
        });

        new_item_name.update(cx, |tf, _| {
            let ent = win_entity.clone();
            tf.set_on_submit(move |val, _, cx| {
                let name = val.trim().to_owned();
                ent.update(cx, |this, cx| {
                    if let Some(DialogKind::NewItem { is_dir, parent }) = this.dialog.take() {
                        this.create_new_entry(&parent, &name, is_dir, cx);
                    }
                });
            });
        });

        workspace_name.update(cx, |tf, _| {
            let ent = win_entity.clone();
            tf.set_on_submit(move |val, _, cx| {
                let name = val.trim().to_owned();
                ent.update(cx, |this, cx| {
                    this.dialog = None;
                    this.save_current_workspace(&name, cx);
                });
            });
        });

        for rf in [&rename_find, &rename_replace, &rename_pattern, &rename_prefix, &rename_suffix] {
            let ent = win_entity.clone();
            rf.update(cx, |tf, _| {
                tf.set_on_change(move |_, _, cx| {
                    ent.update(cx, |this, cx| {
                        if let Some(mut d) = this.dialog.take() {
                            recompute_batch_rename(&mut d, &this.dialog_inputs, cx);
                            this.dialog = Some(d);
                            cx.notify();
                        }
                    });
                });
            });
        }

        let mut tabs = Vec::new();
        if !initial_paths.is_empty() {
            for p in initial_paths {
                let id = services.alloc_id();
                let (open_dir, select_target) = if p.is_file() {
                    (
                        p.parent().map(PathBuf::from).unwrap_or_else(|| p.clone()),
                        Some(p),
                    )
                } else {
                    (p, None)
                };
                let loc = Location::Path(open_dir);
                let mut left_pane = PaneState::new(loc, &services.settings);
                if let Some(target_file) = select_target {
                    left_pane.selection.insert(target_file);
                }
                tabs.push(TabState {
                    id,
                    pinned: false,
                    custom_title: None,
                    left: left_pane,
                    right: None,
                    active_side: PaneSide::Left,
                    compare_active: false,
                });
            }
        } else if services.settings.restore_last_session && !services.settings.last_tabs.is_empty() {
            for st in services.settings.last_tabs.clone() {
                let id = services.alloc_id();
                let left_loc = parse_saved_location(&st.left_path);
                let right = st
                    .right_path
                    .map(|rp| PaneState::new(parse_saved_location(&rp), &services.settings));
                tabs.push(TabState {
                    id,
                    pinned: st.pinned,
                    custom_title: st.custom_title,
                    left: PaneState::new(left_loc, &services.settings),
                    right,
                    active_side: PaneSide::Left,
                    compare_active: false,
                });
            }
        }

        if tabs.is_empty() {
            let id = services.alloc_id();
            tabs.push(TabState {
                id,
                pinned: false,
                custom_title: None,
                left: PaneState::new(Location::Home, &services.settings),
                right: None,
                active_side: PaneSide::Left,
                compare_active: false,
            });
        }

        let mut win = Self {
            focus_handle,
            services,
            tabs,
            active_tab: 0,
            closed_tabs: Vec::new(),
            preview: PreviewState::default(),
            dialog: None,
            dialog_inputs: DialogInputs {
                palette_query,
                new_item_name,
                workspace_name,
                rename_find,
                rename_replace,
                rename_pattern,
                rename_prefix,
                rename_suffix,
            },
            address_editing: false,
            address_field,
            filter_field,
            inline_rename_target: None,
            inline_rename_field,
            context_menu: None,
            tools_menu_open: false,
            filter_bar_open: false,
            shelf_open: true,
            shelf_forced_open: false,
            toast: None,
            bounds_save_pending: false,
            bounds_armed_at: Instant::now() + Duration::from_millis(1200),
            marquee: None,
            splitter: None,
            preview_pan_drag: None,
            media_scrubbing: None,
            active_media: None,
            active_media_path: None,
            active_media_gen: 0,
            active_media_quicklook: false,
            active_media_polling: false,
            last_vp_h: 900.0,
            columns_preview_offset: 0.0,
            item_mouse_down_consumed: false,
            spring_hover: None,
            spring_gen: 0,
            ui_refresh_pending: false,
            dialog_jump_dirty: AtomicBool::new(true),
            ppt_media_cache: Vec::new(),
        };

        win.services.settings.preview_open = true;
        win.apply_theme_and_scale(window);
        win.sync_dialog_jump_snapshot();
        let tab_count = win.tabs.len();
        for idx in 0..tab_count {
            win.reload_pane(idx, PaneSide::Left, cx);
            if win.tabs[idx].right.is_some() {
                win.reload_pane(idx, PaneSide::Right, cx);
            }
        }
        win.focus_handle.focus(window, cx);
        cx.observe_window_activation(window, |this, window, cx| {
            if window.is_window_active() {
                if !this.address_editing
                    && this.inline_rename_target.is_none()
                    && this.dialog.is_none()
                    && window.focused(cx).is_none()
                {
                    this.focus_handle.focus(window, cx);
                }
                this.soft_refresh_active_tab(cx);
            }
        })
        .detach();
        win
    }

    pub fn apply_theme_and_scale(&self, window: &mut Window) {
        let dark = match self.services.settings.theme {
            ThemeMode::Light => false,
            ThemeMode::Dark => true,
            ThemeMode::System => system_prefers_dark_mode(),
        };
        set_dark_active(dark);
        set_scale_pct(self.services.settings.scale_pct);
        if let Ok(handle) = HasWindowHandle::window_handle(window) {
            if let raw_window_handle::RawWindowHandle::Win32(h) = handle.as_raw() {
                apply_window_theme_and_backdrop(h.hwnd.get(), dark, self.services.settings.use_mica);
            }
        }
        if self.dialog_jump_dirty.swap(false, Ordering::Relaxed) {
            self.sync_dialog_jump_snapshot();
        }
    }

    pub fn mark_dialog_jump_dirty(&self) {
        self.dialog_jump_dirty.store(true, Ordering::Relaxed);
    }

    pub fn sync_dialog_jump_snapshot(&self) {
        self.dialog_jump_dirty.store(false, Ordering::Relaxed);
        fn pane_effective_dir(pane: &PaneState) -> Option<PathBuf> {
            if pane.view_mode == ViewMode::Columns {
                if let Some(col) = pane.columns.get(pane.active_col) {
                    return Some(col.dir.clone());
                }
            }
            pane.location.as_path().cloned()
        }

        let dark_mode = ThemePalette::current().dark;

        let active_tab = self.active_tab_ref();
        let mut candidates: Vec<PathBuf> = Vec::new();
        if let Some(d) = pane_effective_dir(active_tab.active_pane()) {
            candidates.push(d);
        }
        let other = match active_tab.active_side {
            PaneSide::Left => active_tab.right.as_ref(),
            PaneSide::Right => Some(&active_tab.left),
        };
        if let Some(op) = other {
            if let Some(d) = pane_effective_dir(op) {
                candidates.push(d);
            }
        }
        for (idx, t) in self.tabs.iter().enumerate() {
            if idx == self.active_tab {
                continue;
            }
            if let Some(d) = pane_effective_dir(t.active_pane()) {
                candidates.push(d);
            }
        }
        if candidates.is_empty() {
            if let Some(fav) = self.services.settings.favorites.first() {
                candidates.push(fav.path.clone());
            }
        }

        let primary = candidates.first().cloned();
        let tabs = candidates.into_iter().skip(1).collect();
        self.services
            .dialog_jump
            .update_snapshot(lumen_platform::dialog_jump::DialogJumpSnapshot {
                enabled: self.services.settings.dialog_quick_jump,
                dark_mode,
                primary,
                tabs,
            });
    }

    pub fn save_session(&mut self) {
        self.services.settings.last_tabs = self
            .tabs
            .iter()
            .map(|t| SavedTab {
                left_path: t.left.location.address_text(),
                right_path: t.right.as_ref().map(|r| r.location.address_text()),
                pinned: t.pinned,
                custom_title: t.custom_title.clone(),
            })
            .collect();
        self.mark_dialog_jump_dirty();
        let _ = self.services.settings.save();
    }

    pub fn active_tab_ref(&self) -> &TabState {
        &self.tabs[self.active_tab.min(self.tabs.len().saturating_sub(1))]
    }

    pub fn active_tab_mut(&mut self) -> &mut TabState {
        let idx = self.active_tab.min(self.tabs.len().saturating_sub(1));
        &mut self.tabs[idx]
    }

    pub fn active_pane(&self) -> &PaneState {
        self.active_tab_ref().active_pane()
    }

    pub fn active_pane_mut(&mut self) -> &mut PaneState {
        self.active_tab_mut().active_pane_mut()
    }

    pub fn push_toast(&mut self, text: impl Into<String>, cx: &mut Context<Self>) {
        self.push_toast_kind(text, false, cx);
    }

    pub fn push_error(&mut self, text: impl Into<String>, cx: &mut Context<Self>) {
        self.push_toast_kind(text, true, cx);
    }

    fn push_toast_kind(&mut self, text: impl Into<String>, is_error: bool, cx: &mut Context<Self>) {
        let id = self.services.alloc_id();
        self.toast = Some(ToastMsg {
            id,
            text: text.into(),
            is_error,
        });
        cx.notify();
        cx.spawn(async move |weak, cx| {
            cx.background_executor().timer(Duration::from_secs(3)).await;
            let _ = weak.update(cx, |this, cx| {
                if this.toast.as_ref().is_some_and(|t| t.id == id) {
                    this.toast = None;
                    cx.notify();
                }
            });
        })
        .detach();
    }

    pub fn navigate_active(&mut self, loc: Location, push_history: bool, cx: &mut Context<Self>) {
        let tab_idx = self.active_tab;
        let side = self.active_tab_ref().active_side;
        self.navigate_pane(tab_idx, side, loc, push_history, cx);
    }

    pub fn navigate_pane(
        &mut self,
        tab_idx: usize,
        side: PaneSide,
        loc: Location,
        push_history: bool,
        cx: &mut Context<Self>,
    ) {
        if tab_idx >= self.tabs.len() {
            return;
        }
        let pref = loc
            .as_path()
            .and_then(|p| self.services.settings.folder_prefs.get(&p.to_string_lossy().to_lowercase()))
            .cloned();

        let tab = &mut self.tabs[tab_idx];
        let pane = match side {
            PaneSide::Right => tab.right.as_mut().unwrap_or(&mut tab.left),
            PaneSide::Left => &mut tab.left,
        };
        pane.location = loc.clone();
        pane.expanded_dirs.clear();
        pane.expanded_children.clear();
        pane.expanded_loading.clear();
        pane.detail_rows = Arc::new(Vec::new());
        if push_history {
            pane.history.push(loc);
        }
        pane.filter.query.clear();
        pane.filter.category = None;
        pane.filter.aspect = AspectFilter::All;
        if let Some(pf) = pref {
            pane.sort = pf.sort;
            pane.grid_size = pf.grid_size;
        }
        self.filter_field.update(cx, |f, cx| f.set_text("", cx));
        self.reload_pane(tab_idx, side, cx);
        self.save_session();
    }

    pub fn reload_pane(&mut self, tab_idx: usize, side: PaneSide, cx: &mut Context<Self>) {
        if tab_idx >= self.tabs.len() {
            return;
        }
        let tab_id = self.tabs[tab_idx].id;
        let pane = match side {
            PaneSide::Right => match self.tabs[tab_idx].right.as_mut() {
                Some(r) => r,
                None => return,
            },
            PaneSide::Left => &mut self.tabs[tab_idx].left,
        };

        pane.cancel_flag.store(true, Ordering::Relaxed);
        pane.generation += 1;
        let req_gen = pane.generation;
        let cancel = Arc::new(AtomicBool::new(false));
        pane.cancel_flag = cancel.clone();
        pane.error = None;
        let loc = pane.location.clone();
        if !matches!(loc, Location::Path(_)) {
            pane.watcher = None;
        }
        match loc {
            Location::Home => {
                pane.raw_entries.clear();
                pane.visible_entries = Arc::new(Vec::new());
                pane.detail_rows = Arc::new(Vec::new());
                pane.loading = false;
                self.services.drives = list_drives();
                self.mark_dialog_jump_dirty();
                cx.notify();
            }
            Location::Path(dir) => {
                pane.raw_entries.clear();
                pane.visible_entries = Arc::new(Vec::new());
                pane.detail_rows = Arc::new(Vec::new());
                pane.loading = true;
                let dir_watch = dir.clone();
                let dir_sizes_snap = self.services.dir_sizes.clone();
                let (tx, rx) = flume::unbounded::<Result<Vec<Entry>, String>>();

                cx.background_executor()
                    .spawn(async move {
                        let cancel_ref = cancel.clone();
                        let res = list_dir_batched(
                            &dir,
                            2048,
                            &|| cancel_ref.load(Ordering::Relaxed),
                            &mut |mut chunk| {
                                for e in &mut chunk {
                                    if e.is_dir() {
                                        if let Some(&sz) = dir_sizes_snap.get(&e.path) {
                                            e.computed_dir_size = Some(sz);
                                        }
                                    }
                                }
                                let _ = tx.send(Ok(chunk));
                            },
                        );
                        if let Err(err) = res {
                            if !matches!(err, lumen_platform::listing::ListError::Cancelled) {
                                let _ = tx.send(Err(err.to_string()));
                            }
                        }
                    })
                    .detach();

                cx.spawn(async move |weak, cx| {
                    while let Ok(msg) = rx.recv_async().await {
                        let keep_going = weak
                            .update(cx, |this, cx| {
                                let Some(t_idx) = this.tabs.iter().position(|t| t.id == tab_id) else {
                                    return false;
                                };
                                let is_active_target =
                                    t_idx == this.active_tab && side == this.tabs[t_idx].active_side;
                                let p = match side {
                                    PaneSide::Right => match this.tabs[t_idx].right.as_mut() {
                                        Some(r) => r,
                                        None => return false,
                                    },
                                    PaneSide::Left => &mut this.tabs[t_idx].left,
                                };
                                if p.generation != req_gen {
                                    return false;
                                }
                                match msg {
                                    Ok(chunk) => {
                                        let was_empty = p.raw_entries.is_empty();
                                        p.raw_entries.extend(chunk);
                                        p.recompute_visible();
                                        if was_empty
                                            && is_active_target
                                            && p.view_mode == ViewMode::Gallery
                                            && p.focused_entry().is_none()
                                            && !p.visible_entries.is_empty()
                                        {
                                            p.select_single(0);
                                            this.update_preview_for_selection(cx);
                                        }
                                    }
                                    Err(err) => {
                                        p.error = Some(err);
                                    }
                                }
                                cx.notify();
                                true
                            })
                            .unwrap_or(false);
                        if !keep_going {
                            return;
                        }
                    }

                    let _ = weak.update(cx, |this, cx| {
                        let Some(t_idx) = this.tabs.iter().position(|t| t.id == tab_id) else {
                            return;
                        };
                        let p = match side {
                            PaneSide::Right => match this.tabs[t_idx].right.as_mut() {
                                Some(r) => r,
                                None => return,
                            },
                            PaneSide::Left => &mut this.tabs[t_idx].left,
                        };
                        if p.generation == req_gen {
                            p.loading = false;
                            this.tabs[t_idx].update_compare();
                            this.sync_columns_root(t_idx, side);
                            this.after_pane_reloaded(t_idx, side, cx);
                            cx.notify();
                        }
                    });
                })
                .detach();
                drop(dir_watch);
                self.ensure_dir_watcher(tab_idx, side, cx);
                self.refresh_sub_columns(tab_idx, side, cx);
            }
            Location::RecycleBin => {
                pane.raw_entries.clear();
                pane.visible_entries = Arc::new(Vec::new());
                pane.detail_rows = Arc::new(Vec::new());
                pane.loading = true;
                cx.spawn(async move |weak, cx| {
                    let items = cx
                        .background_executor()
                        .spawn(async move { list_recycle_bin_items() })
                        .await;
                    let _ = weak.update(cx, |this, cx| {
                        let Some(t_idx) = this.tabs.iter().position(|t| t.id == tab_id) else {
                            return;
                        };
                        let p = match side {
                            PaneSide::Right => match this.tabs[t_idx].right.as_mut() {
                                Some(r) => r,
                                None => return,
                            },
                            PaneSide::Left => &mut this.tabs[t_idx].left,
                        };
                        if p.generation != req_gen {
                            return;
                        }
                        p.raw_entries = items
                            .into_iter()
                            .map(|it| {
                                let ext: Arc<str> = Arc::from(lumen_core::entry::split_extension(&it.name, it.is_dir));
                                let cat = lumen_core::entry::categorize_extension(&ext, it.is_dir);
                                Entry {
                                    name: Arc::from(it.name),
                                    display_name: Some(Arc::from(it.original_path)),
                                    ext,
                                    path: PathBuf::from(it.parsing_name),
                                    kind: if it.is_dir {
                                        lumen_core::EntryKind::Dir
                                    } else {
                                        lumen_core::EntryKind::File
                                    },
                                    category: cat,
                                    size: it.size,
                                    modified_ms: it.deleted_ms,
                                    created_ms: it.deleted_ms,
                                    attrs: 0,
                                    media: None,
                                    computed_dir_size: it.is_dir.then_some(it.size),
                                }
                            })
                            .collect();
                        p.loading = false;
                        p.recompute_visible();
                        this.sync_columns_root(t_idx, side);
                        this.after_pane_reloaded(t_idx, side, cx);
                        cx.notify();
                    });
                })
                .detach();
            }
            Location::Archive {
                archive_path,
                inner_dir,
            } => {
                pane.loading = true;
                cx.spawn(async move |weak, cx| {
                    let res = cx
                        .background_executor()
                        .spawn(async move { lumen_platform::archive_cli::list_archive_smart(&archive_path) })
                        .await;
                    let _ = weak.update(cx, |this, cx| {
                        let Some(t_idx) = this.tabs.iter().position(|t| t.id == tab_id) else {
                            return;
                        };
                        let p = match side {
                            PaneSide::Right => match this.tabs[t_idx].right.as_mut() {
                                Some(r) => r,
                                None => return,
                            },
                            PaneSide::Left => &mut this.tabs[t_idx].left,
                        };
                        if p.generation != req_gen {
                            return;
                        }
                        p.loading = false;
                        match res {
                            Ok(all) => {
                                let ap = match &p.location {
                                    Location::Archive { archive_path, .. } => archive_path.clone(),
                                    _ => return,
                                };
                                p.raw_entries = build_archive_entries_for_dir(&ap, &all, &inner_dir);
                                p.archive_all = all;
                                p.recompute_visible();
                                this.sync_columns_root(t_idx, side);
                                this.after_pane_reloaded(t_idx, side, cx);
                            }
                            Err(e) => {
                                p.error = Some(e.to_string());
                                this.sync_columns_root(t_idx, side);
                            }
                        }
                        cx.notify();
                    });
                })
                .detach();
            }
            Location::GlobalSearch { query, scope } => {
                pane.loading = true;
                let index = self.services.index.clone();
                let include_hidden = self.services.settings.show_hidden;
                cx.spawn(async move |weak, cx| {
                    let hits = cx
                        .background_executor()
                        .spawn(async move {
                            index.search(&SearchQuery {
                                text: query,
                                scope,
                                category: None,
                                include_hidden,
                                limit: 300,
                            })
                        })
                        .await;
                    let _ = weak.update(cx, |this, cx| {
                        let Some(t_idx) = this.tabs.iter().position(|t| t.id == tab_id) else {
                            return;
                        };
                        let p = match side {
                            PaneSide::Right => match this.tabs[t_idx].right.as_mut() {
                                Some(r) => r,
                                None => return,
                            },
                            PaneSide::Left => &mut this.tabs[t_idx].left,
                        };
                        if p.generation != req_gen {
                            return;
                        }
                        p.loading = false;
                        p.raw_entries = hits.into_iter().map(|h| h.entry).collect();
                        p.visible_entries = Arc::new(p.raw_entries.clone());
                        p.rebuild_detail_rows();
                        this.after_pane_reloaded(t_idx, side, cx);
                        cx.notify();
                    });
                })
                .detach();
            }
            Location::Tag(tag) => {
                pane.raw_entries.clear();
                pane.visible_entries = Arc::new(Vec::new());
                pane.detail_rows = Arc::new(Vec::new());
                pane.loading = true;
                let tagged_paths = self.services.tags.paths_with_tag(tag);
                cx.spawn(async move |weak, cx| {
                    let entries = cx
                        .background_executor()
                        .spawn(async move {
                            tagged_paths
                                .into_iter()
                                .filter_map(|p| entry_from_path(&p))
                                .collect::<Vec<_>>()
                        })
                        .await;
                    let _ = weak.update(cx, |this, cx| {
                        let Some(t_idx) = this.tabs.iter().position(|t| t.id == tab_id) else {
                            return;
                        };
                        let p = match side {
                            PaneSide::Right => match this.tabs[t_idx].right.as_mut() {
                                Some(r) => r,
                                None => return,
                            },
                            PaneSide::Left => &mut this.tabs[t_idx].left,
                        };
                        if p.generation != req_gen {
                            return;
                        }
                        p.loading = false;
                        p.raw_entries = entries;
                        p.recompute_visible();
                        this.after_pane_reloaded(t_idx, side, cx);
                        cx.notify();
                    });
                })
                .detach();
            }
        }
    }

    fn ensure_dir_watcher(&mut self, tab_idx: usize, side: PaneSide, cx: &mut Context<Self>) {
        use notify::{RecursiveMode, Watcher};

        if tab_idx >= self.tabs.len() {
            return;
        }
        let tab_id = self.tabs[tab_idx].id;
        let pane = match side {
            PaneSide::Right => match self.tabs[tab_idx].right.as_mut() {
                Some(r) => r,
                None => return,
            },
            PaneSide::Left => &mut self.tabs[tab_idx].left,
        };
        let mut watch_dirs: Vec<PathBuf> = Vec::new();
        if let Some(root_dir) = pane.location.as_path() {
            watch_dirs.push(root_dir.clone());
        }
        for col in &pane.columns {
            if !watch_dirs.contains(&col.dir) {
                watch_dirs.push(col.dir.clone());
            }
        }
        if watch_dirs.is_empty() {
            pane.watcher = None;
            return;
        }
        if pane
            .watcher
            .as_ref()
            .is_some_and(|(watched, _)| watched == &watch_dirs)
        {
            return;
        }
        pane.watcher = None;

        let (tx, rx) = flume::bounded::<()>(8);
        let Ok(mut watcher) = notify::recommended_watcher(move |res: notify::Result<notify::Event>| {
            if let Ok(ev) = res {
                if !matches!(ev.kind, notify::EventKind::Access(_)) {
                    let _ = tx.try_send(());
                }
            }
        }) else {
            return;
        };
        let mut active_dirs = Vec::new();
        for dir in watch_dirs {
            if watcher.watch(&dir, RecursiveMode::NonRecursive).is_ok() {
                active_dirs.push(dir);
            }
        }
        if active_dirs.is_empty() {
            return;
        }
        pane.watcher = Some((active_dirs, watcher));

        cx.spawn(async move |weak, cx| {
            while rx.recv_async().await.is_ok() {
                cx.background_executor().timer(Duration::from_millis(180)).await;
                while rx.try_recv().is_ok() {}
                let ok = weak
                    .update(cx, |this, cx| {
                        let Some(t_idx) = this.tabs.iter().position(|t| t.id == tab_id) else {
                            return false;
                        };
                        let has_fs = match side {
                            PaneSide::Right => this.tabs[t_idx]
                                .right
                                .as_ref()
                                .is_some_and(|r| r.location.as_path().is_some()),
                            PaneSide::Left => this.tabs[t_idx].left.location.as_path().is_some(),
                        };
                        if !has_fs {
                            return false;
                        }
                        this.live_refresh_pane_and_columns(t_idx, side, cx);
                        true
                    })
                    .unwrap_or(false);
                if !ok {
                    break;
                }
            }
        })
        .detach();
    }

    pub fn soft_refresh_active_tab(&mut self, cx: &mut Context<Self>) {
        let tab_idx = self.active_tab;
        if tab_idx >= self.tabs.len() {
            return;
        }
        self.live_refresh_pane_and_columns(tab_idx, PaneSide::Left, cx);
        if self.tabs[tab_idx].right.is_some() {
            self.live_refresh_pane_and_columns(tab_idx, PaneSide::Right, cx);
        }
    }

    fn refresh_sub_columns(&mut self, tab_idx: usize, side: PaneSide, cx: &mut Context<Self>) {
        if tab_idx >= self.tabs.len() {
            return;
        }
        let tab_id = self.tabs[tab_idx].id;
        let show_hidden = self.services.settings.show_hidden;
        let show_system = self.services.settings.show_system;
        let pane = match side {
            PaneSide::Right => match self.tabs[tab_idx].right.as_mut() {
                Some(r) => r,
                None => return,
            },
            PaneSide::Left => &mut self.tabs[tab_idx].left,
        };
        if pane.columns.len() <= 1 || !matches!(pane.location, Location::Path(_)) {
            return;
        }
        let sort_spec = pane.sort;
        let cols: Vec<(usize, PathBuf, u64)> = pane
            .columns
            .iter()
            .enumerate()
            .skip(1)
            .map(|(i, c)| (i, c.dir.clone(), c.generation))
            .collect();
        let dir_sizes_snap = self.services.dir_sizes.clone();

        for (col_idx, col_dir, col_gen) in cols {
            let ds = dir_sizes_snap.clone();
            cx.spawn(async move |weak, cx| {
                let res = cx
                    .background_executor()
                    .spawn(async move {
                        let mut all = Vec::new();
                        let list_res = list_dir_batched(
                            &col_dir,
                            4096,
                            &|| false,
                            &mut |mut chunk| {
                                for e in &mut chunk {
                                    if !show_hidden && e.is_hidden() {
                                        continue;
                                    }
                                    if !show_system && e.is_system() {
                                        continue;
                                    }
                                    if e.is_dir() {
                                        if let Some(&sz) = ds.get(&e.path) {
                                            e.computed_dir_size = Some(sz);
                                        }
                                    }
                                    all.push(e.clone());
                                }
                            },
                        );
                        lumen_core::sort::sort_entries(&mut all, sort_spec);
                        (list_res.err().map(|e| e.to_string()), all)
                    })
                    .await;

                let _ = weak.update(cx, |this, cx| {
                    let Some(t_idx) = this.tabs.iter().position(|t| t.id == tab_id) else {
                        return;
                    };
                    let p = match side {
                        PaneSide::Right => match this.tabs[t_idx].right.as_mut() {
                            Some(r) => r,
                            None => return,
                        },
                        PaneSide::Left => &mut this.tabs[t_idx].left,
                    };
                    let Some(col) = p.columns.get_mut(col_idx) else {
                        return;
                    };
                    if col.generation != col_gen {
                        return;
                    }
                    let prev_sel = col.selected_path.clone();
                    col.loading = false;
                    col.error = res.0;
                    col.entries = Arc::new(res.1);
                    let mut preview_stale = false;
                    if let Some(ref sel) = prev_sel {
                        if !col.entries.iter().any(|e| &e.path == sel) {
                            col.selected_path = None;
                            p.selection.remove(sel);
                            if p.columns.len() > col_idx + 1 {
                                p.columns.truncate(col_idx + 1);
                            }
                            preview_stale = t_idx == this.active_tab
                                && this.tabs[t_idx].active_side == side
                                && this.preview.target.as_ref().is_some_and(|t| &t.path == sel);
                        }
                    }
                    if preview_stale {
                        this.update_preview_for_selection(cx);
                    }
                    cx.notify();
                });
            })
            .detach();
        }
    }

    fn live_refresh_pane_and_columns(
        &mut self,
        tab_idx: usize,
        side: PaneSide,
        cx: &mut Context<Self>,
    ) {
        if tab_idx >= self.tabs.len() {
            return;
        }
        let tab_id = self.tabs[tab_idx].id;
        let pane = match side {
            PaneSide::Right => match self.tabs[tab_idx].right.as_mut() {
                Some(r) => r,
                None => return,
            },
            PaneSide::Left => &mut self.tabs[tab_idx].left,
        };
        if pane.loading {
            return;
        }
        let req_gen = pane.generation;
        match pane.location.clone() {
            Location::Path(dir) => {
                let dir_sizes_snap = self.services.dir_sizes.clone();
                let cancel = pane.cancel_flag.clone();
                cx.spawn(async move |weak, cx| {
                    let dir_bg = dir.clone();
                    let collected = cx
                        .background_executor()
                        .spawn(async move {
                            let mut all = Vec::new();
                            let _ = list_dir_batched(
                                &dir_bg,
                                4096,
                                &|| cancel.load(Ordering::Relaxed),
                                &mut |mut chunk| {
                                    for e in &mut chunk {
                                        if e.is_dir() {
                                            if let Some(&sz) = dir_sizes_snap.get(&e.path) {
                                                e.computed_dir_size = Some(sz);
                                            }
                                        }
                                    }
                                    all.extend(chunk);
                                },
                            );
                            all
                        })
                        .await;

                    let _ = weak.update(cx, |this, cx| {
                        let Some(t_idx) = this.tabs.iter().position(|t| t.id == tab_id) else {
                            return;
                        };
                        let p = match side {
                            PaneSide::Right => match this.tabs[t_idx].right.as_mut() {
                                Some(r) => r,
                                None => return,
                            },
                            PaneSide::Left => &mut this.tabs[t_idx].left,
                        };
                        let focused_before = p.focused_entry().map(|e| e.path.clone());
                        if p.generation == req_gen && p.location.as_path() == Some(&dir) {
                            p.raw_entries = collected;
                            p.recompute_visible();
                            p.selection.retain(|sp| {
                                p.visible_entries.iter().any(|e| &e.path == sp)
                                    || p.columns.iter().skip(1).any(|c| c.entries.iter().any(|e| &e.path == sp))
                            });
                            if let Some(prev) = focused_before {
                                if let Some(new_idx) = p.visible_entries.iter().position(|e| e.path == prev) {
                                    p.cursor_idx = Some(new_idx);
                                }
                            }
                            this.tabs[t_idx].update_compare();
                            this.sync_columns_root(t_idx, side);
                            this.ensure_dir_watcher(t_idx, side, cx);
                            if t_idx == this.active_tab && this.tabs[t_idx].active_side == side {
                                let preview_missing = this
                                    .preview
                                    .target
                                    .as_ref()
                                    .is_some_and(|t| !t.is_dir() && !t.path.exists());
                                if preview_missing {
                                    this.update_preview_for_selection(cx);
                                }
                            }
                            cx.notify();
                        }
                    });
                })
                .detach();
                self.refresh_sub_columns(tab_idx, side, cx);
            }
            Location::RecycleBin => {
                self.reload_pane(tab_idx, side, cx);
            }
            _ => {}
        }
    }

    pub fn apply_filter_query(&mut self, query: &str, cx: &mut Context<Self>) {
        if matches!(self.active_pane().location, Location::GlobalSearch { .. }) {
            let scope = match &self.active_pane().location {
                Location::GlobalSearch { scope, .. } => scope.clone(),
                _ => None,
            };
            self.active_pane_mut().location = Location::GlobalSearch {
                query: query.to_owned(),
                scope,
            };
            let idx = self.active_tab;
            let side = self.active_tab_ref().active_side;
            self.reload_pane(idx, side, cx);
            return;
        }
        let pane = self.active_pane_mut();
        pane.filter.query = query.to_owned();
        pane.recompute_visible();
        cx.notify();
    }

    pub fn run_global_search(&mut self, query: &str, cx: &mut Context<Self>) {
        self.navigate_active(
            Location::GlobalSearch {
                query: query.to_owned(),
                scope: None,
            },
            true,
            cx,
        );
    }

    pub fn submit_address(&mut self, raw: &str, window: &mut Window, cx: &mut Context<Self>) {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            return;
        }
        let lower = trimmed.to_ascii_lowercase();
        if matches!(lower.as_str(), "cmd" | "pwsh" | "powershell" | "wt") {
            let dir = self
                .active_pane()
                .location
                .as_path()
                .cloned()
                .unwrap_or_else(|| PathBuf::from(r"C:\"));
            match open_terminal_in(&dir, &lower) {
                Ok(()) => self.push_toast(format!("已在当前目录打开终端 ({lower})"), cx),
                Err(e) => self.push_error(format!("打开终端失败：{e}"), cx),
            }
            self.focus_handle.focus(window, cx);
            return;
        }
        if lower == "lumen://home" || lower == "home" {
            self.navigate_active(Location::Home, true, cx);
            return;
        }
        if lower == "lumen://recycle-bin" || lower == "recycle" {
            self.navigate_active(Location::RecycleBin, true, cx);
            return;
        }

        let expanded = expand_env_vars(trimmed);
        let p = PathBuf::from(&expanded);
        if p.is_dir() {
            self.navigate_active(Location::Path(p), true, cx);
            self.focus_handle.focus(window, cx);
        } else if p.is_file() {
            self.open_entry_path(&p, cx);
        } else {
            self.push_error(format!("路径不存在：{expanded}"), cx);
        }
    }

    pub fn open_entry(&mut self, entry: &Entry, cx: &mut Context<Self>) {
        if matches!(self.active_pane().location, Location::RecycleBin) {
            return;
        }
        if let Location::Archive { archive_path, .. } = &self.active_pane().location {
            if entry.is_dir() {
                let ap = archive_path.clone();
                let rel = entry
                    .path
                    .strip_prefix(&ap)
                    .map(|p| p.to_string_lossy().replace('\\', "/"))
                    .unwrap_or_default();
                self.navigate_active(
                    Location::Archive {
                        archive_path: ap,
                        inner_dir: rel,
                    },
                    true,
                    cx,
                );
            }
            return;
        }

        if entry.is_dir() {
            self.navigate_active(Location::Path(entry.path.clone()), true, cx);
            return;
        }

        let ext = entry.ext.to_ascii_lowercase();
        let nl = entry.name.to_ascii_lowercase();
        if matches!(
            ext.as_str(),
            "zip" | "7z" | "tar" | "rar" | "cab" | "iso"
        ) || nl.ends_with(".tar.gz")
            || nl.ends_with(".tgz")
            || nl.ends_with(".tar.xz")
            || nl.ends_with(".tar.bz2")
            || nl.ends_with(".tar.zst")
        {
            self.navigate_active(
                Location::Archive {
                    archive_path: entry.path.clone(),
                    inner_dir: String::new(),
                },
                true,
                cx,
            );
            return;
        }

        self.open_external_path(&entry.path, cx);
    }

    pub fn open_entry_path(&mut self, path: &Path, cx: &mut Context<Self>) {
        if path.is_dir() {
            self.navigate_active(Location::Path(path.to_path_buf()), true, cx);
        } else {
            self.open_external_path(path, cx);
        }
    }

    pub fn open_external_path(&mut self, path: &Path, cx: &mut Context<Self>) {
        let p = path.to_path_buf();
        let (tx, rx) = flume::bounded::<anyhow::Result<()>>(1);
        match std::thread::Builder::new()
            .name("lumen-open-ext".into())
            .spawn(move || {
                let res = open_with_default_app(&p);
                let _ = tx.send(res);
            }) {
            Ok(_) => {
                cx.spawn(async move |weak, cx| {
                    if let Ok(Err(e)) = rx.recv_async().await {
                        let _ = weak.update(cx, |this, cx| {
                            this.push_error(format!("无法打开文件：{e}"), cx);
                        });
                    }
                })
                .detach();
            }
            Err(e) => self.push_error(format!("无法打开文件：{e}"), cx),
        }
    }

    pub fn after_pane_reloaded(&mut self, tab_idx: usize, side: PaneSide, cx: &mut Context<Self>) {
        self.mark_dialog_jump_dirty();
        if tab_idx != self.active_tab || side != self.active_tab_ref().active_side {
            return;
        }
        let needs_gallery_focus = {
            let p = self.active_pane();
            p.view_mode == ViewMode::Gallery
                && p.focused_entry().is_none()
                && !p.visible_entries.is_empty()
        };
        if needs_gallery_focus {
            self.active_pane_mut().select_single(0);
        }
        self.update_preview_for_selection(cx);
    }

    pub fn update_preview_for_selection(&mut self, cx: &mut Context<Self>) {
        let in_gallery = self.active_pane().view_mode == ViewMode::Gallery;
        let in_ql = matches!(self.dialog, Some(DialogKind::QuickLook));
        let should_load = in_gallery
            || self.services.settings.preview_open
            || in_ql;
        if !should_load {
            self.stop_active_media(cx);
            return;
        }
        let sel = self.active_pane().selected_entries();
        if !in_gallery && !in_ql && sel.len() > 1 {
            self.preview.cancel.store(true, Ordering::Relaxed);
            self.preview.generation += 1;
            self.stop_active_media(cx);
            let folder_count = sel.iter().filter(|e| e.is_dir()).count();
            let file_count = sel.len().saturating_sub(folder_count);
            let total_file_bytes: u64 = sel.iter().filter(|e| !e.is_dir()).map(|e| e.size).sum();
            let latest_modified_ms = sel.iter().map(|e| e.modified_ms).max().unwrap_or(0);
            let title = if file_count == 0 {
                format!("{folder_count} 个文件夹")
            } else if folder_count == 0 {
                format!("{file_count} 个文件")
            } else {
                format!("已选 {} 项", sel.len())
            };
            let items = sel
                .iter()
                .take(40)
                .map(|e| (e.shown_name().to_owned(), e.is_dir()))
                .collect();
            self.preview.target = sel.first().cloned();
            self.preview.content = PreviewContent::MultiSelection {
                title,
                folder_count,
                file_count,
                total_file_bytes,
                latest_modified_ms,
                items,
            };
            cx.notify();
            return;
        }
        let target = self.active_pane().focused_entry().cloned();
        self.trigger_preview_load(target, 0, cx);
    }

    pub fn stop_active_media(&mut self, cx: &mut Context<Self>) {
        self.active_media_gen = self.active_media_gen.wrapping_add(1);
        self.active_media_polling = false;
        self.active_media_quicklook = false;
        self.active_media_path = None;
        if let Some(p) = self.active_media.take() {
            p.stop();
        }
        if let Some(old_frame) = self.preview.media.frame.take() {
            cx.drop_image(old_frame, None);
        }
        self.preview.media = PreviewMediaState::default();
    }

    fn ensure_media_poll(&mut self, cx: &mut Context<Self>) {
        if self.active_media.is_none() || self.active_media_polling {
            return;
        }
        self.active_media_gen = self.active_media_gen.wrapping_add(1);
        let poll_gen = self.active_media_gen;
        self.active_media_polling = true;

        cx.spawn(async move |weak, cx| {
            let mut idle_paused_ticks = 0u32;
            loop {
                let mut keep_going = true;
                let mut wait_ms = 60u64;
                let _ = weak.update(cx, |this, cx| {
                    if this.active_media_gen != poll_gen {
                        keep_going = false;
                        return;
                    }
                    let Some(ref player) = this.active_media else {
                        this.active_media_polling = false;
                        keep_going = false;
                        return;
                    };
                    let snap = player.snapshot();
                    let active_playing =
                        snap.playing || (snap.want_play && !snap.ended && snap.error.is_none());
                    let next_dur = snap.duration_ms.max(this.preview.media.duration_ms);
                    let changed_state = this.preview.media.ready != snap.ready
                        || this.preview.media.playing != active_playing
                        || this.preview.media.ended != snap.ended
                        || this.preview.media.duration_ms != next_dur
                        || this.preview.media.muted != snap.muted
                        || this.preview.media.error != snap.error
                        || this.preview.media.position_ms / 180 != snap.position_ms / 180
                        || (active_playing && this.preview.media.position_ms != snap.position_ms);

                    this.preview.media.ready = snap.ready;
                    this.preview.media.playing = active_playing;
                    this.preview.media.ended = snap.ended;
                    this.preview.media.position_ms = snap.position_ms;
                    this.preview.media.duration_ms = next_dur;
                    this.preview.media.muted = snap.muted;
                    this.preview.media.error = snap.error.clone();

                    let mut new_frame = false;
                    if snap.frame_seq != this.preview.media.frame_seq {
                        if let Some(ref bmp) = snap.frame {
                            if let Some(ri) =
                                bgra_to_render_image(bmp.width, bmp.height, &bmp.bgra)
                            {
                                if let Some(old) = this.preview.media.frame.replace(ri) {
                                    cx.drop_image(old, None);
                                }
                                this.preview.media.frame_seq = snap.frame_seq;
                                new_frame = true;
                            }
                        }
                    }

                    if changed_state || new_frame {
                        cx.notify();
                    }

                    if active_playing {
                        idle_paused_ticks = 0;
                        wait_ms = if snap.is_video { 33 } else { 80 };
                    } else if snap.error.is_some() {
                        this.active_media_polling = false;
                        keep_going = false;
                    } else if !snap.ready {
                        idle_paused_ticks = 0;
                        wait_ms = 60;
                    } else if (!snap.is_video
                        || snap.video_width == 0
                        || this.preview.media.frame.is_some())
                        && idle_paused_ticks >= 30
                    {
                        this.active_media_polling = false;
                        keep_going = false;
                    } else {
                        idle_paused_ticks = idle_paused_ticks.saturating_add(1);
                        wait_ms = 60;
                    }
                });
                if !keep_going {
                    break;
                }
                cx.background_executor()
                    .timer(Duration::from_millis(wait_ms))
                    .await;
            }
        })
        .detach();
    }

    fn sync_active_media_for_target(&mut self, target: Option<&Entry>, cx: &mut Context<Self>) {
        let in_ql = matches!(self.dialog, Some(DialogKind::QuickLook));
        let Some(entry) = target else {
            self.stop_active_media(cx);
            return;
        };
        if entry.is_dir()
            || (entry.is_cloud_placeholder()
                && lumen_platform::listing::is_cloud_unhydrated(
                    &entry.path,
                    entry.attrs,
                    entry.size,
                ))
            || !matches!(entry.category, FileCategory::Audio | FileCategory::Video)
        {
            self.stop_active_media(cx);
            return;
        }
        if let Some(ref player) = self.active_media {
            if self.active_media_path.as_ref() == Some(&entry.path) {
                if in_ql && !self.active_media_quicklook {
                    self.active_media_quicklook = true;
                    player.play();
                    self.ensure_media_poll(cx);
                }
                return;
            }
        }
        self.stop_active_media(cx);
        let is_video = entry.category == FileCategory::Video;
        let player = NativeMediaPlayer::open(entry.path.clone(), is_video, in_ql);
        self.preview.media = PreviewMediaState {
            duration_ms: entry.media.map_or(0, |m| m.duration_ms),
            ..Default::default()
        };
        self.active_media = Some(player);
        self.active_media_path = Some(entry.path.clone());
        self.active_media_quicklook = in_ql;
        self.ensure_media_poll(cx);
    }

    pub fn toggle_media_play(&mut self, cx: &mut Context<Self>) {
        if let Some(ref player) = self.active_media {
            let next_play = !self.preview.media.playing;
            if next_play {
                player.play();
            } else {
                player.pause();
            }
            self.preview.media.playing = next_play;
            self.preview.media.ended = false;
            self.ensure_media_poll(cx);
            cx.notify();
        }
    }

    pub fn seek_media_ratio(&mut self, ratio: f32, cx: &mut Context<Self>) {
        let fallback_dur = match &self.preview.content {
            PreviewContent::MediaThumb { duration_ms, .. } => *duration_ms,
            _ => 0,
        };
        let total = self.preview.media.duration_ms.max(fallback_dur);
        if let Some(ref player) = self.active_media {
            if total > 0 {
                let target_ms = ((total as f32) * ratio.clamp(0.0, 1.0)).round() as u64;
                player.seek_ms(target_ms);
                self.preview.media.position_ms = target_ms;
                self.ensure_media_poll(cx);
                cx.notify();
            }
        }
    }

    pub fn toggle_media_mute(&mut self, cx: &mut Context<Self>) {
        if let Some(ref player) = self.active_media {
            let next = !self.preview.media.muted;
            player.set_muted(next);
            self.preview.media.muted = next;
            cx.notify();
        }
    }

    pub fn trigger_preview_load(&mut self, target: Option<Entry>, pdf_page: u32, cx: &mut Context<Self>) {
        const BASE_PREVIEW_PX: u32 = 2048;

        let same_path = self.preview.target.as_ref().map(|t| &t.path)
            == target.as_ref().map(|t| &t.path);
        self.preview.cancel.store(true, Ordering::Relaxed);
        self.preview.generation += 1;
        let req_gen = self.preview.generation;
        let cancel = Arc::new(AtomicBool::new(false));
        self.preview.cancel = cancel.clone();
        self.preview.target = target.clone();
        self.preview.pdf_page = pdf_page;
        if !same_path {
            self.preview.img_zoom = 1.0;
            self.preview.img_pan = (0.0, 0.0);
            self.preview.detail_requested = false;
            self.preview.loaded_max_px = 0;
            self.preview.md_show_source = false;
            self.preview.archive_img_idx = 0;
            self.preview.ppt_slide_idx = 0;
            self.preview.ppt_img_idx = 0;
            self.preview_pan_drag = None;
        }
        let archive_source = match &self.active_pane().location {
            Location::Archive { archive_path, .. } => target.as_ref().and_then(|t| {
                t.path
                    .strip_prefix(archive_path)
                    .ok()
                    .map(|rel| (archive_path.clone(), rel.to_string_lossy().replace('\\', "/")))
            }),
            _ => None,
        };
        let target_for_media = if archive_source.is_some() {
            None
        } else {
            target.as_ref()
        };
        self.sync_active_media_for_target(target_for_media, cx);

        let Some(entry) = target else {
            self.preview.content = PreviewContent::Empty;
            cx.notify();
            return;
        };

        if entry.category == FileCategory::Image && pdf_page == 0 && archive_source.is_none() {
            if let Some(cached) = self.services.preview_cache.get_best(
                &entry.path,
                entry.modified_ms,
                BASE_PREVIEW_PX,
            ) {
                self.preview.content = PreviewContent::Image {
                    image: cached.image,
                    width: cached.orig_width,
                    height: cached.orig_height,
                };
                self.preview.loaded_max_px = cached.decoded_max_px;
                cx.notify();
                self.prefetch_preview_neighbors(cx);
                return;
            }
            if let Some(any) = self
                .services
                .preview_cache
                .get_any(&entry.path, entry.modified_ms)
            {
                self.preview.content = PreviewContent::Image {
                    image: any.image,
                    width: any.orig_width,
                    height: any.orig_height,
                };
                self.preview.loaded_max_px = any.decoded_max_px;
            } else if let Some(Some(ri)) = self.services.thumbs.get(&entry.path) {
                let (w, h) = entry.media.map_or((0, 0), |m| (m.width, m.height));
                self.preview.content = PreviewContent::Image {
                    image: ri.clone(),
                    width: w,
                    height: h,
                };
                self.preview.loaded_max_px = 256;
            } else {
                self.preview.content = PreviewContent::Loading(entry.shown_name().to_owned());
            }
        } else {
            self.preview.content = PreviewContent::Loading(entry.shown_name().to_owned());
        }

        let dark = ThemePalette::current().dark;
        let max_px = BASE_PREVIEW_PX;
        let entry_path = entry.path.clone();
        let entry_mtime = entry.modified_ms;
        let is_img = entry.category == FileCategory::Image && pdf_page == 0 && archive_source.is_none();
        let is_heavy = !is_img
            && !matches!(self.dialog, Some(DialogKind::QuickLook))
            && archive_source.is_none()
            && (matches!(
                entry.category,
                FileCategory::Archive | FileCategory::Audio | FileCategory::Video
            ) || matches!(
                entry.ext.to_ascii_lowercase().as_str(),
                "pdf" | "html" | "htm" | "xhtml" | "pptx" | "pptm" | "ppsx" | "potx"
            ));
        cx.notify();

        cx.spawn(async move |weak, cx| {
            if is_heavy {
                cx.background_executor()
                    .timer(Duration::from_millis(45))
                    .await;
                if cancel.load(Ordering::Relaxed) {
                    return;
                }
            }
            let content = cx
                .background_executor()
                .spawn(async move {
                    load_preview_sync(&entry, pdf_page, dark, max_px, &cancel, archive_source.as_ref())
                })
                .await;
            let _ = weak.update(cx, |this, cx| {
                if is_img {
                    if let PreviewContent::Image {
                        ref image,
                        width,
                        height,
                    } = content
                    {
                        if let Some(evicted) = this.services.preview_cache.insert(
                            entry_path.clone(),
                            entry_mtime,
                            max_px,
                            crate::state::CachedPreviewImage {
                                image: image.clone(),
                                orig_width: width,
                                orig_height: height,
                                decoded_max_px: max_px,
                            },
                        ) {
                            cx.drop_image(evicted, None);
                        }
                    }
                }
                if this.preview.generation == req_gen {
                    this.preview.content = content;
                    if is_img {
                        this.preview.loaded_max_px = max_px;
                    }
                    cx.notify();
                    if is_img {
                        this.prefetch_preview_neighbors(cx);
                    }
                }
            });
        })
        .detach();
    }

    fn prefetch_preview_neighbors(&mut self, cx: &mut Context<Self>) {
        const PREFETCH_PX: u32 = 2048;
        let candidates: Vec<(PathBuf, i64)> = {
            let entries = &self.active_pane().visible_entries;
            if entries.is_empty() {
                return;
            }
            let cur = self.active_pane().cursor_idx.unwrap_or(0).min(entries.len() - 1);
            [
                cur.checked_add(1).filter(|&i| i < entries.len()),
                cur.checked_sub(1),
                cur.checked_add(2).filter(|&i| i < entries.len()),
            ]
            .into_iter()
            .flatten()
            .filter_map(|idx| entries.get(idx))
            .filter(|e| !e.is_dir() && !e.is_cloud_placeholder() && e.category == FileCategory::Image)
            .map(|e| (e.path.clone(), e.modified_ms))
            .collect()
        };

        let mut scheduled = 0usize;
        for (p, mtime) in candidates {
            if scheduled >= 2 || self.services.preview_cache.prefetching.len() >= 4 {
                break;
            }
            if self
                .services
                .preview_cache
                .get_best(&p, mtime, PREFETCH_PX)
                .is_some()
                || self
                    .services
                    .preview_cache
                    .prefetching
                    .contains(&(p.clone(), PREFETCH_PX))
            {
                continue;
            }
            let p_key = p.clone();
            self.services
                .preview_cache
                .prefetching
                .insert((p.clone(), PREFETCH_PX));
            scheduled += 1;
            cx.spawn(async move |weak, cx| {
                let bmp = cx
                    .background_executor()
                    .spawn(async move { load_preview_image(&p, PREFETCH_PX) })
                    .await;
                let _ = weak.update(cx, |this, cx| {
                    let Some(bmp) = bmp else {
                        this.services
                            .preview_cache
                            .prefetching
                            .remove(&(p_key, PREFETCH_PX));
                        return;
                    };
                    if let Some(cached) =
                        BoundedPreviewCache::from_preview_bitmap(&bmp, PREFETCH_PX)
                    {
                        if let Some(evicted) = this.services.preview_cache.insert(
                            p_key,
                            mtime,
                            PREFETCH_PX,
                            cached,
                        ) {
                            cx.drop_image(evicted, None);
                        }
                    } else {
                        this.services
                            .preview_cache
                            .prefetching
                            .remove(&(p_key, PREFETCH_PX));
                    }
                });
            })
            .detach();
        }
    }

    pub fn step_quick_look(&mut self, delta: isize, cx: &mut Context<Self>) {
        if self.active_pane().view_mode == ViewMode::Columns
            && matches!(self.active_pane().location, Location::Path(_))
        {
            self.step_column_cursor(delta, false, cx);
            return;
        }
        let len = self.active_pane().list_len();
        if len == 0 {
            return;
        }
        let cur = self.active_pane().cursor_idx.unwrap_or(0) as isize;
        let next = (cur + delta).clamp(0, (len - 1) as isize) as usize;
        self.active_pane_mut().select_single(next);
        let entry = self.active_pane().list_entry(next).cloned();
        self.trigger_preview_load(entry, 0, cx);
    }

    pub fn step_pdf_page(&mut self, delta: isize, cx: &mut Context<Self>) {
        let next = (self.preview.pdf_page as isize + delta).max(0) as u32;
        let target = self.preview.target.clone();
        self.trigger_preview_load(target, next, cx);
    }

    pub fn load_and_select_archive_image(
        &mut self,
        archive_path: PathBuf,
        inner_path: String,
        size: u64,
        cx: &mut Context<Self>,
    ) {
        if let PreviewContent::Archive { images, .. } = &self.preview.content {
            if let Some(pos) = images.iter().position(|im| im.full_path == inner_path) {
                self.preview.archive_img_idx = pos;
                self.preview.img_zoom = 1.0;
                self.preview.img_pan = (0.0, 0.0);
                let needs_upgrade = !images[pos].hi_res && images[pos].width.max(images[pos].height) > 160;
                cx.notify();
                if !needs_upgrade {
                    return;
                }
            }
        }
        let req_gen = self.preview.generation;
        cx.spawn(async move |weak, cx| {
            let loaded = cx
                .background_executor()
                .spawn(async move {
                    crate::preview::load_single_archive_image(&archive_path, &inner_path, size)
                })
                .await;
            let _ = weak.update(cx, |this, cx| {
                if this.preview.generation != req_gen {
                    return;
                }
                if let Some(item) = loaded {
                    if let PreviewContent::Archive { images, .. } = &mut this.preview.content {
                        if let Some(pos) = images.iter().position(|im| im.full_path == item.full_path) {
                            images[pos] = item;
                            this.preview.archive_img_idx = pos;
                        } else {
                            images.push(item);
                            this.preview.archive_img_idx = images.len() - 1;
                        }
                        this.preview.img_zoom = 1.0;
                        this.preview.img_pan = (0.0, 0.0);
                        cx.notify();
                    }
                }
            });
        })
        .detach();
    }

    pub fn select_ppt_slide(&mut self, idx: usize, cx: &mut Context<Self>) {
        let (target_path, image_paths, next_idx) = match &mut self.preview.content {
            PreviewContent::Presentation {
                slides,
                active_slide,
                active_images,
                ..
            } => {
                if slides.is_empty() {
                    return;
                }
                let clamped = idx.min(slides.len() - 1);
                if clamped == *active_slide {
                    return;
                }
                *active_slide = clamped;
                self.preview.ppt_slide_idx = clamped;
                self.preview.ppt_img_idx = 0;
                active_images.clear();
                let imgs = slides[clamped].image_paths.clone();
                let path = self.preview.target.as_ref().map(|e| e.path.clone());
                (path, imgs, clamped)
            }
            _ => return,
        };

        let Some(path) = target_path else {
            cx.notify();
            return;
        };
        if image_paths.is_empty() {
            cx.notify();
            return;
        }

        let mut cached_assets = Vec::new();
        let mut missing_paths = Vec::new();
        for imp in &image_paths {
            if let Some((_, asset)) = self
                .ppt_media_cache
                .iter()
                .find(|((p, k), _)| p == &path && k == imp)
            {
                cached_assets.push(asset.clone());
            } else {
                missing_paths.push(imp.clone());
            }
        }
        if missing_paths.is_empty() {
            crate::preview::sort_pptx_slide_assets(&mut cached_assets);
            if let PreviewContent::Presentation { active_images, .. } = &mut self.preview.content {
                *active_images = cached_assets;
            }
            cx.notify();
            return;
        }
        cx.notify();

        let req_gen = self.preview.generation;
        let archive_source = match &self.active_pane().location {
            Location::Archive { archive_path, .. } => path
                .strip_prefix(archive_path)
                .ok()
                .map(|rel| (archive_path.clone(), rel.to_string_lossy().replace('\\', "/"))),
            _ => None,
        };
        cx.spawn(async move |weak, cx| {
            let loaded_pairs = cx
                .background_executor()
                .spawn(async move {
                    crate::preview::load_pptx_slide_assets_named(
                        &path,
                        archive_source.as_ref(),
                        &missing_paths,
                        1400,
                    )
                })
                .await;
            let _ = weak.update(cx, |this, cx| {
                if this.preview.generation != req_gen {
                    return;
                }
                let Some(cur_path) = this.preview.target.as_ref().map(|e| e.path.clone()) else {
                    return;
                };
                for (k, asset) in loaded_pairs {
                    if !this.ppt_media_cache.iter().any(|((p, nm), _)| p == &cur_path && nm == &k) {
                        if this.ppt_media_cache.len() >= 24 {
                            this.ppt_media_cache.remove(0);
                        }
                        this.ppt_media_cache.push(((cur_path.clone(), k), asset.clone()));
                    }
                    cached_assets.push(asset);
                }
                crate::preview::sort_pptx_slide_assets(&mut cached_assets);
                if let PreviewContent::Presentation {
                    active_slide,
                    active_images,
                    ..
                } = &mut this.preview.content
                {
                    if *active_slide == next_idx {
                        *active_images = cached_assets;
                        cx.notify();
                    }
                }
            });
        })
        .detach();
    }

    fn schedule_ui_refresh_pulse(&mut self, cx: &mut Context<Self>) {
        if self.ui_refresh_pending {
            return;
        }
        self.ui_refresh_pending = true;
        cx.spawn(async move |weak, cx| {
            cx.background_executor()
                .timer(Duration::from_millis(32))
                .await;
            let _ = weak.update(cx, |this, cx| {
                this.ui_refresh_pending = false;
                cx.notify();
            });
        })
        .detach();
    }

    fn update_entry_media(&mut self, path: &Path, meta: lumen_core::MediaMeta) -> bool {
        self.services.media_cache.insert(path.to_path_buf(), meta);
        let mut changed = false;
        let patch_pane = |pane: &mut PaneState| -> bool {
            let mut hit = false;
            if pane.raw_entries.iter().any(|e| e.path == path) {
                for e in &mut pane.raw_entries {
                    if e.path == path {
                        e.media = Some(meta);
                        hit = true;
                    }
                }
            }
            if hit {
                for e in Arc::make_mut(&mut pane.visible_entries) {
                    if e.path == path {
                        e.media = Some(meta);
                    }
                }
                if pane.view_mode == ViewMode::Details && !pane.detail_rows.is_empty() {
                    for (_, e) in Arc::make_mut(&mut pane.detail_rows) {
                        if e.path == path {
                            e.media = Some(meta);
                        }
                    }
                }
            }
            hit
        };
        for tab in &mut self.tabs {
            changed |= patch_pane(&mut tab.left);
            if let Some(ref mut r) = tab.right {
                changed |= patch_pane(r);
            }
        }
        changed
    }

    fn update_entry_dir_size(&mut self, dir: &Path, bytes: u64) -> bool {
        let mut changed = false;
        let patch_pane = |pane: &mut PaneState| -> bool {
            let mut hit = false;
            if pane.raw_entries.iter().any(|e| e.path == dir) {
                for e in &mut pane.raw_entries {
                    if e.path == dir {
                        e.computed_dir_size = Some(bytes);
                        hit = true;
                    }
                }
            }
            if hit {
                for e in Arc::make_mut(&mut pane.visible_entries) {
                    if e.path == dir {
                        e.computed_dir_size = Some(bytes);
                    }
                }
                if pane.view_mode == ViewMode::Details && !pane.detail_rows.is_empty() {
                    for (_, e) in Arc::make_mut(&mut pane.detail_rows) {
                        if e.path == dir {
                            e.computed_dir_size = Some(bytes);
                        }
                    }
                }
            }
            hit
        };
        for tab in &mut self.tabs {
            changed |= patch_pane(&mut tab.left);
            if let Some(ref mut r) = tab.right {
                changed |= patch_pane(r);
            }
        }
        changed
    }

    pub fn request_thumbnail_if_needed(&mut self, entry: &Entry, target_px: u32, cx: &mut Context<Self>) {
        enum DecodedThumb {
            Bgra(lumen_platform::thumbs::PreviewBitmap),
            Rgba(lumen_platform::thumbs::ThumbnailRgba),
        }

        if entry.is_dir()
            || self.services.thumbs.get(&entry.path).is_some()
            || self.services.thumbs.pending.contains(&entry.path)
        {
            return;
        }
        let is_cloud = entry.is_cloud_placeholder();
        let is_media = matches!(entry.category, FileCategory::Image | FileCategory::Video);
        if is_cloud && !is_media {
            return;
        }
        let archive_rel: Option<(PathBuf, String, String)> = {
            let tab = self.active_tab_ref();
            let mut found = None;
            for loc in [
                Some(&tab.left.location),
                tab.right.as_ref().map(|r| &r.location),
            ]
            .into_iter()
            .flatten()
            {
                if let Location::Archive { archive_path, .. } = loc {
                    if let Ok(rel) = entry.path.strip_prefix(archive_path) {
                        found = Some((
                            archive_path.clone(),
                            rel.to_string_lossy().replace('\\', "/"),
                            entry.ext.to_ascii_lowercase(),
                        ));
                        break;
                    }
                }
            }
            found
        };
        if archive_rel.is_some() && entry.category != FileCategory::Image {
            return;
        }
        let max_pending = if is_cloud { 24 } else { 48 };
        if self.services.thumbs.pending.len() >= max_pending {
            return;
        }
        self.services.thumbs.pending.insert(entry.path.clone());
        let p = entry.path.clone();
        let p_bg = p.clone();
        let probe_media = archive_rel.is_none()
            && matches!(
                entry.category,
                FileCategory::Image | FileCategory::Video | FileCategory::Audio
            )
            && entry.media.is_none()
            && !self.services.media_cache.contains_key(&entry.path);
        cx.spawn(async move |weak, cx| {
            let (decoded, meta) = if let Some((ap, inner, ext)) = archive_rel {
                cx.background_executor()
                    .spawn(async move {
                        let bmp = lumen_platform::archive_cli::read_archive_entry_bytes_smart(
                            &ap,
                            &inner,
                            16 * 1024 * 1024,
                        )
                        .ok()
                        .and_then(|bytes| load_preview_image_from_bytes(&ext, &bytes, target_px));
                        let meta = bmp.as_ref().map(|b| lumen_core::MediaMeta {
                            width: b.orig_width,
                            height: b.orig_height,
                            duration_ms: 0,
                            fps_milli: 0,
                        });
                        (bmp.map(DecodedThumb::Bgra), meta)
                    })
                    .await
            } else if is_cloud {
                let (tx, rx) = flume::bounded(1);
                let _ = std::thread::Builder::new()
                    .name("lumen-cloud-thumb".into())
                    .spawn(move || {
                        let cloud_thumb = load_cloud_cached_thumbnail(&p_bg, target_px)
                            .or_else(|| load_cloud_thumbnail(&p_bg, target_px));
                        let meta = if probe_media {
                            read_media_metadata_safe(&p_bg, true).or_else(|| {
                                cloud_thumb.as_ref().map(|t| lumen_core::MediaMeta {
                                    width: t.width,
                                    height: t.height,
                                    duration_ms: 0,
                                    fps_milli: 0,
                                })
                            })
                        } else {
                            None
                        };
                        let thumb = cloud_thumb
                            .or_else(|| extract_shell_icon(&p_bg, target_px as i32))
                            .map(DecodedThumb::Rgba);
                        let _ = tx.send((thumb, meta));
                    });
                rx.recv_async().await.unwrap_or((None, None))
            } else {
                cx.background_executor()
                    .spawn(async move {
                        let meta = if probe_media { read_media_metadata(&p_bg) } else { None };
                        let thumb = load_thumbnail_bgra(&p_bg, target_px).map(DecodedThumb::Bgra);
                        (thumb, meta)
                    })
                    .await
            };
            let _ = weak.update(cx, |this, cx| {
                let ri = decoded.as_ref().and_then(|d| match d {
                    DecodedThumb::Bgra(bmp) => bgra_to_render_image(bmp.width, bmp.height, &bmp.bgra),
                    DecodedThumb::Rgba(rgba) => rgba_to_render_image(rgba),
                });
                if let Some(evicted) = this.services.thumbs.insert(p.clone(), ri) {
                    cx.drop_image(evicted, None);
                }
                if let Some(m) = meta {
                    this.update_entry_media(&p, m);
                }
                this.schedule_ui_refresh_pulse(cx);
            });
        })
        .detach();
    }

    pub fn request_media_probe_if_needed(&mut self, entry: &Entry, cx: &mut Context<Self>) {
        if entry.is_dir() || entry.media.is_some() || entry.is_cloud_placeholder() {
            return;
        }
        if !matches!(entry.category, FileCategory::Image | FileCategory::Video | FileCategory::Audio) {
            return;
        }
        if let Some(&cached) = self.services.media_cache.get(&entry.path) {
            if self.update_entry_media(&entry.path, cached) {
                self.schedule_ui_refresh_pulse(cx);
            }
            return;
        }
        if self.services.media_pending.contains(&entry.path) || self.services.media_pending.len() >= 24 {
            return;
        }
        self.services.media_pending.insert(entry.path.clone());
        let p = entry.path.clone();
        let p_bg = p.clone();
        cx.spawn(async move |weak, cx| {
            let meta = cx
                .background_executor()
                .spawn(async move { read_media_metadata(&p_bg) })
                .await;
            let _ = weak.update(cx, |this, cx| {
                this.services.media_pending.remove(&p);
                if let Some(m) = meta {
                    this.update_entry_media(&p, m);
                    this.schedule_ui_refresh_pulse(cx);
                }
            });
        })
        .detach();
    }

    pub fn compute_selected_dir_sizes(&mut self, cx: &mut Context<Self>) {
        let targets: Vec<PathBuf> = self
            .active_pane()
            .selected_entries()
            .into_iter()
            .filter(|e| e.is_dir())
            .map(|e| e.path)
            .collect();
        let targets = if targets.is_empty() {
            self.active_pane()
                .visible_entries
                .iter()
                .filter(|e| e.is_dir())
                .take(40)
                .map(|e| e.path.clone())
                .collect()
        } else {
            targets
        };
        for dir in targets {
            if self.services.dir_size_pending.contains(&dir) {
                continue;
            }
            self.services.dir_size_pending.insert(dir.clone());
            let dir_bg = dir.clone();
            cx.spawn(async move |weak, cx| {
                let sum = cx
                    .background_executor()
                    .spawn(async move { compute_folder_size(&dir_bg, &AtomicBool::new(false)) })
                    .await;
                let _ = weak.update(cx, |this, cx| {
                    this.services.dir_size_pending.remove(&dir);
                    if let Some(s) = sum {
                        this.services.dir_sizes.insert(dir.clone(), s.bytes);
                        this.update_entry_dir_size(&dir, s.bytes);
                        cx.notify();
                    }
                });
            })
            .detach();
        }
    }

    pub fn save_folder_view_pref(&mut self) {
        let pane = self.active_pane();
        if let Some(p) = pane.location.as_path() {
            self.services.settings.folder_prefs.insert(
                p.to_string_lossy().to_lowercase(),
                FolderViewPref {
                    view_mode: pane.view_mode,
                    sort: pane.sort,
                    grid_size: pane.grid_size,
                },
            );
            let _ = self.services.settings.save();
        }
    }

    pub fn set_pane_view_mode(&mut self, mode: ViewMode, cx: &mut Context<Self>) {
        let idx = self.active_tab;
        let side = self.active_tab_ref().active_side;
        let prev_mode = self.active_pane().view_mode;

        if prev_mode == ViewMode::Columns && mode != ViewMode::Columns {
            let target = {
                let p = self.active_pane();
                let next_child = p.columns.get(p.active_col + 1).and_then(|next_col| {
                    let sel_matches = p
                        .columns
                        .get(p.active_col)
                        .and_then(|cur| cur.selected_path.as_ref())
                        .is_some_and(|sp| sp == &next_col.dir);
                    sel_matches.then_some((next_col.dir.clone(), next_col.selected_path.clone()))
                });
                let cur_col = p
                    .columns
                    .get(p.active_col)
                    .map(|c| (c.dir.clone(), c.selected_path.clone()));
                next_child.or(cur_col)
            };
            if let Some((col_dir, col_sel)) = target {
                if Some(&col_dir) != self.active_pane().location.as_path() {
                    self.navigate_active(Location::Path(col_dir), true, cx);
                    let pane_mut = self.active_pane_mut();
                    pane_mut.view_mode = mode;
                    pane_mut.cursor_idx = None;
                    pane_mut.selection.clear();
                    if let Some(sp) = col_sel {
                        pane_mut.selection.insert(sp);
                    }
                    self.services.settings.default_view_mode = mode;
                    self.save_folder_view_pref();
                    let _ = self.services.settings.save();
                    cx.notify();
                    return;
                }
            }
        }

        self.active_pane_mut().view_mode = mode;
        self.services.settings.default_view_mode = mode;
        if mode == ViewMode::Columns {
            self.sync_columns_root(idx, side);
        } else if mode == ViewMode::Details {
            self.active_pane_mut().rebuild_detail_rows();
        } else if mode == ViewMode::Gallery {
            if self.active_pane().focused_entry().is_none()
                && !self.active_pane().visible_entries.is_empty()
            {
                self.active_pane_mut().select_single(0);
            }
            self.update_preview_for_selection(cx);
        }
        self.save_folder_view_pref();
        self.mark_dialog_jump_dirty();
        let _ = self.services.settings.save();
        cx.notify();
    }

    pub fn toggle_detail_dir_expand(&mut self, side: PaneSide, dir: PathBuf, cx: &mut Context<Self>) {
        let tab_idx = self.active_tab;
        let tab_id = self.tabs[tab_idx].id;
        let pane = match side {
            PaneSide::Right => match self.tabs[tab_idx].right.as_mut() {
                Some(r) => r,
                None => return,
            },
            PaneSide::Left => &mut self.tabs[tab_idx].left,
        };
        if pane.expanded_dirs.remove(&dir) {
            pane.expanded_loading.remove(&dir);
            pane.rebuild_detail_rows();
            cx.notify();
            return;
        }
        pane.expanded_dirs.insert(dir.clone());
        if pane.expanded_children.contains_key(&dir) {
            pane.rebuild_detail_rows();
            cx.notify();
            return;
        }
        pane.expanded_loading.insert(dir.clone());
        pane.rebuild_detail_rows();
        cx.notify();

        let dir_bg = dir.clone();
        let dir_sizes_snap = self.services.dir_sizes.clone();
        cx.spawn(async move |weak, cx| {
            let children = cx
                .background_executor()
                .spawn(async move {
                    let mut collected = Vec::new();
                    let _ = list_dir_batched(&dir_bg, 1024, &|| false, &mut |mut chunk| {
                        for e in &mut chunk {
                            if e.is_dir() {
                                if let Some(&sz) = dir_sizes_snap.get(&e.path) {
                                    e.computed_dir_size = Some(sz);
                                }
                            }
                        }
                        collected.extend(chunk);
                    });
                    collected
                })
                .await;
            let _ = weak.update(cx, |this, cx| {
                let Some(t_idx) = this.tabs.iter().position(|t| t.id == tab_id) else {
                    return;
                };
                let p = match side {
                    PaneSide::Right => match this.tabs[t_idx].right.as_mut() {
                        Some(r) => r,
                        None => return,
                    },
                    PaneSide::Left => &mut this.tabs[t_idx].left,
                };
                p.expanded_loading.remove(&dir);
                if p.expanded_dirs.contains(&dir) {
                    p.expanded_children.insert(dir, children);
                    p.rebuild_detail_rows();
                    cx.notify();
                }
            });
        })
        .detach();
    }

    fn clear_spring_open(&mut self) {
        self.spring_hover = None;
    }

    fn schedule_spring_open(&mut self, target: SpringTarget, cx: &mut Context<Self>) {
        if self.spring_hover.as_ref().is_some_and(|(t, _)| t == &target) {
            return;
        }
        self.spring_gen += 1;
        let spring_token = self.spring_gen;
        self.spring_hover = Some((target.clone(), spring_token));
        cx.spawn(async move |weak, cx| {
            cx.background_executor().timer(Duration::from_millis(650)).await;
            let _ = weak.update(cx, |this, cx| {
                if is_external_drag_active() {
                    this.spring_hover = None;
                    return;
                }
                let matches = this
                    .spring_hover
                    .as_ref()
                    .is_some_and(|(t, g)| *g == spring_token && t == &target);
                if !matches {
                    return;
                }
                this.spring_hover = None;
                match target {
                    SpringTarget::Dir {
                        side,
                        col_idx: Some(ci),
                        path,
                    } => {
                        let item_idx = this
                            .active_pane()
                            .columns
                            .get(ci)
                            .and_then(|c| c.entries.iter().position(|e| e.path == path));
                        if let Some(ii) = item_idx {
                            this.select_column_entry_mod(side, ci, ii, false, false, cx);
                        }
                    }
                    SpringTarget::Dir {
                        side,
                        col_idx: None,
                        path,
                    } => {
                        let idx = this.active_tab;
                        this.navigate_pane(idx, side, Location::Path(path), true, cx);
                    }
                    SpringTarget::Loc { side, loc } => {
                        let idx = this.active_tab;
                        this.navigate_pane(idx, side, loc, true, cx);
                    }
                }
            });
        })
        .detach();
    }

    fn new_folder_from_selection(&mut self, cx: &mut Context<Self>) {
        let selected = self.active_pane().selected_entries();
        if selected.is_empty() {
            self.push_toast("请先选择要归拢的文件或文件夹", cx);
            return;
        }
        let Some(parent_dir) = self
            .active_pane()
            .active_target_dir()
            .or_else(|| selected[0].path.parent().map(PathBuf::from))
        else {
            self.push_toast("当前位置不支持新建文件夹", cx);
            return;
        };
        let mut new_dir = parent_dir.join("新建文件夹");
        let mut suffix = 2usize;
        while new_dir.exists() {
            new_dir = parent_dir.join(format!("新建文件夹 ({suffix})"));
            suffix += 1;
        }
        if let Err(e) = std::fs::create_dir(&new_dir) {
            self.push_error(format!("创建文件夹失败：{e}"), cx);
            return;
        }
        let srcs: Vec<PathBuf> = selected
            .into_iter()
            .map(|e| e.path)
            .filter(|p| p != &new_dir)
            .collect();
        for src in &srcs {
            if let Some(name) = src.file_name() {
                self.services.tags.rename_path(src, &new_dir.join(name));
            }
        }
        self.services.sync_tags_snap();
        let _ = self.services.tags.save(&SharedServices::tags_file_path());
        self.start_transfer_with_resolution(TransferOp::Move, srcs, new_dir, ConflictAction::KeepBoth, cx);
    }

    fn sync_columns_root(&mut self, tab_idx: usize, side: PaneSide) {
        if tab_idx >= self.tabs.len() {
            return;
        }
        let pane = match side {
            PaneSide::Right => match self.tabs[tab_idx].right.as_mut() {
                Some(r) => r,
                None => return,
            },
            PaneSide::Left => &mut self.tabs[tab_idx].left,
        };
        if let Some(root_dir) = pane.location.as_path().cloned() {
            let same_root = pane.columns.first().is_some_and(|c| c.dir == root_dir);
            if same_root {
                pane.columns[0].entries = pane.visible_entries.clone();
                pane.columns[0].loading = pane.loading;
            } else {
                pane.columns = vec![ColumnNode {
                    dir: root_dir,
                    entries: pane.visible_entries.clone(),
                    loading: pane.loading,
                    error: pane.error.clone(),
                    selected_path: None,
                    anchor_idx: None,
                    scroll: gpui::UniformListScrollHandle::new(),
                    generation: 1,
                }];
                pane.active_col = 0;
                self.mark_dialog_jump_dirty();
            }
        } else {
            pane.columns.clear();
            pane.active_col = 0;
        }
    }

    fn select_column_entry(
        &mut self,
        side: PaneSide,
        col_idx: usize,
        item_idx: usize,
        cx: &mut Context<Self>,
    ) {
        self.select_column_entry_mod(side, col_idx, item_idx, false, false, cx);
    }

    fn select_column_entry_mod(
        &mut self,
        side: PaneSide,
        col_idx: usize,
        item_idx: usize,
        shift: bool,
        ctrl: bool,
        cx: &mut Context<Self>,
    ) {
        let tab_idx = self.active_tab;
        let tab_id = self.tabs[tab_idx].id;
        let show_hidden = self.services.settings.show_hidden;
        let show_system = self.services.settings.show_system;

        let tab = &mut self.tabs[tab_idx];
        tab.active_side = side;
        let pane = match side {
            PaneSide::Right => match tab.right.as_mut() {
                Some(r) => r,
                None => return,
            },
            PaneSide::Left => &mut tab.left,
        };

        let Some(entry) = pane
            .columns
            .get(col_idx)
            .and_then(|c| c.entries.get(item_idx))
            .cloned()
        else {
            return;
        };

        let same_col = pane.active_col == col_idx;
        pane.active_col = col_idx;
        pane.columns[col_idx]
            .scroll
            .scroll_to_item(item_idx, ScrollStrategy::Top);

        if shift {
            let max_idx = pane.columns[col_idx].entries.len().saturating_sub(1);
            let anchor = if same_col {
                pane.columns[col_idx].anchor_idx.unwrap_or(item_idx).min(max_idx)
            } else {
                0
            };
            let lo = anchor.min(item_idx);
            let hi = anchor.max(item_idx).min(max_idx);
            pane.selection.clear();
            for i in lo..=hi {
                if let Some(e) = pane.columns[col_idx].entries.get(i) {
                    pane.selection.insert(e.path.clone());
                }
            }
            if !same_col {
                pane.columns[col_idx].anchor_idx = Some(anchor);
            } else if pane.columns[col_idx].anchor_idx.is_none() {
                pane.columns[col_idx].anchor_idx = Some(anchor);
            }
            pane.columns[col_idx].selected_path = Some(entry.path.clone());
            pane.columns.truncate(col_idx + 1);
            self.ensure_dir_watcher(tab_idx, side, cx);
            self.trigger_preview_load(Some(entry), 0, cx);
            cx.notify();
            return;
        }

        if ctrl {
            if !same_col {
                pane.selection.clear();
            }
            if !pane.selection.remove(&entry.path) {
                pane.selection.insert(entry.path.clone());
            }
            pane.columns[col_idx].anchor_idx = Some(item_idx);
            pane.columns[col_idx].selected_path = if pane.selection.contains(&entry.path) {
                Some(entry.path.clone())
            } else {
                pane.columns[col_idx]
                    .entries
                    .iter()
                    .find(|e| pane.selection.contains(&e.path))
                    .map(|e| e.path.clone())
            };
            pane.columns.truncate(col_idx + 1);
            let focus = pane
                .columns
                .get(col_idx)
                .and_then(|c| c.selected_path.as_ref())
                .and_then(|sp| pane.columns[col_idx].entries.iter().find(|e| &e.path == sp))
                .cloned();
            self.ensure_dir_watcher(tab_idx, side, cx);
            self.trigger_preview_load(focus, 0, cx);
            cx.notify();
            return;
        }

        pane.columns[col_idx].selected_path = Some(entry.path.clone());
        pane.columns[col_idx].anchor_idx = Some(item_idx);
        pane.columns.truncate(col_idx + 1);
        pane.selection.clear();
        pane.selection.insert(entry.path.clone());

        let sort_spec = pane.sort;
        let is_dir = entry.is_dir();

        if is_dir && !matches!(pane.location, Location::RecycleBin) {
            let child_dir = entry.path.clone();
            let child_gen = pane.generation.wrapping_add(col_idx as u64 + 100);
            pane.columns.push(ColumnNode {
                dir: child_dir.clone(),
                entries: Arc::new(Vec::new()),
                loading: true,
                error: None,
                selected_path: None,
                anchor_idx: None,
                scroll: gpui::UniformListScrollHandle::new(),
                generation: child_gen,
            });
            let scroll_target = pane.columns.len().saturating_sub(1);
            pane.columns_h_scroll.scroll_to_item(scroll_target);
            self.ensure_dir_watcher(tab_idx, side, cx);
            self.trigger_preview_load(Some(entry), 0, cx);
            cx.notify();

            let dir_sizes_snap = self.services.dir_sizes.clone();
            cx.spawn(async move |weak, cx| {
                let res = cx
                    .background_executor()
                    .spawn(async move {
                        let mut all = Vec::new();
                        let list_res = list_dir_batched(
                            &child_dir,
                            4096,
                            &|| false,
                            &mut |mut chunk| {
                                for e in &mut chunk {
                                    if !show_hidden && e.is_hidden() {
                                        continue;
                                    }
                                    if !show_system && e.is_system() {
                                        continue;
                                    }
                                    if e.is_dir() {
                                        if let Some(&sz) = dir_sizes_snap.get(&e.path) {
                                            e.computed_dir_size = Some(sz);
                                        }
                                    }
                                    all.push(e.clone());
                                }
                            },
                        );
                        lumen_core::sort::sort_entries(&mut all, sort_spec);
                        (list_res.err().map(|e| e.to_string()), all)
                    })
                    .await;

                let _ = weak.update(cx, |this, cx| {
                    let Some(t_idx) = this.tabs.iter().position(|t| t.id == tab_id) else {
                        return;
                    };
                    let p = match side {
                        PaneSide::Right => match this.tabs[t_idx].right.as_mut() {
                            Some(r) => r,
                            None => return,
                        },
                        PaneSide::Left => &mut this.tabs[t_idx].left,
                    };
                    if let Some(col) = p.columns.get_mut(col_idx + 1) {
                        if col.generation == child_gen {
                            col.loading = false;
                            col.error = res.0;
                            col.entries = Arc::new(res.1);
                            p.columns_h_scroll.scroll_to_item(col_idx + 1);
                            this.mark_dialog_jump_dirty();
                            cx.notify();
                        }
                    }
                });
            })
            .detach();
        } else {
            // File selected: show right-most inspector column cleanly
            pane.columns_h_scroll.scroll_to_item(col_idx + 1);
            self.trigger_preview_load(Some(entry), 0, cx);
            cx.notify();
        }
    }

    fn reload_column_at(&mut self, tab_id: u64, side: PaneSide, col_idx: usize, cx: &mut Context<Self>) {
        let Some(t_idx) = self.tabs.iter().position(|t| t.id == tab_id) else {
            return;
        };
        let show_hidden = self.services.settings.show_hidden;
        let show_system = self.services.settings.show_system;
        let (col_dir, sort_spec, child_gen) = {
            let p = match side {
                PaneSide::Right => match self.tabs[t_idx].right.as_mut() {
                    Some(r) => r,
                    None => return,
                },
                PaneSide::Left => &mut self.tabs[t_idx].left,
            };
            let Some(col) = p.columns.get_mut(col_idx) else {
                return;
            };
            col.loading = true;
            col.error = None;
            col.generation = col.generation.wrapping_add(1);
            (col.dir.clone(), p.sort, col.generation)
        };
        cx.notify();

        let dir_sizes_snap = self.services.dir_sizes.clone();
        cx.spawn(async move |weak, cx| {
            let res = cx
                .background_executor()
                .spawn(async move {
                    let mut all = Vec::new();
                    let list_res = list_dir_batched(
                        &col_dir,
                        4096,
                        &|| false,
                        &mut |mut chunk| {
                            for e in &mut chunk {
                                if !show_hidden && e.is_hidden() {
                                    continue;
                                }
                                if !show_system && e.is_system() {
                                    continue;
                                }
                                if e.is_dir() {
                                    if let Some(&sz) = dir_sizes_snap.get(&e.path) {
                                        e.computed_dir_size = Some(sz);
                                    }
                                }
                                all.push(e.clone());
                            }
                        },
                    );
                    lumen_core::sort::sort_entries(&mut all, sort_spec);
                    (list_res.err().map(|e| e.to_string()), all)
                })
                .await;

            let _ = weak.update(cx, |this, cx| {
                let Some(ti) = this.tabs.iter().position(|t| t.id == tab_id) else {
                    return;
                };
                let p = match side {
                    PaneSide::Right => match this.tabs[ti].right.as_mut() {
                        Some(r) => r,
                        None => return,
                    },
                    PaneSide::Left => &mut this.tabs[ti].left,
                };
                if let Some(col) = p.columns.get_mut(col_idx) {
                    if col.generation == child_gen {
                        col.loading = false;
                        col.error = res.0;
                        col.entries = Arc::new(res.1);
                        this.mark_dialog_jump_dirty();
                        cx.notify();
                    }
                }
            });
        })
        .detach();
    }

    fn request_folder_permission(
        &mut self,
        side: PaneSide,
        col_idx: Option<usize>,
        target_dir: PathBuf,
        cx: &mut Context<Self>,
    ) {
        let tab_id = self.active_tab_ref().id;
        cx.spawn(async move |weak, cx| {
            let res = cx
                .background_executor()
                .spawn(async move { grant_directory_access(&target_dir) })
                .await;
            let _ = weak.update(cx, |this, cx| match res {
                Ok(true) => {
                    this.push_toast("已获取目录访问权限", cx);
                    if let Some(ci) = col_idx {
                        this.reload_column_at(tab_id, side, ci, cx);
                    } else if let Some(ti) = this.tabs.iter().position(|t| t.id == tab_id) {
                        this.reload_pane(ti, side, cx);
                    }
                }
                Ok(false) => this.push_toast("已取消管理员授权", cx),
                Err(e) => this.push_error(format!("获取权限失败：{e}"), cx),
            });
        })
        .detach();
    }

    fn step_column_cursor(&mut self, delta: isize, shift: bool, cx: &mut Context<Self>) {
        let side = self.active_tab_ref().active_side;
        let col_idx = self.active_pane().active_col;
        let Some(col) = self.active_pane().columns.get(col_idx) else {
            return;
        };
        if col.entries.is_empty() {
            return;
        }
        let cur_idx = col
            .selected_path
            .as_ref()
            .and_then(|sel| col.entries.iter().position(|e| &e.path == sel));
        let next_idx = match cur_idx {
            Some(i) => (i as isize + delta).clamp(0, (col.entries.len() - 1) as isize) as usize,
            None => 0,
        };
        self.select_column_entry_mod(side, col_idx, next_idx, shift, false, cx);
    }

    fn handle_entry_mouse_down(
        &mut self,
        side: PaneSide,
        col_idx: Option<usize>,
        item_idx: usize,
        entry: &Entry,
        click_count: usize,
        shift: bool,
        ctrl: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.item_mouse_down_consumed = true;
        self.context_menu = None;
        self.active_tab_mut().active_side = side;

        if click_count >= 2 {
            self.open_entry(entry, cx);
            return;
        }

        let already_multi = !shift
            && !ctrl
            && self.active_pane().selection.len() > 1
            && self.active_pane().selection.contains(&entry.path);

        if let Some(ci) = col_idx {
            if already_multi {
                let pane = self.active_pane_mut();
                pane.active_col = ci;
                if let Some(col) = pane.columns.get_mut(ci) {
                    col.selected_path = Some(entry.path.clone());
                }
                self.focus_handle.focus(window, cx);
                cx.notify();
            } else {
                self.select_column_entry_mod(side, ci, item_idx, shift, ctrl, cx);
                self.focus_handle.focus(window, cx);
            }
            return;
        }

        if already_multi {
            self.active_pane_mut().cursor_idx = Some(item_idx);
            self.focus_handle.focus(window, cx);
            cx.notify();
            return;
        }

        if shift {
            self.active_pane_mut().range_select(item_idx);
        } else if ctrl {
            self.active_pane_mut().toggle_select(item_idx);
        } else {
            self.active_pane_mut().select_single(item_idx);
        }
        self.focus_handle.focus(window, cx);
        self.update_preview_for_selection(cx);
        cx.notify();
    }

    fn handle_entry_click_collapse(
        &mut self,
        side: PaneSide,
        col_idx: Option<usize>,
        item_idx: usize,
        path: &Path,
        shift: bool,
        ctrl: bool,
        cx: &mut Context<Self>,
    ) {
        if shift || ctrl {
            return;
        }
        self.active_tab_mut().active_side = side;
        let should_collapse = self.active_pane().selection.len() > 1
            && self.active_pane().selection.contains(path);
        if !should_collapse {
            return;
        }
        if let Some(ci) = col_idx {
            self.select_column_entry_mod(side, ci, item_idx, false, false, cx);
        } else {
            self.active_pane_mut().select_single(item_idx);
            self.update_preview_for_selection(cx);
            cx.notify();
        }
    }

    fn begin_marquee(
        &mut self,
        side: PaneSide,
        view_mode: ViewMode,
        col_idx: Option<usize>,
        _pane_content_w: f32,
        pos: gpui::Point<gpui::Pixels>,
        shift: bool,
        ctrl: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if std::mem::take(&mut self.item_mouse_down_consumed) {
            return;
        }
        self.context_menu = None;
        self.active_tab_mut().active_side = side;
        if let Some(ci) = col_idx {
            let pane = self.active_pane_mut();
            pane.active_col = ci;
            pane.columns.truncate(ci + 1);
            if !shift && !ctrl {
                if let Some(col) = pane.columns.get_mut(ci) {
                    col.selected_path = None;
                    col.anchor_idx = None;
                }
            }
        }
        let base_selection = if shift || ctrl {
            self.active_pane().selection.clone()
        } else {
            self.active_pane_mut().selection.clear();
            self.active_pane_mut().cursor_idx = None;
            HashSet::new()
        };
        self.marquee = Some(MarqueeState {
            side,
            view_mode,
            col_idx,
            anchor: pos,
            current: pos,
            base_selection,
        });
        self.focus_handle.focus(window, cx);
        cx.notify();
    }

    fn update_marquee_selection(&mut self, pos: gpui::Point<gpui::Pixels>, cx: &mut Context<Self>) {
        let Some(ref mut mq_ref) = self.marquee else {
            return;
        };
        mq_ref.current = pos;
        let mq = mq_ref.clone();

        let x0 = mq.anchor.x.min(mq.current.x);
        let y0 = mq.anchor.y.min(mq.current.y);
        let x1 = mq.anchor.x.max(mq.current.x);
        let y1 = mq.anchor.y.max(mq.current.y);
        if (x1 - x0) < px(3.0) && (y1 - y0) < px(3.0) {
            return;
        }

        let overlaps = |ax0: gpui::Pixels, ay0: gpui::Pixels, ax1: gpui::Pixels, ay1: gpui::Pixels| -> bool {
            ax0 <= x1 && ax1 >= x0 && ay0 <= y1 && ay1 >= y0
        };

        let row_h_details = scaled_px(self.services.settings.density.row_height());
        let row_h_col = scaled_px(28.0);
        let active_tab = self.active_tab;
        let pane = match mq.side {
            PaneSide::Right => match self.tabs[active_tab].right.as_mut() {
                Some(r) => r,
                None => return,
            },
            PaneSide::Left => &mut self.tabs[active_tab].left,
        };

        let mut hits: Vec<(usize, PathBuf)> = Vec::new();
        match mq.view_mode {
            ViewMode::Grid => {
                let cols = pane.grid_cols.max(1);
                let tile_sz = pane.grid_size;
                let tile_w = scaled_px(tile_sz);
                let tile_h = scaled_px((tile_sz - 16.0) * 0.78 + 42.0);
                let row_h_grid = scaled_px((tile_sz - 16.0) * 0.78 + 52.0);
                let pad_x = scaled_px(12.0);
                let pad_y = scaled_px(5.0);
                let gap_x = scaled_px(10.0);
                let (bounds, offset) = {
                    let guard = pane.grid_scroll.0.borrow();
                    (guard.base_handle.bounds(), guard.base_handle.offset())
                };
                if x0 <= bounds.origin.x + bounds.size.width && x1 >= bounds.origin.x {
                    for (idx, e) in pane.visible_entries.iter().enumerate() {
                        let row = idx / cols;
                        let col = idx % cols;
                        let rx0 = bounds.origin.x + pad_x + (tile_w + gap_x) * (col as f32);
                        let rx1 = rx0 + tile_w;
                        let ry0 = bounds.origin.y + offset.y + row_h_grid * (row as f32) + pad_y;
                        let ry1 = ry0 + tile_h;
                        if overlaps(rx0, ry0, rx1, ry1) {
                            hits.push((idx, e.path.clone()));
                        }
                    }
                }
            }
            ViewMode::Details => {
                let (bounds, offset) = {
                    let guard = pane.list_scroll.0.borrow();
                    (guard.base_handle.bounds(), guard.base_handle.offset())
                };
                if x0 <= bounds.origin.x + bounds.size.width && x1 >= bounds.origin.x {
                    for (idx, (_, e)) in pane.detail_rows.iter().enumerate() {
                        let ry0 = bounds.origin.y + offset.y + row_h_details * idx as f32;
                        let ry1 = ry0 + row_h_details;
                        if ry0 <= y1 && ry1 >= y0 {
                            hits.push((idx, e.path.clone()));
                        }
                    }
                }
            }
            ViewMode::Columns => {
                let ci = mq.col_idx.unwrap_or(pane.active_col);
                if let Some(col) = pane.columns.get(ci) {
                    let (bounds, offset) = {
                        let guard = col.scroll.0.borrow();
                        (guard.base_handle.bounds(), guard.base_handle.offset())
                    };
                    if x0 <= bounds.origin.x + bounds.size.width && x1 >= bounds.origin.x {
                        for (idx, e) in col.entries.iter().enumerate() {
                            let ry0 = bounds.origin.y + offset.y + row_h_col * idx as f32;
                            let ry1 = ry0 + row_h_col;
                            if ry0 <= y1 && ry1 >= y0 {
                                hits.push((idx, e.path.clone()));
                            }
                        }
                    }
                }
            }
            ViewMode::Gallery => {
                let start = gallery_strip_start(
                    pane.visible_entries.len(),
                    pane.cursor_idx.unwrap_or(0),
                );
                let end = (start + 80).min(pane.visible_entries.len());
                for strip_i in 0..end.saturating_sub(start) {
                    let idx = start + strip_i;
                    if let Some(b) = pane.gallery_strip_scroll.bounds_for_item(strip_i) {
                        if overlaps(
                            b.origin.x,
                            b.origin.y,
                            b.origin.x + b.size.width,
                            b.origin.y + b.size.height,
                        ) {
                            hits.push((idx, pane.visible_entries[idx].path.clone()));
                        }
                    }
                }
            }
        }

        pane.selection = mq.base_selection;
        for (_, p) in &hits {
            pane.selection.insert(p.clone());
        }
        if let Some((last_idx, last_p)) = hits.last() {
            pane.cursor_idx = Some(*last_idx);
            if mq.view_mode == ViewMode::Columns {
                let ci = mq.col_idx.unwrap_or(pane.active_col);
                if let Some(col) = pane.columns.get_mut(ci) {
                    col.selected_path = Some(last_p.clone());
                    col.anchor_idx = hits.first().map(|(i, _)| *i);
                }
            }
        }
        cx.notify();
    }

    fn step_column_depth(&mut self, delta: isize, cx: &mut Context<Self>) {
        let side = self.active_tab_ref().active_side;
        let pane = self.active_pane();
        let cur_col = pane.active_col;
        if delta > 0 {
            let next_col = cur_col + 1;
            if let Some(col) = pane.columns.get(next_col) {
                if !col.entries.is_empty() {
                    let target_idx = col
                        .selected_path
                        .as_ref()
                        .and_then(|sel| col.entries.iter().position(|e| &e.path == sel))
                        .unwrap_or(0);
                    self.select_column_entry(side, next_col, target_idx, cx);
                }
            }
        } else if delta < 0 && cur_col > 0 {
            let prev_col = cur_col - 1;
            let pane_mut = self.active_pane_mut();
            pane_mut.active_col = prev_col;
            if let Some(col) = pane_mut.columns.get(prev_col) {
                if let Some(ref sel) = col.selected_path {
                    pane_mut.selection.clear();
                    pane_mut.selection.insert(sel.clone());
                }
            }
            pane_mut.columns_h_scroll.scroll_to_item(prev_col);
            self.update_preview_for_selection(cx);
            cx.notify();
        }
    }

    pub fn toggle_sort_column(&mut self, key: SortKey, cx: &mut Context<Self>) {
        let pane = self.active_pane_mut();
        if pane.sort.key == key {
            pane.sort.dir = pane.sort.dir.toggle();
        } else {
            pane.sort.key = key;
            pane.sort.dir = match key {
                SortKey::Modified | SortKey::Created | SortKey::Size | SortKey::Resolution | SortKey::Duration => {
                    SortDir::Desc
                }
                _ => SortDir::Asc,
            };
        }
        pane.recompute_visible();
        self.save_folder_view_pref();
        cx.notify();
    }

    pub fn create_new_entry(&mut self, parent: &Path, name: &str, is_dir: bool, cx: &mut Context<Self>) {
        if let Some(issue) = lumen_core::rename::validate_windows_filename(name) {
            self.push_error(issue.message_zh(), cx);
            return;
        }
        let target = parent.join(name);
        if target.exists() {
            self.push_error("目标名称已存在", cx);
            return;
        }
        let res = if is_dir {
            std::fs::create_dir(&target)
        } else {
            std::fs::File::create(&target).map(|_| ())
        };
        match res {
            Ok(()) => {
                if is_dir {
                    self.services
                        .undo
                        .push(UndoableAction::NewFolder { path: target.clone() });
                }
                let idx = self.active_tab;
                let side = self.active_tab_ref().active_side;
                self.reload_pane(idx, side, cx);
                self.services.index.refresh_directory(parent);
                self.push_toast(format!("已创建：{name}"), cx);
            }
            Err(e) => self.push_error(format!("创建失败：{e}"), cx),
        }
    }

    pub fn commit_inline_rename(&mut self, new_name: &str, window: &mut Window, cx: &mut Context<Self>) {
        let Some(old_path) = self.inline_rename_target.take() else {
            return;
        };
        let trimmed = new_name.trim();
        let old_name = old_path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        if trimmed.is_empty() || trimmed == old_name {
            self.focus_handle.focus(window, cx);
            cx.notify();
            return;
        }
        if let Some(issue) = lumen_core::rename::validate_windows_filename(trimmed) {
            self.push_error(issue.message_zh(), cx);
            self.focus_handle.focus(window, cx);
            cx.notify();
            return;
        }
        let Some(parent) = old_path.parent() else {
            return;
        };
        let new_path = parent.join(trimmed);
        if new_path.exists() && !old_name.eq_ignore_ascii_case(trimmed) {
            self.push_error("该名称与现有项目冲突", cx);
            self.focus_handle.focus(window, cx);
            cx.notify();
            return;
        }
        match std::fs::rename(&old_path, &new_path) {
            Ok(()) => {
                self.services.undo.push(UndoableAction::Rename {
                    parent: parent.to_path_buf(),
                    old_name,
                    new_name: trimmed.to_owned(),
                });
                self.services.tags.rename_path(&old_path, &new_path);
                self.services.sync_tags_snap();
                let _ = self.services.tags.save(&SharedServices::tags_file_path());
                let idx = self.active_tab;
                let side = self.active_tab_ref().active_side;
                self.reload_pane(idx, side, cx);
                self.services.index.refresh_directory(parent);
                self.push_toast(format!("已重命名为 {trimmed}"), cx);
            }
            Err(e) => self.push_error(format!("重命名失败：{e}"), cx),
        }
        self.focus_handle.focus(window, cx);
        cx.notify();
    }

    pub fn execute_batch_rename(
        &mut self,
        parent: &Path,
        preview: &[RenamePreviewItem],
        cx: &mut Context<Self>,
    ) {
        let steps = match plan_rename_steps(preview) {
            Ok(s) => s,
            Err(e) => {
                if let Some(DialogKind::BatchRename { error_msg, .. }) = &mut this_dialog_mut(&mut self.dialog) {
                    *error_msg = Some(e);
                }
                cx.notify();
                return;
            }
        };
        if steps.is_empty() {
            self.dialog = None;
            cx.notify();
            return;
        }

        let mut completed_rev: Vec<(String, String)> = Vec::new();
        for step in &steps {
            let from = parent.join(&step.from);
            let to = parent.join(&step.to);
            if let Err(e) = std::fs::rename(&from, &to) {
                // Roll back already executed steps in reverse order on failure!
                for (rf, rt) in completed_rev.into_iter().rev() {
                    let _ = std::fs::rename(parent.join(rt), parent.join(rf));
                }
                if let Some(DialogKind::BatchRename { error_msg, .. }) = &mut self.dialog {
                    *error_msg = Some(format!("重命名失败并已回滚：{e}"));
                }
                cx.notify();
                return;
            }
            completed_rev.push((step.from.clone(), step.to.clone()));
        }

        let undo_pairs: Vec<(String, String)> = preview
            .iter()
            .filter(|p| p.changed)
            .map(|p| (p.old_name.clone(), p.new_name.clone()))
            .collect();
        let changed_n = undo_pairs.len();
        self.services.undo.push(UndoableAction::BatchRename {
            parent: parent.to_path_buf(),
            pairs: undo_pairs,
        });

        self.dialog = None;
        let idx = self.active_tab;
        let side = self.active_tab_ref().active_side;
        self.reload_pane(idx, side, cx);
        self.services.index.refresh_directory(parent);
        self.push_toast(format!("已完成批量重命名 ({changed_n} 项)"), cx);
    }

    pub fn recycle_paths(&mut self, paths: Vec<PathBuf>, cx: &mut Context<Self>) {
        if paths.is_empty() {
            return;
        }
        let count = paths.len();
        let tab_idx = self.active_tab;
        let side = self.active_tab_ref().active_side;
        cx.spawn(async move |weak, cx| {
            let res = cx
                .background_executor()
                .spawn(async move { move_to_recycle_bin(&paths) })
                .await;
            let _ = weak.update(cx, |this, cx| match res {
                Ok(pairs) => {
                    if !pairs.is_empty() {
                        for pair in &pairs {
                            this.services.shelf.retain(|p| p != &pair.original_path);
                        }
                        this.services
                            .undo
                            .push(UndoableAction::FastRecycle { items: pairs });
                    }
                    this.reload_pane(tab_idx, side, cx);
                    this.push_toast(format!("已移至回收站 ({count} 项)"), cx);
                }
                Err(e) => this.push_error(format!("移至回收站失败：{e}"), cx),
            });
        })
        .detach();
    }

    pub fn perform_permanent_delete(&mut self, paths: Vec<PathBuf>, cx: &mut Context<Self>) {
        if paths.is_empty() {
            return;
        }
        let count = paths.len();
        let tab_idx = self.active_tab;
        let side = self.active_tab_ref().active_side;
        let in_bin = matches!(self.active_pane().location, Location::RecycleBin);
        cx.spawn(async move |weak, cx| {
            let res = cx
                .background_executor()
                .spawn(async move {
                    if in_bin {
                        for p in &paths {
                            delete_bin_item_permanently(&p.to_string_lossy())?;
                        }
                        Ok(())
                    } else {
                        delete_permanently(&paths)
                    }
                })
                .await;
            let _ = weak.update(cx, |this, cx| match res {
                Ok(()) => {
                    this.reload_pane(tab_idx, side, cx);
                    this.push_toast(format!("已永久删除 {count} 项"), cx);
                }
                Err(e) => this.push_error(format!("删除失败：{e}"), cx),
            });
        })
        .detach();
    }

    pub fn perform_empty_recycle_bin(&mut self, cx: &mut Context<Self>) {
        let tab_idx = self.active_tab;
        let side = self.active_tab_ref().active_side;
        cx.spawn(async move |weak, cx| {
            let res = cx
                .background_executor()
                .spawn(async move { empty_recycle_bin() })
                .await;
            let _ = weak.update(cx, |this, cx| match res {
                Ok(()) => {
                    this.reload_pane(tab_idx, side, cx);
                    this.push_toast("已清空回收站", cx);
                }
                Err(e) => this.push_error(format!("清空失败：{e}"), cx),
            });
        })
        .detach();
    }

    pub fn begin_transfer(&mut self, op: TransferOp, sources: Vec<PathBuf>, dest_dir: PathBuf, cx: &mut Context<Self>) {
        if sources.is_empty() {
            return;
        }
        // Check conflicts first
        let conflicts = detect_conflicts(&sources, &dest_dir);
        if !conflicts.is_empty() {
            self.dialog = Some(DialogKind::Conflict {
                op,
                sources,
                dest_dir,
                conflicts,
            });
            cx.notify();
            return;
        }
        self.start_transfer_with_resolution(op, sources, dest_dir, ConflictAction::KeepBoth, cx);
    }

    pub fn start_transfer_with_resolution(
        &mut self,
        op: TransferOp,
        sources: Vec<PathBuf>,
        dest_dir: PathBuf,
        default_conflict: ConflictAction,
        cx: &mut Context<Self>,
    ) {
        let verify = self.services.settings.verify_after_copy;
        let plan = match build_transfer_plan(&sources, &dest_dir, op, &[], default_conflict) {
            Ok(p) => p,
            Err(e) => {
                self.push_error(e.to_string(), cx);
                return;
            }
        };
        let (dirs_to_create, files, total_bytes) = plan;
        if files.is_empty() && dirs_to_create.is_empty() {
            self.push_toast("没有需要传输的文件", cx);
            return;
        }

        // Record same-volume instant moves for safe Undo
        if op == TransferOp::Move && files.iter().all(|f| f.is_rename_move && !f.replace_existing) {
            let pairs: Vec<(PathBuf, PathBuf)> =
                files.iter().map(|f| (f.src.clone(), f.dst.clone())).collect();
            self.services.undo.push(UndoableAction::MoveSameVolume { pairs });
        }

        let job_id = self.services.alloc_id();
        let ctrl = TransferControl::new();
        let title = format!(
            "{} {} 项到 {}",
            if op == TransferOp::Copy { "复制" } else { "移动" },
            sources.len(),
            dest_dir
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_else(|| dest_dir.to_string_lossy().into_owned())
        );

        self.services.jobs.push(ActiveTransferJob {
            id: job_id,
            title: title.clone(),
            op,
            total_files: files.len(),
            total_bytes,
            started_at: Instant::now(),
            ctrl: ctrl.clone(),
            finished: false,
        });
        cx.notify();

        let dest_clone = dest_dir.clone();
        let ctrl_bg = ctrl.clone();
        cx.spawn(async move |weak, cx| {
            let res = cx
                .background_executor()
                .spawn(async move {
                    execute_transfer(op, &dest_clone, &dirs_to_create, &files, verify, &ctrl_bg)
                })
                .await;

            let _ = weak.update(cx, |this, cx| {
                if let Some(j) = this.services.jobs.iter_mut().find(|j| j.id == job_id) {
                    j.finished = true;
                }
                let tab_idx = this.active_tab;
                this.reload_pane(tab_idx, PaneSide::Left, cx);
                if this.tabs[tab_idx].right.is_some() {
                    this.reload_pane(tab_idx, PaneSide::Right, cx);
                }
                this.services.index.refresh_directory(&dest_dir);

                let errs = ctrl.errors.lock().clone();
                if let Err(e) = res {
                    this.push_error(format!("传输异常：{e}"), cx);
                } else if !errs.is_empty() {
                    this.push_error(format!("部分项目传输失败：{}", errs[0]), cx);
                } else if ctrl.cancelled.load(Ordering::Relaxed) {
                    this.push_toast("传输已取消", cx);
                } else {
                    this.push_toast(format!("{title} — 已完成"), cx);
                }
                cx.notify();
            });
        })
        .detach();

        // Live progress tick while job runs
        cx.spawn(async move |weak, cx| loop {
            cx.background_executor().timer(Duration::from_millis(120)).await;
            let keep = weak
                .update(cx, |this, cx| {
                    let active = this
                        .services
                        .jobs
                        .iter()
                        .any(|j| j.id == job_id && !j.finished);
                    if active {
                        cx.notify();
                    }
                    active
                })
                .unwrap_or(false);
            if !keep {
                break;
            }
        })
        .detach();
    }

    pub fn perform_undo(&mut self, cx: &mut Context<Self>) {
        let Some(action) = self.services.undo.pop_undo() else {
            self.push_toast("没有可安全撤销的操作", cx);
            return;
        };
        let label = action.summary_zh();
        let res: anyhow::Result<()> = (|| -> anyhow::Result<()> {
            match action.clone() {
                UndoableAction::Rename {
                    parent,
                    old_name,
                    new_name,
                } => std::fs::rename(parent.join(new_name), parent.join(old_name))?,
                UndoableAction::BatchRename { parent, pairs } => {
                    let rev: Vec<RenamePreviewItem> = pairs
                        .iter()
                        .map(|(old_n, new_n)| RenamePreviewItem {
                            old_name: new_n.clone(),
                            new_name: old_n.clone(),
                            changed: true,
                            issue: None,
                        })
                        .collect();
                    let steps = plan_rename_steps(&rev).map_err(|e| anyhow::anyhow!(e))?;
                    for st in steps {
                        std::fs::rename(parent.join(st.from), parent.join(st.to))?;
                    }
                }
                UndoableAction::NewFolder { path } => std::fs::remove_dir(path)?,
                UndoableAction::MoveSameVolume { pairs } => {
                    for (orig, moved) in pairs.into_iter().rev() {
                        if moved.exists() && !orig.exists() {
                            std::fs::rename(moved, orig)?;
                        }
                    }
                }
                UndoableAction::FastRecycle { items } => {
                    restore_fast_recycled(&items)?;
                }
            }
            Ok(())
        })();

        match res {
            Ok(()) => {
                self.services.undo.push_redo(action);
                let idx = self.active_tab;
                let side = self.active_tab_ref().active_side;
                self.reload_pane(idx, side, cx);
                self.push_toast(label, cx);
            }
            Err(e) => self.push_error(format!("撤销失败：{e}"), cx),
        }
    }

    pub fn open_properties_dialog(&mut self, entry: Entry, cx: &mut Context<Self>) {
        let p = entry.path.clone();
        let is_dir = entry.is_dir();
        let lockers = if is_dir {
            Vec::new()
        } else {
            find_locking_processes(&p)
        };
        self.dialog = Some(DialogKind::Properties {
            entry,
            sha256: None,
            hashing: false,
            lockers,
            dir_files: None,
            dir_folders: None,
            dir_bytes: None,
        });
        cx.notify();

        if is_dir {
            let p_bg = p.clone();
            cx.spawn(async move |weak, cx| {
                let sum = cx
                    .background_executor()
                    .spawn(async move { compute_folder_size(&p_bg, &AtomicBool::new(false)) })
                    .await;
                let _ = weak.update(cx, |this, cx| {
                    if let Some(DialogKind::Properties {
                        entry: e,
                        dir_files,
                        dir_folders,
                        dir_bytes,
                        ..
                    }) = &mut this.dialog
                    {
                        if e.path == p {
                            if let Some(s) = sum {
                                *dir_files = Some(s.files);
                                *dir_folders = Some(s.folders);
                                *dir_bytes = Some(s.bytes);
                                cx.notify();
                            }
                        }
                    }
                });
            })
            .detach();
        }
    }

    pub fn compute_prop_sha256(&mut self, path: PathBuf, cx: &mut Context<Self>) {
        if let Some(DialogKind::Properties { hashing, .. }) = &mut self.dialog {
            *hashing = true;
        }
        cx.notify();

        cx.spawn(async move |weak, cx| {
            let hex = cx
                .background_executor()
                .spawn(async move {
                    let mut f = std::fs::File::open(&path).ok()?;
                    let mut hasher = Sha256::new();
                    let mut buf = vec![0u8; 256 * 1024];
                    loop {
                        let n = std::io::Read::read(&mut f, &mut buf).ok()?;
                        if n == 0 {
                            break;
                        }
                        hasher.update(&buf[..n]);
                    }
                    Some(
                        hasher
                            .finalize()
                            .iter()
                            .map(|b| format!("{b:02x}"))
                            .collect::<String>(),
                    )
                })
                .await;
            let _ = weak.update(cx, |this, cx| {
                if let Some(DialogKind::Properties {
                    sha256, hashing, ..
                }) = &mut this.dialog
                {
                    *hashing = false;
                    *sha256 = hex.or_else(|| Some("计算失败".to_owned()));
                    cx.notify();
                }
            });
        })
        .detach();
    }

    pub fn toggle_prop_attr(&mut self, bit: u32, cx: &mut Context<Self>) {
        use windows::Win32::Storage::FileSystem::{
            FILE_FLAGS_AND_ATTRIBUTES, GetFileAttributesW, SetFileAttributesW,
        };
        use windows::core::PCWSTR;
        let Some(DialogKind::Properties { entry, .. }) = &mut self.dialog else {
            return;
        };
        let w = lumen_platform::wide::long_path(&entry.path);
        unsafe {
            let cur = GetFileAttributesW(PCWSTR(w.as_ptr()));
            if cur == u32::MAX {
                return;
            }
            let next = if cur & bit != 0 { cur & !bit } else { cur | bit };
            if SetFileAttributesW(PCWSTR(w.as_ptr()), FILE_FLAGS_AND_ATTRIBUTES(next)).is_ok() {
                entry.attrs = next;
                cx.notify();
            }
        }
    }

    pub fn save_current_workspace(&mut self, name: &str, cx: &mut Context<Self>) {
        if name.is_empty() {
            return;
        }
        let ws = SavedWorkspace {
            id: format!("ws-{}", self.services.alloc_id()),
            name: name.to_owned(),
            tabs: self
                .tabs
                .iter()
                .map(|t| SavedTab {
                    left_path: t.left.location.address_text(),
                    right_path: t.right.as_ref().map(|r| r.location.address_text()),
                    pinned: t.pinned,
                    custom_title: t.custom_title.clone(),
                })
                .collect(),
        };
        self.services.settings.workspaces.push(ws);
        let _ = self.services.settings.save();
        self.push_toast(format!("已保存工作区：{name}"), cx);
    }

    pub fn load_workspace(&mut self, ws: &SavedWorkspace, cx: &mut Context<Self>) {
        let mut new_tabs = Vec::new();
        for st in &ws.tabs {
            let id = self.services.alloc_id();
            let left_loc = parse_saved_location(&st.left_path);
            let right = st
                .right_path
                .as_ref()
                .map(|rp| PaneState::new(parse_saved_location(rp), &self.services.settings));
            new_tabs.push(TabState {
                id,
                pinned: st.pinned,
                custom_title: st.custom_title.clone(),
                left: PaneState::new(left_loc, &self.services.settings),
                right,
                active_side: PaneSide::Left,
                compare_active: false,
            });
        }
        if !new_tabs.is_empty() {
            self.tabs = new_tabs;
            self.active_tab = 0;
            for i in 0..self.tabs.len() {
                self.reload_pane(i, PaneSide::Left, cx);
                if self.tabs[i].right.is_some() {
                    self.reload_pane(i, PaneSide::Right, cx);
                }
            }
            self.push_toast(format!("已打开工作区：{}", ws.name), cx);
        }
    }

    pub fn execute_command(&mut self, cmd: CommandId, window: &mut Window, cx: &mut Context<Self>) {
        match cmd {
            CommandId::FocusAddress => {
                let text = self.active_pane().location.address_text();
                self.address_editing = true;
                self.address_field.update(cx, |tf, cx| {
                    tf.set_text(text, cx);
                    tf.select_all_text(cx);
                    tf.focus(window, cx);
                });
                cx.notify();
            }
            CommandId::FocusFilter => {
                self.filter_field.update(cx, |tf, cx| {
                    tf.select_all_text(cx);
                    tf.focus(window, cx);
                });
            }
            CommandId::GlobalSearch => {
                let cur_q = self.filter_field.read(cx).text().to_owned();
                self.navigate_active(
                    Location::GlobalSearch {
                        query: cur_q,
                        scope: None,
                    },
                    true,
                    cx,
                );
                self.filter_field.update(cx, |tf, cx| tf.focus(window, cx));
            }
            CommandId::QuickLook => {
                if matches!(self.dialog, Some(DialogKind::QuickLook)) {
                    self.dialog = None;
                    self.stop_active_media(cx);
                    self.focus_handle.focus(window, cx);
                    cx.notify();
                } else {
                    if self.active_pane().focused_entry().is_none()
                        && self.active_pane().view_mode == ViewMode::Gallery
                        && !self.active_pane().visible_entries.is_empty()
                    {
                        self.active_pane_mut().select_single(0);
                    }
                    let target = self
                        .active_pane()
                        .focused_entry()
                        .cloned()
                        .or_else(|| self.preview.target.clone());
                    if let Some(focused) = target {
                        self.dialog = Some(DialogKind::QuickLook);
                        let already_loaded = self.preview.target.as_ref().map(|t| &t.path)
                            == Some(&focused.path)
                            && !matches!(
                                self.preview.content,
                                PreviewContent::Empty | PreviewContent::Loading(_) | PreviewContent::Error(_)
                            );
                        if already_loaded {
                            self.sync_active_media_for_target(Some(&focused), cx);
                            cx.notify();
                        } else {
                            self.trigger_preview_load(Some(focused), 0, cx);
                        }
                    }
                }
            }
            CommandId::Rename => {
                let selected = self.active_pane().selected_entries();
                if selected.len() > 1 {
                    self.execute_command(CommandId::BatchRename, window, cx);
                } else if let Some(first) = selected.first() {
                    if let Some(parent) = first.path.parent() {
                        if first.path.parent().is_some() && !matches!(self.active_pane().location, Location::RecycleBin | Location::Archive { .. }) {
                            let _ = parent;
                            let name = first.name.to_string();
                            let stem_len = lumen_core::rename::split_stem_ext(&name, first.is_dir()).0.len();
                            self.inline_rename_target = Some(first.path.clone());
                            self.inline_rename_field.update(cx, |tf, cx| {
                                tf.set_text(name, cx);
                                tf.select_range(0..stem_len, cx);
                                tf.focus(window, cx);
                            });
                            cx.notify();
                        }
                    }
                }
            }
            CommandId::NewFolder | CommandId::NewTextFile => {
                if let Some(dir) = self.active_pane().active_target_dir() {
                    let is_dir = cmd == CommandId::NewFolder;
                    self.dialog = Some(DialogKind::NewItem { is_dir, parent: dir });
                    self.dialog_inputs.new_item_name.update(cx, |tf, cx| {
                        tf.set_text(if is_dir { "新建文件夹" } else { "新建文本文档.txt" }, cx);
                        tf.select_all_text(cx);
                        tf.focus(window, cx);
                    });
                    cx.notify();
                }
            }
            CommandId::SaveWorkspace => {
                self.dialog = Some(DialogKind::SaveWorkspace);
                self.dialog_inputs.workspace_name.update(cx, |tf, cx| {
                    tf.set_text("日常工作区", cx);
                    tf.select_all_text(cx);
                    tf.focus(window, cx);
                });
                cx.notify();
            }
            _ => self.execute_command_no_win(cmd, cx),
        }
    }

    pub fn execute_command_no_win(&mut self, cmd: CommandId, cx: &mut Context<Self>) {
        match cmd {
            CommandId::NewTab => {
                let loc = self.active_pane().location.clone();
                let id = self.services.alloc_id();
                let tab = TabState {
                    id,
                    pinned: false,
                    custom_title: None,
                    left: PaneState::new(loc, &self.services.settings),
                    right: None,
                    active_side: PaneSide::Left,
                    compare_active: false,
                };
                self.tabs.push(tab);
                self.active_tab = self.tabs.len() - 1;
                let idx = self.active_tab;
                self.reload_pane(idx, PaneSide::Left, cx);
                self.save_session();
                cx.notify();
            }
            CommandId::CloseTab => {
                if self.tabs.len() <= 1 {
                    return;
                }
                if self.active_tab_ref().pinned {
                    self.push_toast("固定标签页需先取消固定", cx);
                    return;
                }
                let removed = self.tabs.remove(self.active_tab);
                self.closed_tabs.push(removed.left.location);
                if self.active_tab >= self.tabs.len() {
                    self.active_tab = self.tabs.len() - 1;
                }
                self.save_session();
                cx.notify();
            }
            CommandId::ReopenClosedTab => {
                if let Some(loc) = self.closed_tabs.pop() {
                    let id = self.services.alloc_id();
                    self.tabs.push(TabState {
                        id,
                        pinned: false,
                        custom_title: None,
                        left: PaneState::new(loc, &self.services.settings),
                        right: None,
                        active_side: PaneSide::Left,
                        compare_active: false,
                    });
                    self.active_tab = self.tabs.len() - 1;
                    let idx = self.active_tab;
                    self.reload_pane(idx, PaneSide::Left, cx);
                    cx.notify();
                }
            }
            CommandId::ToggleDualPane => {
                let settings = self.services.settings.clone();
                let tab_idx = self.active_tab;
                let opened_right = {
                    let tab = &mut self.tabs[tab_idx];
                    if tab.right.is_some() {
                        tab.right = None;
                        tab.active_side = PaneSide::Left;
                        tab.compare_active = false;
                        tab.left.compare_marks = None;
                        false
                    } else {
                        let loc = tab.left.location.clone();
                        tab.right = Some(PaneState::new(loc, &settings));
                        true
                    }
                };
                if opened_right {
                    self.reload_pane(tab_idx, PaneSide::Right, cx);
                }
                self.save_session();
                cx.notify();
            }
            CommandId::ToggleComparePanes => {
                let tab = self.active_tab_mut();
                if tab.right.is_none() {
                    self.push_toast("请先开启双窗格视图 (Ctrl+\\)", cx);
                    return;
                }
                tab.compare_active = !tab.compare_active;
                tab.update_compare();
                cx.notify();
            }
            CommandId::ToggleSidebar => {
                self.services.settings.sidebar_visible = !self.services.settings.sidebar_visible;
                let _ = self.services.settings.save();
                cx.notify();
            }
            CommandId::TogglePreviewPane => {
                self.services.settings.preview_open = !self.services.settings.preview_open;
                let _ = self.services.settings.save();
                self.update_preview_for_selection(cx);
                cx.notify();
            }
            CommandId::ToggleShelf => {
                let has_right = self.active_tab_ref().right.is_some();
                let is_home = !has_right && self.active_pane().location == Location::Home;
                let is_gallery =
                    !has_right && !is_home && self.active_pane().view_mode == ViewMode::Gallery;
                let auto_hidden_when_empty = is_home || is_gallery;

                if !auto_hidden_when_empty && !self.services.settings.preview_open {
                    self.services.settings.preview_open = true;
                    let _ = self.services.settings.save();
                    self.update_preview_for_selection(cx);
                    self.shelf_open = true;
                } else if auto_hidden_when_empty {
                    let currently_open = self.is_shelf_visibly_open();
                    self.shelf_forced_open = !currently_open;
                    self.shelf_open = !currently_open;
                } else {
                    self.shelf_open = !self.shelf_open;
                }
                cx.notify();
            }
            CommandId::Refresh => {
                let evicted = self.services.thumbs.clear();
                for ri in evicted {
                    cx.drop_image(ri, None);
                }
                let evicted_pv = self.services.preview_cache.clear();
                for ri in evicted_pv {
                    cx.drop_image(ri, None);
                }
                let idx = self.active_tab;
                let side = self.active_tab_ref().active_side;
                self.reload_pane(idx, side, cx);
            }
            CommandId::NavigateUp => {
                match self.active_pane().location.clone() {
                    Location::Path(p) => {
                        if let Some(parent) = p.parent() {
                            self.navigate_active(Location::Path(parent.to_path_buf()), true, cx);
                        } else {
                            self.navigate_active(Location::Home, true, cx);
                        }
                    }
                    Location::Archive {
                        archive_path,
                        inner_dir,
                    } => {
                        if inner_dir.is_empty() {
                            if let Some(parent) = archive_path.parent() {
                                self.navigate_active(Location::Path(parent.to_path_buf()), true, cx);
                            }
                        } else {
                            let up = inner_dir
                                .rsplit_once('/')
                                .map(|(p, _)| p.to_owned())
                                .unwrap_or_default();
                            self.navigate_active(
                                Location::Archive {
                                    archive_path,
                                    inner_dir: up,
                                },
                                true,
                                cx,
                            );
                        }
                    }
                    Location::GlobalSearch { .. } | Location::RecycleBin | Location::Tag(_) => {
                        self.navigate_active(Location::Home, true, cx);
                    }
                    Location::Home => {}
                }
            }
            CommandId::NewFolderFromSelection => {
                self.new_folder_from_selection(cx);
            }
            CommandId::NavigateBack => {
                if let Some(loc) = self.active_pane_mut().history.back() {
                    self.navigate_active(loc, false, cx);
                }
            }
            CommandId::NavigateForward => {
                if let Some(loc) = self.active_pane_mut().history.forward() {
                    self.navigate_active(loc, false, cx);
                }
            }
            CommandId::BatchRename => {
                let Some(dir) = self.active_pane().active_target_dir() else {
                    self.push_toast("请在本地文件夹中使用批量重命名", cx);
                    return;
                };
                let selected = self.active_pane().selected_entries();
                if selected.is_empty() {
                    self.push_toast("请先选择要重命名的文件或文件夹", cx);
                    return;
                }
                let sel_set: HashSet<PathBuf> = selected.iter().map(|e| e.path.clone()).collect();
                let siblings: Vec<String> = self
                    .active_pane()
                    .raw_entries
                    .iter()
                    .filter(|e| !sel_set.contains(&e.path))
                    .map(|e| e.name.to_string())
                    .collect();
                let inputs: Vec<RenameInput> = selected
                    .iter()
                    .map(|e| RenameInput {
                        name: e.name.to_string(),
                        is_dir: e.is_dir(),
                        modified_ms: e.modified_ms,
                        created_ms: e.created_ms,
                    })
                    .collect();
                let spec = RenameSpec {
                    mode: RenameMode::Template {
                        pattern: self.dialog_inputs.rename_pattern.read(cx).text().to_owned(),
                        start: 1,
                        step: 1,
                    },
                    include_ext: false,
                    existing_siblings: siblings.clone(),
                };
                let preview = preview_rename(&inputs, &spec);
                self.dialog = Some(DialogKind::BatchRename {
                    parent: dir,
                    inputs,
                    existing_siblings: siblings,
                    tab: 1,
                    include_ext: false,
                    case_insensitive: true,
                    use_regex: false,
                    case_mode: CaseMode::Lower,
                    preview,
                    error_msg: None,
                });
                cx.notify();
            }
            CommandId::Copy | CommandId::Cut => {
                let paths: Vec<PathBuf> = self
                    .active_pane()
                    .selected_entries()
                    .into_iter()
                    .map(|e| e.path)
                    .collect();
                if paths.is_empty() {
                    return;
                }
                let is_cut = cmd == CommandId::Cut;
                match write_files_to_clipboard(&paths, is_cut) {
                    Ok(()) => self.push_toast(
                        format!(
                            "{} {} 项到剪贴板",
                            if is_cut { "已剪切" } else { "已复制" },
                            paths.len()
                        ),
                        cx,
                    ),
                    Err(e) => self.push_error(format!("剪贴板操作失败：{e}"), cx),
                }
            }
            CommandId::Paste => {
                let Some(dest) = self.active_pane().active_target_dir() else {
                    return;
                };
                if let Some(cb) = read_files_from_clipboard() {
                    let op = if cb.is_cut {
                        TransferOp::Move
                    } else {
                        TransferOp::Copy
                    };
                    self.begin_transfer(op, cb.paths, dest, cx);
                } else {
                    self.push_toast("剪贴板中没有可粘贴的文件", cx);
                }
            }
            CommandId::CopyPath => {
                let selected = self.active_pane().selected_entries();
                let text = if selected.is_empty() {
                    self.active_pane().location.address_text()
                } else {
                    selected
                        .iter()
                        .map(|e| e.path.to_string_lossy().into_owned())
                        .collect::<Vec<_>>()
                        .join("\r\n")
                };
                if copy_text_to_clipboard(&text).is_ok() {
                    self.push_toast("已复制路径到剪贴板", cx);
                }
            }
            CommandId::SelectAll => {
                self.active_pane_mut().select_all();
                self.update_preview_for_selection(cx);
                cx.notify();
            }
            CommandId::DeleteToBin => {
                if matches!(self.active_pane().location, Location::Archive { .. }) {
                    self.push_toast("压缩包内暂不支持直接删除文件", cx);
                    return;
                }
                let mut entries = self.active_pane().selected_entries();
                if entries.is_empty() {
                    if let Some(focused) = self.active_pane().focused_entry().cloned() {
                        entries.push(focused);
                    }
                }
                let paths: Vec<PathBuf> = entries.into_iter().map(|e| e.path).collect();
                if paths.is_empty() {
                    return;
                }
                if matches!(self.active_pane().location, Location::RecycleBin) {
                    self.execute_command_no_win(CommandId::DeletePermanent, cx);
                    return;
                }
                self.recycle_paths(paths, cx);
            }
            CommandId::DeletePermanent => {
                if matches!(self.active_pane().location, Location::Archive { .. }) {
                    self.push_toast("压缩包内暂不支持直接删除文件", cx);
                    return;
                }
                let mut entries = self.active_pane().selected_entries();
                if entries.is_empty() {
                    if let Some(focused) = self.active_pane().focused_entry().cloned() {
                        entries.push(focused);
                    }
                }
                if entries.is_empty() {
                    return;
                }
                let total_bytes: u64 = entries.iter().map(|e| e.size).sum();
                let summary = format!("{} 项（约 {}）", entries.len(), format_size(total_bytes));
                let paths = entries.into_iter().map(|e| e.path).collect();
                self.dialog = Some(DialogKind::ConfirmPermanentDelete { paths, summary });
                cx.notify();
            }
            CommandId::Undo => {
                self.perform_undo(cx);
            }
            CommandId::Properties => {
                if let Some(entry) = self.active_pane().focused_entry().cloned() {
                    self.open_properties_dialog(entry, cx);
                }
            }
            CommandId::OpenInTerminal => {
                let dir = self
                    .active_pane()
                    .location
                    .as_path()
                    .cloned()
                    .unwrap_or_else(|| PathBuf::from(r"C:\"));
                if let Err(e) = open_terminal_in(&dir, "pwsh") {
                    self.push_error(format!("启动终端失败：{e}"), cx);
                }
            }
            CommandId::ViewDetails => self.set_pane_view_mode(ViewMode::Details, cx),
            CommandId::ViewGrid => self.set_pane_view_mode(ViewMode::Grid, cx),
            CommandId::ViewColumns => self.set_pane_view_mode(ViewMode::Columns, cx),
            CommandId::ViewGallery => self.set_pane_view_mode(ViewMode::Gallery, cx),
            CommandId::ToggleHidden => {
                self.services.settings.show_hidden = !self.services.settings.show_hidden;
                let sh = self.services.settings.show_hidden;
                for t in &mut self.tabs {
                    t.left.filter.show_hidden = sh;
                    t.left.recompute_visible();
                    if let Some(ref mut r) = t.right {
                        r.filter.show_hidden = sh;
                        r.recompute_visible();
                    }
                }
                let _ = self.services.settings.save();
                cx.notify();
            }
            CommandId::CompressZip => {
                let selected = self.active_pane().selected_entries();
                if selected.is_empty() {
                    return;
                }
                let Some(dir) = self.active_pane().location.as_path().cloned() else {
                    return;
                };
                let first_name = selected[0].name.to_string();
                let stem = lumen_core::rename::split_stem_ext(&first_name, selected[0].is_dir()).0;
                let mut zip_path = dir.join(format!("{stem}.zip"));
                if zip_path.exists() {
                    zip_path = lumen_platform::transfer::unique_keep_both_path(&zip_path);
                }
                let srcs: Vec<PathBuf> = selected.into_iter().map(|e| e.path).collect();
                let tab_idx = self.active_tab;
                let side = self.active_tab_ref().active_side;
                self.push_toast("正在后台压缩 ZIP…", cx);
                cx.spawn(async move |weak, cx| {
                    let res = cx
                        .background_executor()
                        .spawn(async move {
                            lumen_formats::archive::create_zip_archive(
                                &srcs,
                                &zip_path,
                                &AtomicBool::new(false),
                            )
                        })
                        .await;
                    let _ = weak.update(cx, |this, cx| match res {
                        Ok(n) => {
                            this.reload_pane(tab_idx, side, cx);
                            this.push_toast(format!("已打包 {n} 个文件为 ZIP"), cx);
                        }
                        Err(e) => this.push_error(format!("压缩失败：{e}"), cx),
                    });
                })
                .detach();
            }
            CommandId::ExtractHere => {
                let Some(entry) = self.active_pane().focused_entry().cloned() else {
                    return;
                };
                let Some(parent) = entry.path.parent().map(PathBuf::from) else {
                    return;
                };
                let stem = lumen_core::rename::split_stem_ext(&entry.name, false).0.to_owned();
                let dest = parent.join(stem);
                let ap = entry.path;
                let tab_idx = self.active_tab;
                let side = self.active_tab_ref().active_side;
                self.push_toast("正在后台解压…", cx);
                cx.spawn(async move |weak, cx| {
                    let res = cx
                        .background_executor()
                        .spawn(async move {
                            lumen_formats::archive::extract_archive(&ap, &dest, &AtomicBool::new(false))
                        })
                        .await;
                    let _ = weak.update(cx, |this, cx| match res {
                        Ok(n) => {
                            this.reload_pane(tab_idx, side, cx);
                            this.push_toast(format!("已解压 {n} 个文件"), cx);
                        }
                        Err(e) => this.push_error(format!("解压失败：{e}"), cx),
                    });
                })
                .detach();
            }
            CommandId::AnalyzeSpace => {
                let root = self
                    .active_pane()
                    .location
                    .as_path()
                    .cloned()
                    .unwrap_or_else(|| PathBuf::from(r"C:\"));
                self.dialog = Some(DialogKind::SpaceAnalyzer {
                    root: root.clone(),
                    loading: true,
                    report: None,
                    rects: Vec::new(),
                });
                cx.notify();
                cx.spawn(async move |weak, cx| {
                    let rep = cx
                        .background_executor()
                        .spawn(async move {
                            analyze_directory_space(&root, &AtomicBool::new(false), 20)
                        })
                        .await;
                    let _ = weak.update(cx, |this, cx| {
                        if let Some(DialogKind::SpaceAnalyzer {
                            loading,
                            report,
                            rects,
                            ..
                        }) = &mut this.dialog
                        {
                            *loading = false;
                            if let Some(r) = rep {
                                *rects = compute_treemap_rects(&r, 700.0, 180.0);
                                *report = Some(r);
                            }
                            cx.notify();
                        }
                    });
                })
                .detach();
            }
            CommandId::FindDuplicates => {
                let Some(root) = self.active_pane().location.as_path().cloned() else {
                    self.push_toast("请先打开要检查的本地目录", cx);
                    return;
                };
                self.dialog = Some(DialogKind::DuplicateFinder {
                    root: root.clone(),
                    loading: true,
                    groups: Vec::new(),
                    empty_folders: Vec::new(),
                    selected_for_bin: HashSet::new(),
                });
                cx.notify();
                cx.spawn(async move |weak, cx| {
                    let (groups, empties) = cx
                        .background_executor()
                        .spawn(async move {
                            let cancel = AtomicBool::new(false);
                            let g = lumen_platform::dedup::find_duplicate_files(&root, 1024, &cancel);
                            let e = lumen_platform::dedup::find_empty_folders(&root, &cancel);
                            (g, e)
                        })
                        .await;
                    let _ = weak.update(cx, |this, cx| {
                        if let Some(DialogKind::DuplicateFinder {
                            loading,
                            groups: dg,
                            empty_folders,
                            ..
                        }) = &mut this.dialog
                        {
                            *loading = false;
                            *dg = groups;
                            *empty_folders = empties;
                            cx.notify();
                        }
                    });
                })
                .detach();
            }
            CommandId::OpenSettings => {
                self.dialog = Some(DialogKind::Settings);
                cx.notify();
            }
            _ => {}
        }
    }

    fn handle_key_down(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let key = event.keystroke.key.as_str();
        let mods = event.keystroke.modifiers;

        if key == "escape" {
            if self.context_menu.is_some() {
                self.context_menu = None;
                self.focus_handle.focus(window, cx);
                cx.notify();
                return;
            }
            if self.tools_menu_open {
                self.tools_menu_open = false;
                self.focus_handle.focus(window, cx);
                cx.notify();
                return;
            }
            if self.dialog.is_some() {
                self.dialog = None;
                self.stop_active_media(cx);
                self.focus_handle.focus(window, cx);
                cx.notify();
                return;
            }
        }

        if matches!(self.dialog, Some(DialogKind::QuickLook)) {
            match key {
                "space" => {
                    self.dialog = None;
                    self.stop_active_media(cx);
                    self.focus_handle.focus(window, cx);
                    cx.notify();
                    return;
                }
                "k" | "p" => {
                    if self.active_media.is_some() {
                        self.toggle_media_play(cx);
                        return;
                    }
                }
                "m" => {
                    if self.active_media.is_some() {
                        self.toggle_media_mute(cx);
                        return;
                    }
                }
                "left" => {
                    self.step_quick_look(-1, cx);
                    return;
                }
                "right" => {
                    self.step_quick_look(1, cx);
                    return;
                }
                "up" => {
                    if let PreviewContent::Presentation { active_slide, .. } = &self.preview.content {
                        if *active_slide > 0 {
                            self.select_ppt_slide(*active_slide - 1, cx);
                        }
                        return;
                    }
                    self.step_quick_look(-1, cx);
                    return;
                }
                "down" => {
                    if let PreviewContent::Presentation {
                        active_slide,
                        slides,
                        ..
                    } = &self.preview.content
                    {
                        if *active_slide + 1 < slides.len() {
                            self.select_ppt_slide(*active_slide + 1, cx);
                        }
                        return;
                    }
                    self.step_quick_look(1, cx);
                    return;
                }
                "=" | "+" => {
                    self.zoom_preview_step(1.25, cx);
                    return;
                }
                "-" => {
                    self.zoom_preview_step(1.0 / 1.25, cx);
                    return;
                }
                "0" => {
                    self.reset_preview_zoom(cx);
                    return;
                }
                _ => {}
            }
        }

        if mods.control && mods.shift {
            match key {
                "p" => {
                    self.dialog = Some(DialogKind::CommandPalette);
                    self.dialog_inputs.palette_query.update(cx, |tf, cx| {
                        tf.set_text("", cx);
                        tf.focus(window, cx);
                    });
                    cx.notify();
                    return;
                }
                "t" => {
                    self.execute_command(CommandId::ReopenClosedTab, window, cx);
                    return;
                }
                "n" => {
                    self.execute_command(CommandId::NewFolder, window, cx);
                    return;
                }
                "c" => {
                    self.execute_command(CommandId::CopyPath, window, cx);
                    return;
                }
                "1" | "!" => {
                    self.execute_command(CommandId::ViewGrid, window, cx);
                    return;
                }
                "2" | "@" => {
                    self.execute_command(CommandId::ViewDetails, window, cx);
                    return;
                }
                "3" | "#" => {
                    self.execute_command(CommandId::ViewColumns, window, cx);
                    return;
                }
                "4" | "$" => {
                    self.execute_command(CommandId::ViewGallery, window, cx);
                    return;
                }
                "f" => {
                    self.filter_bar_open = !self.filter_bar_open;
                    cx.notify();
                    return;
                }
                _ => {}
            }
        }

        if mods.control && mods.alt && key == "n" {
            self.execute_command(CommandId::NewFolderFromSelection, window, cx);
            return;
        }

        if mods.control && !mods.alt {
            match key {
                "t" => {
                    self.execute_command(CommandId::NewTab, window, cx);
                    return;
                }
                "w" => {
                    self.execute_command(CommandId::CloseTab, window, cx);
                    return;
                }
                "\\" => {
                    self.execute_command(CommandId::ToggleDualPane, window, cx);
                    return;
                }
                "b" => {
                    self.execute_command(CommandId::ToggleSidebar, window, cx);
                    return;
                }
                "l" => {
                    self.execute_command(CommandId::FocusAddress, window, cx);
                    return;
                }
                "f" => {
                    self.execute_command(CommandId::FocusFilter, window, cx);
                    return;
                }
                "k" => {
                    self.execute_command(CommandId::GlobalSearch, window, cx);
                    return;
                }
                "r" => {
                    self.execute_command(CommandId::BatchRename, window, cx);
                    return;
                }
                "h" => {
                    self.execute_command(CommandId::ToggleHidden, window, cx);
                    return;
                }
                "," => {
                    self.execute_command(CommandId::OpenSettings, window, cx);
                    return;
                }
                "1" => {
                    self.execute_command(CommandId::ViewGrid, window, cx);
                    return;
                }
                "2" => {
                    self.execute_command(CommandId::ViewDetails, window, cx);
                    return;
                }
                "3" => {
                    self.execute_command(CommandId::ViewColumns, window, cx);
                    return;
                }
                "4" => {
                    self.execute_command(CommandId::ViewGallery, window, cx);
                    return;
                }
                "a" => {
                    self.execute_command(CommandId::SelectAll, window, cx);
                    return;
                }
                "c" => {
                    self.execute_command(CommandId::Copy, window, cx);
                    return;
                }
                "x" => {
                    self.execute_command(CommandId::Cut, window, cx);
                    return;
                }
                "v" => {
                    self.execute_command(CommandId::Paste, window, cx);
                    return;
                }
                "z" => {
                    self.execute_command(CommandId::Undo, window, cx);
                    return;
                }
                _ => {}
            }
        }

        if mods.alt && !mods.control {
            match key {
                "left" => {
                    self.execute_command(CommandId::NavigateBack, window, cx);
                    return;
                }
                "right" => {
                    self.execute_command(CommandId::NavigateForward, window, cx);
                    return;
                }
                "up" => {
                    self.execute_command(CommandId::NavigateUp, window, cx);
                    return;
                }
                "d" => {
                    self.execute_command(CommandId::FocusAddress, window, cx);
                    return;
                }
                "p" => {
                    self.execute_command(CommandId::TogglePreviewPane, window, cx);
                    return;
                }
                "s" => {
                    self.execute_command(CommandId::ToggleShelf, window, cx);
                    return;
                }
                "c" => {
                    self.execute_command(CommandId::ToggleComparePanes, window, cx);
                    return;
                }
                "t" => {
                    self.execute_command(CommandId::OpenInTerminal, window, cx);
                    return;
                }
                "enter" => {
                    self.execute_command(CommandId::Properties, window, cx);
                    return;
                }
                _ => {}
            }
        }

        if self.dialog.is_some() || self.address_editing || self.inline_rename_target.is_some() {
            return;
        }

        match key {
            "space" => {
                self.execute_command(CommandId::QuickLook, window, cx);
            }
            "f2" => {
                self.execute_command(CommandId::Rename, window, cx);
            }
            "f5" => {
                self.execute_command(CommandId::Refresh, window, cx);
            }
            "delete" => {
                if mods.shift {
                    self.execute_command(CommandId::DeletePermanent, window, cx);
                } else {
                    self.execute_command(CommandId::DeleteToBin, window, cx);
                }
            }
            "backspace" => {
                self.execute_command(CommandId::NavigateUp, window, cx);
            }
            "enter" => {
                if let Some(entry) = self.active_pane().focused_entry().cloned() {
                    self.open_entry(&entry, cx);
                }
            }
            "up" => {
                if self.active_pane().view_mode == ViewMode::Columns {
                    self.step_column_cursor(-1, mods.shift, cx);
                } else {
                    self.move_list_cursor(-1, mods.shift, cx);
                }
            }
            "down" => {
                if self.active_pane().view_mode == ViewMode::Columns {
                    self.step_column_cursor(1, mods.shift, cx);
                } else {
                    self.move_list_cursor(1, mods.shift, cx);
                }
            }
            "left" => {
                let vm = self.active_pane().view_mode;
                if vm == ViewMode::Columns {
                    self.step_column_depth(-1, cx);
                } else if vm == ViewMode::Details {
                    let side = self.active_tab_ref().active_side;
                    if let Some(entry) = self.active_pane().focused_entry().cloned() {
                        if entry.is_dir() && self.active_pane().expanded_dirs.contains(&entry.path) {
                            self.toggle_detail_dir_expand(side, entry.path, cx);
                        } else if !entry.is_dir() {
                            self.move_list_cursor(-1, mods.shift, cx);
                        }
                    }
                } else {
                    self.move_list_cursor(-1, mods.shift, cx);
                }
            }
            "right" => {
                let vm = self.active_pane().view_mode;
                if vm == ViewMode::Columns {
                    self.step_column_depth(1, cx);
                } else if vm == ViewMode::Details {
                    let side = self.active_tab_ref().active_side;
                    if let Some(entry) = self.active_pane().focused_entry().cloned() {
                        if entry.is_dir() && !self.active_pane().expanded_dirs.contains(&entry.path) {
                            self.toggle_detail_dir_expand(side, entry.path, cx);
                        } else if !entry.is_dir() {
                            self.move_list_cursor(1, mods.shift, cx);
                        }
                    }
                } else {
                    self.move_list_cursor(1, mods.shift, cx);
                }
            }
            "=" | "+" if self.active_pane().view_mode == ViewMode::Gallery => {
                self.zoom_preview_step(1.25, cx);
            }
            "-" if self.active_pane().view_mode == ViewMode::Gallery => {
                self.zoom_preview_step(1.0 / 1.25, cx);
            }
            "0" if self.active_pane().view_mode == ViewMode::Gallery => {
                self.reset_preview_zoom(cx);
            }
            "home" => self.jump_list_cursor(0, mods.shift, cx),
            "end" => {
                let len = self.active_pane().list_len();
                if len > 0 {
                    self.jump_list_cursor(len - 1, mods.shift, cx);
                }
            }
            _ => {}
        }
    }

    fn move_list_cursor(&mut self, delta: isize, shift: bool, cx: &mut Context<Self>) {
        let len = self.active_pane().list_len();
        if len == 0 {
            return;
        }
        let cur = self.active_pane().cursor_idx.or_else(|| {
            let p = self.active_pane();
            (0..len)
                .find(|&i| p.list_entry(i).is_some_and(|e| p.selection.contains(&e.path)))
                .or(if p.view_mode == ViewMode::Gallery {
                    Some(0)
                } else {
                    None
                })
        });
        let next = match cur {
            Some(c) => (c as isize + delta).clamp(0, (len - 1) as isize) as usize,
            None => {
                if delta > 0 {
                    0
                } else {
                    len.saturating_sub(1)
                }
            }
        };
        self.jump_list_cursor(next, shift, cx);
    }

    fn jump_list_cursor(&mut self, idx: usize, shift: bool, cx: &mut Context<Self>) {
        let pane = self.active_pane_mut();
        if idx >= pane.list_len() {
            return;
        }
        if shift {
            pane.range_select(idx);
        } else {
            pane.select_single(idx);
        }
        match pane.view_mode {
            ViewMode::Details => pane.list_scroll.scroll_to_item(idx, ScrollStrategy::Top),
            ViewMode::Gallery => {
                let start = gallery_strip_start(pane.list_len(), idx);
                pane.gallery_strip_scroll.scroll_to_item(idx.saturating_sub(start));
            }
            ViewMode::Grid => pane
                .grid_scroll
                .scroll_to_item(idx / pane.grid_cols.max(1), ScrollStrategy::Top),
            ViewMode::Columns => {}
        }
        self.update_preview_for_selection(cx);
        cx.notify();
    }

    fn render_top_tabs(&mut self, pal: &ThemePalette, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let is_max = window.is_maximized();
        div()
            .h(scaled_px(38.0))
            .w_full()
            .bg(pal.frame)
            .border_b_1()
            .border_color(pal.line)
            .flex()
            .items_center()
            .justify_between()
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .h_full()
                    .px(scaled_px(8.0))
                    .flex()
                    .items_center()
                    .gap(scaled_px(4.0))
                    .window_control_area(WindowControlArea::Drag)
                    .children(self.tabs.iter().enumerate().map(|(i, tab)| {
                        let active = i == self.active_tab;
                        let bg = if active { pal.surface } else { pal.frame };
                        let border = if active { pal.line_strong } else { pal.frame };
                        let hover = pal.wash;
                        let close_vis = self.tabs.len() > 1 && !tab.pinned;
                        div()
                            .id(("tab-item", tab.id))
                            .h(scaled_px(28.0))
                            .min_w(scaled_px(96.0))
                            .max_w(scaled_px(210.0))
                            .px(scaled_px(10.0))
                            .rounded(scaled_px(6.0))
                            .bg(bg)
                            .border_1()
                            .border_color(border)
                            .flex()
                            .items_center()
                            .justify_between()
                            .gap(scaled_px(6.0))
                            .cursor_pointer()
                            .hover(move |s| s.bg(hover))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.active_tab = i;
                                this.mark_dialog_jump_dirty();
                                this.update_preview_for_selection(cx);
                                cx.notify();
                            }))
                            .when(close_vis, |d| {
                                d.on_mouse_down(MouseButton::Middle, cx.listener(move |this, _, _, cx| {
                                    cx.stop_propagation();
                                    if this.tabs.len() > 1 {
                                        let rem = this.tabs.remove(i);
                                        this.closed_tabs.push(rem.left.location);
                                        if this.active_tab >= this.tabs.len() {
                                            this.active_tab = this.tabs.len() - 1;
                                        }
                                        this.save_session();
                                        cx.notify();
                                    }
                                }))
                            })
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap(scaled_px(5.0))
                                    .min_w_0()
                                    .flex_1()
                                    .when(tab.pinned, |d| {
                                        d.child(div().text_size(scaled_px(10.0)).text_color(pal.accent).child("📌"))
                                    })
                                    .child(
                                        div()
                                            .min_w_0()
                                            .truncate()
                                            .whitespace_nowrap()
                                            .text_size(scaled_px(12.0))
                                            .font_weight(if active { FW_SEMIBOLD } else { FW_MEDIUM })
                                            .text_color(if active { pal.text } else { pal.text_muted })
                                            .child(tab.title()),
                                    ),
                            )
                            .when(close_vis, |d| {
                                d.child(
                                    div()
                                        .id(("tab-close", tab.id))
                                        .w(scaled_px(16.0))
                                        .h(scaled_px(16.0))
                                        .rounded(scaled_px(4.0))
                                        .flex()
                                        .items_center()
                                        .justify_center()
                                        .text_size(scaled_px(11.0))
                                        .text_color(pal.text_subtle)
                                        .hover(|s| s.bg(pal.wash_strong))
                                        .on_click(cx.listener(move |this, _, _, cx| {
                                            cx.stop_propagation();
                                            if this.tabs.len() > 1 {
                                                let rem = this.tabs.remove(i);
                                                this.closed_tabs.push(rem.left.location);
                                                if this.active_tab >= this.tabs.len() {
                                                    this.active_tab = this.tabs.len() - 1;
                                                }
                                                this.save_session();
                                                cx.notify();
                                            }
                                        }))
                                        .child(ui_icon(UiIcon::Close, 9.5, pal.text_subtle)),
                                )
                            })
                    }))
                    .child(
                        icon_btn("new-tab-btn", "+", false, false, pal).on_click(cx.listener(
                            |this, _, window, cx| {
                                this.execute_command(CommandId::NewTab, window, cx);
                            },
                        )),
                    ),
            )
            .child(
                div()
                    .h_full()
                    .flex()
                    .items_center()
                    .flex_shrink_0()
                    .child(
                        div()
                            .id("win-min")
                            .w(scaled_px(42.0))
                            .h_full()
                            .flex()
                            .items_center()
                            .justify_center()
                            .hover(|s| s.bg(pal.wash))
                            .window_control_area(WindowControlArea::Min)
                            .child(ui_icon(UiIcon::WinMin, 12.0, pal.text_muted)),
                    )
                    .child(
                        div()
                            .id("win-max")
                            .w(scaled_px(42.0))
                            .h_full()
                            .flex()
                            .items_center()
                            .justify_center()
                            .hover(|s| s.bg(pal.wash))
                            .window_control_area(WindowControlArea::Max)
                            .child(ui_icon(
                                if is_max { UiIcon::WinRestore } else { UiIcon::WinMax },
                                11.5,
                                pal.text_muted,
                            )),
                    )
                    .child(
                        div()
                            .id("win-close")
                            .group("win-close-grp")
                            .w(scaled_px(44.0))
                            .h_full()
                            .flex()
                            .items_center()
                            .justify_center()
                            .hover(|s| s.bg(pal.danger))
                            .window_control_area(WindowControlArea::Close)
                            .child(
                                ui_icon(UiIcon::Close, 11.5, pal.text_muted)
                                    .group_hover("win-close-grp", |s| s.text_color(pal.on_accent)),
                            ),
                    ),
            )
            .into_any_element()
    }

    fn preview_callbacks(
        &self,
        cx: &Context<Self>,
    ) -> (
        Box<dyn Fn(&mut Window, &mut gpui::App)>,
        Box<dyn Fn(&mut Window, &mut gpui::App)>,
        Box<dyn Fn(&Path, &mut Window, &mut gpui::App)>,
    ) {
        let pdf_prev = {
            let ent = cx.entity().clone();
            Box::new(move |_w: &mut Window, cx: &mut gpui::App| {
                ent.update(cx, |this, cx| this.step_pdf_page(-1, cx));
            }) as Box<dyn Fn(&mut Window, &mut gpui::App)>
        };
        let pdf_next = {
            let ent = cx.entity().clone();
            Box::new(move |_w: &mut Window, cx: &mut gpui::App| {
                ent.update(cx, |this, cx| this.step_pdf_page(1, cx));
            }) as Box<dyn Fn(&mut Window, &mut gpui::App)>
        };
        let open_ext = {
            let ent = cx.entity().clone();
            Box::new(move |p: &Path, _w: &mut Window, cx: &mut gpui::App| {
                let p = p.to_path_buf();
                ent.update(cx, |this, cx| this.open_external_path(&p, cx));
            }) as Box<dyn Fn(&Path, &mut Window, &mut gpui::App)>
        };
        (pdf_prev, pdf_next, open_ext)
    }

    pub fn preview_media_hooks(&self, cx: &Context<Self>) -> PreviewMediaHooks {
        let ent1 = cx.entity().clone();
        let ent3 = cx.entity().clone();
        let ent4 = cx.entity().clone();
        PreviewMediaHooks {
            on_toggle_play: std::rc::Rc::new(move |_w, cx| {
                ent1.update(cx, |this, cx| this.toggle_media_play(cx));
            }),
            on_scrub_start: std::rc::Rc::new(move |src, ratio, window, cx| {
                ent4.update(cx, |this, cx| {
                    this.focus_handle.focus(window, cx);
                    this.media_scrubbing = Some(src);
                    this.seek_media_ratio(ratio, cx);
                });
            }),
            on_toggle_mute: std::rc::Rc::new(move |_w, cx| {
                ent3.update(cx, |this, cx| this.toggle_media_mute(cx));
            }),
        }
    }

    pub fn preview_extra_hooks(&self, cx: &Context<Self>) -> PreviewExtraHooks {
        let ent1 = cx.entity().clone();
        let ent2 = cx.entity().clone();
        let ent2_load = cx.entity().clone();
        let ent2_dir = cx.entity().clone();
        let ent3 = cx.entity().clone();
        let ent4 = cx.entity().clone();
        let ent5 = cx.entity().clone();
        let ent6 = cx.entity().clone();
        let ent7 = cx.entity().clone();
        PreviewExtraHooks {
            on_toggle_md_source: Some(std::rc::Rc::new(move |_w, cx| {
                ent1.update(cx, |this, cx| {
                    this.preview.md_show_source = !this.preview.md_show_source;
                    cx.notify();
                });
            })),
            on_select_archive_img: Some(std::rc::Rc::new(move |idx, _w, cx| {
                ent2.update(cx, |this, cx| {
                    this.preview.archive_img_idx = idx;
                    this.preview.img_zoom = 1.0;
                    this.preview.img_pan = (0.0, 0.0);
                    let upgrade = match (&this.preview.target, &this.preview.content) {
                        (Some(t), PreviewContent::Archive { images, .. }) => images
                            .get(idx)
                            .filter(|im| !im.hi_res && im.width.max(im.height) > 160)
                            .map(|im| (t.path.clone(), im.full_path.clone(), im.size)),
                        _ => None,
                    };
                    cx.notify();
                    if let Some((arch_p, inner_p, sz)) = upgrade {
                        this.load_and_select_archive_image(arch_p, inner_p, sz, cx);
                    }
                });
            })),
            on_load_archive_img: Some(std::rc::Rc::new(move |arch_p, inner_p, size, _w, cx| {
                let arch = arch_p.to_path_buf();
                let inner = inner_p.to_owned();
                ent2_load.update(cx, |this, cx| {
                    this.load_and_select_archive_image(arch, inner, size, cx);
                });
            })),
            on_open_archive_dir: Some(std::rc::Rc::new(move |arch_p, inner_dir, _w, cx| {
                let ap = arch_p.to_path_buf();
                let dir = inner_dir.to_owned();
                ent2_dir.update(cx, |this, cx| {
                    if matches!(this.dialog, Some(crate::dialogs::DialogKind::QuickLook)) {
                        this.dialog = None;
                        this.stop_active_media(cx);
                    }
                    this.navigate_active(
                        Location::Archive {
                            archive_path: ap,
                            inner_dir: dir,
                        },
                        true,
                        cx,
                    );
                });
            })),
            on_select_ppt_slide: Some(std::rc::Rc::new(move |idx, _w, cx| {
                ent6.update(cx, |this, cx| {
                    this.select_ppt_slide(idx, cx);
                });
            })),
            on_select_ppt_img: Some(std::rc::Rc::new(move |idx, _w, cx| {
                ent7.update(cx, |this, cx| {
                    this.preview.ppt_img_idx = idx;
                    cx.notify();
                });
            })),
            on_open_archive: Some(std::rc::Rc::new(move |p, _w, cx| {
                let ap = p.to_path_buf();
                ent3.update(cx, |this, cx| {
                    if matches!(this.dialog, Some(crate::dialogs::DialogKind::QuickLook)) {
                        this.dialog = None;
                        this.stop_active_media(cx);
                    }
                    this.navigate_active(
                        Location::Archive {
                            archive_path: ap,
                            inner_dir: String::new(),
                        },
                        true,
                        cx,
                    );
                });
            })),
            on_extract_archive: Some(std::rc::Rc::new(move |p, window, cx| {
                let p = p.to_path_buf();
                ent4.update(cx, |this, cx| {
                    let Some(parent) = p.parent().map(PathBuf::from) else {
                        return;
                    };
                    let name = p
                        .file_name()
                        .map(|n| n.to_string_lossy().into_owned())
                        .unwrap_or_default();
                    let stem = lumen_core::rename::split_stem_ext(&name, false).0.to_owned();
                    let dest = parent.join(stem);
                    let tab_idx = this.active_tab;
                    let side = this.active_tab_ref().active_side;
                    this.push_toast("正在后台解压…", cx);
                    let _ = window;
                    cx.spawn(async move |weak, cx| {
                        let res = cx
                            .background_executor()
                            .spawn(async move {
                                lumen_formats::archive::extract_archive(&p, &dest, &AtomicBool::new(false))
                            })
                            .await;
                        let _ = weak.update(cx, |this, cx| match res {
                            Ok(n) => {
                                this.reload_pane(tab_idx, side, cx);
                                this.push_toast(format!("已解压 {n} 个文件"), cx);
                            }
                            Err(e) => this.push_error(format!("解压失败：{e}"), cx),
                        });
                    })
                    .detach();
                });
            })),
            on_copied: Some(std::rc::Rc::new(move |_w, cx| {
                ent5.update(cx, |this, cx| {
                    this.push_toast("已复制正文内容", cx);
                });
            })),
        }
    }

    pub fn preview_hooks(&self, box_id: &'static str, cx: &Context<Self>) -> PreviewImageHooks {
        let ent1 = cx.entity().clone();
        let ent2 = cx.entity().clone();
        let ent3 = cx.entity().clone();
        PreviewImageHooks {
            box_id,
            on_zoom: std::rc::Rc::new(move |lines, pos, _w, cx| {
                ent1.update(cx, |this, cx| this.zoom_preview_at(lines, pos, cx));
            }),
            on_pan_start: std::rc::Rc::new(move |pos, click_count, window, cx| {
                ent2.update(cx, |this, cx| {
                    this.focus_handle.focus(window, cx);
                    this.start_preview_pan(pos, click_count, cx);
                });
            }),
            on_reset: std::rc::Rc::new(move |window, cx| {
                ent3.update(cx, |this, cx| {
                    this.focus_handle.focus(window, cx);
                    this.reset_preview_zoom(cx);
                });
            }),
        }
    }

    fn clamp_preview_pan(&self, zoom: f32, pan: (f32, f32)) -> (f32, f32) {
        if zoom <= 1.01 {
            return (0.0, 0.0);
        }
        let sf = (self.services.settings.scale_pct as f32 / 100.0).max(0.5);
        let (box_w, box_h) = self
            .preview
            .viewport_bounds
            .get()
            .map(|b| (f32::from(b.size.width) / sf, f32::from(b.size.height) / sf))
            .unwrap_or((800.0, 560.0));
        let max_x = box_w * (zoom - 1.0) * 0.5 + 48.0;
        let max_y = box_h * (zoom - 1.0) * 0.5 + 48.0;
        (pan.0.clamp(-max_x, max_x), pan.1.clamp(-max_y, max_y))
    }

    pub fn zoom_preview_step(&mut self, factor: f32, cx: &mut Context<Self>) {
        let center = self
            .preview
            .viewport_bounds
            .get()
            .map(|b| gpui::point(b.origin.x + b.size.width * 0.5, b.origin.y + b.size.height * 0.5))
            .unwrap_or_default();
        self.apply_preview_zoom_factor(factor, center, cx);
    }

    pub fn zoom_preview_at(
        &mut self,
        delta_lines: f32,
        pos: gpui::Point<gpui::Pixels>,
        cx: &mut Context<Self>,
    ) {
        let clamped_lines = delta_lines.clamp(-4.0, 4.0);
        let factor = 1.18_f32.powf(clamped_lines);
        self.apply_preview_zoom_factor(factor, pos, cx);
    }

    fn apply_preview_zoom_factor(
        &mut self,
        factor: f32,
        pos: gpui::Point<gpui::Pixels>,
        cx: &mut Context<Self>,
    ) {
        let can_zoom_preview = matches!(
            self.preview.content,
            PreviewContent::Image { .. }
                | PreviewContent::Pdf { .. }
                | PreviewContent::Archive { .. }
        ) || matches!(
            &self.preview.content,
            PreviewContent::Markdown {
                rendered_page: Some(_),
                ..
            } if !self.preview.md_show_source
        );
        if !can_zoom_preview {
            return;
        }
        let old_zoom = self.preview.img_zoom.clamp(1.0, 12.0);
        let new_zoom = (old_zoom * factor).clamp(1.0, 12.0);
        if new_zoom <= 1.02 {
            self.preview.img_zoom = 1.0;
            self.preview.img_pan = (0.0, 0.0);
            self.preview_pan_drag = None;
            cx.notify();
            return;
        }

        let sf = (self.services.settings.scale_pct as f32 / 100.0).max(0.5);
        let (cursor_dx, cursor_dy) = if let Some(b) = self.preview.viewport_bounds.get() {
            let cx_win = f32::from(b.origin.x) + f32::from(b.size.width) * 0.5;
            let cy_win = f32::from(b.origin.y) + f32::from(b.size.height) * 0.5;
            (
                (f32::from(pos.x) - cx_win) / sf,
                (f32::from(pos.y) - cy_win) / sf,
            )
        } else {
            (0.0, 0.0)
        };

        let ratio = new_zoom / old_zoom;
        let (old_px, old_py) = self.preview.img_pan;
        let raw_pan = (
            cursor_dx - (cursor_dx - old_px) * ratio,
            cursor_dy - (cursor_dy - old_py) * ratio,
        );
        self.preview.img_zoom = new_zoom;
        self.preview.img_pan = self.clamp_preview_pan(new_zoom, raw_pan);
        self.maybe_upgrade_preview_detail(cx);
        cx.notify();
    }

    fn maybe_upgrade_preview_detail(&mut self, cx: &mut Context<Self>) {
        const DETAIL_PREVIEW_PX: u32 = 4096;
        if self.preview.img_zoom <= 1.35 || self.preview.detail_requested {
            return;
        }
        let Some(ref target) = self.preview.target else {
            return;
        };
        if target.category != FileCategory::Image || target.is_cloud_placeholder() {
            return;
        }
        let (orig_w, orig_h) = match self.preview.content {
            PreviewContent::Image { width, height, .. } => (width, height),
            _ => return,
        };
        if orig_w.max(orig_h) <= self.preview.loaded_max_px.max(2048)
            && !matches!(target.ext.to_ascii_lowercase().as_str(), "svg" | "svgz")
            || self.preview.loaded_max_px >= DETAIL_PREVIEW_PX
        {
            return;
        }
        self.preview.detail_requested = true;

        if let Some(cached) = self.services.preview_cache.get_best(
            &target.path,
            target.modified_ms,
            DETAIL_PREVIEW_PX,
        ) {
            self.preview.content = PreviewContent::Image {
                image: cached.image,
                width: cached.orig_width,
                height: cached.orig_height,
            };
            self.preview.loaded_max_px = cached.decoded_max_px;
            cx.notify();
            return;
        }

        let p = target.path.clone();
        let p_key = p.clone();
        let mtime = target.modified_ms;
        let req_gen = self.preview.generation;
        cx.spawn(async move |weak, cx| {
            let bmp = cx
                .background_executor()
                .spawn(async move { load_preview_image(&p, DETAIL_PREVIEW_PX) })
                .await;
            let _ = weak.update(cx, |this, cx| {
                let Some(bmp) = bmp else { return };
                let Some(cached) = BoundedPreviewCache::from_preview_bitmap(&bmp, DETAIL_PREVIEW_PX) else {
                    return;
                };
                if this.preview.generation == req_gen {
                    this.preview.content = PreviewContent::Image {
                        image: cached.image.clone(),
                        width: cached.orig_width,
                        height: cached.orig_height,
                    };
                    this.preview.loaded_max_px = DETAIL_PREVIEW_PX;
                    cx.notify();
                }
                if let Some(evicted) = this.services.preview_cache.insert(
                    p_key,
                    mtime,
                    DETAIL_PREVIEW_PX,
                    cached,
                ) {
                    cx.drop_image(evicted, None);
                }
            });
        })
        .detach();
    }

    pub fn start_preview_pan(
        &mut self,
        pos: gpui::Point<gpui::Pixels>,
        click_count: usize,
        cx: &mut Context<Self>,
    ) {
        if click_count >= 2 {
            if self.preview.img_zoom > 1.05 {
                self.reset_preview_zoom(cx);
            } else {
                self.apply_preview_zoom_factor(2.5, pos, cx);
            }
            return;
        }
        if self.preview.img_zoom > 1.01 {
            self.preview_pan_drag = Some((pos, self.preview.img_pan));
        }
    }

    pub fn reset_preview_zoom(&mut self, cx: &mut Context<Self>) {
        self.preview.img_zoom = 1.0;
        self.preview.img_pan = (0.0, 0.0);
        self.preview_pan_drag = None;
        cx.notify();
    }

    fn render_toolbar(&mut self, pal: &ThemePalette, _window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let active_side = self.active_tab_ref().active_side;
        let pane = self.active_pane();
        let can_back = pane.history.can_back();
        let can_fwd = pane.history.can_forward();
        let can_up = !matches!(pane.location, Location::Home);
        let view_mode = pane.view_mode;
        let is_dual = self.active_tab_ref().right.is_some();
        let preview_open = self.services.settings.preview_open;
        let sidebar_vis = self.services.settings.sidebar_visible;
        let is_global_search = matches!(pane.location, Location::GlobalSearch { .. });
        let has_query = !pane.filter.query.trim().is_empty();
        let search_query = pane.filter.query.clone();
        let cur_loc = pane.location.clone();

        let breadcrumb_el = if self.address_editing {
            div().flex_1().min_w_0().child(self.address_field.clone()).into_any_element()
        } else {
            let mut crumbs = location_breadcrumbs(&cur_loc);
            let max_crumbs = if is_dual || preview_open { 4 } else { 6 };
            if crumbs.len() > max_crumbs {
                let tail_start = crumbs.len() - (max_crumbs - 2);
                let mut compact = Vec::with_capacity(max_crumbs);
                compact.push(crumbs[0].clone());
                compact.push(("…".to_owned(), crumbs[tail_start - 1].1.clone()));
                compact.extend(crumbs.drain(tail_start..));
                crumbs = compact;
            }
            div()
                .id("addr-bar")
                .flex_1()
                .min_w_0()
                .h(scaled_px(30.0))
                .px(scaled_px(8.0))
                .rounded(scaled_px(6.0))
                .bg(pal.input_bg)
                .border_1()
                .border_color(pal.line)
                .flex()
                .items_center()
                .justify_between()
                .gap(scaled_px(4.0))
                .on_click(cx.listener(|this, _ev: &gpui::ClickEvent, window, cx| {
                    this.execute_command(CommandId::FocusAddress, window, cx);
                }))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(scaled_px(2.0))
                        .min_w_0()
                        .flex_1()
                        .overflow_hidden()
                        .children(crumbs.into_iter().enumerate().map(|(i, (label, target_loc))| {
                            let hover = pal.wash_strong;
                            let drag_accent = pal.accent;
                            let drag_wash = pal.accent_soft;
                            let t_click = target_loc.clone();
                            let t_drop = target_loc.clone();
                            let t_spring = target_loc.clone();
                            div()
                                .flex()
                                .items_center()
                                .gap(scaled_px(2.0))
                                .flex_shrink_0()
                                .when(i > 0, |d| {
                                    d.child(div().text_size(scaled_px(11.0)).text_color(pal.text_subtle).child("›"))
                                })
                                .child(
                                    div()
                                        .id(("crumb", i))
                                        .px(scaled_px(6.0))
                                        .py(scaled_px(3.0))
                                        .rounded(scaled_px(4.0))
                                        .whitespace_nowrap()
                                        .text_size(scaled_px(12.0))
                                        .text_color(pal.text)
                                        .cursor_pointer()
                                        .hover(move |s| s.bg(hover))
                                        .drag_over::<DraggedPaths>(move |s, _, _, _| s.bg(drag_wash).border_1().border_color(drag_accent))
                                        .on_drag_move::<DraggedPaths>(cx.listener(move |this, ev: &gpui::DragMoveEvent<DraggedPaths>, _, cx| {
                                            if ev.bounds.contains(&ev.event.position) {
                                                this.schedule_spring_open(
                                                    SpringTarget::Loc {
                                                        side: active_side,
                                                        loc: t_spring.clone(),
                                                    },
                                                    cx,
                                                );
                                            }
                                        }))
                                        .on_drop::<DraggedPaths>(cx.listener(move |this, dp: &DraggedPaths, _, cx| {
                                            this.clear_spring_open();
                                            if let Some(dest_dir) = t_drop.as_path().cloned() {
                                                if !dp.paths.is_empty() && dp.paths.iter().any(|p| p.parent() != Some(dest_dir.as_path())) {
                                                    let op = default_drop_op(&dp.paths, &dest_dir);
                                                    if op == TransferOp::Move && dp.from_shelf {
                                                        this.services.shelf.retain(|p| !dp.paths.contains(p));
                                                    }
                                                    this.begin_transfer(op, dp.paths.clone(), dest_dir, cx);
                                                }
                                            }
                                        }))
                                        .on_click(cx.listener(move |this, _, _, cx| {
                                            cx.stop_propagation();
                                            this.navigate_active(t_click.clone(), true, cx);
                                        }))
                                        .child(label),
                                )
                        })),
                )
                .into_any_element()
        };

        let view_items: [(ViewMode, CommandId, &'static str, &'static str); 4] = [
            (ViewMode::Grid, CommandId::ViewGrid, "vm-grd", "图标"),
            (ViewMode::Details, CommandId::ViewDetails, "vm-det", "列表"),
            (ViewMode::Columns, CommandId::ViewColumns, "vm-col", "分栏"),
            (ViewMode::Gallery, CommandId::ViewGallery, "vm-gal", "画廊"),
        ];

        div()
            .h(scaled_px(42.0))
            .w_full()
            .px(scaled_px(10.0))
            .bg(pal.surface)
            .border_b_1()
            .border_color(pal.line)
            .flex()
            .items_center()
            .gap(scaled_px(6.0))
            .child(
                icon_svg_btn("nav-side", UiIcon::Sidebar, 15.0, sidebar_vis, false, pal).on_click(
                    cx.listener(|this, _, window, cx| {
                        this.execute_command(CommandId::ToggleSidebar, window, cx);
                    }),
                ),
            )
            .child(
                icon_svg_btn("nav-back", UiIcon::ArrowLeft, 14.0, false, !can_back, pal).when(can_back, |b| {
                    b.on_click(cx.listener(|this, _, window, cx| {
                        this.execute_command(CommandId::NavigateBack, window, cx);
                    }))
                }),
            )
            .child(
                icon_svg_btn("nav-fwd", UiIcon::ArrowRight, 14.0, false, !can_fwd, pal).when(can_fwd, |b| {
                    b.on_click(cx.listener(|this, _, window, cx| {
                        this.execute_command(CommandId::NavigateForward, window, cx);
                    }))
                }),
            )
            .child(
                icon_svg_btn("nav-up", UiIcon::ArrowUp, 14.0, false, !can_up, pal).when(can_up, |b| {
                    b.on_click(cx.listener(|this, _, window, cx| {
                        this.execute_command(CommandId::NavigateUp, window, cx);
                    }))
                }),
            )
            .child(
                icon_svg_btn("nav-ref", UiIcon::Refresh, 14.0, false, false, pal).on_click(
                    cx.listener(|this, _, window, cx| {
                        this.execute_command(CommandId::Refresh, window, cx);
                    }),
                ),
            )
            .child(breadcrumb_el)
            .child(
                div()
                    .w(scaled_px(228.0))
                    .h(scaled_px(30.0))
                    .flex_shrink_0()
                    .rounded(scaled_px(6.0))
                    .bg(pal.input_bg)
                    .border_1()
                    .border_color(if is_global_search { pal.accent } else { pal.line })
                    .px(scaled_px(4.0))
                    .flex()
                    .items_center()
                    .gap(scaled_px(4.0))
                    .child(div().flex_1().min_w_0().child(self.filter_field.clone()))
                    .when(has_query && !is_global_search, |d| {
                        let q_run = search_query.clone();
                        d.child(
                            div()
                                .id("search-global-go")
                                .px(scaled_px(6.0))
                                .py(scaled_px(2.0))
                                .rounded(scaled_px(4.0))
                                .bg(pal.accent_soft)
                                .text_size(scaled_px(11.0))
                                .font_weight(FW_MEDIUM)
                                .text_color(pal.accent)
                                .whitespace_nowrap()
                                .cursor_pointer()
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.run_global_search(&q_run, cx);
                                }))
                                .child("搜全盘"),
                        )
                    })
                    .when(has_query && !is_global_search, |d| {
                        d.child(
                            div()
                                .id("search-clear-btn")
                                .w(scaled_px(18.0))
                                .h(scaled_px(18.0))
                                .rounded(scaled_px(4.0))
                                .flex()
                                .items_center()
                                .justify_center()
                                .cursor_pointer()
                                .hover(|s| s.bg(pal.wash))
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.filter_field.update(cx, |f, cx| f.set_text("", cx));
                                    this.apply_filter_query("", cx);
                                }))
                                .child(ui_icon(UiIcon::Close, 10.5, pal.text_subtle)),
                        )
                    })
                    .when(is_global_search, |d| {
                        d.child(
                            div()
                                .id("search-scope-exit")
                                .px(scaled_px(6.0))
                                .py(scaled_px(2.0))
                                .rounded(scaled_px(4.0))
                                .bg(pal.accent_soft)
                                .text_size(scaled_px(11.0))
                                .font_weight(FW_MEDIUM)
                                .text_color(pal.accent)
                                .whitespace_nowrap()
                                .cursor_pointer()
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.execute_command(CommandId::NavigateBack, window, cx);
                                }))
                                .child("退出全盘"),
                        )
                    }),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(scaled_px(6.0))
                    .flex_shrink_0()
                    .child(
                        div()
                            .h(scaled_px(30.0))
                            .px(scaled_px(3.0))
                            .rounded(scaled_px(7.0))
                            .bg(pal.input_bg)
                            .border_1()
                            .border_color(pal.line)
                            .flex()
                            .items_center()
                            .gap(scaled_px(2.0))
                            .children(view_items.into_iter().map(|(vm, cid, id_s, lbl)| {
                                let active = cur_loc != Location::Home && view_mode == vm;
                                div()
                                    .id(id_s)
                                    .h(scaled_px(24.0))
                                    .px(scaled_px(9.0))
                                    .rounded(scaled_px(5.0))
                                    .bg(if active { pal.surface } else { pal.input_bg })
                                    .border_1()
                                    .border_color(if active { pal.line_strong } else { pal.input_bg })
                                    .flex()
                                    .items_center()
                                    .whitespace_nowrap()
                                    .text_size(scaled_px(12.0))
                                    .font_weight(if active { FW_SEMIBOLD } else { FW_MEDIUM })
                                    .text_color(if active { pal.accent } else { pal.text_muted })
                                    .cursor_pointer()
                                    .hover(|s| s.text_color(pal.text))
                                    .active(|s| s.opacity(0.8))
                                    .on_click(cx.listener(move |this, _, window, cx| {
                                        this.execute_command(cid, window, cx);
                                    }))
                                    .child(lbl)
                            })),
                    )
                    .child(toolbar_chip("tools-btn", "工具 ▾", self.tools_menu_open || is_dual, pal).on_click(
                        cx.listener(|this, _, _, cx| {
                            this.tools_menu_open = !this.tools_menu_open;
                            cx.notify();
                        }),
                    ))
                    .child(
                        icon_svg_btn("settings-btn", UiIcon::Settings, 15.0, false, false, pal)
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.execute_command(CommandId::OpenSettings, window, cx);
                            })),
                    ),
            )
            .into_any_element()
    }

    fn render_sidebar(&mut self, pal: &ThemePalette, cx: &mut Context<Self>) -> AnyElement {
        let cur_loc = self.active_pane().location.clone();
        let favs = self.services.settings.favorites.clone();
        let workspaces = self.services.settings.workspaces.clone();
        let drives = self.services.drives.clone();
        let hover = pal.wash;
        let press = pal.wash_strong;

        let nav_row = |id: (&'static str, usize), icon: UiIcon, icon_color: gpui::Hsla, label: String, active: bool| {
            div()
                .id(id)
                .h(scaled_px(28.0))
                .px(scaled_px(8.0))
                .rounded(scaled_px(7.0))
                .flex()
                .items_center()
                .gap(scaled_px(8.0))
                .bg(if active { pal.selection } else { pal.sidebar })
                .cursor_pointer()
                .hover(move |s| s.bg(hover))
                .active(move |s| s.bg(press).opacity(0.86))
                .child(ui_icon(
                    icon,
                    14.0,
                    if active { pal.accent } else { icon_color },
                ))
                .child(
                    div()
                        .min_w_0()
                        .flex_1()
                        .truncate()
                        .whitespace_nowrap()
                        .text_size(scaled_px(13.0))
                        .font_weight(if active { FW_SEMIBOLD } else { FW_MEDIUM })
                        .text_color(if active { pal.accent } else { pal.text })
                        .child(label),
                )
        };

        div()
            .id("sidebar-scroll")
            .w(scaled_px(self.services.settings.sidebar_width))
            .h_full()
            .flex_shrink_0()
            .bg(pal.sidebar)
            .border_r_1()
            .border_color(pal.line)
            .overflow_y_scroll()
            .p(scaled_px(8.0))
            .flex()
            .flex_col()
            .gap(scaled_px(10.0))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(scaled_px(2.0))
                    .child(
                        nav_row(("sb-home", 0), UiIcon::Home, pal.text_muted, "主页".into(), cur_loc == Location::Home).on_click(
                            cx.listener(|this, _, _, cx| {
                                this.navigate_active(Location::Home, true, cx);
                            }),
                        ),
                    )
                    .child({
                        let drop_tint = pal.danger_soft;
                        let drop_border = pal.danger;
                        nav_row(
                            ("sb-bin", 0),
                            UiIcon::Trash,
                            pal.text_muted,
                            "回收站".into(),
                            cur_loc == Location::RecycleBin,
                        )
                        .drag_over::<DraggedPaths>(move |s, _, _, _| {
                            s.bg(drop_tint).border_1().border_color(drop_border)
                        })
                        .on_drop::<DraggedPaths>(cx.listener(|this, dp: &DraggedPaths, _, cx| {
                            if !dp.paths.is_empty() {
                                this.services.shelf.retain(|p| !dp.paths.contains(p));
                                this.recycle_paths(dp.paths.clone(), cx);
                            }
                        }))
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.navigate_active(Location::RecycleBin, true, cx);
                        }))
                    }),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(scaled_px(2.0))
                    .child(
                        div()
                            .px(scaled_px(8.0))
                            .text_size(scaled_px(11.0))
                            .font_weight(FW_SEMIBOLD)
                            .text_color(pal.text_subtle)
                            .child("个人收藏"),
                    )
                    .children(favs.into_iter().enumerate().map(|(i, f)| {
                        let active = cur_loc.as_path() == Some(&f.path);
                        let p = f.path.clone();
                        let p_rm = f.path.clone();
                        let (fav_ic, fav_col) = favorite_place_icon(&f.name, &f.path, pal);
                        let grp = format!("sb-fav-grp-{i}");
                        div()
                            .group(grp.clone())
                            .flex()
                            .items_center()
                            .gap(scaled_px(2.0))
                            .child(
                                div().min_w_0().flex_1().child(
                                    nav_row(
                                        ("sb-fav", i),
                                        fav_ic,
                                        fav_col,
                                        f.name,
                                        active,
                                    )
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.navigate_active(Location::Path(p.clone()), true, cx);
                                    })),
                                ),
                            )
                            .child(
                                div()
                                    .id(("sb-fav-rm", i))
                                    .px(scaled_px(5.0))
                                    .py(scaled_px(4.0))
                                    .rounded(scaled_px(4.0))
                                    .text_size(scaled_px(11.0))
                                    .text_color(pal.text_subtle)
                                    .opacity(0.0)
                                    .group_hover(grp, |s| s.opacity(1.0))
                                    .cursor_pointer()
                                    .hover(move |s| s.bg(hover).text_color(pal.danger))
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        cx.stop_propagation();
                                        this.services.settings.favorites.retain(|it| it.path != p_rm);
                                        let _ = this.services.settings.save();
                                        cx.notify();
                                    }))
                                    .child("×"),
                            )
                    })),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(scaled_px(4.0))
                    .child(
                        div()
                            .px(scaled_px(8.0))
                            .text_size(scaled_px(11.0))
                            .font_weight(FW_SEMIBOLD)
                            .text_color(pal.text_subtle)
                            .child("标签"),
                    )
                    .child(
                        div()
                            .px(scaled_px(2.0))
                            .flex()
                            .flex_wrap()
                            .gap(scaled_px(3.0))
                            .children(ColorTag::ALL.into_iter().enumerate().map(|(i, tag)| {
                                let active = cur_loc == Location::Tag(tag);
                                let cnt = self.services.tags.count_for(tag);
                                div()
                                    .id(("sb-tag", i))
                                    .h(scaled_px(22.0))
                                    .px(scaled_px(5.0))
                                    .rounded(scaled_px(11.0))
                                    .border_1()
                                    .border_color(if active { pal.accent } else { pal.line })
                                    .bg(if active { pal.selection } else { pal.surface })
                                    .flex()
                                    .items_center()
                                    .gap(scaled_px(3.5))
                                    .cursor_pointer()
                                    .hover(move |s| s.bg(hover))
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.navigate_active(Location::Tag(tag), true, cx);
                                    }))
                                    .child(
                                        div()
                                            .w(scaled_px(6.0))
                                            .h(scaled_px(6.0))
                                            .rounded_full()
                                            .bg(hex(tag.hex_color())),
                                    )
                                    .child(
                                        div()
                                            .whitespace_nowrap()
                                            .text_size(scaled_px(11.0))
                                            .font_weight(if active { FW_SEMIBOLD } else { FW_MEDIUM })
                                            .text_color(if active { pal.accent } else { pal.text })
                                            .child(tag.label_zh()),
                                    )
                                    .when(cnt > 0, |d| {
                                        d.child(
                                            div()
                                                .text_size(scaled_px(10.5))
                                                .text_color(pal.text_subtle)
                                                .child(cnt.to_string()),
                                        )
                                    })
                            })),
                    ),
            )
            .when(!workspaces.is_empty(), |d| {
                d.child(
                    div()
                        .flex()
                        .flex_col()
                        .gap(scaled_px(3.0))
                        .child(
                            div()
                                .px(scaled_px(8.0))
                                .text_size(scaled_px(11.0))
                                .font_weight(FW_SEMIBOLD)
                                .text_color(pal.text_subtle)
                                .child("工作区"),
                        )
                        .children(workspaces.into_iter().enumerate().map(|(i, ws)| {
                            let ws_clone = ws.clone();
                            let ws_name_rm = ws.name.clone();
                            div()
                                .flex()
                                .items_center()
                                .gap(scaled_px(2.0))
                                .child(
                                    div().min_w_0().flex_1().child(
                                        nav_row(("sb-ws", i), UiIcon::Star, pal.accent, ws.name, false).on_click(cx.listener(
                                            move |this, _, _, cx| {
                                                this.load_workspace(&ws_clone, cx);
                                            },
                                        )),
                                    ),
                                )
                                .child(
                                    div()
                                        .id(("sb-ws-rm", i))
                                        .px(scaled_px(5.0))
                                        .py(scaled_px(4.0))
                                        .rounded(scaled_px(4.0))
                                        .text_size(scaled_px(11.0))
                                        .text_color(pal.text_subtle)
                                        .cursor_pointer()
                                        .hover(move |s| s.bg(hover).text_color(pal.danger))
                                        .on_click(cx.listener(move |this, _, _, cx| {
                                            cx.stop_propagation();
                                            this.services.settings.workspaces.retain(|w| w.name != ws_name_rm);
                                            let _ = this.services.settings.save();
                                            cx.notify();
                                        }))
                                        .child("×"),
                                )
                        })),
                )
            })
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(scaled_px(4.0))
                    .child(
                        div()
                            .px(scaled_px(8.0))
                            .text_size(scaled_px(11.0))
                            .font_weight(FW_SEMIBOLD)
                            .text_color(pal.text_subtle)
                            .child("此电脑"),
                    )
                    .children(drives.into_iter().enumerate().map(|(i, d)| {
                        let active = cur_loc.as_path() == Some(&d.root);
                        let root = d.root.clone();
                        let eject_root = d.root.clone();
                        let ratio = if d.total_bytes > 0 {
                            (d.used_bytes() as f32 / d.total_bytes as f32).clamp(0.0, 1.0)
                        } else {
                            0.0
                        };
                        let is_rem = d.kind == DriveKind::Removable;
                        div()
                            .id(("sb-drv", i))
                            .px(scaled_px(8.0))
                            .py(scaled_px(6.0))
                            .rounded(scaled_px(6.0))
                            .bg(if active { pal.selection } else { pal.sidebar })
                            .cursor_pointer()
                            .hover(move |s| s.bg(hover))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.navigate_active(Location::Path(root.clone()), true, cx);
                            }))
                            .flex()
                            .flex_col()
                            .gap(scaled_px(4.0))
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .justify_between()
                                    .gap(scaled_px(4.0))
                                    .child(
                                        div()
                                            .min_w_0()
                                            .flex_1()
                                            .flex()
                                            .items_center()
                                            .gap(scaled_px(6.0))
                                            .child(ui_icon(
                                                UiIcon::Drive,
                                                13.0,
                                                if active { pal.accent } else { pal.text_muted },
                                            ))
                                            .child(
                                                div()
                                                    .min_w_0()
                                                    .flex_1()
                                                    .truncate()
                                                    .text_size(scaled_px(12.0))
                                                    .font_weight(if active { FW_SEMIBOLD } else { FW_MEDIUM })
                                                    .text_color(if active { pal.accent } else { pal.text })
                                                    .child(d.display_name()),
                                            ),
                                    )
                                    .when(is_rem, |b| {
                                        b.child(
                                            div()
                                                .id(("eject", i))
                                                .text_size(scaled_px(11.0))
                                                .text_color(pal.text_subtle)
                                                .hover(|s| s.text_color(pal.text))
                                                .on_click(cx.listener(move |this, _, _, cx| {
                                                    cx.stop_propagation();
                                                    match eject_drive(&eject_root) {
                                                        Ok(()) => {
                                                            this.services.drives = list_drives();
                                                            this.push_toast("已安全弹出设备", cx);
                                                        }
                                                        Err(e) => this.push_error(format!("弹出失败：{e}"), cx),
                                                    }
                                                }))
                                                .child("⏏"),
                                        )
                                    }),
                            )
                            .child(
                                div()
                                    .w_full()
                                    .h(gpui::px(3.0))
                                    .rounded_full()
                                    .bg(pal.wash_strong)
                                    .overflow_hidden()
                                    .child(
                                        div()
                                            .h_full()
                                            .w(gpui::relative(ratio))
                                            .bg(if ratio > 0.9 { pal.danger } else { pal.accent }),
                                    ),
                            )
                            .child(
                                div()
                                    .font_features(ui_font_features())
                                    .text_size(scaled_px(11.0))
                                    .text_color(pal.text_subtle)
                                    .child(format!("可用 {} / {}", format_size(d.free_bytes), format_size(d.total_bytes))),
                            )
                    })),
            )
            .into_any_element()
    }

    fn render_pane(
        &mut self,
        side: PaneSide,
        pane_content_w: f32,
        pal: &ThemePalette,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let is_dual = self.active_tab_ref().right.is_some();
        let is_active_pane = self.active_tab_ref().active_side == side;
        let compare_active = self.active_tab_ref().compare_active;

        let scale_factor = (self.services.settings.scale_pct as f32 / 100.0).max(0.5);
        let grid_sz_for_cols = match side {
            PaneSide::Right => self.active_tab_ref().right.as_ref().unwrap().grid_size,
            PaneSide::Left => self.active_tab_ref().left.grid_size,
        };
        let avail_logical_w = (pane_content_w / scale_factor - 24.0).max(grid_sz_for_cols);
        let computed_grid_cols = ((avail_logical_w + 10.0) / (grid_sz_for_cols + 10.0))
            .floor()
            .max(1.0) as usize;
        {
            let pane_mut = match side {
                PaneSide::Right => self.active_tab_mut().right.as_mut().unwrap(),
                PaneSide::Left => &mut self.active_tab_mut().left,
            };
            pane_mut.grid_cols = computed_grid_cols;
        }

        let pane_ref = match side {
            PaneSide::Right => self.active_tab_ref().right.as_ref().unwrap(),
            PaneSide::Left => &self.active_tab_ref().left,
        };

        let loc = pane_ref.location.clone();
        let loading = pane_ref.loading;
        let err = pane_ref.error.clone();
        let view_mode = pane_ref.view_mode;
        let sort = pane_ref.sort;
        let entries = pane_ref.visible_entries.clone();
        let detail_rows = pane_ref.detail_rows.clone();
        let expanded_dirs = pane_ref.expanded_dirs.clone();
        let expanded_loading = pane_ref.expanded_loading.clone();
        let selection = pane_ref.selection.clone();
        let cursor_idx = pane_ref.cursor_idx;
        let list_scroll = pane_ref.list_scroll.clone();
        let grid_scroll = pane_ref.grid_scroll.clone();
        let gallery_strip_scroll = pane_ref.gallery_strip_scroll.clone();
        let grid_size = pane_ref.grid_size;
        let cur_cat = pane_ref.filter.category;
        let cur_aspect = pane_ref.filter.aspect;
        let has_query = !pane_ref.filter.query.trim().is_empty();
        let is_global_search = matches!(loc, Location::GlobalSearch { .. });
        let compare_marks = pane_ref.compare_marks.clone();
        let compare_only_diffs = pane_ref.compare_only_diffs;

        // Pump real Shell icons & thumbnails cleanly for visible items across all views
        match view_mode {
            ViewMode::Columns if matches!(loc, Location::Path(_)) => {
                let col_batches: Vec<(Option<PathBuf>, Arc<Vec<Entry>>)> = pane_ref
                    .columns
                    .iter()
                    .map(|col| (col.selected_path.clone(), col.entries.clone()))
                    .collect();
                for (sel_p, col_entries) in col_batches {
                    let anchor = sel_p
                        .as_ref()
                        .and_then(|p| col_entries.iter().position(|e| &e.path == p))
                        .unwrap_or(0);
                    let start = anchor.saturating_sub(20);
                    for e in col_entries.iter().take(48).chain(col_entries.iter().skip(start).take(40)) {
                        self.request_thumbnail_if_needed(e, 96, cx);
                    }
                }
            }
            ViewMode::Details | ViewMode::Columns => {
                let start = cursor_idx.unwrap_or(0).saturating_sub(20);
                for (_, e) in detail_rows.iter().take(55).chain(detail_rows.iter().skip(start).take(40)) {
                    self.request_thumbnail_if_needed(e, 96, cx);
                }
                if self.services.settings.columns.show_media {
                    for (_, e) in detail_rows.iter().take(24).chain(detail_rows.iter().skip(start).take(20)) {
                        self.request_media_probe_if_needed(e, cx);
                    }
                }
            }
            ViewMode::Grid => {
                let start = cursor_idx.unwrap_or(0).saturating_sub(24);
                for e in entries.iter().take(48).chain(entries.iter().skip(start).take(80)) {
                    self.request_thumbnail_if_needed(e, 240, cx);
                }
            }
            ViewMode::Gallery => {
                let active_idx = cursor_idx
                    .filter(|&i| i < entries.len())
                    .or_else(|| entries.iter().position(|e| selection.contains(&e.path)))
                    .unwrap_or(0);
                let start = active_idx.saturating_sub(24);
                for e in entries.iter().take(24).chain(entries.iter().skip(start).take(72)) {
                    self.request_thumbnail_if_needed(e, 240, cx);
                }
            }
        }

        let body_el = if loc == Location::Home {
            self.render_home_content(pal, cx)
        } else if let Some(msg) = err {
            let is_perm = msg.contains("权限不足");
            let grant_dir = if is_perm { loc.as_path().cloned() } else { None };
            let sid_btn = if side == PaneSide::Left { 0usize } else { 1 };
            let retry_btn = action_button(("retry-loc", sid_btn), "重试", ButtonTone::Secondary, false, pal)
                .on_click(cx.listener(move |this, _, window, cx| {
                    this.focus_handle.focus(window, cx);
                    this.active_tab_mut().active_side = side;
                    let idx = this.active_tab;
                    this.reload_pane(idx, side, cx);
                }));
            let actions_el = if let Some(gdir) = grant_dir {
                div()
                    .flex()
                    .items_center()
                    .gap(scaled_px(8.0))
                    .child(
                        action_button(("grant-loc", sid_btn), "获取权限", ButtonTone::Primary, false, pal)
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.focus_handle.focus(window, cx);
                                this.active_tab_mut().active_side = side;
                                this.request_folder_permission(side, None, gdir.clone(), cx);
                            })),
                    )
                    .child(retry_btn)
                    .into_any_element()
            } else {
                retry_btn.into_any_element()
            };
            empty_state(
                "⚠",
                if is_perm { "权限不足" } else { "无法打开此位置" },
                msg,
                Some(actions_el),
                pal,
            )
            .into_any_element()
        } else if entries.is_empty() && loading {
            empty_state("⏳", "正在加载目录…", "后台枚举中，界面保持流畅响应", None, pal).into_any_element()
        } else if entries.is_empty() {
            empty_state(
                "📂",
                "此位置为空",
                "没有符合当前条件的文件或文件夹",
                None,
                pal,
            )
            .into_any_element()
        } else {
            match view_mode {
                ViewMode::Columns if matches!(loc, Location::Path(_)) => {
                    self.render_columns_view(side, pal, cx)
                }
                ViewMode::Details | ViewMode::Columns => self.render_details_list(
                    side,
                    pane_content_w,
                    &detail_rows,
                    &expanded_dirs,
                    &expanded_loading,
                    &selection,
                    cursor_idx,
                    sort,
                    list_scroll,
                    &compare_marks,
                    pal,
                    cx,
                ),
                ViewMode::Grid => self.render_grid_view(
                    side,
                    computed_grid_cols,
                    &entries,
                    &selection,
                    grid_size,
                    grid_scroll,
                    pal,
                    cx,
                ),
                ViewMode::Gallery => self.render_gallery_view(
                    side,
                    &entries,
                    &selection,
                    cursor_idx,
                    gallery_strip_scroll,
                    pal,
                    cx,
                ),
            }
        };

        let show_filter_strip = loc != Location::Home
            && (self.filter_bar_open
                || has_query
                || is_global_search
                || cur_cat.is_some()
                || cur_aspect != AspectFilter::All
                || (compare_active && is_dual));
        let in_bin = loc == Location::RecycleBin;

        div()
            .id(("pane", if side == PaneSide::Left { 0usize } else { 1 }))
            .flex_1()
            .min_w_0()
            .h_full()
            .bg(pal.surface)
            .flex()
            .flex_col()
            .when(is_dual, |d| {
                d.border_t_2().border_color(if is_active_pane { pal.accent } else { pal.line })
            })
            .on_mouse_down(MouseButton::Left, cx.listener(move |this, _, _, cx| {
                this.active_tab_mut().active_side = side;
                cx.notify();
            }))
            .on_drop::<ExternalPaths>(cx.listener(move |this, paths: &ExternalPaths, _, cx| {
                this.active_tab_mut().active_side = side;
                let dest = match side {
                    PaneSide::Right => this.active_tab_ref().right.as_ref().and_then(|r| r.location.as_path().cloned()),
                    PaneSide::Left => this.active_tab_ref().left.location.as_path().cloned(),
                };
                if let Some(dest_dir) = dest {
                    this.begin_transfer(TransferOp::Copy, paths.paths().to_vec(), dest_dir, cx);
                }
            }))
            .on_drop::<DraggedPaths>(cx.listener(move |this, dp: &DraggedPaths, _, cx| {
                this.active_tab_mut().active_side = side;
                let dest = match side {
                    PaneSide::Right => this.active_tab_ref().right.as_ref().and_then(|r| r.location.as_path().cloned()),
                    PaneSide::Left => this.active_tab_ref().left.location.as_path().cloned(),
                };
                if let Some(dest_dir) = dest {
                    let same_parent_only = !dp.from_shelf
                        && dp.paths.iter().all(|p| p.parent() == Some(dest_dir.as_path()));
                    if !same_parent_only && !dp.paths.is_empty() {
                        let op = default_drop_op(&dp.paths, &dest_dir);
                        if op == TransferOp::Move && dp.from_shelf {
                            this.services.shelf.retain(|p| !dp.paths.contains(p));
                        }
                        this.begin_transfer(op, dp.paths.clone(), dest_dir, cx);
                    }
                }
            }))
            .when(show_filter_strip, |d| {
                d.child(
                    div()
                        .h(scaled_px(32.0))
                        .px(scaled_px(10.0))
                        .border_b_1()
                        .border_color(pal.line)
                        .flex()
                        .items_center()
                        .justify_between()
                        .gap(scaled_px(6.0))
                        .overflow_hidden()
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap(scaled_px(4.0))
                                .child(toolbar_chip(("flt-all", if side == PaneSide::Left { 0usize } else { 1 }), "全部", cur_cat.is_none(), pal).on_click(
                                    cx.listener(move |this, _, _, cx| {
                                        this.active_tab_mut().active_side = side;
                                        this.active_pane_mut().filter.category = None;
                                        this.active_pane_mut().recompute_visible();
                                        cx.notify();
                                    }),
                                ))
                                .children(
                                    [
                                        (FileCategory::Image, "图片"),
                                        (FileCategory::Video, "视频"),
                                        (FileCategory::Audio, "音频"),
                                        (FileCategory::Document, "文档"),
                                        (FileCategory::Code, "代码"),
                                        (FileCategory::Archive, "压缩包"),
                                    ]
                                    .into_iter()
                                    .enumerate()
                                    .map(|(ci, (cat, lbl))| {
                                        let id_n = ci + if side == PaneSide::Left { 0 } else { 100 };
                                        toolbar_chip(("flt-cat", id_n), lbl, cur_cat == Some(cat), pal).on_click(
                                            cx.listener(move |this, _, _, cx| {
                                                this.active_tab_mut().active_side = side;
                                                let p = this.active_pane_mut();
                                                p.filter.category = if p.filter.category == Some(cat) { None } else { Some(cat) };
                                                p.recompute_visible();
                                                cx.notify();
                                            }),
                                        )
                                    }),
                                )
                                .when(
                                    cur_cat == Some(FileCategory::Image)
                                        || cur_cat == Some(FileCategory::Video),
                                    |x| {
                                        x.child(hairline_v(pal)).children(
                                            [
                                                AspectFilter::All,
                                                AspectFilter::Landscape,
                                                AspectFilter::Portrait,
                                                AspectFilter::Square,
                                            ]
                                            .into_iter()
                                            .enumerate()
                                            .map(|(ai, af)| {
                                                let id_n = ai + if side == PaneSide::Left { 0 } else { 100 };
                                                toolbar_chip(("flt-asp", id_n), af.label_zh(), cur_aspect == af, pal)
                                                    .on_click(cx.listener(move |this, _, _, cx| {
                                                        this.active_tab_mut().active_side = side;
                                                        let p = this.active_pane_mut();
                                                        p.filter.aspect = af;
                                                        p.recompute_visible();
                                                        cx.notify();
                                                    }))
                                            }),
                                        )
                                    },
                                ),
                        )
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap(scaled_px(6.0))
                                .flex_shrink_0()
                                .when(in_bin, |x| {
                                    x.child(
                                        action_button("bin-empty", "清空回收站", ButtonTone::Danger, entries.is_empty(), pal)
                                            .on_click(cx.listener(|this, _, _, cx| {
                                                this.dialog = Some(DialogKind::ConfirmEmptyRecycleBin);
                                                cx.notify();
                                            })),
                                    )
                                })
                                .when(compare_active, |x| {
                                    x.child(
                                        toolbar_chip(("cmp-diff", if side == PaneSide::Left { 0usize } else { 1 }), "仅看差异", compare_only_diffs, pal)
                                            .on_click(cx.listener(move |this, _, _, cx| {
                                                this.active_tab_mut().active_side = side;
                                                let p = this.active_pane_mut();
                                                p.compare_only_diffs = !p.compare_only_diffs;
                                                p.recompute_visible();
                                                cx.notify();
                                            })),
                                    )
                                })
                                .when(is_dual && !loc.as_path().is_none(), |x| {
                                    let sel_n = selection.len();
                                    let btn_lbl = if side == PaneSide::Left { "复制到右侧 →" } else { "← 复制到左侧" };
                                    x.when(sel_n > 0, |b| {
                                        b.child(
                                            toolbar_chip(("xfer-other", if side == PaneSide::Left { 0usize } else { 1 }), btn_lbl, false, pal)
                                                .on_click(cx.listener(move |this, _, _, cx| {
                                                    let other_dest = match side {
                                                        PaneSide::Left => this.active_tab_ref().right.as_ref().and_then(|r| r.location.as_path().cloned()),
                                                        PaneSide::Right => this.active_tab_ref().left.location.as_path().cloned(),
                                                    };
                                                    let srcs: Vec<PathBuf> = match side {
                                                        PaneSide::Left => this.active_tab_ref().left.selected_entries().into_iter().map(|e| e.path).collect(),
                                                        PaneSide::Right => this.active_tab_ref().right.as_ref().map(|r| r.selected_entries().into_iter().map(|e| e.path).collect()).unwrap_or_default(),
                                                    };
                                                    if let Some(d) = other_dest {
                                                        this.begin_transfer(TransferOp::Copy, srcs, d, cx);
                                                    }
                                                })),
                                        )
                                    })
                                }),
                        ),
                )
            })
            .child(div().flex_1().min_h_0().w_full().child(body_el))
            .into_any_element()
    }

    fn render_home_content(&self, pal: &ThemePalette, cx: &mut Context<Self>) -> AnyElement {
        let favs = self.services.settings.favorites.clone();
        let workspaces = self.services.settings.workspaces.clone();
        let drives = self.services.drives.clone();
        let sidebar_hidden = !self.services.settings.sidebar_visible;
        let tagged_groups: Vec<(ColorTag, usize)> = ColorTag::ALL
            .into_iter()
            .filter_map(|t| {
                let c = self.services.tags.count_for(t);
                (c > 0).then_some((t, c))
            })
            .collect();
        let hover = pal.wash;

        let inner = div()
            .w_full()
            .max_w(scaled_px(820.0))
            .flex()
            .flex_col()
            .gap(scaled_px(22.0))
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(scaled_px(12.0))
                    .child(
                        div()
                            .text_size(scaled_px(22.0))
                            .font_weight(FW_SEMIBOLD)
                            .text_color(pal.text)
                            .child("Lumen"),
                    )
                    .child({
                        let is_def = is_registered_as_default_explorer();
                        div().flex_shrink_0().child(
                            toolbar_chip(
                                "hm-def-exp",
                                if is_def { "✓ 已设为默认资源管理器" } else { "设为默认资源管理器" },
                                is_def,
                                pal,
                            )
                            .on_click(cx.listener(move |this, _, _, cx| {
                                let target = !is_def;
                                match set_default_explorer(target) {
                                    Ok(()) => this.push_toast(
                                        if target {
                                            "已设为默认文件夹打开程序（桌面/他处打开文件夹将使用 Lumen）"
                                        } else {
                                            "已恢复为 Windows 原生资源管理器"
                                        },
                                        cx,
                                    ),
                                    Err(e) => this.push_error(format!("切换系统集成失败：{e}"), cx),
                                }
                                cx.notify();
                            })),
                        )
                    }),
            )
            .child(
                div()
                    .id("hm-search-launch")
                    .w_full()
                    .h(scaled_px(40.0))
                    .px(scaled_px(14.0))
                    .rounded(scaled_px(9.0))
                    .bg(pal.input_bg)
                    .border_1()
                    .border_color(pal.line)
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(scaled_px(10.0))
                    .cursor_pointer()
                    .hover(move |s| s.bg(hover))
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.execute_command(CommandId::FocusFilter, window, cx);
                    }))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(scaled_px(9.0))
                            .child(ui_icon(UiIcon::Search, 14.0, pal.text_subtle))
                            .child(
                                div()
                                    .text_size(scaled_px(13.0))
                                    .text_color(pal.text_muted)
                                    .child("搜索全盘文件名或中文拼音首字母…"),
                            ),
                    )
                    .child(
                        div()
                            .px(scaled_px(6.0))
                            .py(scaled_px(2.0))
                            .rounded(scaled_px(4.0))
                            .bg(pal.surface)
                            .border_1()
                            .border_color(pal.line)
                            .text_size(scaled_px(11.0))
                            .text_color(pal.text_subtle)
                            .child("Ctrl+K"),
                    ),
            )
            .when(sidebar_hidden, |d| {
                d.child(
                    div()
                        .flex()
                        .flex_col()
                        .gap(scaled_px(8.0))
                        .child(
                            div()
                                .text_size(scaled_px(12.5))
                                .font_weight(FW_SEMIBOLD)
                                .text_color(pal.text_muted)
                                .child("常用位置"),
                        )
                        .child(
                            div()
                                .flex()
                                .flex_wrap()
                                .gap(scaled_px(8.0))
                                .children(favs.into_iter().enumerate().map(|(i, fav)| {
                                    let p = fav.path.clone();
                                    let (fav_ic, fav_col) = favorite_place_icon(&fav.name, &fav.path, pal);
                                    div()
                                        .id(("hm-fav", i))
                                        .px(scaled_px(12.0))
                                        .py(scaled_px(8.0))
                                        .rounded(scaled_px(8.0))
                                        .bg(pal.input_bg)
                                        .border_1()
                                        .border_color(pal.line)
                                        .cursor_pointer()
                                        .hover(move |s| s.bg(hover))
                                        .active(|s| s.opacity(0.86))
                                        .on_click(cx.listener(move |this, _, _, cx| {
                                            this.navigate_active(Location::Path(p.clone()), true, cx);
                                        }))
                                        .flex()
                                        .items_center()
                                        .gap(scaled_px(8.0))
                                        .child(ui_icon(fav_ic, 15.0, fav_col))
                                        .child(
                                            div()
                                                .whitespace_nowrap()
                                                .text_size(scaled_px(13.0))
                                                .font_weight(FW_MEDIUM)
                                                .text_color(pal.text)
                                                .child(fav.name),
                                        )
                                })),
                        ),
                )
            })
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(scaled_px(8.0))
                    .child(
                        div()
                            .text_size(scaled_px(12.5))
                            .font_weight(FW_SEMIBOLD)
                            .text_color(pal.text_muted)
                            .child("此电脑"),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_wrap()
                            .gap(scaled_px(10.0))
                            .children(drives.into_iter().enumerate().map(|(i, d)| {
                                let root = d.root.clone();
                                let ratio = if d.total_bytes > 0 {
                                    (d.used_bytes() as f32 / d.total_bytes as f32).clamp(0.0, 1.0)
                                } else {
                                    0.0
                                };
                                let used_pct = (ratio * 100.0).round() as u32;
                                div()
                                    .id(("hm-drv", i))
                                    .w(scaled_px(266.0))
                                    .p(scaled_px(14.0))
                                    .rounded(scaled_px(9.0))
                                    .bg(pal.input_bg)
                                    .border_1()
                                    .border_color(pal.line)
                                    .cursor_pointer()
                                    .hover(move |s| s.bg(hover))
                                    .active(|s| s.opacity(0.86))
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.navigate_active(Location::Path(root.clone()), true, cx);
                                    }))
                                    .flex()
                                    .flex_col()
                                    .gap(scaled_px(9.0))
                                    .child(
                                        div()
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
                                                    .gap(scaled_px(8.0))
                                                    .child(ui_icon(UiIcon::Drive, 15.0, pal.text_muted))
                                                    .child(div().min_w_0().flex_1().truncate().text_size(scaled_px(13.0)).font_weight(FW_SEMIBOLD).text_color(pal.text).child(d.display_name())),
                                            )
                                            .child(
                                                div()
                                                    .font_features(ui_font_features())
                                                    .flex_shrink_0()
                                                    .text_size(scaled_px(11.0))
                                                    .text_color(if ratio > 0.9 { pal.danger } else { pal.text_subtle })
                                                    .child(format!("{used_pct}%")),
                                            ),
                                    )
                                    .child(
                                        div()
                                            .w_full()
                                            .h(gpui::px(4.0))
                                            .rounded_full()
                                            .bg(pal.wash_strong)
                                            .overflow_hidden()
                                            .child(
                                                div()
                                                    .h_full()
                                                    .w(gpui::relative(ratio))
                                                    .bg(if ratio > 0.9 { pal.danger } else { pal.accent }),
                                            ),
                                    )
                                    .child(
                                        div()
                                            .font_features(ui_font_features())
                                            .text_size(scaled_px(11.0))
                                            .text_color(pal.text_muted)
                                            .child(format!(
                                                "可用 {} · 共 {}",
                                                format_size(d.free_bytes),
                                                format_size(d.total_bytes),
                                            )),
                                    )
                            })),
                    ),
            )
            .when(!workspaces.is_empty(), |d| {
                d.child(
                    div()
                        .flex()
                        .flex_col()
                        .gap(scaled_px(8.0))
                        .child(
                            div()
                                .text_size(scaled_px(12.5))
                                .font_weight(FW_SEMIBOLD)
                                .text_color(pal.text_muted)
                                .child("工作区"),
                        )
                        .child(
                            div()
                                .flex()
                                .flex_wrap()
                                .gap(scaled_px(8.0))
                                .children(workspaces.into_iter().enumerate().map(|(i, ws)| {
                                    let ws_c = ws.clone();
                                    div()
                                        .id(("hm-ws", i))
                                        .px(scaled_px(12.0))
                                        .py(scaled_px(8.0))
                                        .rounded(scaled_px(8.0))
                                        .bg(pal.input_bg)
                                        .border_1()
                                        .border_color(pal.line)
                                        .cursor_pointer()
                                        .hover(move |s| s.bg(hover))
                                        .on_click(cx.listener(move |this, _, _, cx| {
                                            this.load_workspace(&ws_c, cx);
                                        }))
                                        .flex()
                                        .items_center()
                                        .gap(scaled_px(7.0))
                                        .child(ui_icon(UiIcon::Star, 14.0, pal.accent))
                                        .child(
                                            div()
                                                .whitespace_nowrap()
                                                .text_size(scaled_px(13.0))
                                                .font_weight(FW_MEDIUM)
                                                .text_color(pal.text)
                                                .child(ws.name),
                                        )
                                })),
                        ),
                )
            })
            .when(!tagged_groups.is_empty(), |d| {
                d.child(
                    div()
                        .flex()
                        .flex_col()
                        .gap(scaled_px(8.0))
                        .child(
                            div()
                                .text_size(scaled_px(12.5))
                                .font_weight(FW_SEMIBOLD)
                                .text_color(pal.text_muted)
                                .child("已标记文件"),
                        )
                        .child(
                            div()
                                .flex()
                                .flex_wrap()
                                .gap(scaled_px(8.0))
                                .children(tagged_groups.into_iter().enumerate().map(|(i, (tag, cnt))| {
                                    div()
                                        .id(("hm-tag", i))
                                        .px(scaled_px(10.0))
                                        .py(scaled_px(6.0))
                                        .rounded(scaled_px(7.0))
                                        .bg(pal.input_bg)
                                        .border_1()
                                        .border_color(pal.line)
                                        .cursor_pointer()
                                        .hover(move |s| s.bg(hover))
                                        .on_click(cx.listener(move |this, _, _, cx| {
                                            this.navigate_active(Location::Tag(tag), true, cx);
                                        }))
                                        .flex()
                                        .items_center()
                                        .gap(scaled_px(6.0))
                                        .child(
                                            div()
                                                .w(scaled_px(8.0))
                                                .h(scaled_px(8.0))
                                                .rounded_full()
                                                .bg(hex(tag.hex_color())),
                                        )
                                        .child(
                                            div()
                                                .whitespace_nowrap()
                                                .text_size(scaled_px(12.0))
                                                .text_color(pal.text)
                                                .child(format!("{} · {cnt} 项", tag.label_zh())),
                                        )
                                })),
                        ),
                )
            });

        div()
            .id("home-scroll")
            .size_full()
            .overflow_y_scroll()
            .px(scaled_px(32.0))
            .py(scaled_px(34.0))
            .flex()
            .flex_col()
            .items_center()
            .child(inner)
            .into_any_element()
    }

    #[allow(clippy::too_many_arguments)]
    fn render_details_list(
        &self,
        side: PaneSide,
        pane_content_w: f32,
        detail_rows: &Arc<Vec<(usize, Entry)>>,
        expanded_dirs: &HashSet<PathBuf>,
        expanded_loading: &HashSet<PathBuf>,
        selection: &HashSet<PathBuf>,
        cursor_idx: Option<usize>,
        sort: lumen_core::SortSpec,
        scroll: gpui::UniformListScrollHandle,
        compare_marks: &Option<std::collections::HashMap<String, DiffKind>>,
        pal: &ThemePalette,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let mut cols = self.services.settings.columns.clone();
        if pane_content_w < 580.0 {
            cols.show_media = false;
            cols.show_kind = false;
        }
        if pane_content_w < 430.0 {
            cols.show_modified = false;
        }
        let row_h = scaled_px(self.services.settings.density.row_height());
        let sort_arrow = |k: SortKey| -> &'static str {
            if sort.key == k {
                match sort.dir {
                    SortDir::Asc => " ↑",
                    SortDir::Desc => " ↓",
                }
            } else {
                ""
            }
        };

        let header = div()
            .h(scaled_px(28.0))
            .w_full()
            .px(scaled_px(10.0))
            .bg(pal.sidebar)
            .border_b_1()
            .border_color(pal.line)
            .flex()
            .items_center()
            .gap(scaled_px(8.0))
            .text_size(scaled_px(12.0))
            .font_weight(FW_MEDIUM)
            .text_color(pal.text_subtle)
            .child(
                div()
                    .id(("col-name", if side == PaneSide::Left { 0usize } else { 1 }))
                    .flex_1()
                    .min_w(scaled_px(100.0))
                    .whitespace_nowrap()
                    .cursor_pointer()
                    .hover(|s| s.text_color(pal.text))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.active_tab_mut().active_side = side;
                        this.toggle_sort_column(SortKey::Name, cx);
                    }))
                    .child(format!("名称{}", sort_arrow(SortKey::Name))),
            )
            .when(cols.show_modified, |d| {
                let start_w = cols.modified_width;
                d.child(
                    div()
                        .relative()
                        .w(scaled_px(cols.modified_width))
                        .flex_shrink_0()
                        .child(
                            div()
                                .id(("col-mod-resz", if side == PaneSide::Left { 0usize } else { 1 }))
                                .absolute()
                                .left(scaled_px(-6.0))
                                .top_0()
                                .bottom_0()
                                .w(scaled_px(8.0))
                                .cursor_col_resize()
                                .hover(|s| s.bg(pal.accent.opacity(0.35)))
                                .on_mouse_down(MouseButton::Left, cx.listener(move |this, ev: &gpui::MouseDownEvent, _, cx| {
                                    cx.stop_propagation();
                                    if ev.click_count >= 2 {
                                        this.services.settings.columns.modified_width = 146.0;
                                        let _ = this.services.settings.save();
                                    } else {
                                        this.splitter = Some(ActiveSplitter {
                                            target: SplitterTarget::ColModified,
                                            start_x: ev.position.x.into(),
                                            start_w,
                                        });
                                    }
                                    cx.notify();
                                })),
                        )
                        .child(
                            div()
                                .id(("col-mod", if side == PaneSide::Left { 0usize } else { 1 }))
                                .w_full()
                                .whitespace_nowrap()
                                .cursor_pointer()
                                .hover(|s| s.text_color(pal.text))
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.active_tab_mut().active_side = side;
                                    this.toggle_sort_column(SortKey::Modified, cx);
                                }))
                                .child(format!("修改时间{}", sort_arrow(SortKey::Modified))),
                        ),
                )
            })
            .when(cols.show_kind, |d| {
                let start_w = cols.kind_width;
                d.child(
                    div()
                        .relative()
                        .w(scaled_px(cols.kind_width))
                        .flex_shrink_0()
                        .child(
                            div()
                                .id(("col-kind-resz", if side == PaneSide::Left { 0usize } else { 1 }))
                                .absolute()
                                .left(scaled_px(-6.0))
                                .top_0()
                                .bottom_0()
                                .w(scaled_px(8.0))
                                .cursor_col_resize()
                                .hover(|s| s.bg(pal.accent.opacity(0.35)))
                                .on_mouse_down(MouseButton::Left, cx.listener(move |this, ev: &gpui::MouseDownEvent, _, cx| {
                                    cx.stop_propagation();
                                    if ev.click_count >= 2 {
                                        this.services.settings.columns.kind_width = 96.0;
                                        let _ = this.services.settings.save();
                                    } else {
                                        this.splitter = Some(ActiveSplitter {
                                            target: SplitterTarget::ColKind,
                                            start_x: ev.position.x.into(),
                                            start_w,
                                        });
                                    }
                                    cx.notify();
                                })),
                        )
                        .child(
                            div()
                                .id(("col-kind", if side == PaneSide::Left { 0usize } else { 1 }))
                                .w_full()
                                .whitespace_nowrap()
                                .cursor_pointer()
                                .hover(|s| s.text_color(pal.text))
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.active_tab_mut().active_side = side;
                                    this.toggle_sort_column(SortKey::Kind, cx);
                                }))
                                .child(format!("类型{}", sort_arrow(SortKey::Kind))),
                        ),
                )
            })
            .when(cols.show_media, |d| {
                let start_w = cols.media_width;
                d.child(
                    div()
                        .relative()
                        .w(scaled_px(cols.media_width))
                        .flex_shrink_0()
                        .child(
                            div()
                                .id(("col-med-resz", if side == PaneSide::Left { 0usize } else { 1 }))
                                .absolute()
                                .left(scaled_px(-6.0))
                                .top_0()
                                .bottom_0()
                                .w(scaled_px(8.0))
                                .cursor_col_resize()
                                .hover(|s| s.bg(pal.accent.opacity(0.35)))
                                .on_mouse_down(MouseButton::Left, cx.listener(move |this, ev: &gpui::MouseDownEvent, _, cx| {
                                    cx.stop_propagation();
                                    if ev.click_count >= 2 {
                                        this.services.settings.columns.media_width = 120.0;
                                        let _ = this.services.settings.save();
                                    } else {
                                        this.splitter = Some(ActiveSplitter {
                                            target: SplitterTarget::ColMedia,
                                            start_x: ev.position.x.into(),
                                            start_w,
                                        });
                                    }
                                    cx.notify();
                                })),
                        )
                        .child(
                            div()
                                .id(("col-med", if side == PaneSide::Left { 0usize } else { 1 }))
                                .w_full()
                                .whitespace_nowrap()
                                .cursor_pointer()
                                .hover(|s| s.text_color(pal.text))
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.active_tab_mut().active_side = side;
                                    this.toggle_sort_column(SortKey::Resolution, cx);
                                }))
                                .child(format!("媒体参数{}", sort_arrow(SortKey::Resolution))),
                        ),
                )
            })
            .when(cols.show_size, |d| {
                let start_w = cols.size_width;
                d.child(
                    div()
                        .relative()
                        .w(scaled_px(cols.size_width))
                        .flex_shrink_0()
                        .child(
                            div()
                                .id(("col-sz-resz", if side == PaneSide::Left { 0usize } else { 1 }))
                                .absolute()
                                .left(scaled_px(-6.0))
                                .top_0()
                                .bottom_0()
                                .w(scaled_px(8.0))
                                .cursor_col_resize()
                                .hover(|s| s.bg(pal.accent.opacity(0.35)))
                                .on_mouse_down(MouseButton::Left, cx.listener(move |this, ev: &gpui::MouseDownEvent, _, cx| {
                                    cx.stop_propagation();
                                    if ev.click_count >= 2 {
                                        this.services.settings.columns.size_width = 96.0;
                                        let _ = this.services.settings.save();
                                    } else {
                                        this.splitter = Some(ActiveSplitter {
                                            target: SplitterTarget::ColSize,
                                            start_x: ev.position.x.into(),
                                            start_w,
                                        });
                                    }
                                    cx.notify();
                                })),
                        )
                        .child(
                            div()
                                .id(("col-sz", if side == PaneSide::Left { 0usize } else { 1 }))
                                .w_full()
                                .flex()
                                .justify_end()
                                .whitespace_nowrap()
                                .cursor_pointer()
                                .hover(|s| s.text_color(pal.text))
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.active_tab_mut().active_side = side;
                                    this.toggle_sort_column(SortKey::Size, cx);
                                }))
                                .child(format!("大小{}", sort_arrow(SortKey::Size))),
                        ),
                )
            });

        let rows_arc = detail_rows.clone();
        let expanded_arc = Arc::new(expanded_dirs.clone());
        let loading_arc = Arc::new(expanded_loading.clone());
        let tags_arc = self.services.tags_snap.clone();
        let selection_arc = Arc::new(selection.clone());
        let compare_arc = Arc::new(compare_marks.clone());
        let thumbs_snap = self.services.thumbs.ready_snapshot();
        let pal_copy = *pal;
        let cols_copy = cols.clone();
        let rename_target = self.inline_rename_target.clone();
        let rename_field = self.inline_rename_field.clone();
        let item_count = rows_arc.len();
        let ent_handle = cx.entity().clone();

        let list_el = uniform_list(
            ("details-ul", if side == PaneSide::Left { 0usize } else { 1 }),
            item_count,
            move |range, _window, _cx| {
                range
                    .map(|idx| {
                        let (depth, e) = &rows_arc[idx];
                        let depth = *depth;
                        let selected = selection_arc.contains(&e.path);
                        let is_cursor = cursor_idx == Some(idx);
                        let is_renaming = rename_target.as_ref() == Some(&e.path);
                        let is_expanded = e.is_dir() && expanded_arc.contains(&e.path);
                        let is_exp_loading = e.is_dir() && loading_arc.contains(&e.path);
                        let row_tags = tags_arc.tags_for(&e.path).to_vec();
                        let diff = compare_arc
                            .as_ref()
                            .as_ref()
                            .and_then(|m| m.get(&e.name.to_lowercase()).copied());

                        let row_bg = if selected {
                            pal_copy.selection
                        } else if let Some(dk) = diff {
                            match dk {
                                DiffKind::LeftOnly => pal_copy.diff_left,
                                DiffKind::RightOnly => pal_copy.diff_right,
                                DiffKind::LeftNewer | DiffKind::RightNewer | DiffKind::DifferentSize => {
                                    pal_copy.diff_changed
                                }
                                DiffKind::Identical => pal_copy.surface,
                            }
                        } else {
                            pal_copy.surface
                        };

                        let media_str = match e.media {
                            Some(m) if m.width > 0 && m.height > 0 && m.duration_ms > 0 => {
                                format!("{}×{} · {}", m.width, m.height, format_duration_ms(m.duration_ms))
                            }
                            Some(m) if m.width > 0 && m.height > 0 => format!("{}×{}", m.width, m.height),
                            Some(m) if m.duration_ms > 0 => format_duration_ms(m.duration_ms),
                            _ => String::new(),
                        };

                        let size_str = if e.is_dir() {
                            e.computed_dir_size.map(format_size).unwrap_or_else(|| "—".to_owned())
                        } else {
                            format_size(e.size)
                        };

                        let e_click = e.clone();
                        let e_rclick = e.clone();
                        let e_coll_p = e.path.clone();
                        let e_exp_p = e.path.clone();
                        let e_spring_p = e.path.clone();
                        let is_dir_row = e.is_dir();
                        let thumb = thumbs_snap.get(&e.path).cloned();
                        let dragged = make_dragged_paths(
                            &e.path,
                            e.category,
                            thumb.clone(),
                            selection_arc.as_ref(),
                            false,
                        );
                        let ent_l = ent_handle.clone();
                        let ent_c = ent_handle.clone();
                        let ent_r = ent_handle.clone();
                        let ent_exp = ent_handle.clone();
                        let ent_sp = ent_handle.clone();
                        let ent_ext = ent_handle.clone();

                        div()
                            .id(("row", idx))
                            .h(row_h)
                            .w_full()
                            .px(scaled_px(10.0))
                            .bg(row_bg)
                            .border_1()
                            .border_color(if is_cursor {
                                pal_copy.selection_border
                            } else {
                                gpui::transparent_black()
                            })
                            .flex()
                            .items_center()
                            .gap(scaled_px(8.0))
                            .text_size(scaled_px(13.0))
                            .hover(|s| s.bg(pal_copy.wash))
                            .on_drag(
                                dragged,
                                move |dp, _, _, cx| build_drag_badge(dp, pal_copy, cx),
                            )
                            .when(is_dir_row, |d| {
                                d.on_drag_move::<DraggedPaths>(move |ev, _, cx| {
                                    if ev.bounds.contains(&ev.event.position)
                                        && !ev.drag(cx).paths.contains(&e_spring_p)
                                    {
                                        ent_sp.update(cx, |this, cx| {
                                            this.schedule_spring_open(
                                                SpringTarget::Dir {
                                                    side,
                                                    col_idx: None,
                                                    path: e_spring_p.clone(),
                                                },
                                                cx,
                                            );
                                        });
                                    }
                                })
                            })
                            .on_mouse_down(MouseButton::Left, move |ev, window, cx| {
                                ent_l.update(cx, |this, cx| {
                                    this.handle_entry_mouse_down(
                                        side,
                                        None,
                                        idx,
                                        &e_click,
                                        ev.click_count,
                                        ev.modifiers.shift,
                                        ev.modifiers.control,
                                        window,
                                        cx,
                                    );
                                });
                            })
                            .on_click(move |ev, _w, cx| {
                                ent_c.update(cx, |this, cx| {
                                    this.handle_entry_click_collapse(
                                        side,
                                        None,
                                        idx,
                                        &e_coll_p,
                                        ev.modifiers().shift,
                                        ev.modifiers().control,
                                        cx,
                                    );
                                });
                            })
                            .on_mouse_down(MouseButton::Right, move |ev, _w, cx| {
                                cx.stop_propagation();
                                let pos = ev.position;
                                ent_r.update(cx, |this, cx| {
                                    this.active_tab_mut().active_side = side;
                                    if !this.active_pane().selection.contains(&e_rclick.path) {
                                        this.active_pane_mut().select_single(idx);
                                    }
                                    let sel = this.active_pane().selected_entries();
                                    let dir_path = this.active_pane().location.as_path().cloned();
                                    let is_recycle_bin =
                                        matches!(this.active_pane().location, Location::RecycleBin);
                                    this.context_menu = Some(ContextMenuState {
                                        x: pos.x.into(),
                                        y: pos.y.into(),
                                        target_entries: sel,
                                        dir_path,
                                        is_recycle_bin,
                                    });
                                    cx.notify();
                                });
                            })
                            .when(is_dir_row, |d| {
                                let dest_ext = e.path.clone();
                                d.drag_over::<ExternalPaths>(move |s, _, _, _| {
                                    s.bg(pal_copy.accent_soft).border_1().border_color(pal_copy.accent)
                                })
                                .on_drop::<ExternalPaths>(move |paths: &ExternalPaths, _w, cx| {
                                    let list: Vec<PathBuf> = paths
                                        .paths()
                                        .iter()
                                        .filter(|p| *p != &dest_ext && p.parent() != Some(dest_ext.as_path()))
                                        .cloned()
                                        .collect();
                                    if !list.is_empty() {
                                        let dest_clone = dest_ext.clone();
                                        ent_ext.update(cx, |this, cx| {
                                            let op = default_drop_op(&list, &dest_clone);
                                            this.begin_transfer(op, list, dest_clone, cx);
                                        });
                                    }
                                })
                            })
                            .child(
                                div()
                                    .flex_1()
                                    .min_w(scaled_px(100.0))
                                    .pl(scaled_px(depth as f32 * 16.0))
                                    .flex()
                                    .items_center()
                                    .gap(scaled_px(6.0))
                                    .child(if is_dir_row {
                                        div()
                                            .id(("det-exp", idx))
                                            .w(scaled_px(16.0))
                                            .h(scaled_px(16.0))
                                            .flex_shrink_0()
                                            .rounded(scaled_px(3.0))
                                            .flex()
                                            .items_center()
                                            .justify_center()
                                            .text_size(scaled_px(10.0))
                                            .text_color(pal_copy.text_subtle)
                                            .cursor_pointer()
                                            .hover(|s| s.bg(pal_copy.wash_strong).text_color(pal_copy.text))
                                            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                                            .on_click(move |_, window, cx| {
                                                cx.stop_propagation();
                                                ent_exp.update(cx, |this, cx| {
                                                    this.focus_handle.focus(window, cx);
                                                    this.toggle_detail_dir_expand(side, e_exp_p.clone(), cx);
                                                });
                                            })
                                            .child(if is_exp_loading {
                                                "…"
                                            } else if is_expanded {
                                                "▾"
                                            } else {
                                                "▸"
                                            })
                                            .into_any_element()
                                    } else {
                                        div().w(scaled_px(16.0)).flex_shrink_0().into_any_element()
                                    })
                                    .child(
                                        div()
                                            .w(scaled_px(18.0))
                                            .h(scaled_px(18.0))
                                            .flex_shrink_0()
                                            .flex()
                                            .items_center()
                                            .justify_center()
                                            .overflow_hidden()
                                            .child(if let Some(ri) = thumb {
                                                img(gpui::ImageSource::Render(ri))
                                                    .size_full()
                                                    .object_fit(ObjectFit::Contain)
                                                    .into_any_element()
                                            } else {
                                                lumen_ui::entry_type_icon(
                                                    &e.name,
                                                    &e.ext,
                                                    e.category,
                                                    17.0,
                                                    &pal_copy,
                                                )
                                            }),
                                    )
                                    .child(if is_renaming {
                                        div().flex_1().min_w_0().child(rename_field.clone()).into_any_element()
                                    } else {
                                        div()
                                            .min_w_0()
                                            .flex_1()
                                            .flex()
                                            .items_center()
                                            .gap(scaled_px(6.0))
                                            .child(
                                                div()
                                                    .min_w_0()
                                                    .truncate()
                                                    .text_color(if e.is_hidden() {
                                                        pal_copy.text_muted
                                                    } else {
                                                        pal_copy.text
                                                    })
                                                    .child(e.name.to_string()),
                                            )
                                            .when_some(render_tag_dots(&row_tags, 7.0), |d, dots| d.child(dots))
                                            .into_any_element()
                                    }),
                            )
                            .when_some(diff.filter(|&d| d != DiffKind::Identical), |b, dk| {
                                b.child(
                                    div()
                                        .px(scaled_px(6.0))
                                        .py(scaled_px(1.0))
                                        .rounded(scaled_px(4.0))
                                        .bg(pal_copy.wash)
                                        .text_size(scaled_px(10.0))
                                        .text_color(pal_copy.text_muted)
                                        .whitespace_nowrap()
                                        .child(dk.label_zh()),
                                )
                            })
                            .when(cols_copy.show_modified, |b| {
                                b.child(
                                    div()
                                        .w(scaled_px(cols_copy.modified_width))
                                        .flex_shrink_0()
                                        .truncate()
                                        .font_features(ui_font_features())
                                        .text_size(scaled_px(12.0))
                                        .text_color(pal_copy.text_muted)
                                        .child(format_timestamp_ms(e.modified_ms)),
                                )
                            })
                            .when(cols_copy.show_kind, |b| {
                                b.child(
                                    div()
                                        .w(scaled_px(cols_copy.kind_width))
                                        .flex_shrink_0()
                                        .truncate()
                                        .text_size(scaled_px(12.0))
                                        .text_color(pal_copy.text_subtle)
                                        .child(e.category.label_zh()),
                                )
                            })
                            .when(cols_copy.show_media, |b| {
                                b.child(
                                    div()
                                        .w(scaled_px(cols_copy.media_width))
                                        .flex_shrink_0()
                                        .truncate()
                                        .font_features(ui_font_features())
                                        .text_size(scaled_px(12.0))
                                        .text_color(pal_copy.text_muted)
                                        .child(media_str),
                                )
                            })
                            .when(cols_copy.show_size, |b| {
                                b.child(
                                    div()
                                        .w(scaled_px(cols_copy.size_width))
                                        .flex_shrink_0()
                                        .flex()
                                        .justify_end()
                                        .font_features(ui_font_features())
                                        .text_size(scaled_px(12.0))
                                        .text_color(pal_copy.text_muted)
                                        .child(size_str),
                                )
                            })
                            .into_any_element()
                    })
                    .collect()
            },
        )
        .track_scroll(&scroll)
        .size_full();

        div()
            .size_full()
            .flex()
            .flex_col()
            .child(header)
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .w_full()
                    .on_mouse_down(MouseButton::Left, cx.listener(move |this, ev: &gpui::MouseDownEvent, window, cx| {
                        this.begin_marquee(
                            side,
                            ViewMode::Details,
                            None,
                            pane_content_w,
                            ev.position,
                            ev.modifiers.shift,
                            ev.modifiers.control,
                            window,
                            cx,
                        );
                    }))
                    .on_mouse_down(MouseButton::Right, cx.listener(move |this, ev: &gpui::MouseDownEvent, _, cx| {
                        this.active_tab_mut().active_side = side;
                        let dir_path = this.active_pane().location.as_path().cloned();
                        let is_recycle_bin = matches!(this.active_pane().location, Location::RecycleBin);
                        this.context_menu = Some(ContextMenuState {
                            x: ev.position.x.into(),
                            y: ev.position.y.into(),
                            target_entries: Vec::new(),
                            dir_path,
                            is_recycle_bin,
                        });
                        cx.notify();
                    }))
                    .child(list_el),
            )
            .into_any_element()
    }

    #[allow(clippy::too_many_arguments)]
    fn render_grid_view(
        &self,
        side: PaneSide,
        cols_per_row: usize,
        entries: &Arc<Vec<Entry>>,
        selection: &HashSet<PathBuf>,
        tile_sz: f32,
        scroll: gpui::UniformListScrollHandle,
        pal: &ThemePalette,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let cols_per_row = cols_per_row.max(1);
        let row_count = entries.len().div_ceil(cols_per_row);
        let entries_arc = entries.clone();
        let selection_arc = Arc::new(selection.clone());
        let thumbs_snap = self.services.thumbs.ready_snapshot();
        let tags_snap = self.services.tags_snap.clone();
        let pal_copy = *pal;
        let ent_handle = cx.entity().clone();
        let sid = if side == PaneSide::Left { 0usize } else { 1 };
        let thumb_h = (tile_sz - 16.0) * 0.78;
        let tile_h = thumb_h + 42.0;

        let grid_ul = uniform_list(
            ("grid-ul", sid),
            row_count,
            move |range, _window, _cx| {
                range
                    .map(|row_idx| {
                        let start_idx = row_idx * cols_per_row;
                        let end_idx = (start_idx + cols_per_row).min(entries_arc.len());
                        div()
                            .id(("grid-row", row_idx))
                            .w_full()
                            .px(scaled_px(12.0))
                            .py(scaled_px(5.0))
                            .flex()
                            .items_start()
                            .gap(scaled_px(10.0))
                            .children((start_idx..end_idx).map(|idx| {
                                let e = &entries_arc[idx];
                                let selected = selection_arc.contains(&e.path);
                                let thumb = thumbs_snap.get(&e.path).cloned();
                                let tile_tags = tags_snap.tags_for(&e.path).to_vec();
                                let e_click = e.clone();
                                let e_rclick = e.clone();
                                let e_coll_p = e.path.clone();
                                let e_spring_p = e.path.clone();
                                let e_drop_dir = e.path.clone();
                                let e_ext_dir = e.path.clone();
                                let is_dir_tile = e.is_dir();
                                let dragged = make_dragged_paths(
                                    &e.path,
                                    e.category,
                                    thumb.clone(),
                                    selection_arc.as_ref(),
                                    false,
                                );
                                let pal_drag = pal_copy;
                                let drag_accent = pal_copy.accent;
                                let drag_wash = pal_copy.accent_soft;
                                let hover = pal_copy.wash;
                                let ent_sp = ent_handle.clone();
                                let ent_dp = ent_handle.clone();
                                let ent_ep = ent_handle.clone();
                                let ent_l = ent_handle.clone();
                                let ent_c = ent_handle.clone();
                                let ent_r = ent_handle.clone();

                                div()
                                    .id(("gtile", idx))
                                    .relative()
                                    .w(scaled_px(tile_sz))
                                    .h(scaled_px(tile_h))
                                    .flex_shrink_0()
                                    .p(scaled_px(8.0))
                                    .rounded(scaled_px(8.0))
                                    .bg(if selected {
                                        pal_copy.selection
                                    } else {
                                        pal_copy.surface
                                    })
                                    .border_1()
                                    .border_color(if selected {
                                        pal_copy.selection_border
                                    } else {
                                        gpui::transparent_black()
                                    })
                                    .flex()
                                    .flex_col()
                                    .items_center()
                                    .gap(scaled_px(6.0))
                                    .cursor_pointer()
                                    .hover(move |s| s.bg(hover))
                                    .on_drag(
                                        dragged,
                                        move |dp, _, _, cx| build_drag_badge(dp, pal_drag, cx),
                                    )
                                    .when(is_dir_tile, |d| {
                                        d.drag_over::<DraggedPaths>(move |s, _, _, _| {
                                            s.bg(drag_wash).border_1().border_color(drag_accent)
                                        })
                                        .drag_over::<ExternalPaths>(move |s, _, _, _| {
                                            s.bg(drag_wash).border_1().border_color(drag_accent)
                                        })
                                        .on_drag_move::<DraggedPaths>(move |ev, _, cx| {
                                            if ev.bounds.contains(&ev.event.position)
                                                && !ev.drag(cx).paths.contains(&e_spring_p)
                                            {
                                                ent_sp.update(cx, |this, cx| {
                                                    this.schedule_spring_open(
                                                        SpringTarget::Dir {
                                                            side,
                                                            col_idx: None,
                                                            path: e_spring_p.clone(),
                                                        },
                                                        cx,
                                                    );
                                                });
                                            }
                                        })
                                        .on_drop::<DraggedPaths>(move |dp, _, cx| {
                                            if !dp.paths.contains(&e_drop_dir) {
                                                let op = default_drop_op(&dp.paths, &e_drop_dir);
                                                let from_shelf = dp.from_shelf;
                                                let paths = dp.paths.clone();
                                                let dest = e_drop_dir.clone();
                                                ent_dp.update(cx, |this, cx| {
                                                    if from_shelf && op == TransferOp::Move {
                                                        this.services
                                                            .shelf
                                                            .retain(|s| !paths.contains(s));
                                                    }
                                                    this.begin_transfer(op, paths, dest, cx);
                                                });
                                            }
                                        })
                                        .on_drop::<ExternalPaths>(move |paths, _, cx| {
                                            let list: Vec<PathBuf> = paths
                                                .paths()
                                                .iter()
                                                .filter(|p| {
                                                    *p != &e_ext_dir
                                                        && p.parent() != Some(e_ext_dir.as_path())
                                                })
                                                .cloned()
                                                .collect();
                                            if !list.is_empty() {
                                                let op = default_drop_op(&list, &e_ext_dir);
                                                let dest = e_ext_dir.clone();
                                                ent_ep.update(cx, |this, cx| {
                                                    this.begin_transfer(op, list, dest, cx);
                                                });
                                            }
                                        })
                                    })
                                    .on_mouse_down(MouseButton::Left, move |ev, window, cx| {
                                        ent_l.update(cx, |this, cx| {
                                            this.handle_entry_mouse_down(
                                                side,
                                                None,
                                                idx,
                                                &e_click,
                                                ev.click_count,
                                                ev.modifiers.shift,
                                                ev.modifiers.control,
                                                window,
                                                cx,
                                            );
                                        });
                                    })
                                    .on_click(move |ev, _w, cx| {
                                        ent_c.update(cx, |this, cx| {
                                            this.handle_entry_click_collapse(
                                                side,
                                                None,
                                                idx,
                                                &e_coll_p,
                                                ev.modifiers().shift,
                                                ev.modifiers().control,
                                                cx,
                                            );
                                        });
                                    })
                                    .on_mouse_down(MouseButton::Right, move |ev, _, cx| {
                                        cx.stop_propagation();
                                        let pos = ev.position;
                                        let rpath = e_rclick.path.clone();
                                        ent_r.update(cx, |this, cx| {
                                            this.active_tab_mut().active_side = side;
                                            if !this.active_pane().selection.contains(&rpath) {
                                                this.active_pane_mut().select_single(idx);
                                            }
                                            let sel = this.active_pane().selected_entries();
                                            let dir_path =
                                                this.active_pane().location.as_path().cloned();
                                            let is_recycle_bin = matches!(
                                                this.active_pane().location,
                                                Location::RecycleBin
                                            );
                                            this.context_menu = Some(ContextMenuState {
                                                x: pos.x.into(),
                                                y: pos.y.into(),
                                                target_entries: sel,
                                                dir_path,
                                                is_recycle_bin,
                                            });
                                            cx.notify();
                                        });
                                    })
                                    .child(
                                        div()
                                            .w(scaled_px(tile_sz - 16.0))
                                            .h(scaled_px(thumb_h))
                                            .rounded(scaled_px(6.0))
                                            .overflow_hidden()
                                            .flex()
                                            .items_center()
                                            .justify_center()
                                            .child(if let Some(ri) = thumb {
                                                img(gpui::ImageSource::Render(ri))
                                                    .size_full()
                                                    .object_fit(ObjectFit::Contain)
                                                    .into_any_element()
                                            } else {
                                                lumen_ui::entry_type_icon(
                                                    &e.name,
                                                    &e.ext,
                                                    e.category,
                                                    44.0,
                                                    &pal_copy,
                                                )
                                            }),
                                    )
                                    .child(
                                        div()
                                            .w_full()
                                            .flex()
                                            .items_center()
                                            .justify_center()
                                            .gap(scaled_px(4.0))
                                            .when_some(render_tag_dots(&tile_tags, 6.0), |d, dots| {
                                                d.child(dots)
                                            })
                                            .child(
                                                div()
                                                    .min_w_0()
                                                    .text_size(scaled_px(12.0))
                                                    .text_color(pal_copy.text)
                                                    .truncate()
                                                    .child(e.name.to_string()),
                                            ),
                                    )
                            }))
                            .into_any_element()
                    })
                    .collect()
            },
        )
        .size_full()
        .track_scroll(&scroll);

        div()
            .id(("grid-scroll", sid))
            .size_full()
            .on_mouse_down(MouseButton::Left, cx.listener(move |this, ev: &gpui::MouseDownEvent, window, cx| {
                this.begin_marquee(
                    side,
                    ViewMode::Grid,
                    None,
                    0.0,
                    ev.position,
                    ev.modifiers.shift,
                    ev.modifiers.control,
                    window,
                    cx,
                );
            }))
            .on_mouse_down(MouseButton::Right, cx.listener(move |this, ev: &gpui::MouseDownEvent, _, cx| {
                this.active_tab_mut().active_side = side;
                let dir_path = this.active_pane().location.as_path().cloned();
                let is_recycle_bin = matches!(this.active_pane().location, Location::RecycleBin);
                this.context_menu = Some(ContextMenuState {
                    x: ev.position.x.into(),
                    y: ev.position.y.into(),
                    target_entries: Vec::new(),
                    dir_path,
                    is_recycle_bin,
                });
                cx.notify();
            }))
            .on_drop::<ExternalPaths>(cx.listener(move |this, paths: &ExternalPaths, _, cx| {
                this.active_tab_mut().active_side = side;
                let Some(dest) = this.active_pane().location.as_path().cloned() else {
                    return;
                };
                let list: Vec<PathBuf> = paths
                    .paths()
                    .iter()
                    .filter(|p| p.parent() != Some(dest.as_path()))
                    .cloned()
                    .collect();
                if !list.is_empty() {
                    let op = default_drop_op(&list, &dest);
                    this.begin_transfer(op, list, dest, cx);
                }
            }))
            .on_scroll(cx.listener(move |this, ev: &gpui::ScrollEvent, _, cx| {
                if ev.modifiers.control {
                    let dy: f32 = ev.delta.pixel_delta(px(24.0)).y.into();
                    if dy.abs() > 0.1 {
                        this.active_tab_mut().active_side = side;
                        let step = if dy > 0.0 { 12.0 } else { -12.0 };
                        let pane = this.active_pane_mut();
                        pane.grid_size = (pane.grid_size + step).clamp(96.0, 220.0);
                        cx.notify();
                    }
                }
            }))
            .child(grid_ul)
            .into_any_element()
    }

    #[allow(clippy::too_many_arguments)]
    fn render_gallery_view(
        &self,
        side: PaneSide,
        entries: &[Entry],
        selection: &HashSet<PathBuf>,
        cursor_idx: Option<usize>,
        strip_scroll: gpui::ScrollHandle,
        pal: &ThemePalette,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let active_idx = cursor_idx
            .filter(|&i| i < entries.len())
            .or_else(|| entries.iter().position(|e| selection.contains(&e.path)))
            .unwrap_or(0);
        let focus_entry = entries.get(active_idx).cloned();
        let (pdf_prev, pdf_next, open_ext) = self.preview_callbacks(cx);
        let hover = pal.wash;
        let can_prev = active_idx > 0;
        let can_next = active_idx + 1 < entries.len();
        let focus_tags = focus_entry
            .as_ref()
            .map(|e| self.services.tags_snap.tags_for(&e.path).to_vec())
            .unwrap_or_default();

        let hero_header = focus_entry.as_ref().map(|e| {
            let is_shortcut = matches!(e.ext.to_ascii_lowercase().as_str(), "lnk" | "url");
            let mut meta_parts = Vec::new();
            meta_parts.push(if is_shortcut {
                "快捷方式".to_owned()
            } else {
                e.category.label_zh().to_owned()
            });
            if let Some(m) = e.media {
                if m.width > 0 && m.height > 0 {
                    meta_parts.push(format!("{}×{}", m.width, m.height));
                }
                if m.duration_ms > 0 && m.duration_ms < 365 * 86_400_000 {
                    meta_parts.push(format_duration_ms(m.duration_ms));
                }
            }
            if !e.is_dir() && !is_shortcut {
                meta_parts.push(format_size(e.size));
            }
            meta_parts.push(format_timestamp_ms(e.modified_ms));

            div()
                .h(scaled_px(36.0))
                .px(scaled_px(16.0))
                .border_b_1()
                .border_color(pal.line)
                .flex()
                .items_center()
                .justify_between()
                .gap(scaled_px(12.0))
                .child(
                    div()
                        .min_w_0()
                        .flex_1()
                        .flex()
                        .items_center()
                        .gap(scaled_px(8.0))
                        .child(lumen_ui::entry_type_icon(
                            &e.name,
                            &e.ext,
                            e.category,
                            17.0,
                            pal,
                        ))
                        .child(
                            div()
                                .min_w_0()
                                .truncate()
                                .whitespace_nowrap()
                                .text_size(scaled_px(14.0))
                                .font_weight(FW_SEMIBOLD)
                                .text_color(pal.text)
                                .child(e.name.to_string()),
                        )
                        .when_some(render_tag_dots(&focus_tags, 8.0), |d, dots| d.child(dots)),
                )
                .child(
                    div()
                        .flex_shrink_0()
                        .flex()
                        .items_center()
                        .gap(scaled_px(10.0))
                        .child(
                            div()
                                .whitespace_nowrap()
                                .text_size(scaled_px(12.0))
                                .text_color(pal.text_muted)
                                .child(meta_parts.join(" · ")),
                        )
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap(scaled_px(4.0))
                                .child(
                                    icon_svg_btn("gal-prev", UiIcon::ChevronLeft, 14.0, false, !can_prev, pal)
                                        .when(can_prev, |b| {
                                            b.on_click(cx.listener(move |this, _, _, cx| {
                                                this.active_tab_mut().active_side = side;
                                                this.move_list_cursor(-1, false, cx);
                                            }))
                                        }),
                                )
                                .child(
                                    div()
                                        .font_features(ui_font_features())
                                        .whitespace_nowrap()
                                        .text_size(scaled_px(11.0))
                                        .text_color(pal.text_subtle)
                                        .child(format!("{}/{}", active_idx + 1, entries.len())),
                                )
                                .child(
                                    icon_svg_btn("gal-next", UiIcon::ChevronRight, 14.0, false, !can_next, pal)
                                        .when(can_next, |b| {
                                            b.on_click(cx.listener(move |this, _, _, cx| {
                                                this.active_tab_mut().active_side = side;
                                                this.move_list_cursor(1, false, cx);
                                            }))
                                        }),
                                ),
                        )
                        .child({
                            let p_ext = e.path.clone();
                            icon_btn("gal-open-ext", "默认打开", false, false, pal).on_click(
                                cx.listener(move |this, _, _, cx| {
                                    this.open_external_path(&p_ext, cx);
                                }),
                            )
                        }),
                )
                .into_any_element()
        });

        let hero_matches = self.preview.target.as_ref().map(|t| &t.path)
            == focus_entry.as_ref().map(|e| &e.path)
            && focus_entry.is_some();
        let hero_loading_with_thumb = hero_matches
            && matches!(self.preview.content, PreviewContent::Loading(_))
            && focus_entry
                .as_ref()
                .and_then(|e| self.services.thumbs.get(&e.path))
                .and_then(|o| o.as_ref())
                .is_some();
        let scale_f = (self.services.settings.scale_pct as f32 / 100.0).max(0.5);
        let status_reserve = if self.services.settings.show_status_bar { 26.0 } else { 0.0 };
        let gal_h = ((self.last_vp_h / scale_f) - 246.0 - status_reserve).clamp(320.0, 960.0);
        let gal_fits_viewport = !hero_matches
            || hero_loading_with_thumb
            || matches!(
                self.preview.content,
                PreviewContent::Image { .. }
                    | PreviewContent::MediaThumb { .. }
                    | PreviewContent::Pdf { .. }
                    | PreviewContent::Presentation { .. }
                    | PreviewContent::Folder { .. }
                    | PreviewContent::BinaryOrFallback { .. }
            );
        let gal_hooks = self.preview_hooks("gal-img-box", cx);
        let gal_media = self.preview_media_hooks(cx);
        let gal_extra = self.preview_extra_hooks(cx);
        let preview_stage = if hero_matches && !hero_loading_with_thumb {
            render_preview_body(
                &self.preview,
                pal,
                true,
                Some(gal_h),
                Some(&gal_hooks),
                Some(&gal_media),
                Some(&gal_extra),
                Some(pdf_prev),
                Some(pdf_next),
                Some(open_ext),
            )
        } else if let Some(ref e) = focus_entry {
            let thumb = self.services.thumbs.get(&e.path).and_then(|o| o.clone());
            div()
                .size_full()
                .flex()
                .flex_col()
                .items_center()
                .justify_center()
                .child(if let Some(ri) = thumb {
                    img(gpui::ImageSource::Render(ri))
                        .size_full()
                        .object_fit(ObjectFit::Contain)
                        .rounded(scaled_px(8.0))
                        .into_any_element()
                } else {
                    div()
                        .w(scaled_px(96.0))
                        .h(scaled_px(96.0))
                        .rounded(scaled_px(16.0))
                        .bg(pal.input_bg)
                        .flex()
                        .items_center()
                        .justify_center()
                        .child(lumen_ui::entry_type_icon(
                            &e.name,
                            &e.ext,
                            e.category,
                            56.0,
                            pal,
                        ))
                        .into_any_element()
                })
                .into_any_element()
        } else {
            div().into_any_element()
        };

        div()
            .id(("gallery-root", if side == PaneSide::Left { 0usize } else { 1 }))
            .size_full()
            .flex()
            .flex_col()
            .when_some(hero_header, |d, h| d.child(h))
            .child(
                div()
                    .id("gallery-hero-scroll")
                    .flex_1()
                    .min_h_0()
                    .w_full()
                    .when_else(gal_fits_viewport, |d| d.overflow_hidden(), |d| d.overflow_y_scroll())
                    .p(scaled_px(8.0))
                    .flex()
                    .flex_col()
                    .child(if gal_fits_viewport {
                        div()
                            .size_full()
                            .flex()
                            .flex_col()
                            .items_center()
                            .justify_center()
                            .child(preview_stage)
                            .into_any_element()
                    } else {
                        div().w_full().child(preview_stage).into_any_element()
                    }),
            )
            .child(
                div()
                    .id(("gallery-strip", if side == PaneSide::Left { 0usize } else { 1 }))
                    .h(scaled_px(88.0))
                    .w_full()
                    .flex_shrink_0()
                    .bg(pal.sidebar)
                    .border_t_1()
                    .border_color(pal.line)
                    .overflow_x_scroll()
                    .track_scroll(&strip_scroll)
                    .on_mouse_down(MouseButton::Left, cx.listener(move |this, ev: &gpui::MouseDownEvent, window, cx| {
                        this.begin_marquee(
                            side,
                            ViewMode::Gallery,
                            None,
                            0.0,
                            ev.position,
                            ev.modifiers.shift,
                            ev.modifiers.control,
                            window,
                            cx,
                        );
                    }))
                    .px(scaled_px(10.0))
                    .py(scaled_px(6.0))
                    .flex()
                    .items_center()
                    .gap(scaled_px(6.0))
                    .children(
                        entries
                            .iter()
                            .enumerate()
                            .skip(gallery_strip_start(entries.len(), active_idx))
                            .take(80)
                            .map(|(idx, e)| {
                        let is_active = idx == active_idx;
                        let selected = selection.contains(&e.path) || is_active;
                        let thumb = self.services.thumbs.get(&e.path).and_then(|o| o.clone());
                        let item_tags = self.services.tags_snap.tags_for(&e.path).to_vec();
                        let e_click = e.clone();
                        let e_rclick = e.clone();
                        let e_coll_p = e.path.clone();
                        let dragged = make_dragged_paths(&e.path, e.category, thumb.clone(), selection, false);
                        let pal_drag = *pal;

                        div()
                            .id(("gal-tile", idx))
                            .relative()
                            .w(scaled_px(74.0))
                            .h(scaled_px(74.0))
                            .flex_shrink_0()
                            .p(scaled_px(4.0))
                            .rounded(scaled_px(6.0))
                            .bg(if selected { pal.selection } else { pal.surface })
                            .border_1()
                            .border_color(if is_active {
                                pal.accent
                            } else if selected {
                                pal.selection_border
                            } else {
                                pal.line
                            })
                            .flex()
                            .flex_col()
                            .items_center()
                            .justify_between()
                            .gap(scaled_px(4.0))
                            .cursor_pointer()
                            .hover(move |s| s.bg(hover))
                            .on_drag(
                                dragged,
                                move |dp, _, _, cx| build_drag_badge(dp, pal_drag, cx),
                            )
                            .on_mouse_down(MouseButton::Left, cx.listener(move |this, ev: &gpui::MouseDownEvent, window, cx| {
                                this.handle_entry_mouse_down(
                                    side,
                                    None,
                                    idx,
                                    &e_click,
                                    ev.click_count,
                                    ev.modifiers.shift,
                                    ev.modifiers.control,
                                    window,
                                    cx,
                                );
                            }))
                            .on_click(cx.listener(move |this, ev: &gpui::ClickEvent, _w, cx| {
                                this.handle_entry_click_collapse(
                                    side,
                                    None,
                                    idx,
                                    &e_coll_p,
                                    ev.modifiers().shift,
                                    ev.modifiers().control,
                                    cx,
                                );
                            }))
                            .on_mouse_down(MouseButton::Right, cx.listener(move |this, ev: &gpui::MouseDownEvent, _, cx| {
                                cx.stop_propagation();
                                this.active_tab_mut().active_side = side;
                                if !this.active_pane().selection.contains(&e_rclick.path) {
                                    this.active_pane_mut().select_single(idx);
                                }
                                let sel = this.active_pane().selected_entries();
                                let dir_path = this.active_pane().location.as_path().cloned();
                                let is_recycle_bin = matches!(this.active_pane().location, Location::RecycleBin);
                                this.context_menu = Some(ContextMenuState {
                                    x: ev.position.x.into(),
                                    y: ev.position.y.into(),
                                    target_entries: sel,
                                    dir_path,
                                    is_recycle_bin,
                                });
                                cx.notify();
                            }))
                            .child(
                                div()
                                    .w(scaled_px(66.0))
                                    .h(scaled_px(50.0))
                                    .rounded(scaled_px(5.0))
                                    .overflow_hidden()
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .child(if let Some(ri) = thumb {
                                        img(gpui::ImageSource::Render(ri))
                                            .size_full()
                                            .object_fit(ObjectFit::Contain)
                                            .into_any_element()
                                    } else {
                                        lumen_ui::entry_type_icon(
                                            &e.name,
                                            &e.ext,
                                            e.category,
                                            30.0,
                                            pal,
                                        )
                                    }),
                            )
                            .child(
                                div()
                                    .w_full()
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .gap(scaled_px(3.0))
                                    .when_some(render_tag_dots(&item_tags, 5.0), |d, dots| d.child(dots))
                                    .child(
                                        div()
                                            .min_w_0()
                                            .text_size(scaled_px(10.0))
                                            .text_color(if is_active { pal.accent } else { pal.text_muted })
                                            .truncate()
                                            .child(e.name.to_string()),
                                    ),
                            )
                    })),
            )
            .into_any_element()
    }

    fn render_columns_view(
        &self,
        side: PaneSide,
        pal: &ThemePalette,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let pane = match side {
            PaneSide::Right => self.active_tab_ref().right.as_ref().unwrap(),
            PaneSide::Left => &self.active_tab_ref().left,
        };
        let active_col = pane.active_col;
        let columns_h_scroll = pane.columns_h_scroll.clone();
        let selection = pane.selection.clone();
        let sid = if side == PaneSide::Left { 0usize } else { 1 };
        let thumbs_snap = self.services.thumbs.ready_snapshot();

        let col_elements: Vec<AnyElement> = pane
            .columns
            .iter()
            .enumerate()
            .map(|(col_idx, col)| {
                let is_active_col = col_idx == active_col;
                let entries_arc = col.entries.clone();
                let item_count = entries_arc.len();
                let selected_path = col.selected_path.clone();
                let selection_arc = Arc::new(selection.clone());
                let tags_col = self.services.tags_snap.clone();
                let thumbs_col = thumbs_snap.clone();
                let pal_copy = *pal;
                let ent_handle = cx.entity().clone();
                let col_dir_rclick = col.dir.clone();

                let body_el = if col.loading && item_count == 0 {
                    div()
                        .flex_1()
                        .flex()
                        .items_center()
                        .justify_center()
                        .text_size(scaled_px(12.0))
                        .text_color(pal.text_subtle)
                        .child("加载中…")
                        .into_any_element()
                } else if let Some(ref err) = col.error {
                    let is_perm = err.contains("权限不足");
                    let grant_dir = col.dir.clone();
                    let retry_dir = col.dir.clone();
                    let active_tab_id = self.active_tab_ref().id;
                    div()
                        .flex_1()
                        .p(scaled_px(16.0))
                        .flex()
                        .flex_col()
                        .items_center()
                        .justify_center()
                        .gap(scaled_px(10.0))
                        .child(
                            div()
                                .text_center()
                                .text_size(scaled_px(12.5))
                                .text_color(if is_perm { pal.danger } else { pal.text_muted })
                                .child(err.clone()),
                        )
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap(scaled_px(6.0))
                                .when(is_perm, |d| {
                                    d.child(
                                        action_button(("col-grant", sid * 100 + col_idx), "获取权限", ButtonTone::Primary, false, pal)
                                            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                                            .on_click(cx.listener(move |this, _, window, cx| {
                                                cx.stop_propagation();
                                                this.focus_handle.focus(window, cx);
                                                this.active_tab_mut().active_side = side;
                                                this.request_folder_permission(side, Some(col_idx), grant_dir.clone(), cx);
                                            })),
                                    )
                                })
                                .child(
                                    action_button(("col-retry", sid * 100 + col_idx), "重试", ButtonTone::Secondary, false, pal)
                                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                                        .on_click(cx.listener(move |this, _, window, cx| {
                                            cx.stop_propagation();
                                            this.focus_handle.focus(window, cx);
                                            let _ = &retry_dir;
                                            this.reload_column_at(active_tab_id, side, col_idx, cx);
                                        })),
                                ),
                        )
                        .into_any_element()
                } else if item_count == 0 {
                    div()
                        .flex_1()
                        .flex()
                        .items_center()
                        .justify_center()
                        .text_size(scaled_px(12.0))
                        .text_color(pal.text_subtle)
                        .child("空文件夹")
                        .into_any_element()
                } else {
                    uniform_list(
                        ("col-ul", sid * 100 + col_idx),
                        item_count,
                        move |range, _window, _cx| {
                            range
                                .map(|idx| {
                                    let e = &entries_arc[idx];
                                    let is_path_sel = selected_path.as_ref() == Some(&e.path)
                                        || selection_arc.contains(&e.path);
                                    let row_bg = if is_path_sel && is_active_col {
                                        pal_copy.selection
                                    } else if is_path_sel {
                                        pal_copy.wash_strong
                                    } else {
                                        pal_copy.surface
                                    };
                                    let e_click = e.clone();
                                    let e_coll_p = e.path.clone();
                                    let e_rclick = e.clone();
                                    let e_spring_p = e.path.clone();
                                    let is_dir_row = e.is_dir();
                                    let row_tags = tags_col.tags_for(&e.path).to_vec();
                                    let thumb = thumbs_col.get(&e.path).cloned();
                                    let dragged = make_dragged_paths(
                                        &e.path,
                                        e.category,
                                        thumb.clone(),
                                        selection_arc.as_ref(),
                                        false,
                                    );
                                    let ent_l = ent_handle.clone();
                                    let ent_c = ent_handle.clone();
                                    let ent_r = ent_handle.clone();
                                    let ent_sp = ent_handle.clone();

                                    div()
                                        .id(("col-row", col_idx * 100_000 + idx))
                                        .h(scaled_px(28.0))
                                        .w_full()
                                        .px(scaled_px(8.0))
                                        .rounded(scaled_px(5.0))
                                        .bg(row_bg)
                                        .flex()
                                        .items_center()
                                        .justify_between()
                                        .gap(scaled_px(6.0))
                                        .cursor_pointer()
                                        .hover(|s| s.bg(pal_copy.wash))
                                        .on_drag(
                                            dragged,
                                            move |dp, _, _, cx| build_drag_badge(dp, pal_copy, cx),
                                        )
                                        .when(is_dir_row, |d| {
                                            d.on_drag_move::<DraggedPaths>(move |ev, _, cx| {
                                                if ev.bounds.contains(&ev.event.position)
                                                    && !ev.drag(cx).paths.contains(&e_spring_p)
                                                {
                                                    ent_sp.update(cx, |this, cx| {
                                                        this.schedule_spring_open(
                                                            SpringTarget::Dir {
                                                                side,
                                                                col_idx: Some(col_idx),
                                                                path: e_spring_p.clone(),
                                                            },
                                                            cx,
                                                        );
                                                    });
                                                }
                                            })
                                        })
                                        .on_mouse_down(MouseButton::Left, move |ev, window, cx| {
                                            ent_l.update(cx, |this, cx| {
                                                this.handle_entry_mouse_down(
                                                    side,
                                                    Some(col_idx),
                                                    idx,
                                                    &e_click,
                                                    ev.click_count,
                                                    ev.modifiers.shift,
                                                    ev.modifiers.control,
                                                    window,
                                                    cx,
                                                );
                                            });
                                        })
                                        .on_click(move |ev, _w, cx| {
                                            ent_c.update(cx, |this, cx| {
                                                this.handle_entry_click_collapse(
                                                    side,
                                                    Some(col_idx),
                                                    idx,
                                                    &e_coll_p,
                                                    ev.modifiers().shift,
                                                    ev.modifiers().control,
                                                    cx,
                                                );
                                            });
                                        })
                                        .on_mouse_down(MouseButton::Right, move |ev, _w, cx| {
                                            cx.stop_propagation();
                                            let pos = ev.position;
                                            ent_r.update(cx, |this, cx| {
                                                this.item_mouse_down_consumed = true;
                                                if !this.active_pane().selection.contains(&e_rclick.path) {
                                                    this.select_column_entry(side, col_idx, idx, cx);
                                                }
                                                let dir_path = Some(e_rclick.path.parent().map(PathBuf::from).unwrap_or_default());
                                                let sel = this.active_pane().selected_entries();
                                                this.context_menu = Some(ContextMenuState {
                                                    x: pos.x.into(),
                                                    y: pos.y.into(),
                                                    target_entries: if sel.is_empty() { vec![e_rclick.clone()] } else { sel },
                                                    dir_path,
                                                    is_recycle_bin: false,
                                                });
                                                cx.notify();
                                            });
                                        })
                                        .child(
                                            div()
                                                .min_w_0()
                                                .flex_1()
                                                .flex()
                                                .items_center()
                                                .gap(scaled_px(6.0))
                                                .child(
                                                    div()
                                                        .w(scaled_px(18.0))
                                                        .h(scaled_px(18.0))
                                                        .flex_shrink_0()
                                                        .flex()
                                                        .items_center()
                                                        .justify_center()
                                                        .overflow_hidden()
                                                        .child(if let Some(ri) = thumb {
                                                            img(gpui::ImageSource::Render(ri))
                                                                .size_full()
                                                                .object_fit(ObjectFit::Contain)
                                                                .into_any_element()
                                                        } else {
                                                            lumen_ui::entry_type_icon(
                                                                &e.name,
                                                                &e.ext,
                                                                e.category,
                                                                16.0,
                                                                &pal_copy,
                                                            )
                                                        }),
                                                )
                                                .child(
                                                    div()
                                                        .min_w_0()
                                                        .flex_1()
                                                        .flex()
                                                        .items_center()
                                                        .gap(scaled_px(5.0))
                                                        .child(
                                                            div()
                                                                .min_w_0()
                                                                .truncate()
                                                                .text_size(scaled_px(13.0))
                                                                .font_weight(if is_path_sel { FW_SEMIBOLD } else { FW_MEDIUM })
                                                                .text_color(if is_path_sel && is_active_col {
                                                                    pal_copy.accent
                                                                } else {
                                                                    pal_copy.text
                                                                })
                                                                .child(e.name.to_string()),
                                                        )
                                                        .when_some(render_tag_dots(&row_tags, 6.0), |d, dots| d.child(dots)),
                                                ),
                                        )
                                        .when(e.is_dir(), |d| {
                                            d.child(
                                                div()
                                                    .flex_shrink_0()
                                                    .text_size(scaled_px(12.0))
                                                    .text_color(if is_path_sel { pal_copy.accent } else { pal_copy.text_subtle })
                                                    .child("›"),
                                            )
                                        })
                                })
                                .collect()
                        },
                    )
                    .track_scroll(&col.scroll)
                    .size_full()
                    .into_any_element()
                };

                div()
                    .id(("miller-col", sid * 100 + col_idx))
                    .w(scaled_px(232.0))
                    .h_full()
                    .flex_shrink_0()
                    .bg(pal.surface)
                    .border_r_1()
                    .border_color(if is_active_col { pal.line_strong } else { pal.line })
                    .flex()
                    .flex_col()
                    .child(
                        div()
                            .flex_1()
                            .min_h_0()
                            .p(scaled_px(4.0))
                            .on_mouse_down(MouseButton::Left, cx.listener(move |this, ev: &gpui::MouseDownEvent, window, cx| {
                                this.begin_marquee(
                                    side,
                                    ViewMode::Columns,
                                    Some(col_idx),
                                    0.0,
                                    ev.position,
                                    ev.modifiers.shift,
                                    ev.modifiers.control,
                                    window,
                                    cx,
                                );
                            }))
                            .on_mouse_down(MouseButton::Right, cx.listener(move |this, ev: &gpui::MouseDownEvent, _, cx| {
                                this.active_tab_mut().active_side = side;
                                this.active_pane_mut().active_col = col_idx;
                                this.context_menu = Some(ContextMenuState {
                                    x: ev.position.x.into(),
                                    y: ev.position.y.into(),
                                    target_entries: Vec::new(),
                                    dir_path: Some(col_dir_rclick.clone()),
                                    is_recycle_bin: false,
                                });
                                cx.notify();
                            }))
                            .child(body_el),
                    )
                    .into_any_element()
            })
            .collect();

        div()
            .id(("miller-cols-wrap", sid))
            .size_full()
            .overflow_x_scroll()
            .track_scroll(&columns_h_scroll)
            .flex()
            .flex_row()
            .items_stretch()
            .children(col_elements)
            .into_any_element()
    }

    fn render_context_menu(
        &self,
        viewport_w: f32,
        viewport_h: f32,
        pal: &ThemePalette,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let menu = self.context_menu.as_ref()?.clone();
        let has_sel = !menu.target_entries.is_empty();
        let single = (menu.target_entries.len() == 1).then(|| menu.target_entries[0].clone());
        let hover = pal.wash;

        let press = pal.wash_strong;

        let row_with_key = |id: &'static str, label: &str, key_hint: &str, danger: bool| {
            div()
                .id(id)
                .h(scaled_px(28.0))
                .px(scaled_px(10.0))
                .rounded(scaled_px(5.0))
                .flex()
                .items_center()
                .justify_between()
                .gap(scaled_px(12.0))
                .whitespace_nowrap()
                .text_size(scaled_px(12.0))
                .text_color(if danger { pal.danger } else { pal.text })
                .cursor_pointer()
                .hover(move |s| s.bg(hover))
                .active(move |s| s.bg(press).opacity(0.86))
                .child(div().child(label.to_owned()))
                .when(!key_hint.is_empty(), |d| {
                    d.child(
                        div()
                            .text_size(scaled_px(11.0))
                            .text_color(pal.text_subtle)
                            .child(key_hint.to_owned()),
                    )
                })
        };
        let row = |id: &'static str, label: &str, danger: bool| row_with_key(id, label, "", danger);

        let mut items: Vec<AnyElement> = Vec::new();
        if menu.is_recycle_bin && has_sel {
            let sel = menu.target_entries.clone();
            items.push(
                row("cm-restore", "还原到原位置", false)
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.context_menu = None;
                        for it in &sel {
                            if let Some(orig) = &it.display_name {
                                let _ = restore_bin_item(&it.path.to_string_lossy(), orig);
                            }
                        }
                        let idx = this.active_tab;
                        let side = this.active_tab_ref().active_side;
                        this.reload_pane(idx, side, cx);
                        this.push_toast("已还原选中项", cx);
                    }))
                    .into_any_element(),
            );
            items.push(
                row("cm-perm", "永久删除", true)
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.context_menu = None;
                        this.execute_command(CommandId::DeletePermanent, window, cx);
                    }))
                    .into_any_element(),
            );
        } else if has_sel {
            if let Some(ref s) = single {
                let s_open = s.clone();
                items.push(
                    row("cm-open", "打开", false)
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.context_menu = None;
                            this.open_entry(&s_open, cx);
                        }))
                        .into_any_element(),
                );
                if s.is_dir() {
                    let p_new = s.path.clone();
                    items.push(
                        row("cm-newtab", "在新标签页中打开", false)
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.context_menu = None;
                                let id = this.services.alloc_id();
                                this.tabs.push(TabState {
                                    id,
                                    pinned: false,
                                    custom_title: None,
                                    left: PaneState::new(Location::Path(p_new.clone()), &this.services.settings),
                                    right: None,
                                    active_side: PaneSide::Left,
                                    compare_active: false,
                                });
                                this.active_tab = this.tabs.len() - 1;
                                let idx = this.active_tab;
                                this.reload_pane(idx, PaneSide::Left, cx);
                                cx.notify();
                            }))
                            .into_any_element(),
                    );
                    let p_fav = s.path.clone();
                    let name_fav = s.name.to_string();
                    items.push(
                        row("cm-fav", "固定到收藏夹", false)
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.context_menu = None;
                                if !this.services.settings.favorites.iter().any(|f| f.path == p_fav) {
                                    this.services.settings.favorites.push(FavoriteItem {
                                        name: name_fav.clone(),
                                        path: p_fav.clone(),
                                    });
                                    let _ = this.services.settings.save();
                                    this.push_toast(format!("已收藏：{name_fav}"), cx);
                                }
                            }))
                            .into_any_element(),
                    );
                } else {
                    let p_ow = s.path.clone();
                    items.push(
                        row("cm-ow", "打开方式…", false)
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.context_menu = None;
                                let _ = open_with_dialog(&p_ow);
                                cx.notify();
                            }))
                            .into_any_element(),
                    );
                }
                items.push(hairline_h(pal).into_any_element());
            }
            items.push(
                row_with_key("cm-copy", "复制", "Ctrl+C", false)
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.context_menu = None;
                        this.execute_command(CommandId::Copy, window, cx);
                    }))
                    .into_any_element(),
            );
            items.push(
                row_with_key("cm-cut", "剪切", "Ctrl+X", false)
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.context_menu = None;
                        this.execute_command(CommandId::Cut, window, cx);
                    }))
                    .into_any_element(),
            );
            if menu.dir_path.is_some() && menu.target_entries.len() >= 2 {
                let n_sel = menu.target_entries.len();
                let mkfold_lbl = format!("用所选项目新建文件夹 ({n_sel})");
                items.push(
                    row_with_key("cm-mkfold", &mkfold_lbl, "Ctrl+Alt+N", false)
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.context_menu = None;
                            this.execute_command(CommandId::NewFolderFromSelection, window, cx);
                        }))
                        .into_any_element(),
                );
            }
            let sel_paths: Vec<PathBuf> = menu.target_entries.iter().map(|e| e.path.clone()).collect();
            items.push(
                row("cm-shelf", "加入暂存架", false)
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.context_menu = None;
                        for p in &sel_paths {
                            if !this.services.shelf.contains(p) {
                                this.services.shelf.push(p.clone());
                            }
                        }
                        this.shelf_open = true;
                        if !this.services.settings.preview_open {
                            this.services.settings.preview_open = true;
                            let _ = this.services.settings.save();
                            this.update_preview_for_selection(cx);
                        }
                        this.push_toast("已加入暂存架", cx);
                    }))
                    .into_any_element(),
            );
            items.push(
                row_with_key("cm-cpath", "复制路径", "Ctrl+Shift+C", false)
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.context_menu = None;
                        this.execute_command(CommandId::CopyPath, window, cx);
                    }))
                    .into_any_element(),
            );
            items.push(
                row_with_key(
                    "cm-ren",
                    if menu.target_entries.len() > 1 { "批量重命名" } else { "重命名" },
                    "F2",
                    false,
                )
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.context_menu = None;
                        this.execute_command(CommandId::Rename, window, cx);
                    }))
                    .into_any_element(),
            );
            items.push(
                row("cm-zip", "压缩为 ZIP", false)
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.context_menu = None;
                        this.execute_command(CommandId::CompressZip, window, cx);
                    }))
                    .into_any_element(),
            );
            if single.as_ref().is_some_and(|s| s.category == FileCategory::Archive) {
                items.push(
                    row("cm-unzip", "解压到同名文件夹", false)
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.context_menu = None;
                            this.execute_command(CommandId::ExtractHere, window, cx);
                        }))
                        .into_any_element(),
                );
            }
            items.push(hairline_h(pal).into_any_element());
            let tag_paths: Vec<PathBuf> = menu.target_entries.iter().map(|e| e.path.clone()).collect();
            let any_tagged = tag_paths
                .iter()
                .any(|p| !self.services.tags.tags_for(p).is_empty());
            items.push(
                div()
                    .px(scaled_px(8.0))
                    .py(scaled_px(4.0))
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(scaled_px(4.0))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(scaled_px(4.0))
                            .children(ColorTag::ALL.into_iter().enumerate().map(|(ti, tag)| {
                                let all_have = tag_paths
                                    .iter()
                                    .all(|p| self.services.tags.has_tag(p, tag));
                                let tp = tag_paths.clone();
                                div()
                                    .id(("cm-tag", ti))
                                    .w(scaled_px(19.0))
                                    .h(scaled_px(19.0))
                                    .rounded_full()
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .border_1()
                                    .border_color(if all_have { pal.text } else { pal.elevated })
                                    .cursor_pointer()
                                    .hover(|s| s.bg(pal.wash))
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        let added = this.services.tags.toggle_tag_many(&tp, tag);
                                        this.services.sync_tags_snap();
                                        let _ = this.services.tags.save(&SharedServices::tags_file_path());
                                        this.context_menu = None;
                                        this.push_toast(
                                            if added {
                                                format!("已添加{}标签", tag.label_zh())
                                            } else {
                                                format!("已取消{}标签", tag.label_zh())
                                            },
                                            cx,
                                        );
                                        cx.notify();
                                    }))
                                    .child(
                                        div()
                                            .w(scaled_px(12.0))
                                            .h(scaled_px(12.0))
                                            .rounded_full()
                                            .bg(hex(tag.hex_color())),
                                    )
                            })),
                    )
                    .when(any_tagged, |d| {
                        let clr_paths = tag_paths.clone();
                        d.child(
                            div()
                                .id("cm-tag-clr")
                                .px(scaled_px(4.0))
                                .py(scaled_px(1.0))
                                .rounded(scaled_px(4.0))
                                .text_size(scaled_px(10.5))
                                .text_color(pal.text_muted)
                                .cursor_pointer()
                                .hover(|s| s.bg(pal.wash).text_color(pal.danger))
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.services.tags.clear_tags_many(&clr_paths);
                                    this.services.sync_tags_snap();
                                    let _ = this.services.tags.save(&SharedServices::tags_file_path());
                                    this.context_menu = None;
                                    cx.notify();
                                }))
                                .child("×"),
                        )
                    })
                    .into_any_element(),
            );
            items.push(hairline_h(pal).into_any_element());
            items.push(
                row_with_key("cm-prop", "属性与校验", "Alt+Enter", false)
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.context_menu = None;
                        this.execute_command(CommandId::Properties, window, cx);
                    }))
                    .into_any_element(),
            );
            let native_paths: Vec<PathBuf> = menu.target_entries.iter().map(|e| e.path.clone()).collect();
            let sx = menu.x as i32;
            let sy = menu.y as i32;
            items.push(
                row("cm-win", "Windows 原生菜单…", false)
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.context_menu = None;
                        let hwnd = window_hwnd(window);
                        let _ = show_native_context_menu(hwnd, native_paths.clone(), sx + 160, sy + 90, false);
                        let idx = this.active_tab;
                        let side = this.active_tab_ref().active_side;
                        this.reload_pane(idx, side, cx);
                    }))
                    .into_any_element(),
            );
            items.push(hairline_h(pal).into_any_element());
            items.push(
                row_with_key("cm-del", "移至回收站", "Delete", true)
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.context_menu = None;
                        this.execute_command(CommandId::DeleteToBin, window, cx);
                    }))
                    .into_any_element(),
            );
        } else if menu.dir_path.is_some() {
            items.push(
                row_with_key("cm-newdir", "新建文件夹", "Ctrl+Shift+N", false)
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.context_menu = None;
                        this.execute_command(CommandId::NewFolder, window, cx);
                    }))
                    .into_any_element(),
            );
            items.push(
                row("cm-newtxt", "新建文本文档", false)
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.context_menu = None;
                        this.execute_command(CommandId::NewTextFile, window, cx);
                    }))
                    .into_any_element(),
            );
            items.push(
                row_with_key("cm-paste", "粘贴", "Ctrl+V", false)
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.context_menu = None;
                        this.execute_command(CommandId::Paste, window, cx);
                    }))
                    .into_any_element(),
            );
            items.push(
                row_with_key("cm-term", "在此处打开终端", "Alt+T", false)
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.context_menu = None;
                        this.execute_command(CommandId::OpenInTerminal, window, cx);
                    }))
                    .into_any_element(),
            );
            items.push(
                row("cm-space", "分析此目录空间占用", false)
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.context_menu = None;
                        this.execute_command(CommandId::AnalyzeSpace, window, cx);
                    }))
                    .into_any_element(),
            );
        }

        if items.is_empty() {
            return None;
        }

        Some(
            div()
                .id("ctx-backdrop")
                .absolute()
                .inset_0()
                .on_mouse_down(MouseButton::Left, cx.listener(|this, _, _, cx| {
                    this.context_menu = None;
                    cx.notify();
                }))
                .child(
                    div()
                        .id("ctx-panel")
                        .absolute()
                        .left(px(menu.x.clamp(8.0, (viewport_w - 242.0).max(8.0))))
                        .top(px(menu.y.clamp(40.0, (viewport_h - 360.0).max(40.0))))
                        .w(scaled_px(228.0))
                        .p(scaled_px(5.0))
                        .rounded(scaled_px(8.0))
                        .bg(pal.elevated)
                        .border_1()
                        .border_color(pal.line_strong)
                        .flex()
                        .flex_col()
                        .gap(scaled_px(1.0))
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .children(items)
                        .with_animation(
                            "ctx-menu-enter",
                            Animation::new(Duration::from_millis(110)).with_easing(ease_out_quint()),
                            |el, t| el.opacity(0.25 + 0.75 * t).mt(px((1.0 - t) * 4.0)),
                        ),
                )
                .into_any_element(),
        )
    }

    fn is_shelf_visibly_open(&self) -> bool {
        let has_right = self.active_tab_ref().right.is_some();
        let is_home = !has_right && self.active_pane().location == Location::Home;
        let is_gallery = !has_right && !is_home && self.active_pane().view_mode == ViewMode::Gallery;
        let shelf_non_empty = !self.services.shelf.is_empty();

        if is_home || is_gallery {
            (self.shelf_open && shelf_non_empty) || self.shelf_forced_open
        } else {
            self.services.settings.preview_open && self.shelf_open
        }
    }

    fn render_tools_dropdown(&self, pal: &ThemePalette, cx: &mut Context<Self>) -> Option<AnyElement> {
        if !self.tools_menu_open {
            return None;
        }
        let hover = pal.wash;
        let preview_on = self.services.settings.preview_open;
        let is_dual = self.active_tab_ref().right.is_some();
        let compare_on = self.active_tab_ref().compare_active;
        let shelf_shown = self.is_shelf_visibly_open();

        // (cmd, label, shortcut_hint, toggle_state: None = action, Some(bool) = checkbox state)
        let mut items: Vec<Option<(CommandId, &'static str, &'static str, Option<bool>)>> = vec![
            Some((CommandId::ToggleDualPane, "双栏并排", "Ctrl+\\", Some(is_dual))),
        ];
        if is_dual {
            items.push(Some((CommandId::ToggleComparePanes, "双栏目录对比", "Alt+C", Some(compare_on))));
        }
        items.extend([
            Some((CommandId::TogglePreviewPane, "右侧预览栏", "Alt+P", Some(preview_on))),
            Some((CommandId::ToggleShelf, "文件暂存架", "Alt+S", Some(shelf_shown))),
            None,
            Some((CommandId::BatchRename, "批量重命名", "Ctrl+R", None)),
            Some((CommandId::AnalyzeSpace, "磁盘空间分析", "", None)),
            Some((CommandId::FindDuplicates, "查找重复文件", "", None)),
            Some((CommandId::SaveWorkspace, "保存当前工作区", "", None)),
            None,
            Some((CommandId::OpenInTerminal, "打开终端", "Alt+T", None)),
        ]);
        Some(
            div()
                .id("tools-backdrop")
                .absolute()
                .inset_0()
                .on_mouse_down(MouseButton::Left, cx.listener(|this, _, _, cx| {
                    this.tools_menu_open = false;
                    cx.notify();
                }))
                .child(
                    div()
                        .id("tools-menu")
                        .absolute()
                        .right(scaled_px(46.0))
                        .top(scaled_px(80.0))
                        .w(scaled_px(224.0))
                        .p(scaled_px(5.0))
                        .rounded(scaled_px(8.0))
                        .bg(pal.elevated)
                        .border_1()
                        .border_color(pal.line_strong)
                        .flex()
                        .flex_col()
                        .gap(scaled_px(2.0))
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .children(items.into_iter().enumerate().map(|(i, opt)| match opt {
                            None => div().py(scaled_px(2.0)).child(hairline_h(pal)).into_any_element(),
                            Some((cid, lbl, key_hint, checked)) => {
                                let is_on = checked == Some(true);
                                div()
                                    .id(("tm", i))
                                    .h(scaled_px(30.0))
                                    .px(scaled_px(8.0))
                                    .rounded(scaled_px(5.0))
                                    .flex()
                                    .items_center()
                                    .justify_between()
                                    .gap(scaled_px(8.0))
                                    .cursor_pointer()
                                    .hover(move |s| s.bg(hover))
                                    .on_click(cx.listener(move |this, _, window, cx| {
                                        this.tools_menu_open = false;
                                        this.execute_command(cid, window, cx);
                                    }))
                                    .child(
                                        div()
                                            .flex()
                                            .items_center()
                                            .gap(scaled_px(6.0))
                                            .child(
                                                div()
                                                    .w(scaled_px(14.0))
                                                    .h(scaled_px(14.0))
                                                    .flex_shrink_0()
                                                    .flex()
                                                    .items_center()
                                                    .justify_center()
                                                    .when(is_on, |d| {
                                                        d.child(ui_icon(UiIcon::Check, 12.0, pal.accent))
                                                    }),
                                            )
                                            .child(
                                                div()
                                                    .whitespace_nowrap()
                                                    .text_size(scaled_px(12.5))
                                                    .font_weight(if is_on { FW_MEDIUM } else { gpui::FontWeight::NORMAL })
                                                    .text_color(if is_on { pal.accent } else { pal.text })
                                                    .child(lbl),
                                            ),
                                    )
                                    .when(!key_hint.is_empty(), |d| {
                                        d.child(
                                            div()
                                                .flex_shrink_0()
                                                .text_size(scaled_px(11.0))
                                                .text_color(pal.text_subtle)
                                                .child(key_hint),
                                        )
                                    })
                                    .into_any_element()
                            }
                        }))
                        .with_animation(
                            "tools-menu-enter",
                            Animation::new(Duration::from_millis(110)).with_easing(ease_out_quint()),
                            |el, t| el.opacity(0.25 + 0.75 * t).mt(px((1.0 - t) * 4.0)),
                        ),
                )
                .into_any_element(),
        )
    }

    fn render_status_bar(&self, pal: &ThemePalette, cx: &mut Context<Self>) -> AnyElement {
        let pane = self.active_pane();
        let is_home = pane.location == Location::Home;
        let total = pane.visible_entries.len();
        let sel = pane.selected_entries();
        let sel_bytes: u64 = sel.iter().filter(|e| !e.is_dir()).map(|e| e.size).sum();
        let idx_stats = self.services.index.stats();
        let active_job = self.services.jobs.iter().rev().find(|j| !j.finished);
        let undo_lbl = self.services.undo.peek_undo_label();

        let has_sel_dir = sel.iter().any(|e| e.is_dir());

        div()
            .h(scaled_px(26.0))
            .w_full()
            .px(scaled_px(12.0))
            .bg(pal.frame)
            .border_t_1()
            .border_color(pal.line)
            .flex()
            .items_center()
            .justify_between()
            .gap(scaled_px(12.0))
            .font_features(ui_font_features())
            .text_size(scaled_px(11.0))
            .text_color(pal.text_muted)
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(scaled_px(12.0))
                    .child(div().whitespace_nowrap().child(if is_home {
                        format!("{} 个磁盘", self.services.drives.len())
                    } else {
                        format!("共 {total} 项")
                    }))
                    .when(!sel.is_empty(), |d| {
                        d.child(div().whitespace_nowrap().child(format!(
                            "已选 {} 项{}",
                            sel.len(),
                            if sel_bytes > 0 {
                                format!(" ({})", format_size(sel_bytes))
                            } else {
                                String::new()
                            }
                        )))
                    })
                    .when(has_sel_dir, |d| {
                        d.child(
                            div()
                                .id("sb-dirsize")
                                .whitespace_nowrap()
                                .cursor_pointer()
                                .hover(|s| s.text_color(pal.accent))
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.compute_selected_dir_sizes(cx);
                                }))
                                .child("计算目录大小"),
                        )
                    })
                    .when_some(undo_lbl, |d, lbl| {
                        d.child(
                            div()
                                .id("sb-undo")
                                .whitespace_nowrap()
                                .cursor_pointer()
                                .hover(|s| s.text_color(pal.accent))
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.execute_command(CommandId::Undo, window, cx);
                                }))
                                .child(lbl),
                        )
                    }),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(scaled_px(12.0))
                    .when_some(
                        match self.services.updater.status() {
                            UpdateStatus::ReadyToApply { version } => Some(version),
                            _ => None,
                        },
                        |d, ver| {
                            d.child(
                                div()
                                    .id("sb-upd-ready")
                                    .px(scaled_px(8.0))
                                    .py(scaled_px(2.0))
                                    .rounded(scaled_px(4.0))
                                    .bg(pal.accent_soft)
                                    .text_color(pal.accent)
                                    .font_weight(FW_SEMIBOLD)
                                    .whitespace_nowrap()
                                    .cursor_pointer()
                                    .on_click(cx.listener(|this, _, _, _| {
                                        this.save_session();
                                        lumen_platform::updater::restart_with_staged_update();
                                    }))
                                    .child(format!("新版本 v{ver} 已就绪 · 点击切换")),
                            )
                        },
                    )
                    .when_some(active_job, |d, j| {
                        let done = j.ctrl.done_bytes.load(Ordering::Relaxed);
                        let pct = if j.total_bytes > 0 {
                            ((done as f64 / j.total_bytes as f64) * 100.0).min(100.0)
                        } else {
                            0.0
                        };
                        d.child(
                            div()
                                .id("sb-tx")
                                .px(scaled_px(8.0))
                                .py(scaled_px(2.0))
                                .rounded(scaled_px(4.0))
                                .bg(pal.accent_soft)
                                .text_color(pal.accent)
                                .whitespace_nowrap()
                                .cursor_pointer()
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.dialog = Some(DialogKind::TransferCenter);
                                    cx.notify();
                                }))
                                .child(format!("{} ({pct:.0}%)", j.title)),
                        )
                    })
                    .when(!self.services.jobs.is_empty() && active_job.is_none(), |d| {
                        d.child(
                            div()
                                .id("sb-tx-hist")
                                .whitespace_nowrap()
                                .cursor_pointer()
                                .hover(|s| s.text_color(pal.accent))
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.dialog = Some(DialogKind::TransferCenter);
                                    cx.notify();
                                }))
                                .child(format!("传输记录 ({})", self.services.jobs.len())),
                        )
                    })
                    .when(idx_stats.indexing, |d| {
                        d.child(
                            div()
                                .whitespace_nowrap()
                                .text_color(pal.text_subtle)
                                .child(format!("索引建立中 ({} 项)…", idx_stats.total_items)),
                        )
                    }),
            )
            .into_any_element()
    }
}

impl gpui::Render for LumenWindow {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if self.active_media_quicklook && !matches!(self.dialog, Some(DialogKind::QuickLook)) {
            self.stop_active_media(cx);
        }
        let moved_out = take_finished_drag_moved_paths();
        let dropped_out = take_finished_drag_dropped_paths();
        if !moved_out.is_empty() || !dropped_out.is_empty() {
            if !moved_out.is_empty() {
                self.services.shelf.retain(|p| !moved_out.contains(p));
            }
            if !dropped_out.is_empty() {
                self.services
                    .shelf
                    .retain(|p| !dropped_out.contains(p) || p.exists());
            }
            let check_paths = dropped_out;
            cx.spawn(async move |weak, cx| {
                let _ = weak.update(cx, |this, cx| {
                    this.soft_refresh_active_tab(cx);
                });
                for delay_ms in [220u64, 650u64] {
                    cx.background_executor()
                        .timer(Duration::from_millis(delay_ms))
                        .await;
                    let missing: Vec<PathBuf> = check_paths
                        .iter()
                        .filter(|p| !p.exists())
                        .cloned()
                        .collect();
                    let _ = weak.update(cx, |this, cx| {
                        if !missing.is_empty() {
                            this.services.shelf.retain(|p| !missing.contains(p));
                        }
                        this.soft_refresh_active_tab(cx);
                    });
                }
            })
            .detach();
        }
        if self.dialog_jump_dirty.swap(false, Ordering::Relaxed) {
            self.sync_dialog_jump_snapshot();
        }
        let pal = ThemePalette::current();
        let vp = window.viewport_size();
        let vp_w: f32 = vp.width.into();
        let vp_h: f32 = vp.height.into();
        self.last_vp_h = vp_h;
        let wb = window.bounds().size;
        let win_w: f32 = f32::from(wb.width).max(760.0);
        let win_h: f32 = f32::from(wb.height).max(500.0);
        let is_max = window.is_maximized();
        let scale_factor = (self.services.settings.scale_pct as f32) / 100.0;
        if Instant::now() >= self.bounds_armed_at
            && !self.bounds_save_pending
            && ((win_w - self.services.settings.window.width).abs() > 6.0
                || (win_h - self.services.settings.window.height).abs() > 6.0
                || is_max != self.services.settings.window.maximized)
        {
            if !is_max {
                self.services.settings.window.width = win_w;
                self.services.settings.window.height = win_h;
            }
            self.services.settings.window.maximized = is_max;
            self.services.settings.window.user_resized = true;
            self.bounds_save_pending = true;
            cx.spawn(async move |weak, cx| {
                cx.background_executor().timer(Duration::from_millis(500)).await;
                let _ = weak.update(cx, |this, _| {
                    this.bounds_save_pending = false;
                    let _ = this.services.settings.save();
                });
            })
            .detach();
        }

        let sidebar_on = self.services.settings.sidebar_visible;
        let has_right_pane = self.active_tab_ref().right.is_some();
        let preview_on = self.services.settings.preview_open;
        let shelf_on = self.shelf_open;
        let is_home = !has_right_pane && self.active_pane().location == Location::Home;
        let active_vm = self.active_pane().view_mode;
        let active_is_fs = matches!(self.active_pane().location, Location::Path(_));
        let active_cols_len = self.active_pane().columns.len().max(1);
        let shelf_non_empty = !self.services.shelf.is_empty();

        let sidebar_px = if sidebar_on {
            self.services.settings.sidebar_width * scale_factor
        } else {
            0.0
        };

        // Home hides the empty preview pane unless items are staged; Gallery gives hero preview
        // full width when shelf is empty; Columns expands preview dynamically into all remaining space
        // and shrinks gracefully down to 248px as deeper columns open.
        let show_side_preview =
            preview_on && !is_home && !(!has_right_pane && active_vm == ViewMode::Gallery);
        let show_gallery_shelf_only =
            !show_side_preview && (is_home || (!has_right_pane && active_vm == ViewMode::Gallery))
                && ((shelf_on && shelf_non_empty) || self.shelf_forced_open);

        let preview_w_logical = if show_gallery_shelf_only {
            212.0
        } else if show_side_preview {
            if !has_right_pane && active_vm == ViewMode::Columns && active_is_fs {
                let workspace_w = ((vp_w - sidebar_px) / scale_factor).max(520.0);
                let min_p = 248.0f32;
                let auto_max = (workspace_w - 232.0).max(min_p);
                let manual_max = auto_max;
                let auto_p = (workspace_w - (active_cols_len as f32) * 232.0).clamp(min_p, auto_max);
                (auto_p + self.columns_preview_offset).clamp(min_p, manual_max)
            } else {
                self.services.settings.preview_width.clamp(216.0, 760.0)
            }
        } else {
            0.0
        };
        let preview_px = preview_w_logical * scale_factor;
        let avail_w = (vp_w - sidebar_px - preview_px).max(300.0);
        let pane_content_w = if has_right_pane { avail_w * 0.5 } else { avail_w };
        let show_status = self.services.settings.show_status_bar;
        let top_bottom_chrome = if show_status { 108.0 } else { 82.0 };

        let top_tabs = self.render_top_tabs(&pal, window, cx);
        let toolbar = self.render_toolbar(&pal, window, cx);
        let sidebar = if sidebar_on {
            Some(self.render_sidebar(&pal, cx))
        } else {
            None
        };
        let left_pane = self.render_pane(PaneSide::Left, pane_content_w, &pal, cx);
        let right_pane = if has_right_pane {
            Some(self.render_pane(PaneSide::Right, pane_content_w, &pal, cx))
        } else {
            None
        };

        let preview_panel = if show_side_preview || show_gallery_shelf_only {
            let (pdf_prev, pdf_next, open_ext) = self.preview_callbacks(cx);
            let side_hooks = self.preview_hooks("side-img-box", cx);
            let side_media = self.preview_media_hooks(cx);
            let side_extra = self.preview_extra_hooks(cx);

            let shelf_items = self.services.shelf.clone();
            let cur_dir = self.active_pane().location.as_path().cloned();
            let hover_shelf = pal.wash;

            let shelf_is_empty = shelf_items.is_empty();
            let shelf_dock_h = if shelf_is_empty { 72.0 } else { 200.0 };
            let docked_shelf = if shelf_on {
                let drag_accent = pal.accent;
                let drag_wash = pal.accent_soft;
                div()
                    .id("docked-shelf-box")
                    .when_else(
                        show_side_preview,
                        |d| d.h(scaled_px(shelf_dock_h)).flex_shrink_0().border_t_1().border_color(pal.line),
                        |d| d.flex_1().min_h_0(),
                    )
                    .p(scaled_px(10.0))
                    .flex()
                    .flex_col()
                    .gap(scaled_px(6.0))
                    .drag_over::<DraggedPaths>(move |s, _, _, _| s.border_t_2().border_color(drag_accent).bg(drag_wash))
                    .drag_over::<ExternalPaths>(move |s, _, _, _| s.border_t_2().border_color(drag_accent).bg(drag_wash))
                    .on_drop::<DraggedPaths>(cx.listener(|this, dp: &DraggedPaths, _, cx| {
                        let mut added = 0usize;
                        for p in &dp.paths {
                            if !this.services.shelf.contains(p) {
                                this.services.shelf.push(p.clone());
                                added += 1;
                            }
                        }
                        if added > 0 {
                            this.push_toast(format!("已暂存 {added} 个项目"), cx);
                        }
                        cx.notify();
                    }))
                    .on_drop::<ExternalPaths>(cx.listener(|this, paths: &ExternalPaths, _, cx| {
                        let mut added = 0usize;
                        for p in paths.paths() {
                            if !this.services.shelf.contains(p) {
                                this.services.shelf.push(p.clone());
                                added += 1;
                            }
                        }
                        if added > 0 {
                            this.push_toast(format!("已暂存 {added} 个项目"), cx);
                        }
                        cx.notify();
                    }))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_between()
                            .gap(scaled_px(6.0))
                            .child(
                                div()
                                    .whitespace_nowrap()
                                    .text_size(scaled_px(12.0))
                                    .font_weight(FW_SEMIBOLD)
                                    .text_color(pal.text)
                                    .child(if show_gallery_shelf_only {
                                        format!("暂存架 ({})", shelf_items.len())
                                    } else {
                                        format!("文件暂存架 ({})", shelf_items.len())
                                    }),
                            )
                                .child(
                                    div()
                                        .flex()
                                        .items_center()
                                        .gap(scaled_px(4.0))
                                        .when(!shelf_items.is_empty(), |d| {
                                            d.child(
                                                icon_btn("shelf-clr", "清空", false, false, &pal).on_click(
                                                    cx.listener(|this, _, _, cx| {
                                                        this.services.shelf.clear();
                                                        cx.notify();
                                                    }),
                                                ),
                                            )
                                        })
                                        .child(
                                            icon_btn("shelf-collapse", "▾", false, false, &pal).on_click(
                                                cx.listener(|this, _, _, cx| {
                                                    this.shelf_open = false;
                                                    this.shelf_forced_open = false;
                                                    cx.notify();
                                                }),
                                            ),
                                        ),
                                ),
                    )
                    .child(if shelf_items.is_empty() {
                        div()
                            .flex_1()
                            .min_h_0()
                            .rounded(scaled_px(6.0))
                            .bg(pal.input_bg)
                            .border_1()
                            .border_color(pal.line)
                            .px(scaled_px(10.0))
                            .flex()
                            .items_center()
                            .justify_center()
                            .text_size(scaled_px(11.0))
                            .text_color(pal.text_subtle)
                            .child(
                                div()
                                    .text_center()
                                    .whitespace_nowrap()
                                    .child("拖入文件暂存移动"),
                            )
                            .into_any_element()
                    } else {
                        div()
                            .id("shelf-list")
                            .flex_1()
                            .min_h_0()
                            .overflow_y_scroll()
                            .flex()
                            .flex_col()
                            .gap(scaled_px(3.0))
                            .children(shelf_items.iter().enumerate().map(|(i, p)| {
                                let nm = p.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| p.to_string_lossy().into_owned());
                                let p_rm = p.clone();
                                let p_drag = p.clone();
                                let is_dir = self
                                    .active_pane()
                                    .raw_entries
                                    .iter()
                                    .find(|e| e.path == p_drag)
                                    .map(|e| e.is_dir())
                                    .unwrap_or_else(|| p_drag.extension().is_none());
                                let ext = lumen_core::entry::split_extension(&nm, is_dir);
                                let sh_cat = lumen_core::entry::categorize_extension(ext, is_dir);
                                let sh_thumb = self.services.thumbs.get(&p_drag).and_then(|o| o.clone());
                                let sh_dragged = DraggedPaths {
                                    paths: vec![p_drag],
                                    from_shelf: true,
                                    primary_category: sh_cat,
                                    preview_thumb: sh_thumb,
                                };
                                let pal_sh = pal;
                                div()
                                    .id(("sh-i", i))
                                    .px(scaled_px(7.0))
                                    .py(scaled_px(4.0))
                                    .rounded(scaled_px(4.0))
                                    .bg(pal.input_bg)
                                    .flex()
                                    .items_center()
                                    .justify_between()
                                    .gap(scaled_px(6.0))
                                    .cursor_pointer()
                                    .hover(move |s| s.bg(hover_shelf))
                                    .on_drag(
                                        sh_dragged,
                                        move |dp, _, _, cx| build_drag_badge(dp, pal_sh, cx),
                                    )
                                    .child(
                                        div()
                                            .min_w_0()
                                            .flex_1()
                                            .truncate()
                                            .text_size(scaled_px(12.0))
                                            .text_color(pal.text)
                                            .child(nm),
                                    )
                                    .child(
                                        div()
                                            .id(("sh-rm", i))
                                            .px(scaled_px(4.0))
                                            .rounded(scaled_px(3.0))
                                            .text_size(scaled_px(11.0))
                                            .text_color(pal.text_subtle)
                                            .cursor_pointer()
                                            .hover(|s| s.text_color(pal.danger))
                                            .on_click(cx.listener(move |this, _, _, cx| {
                                                cx.stop_propagation();
                                                this.services.shelf.retain(|x| x != &p_rm);
                                                cx.notify();
                                            }))
                                            .child("×"),
                                    )
                            }))
                            .into_any_element()
                    })
                    .when_some(cur_dir, |d, dest| {
                        let d_cp = dest.clone();
                        let d_mv = dest;
                        let dis = shelf_items.is_empty();
                        d.when(!dis, |x| {
                            x.child(
                                div()
                                    .flex()
                                    .gap(scaled_px(6.0))
                                    .child(
                                        action_button("sh-cp", "复制到此", ButtonTone::Secondary, false, &pal)
                                            .on_click(cx.listener(move |this, _, _, cx| {
                                                let list = this.services.shelf.clone();
                                                this.begin_transfer(TransferOp::Copy, list, d_cp.clone(), cx);
                                            })),
                                    )
                                    .child(
                                        action_button("sh-mv", "移动到此", ButtonTone::Primary, false, &pal)
                                            .on_click(cx.listener(move |this, _, _, cx| {
                                                let list = std::mem::take(&mut this.services.shelf);
                                                this.begin_transfer(TransferOp::Move, list, d_mv.clone(), cx);
                                            })),
                                    ),
                            )
                        })
                    })
                    .into_any_element()
            } else {
                div()
                    .id("shelf-collapsed-bar")
                    .h(scaled_px(32.0))
                    .flex_shrink_0()
                    .border_t_1()
                    .border_color(pal.line)
                    .px(scaled_px(12.0))
                    .flex()
                    .items_center()
                    .justify_between()
                    .cursor_pointer()
                    .hover(move |s| s.bg(hover_shelf))
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.shelf_open = true;
                        cx.notify();
                    }))
                    .child(
                        div()
                            .text_size(scaled_px(12.0))
                            .font_weight(FW_MEDIUM)
                            .text_color(pal.text_muted)
                            .child(format!("文件暂存架 ({})", shelf_items.len())),
                    )
                    .child(div().text_size(scaled_px(11.0)).text_color(pal.text_subtle).child("▴ 展开"))
                    .into_any_element()
            };

            Some(
                div()
                    .w(scaled_px(preview_w_logical))
                    .h_full()
                    .flex_shrink_0()
                    .bg(pal.sidebar)
                    .border_l_1()
                    .border_color(pal.line)
                    .flex()
                    .flex_col()
                    .when(show_side_preview, |d| {
                        let shelf_h = if shelf_on { shelf_dock_h } else { 32.0 };
                        let avail_pv_h = (vp_h / scale_factor - top_bottom_chrome - shelf_h).max(300.0);
                        let media_h_hint = (avail_pv_h - 165.0).clamp(260.0, 780.0);
                        let ql_owns_media = matches!(self.dialog, Some(DialogKind::QuickLook))
                            && matches!(self.preview.content, PreviewContent::MediaThumb { .. });
                        d.child(
                            div()
                                .id("preview-pane-scroll")
                                .flex_1()
                                .min_h_0()
                                .overflow_hidden()
                                .p(scaled_px(12.0))
                                .flex()
                                .flex_col()
                                .when(!ql_owns_media, |d| {
                                    d.child(render_preview_body(
                                        &self.preview,
                                        &pal,
                                        false,
                                        Some(media_h_hint),
                                        Some(&side_hooks),
                                        Some(&side_media),
                                        Some(&side_extra),
                                        Some(pdf_prev),
                                        Some(pdf_next),
                                        Some(open_ext),
                                    ))
                                }),
                        )
                    })
                    .child(if show_gallery_shelf_only {
                        div().flex_1().min_h_0().flex().flex_col().child(docked_shelf).into_any_element()
                    } else {
                        docked_shelf
                    }),
            )
        } else {
            None
        };

        let status_bar = show_status.then(|| self.render_status_bar(&pal, cx));
        let ctx_menu = self.render_context_menu(vp_w, vp_h, &pal, cx);
        let tools_menu = self.render_tools_dropdown(&pal, cx);
        let modal = render_active_dialog(self, &pal, window, cx);
        let toast_el = self.toast.as_ref().map(|t| {
            div()
                .absolute()
                .right(scaled_px(18.0))
                .bottom(scaled_px(if show_status { 38.0 } else { 14.0 }))
                .px(scaled_px(14.0))
                .py(scaled_px(8.0))
                .rounded(scaled_px(8.0))
                .bg(if t.is_error { pal.danger } else { pal.elevated })
                .border_1()
                .border_color(if t.is_error { pal.danger } else { pal.line_strong })
                .text_size(scaled_px(12.0))
                .text_color(if t.is_error { pal.on_accent } else { pal.text })
                .child(t.text.clone())
                .with_animation(
                    ("toast-enter", t.id),
                    Animation::new(Duration::from_millis(140)).with_easing(ease_out_quint()),
                    |el, p| el.opacity(0.2 + 0.8 * p).mb(px((1.0 - p) * 6.0)),
                )
        });

        let marquee_el = self.marquee.as_ref().and_then(|mq| {
            let x0 = mq.anchor.x.min(mq.current.x);
            let y0 = mq.anchor.y.min(mq.current.y);
            let x1 = mq.anchor.x.max(mq.current.x);
            let y1 = mq.anchor.y.max(mq.current.y);
            if (x1 - x0) < px(3.0) && (y1 - y0) < px(3.0) {
                return None;
            }
            Some(
                div()
                    .absolute()
                    .left(x0)
                    .top(y0)
                    .w(x1 - x0)
                    .h(y1 - y0)
                    .bg(pal.accent.opacity(0.14))
                    .border_1()
                    .border_color(pal.accent)
                    .rounded(px(2.0)),
            )
        });

        if window.is_window_active()
            && !self.address_editing
            && self.inline_rename_target.is_none()
            && self.dialog.is_none()
            && window.focused(cx).is_none()
        {
            self.focus_handle.focus(window, cx);
        }

        div()
            .id("lumen-root")
            .track_focus(&self.focus_handle)
            .size_full()
            .relative()
            .flex()
            .flex_col()
            .bg(pal.surface)
            .text_color(pal.text)
            .font_family(UI_FONT)
            .font_weight(FW_MEDIUM)
            .on_mouse_down(MouseButton::Left, cx.listener(|this, _, window, cx| {
                let mut dirty = false;
                if this.address_editing {
                    this.address_editing = false;
                    dirty = true;
                }
                if this.inline_rename_target.is_some() {
                    this.inline_rename_target = None;
                    dirty = true;
                }
                this.focus_handle.focus(window, cx);
                if dirty {
                    cx.notify();
                }
            }))
            .on_key_down(cx.listener(Self::handle_key_down))
            .on_drag_move::<DraggedPaths>(cx.listener(|_this, ev: &gpui::DragMoveEvent<DraggedPaths>, window, cx| {
                if is_external_drag_active() {
                    return;
                }
                let pos = ev.event.position;
                let vp = window.viewport_size();
                let hwnd = window_hwnd(window);
                let outside_vp = pos.x < px(0.0) || pos.y < px(0.0) || pos.x >= vp.width || pos.y >= vp.height;
                if outside_vp || cursor_outside_window(hwnd) {
                    let dp = ev.drag(cx);
                    let paths = dp.paths.clone();
                    if !paths.is_empty() {
                        let label = paths
                            .first()
                            .and_then(|p| p.file_name())
                            .map(|n| n.to_string_lossy().into_owned())
                            .filter(|s| !s.is_empty())
                            .unwrap_or_else(|| "已选项目".to_owned());
                        let cached_bgra = dp.preview_thumb.as_ref().and_then(|ri| {
                            let sz = ri.size(0);
                            let raw = ri.as_bytes(0)?;
                            Some((sz.width.0.max(0) as u32, sz.height.0.max(0) as u32, raw.to_vec()))
                        });
                        let visual = DragVisualInfo {
                            label,
                            is_dir: dp.primary_category == FileCategory::Folder,
                            count: paths.len(),
                            dark_mode: ThemePalette::current().dark,
                            cached_bgra,
                        };
                        start_external_file_drag_deferred(hwnd, paths, visual);
                        // Clear GPUI's internal DragBadge immediately so dragging back into the
                        // window while OLE DoDragDrop is active never renders two stacked cards.
                        cx.stop_active_drag(window);
                    }
                }
            }))
            .on_mouse_move(cx.listener(|this, ev: &gpui::MouseMoveEvent, _, cx| {
                if let Some(src) = this.media_scrubbing {
                    let b_opt = match src {
                        MediaScrubSource::Waveform => this.preview.media.wave_bounds.get(),
                        MediaScrubSource::Bar => this.preview.media.seek_bounds.get(),
                    };
                    if let Some(b) = b_opt {
                        let w = f32::from(b.size.width).max(1.0);
                        let ratio = ((f32::from(ev.position.x) - f32::from(b.origin.x)) / w)
                            .clamp(0.0, 1.0);
                        this.seek_media_ratio(ratio, cx);
                    }
                    return;
                }
                if let Some((start_pos, start_pan)) = this.preview_pan_drag {
                    let sf = (this.services.settings.scale_pct as f32 / 100.0).max(0.5);
                    let dx = (f32::from(ev.position.x) - f32::from(start_pos.x)) / sf;
                    let dy = (f32::from(ev.position.y) - f32::from(start_pos.y)) / sf;
                    let clamped = this.clamp_preview_pan(
                        this.preview.img_zoom,
                        (start_pan.0 + dx, start_pan.1 + dy),
                    );
                    this.preview.img_pan = clamped;
                    cx.notify();
                    return;
                }
                if let Some(sp) = this.splitter {
                    let sf = (this.services.settings.scale_pct as f32 / 100.0).max(0.5);
                    let dx = (f32::from(ev.position.x) - sp.start_x) / sf;
                    match sp.target {
                        SplitterTarget::Sidebar => {
                            this.services.settings.sidebar_width = (sp.start_w + dx).clamp(168.0, 340.0);
                        }
                        SplitterTarget::Preview => {
                            let is_col_fs = this.active_tab_ref().right.is_none()
                                && this.active_pane().view_mode == ViewMode::Columns
                                && matches!(this.active_pane().location, Location::Path(_));
                            if is_col_fs {
                                this.columns_preview_offset = (sp.start_w - dx).clamp(-480.0, 520.0);
                            } else {
                                this.services.settings.preview_width = (sp.start_w - dx).clamp(216.0, 760.0);
                            }
                        }
                        SplitterTarget::ColModified => {
                            this.services.settings.columns.modified_width = (sp.start_w - dx).clamp(88.0, 260.0);
                        }
                        SplitterTarget::ColKind => {
                            this.services.settings.columns.kind_width = (sp.start_w - dx).clamp(64.0, 220.0);
                        }
                        SplitterTarget::ColMedia => {
                            this.services.settings.columns.media_width = (sp.start_w - dx).clamp(64.0, 260.0);
                        }
                        SplitterTarget::ColSize => {
                            this.services.settings.columns.size_width = (sp.start_w - dx).clamp(64.0, 220.0);
                        }
                    }
                    cx.notify();
                    return;
                }
                if this.marquee.is_some() {
                    this.update_marquee_selection(ev.position, cx);
                }
            }))
            .on_mouse_up(MouseButton::Left, cx.listener(|this, _, _, cx| {
                this.media_scrubbing = None;
                this.preview_pan_drag = None;
                this.clear_spring_open();
                if this.splitter.take().is_some() {
                    let _ = this.services.settings.save();
                    cx.notify();
                }
                if this.marquee.take().is_some() {
                    this.update_preview_for_selection(cx);
                    cx.notify();
                }
            }))
            .child(top_tabs)
            .child(toolbar)
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .w_full()
                    .flex()
                    .when_some(sidebar, |d, s| {
                        let start_w = self.services.settings.sidebar_width;
                        d.child(s).child(
                            div()
                                .id("sidebar-splitter")
                                .relative()
                                .w(px(0.0))
                                .h_full()
                                .flex_shrink_0()
                                .child(
                                    div()
                                        .id("sidebar-split-hit")
                                        .absolute()
                                        .left(px(-3.0))
                                        .top_0()
                                        .bottom_0()
                                        .w(px(6.0))
                                        .cursor_col_resize()
                                        .hover(|h| h.bg(pal.accent.opacity(0.32)))
                                        .on_mouse_down(MouseButton::Left, cx.listener(move |this, ev: &gpui::MouseDownEvent, _, cx| {
                                            cx.stop_propagation();
                                            if ev.click_count >= 2 {
                                                this.services.settings.sidebar_width = 218.0;
                                                let _ = this.services.settings.save();
                                            } else {
                                                this.splitter = Some(ActiveSplitter {
                                                    target: SplitterTarget::Sidebar,
                                                    start_x: ev.position.x.into(),
                                                    start_w,
                                                });
                                            }
                                            cx.notify();
                                        })),
                                ),
                        )
                    })
                    .child(left_pane)
                    .when_some(right_pane, |d, rp| d.child(hairline_v(&pal)).child(rp))
                    .when_some(preview_panel, |d, pp| {
                        let is_col_fs = !has_right_pane && active_vm == ViewMode::Columns && active_is_fs;
                        let start_w = if is_col_fs {
                            self.columns_preview_offset
                        } else {
                            self.services.settings.preview_width
                        };
                        d.when(!show_gallery_shelf_only, |dd| {
                            dd.child(
                                div()
                                    .id("preview-splitter")
                                    .relative()
                                    .w(px(0.0))
                                    .h_full()
                                    .flex_shrink_0()
                                    .child(
                                        div()
                                            .id("preview-split-hit")
                                            .absolute()
                                            .left(px(-3.0))
                                            .top_0()
                                            .bottom_0()
                                            .w(px(6.0))
                                            .cursor_col_resize()
                                            .hover(|h| h.bg(pal.accent.opacity(0.32)))
                                            .on_mouse_down(MouseButton::Left, cx.listener(move |this, ev: &gpui::MouseDownEvent, _, cx| {
                                                cx.stop_propagation();
                                                if ev.click_count >= 2 {
                                                    if is_col_fs {
                                                        this.columns_preview_offset = 0.0;
                                                    } else {
                                                        this.services.settings.preview_width = 360.0;
                                                        let _ = this.services.settings.save();
                                                    }
                                                } else {
                                                    this.splitter = Some(ActiveSplitter {
                                                        target: SplitterTarget::Preview,
                                                        start_x: ev.position.x.into(),
                                                        start_w,
                                                    });
                                                }
                                                cx.notify();
                                            })),
                                    ),
                            )
                        })
                        .child(pp)
                    }),
            )
            .when_some(status_bar, |d, sb| d.child(sb))
            .when_some(marquee_el, |d, me| d.child(me))
            .when_some(tools_menu, |d, tm| d.child(tm))
            .when_some(ctx_menu, |d, cm| d.child(cm))
            .when_some(modal, |d, m| d.child(m))
            .when_some(toast_el, |d, t| d.child(t))
    }
}

fn gallery_strip_start(len: usize, active_idx: usize) -> usize {
    if len <= 80 {
        0
    } else {
        active_idx.saturating_sub(36).min(len - 80)
    }
}

fn this_dialog_mut(dlg: &mut Option<DialogKind>) -> &mut Option<DialogKind> {
    dlg
}

fn window_hwnd(window: &Window) -> isize {
    if let Ok(handle) = HasWindowHandle::window_handle(window) {
        if let raw_window_handle::RawWindowHandle::Win32(h) = handle.as_raw() {
            return h.hwnd.get();
        }
    }
    0
}

fn expand_env_vars(raw: &str) -> String {
    let mut out = raw.to_owned();
    for (k, v) in std::env::vars() {
        let tok = format!("%{k}%");
        if out.to_ascii_lowercase().contains(&tok.to_ascii_lowercase()) {
            // Case-insensitive replace for common %APPDATA%, %USERPROFILE%, %LOCALAPPDATA%
            let lower_out = out.to_ascii_lowercase();
            let lower_tok = tok.to_ascii_lowercase();
            if let Some(pos) = lower_out.find(&lower_tok) {
                out.replace_range(pos..pos + tok.len(), &v);
            }
        }
    }
    out
}

fn parse_saved_location(s: &str) -> Location {
    if s == "lumen://home" {
        Location::Home
    } else if s == "lumen://recycle-bin" {
        Location::RecycleBin
    } else if let Some(t) = s.strip_prefix("tag://").and_then(ColorTag::from_key_name) {
        Location::Tag(t)
    } else if let Some(q) = s.strip_prefix("search://") {
        Location::GlobalSearch {
            query: q.to_owned(),
            scope: None,
        }
    } else {
        let p = PathBuf::from(s);
        if p.exists() {
            Location::Path(p)
        } else {
            Location::Home
        }
    }
}

fn location_breadcrumbs(loc: &Location) -> Vec<(String, Location)> {
    match loc {
        Location::Home => vec![("主页".into(), Location::Home)],
        Location::RecycleBin => vec![("回收站".into(), Location::RecycleBin)],
        Location::Tag(t) => vec![
            ("主页".into(), Location::Home),
            (format!("{}标签", t.label_zh()), Location::Tag(*t)),
        ],
        Location::GlobalSearch { query, .. } => vec![
            ("主页".into(), Location::Home),
            (format!("全盘搜索：{query}"), loc.clone()),
        ],
        Location::Archive {
            archive_path,
            inner_dir,
        } => {
            let mut out = vec![("主页".into(), Location::Home)];
            let name = archive_path
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_else(|| "压缩包".into());
            out.push((
                name,
                Location::Archive {
                    archive_path: archive_path.clone(),
                    inner_dir: String::new(),
                },
            ));
            let mut acc = String::new();
            for part in inner_dir.split('/').filter(|s| !s.is_empty()) {
                if !acc.is_empty() {
                    acc.push('/');
                }
                acc.push_str(part);
                out.push((
                    part.to_owned(),
                    Location::Archive {
                        archive_path: archive_path.clone(),
                        inner_dir: acc.clone(),
                    },
                ));
            }
            out
        }
        Location::Path(path) => {
            let mut out: Vec<(String, Location)> = Vec::new();
            let mut acc = PathBuf::new();
            for comp in path.components() {
                acc.push(comp.as_os_str());
                if matches!(comp, std::path::Component::RootDir) {
                    if let Some(last) = out.last_mut() {
                        if matches!(last.1, Location::Path(_)) {
                            last.1 = Location::Path(acc.clone());
                            continue;
                        }
                    }
                }
                let lbl = comp.as_os_str().to_string_lossy().into_owned();
                let clean = lbl.trim_end_matches('\\');
                let shown = if clean.is_empty() { lbl.clone() } else { clean.to_owned() };
                out.push((shown, Location::Path(acc.clone())));
            }
            if out.is_empty() {
                out.push(("此电脑".into(), Location::Home));
            }
            out
        }
    }
}

const HMOS_MEDIUM_LZMA: &[u8] = include_bytes!("../assets/fonts/HarmonyOS_Sans_SC_Medium.ttf.lzma");

pub fn open_main_window(initial_paths: Vec<PathBuf>) {
    let mut settings = AppSettings::load();
    let app = gpui::Application::with_platform(gpui_platform::current_platform(false));
    app.run(move |cx| {
        if let Ok(mut dec) = lzma_rust2::LzmaReader::new_mem_limit(HMOS_MEDIUM_LZMA, u32::MAX, None) {
            use std::io::Read as _;
            let mut font_bytes = Vec::with_capacity(8_300_000);
            if dec.read_to_end(&mut font_bytes).is_ok() {
                let _ = cx.text_system().add_fonts(vec![
                    std::borrow::Cow::Owned(font_bytes),
                ]);
            }
        }
        let (avail_w, avail_h) = cx
            .primary_display()
            .map(|d| {
                let b = d.visible_bounds();
                (f32::from(b.size.width), f32::from(b.size.height))
            })
            .unwrap_or((1920.0, 1040.0));
        let (w, h) = settings.window.resolve_for_screen(avail_w, avail_h);
        settings.window.width = w;
        settings.window.height = h;
        let bounds = gpui::Bounds::centered(None, size(px(w), px(h)), cx);
        let win_bounds = if settings.window.maximized {
            WindowBounds::Maximized(bounds)
        } else {
            WindowBounds::Windowed(bounds)
        };
        let _ = cx.open_window(
            WindowOptions {
                window_bounds: Some(win_bounds),
                window_decorations: Some(WindowDecorations::Client),
                titlebar: Some(TitlebarOptions {
                    title: Some(SharedString::from("Lumen")),
                    appears_transparent: true,
                    traffic_light_position: None,
                }),
                window_min_size: Some(size(px(760.0), px(500.0))),
                ..Default::default()
            },
            move |window, cx| cx.new(|cx| LumenWindow::new(initial_paths, settings, window, cx)),
        );
    });
    lumen_platform::updater::apply_staged_on_exit();
}
