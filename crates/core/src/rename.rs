use std::collections::{HashMap, HashSet};

use regex::RegexBuilder;
use serde::{Deserialize, Serialize};

use crate::format::date_yyyymmdd_from_ms;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RenameInput {
    pub name: String,
    pub is_dir: bool,
    pub modified_ms: i64,
    pub created_ms: i64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum CaseMode {
    Lower,
    Upper,
    Title,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum RenameMode {
    FindReplace {
        find: String,
        replace: String,
        case_insensitive: bool,
        use_regex: bool,
    },
    Template {
        pattern: String,
        start: i64,
        step: i64,
    },
    Case(CaseMode),
    PrefixSuffix {
        prefix: String,
        suffix: String,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RenameSpec {
    pub mode: RenameMode,
    pub include_ext: bool,
    /// Names of sibling entries in the same directory NOT participating in this batch.
    pub existing_siblings: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RenameIssue {
    Empty,
    InvalidChars,
    TrailingDotOrSpace,
    ReservedDeviceName,
    TooLong,
    DuplicateInBatch,
    CollidesWithExisting,
    BadRegex(String),
}

impl RenameIssue {
    pub fn message_zh(&self) -> String {
        match self {
            Self::Empty => "名称不能为空".to_owned(),
            Self::InvalidChars => "包含非法字符 (< > : \" / \\ | ? *)".to_owned(),
            Self::TrailingDotOrSpace => "不能以空格或英文句点结尾".to_owned(),
            Self::ReservedDeviceName => "属于 Windows 系统保留名称".to_owned(),
            Self::TooLong => "文件名过长（超过 255 字符）".to_owned(),
            Self::DuplicateInBatch => "与批量列表中的其他目标名称重复".to_owned(),
            Self::CollidesWithExisting => "与目录中已存在的其他文件重名".to_owned(),
            Self::BadRegex(e) => format!("正则表达式无效：{e}"),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RenamePreviewItem {
    pub old_name: String,
    pub new_name: String,
    pub changed: bool,
    pub issue: Option<RenameIssue>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RenameStep {
    pub from: String,
    pub to: String,
}

pub fn split_stem_ext(name: &str, is_dir: bool) -> (&str, &str) {
    if is_dir {
        return (name, "");
    }
    match name.rfind('.') {
        Some(idx) if idx > 0 => (&name[..idx], &name[idx..]),
        _ => (name, ""),
    }
}

pub fn validate_windows_filename(name: &str) -> Option<RenameIssue> {
    if name.is_empty() {
        return Some(RenameIssue::Empty);
    }
    if name.chars().count() > 255 {
        return Some(RenameIssue::TooLong);
    }
    if name
        .chars()
        .any(|c| c < '\u{0020}' || matches!(c, '<' | '>' | ':' | '"' | '/' | '\\' | '|' | '?' | '*'))
    {
        return Some(RenameIssue::InvalidChars);
    }
    if name.ends_with(' ') || name.ends_with('.') {
        return Some(RenameIssue::TrailingDotOrSpace);
    }
    let stem = name.split('.').next().unwrap_or(name);
    let upper = stem.to_ascii_uppercase();
    let is_reserved = matches!(
        upper.as_str(),
        "CON"
            | "PRN"
            | "AUX"
            | "NUL"
            | "COM1"
            | "COM2"
            | "COM3"
            | "COM4"
            | "COM5"
            | "COM6"
            | "COM7"
            | "COM8"
            | "COM9"
            | "LPT1"
            | "LPT2"
            | "LPT3"
            | "LPT4"
            | "LPT5"
            | "LPT6"
            | "LPT7"
            | "LPT8"
            | "LPT9"
    );
    if is_reserved {
        return Some(RenameIssue::ReservedDeviceName);
    }
    None
}

fn to_title_case(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut new_word = true;
    for ch in s.chars() {
        if ch.is_alphanumeric() {
            if new_word {
                for up in ch.to_uppercase() {
                    out.push(up);
                }
                new_word = false;
            } else {
                for lo in ch.to_lowercase() {
                    out.push(lo);
                }
            }
        } else {
            out.push(ch);
            new_word = true;
        }
    }
    out
}

fn apply_template(pattern: &str, idx: usize, start: i64, step: i64, item: &RenameInput) -> String {
    let (stem, ext_with_dot) = split_stem_ext(&item.name, item.is_dir);
    let ext = ext_with_dot.strip_prefix('.').unwrap_or("");
    let num = start + (idx as i64) * step;
    let date = date_yyyymmdd_from_ms(item.modified_ms);
    let created = date_yyyymmdd_from_ms(item.created_ms);
    let today = date_yyyymmdd_from_ms(0);

    let mut out = pattern
        .replace("{name}", stem)
        .replace("{ext}", ext)
        .replace("{date}", &date)
        .replace("{created}", &created)
        .replace("{today}", &today)
        .replace("{n}", &num.to_string());

    // Handle padded counters like {n:03}
    for pad in 2..=8usize {
        let token = format!("{{n:0{pad}}}");
        if out.contains(&token) {
            let formatted = if num < 0 {
                format!("-{:0width$}", -num, width = pad)
            } else {
                format!("{num:0width$}", width = pad)
            };
            out = out.replace(&token, &formatted);
        }
    }

    out
}

pub fn preview_rename(items: &[RenameInput], spec: &RenameSpec) -> Vec<RenamePreviewItem> {
    let compiled_regex = match &spec.mode {
        RenameMode::FindReplace {
            find,
            case_insensitive,
            use_regex: true,
            ..
        } if !find.is_empty() => Some(
            RegexBuilder::new(find)
                .case_insensitive(*case_insensitive)
                .build(),
        ),
        _ => None,
    };

    let mut results: Vec<RenamePreviewItem> = items
        .iter()
        .enumerate()
        .map(|(idx, item)| {
            let (stem, ext_dot) = split_stem_ext(&item.name, item.is_dir);
            let target = if spec.include_ext { &item.name } else { stem };

            let mut regex_err: Option<String> = None;
            let transformed = match &spec.mode {
                RenameMode::FindReplace {
                    find,
                    replace,
                    case_insensitive,
                    use_regex,
                } => {
                    if find.is_empty() {
                        target.to_owned()
                    } else if *use_regex {
                        match &compiled_regex {
                            Some(Ok(re)) => re.replace_all(target, replace.as_str()).into_owned(),
                            Some(Err(e)) => {
                                regex_err = Some(e.to_string());
                                target.to_owned()
                            }
                            None => target.to_owned(),
                        }
                    } else if *case_insensitive {
                        let mut out = String::with_capacity(target.len());
                        let lower_target = target.to_lowercase();
                        let lower_find = find.to_lowercase();
                        if lower_find.is_empty() {
                            target.to_owned()
                        } else {
                            let mut pos = 0usize;
                            while let Some(rel) = lower_target[pos..].find(&lower_find) {
                                let abs = pos + rel;
                                if target.is_char_boundary(pos) && target.is_char_boundary(abs) {
                                    out.push_str(&target[pos..abs]);
                                    out.push_str(replace);
                                    pos = abs + lower_find.len();
                                } else {
                                    break;
                                }
                            }
                            if pos < target.len() && target.is_char_boundary(pos) {
                                out.push_str(&target[pos..]);
                            }
                            out
                        }
                    } else {
                        target.replace(find.as_str(), replace.as_str())
                    }
                }
                RenameMode::Template {
                    pattern,
                    start,
                    step,
                } => apply_template(pattern, idx, *start, *step, item),
                RenameMode::Case(mode) => match mode {
                    CaseMode::Lower => target.to_lowercase(),
                    CaseMode::Upper => target.to_uppercase(),
                    CaseMode::Title => to_title_case(target),
                },
                RenameMode::PrefixSuffix { prefix, suffix } => {
                    format!("{prefix}{target}{suffix}")
                }
            };

            let new_name = if spec.include_ext {
                transformed
            } else {
                format!("{transformed}{ext_dot}")
            };

            let issue = if let Some(err) = regex_err {
                Some(RenameIssue::BadRegex(err))
            } else {
                validate_windows_filename(&new_name)
            };

            RenamePreviewItem {
                changed: new_name != item.name,
                old_name: item.name.clone(),
                new_name,
                issue,
            }
        })
        .collect();

    let existing_lower: HashSet<String> = spec
        .existing_siblings
        .iter()
        .map(|s| s.to_lowercase())
        .collect();

    let mut counts: HashMap<String, usize> = HashMap::new();
    for r in &results {
        *counts.entry(r.new_name.to_lowercase()).or_insert(0) += 1;
    }

    for r in &mut results {
        if r.issue.is_some() {
            continue;
        }
        let key = r.new_name.to_lowercase();
        if counts.get(&key).copied().unwrap_or(0) > 1 {
            r.issue = Some(RenameIssue::DuplicateInBatch);
        } else if existing_lower.contains(&key) {
            r.issue = Some(RenameIssue::CollidesWithExisting);
        }
    }

    results
}

/// Plans a collision-safe rename sequence (using temporary names if A->B & B->A cycles exist).
pub fn plan_rename_steps(items: &[RenamePreviewItem]) -> Result<Vec<RenameStep>, String> {
    if let Some(bad) = items.iter().find_map(|i| i.issue.as_ref()) {
        return Err(bad.message_zh());
    }

    let changed: Vec<&RenamePreviewItem> = items.iter().filter(|i| i.changed).collect();
    if changed.is_empty() {
        return Ok(Vec::new());
    }

    let mut occupied: HashSet<String> = items.iter().map(|i| i.old_name.to_lowercase()).collect();
    let mut steps = Vec::with_capacity(changed.len() * 2);
    let mut deferred_temps: Vec<(String, String)> = Vec::new();
    let mut temp_seq = 0usize;

    // Two-pass approach: if target is currently occupied by another item in the batch, stage through a unique temp name first.
    let target_set: HashSet<String> = changed.iter().map(|i| i.new_name.to_lowercase()).collect();
    for item in &changed {
        let old_low = item.old_name.to_lowercase();
        let new_low = item.new_name.to_lowercase();
        if old_low == new_low {
            // Case-only rename on case-insensitive NTFS works directly with MoveFileExW.
            steps.push(RenameStep {
                from: item.old_name.clone(),
                to: item.new_name.clone(),
            });
            continue;
        }
        if occupied.contains(&new_low) || target_set.contains(&old_low) {
            let tmp = loop {
                temp_seq += 1;
                let candidate = format!(".__lumen_rename_tmp_{temp_seq}__");
                if !occupied.contains(&candidate) && !target_set.contains(&candidate) {
                    break candidate;
                }
            };
            occupied.remove(&old_low);
            occupied.insert(tmp.clone());
            steps.push(RenameStep {
                from: item.old_name.clone(),
                to: tmp.clone(),
            });
            deferred_temps.push((tmp, item.new_name.clone()));
        } else {
            occupied.remove(&old_low);
            occupied.insert(new_low);
            steps.push(RenameStep {
                from: item.old_name.clone(),
                to: item.new_name.clone(),
            });
        }
    }

    for (tmp, final_name) in deferred_temps {
        steps.push(RenameStep {
            from: tmp,
            to: final_name,
        });
    }

    Ok(steps)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn batch_rename_detects_duplicates_and_plans_swap() {
        let inputs = vec![
            RenameInput {
                name: "a.txt".into(),
                is_dir: false,
                modified_ms: 0,
                created_ms: 0,
            },
            RenameInput {
                name: "b.txt".into(),
                is_dir: false,
                modified_ms: 0,
                created_ms: 0,
            },
        ];

        // Swap simulation via regex/case or manual preview items:
        let preview = vec![
            RenamePreviewItem {
                old_name: "a.txt".into(),
                new_name: "b.txt".into(),
                changed: true,
                issue: None,
            },
            RenamePreviewItem {
                old_name: "b.txt".into(),
                new_name: "a.txt".into(),
                changed: true,
                issue: None,
            },
        ];
        let steps = plan_rename_steps(&preview).unwrap();
        assert!(steps.len() >= 3);

        let dup_spec = RenameSpec {
            mode: RenameMode::Template {
                pattern: "same".into(),
                start: 1,
                step: 1,
            },
            include_ext: false,
            existing_siblings: vec![],
        };
        let dup_preview = preview_rename(&inputs, &dup_spec);
        assert!(dup_preview.iter().all(|p| p.issue == Some(RenameIssue::DuplicateInBatch)));
    }
}
