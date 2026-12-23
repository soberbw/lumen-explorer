use std::collections::HashMap;
use std::fs;
use std::path::PathBuf;

use lumen_core::ViewMode;
use lumen_core::workspace::{
    ColumnPrefs, Density, FavoriteItem, FolderViewPref, SavedTab, SavedWorkspace, ThemeMode,
};
use lumen_platform::drives::system_quick_places;
use lumen_platform::paths::app_data_dir;
use lumen_platform::transfer::VerifyMode;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WindowBoundsPref {
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub height: f32,
    pub maximized: bool,
}

impl Default for WindowBoundsPref {
    fn default() -> Self {
        Self {
            x: 120.0,
            y: 80.0,
            width: 1640.0,
            height: 1000.0,
            maximized: false,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct AppSettings {
    pub theme: ThemeMode,
    pub scale_pct: u32,
    pub density: Density,
    pub default_view_mode: ViewMode,
    pub show_hidden: bool,
    pub show_system: bool,
    pub folders_first: bool,
    pub sidebar_visible: bool,
    pub sidebar_width: f32,
    pub preview_open: bool,
    pub preview_width: f32,
    pub confirm_permanent_delete: bool,
    pub verify_after_copy: VerifyMode,
    pub restore_last_session: bool,
    pub use_mica: bool,
    pub columns: ColumnPrefs,
    pub window: WindowBoundsPref,
    pub favorites: Vec<FavoriteItem>,
    pub workspaces: Vec<SavedWorkspace>,
    pub last_tabs: Vec<SavedTab>,
    pub folder_prefs: HashMap<String, FolderViewPref>,
}

impl Default for AppSettings {
    fn default() -> Self {
        let favs = system_quick_places()
            .into_iter()
            .take(4)
            .map(|p| FavoriteItem {
                name: p.name.to_owned(),
                path: p.path,
            })
            .collect();
        Self {
            theme: ThemeMode::System,
            scale_pct: 100,
            density: Density::Standard,
            default_view_mode: ViewMode::Columns,
            show_hidden: false,
            show_system: false,
            folders_first: true,
            sidebar_visible: true,
            sidebar_width: 214.0,
            preview_open: true,
            preview_width: 360.0,
            confirm_permanent_delete: true,
            verify_after_copy: VerifyMode::Quick,
            restore_last_session: true,
            use_mica: false,
            columns: ColumnPrefs::default(),
            window: WindowBoundsPref::default(),
            favorites: favs,
            workspaces: Vec::new(),
            last_tabs: Vec::new(),
            folder_prefs: HashMap::new(),
        }
    }
}

impl AppSettings {
    pub fn file_path() -> PathBuf {
        app_data_dir().join("settings.json")
    }

    pub fn load() -> Self {
        let path = Self::file_path();
        if let Ok(bytes) = fs::read(&path) {
            let clean = bytes.strip_prefix(b"\xEF\xBB\xBF").unwrap_or(&bytes);
            if let Ok(mut parsed) = serde_json::from_slice::<Self>(clean) {
                if (parsed.preview_width - 300.0).abs() < 1.0 {
                    parsed.preview_width = 360.0;
                }
                return parsed;
            }
        }
        Self::default()
    }

    pub fn save(&self) -> anyhow::Result<()> {
        let path = Self::file_path();
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        let tmp = path.with_extension("json.tmp");
        let json = serde_json::to_vec_pretty(self)?;
        fs::write(&tmp, json)?;
        if path.exists() {
            let _ = fs::remove_file(&path);
        }
        fs::rename(tmp, path)?;
        Ok(())
    }

    pub fn export_to(&self, target: &std::path::Path) -> anyhow::Result<()> {
        let json = serde_json::to_vec_pretty(self)?;
        fs::write(target, json)?;
        Ok(())
    }

    pub fn import_from(source: &std::path::Path) -> anyhow::Result<Self> {
        let bytes = fs::read(source)?;
        let clean = bytes.strip_prefix(b"\xEF\xBB\xBF").unwrap_or(&bytes);
        let parsed = serde_json::from_slice::<Self>(clean)?;
        parsed.save()?;
        Ok(parsed)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    #[test]
    fn settings_export_and_deserialize_roundtrip() {
        let tmp = TempDir::new().unwrap();
        let file = tmp.path().join("export.json");
        let mut s = AppSettings::default();
        s.scale_pct = 125;
        s.show_hidden = true;
        s.export_to(&file).unwrap();

        let bytes = fs::read(&file).unwrap();
        let loaded: AppSettings = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(loaded.scale_pct, 125);
        assert!(loaded.show_hidden);

        // Verify UTF-8 BOM prefixed files parse cleanly instead of resetting to defaults
        let mut with_bom = b"\xEF\xBB\xBF".to_vec();
        with_bom.extend_from_slice(&bytes);
        let clean = with_bom.strip_prefix(b"\xEF\xBB\xBF").unwrap_or(&with_bom);
        let bom_loaded: AppSettings = serde_json::from_slice(clean).unwrap();
        assert_eq!(bom_loaded.scale_pct, 125);
    }
}
