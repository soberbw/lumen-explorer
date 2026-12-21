use std::path::PathBuf;

/// Represents an operation whose reversal is guaranteed well-defined and safe.
#[derive(Debug, Clone)]
pub enum UndoableAction {
    Rename {
        parent: PathBuf,
        old_name: String,
        new_name: String,
    },
    BatchRename {
        parent: PathBuf,
        pairs: Vec<(String, String)>, // (old_name, new_name)
    },
    NewFolder {
        path: PathBuf,
    },
    MoveSameVolume {
        pairs: Vec<(PathBuf, PathBuf)>, // (original_src, moved_dst)
    },
    FastRecycle {
        items: Vec<RecycledPair>,
    },
}

#[derive(Debug, Clone)]
pub struct RecycledPair {
    pub original_path: PathBuf,
    pub bin_data_path: PathBuf,
    pub bin_info_path: PathBuf,
}

impl UndoableAction {
    pub fn summary_zh(&self) -> String {
        match self {
            Self::Rename { old_name, new_name, .. } => {
                format!("撤销重命名：{new_name} → {old_name}")
            }
            Self::BatchRename { pairs, .. } => {
                format!("撤销批量重命名（{} 项）", pairs.len())
            }
            Self::NewFolder { path } => {
                let name = path
                    .file_name()
                    .map(|n| n.to_string_lossy().into_owned())
                    .unwrap_or_default();
                format!("撤销新建文件夹：{name}")
            }
            Self::MoveSameVolume { pairs } => format!("撤销移动（{} 项）", pairs.len()),
            Self::FastRecycle { items } => format!("从回收站还原（{} 项）", items.len()),
        }
    }
}

#[derive(Debug, Default)]
pub struct UndoStack {
    undo: Vec<UndoableAction>,
    redo: Vec<UndoableAction>,
}

impl UndoStack {
    pub fn push(&mut self, action: UndoableAction) {
        self.redo.clear();
        self.undo.push(action);
        if self.undo.len() > 64 {
            self.undo.remove(0);
        }
    }

    pub fn pop_undo(&mut self) -> Option<UndoableAction> {
        self.undo.pop()
    }

    pub fn push_redo(&mut self, action: UndoableAction) {
        self.redo.push(action);
    }

    pub fn pop_redo(&mut self) -> Option<UndoableAction> {
        self.redo.pop()
    }

    pub fn peek_undo_label(&self) -> Option<String> {
        self.undo.last().map(UndoableAction::summary_zh)
    }

    pub fn can_undo(&self) -> bool {
        !self.undo.is_empty()
    }

    pub fn can_redo(&self) -> bool {
        !self.redo.is_empty()
    }
}
