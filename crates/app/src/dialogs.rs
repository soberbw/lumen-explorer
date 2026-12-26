use std::path::PathBuf;

use gpui::Entity;
use lumen_core::rename::{CaseMode, RenameInput, RenameMode, RenamePreviewItem, RenameSpec, preview_rename};
use lumen_core::treemap::{TreemapRect, squarify};
use lumen_core::{Entry, ViewMode};
use lumen_platform::dedup::DuplicateGroup;
use lumen_platform::foldersize::DiskAnalysisReport;
use lumen_platform::transfer::{ConflictAction, FileConflict, TransferOp};
use lumen_ui::TextField;

#[derive(Debug, Clone)]
pub enum DialogKind {
    QuickLook,
    CommandPalette,
    Settings,
    TransferCenter,
    ConfirmPermanentDelete {
        paths: Vec<PathBuf>,
        summary: String,
    },
    ConfirmEmptyRecycleBin,
    NewItem {
        is_dir: bool,
        parent: PathBuf,
    },
    SaveWorkspace,
    Properties {
        entry: Entry,
        sha256: Option<String>,
        hashing: bool,
        lockers: Vec<(u32, String)>,
        dir_files: Option<u64>,
        dir_folders: Option<u64>,
        dir_bytes: Option<u64>,
    },
    BatchRename {
        parent: PathBuf,
        inputs: Vec<RenameInput>,
        existing_siblings: Vec<String>,
        tab: usize, // 0=FindReplace, 1=Template, 2=Case, 3=PrefixSuffix
        include_ext: bool,
        case_insensitive: bool,
        use_regex: bool,
        case_mode: CaseMode,
        preview: Vec<RenamePreviewItem>,
        error_msg: Option<String>,
    },
    Conflict {
        op: TransferOp,
        sources: Vec<PathBuf>,
        dest_dir: PathBuf,
        conflicts: Vec<FileConflict>,
    },
    SpaceAnalyzer {
        root: PathBuf,
        loading: bool,
        report: Option<DiskAnalysisReport>,
        rects: Vec<TreemapRect>,
    },
    DuplicateFinder {
        root: PathBuf,
        loading: bool,
        groups: Vec<DuplicateGroup>,
        empty_folders: Vec<PathBuf>,
        selected_for_bin: std::collections::HashSet<PathBuf>,
    },
}

pub struct DialogInputs {
    pub palette_query: Entity<TextField>,
    pub new_item_name: Entity<TextField>,
    pub workspace_name: Entity<TextField>,
    pub rename_find: Entity<TextField>,
    pub rename_replace: Entity<TextField>,
    pub rename_pattern: Entity<TextField>,
    pub rename_prefix: Entity<TextField>,
    pub rename_suffix: Entity<TextField>,
}

pub fn recompute_batch_rename(dlg: &mut DialogKind, inputs: &DialogInputs, cx: &gpui::App) {
    let DialogKind::BatchRename {
        inputs: items,
        existing_siblings,
        tab,
        include_ext,
        case_insensitive,
        use_regex,
        case_mode,
        preview,
        ..
    } = dlg
    else {
        return;
    };

    let mode = match *tab {
        0 => RenameMode::FindReplace {
            find: inputs.rename_find.read(cx).text().to_owned(),
            replace: inputs.rename_replace.read(cx).text().to_owned(),
            case_insensitive: *case_insensitive,
            use_regex: *use_regex,
        },
        1 => RenameMode::Template {
            pattern: inputs.rename_pattern.read(cx).text().to_owned(),
            start: 1,
            step: 1,
        },
        2 => RenameMode::Case(*case_mode),
        _ => RenameMode::PrefixSuffix {
            prefix: inputs.rename_prefix.read(cx).text().to_owned(),
            suffix: inputs.rename_suffix.read(cx).text().to_owned(),
        },
    };

    let spec = RenameSpec {
        mode,
        include_ext: *include_ext,
        existing_siblings: existing_siblings.clone(),
    };
    *preview = preview_rename(items, &spec);
}

pub fn compute_treemap_rects(report: &DiskAnalysisReport, width: f32, height: f32) -> Vec<TreemapRect> {
    let weights: Vec<u64> = report
        .top_entries
        .iter()
        .take(28)
        .map(|n| n.size.max(1))
        .collect();
    squarify(&weights, TreemapRect::new(0.0, 0.0, width, height))
}

#[allow(dead_code)]
pub fn default_conflict_choice() -> ConflictAction {
    ConflictAction::KeepBoth
}

#[allow(dead_code)]
pub fn view_mode_list() -> [ViewMode; 4] {
    [ViewMode::Grid, ViewMode::Details, ViewMode::Columns, ViewMode::Gallery]
}
