use std::collections::HashMap;
use std::fs::{self, File};
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};

use sha2::{Digest, Sha256};

#[derive(Debug, Clone)]
pub struct DuplicateGroup {
    pub size: u64,
    pub hash_hex: String,
    pub paths: Vec<PathBuf>,
}

fn partial_fingerprint(path: &Path, size: u64) -> Option<[u8; 32]> {
    let mut f = File::open(path).ok()?;
    let mut hasher = Sha256::new();
    let mut buf = [0u8; 4096];
    let n1 = f.read(&mut buf).ok()?;
    hasher.update(&buf[..n1]);
    if size > 8192 {
        f.seek(SeekFrom::End(-4096)).ok()?;
        let n2 = f.read(&mut buf).ok()?;
        hasher.update(&buf[..n2]);
    }
    Some(hasher.finalize().into())
}

fn full_sha256(path: &Path, cancel: &AtomicBool) -> Option<String> {
    let mut f = File::open(path).ok()?;
    let mut hasher = Sha256::new();
    let mut buf = vec![0u8; 256 * 1024];
    loop {
        if cancel.load(Ordering::Relaxed) {
            return None;
        }
        let n = f.read(&mut buf).ok()?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    let digest = hasher.finalize();
    Some(digest.iter().map(|b| format!("{b:02x}")).collect())
}

/// Finds exact duplicate files (never deletes anything automatically):
/// Phase 1: group by exact byte size
/// Phase 2: partial head+tail fingerprint
/// Phase 3: full SHA-256 content verification
pub fn find_duplicate_files(root: &Path, min_size: u64, cancel: &AtomicBool) -> Vec<DuplicateGroup> {
    let mut by_size: HashMap<u64, Vec<PathBuf>> = HashMap::new();
    let mut stack = vec![root.to_path_buf()];

    while let Some(dir) = stack.pop() {
        if cancel.load(Ordering::Relaxed) {
            return Vec::new();
        }
        let Ok(rd) = fs::read_dir(&dir) else { continue };
        for entry in rd.flatten() {
            let Ok(m) = entry.metadata() else { continue };
            if m.file_type().is_symlink() {
                continue;
            }
            if m.is_dir() {
                stack.push(entry.path());
            } else if m.len() >= min_size {
                by_size.entry(m.len()).or_default().push(entry.path());
            }
        }
    }

    let mut groups = Vec::new();
    for (size, candidates) in by_size {
        if candidates.len() < 2 {
            continue;
        }
        if cancel.load(Ordering::Relaxed) {
            return Vec::new();
        }
        let mut by_partial: HashMap<[u8; 32], Vec<PathBuf>> = HashMap::new();
        for p in candidates {
            if let Some(fp) = partial_fingerprint(&p, size) {
                by_partial.entry(fp).or_default().push(p);
            }
        }
        for (_, partial_group) in by_partial {
            if partial_group.len() < 2 {
                continue;
            }
            let mut by_full: HashMap<String, Vec<PathBuf>> = HashMap::new();
            for p in partial_group {
                if let Some(hex) = full_sha256(&p, cancel) {
                    by_full.entry(hex).or_default().push(p);
                }
            }
            for (hash_hex, paths) in by_full {
                if paths.len() >= 2 {
                    groups.push(DuplicateGroup {
                        size,
                        hash_hex,
                        paths,
                    });
                }
            }
        }
    }

    groups.sort_by(|a, b| (b.size * b.paths.len() as u64).cmp(&(a.size * a.paths.len() as u64)));
    groups
}

/// Finds completely empty subdirectories inside `root`.
pub fn find_empty_folders(root: &Path, cancel: &AtomicBool) -> Vec<PathBuf> {
    let mut empty = Vec::new();
    let mut stack = vec![root.to_path_buf()];
    while let Some(dir) = stack.pop() {
        if cancel.load(Ordering::Relaxed) {
            return Vec::new();
        }
        let Ok(rd) = fs::read_dir(&dir) else { continue };
        let mut count = 0usize;
        for entry in rd.flatten() {
            count += 1;
            let Ok(m) = entry.metadata() else { continue };
            if m.is_dir() && !m.file_type().is_symlink() {
                stack.push(entry.path());
            }
        }
        if count == 0 && dir != root {
            empty.push(dir);
        }
    }
    empty.sort();
    empty
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    #[test]
    fn finds_exact_duplicates_not_same_size_or_head_tail_collisions() {
        let tmp = TempDir::new().unwrap();
        let mut a = vec![1u8; 20_000];
        let mut c = vec![1u8; 20_000];
        c[10_000] = 99; // differs only in the middle (outside head+tail partial fingerprint!)

        fs::write(tmp.path().join("a.bin"), &a).unwrap();
        fs::write(tmp.path().join("b.bin"), &a).unwrap();
        fs::write(tmp.path().join("c_diff_mid.bin"), &c).unwrap();
        a[0] = 2;
        fs::write(tmp.path().join("d_diff_size.bin"), &a[..19_999]).unwrap();
        fs::create_dir_all(tmp.path().join("empty_sub")).unwrap();

        let cancel = AtomicBool::new(false);
        let dups = find_duplicate_files(tmp.path(), 1, &cancel);
        assert_eq!(dups.len(), 1);
        assert_eq!(dups[0].paths.len(), 2);
        assert!(!dups[0].paths.iter().any(|p| p.ends_with("c_diff_mid.bin")));

        let empties = find_empty_folders(tmp.path(), &cancel);
        assert_eq!(empties, vec![tmp.path().join("empty_sub")]);
    }
}
