use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};

#[derive(Debug, Clone)]
pub struct FolderSizeSummary {
    pub bytes: u64,
    pub files: u64,
    pub folders: u64,
}

#[derive(Debug, Clone)]
pub struct SpaceNode {
    pub name: String,
    pub path: PathBuf,
    pub size: u64,
    pub is_dir: bool,
    pub children_count: u64,
}

#[derive(Debug, Clone)]
pub struct DiskAnalysisReport {
    pub root: PathBuf,
    pub total_bytes: u64,
    pub total_files: u64,
    pub total_folders: u64,
    pub top_entries: Vec<SpaceNode>,
    pub largest_files: Vec<SpaceNode>,
}

/// Asynchronous, bounded, cancellable directory size calculation (does not follow symlinks/junctions).
pub fn compute_folder_size(dir: &Path, cancel: &AtomicBool) -> Option<FolderSizeSummary> {
    let meta = fs::symlink_metadata(dir).ok()?;
    if !meta.is_dir() {
        return Some(FolderSizeSummary {
            bytes: meta.len(),
            files: 1,
            folders: 0,
        });
    }

    let mut bytes = 0u64;
    let mut files = 0u64;
    let mut folders = 0u64;
    let mut stack = vec![dir.to_path_buf()];

    while let Some(cur) = stack.pop() {
        if cancel.load(Ordering::Relaxed) {
            return None;
        }
        let Ok(rd) = fs::read_dir(&cur) else { continue };
        for entry in rd.flatten() {
            if cancel.load(Ordering::Relaxed) {
                return None;
            }
            let Ok(m) = entry.metadata() else { continue };
            if m.file_type().is_symlink() {
                continue;
            }
            if m.is_dir() {
                folders += 1;
                stack.push(entry.path());
            } else {
                files += 1;
                bytes += m.len();
            }
        }
    }

    Some(FolderSizeSummary {
        bytes,
        files,
        folders,
    })
}

/// Scans `root` to produce top-level space breakdown + top N largest files for the Space Analyzer.
pub fn analyze_directory_space(
    root: &Path,
    cancel: &AtomicBool,
    top_n_files: usize,
) -> Option<DiskAnalysisReport> {
    let rd = fs::read_dir(root).ok()?;
    let mut top_entries = Vec::new();
    let mut largest_files: Vec<SpaceNode> = Vec::new();
    let mut total_bytes = 0u64;
    let mut total_files = 0u64;
    let mut total_folders = 0u64;

    for entry in rd.flatten() {
        if cancel.load(Ordering::Relaxed) {
            return None;
        }
        let p = entry.path();
        let name = entry.file_name().to_string_lossy().into_owned();
        let Ok(m) = fs::symlink_metadata(&p) else { continue };
        if m.file_type().is_symlink() {
            continue;
        }
        if m.is_dir() {
            total_folders += 1;
            let mut dir_bytes = 0u64;
            let mut dir_items = 0u64;
            let mut stack = vec![p.clone()];
            while let Some(sub) = stack.pop() {
                if cancel.load(Ordering::Relaxed) {
                    return None;
                }
                let Ok(srd) = fs::read_dir(&sub) else { continue };
                for se in srd.flatten() {
                    let Ok(sm) = se.metadata() else { continue };
                    if sm.file_type().is_symlink() {
                        continue;
                    }
                    if sm.is_dir() {
                        total_folders += 1;
                        dir_items += 1;
                        stack.push(se.path());
                    } else {
                        total_files += 1;
                        dir_items += 1;
                        let sz = sm.len();
                        dir_bytes += sz;
                        insert_top_file(&mut largest_files, top_n_files, se.path(), sz);
                    }
                }
            }
            total_bytes += dir_bytes;
            top_entries.push(SpaceNode {
                name,
                path: p,
                size: dir_bytes,
                is_dir: true,
                children_count: dir_items,
            });
        } else {
            total_files += 1;
            let sz = m.len();
            total_bytes += sz;
            top_entries.push(SpaceNode {
                name,
                path: p.clone(),
                size: sz,
                is_dir: false,
                children_count: 1,
            });
            insert_top_file(&mut largest_files, top_n_files, p, sz);
        }
    }

    top_entries.sort_by(|a, b| b.size.cmp(&a.size));
    largest_files.sort_by(|a, b| b.size.cmp(&a.size));

    Some(DiskAnalysisReport {
        root: root.to_path_buf(),
        total_bytes,
        total_files,
        total_folders,
        top_entries,
        largest_files,
    })
}

fn insert_top_file(list: &mut Vec<SpaceNode>, max_n: usize, path: PathBuf, size: u64) {
    if max_n == 0 || size == 0 {
        return;
    }
    if list.len() >= max_n && list.last().is_some_and(|x| x.size >= size) {
        return;
    }
    let name = path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    list.push(SpaceNode {
        name,
        path,
        size,
        is_dir: false,
        children_count: 1,
    });
    list.sort_by(|a, b| b.size.cmp(&a.size));
    if list.len() > max_n {
        list.truncate(max_n);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    #[test]
    fn computes_nested_sizes_and_space_report_and_respects_cancel() {
        let tmp = TempDir::new().unwrap();
        let sub = tmp.path().join("视频素材");
        fs::create_dir_all(&sub).unwrap();
        fs::write(sub.join("clip1.mp4"), &[0u8; 5000]).unwrap();
        fs::write(tmp.path().join("readme.md"), &[0u8; 300]).unwrap();

        let cancel = AtomicBool::new(false);
        let sum = compute_folder_size(tmp.path(), &cancel).unwrap();
        assert_eq!(sum.bytes, 5300);
        assert_eq!(sum.files, 2);
        assert_eq!(sum.folders, 1);

        let report = analyze_directory_space(tmp.path(), &cancel, 5).unwrap();
        assert_eq!(report.total_bytes, 5300);
        assert_eq!(report.largest_files[0].name, "clip1.mp4");
        assert_eq!(report.top_entries[0].name, "视频素材");

        let cancelled = AtomicBool::new(true);
        assert!(compute_folder_size(tmp.path(), &cancelled).is_none());
    }
}
