use std::sync::LazyLock;

use nucleo::pattern::{CaseMatching, Normalization, Pattern};
use nucleo::{Config, Matcher, Utf32Str};

const HAN_START: u32 = 0x4E00;
const HAN_END: u32 = 0x9FFF;

const PINYIN_RAW: &str = include_str!("../data/pinyin.txt");
const POLY_RAW: &str = include_str!("../data/pinyin_poly.txt");

const POLY_FLAG: u16 = 0x8000;

struct PinyinTable {
    syllables: Vec<&'static str>,
    primary: Vec<u16>,
    poly: Vec<(char, Vec<&'static str>)>,
}

static TABLE: LazyLock<PinyinTable> = LazyLock::new(PinyinTable::load);

fn han_slot(c: char) -> Option<usize> {
    let cp = c as u32;
    (HAN_START..=HAN_END).contains(&cp).then(|| (cp - HAN_START) as usize)
}

impl PinyinTable {
    fn load() -> Self {
        let mut primary = vec![0u16; (HAN_END - HAN_START + 1) as usize];
        let mut syllables = Vec::with_capacity(450);

        for line in PINYIN_RAW.lines() {
            let line = line.trim();
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            let Some((syllable, chars)) = line.split_once(' ') else {
                continue;
            };
            syllables.push(syllable);
            let Ok(idx) = u16::try_from(syllables.len()) else {
                break;
            };
            for ch in chars.chars() {
                if let Some(cell) = han_slot(ch).and_then(|s| primary.get_mut(s)) {
                    *cell = idx;
                }
            }
        }

        let mut poly = Vec::new();
        for line in POLY_RAW.lines() {
            let line = line.trim();
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            let mut parts = line.split_whitespace();
            let Some(ch) = parts.next().and_then(|s| s.chars().next()) else {
                continue;
            };
            let list: Vec<&'static str> = parts.collect();
            if list.is_empty() {
                continue;
            }
            if let Some(cell) = han_slot(ch).and_then(|s| primary.get_mut(s)) {
                *cell |= POLY_FLAG;
                poly.push((ch, list));
            }
        }
        poly.sort_by_key(|(c, _)| *c);

        Self {
            syllables,
            primary,
            poly,
        }
    }

    fn readings(&self, ch: char) -> &[&'static str] {
        let Some(&code) = han_slot(ch).and_then(|s| self.primary.get(s)) else {
            return &[];
        };
        if code & POLY_FLAG != 0 {
            if let Ok(pos) = self.poly.binary_search_by_key(&ch, |(c, _)| *c) {
                return &self.poly[pos].1;
            }
        }
        match code & !POLY_FLAG {
            0 => &[],
            n => self
                .syllables
                .get(usize::from(n - 1))
                .map_or(&[][..], std::slice::from_ref),
        }
    }
}

pub fn has_han(s: &str) -> bool {
    s.chars().any(|c| han_slot(c).is_some())
}

/// Builds primary full-pinyin and initials spellings for `name`, plus up to 3 polyphone variants.
pub fn spellings_for(name: &str) -> Vec<String> {
    if !has_han(name) {
        return Vec::new();
    }
    let table = &*TABLE;

    // Track up to 4 full-pinyin variants and corresponding initials.
    let mut fulls: Vec<String> = vec![String::new()];
    let mut initials: Vec<String> = vec![String::new()];

    for ch in name.chars() {
        let readings = table.readings(ch);
        if readings.is_empty() {
            for s in &mut fulls {
                s.push(ch);
            }
            for s in &mut initials {
                s.push(ch);
            }
        } else if readings.len() == 1 || fulls.len() >= 4 {
            let r = readings[0];
            let ini = r.chars().next().unwrap_or_default();
            for s in &mut fulls {
                s.push_str(r);
            }
            for s in &mut initials {
                s.push(ini);
            }
        } else {
            let mut next_fulls = Vec::with_capacity(4);
            let mut next_initials = Vec::with_capacity(4);
            for (f, i) in fulls.iter().zip(initials.iter()) {
                for &r in readings.iter().take(2) {
                    if next_fulls.len() >= 4 {
                        break;
                    }
                    let mut nf = f.clone();
                    nf.push_str(r);
                    next_fulls.push(nf);

                    let mut ni = i.clone();
                    if let Some(c0) = r.chars().next() {
                        ni.push(c0);
                    }
                    next_initials.push(ni);
                }
            }
            fulls = next_fulls;
            initials = next_initials;
        }
    }

    let mut out = Vec::with_capacity(fulls.len() + initials.len());
    out.extend(fulls);
    for i in initials {
        if !out.contains(&i) {
            out.push(i);
        }
    }
    out
}

/// Reusable query matcher that avoids per-item `Matcher` / `Pattern` / `String` allocations.
pub struct NameMatcher {
    query: String,
    q_lower: String,
    q_ascii: bool,
    matcher: Matcher,
    pattern: Pattern,
    buf: Vec<char>,
}

impl NameMatcher {
    pub fn new(query: &str) -> Self {
        let trimmed = query.trim();
        Self {
            query: trimmed.to_owned(),
            q_lower: trimmed.to_lowercase(),
            q_ascii: trimmed.is_ascii(),
            matcher: Matcher::new(Config::DEFAULT.match_paths()),
            pattern: Pattern::parse(trimmed, CaseMatching::Ignore, Normalization::Smart),
            buf: Vec::with_capacity(64),
        }
    }

    pub fn is_empty(&self) -> bool {
        self.query.is_empty()
    }

    pub fn score(&mut self, name: &str) -> Option<u32> {
        if self.query.is_empty() {
            return Some(1);
        }
        if let Some(s) = direct_match_score(name, &self.q_lower, self.q_ascii) {
            return Some(s);
        }
        self.buf.clear();
        if let Some(score) = self
            .pattern
            .score(Utf32Str::new(name, &mut self.buf), &mut self.matcher)
        {
            return Some(3_000 + score.min(2_900));
        }
        if self.q_ascii && has_han(name) {
            let spellings = spellings_for(name);
            return self.score_cached_spellings(&spellings, true);
        }
        None
    }

    pub fn score_with_cached_spellings(
        &mut self,
        name: &str,
        spellings: &[String],
    ) -> Option<u32> {
        if self.query.is_empty() {
            return Some(1);
        }
        if let Some(s) = direct_match_score(name, &self.q_lower, self.q_ascii) {
            return Some(s);
        }
        if self.q_ascii && !spellings.is_empty() {
            if let Some(s) = self.score_cached_spellings(spellings, false) {
                return Some(s);
            }
        }
        if self.query.len() >= 2 {
            self.buf.clear();
            if let Some(score) = self
                .pattern
                .score(Utf32Str::new(name, &mut self.buf), &mut self.matcher)
            {
                return Some(3_000 + score.min(2_900));
            }
        }
        None
    }

    fn score_cached_spellings(&mut self, spellings: &[String], allow_fuzzy: bool) -> Option<u32> {
        for (idx, sp) in spellings.iter().enumerate() {
            let penalty = (idx as u32) * 80;
            if let Some(kind) = ascii_match_rank(sp, &self.q_lower) {
                let base = match kind {
                    2 => 2_800u32,
                    1 => 2_400u32,
                    _ => 2_000u32,
                };
                return Some(base.saturating_sub(penalty));
            }
            if allow_fuzzy {
                self.buf.clear();
                if let Some(score) = self
                    .pattern
                    .score(Utf32Str::new(sp, &mut self.buf), &mut self.matcher)
                {
                    return Some(1_000 + score.min(900).saturating_sub(penalty));
                }
            }
        }
        None
    }
}

#[inline]
fn ascii_match_rank(hay: &str, q_lower: &str) -> Option<u8> {
    let hb = hay.as_bytes();
    let qb = q_lower.as_bytes();
    if qb.is_empty() || hb.len() < qb.len() {
        return None;
    }
    if hb.len() == qb.len() && hb.eq_ignore_ascii_case(qb) {
        return Some(2);
    }
    if hb[..qb.len()].eq_ignore_ascii_case(qb) {
        return Some(1);
    }
    if hb.windows(qb.len()).any(|w| w.eq_ignore_ascii_case(qb)) {
        return Some(0);
    }
    None
}

#[inline]
fn direct_match_score(name: &str, q_lower: &str, q_ascii: bool) -> Option<u32> {
    if q_ascii && name.is_ascii() {
        return ascii_match_rank(name, q_lower).map(|r| match r {
            2 => 10_000,
            1 => 8_000,
            _ => 6_000,
        });
    }
    let n_lower = name.to_lowercase();
    if n_lower == q_lower {
        Some(10_000)
    } else if n_lower.starts_with(q_lower) {
        Some(8_000)
    } else if n_lower.contains(q_lower) {
        Some(6_000)
    } else {
        None
    }
}

/// Scores a filename against `query` using exact substring, `nucleo` fuzzy match, and Chinese Pinyin / initials.
/// Higher score = better match. `None` = no match.
pub fn score_name(name: &str, query: &str) -> Option<u32> {
    let mut m = NameMatcher::new(query);
    m.score(name)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn matches_full_pinyin_and_initials() {
        assert!(score_name("2026年度工作报告.docx", "baogao").is_some());
        assert!(score_name("2026年度工作报告.docx", "bg").is_some());
        assert!(score_name("品牌设计方案.psd", "sj").is_some());
        assert!(score_name("品牌设计方案.psd", "ppsj").is_some());
        assert!(score_name("银行流水.xlsx", "yinhang").is_some());
        assert!(score_name("银行流水.xlsx", "yh").is_some());
        assert!(score_name("report.pdf", "xyz").is_none());
    }

    #[test]
    fn direct_match_ranks_above_pinyin() {
        let direct = score_name("bg_cover.png", "bg").unwrap();
        let pinyin = score_name("报告封面.png", "bg").unwrap();
        assert!(direct > pinyin);
    }
}
