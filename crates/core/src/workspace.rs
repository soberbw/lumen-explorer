use std::path::PathBuf;

use serde::{Deserialize, Serialize};

use crate::sort::SortSpec;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum ViewMode {
    #[default]
    Details,
    Grid,
    Columns,
    #[serde(alias = "PhotoWall")]
    Gallery,
}

impl ViewMode {
    pub fn label_zh(self) -> &'static str {
        match self {
            Self::Details => "列表视图",
            Self::Grid => "图标视图",
            Self::Columns => "分栏视图",
            Self::Gallery => "画廊视图",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum ThemeMode {
    #[default]
    System,
    Light,
    Dark,
}

impl ThemeMode {
    pub fn label_zh(self) -> &'static str {
        match self {
            Self::System => "跟随系统",
            Self::Light => "浅色",
            Self::Dark => "深色",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum Density {
    Compact,
    #[default]
    Standard,
    Comfortable,
}

impl Density {
    pub fn label_zh(self) -> &'static str {
        match self {
            Self::Compact => "紧凑",
            Self::Standard => "标准",
            Self::Comfortable => "宽松",
        }
    }

    pub fn row_height(self) -> f32 {
        match self {
            Self::Compact => 26.0,
            Self::Standard => 30.0,
            Self::Comfortable => 36.0,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SavedWorkspace {
    pub id: String,
    pub name: String,
    pub tabs: Vec<SavedTab>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SavedTab {
    pub left_path: String,
    pub right_path: Option<String>,
    pub pinned: bool,
    pub custom_title: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FavoriteItem {
    pub name: String,
    pub path: PathBuf,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ColumnPrefs {
    pub show_modified: bool,
    pub show_kind: bool,
    pub show_size: bool,
    pub show_media: bool,
    pub name_width: f32,
    pub modified_width: f32,
    pub kind_width: f32,
    pub size_width: f32,
    pub media_width: f32,
}

impl Default for ColumnPrefs {
    fn default() -> Self {
        Self {
            show_modified: true,
            show_kind: true,
            show_size: true,
            show_media: true,
            name_width: 340.0,
            modified_width: 146.0,
            kind_width: 96.0,
            size_width: 96.0,
            media_width: 120.0,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn legacy_photowall_deserializes_as_gallery() {
        let vm: ViewMode = serde_json::from_str("\"PhotoWall\"").unwrap();
        assert_eq!(vm, ViewMode::Gallery);
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FolderViewPref {
    pub view_mode: ViewMode,
    pub sort: SortSpec,
    pub grid_size: f32,
}

impl Default for FolderViewPref {
    fn default() -> Self {
        Self {
            view_mode: ViewMode::Details,
            sort: SortSpec::default(),
            grid_size: 132.0,
        }
    }
}
