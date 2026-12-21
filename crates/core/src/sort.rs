use std::cmp::Ordering;

use serde::{Deserialize, Serialize};

use crate::entry::Entry;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum SortKey {
    #[default]
    Name,
    Modified,
    Size,
    Kind,
    Created,
    Resolution,
    Duration,
}

impl SortKey {
    pub fn label_zh(self) -> &'static str {
        match self {
            Self::Name => "名称",
            Self::Modified => "修改时间",
            Self::Size => "大小",
            Self::Kind => "类型",
            Self::Created => "创建时间",
            Self::Resolution => "分辨率",
            Self::Duration => "时长",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum SortDir {
    #[default]
    Asc,
    Desc,
}

impl SortDir {
    pub fn toggle(self) -> Self {
        match self {
            Self::Asc => Self::Desc,
            Self::Desc => Self::Asc,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct SortSpec {
    pub key: SortKey,
    pub dir: SortDir,
    pub folders_first: bool,
}

impl Default for SortSpec {
    fn default() -> Self {
        Self {
            key: SortKey::Name,
            dir: SortDir::Asc,
            folders_first: true,
        }
    }
}

/// Windows Explorer-compatible natural order comparison (`file2` < `file10`, case-insensitive).
pub fn natural_cmp(a: &str, b: &str) -> Ordering {
    let mut ia = a.char_indices().peekable();
    let mut ib = b.char_indices().peekable();

    while let (Some(&(_, ca)), Some(&(_, cb))) = (ia.peek(), ib.peek()) {
        if ca.is_ascii_digit() && cb.is_ascii_digit() {
            // Skip leading zeros while tracking count so `"01"` vs `"1"` stays deterministic.
            let mut za = 0usize;
            while let Some(&(_, c)) = ia.peek() {
                if c == '0' {
                    za += 1;
                    ia.next();
                } else {
                    break;
                }
            }
            let mut zb = 0usize;
            while let Some(&(_, c)) = ib.peek() {
                if c == '0' {
                    zb += 1;
                    ib.next();
                } else {
                    break;
                }
            }

            let start_a = ia.peek().map_or(a.len(), |&(i, _)| i);
            while let Some(&(_, c)) = ia.peek() {
                if c.is_ascii_digit() {
                    ia.next();
                } else {
                    break;
                }
            }
            let end_a = ia.peek().map_or(a.len(), |&(i, _)| i);

            let start_b = ib.peek().map_or(b.len(), |&(i, _)| i);
            while let Some(&(_, c)) = ib.peek() {
                if c.is_ascii_digit() {
                    ib.next();
                } else {
                    break;
                }
            }
            let end_b = ib.peek().map_or(b.len(), |&(i, _)| i);

            let num_a = &a[start_a..end_a];
            let num_b = &b[start_b..end_b];

            match num_a.len().cmp(&num_b.len()) {
                Ordering::Equal => match num_a.cmp(num_b) {
                    Ordering::Equal => {
                        if za != zb {
                            return za.cmp(&zb);
                        }
                    }
                    ord => return ord,
                },
                ord => return ord,
            }
        } else {
            let la = ca.to_ascii_lowercase();
            let lb = cb.to_ascii_lowercase();
            if la != lb {
                return la.cmp(&lb);
            }
            ia.next();
            ib.next();
        }
    }

    a.len().cmp(&b.len())
}

pub fn sort_entries(entries: &mut [Entry], spec: SortSpec) {
    entries.sort_by(|a, b| compare_entries(a, b, spec));
}

pub fn compare_entries(a: &Entry, b: &Entry, spec: SortSpec) -> Ordering {
    if spec.folders_first {
        match (a.is_dir(), b.is_dir()) {
            (true, false) => return Ordering::Less,
            (false, true) => return Ordering::Greater,
            _ => {}
        }
    }

    let primary = match spec.key {
        SortKey::Name => natural_cmp(a.shown_name(), b.shown_name()),
        SortKey::Modified => a.modified_ms.cmp(&b.modified_ms),
        SortKey::Created => a.created_ms.cmp(&b.created_ms),
        SortKey::Size => a.effective_size().cmp(&b.effective_size()),
        SortKey::Kind => a
            .category
            .label_zh()
            .cmp(b.category.label_zh())
            .then_with(|| natural_cmp(&a.ext, &b.ext)),
        SortKey::Resolution => {
            let pa = a.media.map_or(0u64, |m| m.width as u64 * m.height as u64);
            let pb = b.media.map_or(0u64, |m| m.width as u64 * m.height as u64);
            pa.cmp(&pb)
        }
        SortKey::Duration => {
            let da = a.media.map_or(0u64, |m| m.duration_ms);
            let db = b.media.map_or(0u64, |m| m.duration_ms);
            da.cmp(&db)
        }
    };

    let ordered = match spec.dir {
        SortDir::Asc => primary,
        SortDir::Desc => primary.reverse(),
    };

    ordered.then_with(|| natural_cmp(a.shown_name(), b.shown_name()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn natural_order_handles_numbers_and_case() {
        let mut names = vec!["file10.png", "file2.png", "File1.png", "file02.png", "a.txt"];
        names.sort_by(|a, b| natural_cmp(a, b));
        assert_eq!(
            names,
            vec!["a.txt", "File1.png", "file2.png", "file02.png", "file10.png"]
        );
    }
}
