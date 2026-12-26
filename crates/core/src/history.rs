use std::path::PathBuf;

use serde::{Deserialize, Serialize};

use crate::tags::ColorTag;

#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Location {
    Home,
    Path(PathBuf),
    RecycleBin,
    Archive {
        archive_path: PathBuf,
        inner_dir: String,
    },
    GlobalSearch {
        query: String,
        scope: Option<PathBuf>,
    },
    Tag(ColorTag),
}

impl Location {
    pub fn display_title(&self) -> String {
        match self {
            Self::Home => "主页".to_owned(),
            Self::RecycleBin => "回收站".to_owned(),
            Self::Tag(t) => format!("{}标签", t.label_zh()),
            Self::Path(p) => p
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| p.to_string_lossy().into_owned()),
            Self::Archive {
                archive_path,
                inner_dir,
            } => {
                let base = archive_path
                    .file_name()
                    .map(|n| n.to_string_lossy().into_owned())
                    .unwrap_or_else(|| "压缩包".to_owned());
                if inner_dir.is_empty() {
                    base
                } else {
                    format!("{base} / {inner_dir}")
                }
            }
            Self::GlobalSearch { query, .. } => {
                if query.trim().is_empty() {
                    "全盘搜索".to_owned()
                } else {
                    format!("搜索：{query}")
                }
            }
        }
    }

    pub fn address_text(&self) -> String {
        match self {
            Self::Home => "lumen://home".to_owned(),
            Self::RecycleBin => "lumen://recycle-bin".to_owned(),
            Self::Path(p) => p.to_string_lossy().into_owned(),
            Self::Archive {
                archive_path,
                inner_dir,
            } => {
                if inner_dir.is_empty() {
                    archive_path.to_string_lossy().into_owned()
                } else {
                    format!("{}!/{inner_dir}", archive_path.to_string_lossy())
                }
            }
            Self::GlobalSearch { query, .. } => format!("search://{query}"),
            Self::Tag(t) => format!("tag://{}", t.key_name()),
        }
    }

    pub fn as_path(&self) -> Option<&PathBuf> {
        match self {
            Self::Path(p) => Some(p),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Default)]
pub struct NavHistory {
    entries: Vec<Location>,
    cursor: usize,
}

impl NavHistory {
    pub fn new(initial: Location) -> Self {
        Self {
            entries: vec![initial],
            cursor: 0,
        }
    }

    pub fn current(&self) -> &Location {
        &self.entries[self.cursor]
    }

    pub fn push(&mut self, loc: Location) {
        if self.entries.get(self.cursor) == Some(&loc) {
            return;
        }
        self.entries.truncate(self.cursor + 1);
        self.entries.push(loc);
        if self.entries.len() > 128 {
            let drop_n = self.entries.len() - 128;
            self.entries.drain(0..drop_n);
        }
        self.cursor = self.entries.len() - 1;
    }

    pub fn can_back(&self) -> bool {
        self.cursor > 0
    }

    pub fn can_forward(&self) -> bool {
        self.cursor + 1 < self.entries.len()
    }

    pub fn back(&mut self) -> Option<Location> {
        if self.can_back() {
            self.cursor -= 1;
            Some(self.entries[self.cursor].clone())
        } else {
            None
        }
    }

    pub fn forward(&mut self) -> Option<Location> {
        if self.can_forward() {
            self.cursor += 1;
            Some(self.entries[self.cursor].clone())
        } else {
            None
        }
    }

    pub fn recent(&self) -> Vec<Location> {
        self.entries.iter().rev().cloned().collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    #[test]
    fn back_forward_and_truncation_work_cleanly() {
        let mut h = NavHistory::new(Location::Home);
        h.push(Location::Path(PathBuf::from(r"C:\A")));
        h.push(Location::Path(PathBuf::from(r"C:\B")));
        assert!(h.can_back());
        assert!(!h.can_forward());
        assert_eq!(h.back(), Some(Location::Path(PathBuf::from(r"C:\A"))));
        assert!(h.can_forward());
        h.push(Location::Path(PathBuf::from(r"C:\C")));
        assert!(!h.can_forward());
        assert_eq!(h.current(), &Location::Path(PathBuf::from(r"C:\C")));
    }
}
