use std::path::Path;
use std::sync::LazyLock;

use syntect::easy::HighlightLines;
use syntect::highlighting::{Style, Theme, ThemeSet};
use syntect::parsing::SyntaxSet;

static SYNTAX_SET: LazyLock<SyntaxSet> = LazyLock::new(SyntaxSet::load_defaults_newlines);
static THEME_SET: LazyLock<ThemeSet> = LazyLock::new(ThemeSet::load_defaults);

#[derive(Debug, Clone)]
pub struct HighlightSpan {
    pub text: String,
    pub rgb: u32,
}

#[derive(Debug, Clone)]
pub struct HighlightedLine {
    pub line_no: usize,
    pub spans: Vec<HighlightSpan>,
}

fn style_rgb(s: Style) -> u32 {
    ((s.foreground.r as u32) << 16) | ((s.foreground.g as u32) << 8) | (s.foreground.b as u32)
}

pub fn highlight_code(path: &Path, text: &str, dark: bool, max_lines: usize) -> Vec<HighlightedLine> {
    let ss = &*SYNTAX_SET;
    let theme_name = if dark { "base16-ocean.dark" } else { "InspiredGitHub" };
    let theme: &Theme = THEME_SET
        .themes
        .get(theme_name)
        .or_else(|| THEME_SET.themes.values().next())
        .expect("syntect has default themes");

    let ext = path.extension().and_then(|e| e.to_str()).unwrap_or("");
    let syntax = ss
        .find_syntax_by_extension(ext)
        .unwrap_or_else(|| ss.find_syntax_plain_text());

    let mut hl = HighlightLines::new(syntax, theme);
    let mut out = Vec::new();
    for (idx, line) in text.lines().take(max_lines).enumerate() {
        let line_with_nl = format!("{line}\n");
        let ranges = hl.highlight_line(&line_with_nl, ss).unwrap_or_default();
        let spans = ranges
            .into_iter()
            .filter_map(|(st, seg)| {
                let s = seg.trim_end_matches(['\r', '\n']);
                if s.is_empty() {
                    None
                } else {
                    Some(HighlightSpan {
                        text: s.to_owned(),
                        rgb: style_rgb(st),
                    })
                }
            })
            .collect();
        out.push(HighlightedLine {
            line_no: idx + 1,
            spans,
        });
    }
    out
}
