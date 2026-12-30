use std::collections::{HashMap, HashSet};
use std::fs::{self, File};
use std::io::{BufReader, BufWriter};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::time::Instant;

use lumen_core::entry::split_extension;
use lumen_core::pinyin::{NameMatcher, has_han, spellings_for};
use lumen_core::{Entry, EntryKind, FileCategory};
use lumen_platform::drives::{DriveKind, list_drives, volume_root};
use lumen_platform::listing::list_dir_all;
use lumen_platform::paths::local_cache_dir;
use lumen_platform::usn::{UsnJournalCursor, changed_parent_ids, file_id, query_journal};
use parking_lot::RwLock;
use serde::{Deserialize, Serialize};

const NO_PARENT: u32 = u32::MAX;
const SNAPSHOT_VERSION: u32 = 2;

fn cat_to_u8(cat: FileCategory) -> u8 {
    match cat {
        FileCategory::Folder => 0,
        FileCategory::Image => 1,
        FileCategory::Video => 2,
        FileCategory::Audio => 3,
        FileCategory::Document => 4,
        FileCategory::Code => 5,
        FileCategory::Archive => 6,
        FileCategory::Executable => 7,
        FileCategory::Font => 8,
        FileCategory::Other => 9,
    }
}

fn u8_to_cat(v: u8) -> FileCategory {
    match v {
        0 => FileCategory::Folder,
        1 => FileCategory::Image,
        2 => FileCategory::Video,
        3 => FileCategory::Audio,
        4 => FileCategory::Document,
        5 => FileCategory::Code,
        6 => FileCategory::Archive,
        7 => FileCategory::Executable,
        8 => FileCategory::Font,
        _ => FileCategory::Other,
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct IndexNode {
    pub parent: u32,
    pub name_id: u32,
    pub size: u64,
    pub modified_ms: i64,
    pub attrs: u32,
    pub is_dir: bool,
    pub removed: bool,
    pub category: u8,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct VolumeState {
    pub root: PathBuf,
    pub root_node: u32,
    pub cursor: Option<UsnJournalCursor>,
}

#[derive(Debug, Serialize, Deserialize)]
struct PersistedIndex {
    version: u32,
    names: Vec<String>,
    nodes: Vec<IndexNode>,
    volumes: Vec<VolumeState>,
    dir_id_map: Vec<(u64, u32)>,
}

#[derive(Debug, Clone)]
pub struct IndexStats {
    pub total_items: usize,
    pub unique_names: usize,
    pub indexing: bool,
    pub last_build_ms: u64,
    pub message: String,
}

#[derive(Debug, Clone)]
pub struct SearchHit {
    pub entry: Entry,
    pub score: u32,
}

#[derive(Debug, Clone, Default)]
pub struct SearchQuery {
    pub text: String,
    pub scope: Option<PathBuf>,
    pub category: Option<FileCategory>,
    pub include_hidden: bool,
    pub limit: usize,
}

#[derive(Default)]
struct IndexInner {
    names: Vec<String>,
    name_to_id: HashMap<String, u32>,
    name_spellings: Vec<Vec<String>>,
    nodes: Vec<IndexNode>,
    volumes: Vec<VolumeState>,
    dir_id_map: HashMap<u64, u32>,
    children_of: HashMap<u32, Vec<u32>>,
    last_build_ms: u64,
    message: String,
}

impl IndexInner {
    fn intern_name(&mut self, name: &str) -> u32 {
        if let Some(&id) = self.name_to_id.get(name) {
            return id;
        }
        let id = self.names.len() as u32;
        let owned = name.to_owned();
        let spellings = if has_han(&owned) {
            spellings_for(&owned)
        } else {
            Vec::new()
        };
        self.name_to_id.insert(owned.clone(), id);
        self.names.push(owned);
        self.name_spellings.push(spellings);
        id
    }

    fn rebuild_spellings(&mut self) {
        self.name_spellings.clear();
        self.name_spellings.reserve(self.names.len());
        for n in &self.names {
            self.name_spellings.push(if has_han(n) {
                spellings_for(n)
            } else {
                Vec::new()
            });
        }
    }

    fn rebuild_mutation_tables(&mut self) {
        if self.name_to_id.len() != self.names.len() {
            self.name_to_id.clear();
            self.name_to_id.reserve(self.names.len());
            for (i, n) in self.names.iter().enumerate() {
                self.name_to_id.insert(n.clone(), i as u32);
            }
        }
        if self.children_of.is_empty() && !self.nodes.is_empty() {
            for (idx, node) in self.nodes.iter().enumerate() {
                if !node.removed && node.parent != NO_PARENT {
                    self.children_of
                        .entry(node.parent)
                        .or_default()
                        .push(idx as u32);
                }
            }
        }
    }

    /// Drops build-only hash maps after startup/sync so resident memory stays lean.
    fn trim_search_memory(&mut self) {
        self.name_to_id.clear();
        self.name_to_id.shrink_to_fit();
        self.children_of.clear();
        self.children_of.shrink_to_fit();
    }

    fn reconstruct_path(&self, mut node_id: u32) -> PathBuf {
        let mut parts: Vec<&str> = Vec::with_capacity(8);
        let mut guard = 0usize;
        while node_id != NO_PARENT && guard < 128 {
            guard += 1;
            let Some(node) = self.nodes.get(node_id as usize) else {
                break;
            };
            if let Some(name) = self.names.get(node.name_id as usize) {
                parts.push(name);
            }
            node_id = node.parent;
        }
        let mut out = PathBuf::new();
        for part in parts.into_iter().rev() {
            out.push(part);
        }
        out
    }

    fn is_ancestry_removed(&self, mut node_id: u32) -> bool {
        let mut guard = 0usize;
        while node_id != NO_PARENT && guard < 128 {
            guard += 1;
            let Some(node) = self.nodes.get(node_id as usize) else {
                return true;
            };
            if node.removed {
                return true;
            }
            node_id = node.parent;
        }
        false
    }
}

pub struct GlobalIndex {
    inner: Arc<RwLock<IndexInner>>,
    indexing: Arc<AtomicBool>,
    indexed_count: Arc<AtomicUsize>,
    cancel_build: Arc<AtomicBool>,
}

impl Default for GlobalIndex {
    fn default() -> Self {
        Self::new()
    }
}

impl GlobalIndex {
    pub fn new() -> Self {
        Self {
            inner: Arc::new(RwLock::new(IndexInner {
                message: "索引尚未建立".into(),
                ..Default::default()
            })),
            indexing: Arc::new(AtomicBool::new(false)),
            indexed_count: Arc::new(AtomicUsize::new(0)),
            cancel_build: Arc::new(AtomicBool::new(false)),
        }
    }

    pub fn stats(&self) -> IndexStats {
        let guard = self.inner.read();
        let active_nodes = guard.nodes.iter().filter(|n| !n.removed).count();
        let is_indexing = self.indexing.load(Ordering::Relaxed);
        IndexStats {
            total_items: if active_nodes > 0 {
                active_nodes
            } else {
                self.indexed_count.load(Ordering::Relaxed)
            },
            unique_names: guard.names.len(),
            indexing: is_indexing,
            last_build_ms: guard.last_build_ms,
            message: if is_indexing {
                "正在后台建立索引…".into()
            } else {
                guard.message.clone()
            },
        }
    }

    fn snapshot_path() -> PathBuf {
        local_cache_dir().join("lumen_index_v2.bin")
    }

    /// Loads persisted binary snapshot and runs fast unprivileged USN Journal incremental refresh.
    /// When `custom_roots` is `Some(...)` (isolated tests/benchmarks), never reads or overwrites the user's cache.
    pub fn load_or_build_async(&self, custom_roots: Option<Vec<PathBuf>>) {
        if self.indexing.swap(true, Ordering::SeqCst) {
            return;
        }
        self.cancel_build.store(false, Ordering::Relaxed);
        let inner = self.inner.clone();
        let indexing = self.indexing.clone();
        let count = self.indexed_count.clone();
        let cancel = self.cancel_build.clone();
        let use_snapshot = custom_roots.is_none();

        std::thread::Builder::new()
            .name("lumen-indexer".into())
            .spawn(move || {
                let t0 = Instant::now();
                let snap = Self::snapshot_path();
                if use_snapshot && snap.exists() {
                    if let Ok(file) = File::open(&snap) {
                        if let Ok(persisted) =
                            bincode::deserialize_from::<_, PersistedIndex>(BufReader::new(file))
                        {
                            if persisted.version == SNAPSHOT_VERSION && !persisted.nodes.is_empty() {
                                let mut loaded = IndexInner {
                                    names: persisted.names,
                                    nodes: persisted.nodes,
                                    volumes: persisted.volumes,
                                    dir_id_map: persisted.dir_id_map.into_iter().collect(),
                                    ..Default::default()
                                };
                                loaded.rebuild_spellings();
                                let mut usn_ok = true;
                                let mut usn_changed_any = false;
                                for vol in loaded.volumes.clone() {
                                    if let Some(cur) = vol.cursor {
                                        match changed_parent_ids(
                                            &vol.root,
                                            cur.journal_id,
                                            cur.next_usn,
                                            8000,
                                        ) {
                                            Ok((changed_ids, new_next)) => {
                                                if !changed_ids.is_empty() {
                                                    loaded.rebuild_mutation_tables();
                                                    for fid in changed_ids {
                                                        if let Some(&dir_node) =
                                                            loaded.dir_id_map.get(&fid)
                                                        {
                                                            refresh_single_dir(&mut loaded, dir_node);
                                                            usn_changed_any = true;
                                                        }
                                                    }
                                                }
                                                if let Some(v) = loaded
                                                    .volumes
                                                    .iter_mut()
                                                    .find(|v| v.root == vol.root)
                                                {
                                                    if let Some(ref mut c) = v.cursor {
                                                        if c.next_usn != new_next {
                                                            c.next_usn = new_next;
                                                            usn_changed_any = true;
                                                        }
                                                    }
                                                }
                                            }
                                            Err(_) => {
                                                usn_ok = false;
                                                break;
                                            }
                                        }
                                    } else {
                                        usn_ok = false;
                                        break;
                                    }
                                }

                                if usn_ok {
                                    loaded.trim_search_memory();
                                    let elapsed = t0.elapsed().as_millis() as u64;
                                    loaded.last_build_ms = elapsed;
                                    loaded.message =
                                        format!("索引已就绪（USN 增量同步 {} ms）", elapsed);
                                    count.store(loaded.nodes.len(), Ordering::Relaxed);
                                    *inner.write() = loaded;
                                    if usn_changed_any {
                                        let _ = save_snapshot(&inner.read(), &snap);
                                    }
                                    indexing.store(false, Ordering::SeqCst);
                                    return;
                                }
                            }
                        }
                    }
                }

                // Clean up obsolete legacy JSON snapshot if present.
                if use_snapshot {
                    let old_json = local_cache_dir().join("lumen_index_v1.json");
                    if old_json.exists() {
                        let _ = fs::remove_file(old_json);
                    }
                }

                // Full parallel build across fixed local drives (or custom roots for isolated tests).
                let roots: Vec<PathBuf> = custom_roots.unwrap_or_else(|| {
                    list_drives()
                        .into_iter()
                        .filter(|d| d.kind == DriveKind::Fixed)
                        .map(|d| d.root)
                        .collect()
                });

                let mut fresh = build_parallel(&roots, &count, &cancel);
                fresh.trim_search_memory();
                let elapsed = t0.elapsed().as_millis() as u64;
                fresh.last_build_ms = elapsed;
                fresh.message = format!("全盘索引完成（{} ms）", elapsed);
                count.store(fresh.nodes.len(), Ordering::Relaxed);
                if use_snapshot && !cancel.load(Ordering::Relaxed) {
                    let _ = save_snapshot(&fresh, &snap);
                }
                *inner.write() = fresh;
                indexing.store(false, Ordering::SeqCst);
            })
            .ok();
    }

    pub fn refresh_directory(&self, dir: &Path) {
        let mut guard = self.inner.write();
        guard.rebuild_mutation_tables();
        if let Some(node_id) = guard
            .nodes
            .iter()
            .enumerate()
            .filter(|(_, n)| !n.removed && n.is_dir)
            .find_map(|(i, _)| {
                let p = guard.reconstruct_path(i as u32);
                p.eq_ignore_ascii_case_path(dir).then_some(i as u32)
            })
        {
            refresh_single_dir(&mut guard, node_id);
        }
        guard.trim_search_memory();
    }

    /// Searches the in-memory index using exact + fuzzy + Chinese Pinyin/initials matching.
    pub fn search(&self, q: &SearchQuery) -> Vec<SearchHit> {
        let guard = self.inner.read();
        let needle = q.text.trim();
        let limit = q.limit.max(1).min(500);
        if needle.is_empty() && q.category.is_none() {
            return Vec::new();
        }

        // First pass: match each unique name once with a single reused NameMatcher!
        let mut name_scores: Vec<Option<u32>> = vec![None; guard.names.len()];
        if needle.is_empty() {
            name_scores.fill(Some(100));
        } else {
            let mut nm = NameMatcher::new(needle);
            for (idx, name) in guard.names.iter().enumerate() {
                if let Some(s) = nm.score_with_cached_spellings(name, &guard.name_spellings[idx]) {
                    name_scores[idx] = Some(s);
                }
            }
        }

        let want_cat_u8 = q.category.map(cat_to_u8);
        let scope_lower = q
            .scope
            .as_ref()
            .map(|s| s.to_string_lossy().to_ascii_lowercase());

        let mut ranked: Vec<(u32, u32, Option<PathBuf>)> = Vec::new();
        for (node_idx, node) in guard.nodes.iter().enumerate() {
            if node.removed || node.parent == NO_PARENT {
                continue;
            }
            if let Some(want_c) = want_cat_u8 {
                if node.category != want_c {
                    continue;
                }
            }
            if !q.include_hidden && (node.attrs & lumen_core::attrs::HIDDEN != 0) {
                continue;
            }
            let Some(score) = name_scores.get(node.name_id as usize).copied().flatten() else {
                continue;
            };
            if guard.is_ancestry_removed(node.parent) {
                continue;
            }

            let path_opt = if let Some(ref sc) = scope_lower {
                let path = guard.reconstruct_path(node_idx as u32);
                if !path.to_string_lossy().to_ascii_lowercase().starts_with(sc) {
                    continue;
                }
                Some(path)
            } else {
                None
            };
            ranked.push((score, node_idx as u32, path_opt));
        }

        ranked.sort_by(|a, b| {
            b.0.cmp(&a.0).then_with(|| {
                let na = &guard.names[guard.nodes[a.1 as usize].name_id as usize];
                let nb = &guard.names[guard.nodes[b.1 as usize].name_id as usize];
                lumen_core::natural_cmp(na, nb)
            })
        });
        ranked.truncate(limit);

        ranked
            .into_iter()
            .map(|(score, node_idx, path_opt)| {
                let node = &guard.nodes[node_idx as usize];
                let name = &guard.names[node.name_id as usize];
                let ext = split_extension(name, node.is_dir);
                let cat = u8_to_cat(node.category);
                let path = path_opt.unwrap_or_else(|| guard.reconstruct_path(node_idx));
                SearchHit {
                    score,
                    entry: Entry {
                        name: Arc::from(name.as_str()),
                        display_name: None,
                        ext: Arc::from(ext),
                        path,
                        kind: if node.is_dir {
                            EntryKind::Dir
                        } else {
                            EntryKind::File
                        },
                        category: cat,
                        size: node.size,
                        modified_ms: node.modified_ms,
                        created_ms: node.modified_ms,
                        attrs: node.attrs,
                        media: None,
                        computed_dir_size: None,
                    },
                }
            })
            .collect()
    }
}

fn build_parallel(
    roots: &[PathBuf],
    counter: &AtomicUsize,
    cancel: &AtomicBool,
) -> IndexInner {
    if roots.len() <= 1 {
        let mut fresh = IndexInner::default();
        if let Some(root) = roots.first() {
            build_single_root(&mut fresh, root, counter, cancel);
        }
        return fresh;
    }

    let shards: Vec<IndexInner> = std::thread::scope(|scope| {
        let handles: Vec<_> = roots
            .iter()
            .map(|root| {
                scope.spawn(move || {
                    let mut local = IndexInner::default();
                    if !cancel.load(Ordering::Relaxed) {
                        build_single_root(&mut local, root, counter, cancel);
                    }
                    local
                })
            })
            .collect();
        handles.into_iter().filter_map(|h| h.join().ok()).collect()
    });

    let total_nodes: usize = shards.iter().map(|s| s.nodes.len()).sum();
    let mut merged = IndexInner::default();
    merged.nodes.reserve(total_nodes);
    for shard in shards {
        let node_offset = merged.nodes.len() as u32;
        let mut name_remap = Vec::with_capacity(shard.names.len());
        for (idx, name) in shard.names.into_iter().enumerate() {
            let new_id = if let Some(&existing) = merged.name_to_id.get(&name) {
                existing
            } else {
                let id = merged.names.len() as u32;
                merged.name_to_id.insert(name.clone(), id);
                merged.names.push(name);
                merged.name_spellings.push(shard.name_spellings[idx].clone());
                id
            };
            name_remap.push(new_id);
        }
        for mut node in shard.nodes {
            if node.parent != NO_PARENT {
                node.parent += node_offset;
            }
            node.name_id = name_remap[node.name_id as usize];
            merged.nodes.push(node);
        }
        for mut vol in shard.volumes {
            vol.root_node += node_offset;
            merged.volumes.push(vol);
        }
        for (fid, nid) in shard.dir_id_map {
            merged.dir_id_map.insert(fid, nid + node_offset);
        }
    }
    merged
}

fn build_single_root(
    fresh: &mut IndexInner,
    root: &Path,
    count: &AtomicUsize,
    cancel: &AtomicBool,
) {
    let cursor = volume_root(root).and_then(|vr| query_journal(&vr));
    let root_str = root.to_string_lossy().into_owned();
    let root_name_id = fresh.intern_name(&root_str);
    let root_node_id = fresh.nodes.len() as u32;
    fresh.nodes.push(IndexNode {
        parent: NO_PARENT,
        name_id: root_name_id,
        size: 0,
        modified_ms: 0,
        attrs: 0x10,
        is_dir: true,
        removed: false,
        category: cat_to_u8(FileCategory::Folder),
    });
    if let Some(fid) = file_id(root) {
        fresh.dir_id_map.insert(fid, root_node_id);
    }
    walk_subtree_into(fresh, root, root_node_id, count, cancel);
    fresh.volumes.push(VolumeState {
        root: root.to_path_buf(),
        root_node: root_node_id,
        cursor,
    });
}

trait PathEqIgnoreCase {
    fn eq_ignore_ascii_case_path(&self, other: &Path) -> bool;
}

impl PathEqIgnoreCase for Path {
    fn eq_ignore_ascii_case_path(&self, other: &Path) -> bool {
        self.to_string_lossy()
            .eq_ignore_ascii_case(&other.to_string_lossy())
    }
}

fn should_prune_folder(name: &str, attrs: u32) -> bool {
    if attrs & (lumen_core::attrs::SYSTEM | lumen_core::attrs::REPARSE_POINT) != 0 {
        return true;
    }
    matches!(
        name.to_ascii_lowercase().as_str(),
        "$recycle.bin"
            | "system volume information"
            | "winsxs"
            | "node_modules"
            | ".git"
            | "target"
            | "__pycache__"
    )
}

fn walk_subtree_into(
    inner: &mut IndexInner,
    root_path: &Path,
    root_node: u32,
    counter: &AtomicUsize,
    cancel: &AtomicBool,
) {
    let mut stack = vec![(root_path.to_path_buf(), root_node)];
    let mut seen: HashSet<PathBuf> = HashSet::new();

    while let Some((dir, parent_node)) = stack.pop() {
        if cancel.load(Ordering::Relaxed) {
            return;
        }
        let Ok(entries) = list_dir_all(&dir) else {
            continue;
        };
        for e in entries {
            let name_id = inner.intern_name(&e.name);
            let node_id = inner.nodes.len() as u32;
            let is_dir = e.is_dir();
            inner.nodes.push(IndexNode {
                parent: parent_node,
                name_id,
                size: e.size,
                modified_ms: e.modified_ms,
                attrs: e.attrs,
                is_dir,
                removed: false,
                category: cat_to_u8(e.category),
            });
            let total = counter.fetch_add(1, Ordering::Relaxed) + 1;
            if total % 4096 == 0 && cancel.load(Ordering::Relaxed) {
                return;
            }
            if is_dir && !e.is_symlink() && !should_prune_folder(&e.name, e.attrs) {
                if seen.insert(e.path.clone()) {
                    if let Some(fid) = file_id(&e.path) {
                        inner.dir_id_map.insert(fid, node_id);
                    }
                    stack.push((e.path, node_id));
                }
            }
        }
    }
}

fn refresh_single_dir(inner: &mut IndexInner, dir_node: u32) {
    let dir_path = inner.reconstruct_path(dir_node);
    let Ok(live_entries) = list_dir_all(&dir_path) else {
        return;
    };
    if let Some(old_children) = inner.children_of.remove(&dir_node) {
        for cid in old_children {
            if let Some(n) = inner.nodes.get_mut(cid as usize) {
                n.removed = true;
            }
        }
    }
    let mut new_children = Vec::with_capacity(live_entries.len());
    for e in live_entries {
        let name_id = inner.intern_name(&e.name);
        let nid = inner.nodes.len() as u32;
        inner.nodes.push(IndexNode {
            parent: dir_node,
            name_id,
            size: e.size,
            modified_ms: e.modified_ms,
            attrs: e.attrs,
            is_dir: e.is_dir(),
            removed: false,
            category: cat_to_u8(e.category),
        });
        new_children.push(nid);
    }
    inner.children_of.insert(dir_node, new_children);
}

fn save_snapshot(inner: &IndexInner, snap_path: &Path) -> anyhow::Result<()> {
    if let Some(parent) = snap_path.parent() {
        fs::create_dir_all(parent)?;
    }
    let tmp = snap_path.with_extension("bin.tmp");
    let persisted = PersistedIndex {
        version: SNAPSHOT_VERSION,
        names: inner.names.clone(),
        nodes: inner.nodes.clone(),
        volumes: inner.volumes.clone(),
        dir_id_map: inner.dir_id_map.iter().map(|(&k, &v)| (k, v)).collect(),
    };
    let file = File::create(&tmp)?;
    bincode::serialize_into(BufWriter::new(file), &persisted)?;
    if snap_path.exists() {
        let _ = fs::remove_file(snap_path);
    }
    fs::rename(tmp, snap_path)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    #[test]
    fn builds_index_and_finds_chinese_pinyin() {
        let dir = TempDir::new().unwrap();
        fs::write(dir.path().join("设计规范V2.md"), "hello").unwrap();
        fs::write(dir.path().join("budget_2026.xlsx"), "123").unwrap();

        let idx = GlobalIndex::new();
        idx.load_or_build_async(Some(vec![dir.path().to_path_buf()]));
        for _ in 0..100 {
            if !idx.stats().indexing && idx.stats().total_items > 0 {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(30));
        }

        let hits = idx.search(&SearchQuery {
            text: "sjgf".into(),
            scope: Some(dir.path().to_path_buf()),
            category: None,
            include_hidden: false,
            limit: 20,
        });
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].entry.name.as_ref(), "设计规范V2.md");
    }
}
