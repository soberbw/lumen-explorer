use std::collections::HashSet;

use crate::markdown::{MdBlock, MdDocument, MdSpan, normalize_image_target};

fn decode_html_entities(s: &str) -> String {
    if !s.contains('&') {
        return s.to_owned();
    }
    let mut out = String::with_capacity(s.len());
    let bytes = s.as_bytes();
    let mut i = 0usize;
    while i < bytes.len() {
        if bytes[i] == b'&' {
            if let Some(rel_semi) = s[i..].find(';') {
                if rel_semi > 1 && rel_semi <= 12 {
                    let ent = &s[i + 1..i + rel_semi];
                    let ch = match ent {
                        "amp" => Some('&'),
                        "lt" => Some('<'),
                        "gt" => Some('>'),
                        "quot" => Some('"'),
                        "apos" | "#39" => Some('\''),
                        "nbsp" => Some(' '),
                        "ensp" | "emsp" | "thinsp" => Some(' '),
                        "mdash" => Some('—'),
                        "ndash" => Some('–'),
                        "middot" | "bull" => Some('·'),
                        "hellip" => Some('…'),
                        "copy" => Some('©'),
                        "reg" => Some('®'),
                        "trade" => Some('™'),
                        _ if ent.starts_with("#x") || ent.starts_with("#X") => {
                            u32::from_str_radix(&ent[2..], 16)
                                .ok()
                                .and_then(char::from_u32)
                        }
                        _ if ent.starts_with('#') => ent[1..]
                            .parse::<u32>()
                            .ok()
                            .and_then(char::from_u32),
                        _ => None,
                    };
                    if let Some(c) = ch {
                        out.push(c);
                        i += rel_semi + 1;
                        continue;
                    }
                }
            }
        }
        let ch = s[i..].chars().next().unwrap();
        out.push(ch);
        i += ch.len_utf8();
    }
    out
}

fn find_ascii_ci(haystack: &str, needle: &str) -> Option<usize> {
    let hb = haystack.as_bytes();
    let nb = needle.as_bytes();
    if nb.is_empty() || hb.len() < nb.len() {
        return None;
    }
    hb.windows(nb.len())
        .position(|w| w.eq_ignore_ascii_case(nb))
}

fn extract_attr(tag_inner: &str, attr_name: &str) -> Option<String> {
    let bytes = tag_inner.as_bytes();
    let ab = attr_name.as_bytes();
    let mut i = 0usize;
    while i + ab.len() < bytes.len() {
        let prev_ok = i == 0 || bytes[i - 1].is_ascii_whitespace();
        if prev_ok && bytes[i..i + ab.len()].eq_ignore_ascii_case(ab) {
            let mut j = i + ab.len();
            while j < bytes.len() && bytes[j].is_ascii_whitespace() {
                j += 1;
            }
            if j < bytes.len() && bytes[j] == b'=' {
                j += 1;
                while j < bytes.len() && bytes[j].is_ascii_whitespace() {
                    j += 1;
                }
                if j >= bytes.len() {
                    return None;
                }
                if bytes[j] == b'"' || bytes[j] == b'\'' {
                    let q = bytes[j];
                    j += 1;
                    if let Some(end_rel) = tag_inner[j..].find(q as char) {
                        return Some(decode_html_entities(&tag_inner[j..j + end_rel]));
                    }
                } else {
                    let start = j;
                    while j < bytes.len() && !bytes[j].is_ascii_whitespace() && bytes[j] != b'>' {
                        j += 1;
                    }
                    return Some(decode_html_entities(&tag_inner[start..j]));
                }
            }
        }
        i += 1;
    }
    None
}

fn collapse_ws_append(spans: &mut Vec<MdSpan>, text: &str, bold: bool, italic: bool, code: bool, is_link: bool) {
    let decoded = decode_html_entities(text);
    let mut collapsed = String::with_capacity(decoded.len());
    let mut prev_ws = spans
        .last()
        .is_some_and(|s| s.text.ends_with([' ', '\n']));
    for ch in decoded.chars() {
        if ch.is_whitespace() {
            if !prev_ws {
                collapsed.push(' ');
                prev_ws = true;
            }
        } else {
            collapsed.push(ch);
            prev_ws = false;
        }
    }
    if collapsed.is_empty() {
        return;
    }
    if let Some(last) = spans.last_mut() {
        if last.bold == bold && last.italic == italic && last.code == code && last.is_link == is_link {
            last.text.push_str(&collapsed);
            return;
        }
    }
    spans.push(MdSpan {
        text: collapsed,
        bold,
        italic,
        code,
        strike: false,
        is_link,
    });
}

fn trim_spans(spans: &mut Vec<MdSpan>) {
    if let Some(first) = spans.first_mut() {
        let trimmed = first.text.trim_start().to_owned();
        first.text = trimmed;
    }
    while spans.first().is_some_and(|s| s.text.is_empty()) {
        spans.remove(0);
    }
    if let Some(last) = spans.last_mut() {
        let trimmed = last.text.trim_end().to_owned();
        last.text = trimmed;
    }
    while spans.last().is_some_and(|s| s.text.is_empty()) {
        spans.pop();
    }
}

fn spans_plain(spans: &[MdSpan]) -> String {
    let mut out = String::new();
    for s in spans {
        out.push_str(&s.text);
    }
    out
}

/// Converts an HTML document into clean, readable `MdDocument` blocks by stripping CSS/JS/SVG noise
/// and extracting headings, paragraphs, lists, blockquotes, preformatted code, and images.
pub fn html_to_markdown_doc(raw_html: &str, max_blocks: usize) -> MdDocument {
    let mut doc = MdDocument::default();
    let mut seen_images: HashSet<String> = HashSet::new();

    // Extract <title> before skipping <head>
    let mut page_title: Option<String> = None;
    if let Some(ts) = find_ascii_ci(raw_html, "<title") {
        if let Some(gt) = raw_html[ts..].find('>') {
            let body_s = ts + gt + 1;
            if let Some(te) = find_ascii_ci(&raw_html[body_s..], "</title>") {
                let raw_t = decode_html_entities(&raw_html[body_s..body_s + te]);
                let clean_t = raw_t.split_whitespace().collect::<Vec<_>>().join(" ");
                if !clean_t.is_empty() {
                    page_title = Some(clean_t);
                }
            }
        }
    }

    let mut cur_spans: Vec<MdSpan> = Vec::new();
    let mut heading_lvl: Option<u8> = None;
    let mut in_li = false;
    let mut li_index = 0u64;
    let mut ol_depth = 0usize;
    let mut quote_depth = 0usize;
    let mut bold = false;
    let mut italic = false;
    let mut code_inline = false;
    let mut in_link = false;
    let mut in_pre = false;
    let mut pre_buf = String::new();

    let flush_current = |doc: &mut MdDocument,
                         cur_spans: &mut Vec<MdSpan>,
                         heading_lvl: &mut Option<u8>,
                         in_li: &mut bool,
                         li_index: &mut u64,
                         ol_depth: usize,
                         quote_depth: usize| {
        trim_spans(cur_spans);
        if cur_spans.is_empty() || doc.blocks.len() >= max_blocks {
            cur_spans.clear();
            return;
        }
        let spans = std::mem::take(cur_spans);
        if let Some(lvl) = heading_lvl.take() {
            doc.blocks.push(MdBlock::Heading { level: lvl, spans });
        } else if *in_li {
            *li_index += 1;
            doc.blocks.push(MdBlock::ListItem {
                ordered: ol_depth > 0,
                index: *li_index,
                depth: 0,
                checked: None,
                spans,
            });
            *in_li = false;
        } else if quote_depth > 0 {
            doc.blocks.push(MdBlock::BlockQuote(spans));
        } else {
            doc.blocks.push(MdBlock::Paragraph(spans));
        }
    };

    let src = raw_html;
    let bytes = src.as_bytes();
    let mut pos = 0usize;

    while pos < bytes.len() && doc.blocks.len() < max_blocks {
        let Some(rel_lt) = src[pos..].find('<') else {
            let tail = &src[pos..];
            if in_pre {
                pre_buf.push_str(&decode_html_entities(tail));
            } else {
                collapse_ws_append(&mut cur_spans, tail, bold, italic, code_inline, in_link);
            }
            break;
        };

        if rel_lt > 0 {
            let text = &src[pos..pos + rel_lt];
            if in_pre {
                pre_buf.push_str(&decode_html_entities(text));
            } else {
                collapse_ws_append(&mut cur_spans, text, bold, italic, code_inline, in_link);
            }
        }

        let tag_pos = pos + rel_lt;
        if src[tag_pos..].starts_with("<!--") {
            if let Some(end_c) = src[tag_pos + 4..].find("-->") {
                pos = tag_pos + 4 + end_c + 3;
                continue;
            }
            break;
        }

        let Some(rel_gt) = src[tag_pos + 1..].find('>') else {
            break;
        };
        let tag_inner = src[tag_pos + 1..tag_pos + 1 + rel_gt].trim();
        pos = tag_pos + 1 + rel_gt + 1;

        if tag_inner.is_empty() || tag_inner.starts_with('!') || tag_inner.starts_with('?') {
            continue;
        }

        let is_close = tag_inner.starts_with('/');
        let name_raw = tag_inner
            .trim_start_matches('/')
            .split(|c: char| c.is_whitespace() || c == '/')
            .next()
            .unwrap_or("")
            .to_ascii_lowercase();

        // Skip non-document blocks completely
        if !is_close
            && matches!(
                name_raw.as_str(),
                "head" | "style" | "script" | "noscript" | "svg" | "template" | "select" | "datalist"
            )
            && !tag_inner.ends_with('/')
        {
            let close_needle = format!("</{name_raw}>");
            if let Some(end_rel) = find_ascii_ci(&src[pos..], &close_needle) {
                pos += end_rel + close_needle.len();
            } else {
                break;
            }
            continue;
        }

        match name_raw.as_str() {
            "h1" | "h2" | "h3" | "h4" | "h5" | "h6" => {
                flush_current(
                    &mut doc,
                    &mut cur_spans,
                    &mut heading_lvl,
                    &mut in_li,
                    &mut li_index,
                    ol_depth,
                    quote_depth,
                );
                if !is_close {
                    let lvl = name_raw.as_bytes()[1].saturating_sub(b'0').clamp(1, 6);
                    heading_lvl = Some(lvl);
                }
            }
            "p" | "div" | "section" | "article" | "header" | "footer" | "main" | "aside"
            | "summary" | "details" | "figcaption" | "tr" | "dt" | "dd" => {
                flush_current(
                    &mut doc,
                    &mut cur_spans,
                    &mut heading_lvl,
                    &mut in_li,
                    &mut li_index,
                    ol_depth,
                    quote_depth,
                );
            }
            "ul" => {
                flush_current(
                    &mut doc,
                    &mut cur_spans,
                    &mut heading_lvl,
                    &mut in_li,
                    &mut li_index,
                    ol_depth,
                    quote_depth,
                );
                if !is_close {
                    li_index = 0;
                }
            }
            "ol" => {
                flush_current(
                    &mut doc,
                    &mut cur_spans,
                    &mut heading_lvl,
                    &mut in_li,
                    &mut li_index,
                    ol_depth,
                    quote_depth,
                );
                if is_close {
                    ol_depth = ol_depth.saturating_sub(1);
                } else {
                    ol_depth += 1;
                    li_index = 0;
                }
            }
            "li" => {
                flush_current(
                    &mut doc,
                    &mut cur_spans,
                    &mut heading_lvl,
                    &mut in_li,
                    &mut li_index,
                    ol_depth,
                    quote_depth,
                );
                if !is_close {
                    in_li = true;
                }
            }
            "blockquote" => {
                flush_current(
                    &mut doc,
                    &mut cur_spans,
                    &mut heading_lvl,
                    &mut in_li,
                    &mut li_index,
                    ol_depth,
                    quote_depth,
                );
                if is_close {
                    quote_depth = quote_depth.saturating_sub(1);
                } else {
                    quote_depth += 1;
                }
            }
            "pre" => {
                flush_current(
                    &mut doc,
                    &mut cur_spans,
                    &mut heading_lvl,
                    &mut in_li,
                    &mut li_index,
                    ol_depth,
                    quote_depth,
                );
                if is_close {
                    if in_pre {
                        let code = pre_buf.trim_end().to_owned();
                        pre_buf.clear();
                        in_pre = false;
                        if !code.is_empty() && doc.blocks.len() < max_blocks {
                            doc.blocks.push(MdBlock::CodeBlock {
                                lang: String::new(),
                                code,
                            });
                        }
                    }
                } else {
                    in_pre = true;
                    pre_buf.clear();
                }
            }
            "hr" => {
                flush_current(
                    &mut doc,
                    &mut cur_spans,
                    &mut heading_lvl,
                    &mut in_li,
                    &mut li_index,
                    ol_depth,
                    quote_depth,
                );
                if doc.blocks.len() < max_blocks {
                    doc.blocks.push(MdBlock::Rule);
                }
            }
            "br" => {
                if in_pre {
                    pre_buf.push('\n');
                } else if !cur_spans.is_empty() {
                    cur_spans.push(MdSpan {
                        text: "\n".into(),
                        bold: false,
                        italic: false,
                        code: false,
                        strike: false,
                        is_link: false,
                    });
                }
            }
            "img" if !is_close => {
                flush_current(
                    &mut doc,
                    &mut cur_spans,
                    &mut heading_lvl,
                    &mut in_li,
                    &mut li_index,
                    ol_depth,
                    quote_depth,
                );
                if let Some(raw_src) = extract_attr(tag_inner, "src") {
                    let url = normalize_image_target(&raw_src);
                    let alt = extract_attr(tag_inner, "alt").unwrap_or_default();
                    if !url.is_empty() && doc.blocks.len() < max_blocks {
                        if seen_images.insert(url.clone()) {
                            doc.image_urls.push(url.clone());
                        }
                        doc.blocks.push(MdBlock::Image { alt, url });
                    }
                }
            }
            "strong" | "b" => bold = !is_close,
            "em" | "i" => italic = !is_close,
            "code" | "kbd" if !in_pre => code_inline = !is_close,
            "a" => in_link = !is_close,
            "td" | "th" if !is_close => {
                if !cur_spans.is_empty() {
                    collapse_ws_append(&mut cur_spans, " · ", false, false, false, false);
                }
            }
            _ => {}
        }
    }

    flush_current(
        &mut doc,
        &mut cur_spans,
        &mut heading_lvl,
        &mut in_li,
        &mut li_index,
        ol_depth,
        quote_depth,
    );

    if let Some(t) = page_title {
        let already_first = matches!(
            doc.blocks.first(),
            Some(MdBlock::Heading { spans, .. }) if spans_plain(spans).eq_ignore_ascii_case(&t)
        );
        if !already_first && doc.blocks.len() < max_blocks {
            doc.blocks.insert(
                0,
                MdBlock::Heading {
                    level: 1,
                    spans: vec![MdSpan {
                        text: t,
                        bold: false,
                        italic: false,
                        code: false,
                        strike: false,
                        is_link: false,
                    }],
                },
            );
        }
    }

    doc
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_html_stripping_css_and_script_and_extracting_text_and_images() {
        let sample = r#"<!DOCTYPE html>
<html lang="zh-CN"><head><meta charset="utf-8"><title>漫威观影手册</title>
<style>:root{--bg:#101114;color:#fff}</style></head>
<body><script>console.log("noise")</script>
<header><h1>漫威观影手册</h1><p>从《钢铁侠》出发 &middot; 收藏版</p></header>
<img src="assets/hero.jpg" alt="封面"/>
<ul><li>钢铁侠 (2008)</li><li>复仇者联盟 (2012)</li></ul>
</body></html>"#;

        let doc = html_to_markdown_doc(sample, 100);
        assert_eq!(doc.image_urls, vec!["assets/hero.jpg".to_owned()]);
        let flat = doc
            .blocks
            .iter()
            .map(|b| format!("{b:?}"))
            .collect::<Vec<_>>()
            .join("\n");
        assert!(flat.contains("漫威观影手册"));
        assert!(flat.contains("钢铁侠 (2008)"));
        assert!(!flat.contains("--bg:#101114"), "style CSS leaked into HTML doc");
        assert!(!flat.contains("console.log"), "script leaked into HTML doc");
    }
}
