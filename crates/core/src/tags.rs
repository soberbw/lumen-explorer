use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum ColorTag {
    Red,
    Orange,
    Yellow,
    Green,
    Blue,
    Purple,
    Gray,
}

impl ColorTag {
    pub const ALL: [Self; 7] = [
        Self::Red,
        Self::Orange,
        Self::Yellow,
        Self::Green,
        Self::Blue,
        Self::Purple,
        Self::Gray,
    ];

    pub fn label_zh(self) -> &'static str {
        match self {
            Self::Red => "红色",
            Self::Orange => "橙色",
            Self::Yellow => "黄色",
            Self::Green => "绿色",
            Self::Blue => "蓝色",
            Self::Purple => "紫色",
            Self::Gray => "灰色",
        }
    }

    pub fn key_name(self) -> &'static str {
        match self {
            Self::Red => "red",
            Self::Orange => "orange",
            Self::Yellow => "yellow",
            Self::Green => "green",
            Self::Blue => "blue",
            Self::Purple => "purple",
            Self::Gray => "gray",
        }
    }

    pub fn from_key_name(s: &str) -> Option<Self> {
        match s.trim().to_ascii_lowercase().as_str() {
            "red" => Some(Self::Red),
            "orange" => Some(Self::Orange),
            "yellow" => Some(Self::Yellow),
            "green" => Some(Self::Green),
            "blue" => Some(Self::Blue),
            "purple" => Some(Self::Purple),
            "gray" | "grey" => Some(Self::Gray),
            _ => None,
        }
    }

    pub fn hex_color(self) -> u32 {
        match self {
            Self::Red => 0xFF3B30,
            Self::Orange => 0xFF9500,
            Self::Yellow => 0xF5B800,
            Self::Green => 0x28CD41,
            Self::Blue => 0x007AFF,
            Self::Purple => 0xAF52DE,
            Self::Gray => 0x8E8E93,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TaggedEntry {
    pub path: PathBuf,
    pub tags: Vec<ColorTag>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct TagStore {
    entries: HashMap<String, TaggedEntry>,
}

fn norm_key(path: &Path) -> String {
    let raw = path.to_string_lossy();
    let trimmed = raw
        .strip_prefix(r"\\?\")
        .unwrap_or(raw.as_ref())
        .trim_end_matches(['\\', '/']);
    if trimmed.is_empty() {
        raw.to_ascii_lowercase()
    } else {
        trimmed.to_ascii_lowercase()
    }
}

impl TagStore {
    pub fn load(file_path: &Path) -> Self {
        let Ok(raw) = std::fs::read_to_string(file_path) else {
            return Self::default();
        };
        serde_json::from_str(&raw).unwrap_or_default()
    }

    pub fn save(&self, file_path: &Path) -> Result<(), String> {
        if let Some(parent) = file_path.parent() {
            std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
        }
        let json = serde_json::to_string_pretty(self).map_err(|e| e.to_string())?;
        let tmp = file_path.with_extension("json.tmp");
        std::fs::write(&tmp, json).map_err(|e| e.to_string())?;
        std::fs::rename(&tmp, file_path).map_err(|e| {
            let _ = std::fs::remove_file(&tmp);
            e.to_string()
        })
    }

    pub fn tags_for(&self, path: &Path) -> &[ColorTag] {
        self.entries
            .get(&norm_key(path))
            .map(|e| e.tags.as_slice())
            .unwrap_or(&[])
    }

    pub fn has_tag(&self, path: &Path, tag: ColorTag) -> bool {
        self.tags_for(path).contains(&tag)
    }

    /// Finder-style toggle: if every item in `paths` already carries `tag`, remove it from all;
    /// otherwise ensure every item carries `tag`. Returns `true` if `tag` was added, `false` if removed.
    pub fn toggle_tag_many(&mut self, paths: &[PathBuf], tag: ColorTag) -> bool {
        if paths.is_empty() {
            return false;
        }
        let all_have = paths.iter().all(|p| self.has_tag(p, tag));
        for p in paths {
            let key = norm_key(p);
            if all_have {
                if let Some(rec) = self.entries.get_mut(&key) {
                    rec.tags.retain(|&t| t != tag);
                    if rec.tags.is_empty() {
                        self.entries.remove(&key);
                    }
                }
            } else {
                let rec = self.entries.entry(key).or_insert_with(|| TaggedEntry {
                    path: p.clone(),
                    tags: Vec::new(),
                });
                rec.path = p.clone();
                if !rec.tags.contains(&tag) {
                    rec.tags.push(tag);
                }
            }
        }
        !all_have
    }

    pub fn clear_tags_many(&mut self, paths: &[PathBuf]) {
        for p in paths {
            self.entries.remove(&norm_key(p));
        }
    }

    pub fn count_for(&self, tag: ColorTag) -> usize {
        self.entries
            .values()
            .filter(|rec| rec.tags.contains(&tag))
            .count()
    }

    pub fn paths_with_tag(&self, tag: ColorTag) -> Vec<PathBuf> {
        let mut seen = HashSet::new();
        let mut out = Vec::new();
        for (k, rec) in &self.entries {
            if rec.tags.contains(&tag) && seen.insert(k.clone()) {
                out.push(rec.path.clone());
            }
        }
        out.sort();
        out
    }

    pub fn rename_path(&mut self, old: &Path, new: &Path) {
        let old_k = norm_key(old);
        if let Some(mut rec) = self.entries.remove(&old_k) {
            rec.path = new.to_path_buf();
            self.entries.insert(norm_key(new), rec);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn toggle_tag_many_adds_when_mixed_and_removes_when_all_set() {
        let mut store = TagStore::default();
        let a = PathBuf::from(r"C:\Test\alpha.png");
        let b = PathBuf::from(r"C:\Test\beta.png");

        assert!(store.toggle_tag_many(&[a.clone()], ColorTag::Red));
        assert!(store.has_tag(&a, ColorTag::Red));
        assert!(!store.has_tag(&b, ColorTag::Red));

        // Mixed selection -> applies Red to both
        assert!(store.toggle_tag_many(&[a.clone(), b.clone()], ColorTag::Red));
        assert!(store.has_tag(&b, ColorTag::Red));
        assert_eq!(store.count_for(ColorTag::Red), 2);

        // All have Red -> removes Red from both
        assert!(!store.toggle_tag_many(&[a.clone(), b.clone()], ColorTag::Red));
        assert!(!store.has_tag(&a, ColorTag::Red));
        assert!(!store.has_tag(&b, ColorTag::Red));
        assert_eq!(store.count_for(ColorTag::Red), 0);
    }

    #[test]
    fn rename_and_roundtrip_preserve_tags_case_insensitively() {
        let dir = tempfile::tempdir().unwrap();
        let f = dir.path().join("tags.json");
        let mut store = TagStore::default();
        let orig = PathBuf::from(r"C:\Media\Shot01.jpg");
        let moved = PathBuf::from(r"C:\Media\Picked\Shot01.jpg");

        store.toggle_tag_many(&[orig.clone()], ColorTag::Blue);
        store.toggle_tag_many(&[orig.clone()], ColorTag::Green);
        store.rename_path(&orig, &moved);
        store.save(&f).unwrap();

        let loaded = TagStore::load(&f);
        assert_eq!(
            loaded.tags_for(Path::new(r"c:\media\picked\shot01.jpg")),
            &[ColorTag::Blue, ColorTag::Green]
        );
        assert_eq!(loaded.paths_with_tag(ColorTag::Green), vec![moved]);
    }
}
