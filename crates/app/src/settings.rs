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
#[serde(default)]
pub struct WindowBoundsPref {
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub height: f32,
    pub maximized: bool,
    pub user_resized: bool,
}

impl Default for WindowBoundsPref {
    fn default() -> Self {
        Self {
            x: 120.0,
            y: 80.0,
            width: 0.0,
            height: 0.0,
            maximized: false,
            user_resized: false,
        }
    }
}

/// Computes a comfortable initial window size in logical pixels for any monitor's
/// usable work area (`avail_w x avail_h`), scaling cleanly from 768p laptops up to 4K/ultrawide.
pub fn adaptive_window_size(avail_w: f32, avail_h: f32) -> (f32, f32) {
    let aw = avail_w.max(800.0);
    let ah = avail_h.max(540.0);
    let ratio_w = if aw <= 1440.0 {
        0.78
    } else if aw <= 1960.0 {
        0.68
    } else {
        0.58
    };
    let ratio_h = if ah <= 860.0 {
        0.82
    } else if ah <= 1120.0 {
        0.74
    } else {
        0.65
    };
    let max_fit_w = (aw - 36.0).max(760.0);
    let max_fit_h = (ah - 28.0).max(500.0);
    let w = (aw * ratio_w)
        .clamp(1040.0, 1520.0)
        .min(max_fit_w)
        .round();
    let h = (ah * ratio_h)
        .clamp(610.0, 930.0)
        .min(max_fit_h)
        .round();
    (w, h)
}

impl WindowBoundsPref {
    pub fn resolve_for_screen(&self, avail_w: f32, avail_h: f32) -> (f32, f32) {
        let (auto_w, auto_h) = adaptive_window_size(avail_w, avail_h);
        let max_fit_w = (avail_w - 16.0).max(760.0);
        let max_fit_h = (avail_h - 16.0).max(500.0);
        if self.user_resized && self.width >= 760.0 && self.height >= 500.0 {
            (
                self.width.clamp(760.0, max_fit_w).round(),
                self.height.clamp(500.0, max_fit_h).round(),
            )
        } else if self.width >= (auto_w * 0.85) && self.height >= (auto_h * 0.85) {
            (
                self.width.clamp(760.0, max_fit_w).round(),
                self.height.clamp(500.0, max_fit_h).round(),
            )
        } else {
            (auto_w, auto_h)
        }
    }
}

fn default_false() -> bool {
    false
}

fn default_true() -> bool {
    true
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
    #[serde(default = "default_false")]
    pub favorites_quick_seeded: bool,
    #[serde(default = "default_true")]
    pub dialog_quick_jump: bool,
    #[serde(default = "default_true")]
    pub auto_update: bool,
    #[serde(default = "default_false")]
    pub show_status_bar: bool,
}

impl Default for AppSettings {
    fn default() -> Self {
        let favs = system_quick_places()
            .into_iter()
            .take(6)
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
            sidebar_width: 218.0,
            preview_open: true,
            preview_width: 300.0,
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
            favorites_quick_seeded: true,
            dialog_quick_jump: true,
            auto_update: true,
            show_status_bar: false,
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
                if (parsed.sidebar_width - 214.0).abs() < 1.0 {
                    parsed.sidebar_width = 218.0;
                }
                if (parsed.preview_width - 300.0).abs() < 1.0 {
                    parsed.preview_width = 360.0;
                }
                if !parsed.favorites_quick_seeded {
                    for qp in system_quick_places() {
                        let exists = parsed
                            .favorites
                            .iter()
                            .any(|f| f.path.to_string_lossy().eq_ignore_ascii_case(&qp.path.to_string_lossy()));
                        if !exists {
                            parsed.favorites.push(FavoriteItem {
                                name: qp.name.to_owned(),
                                path: qp.path,
                            });
                        }
                    }
                    parsed.favorites_quick_seeded = true;
                    let _ = parsed.save();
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

    #[cfg(test)]
    pub fn export_to(&self, target: &std::path::Path) -> anyhow::Result<()> {
        let json = serde_json::to_vec_pretty(self)?;
        fs::write(target, json)?;
        Ok(())
    }

    #[cfg(test)]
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

    #[test]
    fn adaptive_window_size_scales_across_common_resolutions() {
        // 768p laptop: roomy without overflowing usable bounds
        let (w768, h768) = adaptive_window_size(1366.0, 728.0);
        assert!(w768 >= 1040.0 && w768 <= 1330.0);
        assert!(h768 >= 600.0 && h768 <= 700.0);

        // 1080p @ 125% DPI (1536 x 824 logical usable)
        let (w125, h125) = adaptive_window_size(1536.0, 824.0);
        assert!(w125 >= 1040.0 && w125 <= 1360.0);
        assert!(h125 >= 650.0 && h125 <= 796.0);

        // 1080p @ 100% DPI (1920 x 1040)
        let (w1080, h1080) = adaptive_window_size(1920.0, 1040.0);
        assert!(w1080 >= 1240.0 && w1080 <= 1460.0);
        assert!(h1080 >= 730.0 && h1080 <= 860.0);

        // 4K @ 150% DPI (2560 x 1392 logical usable) -> balanced ~1485 x 905
        let (w4k, h4k) = adaptive_window_size(2560.0, 1392.0);
        assert!(w4k >= 1420.0 && w4k <= 1560.0);
        assert!(h4k >= 860.0 && h4k <= 950.0);

        // Undersized legacy save without user_resized upgrades automatically on 4K
        let legacy_tiny = WindowBoundsPref {
            width: 918.66,
            height: 592.66,
            user_resized: false,
            ..Default::default()
        };
        assert_eq!(legacy_tiny.resolve_for_screen(2560.0, 1392.0), (w4k, h4k));

        // Explicit user resize is respected and still clamped on smaller monitors
        let custom = WindowBoundsPref {
            width: 1100.0,
            height: 700.0,
            user_resized: true,
            ..Default::default()
        };
        assert_eq!(custom.resolve_for_screen(2560.0, 1392.0), (1100.0, 700.0));
        assert_eq!(custom.resolve_for_screen(1024.0, 680.0), (1008.0, 664.0));
    }

    #[test]
    fn quick_places_merge_deduplicates_existing_favorites() {
        let legacy_json = r#"{"favorites": []}"#;
        let parsed_legacy: AppSettings = serde_json::from_str(legacy_json).unwrap();
        assert!(!parsed_legacy.favorites_quick_seeded);

        let mut s = AppSettings::default();
        s.favorites.truncate(2);
        s.favorites_quick_seeded = false;
        let initial_len = s.favorites.len();
        assert_eq!(initial_len, 2);
        for qp in system_quick_places() {
            let exists = s
                .favorites
                .iter()
                .any(|f| f.path.to_string_lossy().eq_ignore_ascii_case(&qp.path.to_string_lossy()));
            if !exists {
                s.favorites.push(FavoriteItem {
                    name: qp.name.to_owned(),
                    path: qp.path,
                });
            }
        }
        assert!(s.favorites.len() >= system_quick_places().len());
        assert_eq!(
            s.favorites
                .iter()
                .filter(|f| f.name == s.favorites[0].name)
                .count(),
            1
        );
    }
}
