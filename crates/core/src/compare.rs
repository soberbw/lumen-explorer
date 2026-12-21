use std::collections::HashMap;

use crate::entry::Entry;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DiffKind {
    Identical,
    LeftOnly,
    RightOnly,
    LeftNewer,
    RightNewer,
    DifferentSize,
}

impl DiffKind {
    pub fn label_zh(self) -> &'static str {
        match self {
            Self::Identical => "相同",
            Self::LeftOnly => "仅左侧",
            Self::RightOnly => "仅右侧",
            Self::LeftNewer => "左侧较新",
            Self::RightNewer => "右侧较新",
            Self::DifferentSize => "大小不同",
        }
    }
}

#[derive(Debug, Clone)]
pub struct CompareReport {
    pub left_status: HashMap<String, DiffKind>,
    pub right_status: HashMap<String, DiffKind>,
    pub left_only_count: usize,
    pub right_only_count: usize,
    pub newer_or_diff_count: usize,
}

pub fn compare_listings(left: &[Entry], right: &[Entry]) -> CompareReport {
    let mut left_map: HashMap<String, &Entry> = HashMap::with_capacity(left.len());
    for e in left {
        left_map.insert(e.name.to_lowercase(), e);
    }

    let mut right_map: HashMap<String, &Entry> = HashMap::with_capacity(right.len());
    for e in right {
        right_map.insert(e.name.to_lowercase(), e);
    }

    let mut left_status = HashMap::with_capacity(left.len());
    let mut right_status = HashMap::with_capacity(right.len());
    let mut left_only_count = 0usize;
    let mut right_only_count = 0usize;
    let mut newer_or_diff_count = 0usize;

    for (key, le) in &left_map {
        match right_map.get(key) {
            None => {
                left_status.insert(key.clone(), DiffKind::LeftOnly);
                left_only_count += 1;
            }
            Some(re) => {
                let (lk, rk) = if le.is_dir() != re.is_dir() {
                    newer_or_diff_count += 1;
                    (DiffKind::DifferentSize, DiffKind::DifferentSize)
                } else if !le.is_dir() && le.size != re.size {
                    newer_or_diff_count += 1;
                    if (le.modified_ms - re.modified_ms).abs() > 2000 {
                        if le.modified_ms > re.modified_ms {
                            (DiffKind::LeftNewer, DiffKind::LeftNewer)
                        } else {
                            (DiffKind::RightNewer, DiffKind::RightNewer)
                        }
                    } else {
                        (DiffKind::DifferentSize, DiffKind::DifferentSize)
                    }
                } else if !le.is_dir() && (le.modified_ms - re.modified_ms).abs() > 2000 {
                    newer_or_diff_count += 1;
                    if le.modified_ms > re.modified_ms {
                        (DiffKind::LeftNewer, DiffKind::LeftNewer)
                    } else {
                        (DiffKind::RightNewer, DiffKind::RightNewer)
                    }
                } else {
                    (DiffKind::Identical, DiffKind::Identical)
                };
                left_status.insert(key.clone(), lk);
                right_status.insert(key.clone(), rk);
            }
        }
    }

    for key in right_map.keys() {
        if !left_map.contains_key(key) {
            right_status.insert(key.clone(), DiffKind::RightOnly);
            right_only_count += 1;
        }
    }

    CompareReport {
        left_status,
        right_status,
        left_only_count,
        right_only_count,
        newer_or_diff_count,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::entry::{EntryKind, FileCategory};
    use std::path::PathBuf;
    use std::sync::Arc;

    fn mk(name: &str, size: u64, modified_ms: i64) -> Entry {
        Entry {
            path: PathBuf::from(name),
            name: Arc::from(name),
            display_name: None,
            ext: Arc::from("txt"),
            kind: EntryKind::File,
            category: FileCategory::Document,
            size,
            modified_ms,
            created_ms: modified_ms,
            attrs: 0,
            media: None,
            computed_dir_size: None,
        }
    }

    #[test]
    fn compares_same_left_only_right_only_and_newer_consistently() {
        let left = vec![mk("same.txt", 10, 5000), mk("a.txt", 20, 10_000), mk("only_l.txt", 1, 1000)];
        let right = vec![mk("SAME.txt", 10, 5500), mk("a.txt", 15, 5000), mk("only_r.txt", 1, 1000)];
        let rep = compare_listings(&left, &right);
        assert_eq!(rep.left_only_count, 1);
        assert_eq!(rep.right_only_count, 1);
        assert_eq!(rep.newer_or_diff_count, 1);
        assert_eq!(rep.left_status.get("same.txt"), Some(&DiffKind::Identical));
        assert_eq!(rep.left_status.get("a.txt"), Some(&DiffKind::LeftNewer));
        assert_eq!(rep.right_status.get("a.txt"), Some(&DiffKind::LeftNewer));
    }
}
