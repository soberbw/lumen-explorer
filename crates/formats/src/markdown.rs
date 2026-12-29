use std::collections::HashSet;

use pulldown_cmark::{CodeBlockKind, Event, HeadingLevel, Options, Parser, Tag, TagEnd};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MdSpan {
    pub text: String,
    pub bold: bool,
    pub italic: bool,
    pub code: bool,
    pub strike: bool,
    pub is_link: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MdBlock {
    Heading {
        level: u8,
        spans: Vec<MdSpan>,
    },
    Paragraph(Vec<MdSpan>),
    ListItem {
        ordered: bool,
        index: u64,
        depth: usize,
        checked: Option<bool>,
        spans: Vec<MdSpan>,
    },
    BlockQuote(Vec<MdSpan>),
    CodeBlock {
        lang: String,
        code: String,
    },
    Table {
        headers: Vec<String>,
        rows: Vec<Vec<String>>,
    },
    Image {
        alt: String,
        url: String,
    },
    Rule,
}

#[derive(Debug, Clone, Default)]
pub struct MdDocument {
    pub blocks: Vec<MdBlock>,
    pub image_urls: Vec<String>,
}

fn push_span(spans: &mut Vec<MdSpan>, span: MdSpan) {
    if span.text.is_empty() {
        return;
    }
    if let Some(last) = spans.last_mut() {
        if last.bold == span.bold
            && last.italic == span.italic
            && last.code == span.code
            && last.strike == span.strike
            && last.is_link == span.is_link
        {
            last.text.push_str(&span.text);
            return;
        }
    }
    spans.push(span);
}

fn decode_percent_bytes(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut out: Vec<u8> = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            if let (Some(h), Some(l)) = (
                (bytes[i + 1] as char).to_digit(16),
                (bytes[i + 2] as char).to_digit(16),
            ) {
                out.push(((h << 4) | l) as u8);
                i += 3;
                continue;
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8(out).unwrap_or_else(|_| input.to_owned())
}

/// Normalizes markdown image references (strips Obsidian width aliases `|300`, quotes,
/// optional query/fragment on local files, and decodes percent-encoded UTF-8 filenames).
pub fn normalize_image_target(raw: &str) -> String {
    let trimmed = raw.trim().trim_matches('<').trim_matches('>');
    if trimmed.starts_with("data:")
        || trimmed.starts_with("http://")
        || trimmed.starts_with("https://")
    {
        return trimmed.to_owned();
    }
    let no_frag = trimmed.split('#').next().unwrap_or(trimmed);
    let no_query = no_frag.split('?').next().unwrap_or(no_frag);
    decode_percent_bytes(no_query.trim())
}

fn is_image_ext(path: &str) -> bool {
    let ext = path.rsplit('.').next().unwrap_or("").to_ascii_lowercase();
    matches!(
        ext.as_str(),
        "png" | "jpg" | "jpeg" | "webp" | "gif" | "bmp" | "ico" | "svg" | "svgz" | "tif" | "tiff" | "avif"
    )
}

/// Decodes `data:image/...;base64,...` URIs without needing an extra base64 dependency.
pub fn decode_data_image_uri(uri: &str) -> Option<(String, Vec<u8>)> {
    let rest = uri.strip_prefix("data:")?;
    let (meta, payload) = rest.split_once(',')?;
    if !meta.to_ascii_lowercase().contains(";base64") {
        return None;
    }
    let mime = meta.split(';').next().unwrap_or("").trim().to_ascii_lowercase();
    let ext = match mime.as_str() {
        "image/png" => "png",
        "image/jpeg" | "image/jpg" => "jpg",
        "image/webp" => "webp",
        "image/gif" => "gif",
        "image/bmp" => "bmp",
        "image/svg+xml" => "svg",
        "image/x-icon" | "image/vnd.microsoft.icon" => "ico",
        _ => return None,
    };

    fn val(b: u8) -> Option<u32> {
        match b {
            b'A'..=b'Z' => Some((b - b'A') as u32),
            b'a'..=b'z' => Some((b - b'a' + 26) as u32),
            b'0'..=b'9' => Some((b - b'0' + 52) as u32),
            b'+' | b'-' => Some(62),
            b'/' | b'_' => Some(63),
            _ => None,
        }
    }

    let mut out = Vec::with_capacity((payload.len() * 3) / 4);
    let mut acc = 0u32;
    let mut bits = 0u8;
    for &b in payload.as_bytes() {
        if b == b'=' {
            break;
        }
        if b.is_ascii_whitespace() {
            continue;
        }
        let v = val(b)?;
        acc = (acc << 6) | v;
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push(((acc >> bits) & 0xFF) as u8);
        }
    }
    Some((ext.to_owned(), out))
}

fn extract_html_img_srcs(html: &str) -> Vec<(String, String)> {
    let mut out = Vec::new();
    let lower = html.to_ascii_lowercase();
    let mut pos = 0usize;
    while let Some(rel) = lower[pos..].find("<img") {
        let tag_start = pos + rel;
        let Some(rel_gt) = lower[tag_start..].find('>') else {
            break;
        };
        let tag = &html[tag_start..tag_start + rel_gt + 1];
        let tag_low = &lower[tag_start..tag_start + rel_gt + 1];
        if let Some(src) = extract_attr(tag, tag_low, "src") {
            let alt = extract_attr(tag, tag_low, "alt").unwrap_or_default();
            out.push((alt, src));
        }
        pos = tag_start + rel_gt + 1;
    }
    out
}

fn extract_attr(orig: &str, low: &str, name: &str) -> Option<String> {
    for pat in [format!("{name}=\""), format!("{name}='")] {
        if let Some(p) = low.find(&pat) {
            let quote = pat.chars().last()?;
            let vs = p + pat.len();
            if let Some(ve) = orig[vs..].find(quote) {
                return Some(orig[vs..vs + ve].trim().to_owned());
            }
        }
    }
    None
}

/// Replaces Obsidian-style wiki image embeds `![[path/img.png]]` or `![[img.png|300]]`
/// outside fenced code blocks cleanly so `pulldown_cmark` parses them as images.
fn preprocess_obsidian_images(input: &str) -> String {
    if !input.contains("![[") {
        return input.to_owned();
    }
    let mut out = String::with_capacity(input.len() + 32);
    let mut in_fence = false;
    for line in input.split_inclusive('\n') {
        let trimmed = line.trim_start();
        if trimmed.starts_with("```") || trimmed.starts_with("~~~") {
            in_fence = !in_fence;
            out.push_str(line);
            continue;
        }
        if in_fence || !line.contains("![[") {
            out.push_str(line);
            continue;
        }
        let mut rest = line;
        while let Some(s) = rest.find("![[") {
            out.push_str(&rest[..s]);
            let after = &rest[s + 3..];
            if let Some(e) = after.find("]]") {
                let inner = &after[..e];
                let target = inner.split('|').next().unwrap_or("").trim();
                let alt = target.rsplit(['/', '\\']).next().unwrap_or(target);
                if !target.is_empty() && is_image_ext(target) {
                    out.push_str(&format!("![{alt}](<{target}>)"));
                } else {
                    out.push_str(&rest[s..s + 3 + e + 2]);
                }
                rest = &after[e + 2..];
            } else {
                out.push_str("![[");
                rest = after;
            }
        }
        out.push_str(rest);
    }
    out
}

pub fn parse_markdown(raw: &str, max_blocks: usize) -> MdDocument {
    let preprocessed = preprocess_obsidian_images(raw);
    let opts = Options::ENABLE_TABLES
        | Options::ENABLE_TASKLISTS
        | Options::ENABLE_STRIKETHROUGH
        | Options::ENABLE_HEADING_ATTRIBUTES;

    let parser = Parser::new_ext(&preprocessed, opts);

    #[derive(Clone, Copy)]
    enum ActiveBlock {
        None,
        Heading(u8),
        Paragraph,
        ListItem {
            ordered: bool,
            index: u64,
            depth: usize,
            checked: Option<bool>,
        },
        BlockQuote,
        CodeBlock,
    }

    struct ListLevel {
        ordered: bool,
        next_index: u64,
    }

    let mut blocks: Vec<MdBlock> = Vec::new();
    let mut image_urls: Vec<String> = Vec::new();
    let mut seen_urls: HashSet<String> = HashSet::new();
    let mut register_img = |url: String| {
        if !url.is_empty() && seen_urls.insert(url.clone()) {
            image_urls.push(url);
        }
    };

    let mut active = ActiveBlock::None;
    let mut spans: Vec<MdSpan> = Vec::new();
    let mut code_lang = String::new();
    let mut code_buf = String::new();

    let mut bold = false;
    let mut italic = false;
    let mut strike = false;
    let mut link_depth = 0usize;
    let mut quote_depth = 0usize;
    let mut list_stack: Vec<ListLevel> = Vec::new();
    let mut item_pending_check: Option<bool> = None;

    let mut in_image = false;
    let mut img_url = String::new();
    let mut img_alt = String::new();

    let mut in_table = false;
    let mut in_table_head = false;
    let mut table_headers: Vec<String> = Vec::new();
    let mut table_rows: Vec<Vec<String>> = Vec::new();
    let mut cur_row: Vec<String> = Vec::new();
    let mut cur_cell = String::new();
    let mut in_cell = false;

    let flush_active = |active: &mut ActiveBlock, spans: &mut Vec<MdSpan>, blocks: &mut Vec<MdBlock>| {
        let taken = std::mem::take(spans);
        let blk = match *active {
            ActiveBlock::Heading(level) if !taken.is_empty() => Some(MdBlock::Heading { level, spans: taken }),
            ActiveBlock::Paragraph if !taken.is_empty() => Some(MdBlock::Paragraph(taken)),
            ActiveBlock::ListItem {
                ordered,
                index,
                depth,
                checked,
            } => Some(MdBlock::ListItem {
                ordered,
                index,
                depth,
                checked,
                spans: taken,
            }),
            ActiveBlock::BlockQuote if !taken.is_empty() => Some(MdBlock::BlockQuote(taken)),
            _ => None,
        };
        if let Some(b) = blk {
            if blocks.len() < max_blocks {
                blocks.push(b);
            }
        }
        *active = ActiveBlock::None;
    };

    for event in parser {
        if blocks.len() >= max_blocks {
            break;
        }
        match event {
            Event::Start(tag) => match tag {
                Tag::Heading { level, .. } => {
                    flush_active(&mut active, &mut spans, &mut blocks);
                    let lvl = match level {
                        HeadingLevel::H1 => 1,
                        HeadingLevel::H2 => 2,
                        HeadingLevel::H3 => 3,
                        HeadingLevel::H4 => 4,
                        HeadingLevel::H5 => 5,
                        HeadingLevel::H6 => 6,
                    };
                    active = ActiveBlock::Heading(lvl);
                }
                Tag::Paragraph => {
                    if !matches!(active, ActiveBlock::ListItem { .. }) {
                        flush_active(&mut active, &mut spans, &mut blocks);
                        active = if quote_depth > 0 {
                            ActiveBlock::BlockQuote
                        } else {
                            ActiveBlock::Paragraph
                        };
                    }
                }
                Tag::BlockQuote(_) => {
                    flush_active(&mut active, &mut spans, &mut blocks);
                    quote_depth += 1;
                }
                Tag::CodeBlock(kind) => {
                    flush_active(&mut active, &mut spans, &mut blocks);
                    code_lang = match kind {
                        CodeBlockKind::Indented => String::new(),
                        CodeBlockKind::Fenced(info) => {
                            info.split_whitespace().next().unwrap_or("").to_owned()
                        }
                    };
                    code_buf.clear();
                    active = ActiveBlock::CodeBlock;
                }
                Tag::List(start_num) => {
                    flush_active(&mut active, &mut spans, &mut blocks);
                    list_stack.push(match start_num {
                        Some(n) => ListLevel {
                            ordered: true,
                            next_index: n,
                        },
                        None => ListLevel {
                            ordered: false,
                            next_index: 1,
                        },
                    });
                }
                Tag::Item => {
                    flush_active(&mut active, &mut spans, &mut blocks);
                    item_pending_check = None;
                    let depth = list_stack.len().saturating_sub(1);
                    let (ordered, index) = if let Some(lvl) = list_stack.last_mut() {
                        let idx = lvl.next_index;
                        lvl.next_index += 1;
                        (lvl.ordered, idx)
                    } else {
                        (false, 1)
                    };
                    active = ActiveBlock::ListItem {
                        ordered,
                        index,
                        depth,
                        checked: None,
                    };
                }
                Tag::Strong => bold = true,
                Tag::Emphasis => italic = true,
                Tag::Strikethrough => strike = true,
                Tag::Link { .. } => link_depth += 1,
                Tag::Image { dest_url, .. } => {
                    in_image = true;
                    img_url = normalize_image_target(&dest_url);
                    img_alt.clear();
                }
                Tag::Table(_) => {
                    flush_active(&mut active, &mut spans, &mut blocks);
                    in_table = true;
                    table_headers.clear();
                    table_rows.clear();
                }
                Tag::TableHead => {
                    in_table_head = true;
                    cur_row.clear();
                }
                Tag::TableRow => {
                    cur_row.clear();
                }
                Tag::TableCell => {
                    in_cell = true;
                    cur_cell.clear();
                }
                _ => {}
            },
            Event::End(tag_end) => match tag_end {
                TagEnd::Heading(_) | TagEnd::Paragraph => {
                    if !matches!(active, ActiveBlock::ListItem { .. }) {
                        flush_active(&mut active, &mut spans, &mut blocks);
                    } else if matches!(tag_end, TagEnd::Paragraph) && !spans.is_empty() {
                        push_span(
                            &mut spans,
                            MdSpan {
                                text: " ".into(),
                                bold: false,
                                italic: false,
                                code: false,
                                strike: false,
                                is_link: false,
                            },
                        );
                    }
                }
                TagEnd::BlockQuote(_) => {
                    flush_active(&mut active, &mut spans, &mut blocks);
                    quote_depth = quote_depth.saturating_sub(1);
                }
                TagEnd::CodeBlock => {
                    if matches!(active, ActiveBlock::CodeBlock) && blocks.len() < max_blocks {
                        let code = code_buf.trim_end_matches(['\r', '\n']).to_owned();
                        blocks.push(MdBlock::CodeBlock {
                            lang: std::mem::take(&mut code_lang),
                            code,
                        });
                        code_buf.clear();
                        active = ActiveBlock::None;
                    }
                }
                TagEnd::Item => {
                    if let ActiveBlock::ListItem { ref mut checked, .. } = active {
                        if item_pending_check.is_some() {
                            *checked = item_pending_check.take();
                        }
                    }
                    flush_active(&mut active, &mut spans, &mut blocks);
                }
                TagEnd::List(_) => {
                    flush_active(&mut active, &mut spans, &mut blocks);
                    list_stack.pop();
                }
                TagEnd::Strong => bold = false,
                TagEnd::Emphasis => italic = false,
                TagEnd::Strikethrough => strike = false,
                TagEnd::Link => link_depth = link_depth.saturating_sub(1),
                TagEnd::Image => {
                    in_image = false;
                    let url = std::mem::take(&mut img_url);
                    let alt = std::mem::take(&mut img_alt);
                    if !url.is_empty() {
                        register_img(url.clone());
                        // Flush surrounding paragraph cleanly so image renders as its own block
                        flush_active(&mut active, &mut spans, &mut blocks);
                        if blocks.len() < max_blocks {
                            blocks.push(MdBlock::Image { alt, url });
                        }
                    }
                }
                TagEnd::TableCell => {
                    in_cell = false;
                    cur_row.push(std::mem::take(&mut cur_cell).trim().to_owned());
                }
                TagEnd::TableHead => {
                    in_table_head = false;
                    table_headers = std::mem::take(&mut cur_row);
                }
                TagEnd::TableRow => {
                    if !in_table_head {
                        table_rows.push(std::mem::take(&mut cur_row));
                    }
                }
                TagEnd::Table => {
                    in_table = false;
                    if blocks.len() < max_blocks {
                        blocks.push(MdBlock::Table {
                            headers: std::mem::take(&mut table_headers),
                            rows: std::mem::take(&mut table_rows),
                        });
                    }
                }
                _ => {}
            },
            Event::Text(t) => {
                if in_image {
                    img_alt.push_str(&t);
                } else if in_table && in_cell {
                    cur_cell.push_str(&t);
                } else if matches!(active, ActiveBlock::CodeBlock) {
                    code_buf.push_str(&t);
                } else {
                    if matches!(active, ActiveBlock::None) {
                        active = if quote_depth > 0 {
                            ActiveBlock::BlockQuote
                        } else {
                            ActiveBlock::Paragraph
                        };
                    }
                    push_span(
                        &mut spans,
                        MdSpan {
                            text: t.into_string(),
                            bold,
                            italic,
                            code: false,
                            strike,
                            is_link: link_depth > 0,
                        },
                    );
                }
            }
            Event::Code(c) => {
                if in_image {
                    img_alt.push_str(&c);
                } else if in_table && in_cell {
                    cur_cell.push_str(&c);
                } else {
                    if matches!(active, ActiveBlock::None) {
                        active = ActiveBlock::Paragraph;
                    }
                    push_span(
                        &mut spans,
                        MdSpan {
                            text: c.into_string(),
                            bold,
                            italic,
                            code: true,
                            strike,
                            is_link: link_depth > 0,
                        },
                    );
                }
            }
            Event::SoftBreak => {
                if !in_image && !in_table && !matches!(active, ActiveBlock::CodeBlock) {
                    push_span(
                        &mut spans,
                        MdSpan {
                            text: " ".into(),
                            bold: false,
                            italic: false,
                            code: false,
                            strike: false,
                            is_link: false,
                        },
                    );
                }
            }
            Event::HardBreak => {
                if !in_image && !in_table && !matches!(active, ActiveBlock::CodeBlock) {
                    push_span(
                        &mut spans,
                        MdSpan {
                            text: "\n".into(),
                            bold: false,
                            italic: false,
                            code: false,
                            strike: false,
                            is_link: false,
                        },
                    );
                }
            }
            Event::Rule => {
                flush_active(&mut active, &mut spans, &mut blocks);
                if blocks.len() < max_blocks {
                    blocks.push(MdBlock::Rule);
                }
            }
            Event::TaskListMarker(done) => {
                item_pending_check = Some(done);
                if let ActiveBlock::ListItem { ref mut checked, .. } = active {
                    *checked = Some(done);
                }
            }
            Event::Html(html) | Event::InlineHtml(html) => {
                let imgs = extract_html_img_srcs(&html);
                if !imgs.is_empty() {
                    flush_active(&mut active, &mut spans, &mut blocks);
                    for (alt, src) in imgs {
                        let norm = normalize_image_target(&src);
                        if !norm.is_empty() {
                            register_img(norm.clone());
                            if blocks.len() < max_blocks {
                                blocks.push(MdBlock::Image { alt, url: norm });
                            }
                        }
                    }
                }
            }
            _ => {}
        }
    }

    flush_active(&mut active, &mut spans, &mut blocks);
    MdDocument { blocks, image_urls }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_headings_lists_tables_and_local_or_obsidian_images() {
        let md = r#"
# 产品说明

这是一个**加粗**的 `Markdown` 段落。

- [x] 已完成功能
- [ ] 待办事项

![示例图](assets/%E4%B8%AD%E6%96%87%201.png)

![[diagram.webp|480]]

<img src="./shot.jpg" alt="截图" />

| 项目 | 状态 |
| :--- | :--- |
| 预览 | 正常 |
"#;
        let doc = parse_markdown(md, 200);
        assert!(matches!(&doc.blocks[0], MdBlock::Heading { level: 1, .. }));
        assert_eq!(
            doc.image_urls,
            vec![
                "assets/中文 1.png".to_owned(),
                "diagram.webp".to_owned(),
                "./shot.jpg".to_owned(),
            ]
        );
        assert!(doc.blocks.iter().any(|b| matches!(
            b,
            MdBlock::ListItem {
                checked: Some(true),
                ..
            }
        )));
        assert!(doc.blocks.iter().any(|b| matches!(b, MdBlock::Table { rows, .. } if rows.len() == 1)));
    }
}
