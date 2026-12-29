use std::collections::{HashMap, HashSet, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::AtomicBool;

use gpui::{RenderImage, ScrollHandle, UniformListScrollHandle};
use lumen_core::compare::{CompareReport, DiffKind};
use lumen_core::entry::categorize_extension;
use lumen_core::history::{Location, NavHistory};
use lumen_core::pinyin::NameMatcher;
use lumen_core::sort::sort_entries;
use lumen_core::undo::UndoStack;
use lumen_core::{AspectFilter, Entry, EntryKind, FileCategory, FilterSpec, SortSpec, TagStore, ViewMode};
use lumen_formats::archive::ArchiveEntryInfo;
use lumen_index::GlobalIndex;
use lumen_platform::dialog_jump::{DialogJumpService, DialogJumpSnapshot};
use lumen_platform::drives::DriveInfo;
use lumen_platform::updater::UpdaterService;
use lumen_platform::paths::app_data_dir;
use lumen_platform::thumbs::{PreviewBitmap, ThumbnailRgba};
use lumen_platform::transfer::{TransferControl, TransferOp};

use crate::settings::AppSettings;

pub fn bgra_to_render_image(width: u32, height: u32, bgra: &[u8]) -> Option<Arc<RenderImage>> {
    if width == 0 || height == 0 {
        return None;
    }
    let buf = image::ImageBuffer::<image::Rgba<u8>, Vec<u8>>::from_raw(width, height, bgra.to_vec())?;
    let frame = image::Frame::new(buf);
    Some(Arc::new(RenderImage::new(smallvec::smallvec![frame])))
}

pub fn rgba_to_render_image(thumb: &ThumbnailRgba) -> Option<Arc<RenderImage>> {
    let mut raw = (*thumb.rgba).clone();
    // GPUI on Windows uploads BGRA bytes to DX11 textures.
    for px in raw.chunks_exact_mut(4) {
        px.swap(0, 2);
    }
    bgra_to_render_image(thumb.width, thumb.height, &raw)
}

#[derive(Clone)]
pub struct CachedPreviewImage {
    pub image: Arc<RenderImage>,
    pub orig_width: u32,
    pub orig_height: u32,
    pub decoded_max_px: u32,
}

#[derive(Default)]
pub struct BoundedPreviewCache {
    map: HashMap<(PathBuf, i64, u32), CachedPreviewImage>,
    order: VecDeque<(PathBuf, i64, u32)>,
    pub prefetching: HashSet<(PathBuf, u32)>,
}

impl BoundedPreviewCache {
    const MAX_ENTRIES: usize = 24;

    pub fn from_preview_bitmap(bmp: &PreviewBitmap, decoded_max_px: u32) -> Option<CachedPreviewImage> {
        let image = bgra_to_render_image(bmp.width, bmp.height, &bmp.bgra)?;
        Some(CachedPreviewImage {
            image,
            orig_width: bmp.orig_width,
            orig_height: bmp.orig_height,
            decoded_max_px,
        })
    }

    pub fn get_best(&mut self, path: &Path, modified_ms: i64, min_px: u32) -> Option<CachedPreviewImage> {
        let best_key = self
            .map
            .iter()
            .filter(|((p, m, _), v)| p == path && *m == modified_ms && v.decoded_max_px >= min_px)
            .max_by_key(|(_, v)| v.decoded_max_px)
            .map(|(k, _)| k.clone())?;
        self.touch(&best_key);
        self.map.get(&best_key).cloned()
    }

    pub fn get_any(&self, path: &Path, modified_ms: i64) -> Option<CachedPreviewImage> {
        self.map
            .iter()
            .filter(|((p, m, _), _)| p == path && *m == modified_ms)
            .max_by_key(|(_, v)| v.decoded_max_px)
            .map(|(_, v)| v.clone())
    }

    fn touch(&mut self, key: &(PathBuf, i64, u32)) {
        if let Some(pos) = self.order.iter().position(|k| k == key) {
            self.order.remove(pos);
            self.order.push_back(key.clone());
        }
    }

    pub fn insert(
        &mut self,
        path: PathBuf,
        modified_ms: i64,
        tier_px: u32,
        entry: CachedPreviewImage,
    ) -> Option<Arc<RenderImage>> {
        self.prefetching.remove(&(path.clone(), tier_px));
        let key = (path, modified_ms, tier_px);
        self.touch(&key);
        if !self.map.contains_key(&key) {
            self.order.push_back(key.clone());
        }
        let replaced = self.map.insert(key, entry).map(|old| old.image);
        if replaced.is_some() {
            return replaced;
        }
        while self.order.len() > Self::MAX_ENTRIES {
            if let Some(old_key) = self.order.pop_front() {
                if let Some(evicted) = self.map.remove(&old_key) {
                    return Some(evicted.image);
                }
            }
        }
        None
    }

    pub fn clear(&mut self) -> Vec<Arc<RenderImage>> {
        self.prefetching.clear();
        self.order.clear();
        self.map.drain().map(|(_, v)| v.image).collect()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PaneSide {
    Left,
    Right,
}

#[derive(Default)]
pub struct BoundedThumbCache {
    map: HashMap<PathBuf, Option<Arc<RenderImage>>>,
    ready: Arc<HashMap<PathBuf, Arc<RenderImage>>>,
    order: VecDeque<PathBuf>,
    pub pending: HashSet<PathBuf>,
}

impl BoundedThumbCache {
    const MAX_ENTRIES: usize = 1200;

    pub fn get(&self, path: &Path) -> Option<&Option<Arc<RenderImage>>> {
        self.map.get(path)
    }

    pub fn ready_snapshot(&self) -> Arc<HashMap<PathBuf, Arc<RenderImage>>> {
        self.ready.clone()
    }

    pub fn insert(&mut self, path: PathBuf, img: Option<Arc<RenderImage>>) -> Option<Arc<RenderImage>> {
        self.pending.remove(&path);
        if !self.map.contains_key(&path) {
            self.order.push_back(path.clone());
        }
        if let Some(ref ri) = img {
            Arc::make_mut(&mut self.ready).insert(path.clone(), ri.clone());
        } else {
            Arc::make_mut(&mut self.ready).remove(&path);
        }
        self.map.insert(path, img);
        while self.order.len() > Self::MAX_ENTRIES {
            if let Some(old_key) = self.order.pop_front() {
                Arc::make_mut(&mut self.ready).remove(&old_key);
                if let Some(Some(evicted)) = self.map.remove(&old_key) {
                    return Some(evicted);
                }
            }
        }
        None
    }

    pub fn clear(&mut self) -> Vec<Arc<RenderImage>> {
        self.pending.clear();
        self.order.clear();
        Arc::make_mut(&mut self.ready).clear();
        let mut imgs = Vec::new();
        for (_, v) in self.map.drain() {
            if let Some(img) = v {
                imgs.push(img);
            }
        }
        imgs
    }
}

pub struct ActiveTransferJob {
    pub id: u64,
    pub title: String,
    pub op: TransferOp,
    pub total_files: usize,
    pub total_bytes: u64,
    pub started_at: std::time::Instant,
    pub ctrl: TransferControl,
    pub finished: bool,
}

pub struct ColumnNode {
    pub dir: PathBuf,
    pub entries: Arc<Vec<Entry>>,
    pub loading: bool,
    pub error: Option<String>,
    pub selected_path: Option<PathBuf>,
    pub anchor_idx: Option<usize>,
    pub scroll: UniformListScrollHandle,
    pub generation: u64,
}

pub struct PaneState {
    pub history: NavHistory,
    pub location: Location,
    pub raw_entries: Vec<Entry>,
    pub visible_entries: Arc<Vec<Entry>>,
    pub loading: bool,
    pub error: Option<String>,
    pub selection: HashSet<PathBuf>,
    pub cursor_idx: Option<usize>,
    pub anchor_idx: Option<usize>,
    pub filter: FilterSpec,
    pub view_mode: ViewMode,
    pub sort: SortSpec,
    pub grid_size: f32,
    pub grid_cols: usize,
    pub generation: u64,
    pub cancel_flag: Arc<AtomicBool>,
    pub list_scroll: UniformListScrollHandle,
    pub grid_scroll: UniformListScrollHandle,
    pub gallery_strip_scroll: ScrollHandle,
    pub expanded_dirs: HashSet<PathBuf>,
    pub expanded_children: HashMap<PathBuf, Vec<Entry>>,
    pub expanded_loading: HashSet<PathBuf>,
    pub detail_rows: Arc<Vec<(usize, Entry)>>,
    pub columns: Vec<ColumnNode>,
    pub active_col: usize,
    pub columns_h_scroll: ScrollHandle,
    pub compare_marks: Option<HashMap<String, DiffKind>>,
    pub compare_only_diffs: bool,
    pub archive_all: Vec<ArchiveEntryInfo>,
    pub watcher: Option<(Vec<PathBuf>, notify::RecommendedWatcher)>,
}

impl PaneState {
    pub fn new(initial: Location, settings: &AppSettings) -> Self {
        let mut sort = SortSpec::default();
        sort.folders_first = settings.folders_first;
        Self {
            history: NavHistory::new(initial.clone()),
            location: initial,
            raw_entries: Vec::new(),
            visible_entries: Arc::new(Vec::new()),
            loading: false,
            error: None,
            selection: HashSet::new(),
            cursor_idx: None,
            anchor_idx: None,
            filter: FilterSpec {
                show_hidden: settings.show_hidden,
                show_system: settings.show_system,
                ..Default::default()
            },
            view_mode: settings.default_view_mode,
            sort,
            grid_size: 132.0,
            grid_cols: 4,
            generation: 0,
            cancel_flag: Arc::new(AtomicBool::new(false)),
            list_scroll: UniformListScrollHandle::new(),
            grid_scroll: UniformListScrollHandle::new(),
            gallery_strip_scroll: ScrollHandle::new(),
            expanded_dirs: HashSet::new(),
            expanded_children: HashMap::new(),
            expanded_loading: HashSet::new(),
            detail_rows: Arc::new(Vec::new()),
            columns: Vec::new(),
            active_col: 0,
            columns_h_scroll: ScrollHandle::new(),
            compare_marks: None,
            compare_only_diffs: false,
            archive_all: Vec::new(),
            watcher: None,
        }
    }

    fn filter_and_sort_slice(&self, raw: &[Entry], apply_compare: bool) -> Vec<Entry> {
        let query = self.filter.query.trim();
        let has_query = !query.is_empty();
        let mut matcher = has_query.then(|| NameMatcher::new(query));

        let mut filtered: Vec<(u32, Entry)> = raw
            .iter()
            .filter_map(|e| {
                if !self.filter.show_hidden && e.is_hidden() {
                    return None;
                }
                if !self.filter.show_system && e.is_system() {
                    return None;
                }
                if let Some(cat) = self.filter.category {
                    if e.category != cat {
                        return None;
                    }
                }
                if self.filter.aspect != AspectFilter::All {
                    let Some(m) = e.media else {
                        return None;
                    };
                    if !m.matches_aspect(self.filter.aspect) {
                        return None;
                    }
                }
                if apply_compare && self.compare_only_diffs {
                    if let Some(ref marks) = self.compare_marks {
                        if marks.get(&e.name.to_lowercase()) == Some(&DiffKind::Identical) {
                            return None;
                        }
                    }
                }
                if let Some(ref mut m) = matcher {
                    let s = m.score(e.shown_name())?;
                    return Some((s, e.clone()));
                }
                Some((1, e.clone()))
            })
            .collect();

        if has_query {
            filtered.sort_by(|a, b| {
                b.0.cmp(&a.0)
                    .then_with(|| lumen_core::sort::compare_entries(&a.1, &b.1, self.sort))
            });
            filtered.into_iter().map(|(_, e)| e).collect()
        } else {
            let mut plain: Vec<Entry> = filtered.into_iter().map(|(_, e)| e).collect();
            sort_entries(&mut plain, self.sort);
            plain
        }
    }

    pub fn recompute_visible(&mut self) {
        let prev_selected = self.selection.clone();
        self.visible_entries = Arc::new(self.filter_and_sort_slice(&self.raw_entries, true));
        self.rebuild_detail_rows_inner(&prev_selected);
    }

    pub fn rebuild_detail_rows(&mut self) {
        let prev_selected = self.selection.clone();
        self.rebuild_detail_rows_inner(&prev_selected);
    }

    fn rebuild_detail_rows_inner(&mut self, prev_selected: &HashSet<PathBuf>) {
        if self.view_mode == ViewMode::Details || !self.expanded_dirs.is_empty() {
            let mut out: Vec<(usize, Entry)> = Vec::with_capacity(self.visible_entries.len());
            let top = self.visible_entries.clone();
            for e in top.iter() {
                self.push_detail_subtree(e, 0, &mut out);
            }
            self.detail_rows = Arc::new(out);
        } else {
            self.detail_rows = Arc::new(Vec::new());
        }

        let mut valid_paths: HashSet<&PathBuf> = self.visible_entries.iter().map(|e| &e.path).collect();
        if self.view_mode == ViewMode::Details {
            for (_, e) in self.detail_rows.iter() {
                valid_paths.insert(&e.path);
            }
        }
        self.selection.retain(|p| valid_paths.contains(p));
        if self.selection.is_empty() && !prev_selected.is_empty() {
            self.cursor_idx = None;
        }
        let max_len = self.list_len();
        if let Some(cur) = self.cursor_idx {
            if cur >= max_len {
                self.cursor_idx = max_len.checked_sub(1);
            }
        }
    }

    fn push_detail_subtree(&self, entry: &Entry, depth: usize, out: &mut Vec<(usize, Entry)>) {
        out.push((depth, entry.clone()));
        if depth >= 6 || !entry.is_dir() || !self.expanded_dirs.contains(&entry.path) {
            return;
        }
        if let Some(raw_children) = self.expanded_children.get(&entry.path) {
            let children = self.filter_and_sort_slice(raw_children, false);
            for child in children {
                self.push_detail_subtree(&child, depth + 1, out);
            }
        }
    }

    fn use_detail_rows(&self) -> bool {
        self.view_mode == ViewMode::Details && !self.detail_rows.is_empty()
    }

    pub fn list_len(&self) -> usize {
        if self.use_detail_rows() {
            self.detail_rows.len()
        } else {
            self.visible_entries.len()
        }
    }

    pub fn list_entry(&self, idx: usize) -> Option<&Entry> {
        if self.use_detail_rows() {
            self.detail_rows.get(idx).map(|(_, e)| e)
        } else {
            self.visible_entries.get(idx)
        }
    }

    pub fn selected_entries(&self) -> Vec<Entry> {
        if self.view_mode == ViewMode::Columns {
            if let Some(col) = self.columns.get(self.active_col) {
                let hits: Vec<Entry> = col
                    .entries
                    .iter()
                    .filter(|e| self.selection.contains(&e.path))
                    .cloned()
                    .collect();
                if !hits.is_empty() {
                    return hits;
                }
            }
            for col in self.columns.iter().rev() {
                let hits: Vec<Entry> = col
                    .entries
                    .iter()
                    .filter(|e| self.selection.contains(&e.path))
                    .cloned()
                    .collect();
                if !hits.is_empty() {
                    return hits;
                }
            }
        }
        if self.use_detail_rows() {
            return self
                .detail_rows
                .iter()
                .filter(|(_, e)| self.selection.contains(&e.path))
                .map(|(_, e)| e.clone())
                .collect();
        }
        self.visible_entries
            .iter()
            .filter(|e| self.selection.contains(&e.path))
            .cloned()
            .collect()
    }

    pub fn focused_entry(&self) -> Option<&Entry> {
        if self.view_mode == ViewMode::Columns {
            if let Some(col) = self.columns.get(self.active_col) {
                if let Some(ref sel) = col.selected_path {
                    if let Some(e) = col.entries.iter().find(|e| &e.path == sel) {
                        return Some(e);
                    }
                }
                if let Some(e) = col.entries.iter().find(|e| self.selection.contains(&e.path)) {
                    return Some(e);
                }
            }
        }
        if self.use_detail_rows() {
            return self
                .cursor_idx
                .and_then(|i| self.detail_rows.get(i).map(|(_, e)| e))
                .or_else(|| {
                    self.detail_rows
                        .iter()
                        .find(|(_, e)| self.selection.contains(&e.path))
                        .map(|(_, e)| e)
                });
        }
        self.cursor_idx
            .and_then(|i| self.visible_entries.get(i))
            .or_else(|| self.visible_entries.iter().find(|e| self.selection.contains(&e.path)))
    }

    pub fn active_target_dir(&self) -> Option<PathBuf> {
        if self.view_mode == ViewMode::Columns {
            if let Some(col) = self.columns.get(self.active_col) {
                return Some(col.dir.clone());
            }
        }
        self.location.as_path().cloned()
    }

    pub fn select_single(&mut self, idx: usize) {
        self.selection.clear();
        if let Some(path) = self.list_entry(idx).map(|e| e.path.clone()) {
            self.selection.insert(path);
            self.cursor_idx = Some(idx);
            self.anchor_idx = Some(idx);
        }
    }

    pub fn toggle_select(&mut self, idx: usize) {
        if let Some(path) = self.list_entry(idx).map(|e| e.path.clone()) {
            if !self.selection.remove(&path) {
                self.selection.insert(path);
            }
            self.cursor_idx = Some(idx);
            self.anchor_idx = Some(idx);
        }
    }

    pub fn range_select(&mut self, idx: usize) {
        let len = self.list_len();
        let anchor = self.anchor_idx.unwrap_or(idx).min(len.saturating_sub(1));
        let lo = anchor.min(idx);
        let hi = anchor.max(idx).min(len.saturating_sub(1));
        self.selection.clear();
        for i in lo..=hi {
            if let Some(path) = self.list_entry(i).map(|e| e.path.clone()) {
                self.selection.insert(path);
            }
        }
        self.cursor_idx = Some(idx);
    }

    pub fn select_all(&mut self) {
        self.selection.clear();
        if self.view_mode == ViewMode::Columns {
            if let Some(col) = self.columns.get(self.active_col) {
                for e in col.entries.iter() {
                    self.selection.insert(e.path.clone());
                }
            }
        } else if self.use_detail_rows() {
            for (_, e) in self.detail_rows.iter() {
                self.selection.insert(e.path.clone());
            }
        } else {
            for e in self.visible_entries.iter() {
                self.selection.insert(e.path.clone());
            }
        }
    }
}

pub struct TabState {
    pub id: u64,
    pub pinned: bool,
    pub custom_title: Option<String>,
    pub left: PaneState,
    pub right: Option<PaneState>,
    pub active_side: PaneSide,
    pub compare_active: bool,
}

impl TabState {
    pub fn title(&self) -> String {
        if let Some(ref custom) = self.custom_title {
            return custom.clone();
        }
        self.active_pane().location.display_title()
    }

    pub fn active_pane(&self) -> &PaneState {
        match self.active_side {
            PaneSide::Right => self.right.as_ref().unwrap_or(&self.left),
            PaneSide::Left => &self.left,
        }
    }

    pub fn active_pane_mut(&mut self) -> &mut PaneState {
        match self.active_side {
            PaneSide::Right if self.right.is_some() => self.right.as_mut().unwrap(),
            _ => &mut self.left,
        }
    }

    pub fn update_compare(&mut self) {
        if !self.compare_active {
            self.left.compare_marks = None;
            if let Some(ref mut r) = self.right {
                r.compare_marks = None;
            }
            return;
        }
        if let Some(ref mut r) = self.right {
            let report: CompareReport =
                lumen_core::compare::compare_listings(&self.left.raw_entries, &r.raw_entries);
            self.left.compare_marks = Some(report.left_status);
            r.compare_marks = Some(report.right_status);
            self.left.recompute_visible();
            r.recompute_visible();
        }
    }
}

pub struct SharedServices {
    pub index: Arc<GlobalIndex>,
    pub undo: UndoStack,
    pub settings: AppSettings,
    pub drives: Vec<DriveInfo>,
    pub thumbs: BoundedThumbCache,
    pub preview_cache: BoundedPreviewCache,
    pub dir_sizes: HashMap<PathBuf, u64>,
    pub dir_size_pending: HashSet<PathBuf>,
    pub media_cache: HashMap<PathBuf, lumen_core::MediaMeta>,
    pub media_pending: HashSet<PathBuf>,
    pub shelf: Vec<PathBuf>,
    pub tags: TagStore,
    pub tags_snap: Arc<TagStore>,
    pub jobs: Vec<ActiveTransferJob>,
    pub dialog_jump: DialogJumpService,
    pub updater: UpdaterService,
    pub next_id: u64,
}

impl SharedServices {
    pub fn new(settings: AppSettings) -> Self {
        let index = Arc::new(GlobalIndex::new());
        index.load_or_build_async(None);
        let drives = lumen_platform::drives::list_drives();
        let tags = TagStore::load(&Self::tags_file_path());
        let tags_snap = Arc::new(tags.clone());
        let updater = UpdaterService::start(settings.auto_update);
        let dialog_jump = DialogJumpService::start(DialogJumpSnapshot {
            enabled: settings.dialog_quick_jump,
            dark_mode: false,
            primary: settings.favorites.first().map(|f| f.path.clone()),
            tabs: Vec::new(),
        });
        Self {
            index,
            undo: UndoStack::default(),
            settings,
            drives,
            thumbs: BoundedThumbCache::default(),
            preview_cache: BoundedPreviewCache::default(),
            dir_sizes: HashMap::new(),
            dir_size_pending: HashSet::new(),
            media_cache: HashMap::new(),
            media_pending: HashSet::new(),
            shelf: Vec::new(),
            tags,
            tags_snap,
            jobs: Vec::new(),
            dialog_jump,
            updater,
            next_id: 1,
        }
    }

    pub fn sync_tags_snap(&mut self) {
        self.tags_snap = Arc::new(self.tags.clone());
    }

    pub fn tags_file_path() -> PathBuf {
        app_data_dir().join("tags.json")
    }

    pub fn alloc_id(&mut self) -> u64 {
        let id = self.next_id;
        self.next_id += 1;
        id
    }
}

pub fn build_archive_entries_for_dir(
    archive_path: &Path,
    all: &[ArchiveEntryInfo],
    inner_dir: &str,
) -> Vec<Entry> {
    let prefix = if inner_dir.is_empty() {
        String::new()
    } else {
        format!("{}/", inner_dir.trim_matches('/'))
    };
    let mut seen_dirs: HashSet<String> = HashSet::new();
    let mut out = Vec::new();

    for info in all {
        let rel = if prefix.is_empty() {
            info.full_path.as_str()
        } else if let Some(r) = info.full_path.strip_prefix(&prefix) {
            r
        } else {
            continue;
        };
        if rel.is_empty() {
            continue;
        }
        if let Some((first_seg, _rest)) = rel.split_once('/') {
            if seen_dirs.insert(first_seg.to_owned()) {
                out.push(Entry {
                    name: Arc::from(first_seg),
                    display_name: None,
                    ext: Arc::from(""),
                    path: archive_path.join(if prefix.is_empty() {
                        first_seg.to_owned()
                    } else {
                        format!("{prefix}{first_seg}")
                    }),
                    kind: EntryKind::Dir,
                    category: FileCategory::Folder,
                    size: 0,
                    modified_ms: 0,
                    created_ms: 0,
                    attrs: 0x10,
                    media: None,
                    computed_dir_size: None,
                });
            }
        } else {
            let ext = lumen_core::entry::split_extension(rel, info.is_dir);
            let cat = categorize_extension(ext, info.is_dir);
            out.push(Entry {
                name: Arc::from(rel),
                display_name: None,
                ext: Arc::from(ext),
                path: archive_path.join(&info.full_path),
                kind: if info.is_dir {
                    EntryKind::Dir
                } else {
                    EntryKind::File
                },
                category: cat,
                size: info.size,
                modified_ms: 0,
                created_ms: 0,
                attrs: if info.is_dir { 0x10 } else { 0 },
                media: None,
                computed_dir_size: None,
            });
        }
    }

    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mk_entry(dir: &Path, name: &str) -> Entry {
        Entry {
            name: Arc::from(name),
            display_name: None,
            ext: Arc::from("txt"),
            path: dir.join(name),
            kind: EntryKind::File,
            category: FileCategory::Document,
            size: 10,
            modified_ms: 0,
            created_ms: 0,
            attrs: 0,
            media: None,
            computed_dir_size: None,
        }
    }

    #[test]
    fn select_all_uses_active_column_entries_in_columns_view() {
        let root = PathBuf::from(r"C:\Root");
        let sub = PathBuf::from(r"C:\Root\Sub");
        let settings = AppSettings::default();
        let mut pane = PaneState::new(Location::Path(root.clone()), &settings);
        pane.view_mode = ViewMode::Columns;
        pane.visible_entries = Arc::new(vec![mk_entry(&root, "root.txt")]);
        pane.columns = vec![
            ColumnNode {
                dir: root.clone(),
                entries: Arc::new(vec![mk_entry(&root, "root.txt")]),
                loading: false,
                error: None,
                selected_path: Some(sub.clone()),
                anchor_idx: None,
                scroll: UniformListScrollHandle::new(),
                generation: 1,
            },
            ColumnNode {
                dir: sub.clone(),
                entries: Arc::new(vec![mk_entry(&sub, "a.txt"), mk_entry(&sub, "b.txt")]),
                loading: false,
                error: None,
                selected_path: None,
                anchor_idx: None,
                scroll: UniformListScrollHandle::new(),
                generation: 2,
            },
        ];
        pane.active_col = 1;

        pane.select_all();
        assert_eq!(pane.selection.len(), 2);
        assert!(pane.selection.contains(&sub.join("a.txt")));
        assert!(pane.selection.contains(&sub.join("b.txt")));
        assert!(!pane.selection.contains(&root.join("root.txt")));
    }

    #[test]
    fn range_select_and_toggle_select_track_anchor_cleanly() {
        let dir = PathBuf::from(r"C:\Dir");
        let settings = AppSettings::default();
        let mut pane = PaneState::new(Location::Path(dir.clone()), &settings);
        pane.view_mode = ViewMode::Details;
        pane.visible_entries = Arc::new(vec![
            mk_entry(&dir, "0.txt"),
            mk_entry(&dir, "1.txt"),
            mk_entry(&dir, "2.txt"),
            mk_entry(&dir, "3.txt"),
        ]);

        pane.select_single(1);
        pane.range_select(3);
        assert_eq!(pane.selection.len(), 3);
        assert!(pane.selection.contains(&dir.join("1.txt")));
        assert!(pane.selection.contains(&dir.join("2.txt")));
        assert!(pane.selection.contains(&dir.join("3.txt")));

        pane.toggle_select(2);
        assert_eq!(pane.selection.len(), 2);
        assert!(!pane.selection.contains(&dir.join("2.txt")));
    }

    #[test]
    fn details_tree_expansion_flattens_and_supports_cross_level_selection() {
        let dir = PathBuf::from(r"C:\Dir");
        let sub = dir.join("sub");
        let settings = AppSettings::default();
        let mut pane = PaneState::new(Location::Path(dir.clone()), &settings);
        pane.view_mode = ViewMode::Details;
        pane.raw_entries = vec![
            Entry {
                name: Arc::from("sub"),
                display_name: None,
                ext: Arc::from(""),
                path: sub.clone(),
                kind: EntryKind::Dir,
                category: FileCategory::Folder,
                size: 0,
                modified_ms: 0,
                created_ms: 0,
                attrs: 0x10,
                media: None,
                computed_dir_size: None,
            },
            mk_entry(&dir, "root.txt"),
        ];
        pane.expanded_dirs.insert(sub.clone());
        pane.expanded_children.insert(
            sub.clone(),
            vec![mk_entry(&sub, "inner_a.txt"), mk_entry(&sub, "inner_b.txt")],
        );
        pane.recompute_visible();

        assert_eq!(pane.detail_rows.len(), 4);
        assert_eq!(pane.detail_rows[0].0, 0);
        assert_eq!(pane.detail_rows[1].0, 1);
        assert_eq!(pane.detail_rows[2].0, 1);
        assert_eq!(pane.detail_rows[3].0, 0);

        pane.select_single(1);
        pane.range_select(3);
        assert_eq!(pane.selection.len(), 3);
        assert!(pane.selection.contains(&sub.join("inner_a.txt")));
        assert!(pane.selection.contains(&dir.join("root.txt")));
    }
}
