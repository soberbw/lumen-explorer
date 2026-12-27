use std::path::PathBuf;
use std::time::Duration;

use gpui::{
    AnyElement, Animation, AnimationExt as _, Context, InteractiveElement, IntoElement,
    ParentElement, Styled, Window, div, ease_out_quint, prelude::*, px,
};
use lumen_core::format::{format_exact_bytes, format_size, format_timestamp_full_ms};
use lumen_core::history::Location;
use lumen_core::rename::CaseMode;
use lumen_core::workspace::{Density, ThemeMode};
use lumen_platform::transfer::{ConflictAction, VerifyMode};
use lumen_ui::theme::{FW_MEDIUM, FW_SEMIBOLD, SCALES, ThemePalette, UI_FONT, hex, scaled_px};
use lumen_ui::{ButtonTone, action_button, hairline_h, switch_control, toolbar_chip};

use crate::commands::{COMMANDS, CommandId};
use crate::dialogs::{DialogKind, recompute_batch_rename};
use crate::preview::render_preview_body;
use crate::window::LumenWindow;

pub fn render_active_dialog(
    win: &mut LumenWindow,
    pal: &ThemePalette,
    window: &mut Window,
    cx: &mut Context<LumenWindow>,
) -> Option<AnyElement> {
    let dlg = win.dialog.clone()?;

    let (title, width_px, body) = match dlg {
        DialogKind::QuickLook => {
            let entry_name = win
                .preview
                .target
                .as_ref()
                .map(|e| e.shown_name().to_owned())
                .unwrap_or_else(|| "快速预览".to_owned());
            let prev_cb = cx.listener(|this, _: &gpui::ClickEvent, _w, cx| {
                this.step_quick_look(-1, cx);
            });
            let next_cb = cx.listener(|this, _: &gpui::ClickEvent, _w, cx| {
                this.step_quick_look(1, cx);
            });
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
                Box::new(move |p: &std::path::Path, _w: &mut Window, cx: &mut gpui::App| {
                    let p = p.to_path_buf();
                    ent.update(cx, |this, cx| this.open_external_path(&p, cx));
                }) as Box<dyn Fn(&std::path::Path, &mut Window, &mut gpui::App)>
            };

            let vp_h: f32 = window.viewport_size().height.into();
            let scale_f = (win.services.settings.scale_pct as f32 / 100.0).max(0.5);
            let ql_h = ((vp_h / scale_f) * 0.66).clamp(400.0, 860.0);
            let preview_el = render_preview_body(
                &win.preview,
                pal,
                true,
                Some(ql_h),
                Some(pdf_prev),
                Some(pdf_next),
                Some(open_ext),
            );
            let el = div()
                .flex()
                .flex_col()
                .gap(scaled_px(10.0))
                .child(preview_el)
                .child(
                    div()
                        .flex()
                        .items_center()
                        .justify_between()
                        .pt(scaled_px(2.0))
                        .child(
                            div()
                                .text_size(scaled_px(12.0))
                                .text_color(pal.text_subtle)
                                .child("方向键 ← / → 切换 · 空格或 Esc 关闭"),
                        )
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap(scaled_px(6.0))
                                .child(
                                    action_button("ql-prev", "上一项", ButtonTone::Secondary, false, pal)
                                        .on_click(prev_cb),
                                )
                                .child(
                                    action_button("ql-next", "下一项", ButtonTone::Secondary, false, pal)
                                        .on_click(next_cb),
                                ),
                        ),
                )
                .into_any_element();
            (entry_name, 1020.0, el)
        }

        DialogKind::CommandPalette => {
            let q = win.dialog_inputs.palette_query.read(cx).text().trim().to_ascii_lowercase();
            let filtered: Vec<_> = COMMANDS
                .iter()
                .filter(|c| {
                    q.is_empty()
                        || c.title.to_ascii_lowercase().contains(&q)
                        || c.category.to_ascii_lowercase().contains(&q)
                        || c.shortcut.to_ascii_lowercase().contains(&q)
                        || lumen_core::pinyin::score_name(c.title, &q).is_some()
                })
                .take(14)
                .collect();

            let el = div()
                .flex()
                .flex_col()
                .gap(scaled_px(10.0))
                .child(win.dialog_inputs.palette_query.clone())
                .child(
                    div()
                        .id("palette-list")
                        .max_h(scaled_px(360.0))
                        .overflow_y_scroll()
                        .flex()
                        .flex_col()
                        .gap(scaled_px(2.0))
                        .children(filtered.into_iter().enumerate().map(|(i, cmd)| {
                            let cid = cmd.id;
                            let hover = pal.wash;
                            div()
                                .id(("pal-cmd", i))
                                .h(scaled_px(32.0))
                                .px(scaled_px(10.0))
                                .rounded(scaled_px(6.0))
                                .flex()
                                .items_center()
                                .justify_between()
                                .cursor_pointer()
                                .hover(move |s| s.bg(hover))
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    this.dialog = None;
                                    this.execute_command(cid, window, cx);
                                }))
                                .child(
                                    div()
                                        .flex()
                                        .items_center()
                                        .gap(scaled_px(8.0))
                                        .child(
                                            div()
                                                .text_size(scaled_px(11.0))
                                                .px(scaled_px(6.0))
                                                .py(scaled_px(2.0))
                                                .rounded(scaled_px(4.0))
                                                .bg(pal.wash)
                                                .text_color(pal.text_muted)
                                                .whitespace_nowrap()
                                                .child(cmd.category),
                                        )
                                        .child(
                                            div()
                                                .text_size(scaled_px(13.0))
                                                .text_color(pal.text)
                                                .child(cmd.title),
                                        ),
                                )
                                .when(!cmd.shortcut.is_empty(), |d| {
                                    d.child(
                                        div()
                                            .text_size(scaled_px(11.0))
                                            .font_family(UI_FONT)
                                            .text_color(pal.text_subtle)
                                            .child(cmd.shortcut),
                                    )
                                })
                        })),
                )
                .into_any_element();
            ("命令面板".to_owned(), 540.0, el)
        }

        DialogKind::ConfirmPermanentDelete { paths, summary } => {
            let paths_clone = paths.clone();
            let el = div()
                .flex()
                .flex_col()
                .gap(scaled_px(12.0))
                .child(
                    div()
                        .text_size(scaled_px(13.0))
                        .text_color(pal.text)
                        .child(format!("即将永久删除以下项目，此操作不可撤销：{summary}")),
                )
                .child(
                    div()
                        .id("del-confirm-paths")
                        .max_h(scaled_px(140.0))
                        .overflow_y_scroll()
                        .p(scaled_px(8.0))
                        .rounded(scaled_px(6.0))
                        .bg(pal.input_bg)
                        .flex()
                        .flex_col()
                        .gap(scaled_px(3.0))
                        .children(paths.iter().take(20).map(|p| {
                            div()
                                .text_size(scaled_px(12.0))
                                .text_color(pal.text_muted)
                                .truncate()
                                .child(p.to_string_lossy().into_owned())
                        })),
                )
                .child(
                    div()
                        .flex()
                        .items_center()
                        .justify_end()
                        .gap(scaled_px(8.0))
                        .child(
                            action_button("del-cancel", "取消", ButtonTone::Secondary, false, pal)
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.dialog = None;
                                    cx.notify();
                                })),
                        )
                        .child(
                            action_button("del-confirm", "永久删除", ButtonTone::Danger, false, pal)
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.dialog = None;
                                    this.perform_permanent_delete(paths_clone.clone(), cx);
                                })),
                        ),
                )
                .into_any_element();
            ("确认永久删除".to_owned(), 460.0, el)
        }

        DialogKind::ConfirmEmptyRecycleBin => {
            let el = div()
                .flex()
                .flex_col()
                .gap(scaled_px(14.0))
                .child(
                    div()
                        .text_size(scaled_px(13.0))
                        .text_color(pal.text)
                        .child("清空回收站后，所有回收项目将被永久移除且无法恢复。"),
                )
                .child(
                    div()
                        .flex()
                        .items_center()
                        .justify_end()
                        .gap(scaled_px(8.0))
                        .child(
                            action_button("empty-bin-cancel", "取消", ButtonTone::Secondary, false, pal)
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.dialog = None;
                                    cx.notify();
                                })),
                        )
                        .child(
                            action_button("empty-bin-go", "清空回收站", ButtonTone::Danger, false, pal)
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.dialog = None;
                                    this.perform_empty_recycle_bin(cx);
                                })),
                        ),
                )
                .into_any_element();
            ("清空回收站".to_owned(), 420.0, el)
        }

        DialogKind::NewItem { is_dir, parent } => {
            let parent_clone = parent.clone();
            let el = div()
                .flex()
                .flex_col()
                .gap(scaled_px(12.0))
                .child(
                    div()
                        .text_size(scaled_px(12.0))
                        .text_color(pal.text_muted)
                        .truncate()
                        .child(format!("位置：{}", parent.to_string_lossy())),
                )
                .child(win.dialog_inputs.new_item_name.clone())
                .child(
                    div()
                        .flex()
                        .items_center()
                        .justify_end()
                        .gap(scaled_px(8.0))
                        .child(
                            action_button("new-cancel", "取消", ButtonTone::Secondary, false, pal)
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.dialog = None;
                                    cx.notify();
                                })),
                        )
                        .child(
                            action_button("new-ok", "创建", ButtonTone::Primary, false, pal)
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    let name = this.dialog_inputs.new_item_name.read(cx).text().trim().to_owned();
                                    this.dialog = None;
                                    this.create_new_entry(&parent_clone, &name, is_dir, cx);
                                })),
                        ),
                )
                .into_any_element();
            (
                if is_dir { "新建文件夹" } else { "新建文本文档" }.to_owned(),
                430.0,
                el,
            )
        }

        DialogKind::SaveWorkspace => {
            let el = div()
                .flex()
                .flex_col()
                .gap(scaled_px(12.0))
                .child(
                    div()
                        .text_size(scaled_px(12.0))
                        .text_color(pal.text_muted)
                        .child(format!("将保存当前 {} 个标签页及双窗格布局，方便随时一键恢复。", win.tabs.len())),
                )
                .child(win.dialog_inputs.workspace_name.clone())
                .child(
                    div()
                        .flex()
                        .items_center()
                        .justify_end()
                        .gap(scaled_px(8.0))
                        .child(
                            action_button("ws-cancel", "取消", ButtonTone::Secondary, false, pal)
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.dialog = None;
                                    cx.notify();
                                })),
                        )
                        .child(
                            action_button("ws-save", "保存工作区", ButtonTone::Primary, false, pal)
                                .on_click(cx.listener(|this, _, _, cx| {
                                    let name = this.dialog_inputs.workspace_name.read(cx).text().trim().to_owned();
                                    this.dialog = None;
                                    this.save_current_workspace(&name, cx);
                                })),
                        ),
                )
                .into_any_element();
            ("保存工作区".to_owned(), 420.0, el)
        }

        DialogKind::Properties {
            entry,
            sha256,
            hashing,
            lockers,
            dir_files,
            dir_folders,
            dir_bytes,
        } => {
            let p_hash = entry.path.clone();
            let p_sys = entry.path.clone();
            let ro = entry.attrs & lumen_core::attrs::READONLY != 0;
            let hid = entry.attrs & lumen_core::attrs::HIDDEN != 0;

            let size_text = if entry.is_dir() {
                match (dir_bytes, dir_files, dir_folders) {
                    (Some(b), Some(f), Some(d)) => {
                        format!("{} ({}) · {d} 个文件夹, {f} 个文件", format_size(b), format_exact_bytes(b))
                    }
                    _ => "正在统计目录占用…".to_owned(),
                }
            } else {
                format!("{} ({})", format_size(entry.size), format_exact_bytes(entry.size))
            };

            let rows = [
                ("名称", entry.shown_name().to_owned()),
                ("类型", entry.category.label_zh().to_owned()),
                ("路径", entry.path.to_string_lossy().into_owned()),
                ("大小", size_text),
                ("修改时间", format_timestamp_full_ms(entry.modified_ms)),
                ("创建时间", format_timestamp_full_ms(entry.created_ms)),
            ];

            let el = div()
                .flex()
                .flex_col()
                .gap(scaled_px(10.0))
                .children(rows.into_iter().map(|(k, v)| {
                    div()
                        .flex()
                        .items_start()
                        .gap(scaled_px(10.0))
                        .text_size(scaled_px(13.0))
                        .child(div().w(scaled_px(76.0)).flex_shrink_0().text_color(pal.text_subtle).child(k))
                        .child(div().min_w_0().flex_1().text_color(pal.text).child(v))
                }))
                .child(hairline_h(pal))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(scaled_px(16.0))
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap(scaled_px(8.0))
                                .child(div().text_size(scaled_px(13.0)).text_color(pal.text).child("只读"))
                                .child(switch_control("prop-ro", ro, pal).on_click(cx.listener(|this, _, _, cx| {
                                    this.toggle_prop_attr(lumen_core::attrs::READONLY, cx);
                                }))),
                        )
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap(scaled_px(8.0))
                                .child(div().text_size(scaled_px(13.0)).text_color(pal.text).child("隐藏"))
                                .child(switch_control("prop-hid", hid, pal).on_click(cx.listener(|this, _, _, cx| {
                                    this.toggle_prop_attr(lumen_core::attrs::HIDDEN, cx);
                                }))),
                        ),
                )
                .when(!entry.is_dir(), |d| {
                    d.child(
                        div()
                            .flex()
                            .items_center()
                            .justify_between()
                            .gap(scaled_px(8.0))
                            .p(scaled_px(8.0))
                            .rounded(scaled_px(6.0))
                            .bg(pal.input_bg)
                            .child(
                                div()
                                    .min_w_0()
                                    .flex_1()
                                    .text_size(scaled_px(12.0))
                                    .font_family(UI_FONT)
                                    .text_color(pal.text_muted)
                                    .truncate()
                                    .child(if hashing {
                                        "正在计算 SHA-256…".to_owned()
                                    } else {
                                        sha256.clone().unwrap_or_else(|| "SHA-256：点击右侧按钮按需校验".to_owned())
                                    }),
                            )
                            .child(
                                action_button("prop-sha", "计算 SHA-256", ButtonTone::Secondary, hashing, pal)
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.compute_prop_sha256(p_hash.clone(), cx);
                                    })),
                            ),
                    )
                })
                .when(!lockers.is_empty(), |d| {
                    d.child(
                        div()
                            .p(scaled_px(8.0))
                            .rounded(scaled_px(6.0))
                            .bg(pal.danger_soft)
                            .text_size(scaled_px(12.0))
                            .text_color(pal.danger)
                            .child(format!(
                                "占用进程：{}",
                                lockers
                                    .iter()
                                    .map(|(pid, name)| format!("{name} (PID {pid})"))
                                    .collect::<Vec<_>>()
                                    .join("、")
                            )),
                    )
                })
                .child(
                    div()
                        .flex()
                        .items_center()
                        .justify_between()
                        .pt(scaled_px(4.0))
                        .child(
                            action_button("prop-win", "打开 Windows 原生属性", ButtonTone::Secondary, false, pal)
                                .on_click(move |_, _, _| {
                                    let _ = lumen_platform::shell::show_windows_properties(&p_sys);
                                }),
                        )
                        .child(
                            action_button("prop-close", "完成", ButtonTone::Primary, false, pal)
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.dialog = None;
                                    cx.notify();
                                })),
                        ),
                )
                .into_any_element();
            (format!("属性 · {}", entry.shown_name()), 540.0, el)
        }

        DialogKind::BatchRename {
            parent,
            tab,
            include_ext,
            case_insensitive,
            use_regex,
            case_mode,
            preview,
            error_msg,
            ..
        } => {
            let has_issue = preview.iter().any(|p| p.issue.is_some());
            let changed_count = preview.iter().filter(|p| p.changed).count();
            let can_apply = !has_issue && changed_count > 0;

            let tabs = ["查找替换", "编号模板", "大小写", "前后缀"];
            let mode_controls = match tab {
                0 => div()
                    .flex()
                    .flex_col()
                    .gap(scaled_px(8.0))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(scaled_px(8.0))
                            .child(div().w(scaled_px(180.0)).flex_1().child(win.dialog_inputs.rename_find.clone()))
                            .child(div().w(scaled_px(180.0)).flex_1().child(win.dialog_inputs.rename_replace.clone())),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(scaled_px(8.0))
                            .child(toolbar_chip("br-ci", "忽略大小写", case_insensitive, pal).on_click(cx.listener(|this, _, _, cx| {
                                if let Some(DialogKind::BatchRename { case_insensitive, .. }) = &mut this.dialog {
                                    *case_insensitive = !*case_insensitive;
                                }
                                if let Some(mut d) = this.dialog.take() {
                                    recompute_batch_rename(&mut d, &this.dialog_inputs, cx);
                                    this.dialog = Some(d);
                                }
                                cx.notify();
                            })))
                            .child(toolbar_chip("br-re", "正则表达式", use_regex, pal).on_click(cx.listener(|this, _, _, cx| {
                                if let Some(DialogKind::BatchRename { use_regex, .. }) = &mut this.dialog {
                                    *use_regex = !*use_regex;
                                }
                                if let Some(mut d) = this.dialog.take() {
                                    recompute_batch_rename(&mut d, &this.dialog_inputs, cx);
                                    this.dialog = Some(d);
                                }
                                cx.notify();
                            }))),
                    )
                    .into_any_element(),
                1 => div()
                    .flex()
                    .flex_col()
                    .gap(scaled_px(6.0))
                    .child(win.dialog_inputs.rename_pattern.clone())
                    .child(
                        div()
                            .text_size(scaled_px(11.0))
                            .text_color(pal.text_subtle)
                            .child("支持变量：{name} 原名称 · {n} / {n:03} 序号 · {date} 修改日期 · {today} 今天"),
                    )
                    .into_any_element(),
                2 => div()
                    .flex()
                    .items_center()
                    .gap(scaled_px(8.0))
                    .child(toolbar_chip("br-cl", "全小写", case_mode == CaseMode::Lower, pal).on_click(cx.listener(|this, _, _, cx| {
                        if let Some(DialogKind::BatchRename { case_mode, .. }) = &mut this.dialog {
                            *case_mode = CaseMode::Lower;
                        }
                        if let Some(mut d) = this.dialog.take() {
                            recompute_batch_rename(&mut d, &this.dialog_inputs, cx);
                            this.dialog = Some(d);
                        }
                        cx.notify();
                    })))
                    .child(toolbar_chip("br-cu", "全大写", case_mode == CaseMode::Upper, pal).on_click(cx.listener(|this, _, _, cx| {
                        if let Some(DialogKind::BatchRename { case_mode, .. }) = &mut this.dialog {
                            *case_mode = CaseMode::Upper;
                        }
                        if let Some(mut d) = this.dialog.take() {
                            recompute_batch_rename(&mut d, &this.dialog_inputs, cx);
                            this.dialog = Some(d);
                        }
                        cx.notify();
                    })))
                    .child(toolbar_chip("br-ct", "首字母大写", case_mode == CaseMode::Title, pal).on_click(cx.listener(|this, _, _, cx| {
                        if let Some(DialogKind::BatchRename { case_mode, .. }) = &mut this.dialog {
                            *case_mode = CaseMode::Title;
                        }
                        if let Some(mut d) = this.dialog.take() {
                            recompute_batch_rename(&mut d, &this.dialog_inputs, cx);
                            this.dialog = Some(d);
                        }
                        cx.notify();
                    })))
                    .into_any_element(),
                _ => div()
                    .flex()
                    .items_center()
                    .gap(scaled_px(8.0))
                    .child(div().flex_1().child(win.dialog_inputs.rename_prefix.clone()))
                    .child(div().flex_1().child(win.dialog_inputs.rename_suffix.clone()))
                    .into_any_element(),
            };

            let el = div()
                .flex()
                .flex_col()
                .gap(scaled_px(10.0))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .justify_between()
                        .gap(scaled_px(8.0))
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap(scaled_px(6.0))
                                .children(tabs.into_iter().enumerate().map(|(i, lbl)| {
                                    toolbar_chip(("br-tab", i), lbl, tab == i, pal).on_click(cx.listener(
                                        move |this, _, _, cx| {
                                            if let Some(DialogKind::BatchRename { tab, .. }) = &mut this.dialog {
                                                *tab = i;
                                            }
                                            if let Some(mut d) = this.dialog.take() {
                                                recompute_batch_rename(&mut d, &this.dialog_inputs, cx);
                                                this.dialog = Some(d);
                                            }
                                            cx.notify();
                                        },
                                    ))
                                })),
                        )
                        .child(
                            toolbar_chip("br-ext", "包含扩展名", include_ext, pal).on_click(cx.listener(
                                |this, _, _, cx| {
                                    if let Some(DialogKind::BatchRename { include_ext, .. }) = &mut this.dialog {
                                        *include_ext = !*include_ext;
                                    }
                                    if let Some(mut d) = this.dialog.take() {
                                        recompute_batch_rename(&mut d, &this.dialog_inputs, cx);
                                        this.dialog = Some(d);
                                    }
                                    cx.notify();
                                },
                            )),
                        ),
                )
                .child(mode_controls)
                .child(
                    div()
                        .id("br-preview-table")
                        .max_h(scaled_px(250.0))
                        .overflow_y_scroll()
                        .rounded(scaled_px(6.0))
                        .border_1()
                        .border_color(pal.line)
                        .bg(pal.surface)
                        .flex()
                        .flex_col()
                        .children(preview.iter().map(|item| {
                            div()
                                .px(scaled_px(10.0))
                                .py(scaled_px(6.0))
                                .border_b_1()
                                .border_color(pal.line)
                                .flex()
                                .items_center()
                                .justify_between()
                                .gap(scaled_px(10.0))
                                .text_size(scaled_px(12.0))
                                .child(div().flex_1().truncate().text_color(pal.text_muted).child(item.old_name.clone()))
                                .child(div().text_color(pal.text_subtle).child("→"))
                                .child(
                                    div()
                                        .flex_1()
                                        .truncate()
                                        .text_color(if item.issue.is_some() {
                                            pal.danger
                                        } else if item.changed {
                                            pal.accent
                                        } else {
                                            pal.text_subtle
                                        })
                                        .child(
                                            item.issue
                                                .as_ref()
                                                .map(|e| format!("{} ({})", item.new_name, e.message_zh()))
                                                .unwrap_or_else(|| item.new_name.clone()),
                                        ),
                                )
                        })),
                )
                .when_some(error_msg, |d, err| {
                    d.child(div().text_size(scaled_px(12.0)).text_color(pal.danger).child(err))
                })
                .child(
                    div()
                        .flex()
                        .items_center()
                        .justify_between()
                        .child(
                            div()
                                .text_size(scaled_px(12.0))
                                .text_color(pal.text_muted)
                                .child(format!("共 {} 项，预计修改 {} 项", preview.len(), changed_count)),
                        )
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap(scaled_px(8.0))
                                .child(
                                    action_button("br-cancel", "取消", ButtonTone::Secondary, false, pal)
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            this.dialog = None;
                                            cx.notify();
                                        })),
                                )
                                .child(
                                    action_button("br-apply", "执行重命名", ButtonTone::Primary, !can_apply, pal)
                                        .when(can_apply, |b| {
                                            let p_dir = parent.clone();
                                            let pv = preview.clone();
                                            b.on_click(cx.listener(move |this, _, _, cx| {
                                                this.execute_batch_rename(&p_dir, &pv, cx);
                                            }))
                                        }),
                                ),
                        ),
                )
                .into_any_element();
            (format!("批量重命名 ({} 项)", preview.len()), 640.0, el)
        }

        DialogKind::Conflict {
            op,
            sources,
            dest_dir,
            conflicts,
        } => {
            let el = div()
                .flex()
                .flex_col()
                .gap(scaled_px(12.0))
                .child(
                    div()
                        .text_size(scaled_px(13.0))
                        .text_color(pal.text)
                        .child(format!("目标目录中已有 {} 个同名文件，请选择处理方式：", conflicts.len())),
                )
                .child(
                    div()
                        .id("conflict-list")
                        .max_h(scaled_px(210.0))
                        .overflow_y_scroll()
                        .rounded(scaled_px(6.0))
                        .bg(pal.input_bg)
                        .p(scaled_px(8.0))
                        .flex()
                        .flex_col()
                        .gap(scaled_px(6.0))
                        .children(conflicts.iter().take(40).map(|c| {
                            let name = c.src.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
                            div()
                                .flex()
                                .items_center()
                                .justify_between()
                                .text_size(scaled_px(12.0))
                                .child(div().truncate().text_color(pal.text).child(name))
                                .child(
                                    div()
                                        .flex_shrink_0()
                                        .text_color(pal.text_muted)
                                        .child(format!("源 {} → 目标 {}", format_size(c.src_size), format_size(c.dst_size))),
                                )
                        })),
                )
                .child(
                    div()
                        .flex()
                        .items_center()
                        .justify_end()
                        .gap(scaled_px(8.0))
                        .child(
                            action_button("cf-cancel", "取消", ButtonTone::Ghost, false, pal)
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.dialog = None;
                                    cx.notify();
                                })),
                        )
                        .child(
                            action_button("cf-skip", "跳过冲突", ButtonTone::Secondary, false, pal)
                                .on_click(cx.listener({
                                    let srcs = sources.clone();
                                    let dst = dest_dir.clone();
                                    move |this, _, _, cx| {
                                        this.dialog = None;
                                        this.start_transfer_with_resolution(op, srcs.clone(), dst.clone(), ConflictAction::Skip, cx);
                                    }
                                })),
                        )
                        .child(
                            action_button("cf-both", "保留两者", ButtonTone::Secondary, false, pal)
                                .on_click(cx.listener({
                                    let srcs = sources.clone();
                                    let dst = dest_dir.clone();
                                    move |this, _, _, cx| {
                                        this.dialog = None;
                                        this.start_transfer_with_resolution(op, srcs.clone(), dst.clone(), ConflictAction::KeepBoth, cx);
                                    }
                                })),
                        )
                        .child(
                            action_button("cf-replace", "安全替换", ButtonTone::Primary, false, pal)
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.dialog = None;
                                    this.start_transfer_with_resolution(op, sources.clone(), dest_dir.clone(), ConflictAction::Replace, cx);
                                })),
                        ),
                )
                .into_any_element();
            ("文件冲突处理".to_owned(), 540.0, el)
        }

        DialogKind::SpaceAnalyzer {
            root,
            loading,
            report,
            rects,
        } => {
            let block_colors = [
                0x2563EB, 0x0D9488, 0xD97706, 0x7C3AED, 0xE11D48, 0x0284C7, 0x16A34A, 0xEA580C,
            ];
            let el = div()
                .flex()
                .flex_col()
                .gap(scaled_px(10.0))
                .child(
                    div()
                        .text_size(scaled_px(12.0))
                        .text_color(pal.text_muted)
                        .truncate()
                        .child(format!("分析目录：{}", root.to_string_lossy())),
                )
                .when(loading, |d| {
                    d.child(
                        div()
                            .h(scaled_px(180.0))
                            .flex()
                            .items_center()
                            .justify_center()
                            .text_size(scaled_px(13.0))
                            .text_color(pal.text_muted)
                            .child("正在并行扫描目录大小与大文件…"),
                    )
                })
                .when_some(report, |d, rep| {
                    let top_list = rep.top_entries.clone();
                    let largest = rep.largest_files.clone();
                    d.child(
                        div()
                            .text_size(scaled_px(13.0))
                            .font_weight(FW_MEDIUM)
                            .text_color(pal.text)
                            .child(format!(
                                "总计：{} · {} 个文件 · {} 个子目录",
                                format_size(rep.total_bytes),
                                rep.total_files,
                                rep.total_folders
                            )),
                    )
                    .child(
                        div()
                            .relative()
                            .w(gpui::px(700.0))
                            .h(gpui::px(180.0))
                            .rounded(scaled_px(8.0))
                            .overflow_hidden()
                            .bg(pal.input_bg)
                            .children(rects.iter().enumerate().filter(|(_, r)| r.w >= 4.0 && r.h >= 4.0).map(|(i, r)| {
                                let node = &top_list[i];
                                let col = hex(block_colors[i % block_colors.len()]);
                                let p_nav = node.path.clone();
                                let is_dir = node.is_dir;
                                div()
                                    .id(("tmap", i))
                                    .absolute()
                                    .left(gpui::px(r.x))
                                    .top(gpui::px(r.y))
                                    .w(gpui::px((r.w - 2.0).max(2.0)))
                                    .h(gpui::px((r.h - 2.0).max(2.0)))
                                    .bg(col.opacity(0.84))
                                    .rounded(gpui::px(4.0))
                                    .p(gpui::px(4.0))
                                    .overflow_hidden()
                                    .cursor_pointer()
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.dialog = None;
                                        if is_dir {
                                            this.navigate_active(Location::Path(p_nav.clone()), true, cx);
                                        } else if let Some(par) = p_nav.parent() {
                                            this.navigate_active(Location::Path(par.to_path_buf()), true, cx);
                                        }
                                    }))
                                    .when(r.w >= 58.0 && r.h >= 24.0, |b| {
                                        b.child(
                                            div()
                                                .text_size(gpui::px(11.0))
                                                .text_color(hex(0xFFFFFF))
                                                .truncate()
                                                .child(format!("{} ({})", node.name, format_size(node.size))),
                                        )
                                    })
                            })),
                    )
                    .child(
                        div()
                            .flex()
                            .gap(scaled_px(12.0))
                            .child(
                                div()
                                    .flex_1()
                                    .flex()
                                    .flex_col()
                                    .gap(scaled_px(4.0))
                                    .child(div().text_size(scaled_px(12.0)).font_weight(FW_SEMIBOLD).text_color(pal.text_muted).child("空间占用排行"))
                                    .child(
                                        div()
                                            .id("sa-top")
                                            .max_h(scaled_px(160.0))
                                            .overflow_y_scroll()
                                            .flex()
                                            .flex_col()
                                            .gap(scaled_px(3.0))
                                            .children(top_list.into_iter().take(20).enumerate().map(|(i, n)| {
                                                let p = n.path.clone();
                                                let is_d = n.is_dir;
                                                let hover = pal.wash;
                                                div()
                                                    .id(("sa-n", i))
                                                    .px(scaled_px(6.0))
                                                    .py(scaled_px(4.0))
                                                    .rounded(scaled_px(4.0))
                                                    .flex()
                                                    .items_center()
                                                    .justify_between()
                                                    .text_size(scaled_px(12.0))
                                                    .cursor_pointer()
                                                    .hover(move |s| s.bg(hover))
                                                    .on_click(cx.listener(move |this, _, _, cx| {
                                                        this.dialog = None;
                                                        let target = if is_d { p.clone() } else { p.parent().map_or(p.clone(), PathBuf::from) };
                                                        this.navigate_active(Location::Path(target), true, cx);
                                                    }))
                                                    .child(div().truncate().text_color(pal.text).child(n.name))
                                                    .child(div().flex_shrink_0().text_color(pal.text_muted).child(format_size(n.size)))
                                            })),
                                    ),
                            )
                            .child(
                                div()
                                    .flex_1()
                                    .flex()
                                    .flex_col()
                                    .gap(scaled_px(4.0))
                                    .child(div().text_size(scaled_px(12.0)).font_weight(FW_SEMIBOLD).text_color(pal.text_muted).child("最大文件 Top 20"))
                                    .child(
                                        div()
                                            .id("sa-big")
                                            .max_h(scaled_px(160.0))
                                            .overflow_y_scroll()
                                            .flex()
                                            .flex_col()
                                            .gap(scaled_px(3.0))
                                            .children(largest.into_iter().enumerate().map(|(i, n)| {
                                                let p = n.path.clone();
                                                let hover = pal.wash;
                                                div()
                                                    .id(("sa-b", i))
                                                    .px(scaled_px(6.0))
                                                    .py(scaled_px(4.0))
                                                    .rounded(scaled_px(4.0))
                                                    .flex()
                                                    .items_center()
                                                    .justify_between()
                                                    .text_size(scaled_px(12.0))
                                                    .cursor_pointer()
                                                    .hover(move |s| s.bg(hover))
                                                    .on_click(cx.listener(move |this, _, _, cx| {
                                                        this.dialog = None;
                                                        if let Some(par) = p.parent() {
                                                            this.navigate_active(Location::Path(par.to_path_buf()), true, cx);
                                                        }
                                                    }))
                                                    .child(div().truncate().text_color(pal.text).child(n.name))
                                                    .child(div().flex_shrink_0().text_color(pal.text_muted).child(format_size(n.size)))
                                            })),
                                    ),
                            ),
                    )
                })
                .into_any_element();
            ("磁盘空间分析".to_owned(), 748.0, el)
        }

        DialogKind::DuplicateFinder {
            root,
            loading,
            groups,
            empty_folders,
            selected_for_bin,
        } => {
            let sel_count = selected_for_bin.len();
            let el = div()
                .flex()
                .flex_col()
                .gap(scaled_px(10.0))
                .child(
                    div()
                        .text_size(scaled_px(12.0))
                        .text_color(pal.text_muted)
                        .child(format!(
                            "目录：{} · 重复文件严格通过大小 + 首尾指纹 + 全文 SHA-256 三段校验，绝不自动删除",
                            root.to_string_lossy()
                        )),
                )
                .when(loading, |d| {
                    d.child(
                        div()
                            .h(scaled_px(160.0))
                            .flex()
                            .items_center()
                            .justify_center()
                            .text_size(scaled_px(13.0))
                            .text_color(pal.text_muted)
                            .child("正在计算哈希并检测空文件夹…"),
                    )
                })
                .when(!loading, |d| {
                    d.child(
                        div()
                            .id("dup-scroll")
                            .max_h(scaled_px(290.0))
                            .overflow_y_scroll()
                            .flex()
                            .flex_col()
                            .gap(scaled_px(8.0))
                            .when(groups.is_empty() && empty_folders.is_empty(), |x| {
                                x.child(
                                    div()
                                        .p(scaled_px(18.0))
                                        .text_size(scaled_px(13.0))
                                        .text_color(pal.text_muted)
                                        .child("未发现重复文件或空文件夹"),
                                )
                            })
                            .children(groups.iter().enumerate().map(|(gi, g)| {
                                div()
                                    .p(scaled_px(8.0))
                                    .rounded(scaled_px(6.0))
                                    .bg(pal.input_bg)
                                    .flex()
                                    .flex_col()
                                    .gap(scaled_px(4.0))
                                    .child(
                                        div()
                                            .text_size(scaled_px(12.0))
                                            .font_weight(FW_SEMIBOLD)
                                            .text_color(pal.text)
                                            .child(format!(
                                                "组 #{} · 单文件 {} · {} 份 · SHA256 {}…",
                                                gi + 1,
                                                format_size(g.size),
                                                g.paths.len(),
                                                &g.hash_hex[..12.min(g.hash_hex.len())]
                                            )),
                                    )
                                    .children(g.paths.iter().enumerate().map(|(pi, p)| {
                                        let checked = selected_for_bin.contains(p);
                                        let p_tog = p.clone();
                                        div()
                                            .id(("dup-p", gi * 100 + pi))
                                            .px(scaled_px(6.0))
                                            .py(scaled_px(3.0))
                                            .rounded(scaled_px(4.0))
                                            .flex()
                                            .items_center()
                                            .gap(scaled_px(8.0))
                                            .cursor_pointer()
                                            .bg(if checked { pal.selection } else { pal.surface.opacity(0.0) })
                                            .on_click(cx.listener(move |this, _, _, cx| {
                                                if let Some(DialogKind::DuplicateFinder { selected_for_bin, .. }) = &mut this.dialog {
                                                    if !selected_for_bin.remove(&p_tog) {
                                                        selected_for_bin.insert(p_tog.clone());
                                                    }
                                                }
                                                cx.notify();
                                            }))
                                            .child(div().text_size(scaled_px(12.0)).text_color(pal.accent).child(if checked { "☑" } else { "☐" }))
                                            .child(div().min_w_0().flex_1().truncate().text_size(scaled_px(12.0)).text_color(pal.text_muted).child(p.to_string_lossy().into_owned()))
                                    }))
                            }))
                            .when(!empty_folders.is_empty(), |x| {
                                x.child(
                                    div()
                                        .p(scaled_px(8.0))
                                        .rounded(scaled_px(6.0))
                                        .bg(pal.input_bg)
                                        .flex()
                                        .flex_col()
                                        .gap(scaled_px(4.0))
                                        .child(
                                            div()
                                                .text_size(scaled_px(12.0))
                                                .font_weight(FW_SEMIBOLD)
                                                .text_color(pal.text)
                                                .child(format!("空文件夹 ({} 个)", empty_folders.len())),
                                        )
                                        .children(empty_folders.iter().enumerate().take(40).map(|(ei, p)| {
                                            let checked = selected_for_bin.contains(p);
                                            let p_tog = p.clone();
                                            div()
                                                .id(("emp-p", ei))
                                                .px(scaled_px(6.0))
                                                .py(scaled_px(3.0))
                                                .rounded(scaled_px(4.0))
                                                .flex()
                                                .items_center()
                                                .gap(scaled_px(8.0))
                                                .cursor_pointer()
                                                .bg(if checked { pal.selection } else { pal.surface.opacity(0.0) })
                                                .on_click(cx.listener(move |this, _, _, cx| {
                                                    if let Some(DialogKind::DuplicateFinder { selected_for_bin, .. }) = &mut this.dialog {
                                                        if !selected_for_bin.remove(&p_tog) {
                                                            selected_for_bin.insert(p_tog.clone());
                                                        }
                                                    }
                                                    cx.notify();
                                                }))
                                                .child(div().text_size(scaled_px(12.0)).text_color(pal.accent).child(if checked { "☑" } else { "☐" }))
                                                .child(div().min_w_0().flex_1().truncate().text_size(scaled_px(12.0)).text_color(pal.text_muted).child(p.to_string_lossy().into_owned()))
                                        })),
                                )
                            }),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_between()
                            .child(
                                div().text_size(scaled_px(12.0)).text_color(pal.text_muted).child(format!("已勾选 {sel_count} 项")),
                            )
                            .child(
                                action_button(
                                    "dup-recycle",
                                    format!("移入回收站 ({sel_count})"),
                                    ButtonTone::Danger,
                                    sel_count == 0,
                                    pal,
                                )
                                .when(sel_count > 0, |b| {
                                    let list: Vec<PathBuf> = selected_for_bin.iter().cloned().collect();
                                    b.on_click(cx.listener(move |this, _, _, cx| {
                                        this.dialog = None;
                                        this.recycle_paths(list.clone(), cx);
                                    }))
                                }),
                            ),
                    )
                })
                .into_any_element();
            ("重复文件与空文件夹".to_owned(), 680.0, el)
        }

        DialogKind::TransferCenter => {
            let jobs = &win.services.jobs;
            let el = div()
                .flex()
                .flex_col()
                .gap(scaled_px(10.0))
                .child(
                    div()
                        .id("tx-list")
                        .max_h(scaled_px(320.0))
                        .overflow_y_scroll()
                        .flex()
                        .flex_col()
                        .gap(scaled_px(8.0))
                        .when(jobs.is_empty(), |d| {
                            d.child(
                                div()
                                    .p(scaled_px(20.0))
                                    .text_size(scaled_px(13.0))
                                    .text_color(pal.text_muted)
                                    .child("当前没有正在运行或历史传输任务"),
                            )
                        })
                        .children(jobs.iter().rev().map(|j| {
                            let done_b = j.ctrl.done_bytes.load(std::sync::atomic::Ordering::Relaxed);
                            let pct = if j.total_bytes > 0 {
                                ((done_b as f64 / j.total_bytes as f64) * 100.0).min(100.0)
                            } else if j.finished {
                                100.0
                            } else {
                                0.0
                            };
                            let paused = j.ctrl.paused.load(std::sync::atomic::Ordering::Relaxed);
                            let cancelled = j.ctrl.cancelled.load(std::sync::atomic::Ordering::Relaxed);
                            let errs = j.ctrl.errors.lock().clone();
                            let op_lbl = match j.op {
                                lumen_platform::transfer::TransferOp::Copy => "复制",
                                lumen_platform::transfer::TransferOp::Move => "移动",
                            };
                            let elapsed_s = j.started_at.elapsed().as_secs_f64().max(0.05);
                            let mb_s = (done_b as f64 / (1024.0 * 1024.0)) / elapsed_s;
                            let ctrl = j.ctrl.clone();
                            let ctrl2 = j.ctrl.clone();
                            div()
                                .p(scaled_px(10.0))
                                .rounded(scaled_px(8.0))
                                .bg(pal.input_bg)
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
                                                .min_w_0()
                                                .flex_1()
                                                .truncate()
                                                .text_size(scaled_px(13.0))
                                                .font_weight(FW_MEDIUM)
                                                .text_color(pal.text)
                                                .child(format!("[{op_lbl} {} 项] {}", j.total_files, j.title)),
                                        )
                                        .child(div().flex_shrink_0().text_size(scaled_px(12.0)).text_color(pal.text_muted).child(if cancelled {
                                            "已取消".to_owned()
                                        } else if j.finished {
                                            format!("已完成 · {:.1} MB/s", mb_s)
                                        } else if paused {
                                            "已暂停".to_owned()
                                        } else {
                                            format!("{pct:.0}% · {:.1} MB/s", mb_s)
                                        })),
                                )
                                .child(
                                    div()
                                        .w_full()
                                        .h(gpui::px(6.0))
                                        .rounded_full()
                                        .bg(pal.wash_strong)
                                        .overflow_hidden()
                                        .child(
                                            div()
                                                .h_full()
                                                .w(gpui::relative((pct / 100.0) as f32))
                                                .bg(if !errs.is_empty() { pal.danger } else { pal.accent }),
                                        ),
                                )
                                .when(!j.finished, |d| {
                                    d.child(
                                        div()
                                            .flex()
                                            .items_center()
                                            .justify_end()
                                            .gap(scaled_px(6.0))
                                            .child(
                                                action_button(("tx-p", j.id), if paused { "继续" } else { "暂停" }, ButtonTone::Secondary, false, pal)
                                                    .on_click(cx.listener(move |_, _, _, cx| {
                                                        let cur = ctrl.paused.load(std::sync::atomic::Ordering::Relaxed);
                                                        ctrl.paused.store(!cur, std::sync::atomic::Ordering::Relaxed);
                                                        cx.notify();
                                                    })),
                                            )
                                            .child(
                                                action_button(("tx-c", j.id), "取消", ButtonTone::Danger, false, pal)
                                                    .on_click(cx.listener(move |_, _, _, cx| {
                                                        ctrl2.cancelled.store(true, std::sync::atomic::Ordering::Relaxed);
                                                        cx.notify();
                                                    })),
                                            ),
                                    )
                                })
                                .when(!errs.is_empty(), |d| {
                                    d.child(div().text_size(scaled_px(11.0)).text_color(pal.danger).child(errs.join("；")))
                                })
                        })),
                )
                .into_any_element();
            ("文件传输中心".to_owned(), 540.0, el)
        }

        DialogKind::Settings => {
            let s = &win.services.settings;
            let idx_stats = win.services.index.stats();
            let is_default_exp = lumen_platform::shell::is_registered_as_default_explorer();
            let el = div()
                .flex()
                .flex_col()
                .gap(scaled_px(4.0))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .justify_between()
                        .child(div().text_size(scaled_px(13.0)).font_weight(FW_SEMIBOLD).text_color(pal.text).child("设为默认文件夹与磁盘打开程序（仅当前用户，可随时还原）"))
                        .child(switch_control("st-defexp", is_default_exp, pal).on_click(cx.listener(move |this, _, _, cx| {
                            let target = !is_default_exp;
                            match lumen_platform::shell::set_default_explorer(target) {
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
                        }))),
                )
                .child(
                    div()
                        .flex()
                        .items_center()
                        .justify_between()
                        .child(
                            div()
                                .text_size(scaled_px(13.0))
                                .text_color(pal.text)
                                .child("在系统「打开 / 保存」弹窗旁显示快捷跳转栏 (Ctrl+G)"),
                        )
                        .child(switch_control("st-dlgjump", s.dialog_quick_jump, pal).on_click(
                            cx.listener(|this, _, _, cx| {
                                let next = !this.services.settings.dialog_quick_jump;
                                this.services.settings.dialog_quick_jump = next;
                                let _ = this.services.settings.save();
                                this.sync_dialog_jump_snapshot();
                                this.push_toast(
                                    if next {
                                        "已开启弹窗快捷跳转（系统保存/打开窗可按 Ctrl+G 或点击直达当前目录）"
                                    } else {
                                        "已关闭系统弹窗快捷跳转"
                                    },
                                    cx,
                                );
                                cx.notify();
                            }),
                        )),
                )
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
                                .text_size(scaled_px(13.0))
                                .text_color(pal.text)
                                .child("自动无感更新（后台静默下载，关闭或下次启动生效）"),
                        )
                        .child({
                            let st = win.services.updater.status();
                            let ready_ver = match &st {
                                lumen_platform::updater::UpdateStatus::ReadyToApply { version } => {
                                    Some(version.clone())
                                }
                                _ => None,
                            };
                            let status_txt = match st {
                                lumen_platform::updater::UpdateStatus::Checking => {
                                    "检查中…".to_owned()
                                }
                                lumen_platform::updater::UpdateStatus::Downloading { version } => {
                                    format!("下载中 v{version}…")
                                }
                                lumen_platform::updater::UpdateStatus::ReadyToApply { version } => {
                                    format!("立即切换 v{version}")
                                }
                                lumen_platform::updater::UpdateStatus::UpToDate => {
                                    format!("v{} 已是最新", lumen_platform::updater::CURRENT_VERSION)
                                }
                                _ => format!("v{}", lumen_platform::updater::CURRENT_VERSION),
                            };
                            div()
                                .flex()
                                .items_center()
                                .gap(scaled_px(8.0))
                                .child(
                                    div()
                                        .id("st-upd-act")
                                        .text_size(scaled_px(11.5))
                                        .whitespace_nowrap()
                                        .text_color(if ready_ver.is_some() {
                                            pal.accent
                                        } else {
                                            pal.text_subtle
                                        })
                                        .when(ready_ver.is_some(), |d| {
                                            d.cursor_pointer().on_click(cx.listener(|this, _, _, _| {
                                                this.save_session();
                                                lumen_platform::updater::restart_with_staged_update();
                                            }))
                                        })
                                        .child(status_txt),
                                )
                                .child(switch_control("st-autoupd", s.auto_update, pal).on_click(
                                    cx.listener(|this, _, _, cx| {
                                        let next = !this.services.settings.auto_update;
                                        this.services.settings.auto_update = next;
                                        this.services.updater.set_enabled(next);
                                        let _ = this.services.settings.save();
                                        this.push_toast(
                                            if next {
                                                "已开启后台自动无感更新"
                                            } else {
                                                "已暂停自动更新"
                                            },
                                            cx,
                                        );
                                        cx.notify();
                                    }),
                                ))
                        }),
                )
                .child(hairline_h(pal))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .justify_between()
                        .child(div().text_size(scaled_px(13.0)).text_color(pal.text).child("外观主题"))
                        .child(
                            div().flex().items_center().gap(scaled_px(6.0)).children(
                                [ThemeMode::System, ThemeMode::Light, ThemeMode::Dark]
                                    .into_iter()
                                    .enumerate()
                                    .map(|(i, tm)| {
                                        toolbar_chip(("st-tm", i), tm.label_zh(), s.theme == tm, pal).on_click(cx.listener(
                                            move |this, _, window, cx| {
                                                this.services.settings.theme = tm;
                                                this.apply_theme_and_scale(window);
                                                let _ = this.services.settings.save();
                                                cx.notify();
                                            },
                                        ))
                                    }),
                            ),
                        ),
                )
                .child(
                    div()
                        .flex()
                        .items_center()
                        .justify_between()
                        .child(div().text_size(scaled_px(13.0)).text_color(pal.text).child("界面缩放"))
                        .child(
                            div().flex().items_center().gap(scaled_px(4.0)).children(
                                SCALES.into_iter().enumerate().map(|(i, pct)| {
                                    toolbar_chip(("st-sc", i), format!("{pct}%"), s.scale_pct == pct, pal).on_click(cx.listener(
                                        move |this, _, window, cx| {
                                            this.services.settings.scale_pct = pct;
                                            this.apply_theme_and_scale(window);
                                            let _ = this.services.settings.save();
                                            cx.notify();
                                        },
                                    ))
                                }),
                            ),
                        ),
                )
                .child(
                    div()
                        .flex()
                        .items_center()
                        .justify_between()
                        .child(div().text_size(scaled_px(13.0)).text_color(pal.text).child("列表紧凑度"))
                        .child(
                            div().flex().items_center().gap(scaled_px(6.0)).children(
                                [Density::Compact, Density::Standard, Density::Comfortable]
                                    .into_iter()
                                    .enumerate()
                                    .map(|(i, dn)| {
                                        toolbar_chip(("st-dn", i), dn.label_zh(), s.density == dn, pal).on_click(cx.listener(
                                            move |this, _, _, cx| {
                                                this.services.settings.density = dn;
                                                let _ = this.services.settings.save();
                                                cx.notify();
                                            },
                                        ))
                                    }),
                            ),
                        ),
                )
                .child(
                    div()
                        .flex()
                        .items_center()
                        .justify_between()
                        .child(div().text_size(scaled_px(13.0)).text_color(pal.text).child("默认文件视图"))
                        .child(
                            div().flex().items_center().gap(scaled_px(6.0)).children(
                                [
                                    (lumen_core::ViewMode::Grid, "图标"),
                                    (lumen_core::ViewMode::Details, "列表"),
                                    (lumen_core::ViewMode::Columns, "分栏"),
                                    (lumen_core::ViewMode::Gallery, "画廊"),
                                ]
                                .into_iter()
                                .enumerate()
                                .map(|(i, (vm, lbl))| {
                                    toolbar_chip(("st-vm", i), lbl, s.default_view_mode == vm, pal).on_click(cx.listener(
                                        move |this, _, _, cx| {
                                            this.set_pane_view_mode(vm, cx);
                                        },
                                    ))
                                }),
                            ),
                        ),
                )
                .child(hairline_h(pal))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .justify_between()
                        .child(div().text_size(scaled_px(13.0)).text_color(pal.text).child("显示隐藏文件与文件夹"))
                        .child(switch_control("st-hid", s.show_hidden, pal).on_click(cx.listener(|this, _, _, cx| {
                            this.execute_command_no_win(CommandId::ToggleHidden, cx);
                        }))),
                )
                .child(
                    div()
                        .flex()
                        .items_center()
                        .justify_between()
                        .child(div().text_size(scaled_px(13.0)).text_color(pal.text).child("文件夹始终排在文件之前"))
                        .child(switch_control("st-ff", s.folders_first, pal).on_click(cx.listener(|this, _, _, cx| {
                            this.services.settings.folders_first = !this.services.settings.folders_first;
                            let ff = this.services.settings.folders_first;
                            for t in &mut this.tabs {
                                t.left.sort.folders_first = ff;
                                t.left.recompute_visible();
                                if let Some(ref mut r) = t.right {
                                    r.sort.folders_first = ff;
                                    r.recompute_visible();
                                }
                            }
                            let _ = this.services.settings.save();
                            cx.notify();
                        }))),
                )
                .child(
                    div()
                        .flex()
                        .items_center()
                        .justify_between()
                        .child(div().text_size(scaled_px(13.0)).text_color(pal.text).child("启动时恢复上次打开的标签页"))
                        .child(switch_control("st-sess", s.restore_last_session, pal).on_click(cx.listener(|this, _, _, cx| {
                            this.services.settings.restore_last_session = !this.services.settings.restore_last_session;
                            let _ = this.services.settings.save();
                            cx.notify();
                        }))),
                )
                .child(
                    div()
                        .flex()
                        .items_center()
                        .justify_between()
                        .child(div().text_size(scaled_px(13.0)).text_color(pal.text).child("复制/移动后校验文件完整性"))
                        .child(
                            div().flex().items_center().gap(scaled_px(6.0)).children(
                                [
                                    (VerifyMode::Off, "关闭"),
                                    (VerifyMode::Quick, "快速大小"),
                                    (VerifyMode::FullSha256, "SHA-256"),
                                ]
                                .into_iter()
                                .enumerate()
                                .map(|(i, (vm, lbl))| {
                                    toolbar_chip(("st-vf", i), lbl, s.verify_after_copy == vm, pal).on_click(cx.listener(
                                        move |this, _, _, cx| {
                                            this.services.settings.verify_after_copy = vm;
                                            let _ = this.services.settings.save();
                                            cx.notify();
                                        },
                                    ))
                                }),
                            ),
                        ),
                )
                .child(hairline_h(pal))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .justify_between()
                        .child(div().text_size(scaled_px(13.0)).text_color(pal.text).child("列表显示列"))
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap(scaled_px(6.0))
                                .child(toolbar_chip("st-cm", "修改时间", s.columns.show_modified, pal).on_click(
                                    cx.listener(|this, _, _, cx| {
                                        this.services.settings.columns.show_modified = !this.services.settings.columns.show_modified;
                                        let _ = this.services.settings.save();
                                        cx.notify();
                                    }),
                                ))
                                .child(toolbar_chip("st-ck", "类型", s.columns.show_kind, pal).on_click(
                                    cx.listener(|this, _, _, cx| {
                                        this.services.settings.columns.show_kind = !this.services.settings.columns.show_kind;
                                        let _ = this.services.settings.save();
                                        cx.notify();
                                    }),
                                ))
                                .child(toolbar_chip("st-cmed", "媒体信息", s.columns.show_media, pal).on_click(
                                    cx.listener(|this, _, _, cx| {
                                        this.services.settings.columns.show_media = !this.services.settings.columns.show_media;
                                        let _ = this.services.settings.save();
                                        cx.notify();
                                    }),
                                ))
                                .child(toolbar_chip("st-csz", "大小", s.columns.show_size, pal).on_click(
                                    cx.listener(|this, _, _, cx| {
                                        this.services.settings.columns.show_size = !this.services.settings.columns.show_size;
                                        let _ = this.services.settings.save();
                                        cx.notify();
                                    }),
                                )),
                        ),
                )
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
                                .flex_col()
                                .gap(scaled_px(2.0))
                                .child(
                                    div()
                                        .text_size(scaled_px(13.0))
                                        .text_color(pal.text)
                                        .child(format!("全盘文件名索引：{} 条（去重名称 {}）", idx_stats.total_items, idx_stats.unique_names)),
                                )
                                .child(
                                    div()
                                        .text_size(scaled_px(11.0))
                                        .text_color(pal.text_subtle)
                                        .child(idx_stats.message),
                                ),
                        )
                        .child(
                            action_button("st-reidx", "重建索引", ButtonTone::Secondary, idx_stats.indexing, pal)
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.services.index.load_or_build_async(None);
                                    this.push_toast("正在后台重建全盘索引…", cx);
                                })),
                        ),
                )
                .child(
                    div()
                        .flex()
                        .items_center()
                        .justify_between()
                        .gap(scaled_px(8.0))
                        .pt(scaled_px(2.0))
                        .child(
                            div()
                                .min_w_0()
                                .flex_1()
                                .text_size(scaled_px(11.0))
                                .text_color(pal.text_subtle)
                                .child("详细属性与校验：Alt+Enter · 按 Esc 关闭设置"),
                        )
                        .child(
                            div()
                                .flex_shrink_0()
                                .flex()
                                .items_center()
                                .gap(scaled_px(6.0))
                                .child(
                                    action_button("st-exp", "导出配置", ButtonTone::Secondary, false, pal)
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            let backup = lumen_platform::paths::app_data_dir().join("settings-backup.json");
                                            match this.services.settings.export_to(&backup) {
                                                Ok(()) => this.push_toast(format!("已导出配置至 {}", backup.to_string_lossy()), cx),
                                                Err(e) => this.push_error(format!("导出失败：{e}"), cx),
                                            }
                                        })),
                                )
                                .child(
                                    action_button("st-imp", "恢复备份", ButtonTone::Secondary, false, pal)
                                        .on_click(cx.listener(|this, _, window, cx| {
                                            let backup = lumen_platform::paths::app_data_dir().join("settings-backup.json");
                                            match crate::settings::AppSettings::import_from(&backup) {
                                                Ok(loaded) => {
                                                    this.services.settings = loaded;
                                                    this.apply_theme_and_scale(window);
                                                    this.push_toast("已恢复配置备份", cx);
                                                }
                                                Err(e) => this.push_error(format!("恢复失败：{e}"), cx),
                                            }
                                        })),
                                )
                                .child(
                                    action_button("st-ok", "完成", ButtonTone::Primary, false, pal)
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            this.dialog = None;
                                            cx.notify();
                                        })),
                                ),
                        ),
                )
                .into_any_element();
            ("设置".to_owned(), 580.0, el)
        }
    };

    let overlay = div()
        .id("dialog-veil")
        .absolute()
        .inset_0()
        .bg(pal.veil)
        .flex()
        .items_center()
        .justify_center()
        .on_click(cx.listener(|this, _, _, cx| {
            this.dialog = None;
            cx.notify();
        }))
        .child(
            div()
                .id("dialog-panel")
                .w(scaled_px(width_px))
                .max_w(gpui::relative(0.92))
                .max_h(gpui::relative(0.92))
                .p(scaled_px(14.0))
                .rounded(scaled_px(12.0))
                .bg(pal.elevated)
                .border_1()
                .border_color(pal.line_strong)
                .flex()
                .flex_col()
                .gap(scaled_px(8.0))
                .on_click(|_, _, cx| {
                    cx.stop_propagation();
                })
                .child(
                    div()
                        .flex()
                        .items_center()
                        .justify_between()
                        .gap(scaled_px(10.0))
                        .child(
                            div()
                                .min_w_0()
                                .flex_1()
                                .truncate()
                                .text_size(scaled_px(15.0))
                                .font_weight(FW_SEMIBOLD)
                                .text_color(pal.text)
                                .child(title),
                        )
                        .child(
                            lumen_ui::icon_svg_btn("dlg-close", lumen_ui::UiIcon::Close, 14.0, false, false, pal).on_click(
                                cx.listener(|this, _, _, cx| {
                                    this.dialog = None;
                                    cx.notify();
                                }),
                            ),
                        ),
                )
                .child(hairline_h(pal))
                .child(
                    div()
                        .id("dialog-body-scroll")
                        .flex_1()
                        .min_h_0()
                        .overflow_y_scroll()
                        .child(body),
                )
                .with_animation(
                    "dlg-panel-enter",
                    Animation::new(Duration::from_millis(135)).with_easing(ease_out_quint()),
                    |el, t| el.opacity(0.25 + 0.75 * t).mt(px((1.0 - t) * 8.0)),
                ),
        )
        .with_animation(
            "dlg-veil-enter",
            Animation::new(Duration::from_millis(120)).with_easing(ease_out_quint()),
            |el, t| el.opacity(t),
        )
        .into_any_element();

    Some(overlay)
}
