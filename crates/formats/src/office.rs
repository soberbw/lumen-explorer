use std::fs::File;
use std::io::{Cursor, Read, Seek};
use std::path::Path;

use zip::ZipArchive;

#[derive(Debug, Clone)]
pub struct DocumentPreview {
    pub kind_label: String,
    pub text: String,
    pub thumbnail_jpeg: Option<Vec<u8>>,
}

#[derive(Debug, Clone)]
pub struct PptSlideData {
    pub number: u32,
    pub title: String,
    pub text: String,
    pub notes: String,
    pub image_paths: Vec<String>,
}

#[derive(Debug, Clone)]
pub struct PresentationPreview {
    pub slides: Vec<PptSlideData>,
}

fn decode_xml_entities(s: &str) -> String {
    if !s.contains('&') {
        return s.to_owned();
    }
    let mut out = String::with_capacity(s.len());
    let mut i = 0;
    let bytes = s.as_bytes();
    while i < bytes.len() {
        if bytes[i] == b'&' {
            if let Some(semi) = s[i..].find(';') {
                let ent = &s[i + 1..i + semi];
                let ch = match ent {
                    "amp" => Some('&'),
                    "lt" => Some('<'),
                    "gt" => Some('>'),
                    "quot" => Some('"'),
                    "apos" => Some('\''),
                    "nbsp" => Some(' '),
                    _ if ent.starts_with("#x") => u32::from_str_radix(&ent[2..], 16)
                        .ok()
                        .and_then(char::from_u32),
                    _ if ent.starts_with('#') => ent[1..].parse::<u32>().ok().and_then(char::from_u32),
                    _ => None,
                };
                if let Some(c) = ch {
                    out.push(c);
                    i += semi + 1;
                    continue;
                }
            }
        }
        let ch = s[i..].chars().next().unwrap();
        out.push(ch);
        i += ch.len_utf8();
    }
    out
}

fn read_zip_text<R: Read + Seek>(zip: &mut ZipArchive<R>, name: &str, max_bytes: usize) -> Option<String> {
    let entry = zip.by_name(name).ok()?;
    let mut buf = String::new();
    entry.take(max_bytes as u64).read_to_string(&mut buf).ok()?;
    Some(buf)
}

fn read_zip_bytes<R: Read + Seek>(zip: &mut ZipArchive<R>, name: &str, max_bytes: usize) -> Option<Vec<u8>> {
    let entry = zip.by_name(name).ok()?;
    let mut buf = Vec::new();
    entry.take(max_bytes as u64).read_to_end(&mut buf).ok()?;
    Some(buf)
}

fn extract_tag_text_paragraphs(xml: &str, para_tags: &[&str], tab_tags: &[&str]) -> String {
    let mut out = String::new();
    let mut pos = 0usize;
    let bytes = xml.as_bytes();
    while pos < bytes.len() {
        if let Some(rel_lt) = xml[pos..].find('<') {
            if rel_lt > 0 {
                let raw = &xml[pos..pos + rel_lt];
                if !raw.is_empty() {
                    out.push_str(&decode_xml_entities(raw));
                }
            }
            let tag_start = pos + rel_lt + 1;
            let Some(rel_gt) = xml[tag_start..].find('>') else {
                break;
            };
            let tag_inner = xml[tag_start..tag_start + rel_gt].trim();
            let tag_name = tag_inner
                .split_whitespace()
                .next()
                .unwrap_or("")
                .trim_end_matches('/');
            if para_tags.contains(&tag_name) && !out.ends_with('\n') && !out.is_empty() {
                out.push('\n');
            } else if tab_tags.contains(&tag_name) {
                out.push('\t');
            } else if matches!(tag_name, "w:br" | "a:br" | "br" | "text:line-break") {
                out.push('\n');
            }
            pos = tag_start + rel_gt + 1;
        } else {
            out.push_str(&decode_xml_entities(&xml[pos..]));
            break;
        }
        if out.len() > 96 * 1024 {
            break;
        }
    }
    out.lines()
        .map(str::trim_end)
        .filter(|l| !l.trim().is_empty())
        .collect::<Vec<_>>()
        .join("\n")
}

fn extract_docx<R: Read + Seek>(zip: &mut ZipArchive<R>) -> Option<DocumentPreview> {
    let thumb = read_zip_bytes(zip, "docProps/thumbnail.jpeg", 2 * 1024 * 1024);
    let xml = read_zip_text(zip, "word/document.xml", 4 * 1024 * 1024)?;
    let text = extract_tag_text_paragraphs(&xml, &["/w:p", "/w:tr"], &["w:tab", "/w:tc"]);
    Some(DocumentPreview {
        kind_label: "Word 文档 (.docx)".into(),
        text: if text.is_empty() {
            "（空白文档或仅包含图片/表格对象）".into()
        } else {
            text
        },
        thumbnail_jpeg: thumb,
    })
}

fn parse_shared_strings(xml: &str) -> Vec<String> {
    let mut strings = Vec::new();
    let mut rest = xml;
    while let Some(si_start) = rest.find("<si") {
        let Some(gt) = rest[si_start..].find('>') else { break };
        let body_start = si_start + gt + 1;
        let Some(si_end) = rest[body_start..].find("</si>") else { break };
        let inner = &rest[body_start..body_start + si_end];
        let txt = extract_tag_text_paragraphs(inner, &[], &[]);
        strings.push(txt.replace('\n', " "));
        rest = &rest[body_start + si_end + 5..];
    }
    strings
}

fn extract_xlsx<R: Read + Seek>(zip: &mut ZipArchive<R>) -> Option<DocumentPreview> {
    let thumb = read_zip_bytes(zip, "docProps/thumbnail.jpeg", 2 * 1024 * 1024);
    let shared = read_zip_text(zip, "xl/sharedStrings.xml", 4 * 1024 * 1024)
        .map(|x| parse_shared_strings(&x))
        .unwrap_or_default();

    let mut sheet_names = Vec::new();
    if let Some(wb) = read_zip_text(zip, "xl/workbook.xml", 512 * 1024) {
        let mut r = wb.as_str();
        while let Some(idx) = r.find("<sheet ") {
            let Some(end) = r[idx..].find('>') else { break };
            let chunk = &r[idx..idx + end];
            if let Some(np) = chunk.find("name=\"") {
                if let Some(nq) = chunk[np + 6..].find('"') {
                    sheet_names.push(decode_xml_entities(&chunk[np + 6..np + 6 + nq]));
                }
            }
            r = &r[idx + end + 1..];
        }
    }

    let sheet_xml = read_zip_text(zip, "xl/worksheets/sheet1.xml", 4 * 1024 * 1024)?;
    let mut lines = Vec::new();
    if !sheet_names.is_empty() {
        lines.push(format!("工作表：{}", sheet_names.join(" · ")));
        lines.push(String::new());
    }

    let mut r = sheet_xml.as_str();
    while let Some(row_start) = r.find("<row") {
        let Some(row_gt) = r[row_start..].find('>') else { break };
        let body_start = row_start + row_gt + 1;
        let Some(row_end) = r[body_start..].find("</row>") else { break };
        let row_body = &r[body_start..body_start + row_end];

        let mut cells = Vec::new();
        let mut c_rest = row_body;
        while let Some(c_start) = c_rest.find("<c ") {
            let Some(c_gt) = c_rest[c_start..].find('>') else { break };
            let tag_hdr = &c_rest[c_start..c_start + c_gt];
            let is_self_close = tag_hdr.ends_with('/');
            if is_self_close {
                c_rest = &c_rest[c_start + c_gt + 1..];
                continue;
            }
            let c_inner_start = c_start + c_gt + 1;
            let Some(c_end) = c_rest[c_inner_start..].find("</c>") else { break };
            let cell_body = &c_rest[c_inner_start..c_inner_start + c_end];
            let is_shared = tag_hdr.contains("t=\"s\"");
            let is_inline = tag_hdr.contains("t=\"inlineStr\"");

            let val = if is_inline {
                extract_tag_text_paragraphs(cell_body, &[], &[]).replace('\n', " ")
            } else if let (Some(vs), Some(ve)) = (cell_body.find("<v>"), cell_body.find("</v>")) {
                let raw = decode_xml_entities(&cell_body[vs + 3..ve]);
                if is_shared {
                    raw.trim()
                        .parse::<usize>()
                        .ok()
                        .and_then(|idx| shared.get(idx).cloned())
                        .unwrap_or(raw)
                } else {
                    raw
                }
            } else {
                String::new()
            };
            if !val.trim().is_empty() {
                cells.push(val.trim().to_owned());
            }
            c_rest = &c_rest[c_inner_start + c_end + 4..];
            if cells.len() >= 18 {
                break;
            }
        }
        if !cells.is_empty() {
            lines.push(cells.join("  |  "));
        }
        r = &r[body_start + row_end + 6..];
        if lines.len() >= 160 {
            break;
        }
    }

    Some(DocumentPreview {
        kind_label: "Excel 表格 (.xlsx)".into(),
        text: if lines.is_empty() {
            "（空白工作表）".into()
        } else {
            lines.join("\n")
        },
        thumbnail_jpeg: thumb,
    })
}

fn extract_attr_ci(tag: &str, attr: &str) -> Option<String> {
    let needle = format!("{attr}=\"");
    let pos = tag.find(&needle)?;
    let rest = &tag[pos + needle.len()..];
    let end = rest.find('"')?;
    Some(decode_xml_entities(&rest[..end]))
}

fn resolve_pptx_rel_target(target: &str) -> Option<String> {
    let norm = target.trim().replace('\\', "/");
    if norm.contains("://") {
        return None;
    }
    let clean = if let Some(rest) = norm.strip_prefix("../") {
        format!("ppt/{rest}")
    } else if norm.starts_with('/') {
        norm.trim_start_matches('/').to_owned()
    } else if norm.starts_with("ppt/") {
        norm
    } else {
        format!("ppt/slides/{norm}")
    };
    Some(clean)
}

fn parse_slide_rels(xml: &str) -> (Vec<String>, Option<String>) {
    let mut images = Vec::new();
    let mut notes = None;
    let mut rest = xml;
    while let Some(idx) = rest.find("<Relationship ") {
        let Some(end) = rest[idx..].find('>') else { break };
        let tag = &rest[idx..idx + end];
        let rtype = extract_attr_ci(tag, "Type").unwrap_or_default();
        let target = extract_attr_ci(tag, "Target").unwrap_or_default();
        if let Some(resolved) = resolve_pptx_rel_target(&target) {
            if rtype.ends_with("/image") {
                if !images.contains(&resolved) {
                    images.push(resolved);
                }
            } else if rtype.ends_with("/notesSlide") && notes.is_none() {
                notes = Some(resolved);
            }
        }
        rest = &rest[idx + end + 1..];
    }
    (images, notes)
}

fn extract_pptx_slides_from_zip<R: Read + Seek>(
    zip: &mut ZipArchive<R>,
) -> Option<PresentationPreview> {
    let mut slide_names: Vec<(u32, String)> = Vec::new();
    for i in 0..zip.len() {
        if let Ok(entry) = zip.by_index(i) {
            let nm = entry.name().to_owned();
            if let Some(rest) = nm.strip_prefix("ppt/slides/slide") {
                if let Some(num_str) = rest.strip_suffix(".xml") {
                    if let Ok(num) = num_str.parse::<u32>() {
                        slide_names.push((num, nm));
                    }
                }
            }
        }
    }
    slide_names.sort_by_key(|(n, _)| *n);
    if slide_names.is_empty() {
        return None;
    }

    let mut slides = Vec::with_capacity(slide_names.len().min(80));
    for (num, name) in slide_names.into_iter().take(80) {
        let text = read_zip_text(zip, &name, 1024 * 1024)
            .map(|xml| extract_tag_text_paragraphs(&xml, &["/a:p"], &["a:tab"]))
            .unwrap_or_default();

        let rels_name = format!("ppt/slides/_rels/slide{num}.xml.rels");
        let (image_paths, notes_path) = read_zip_text(zip, &rels_name, 256 * 1024)
            .map(|xml| parse_slide_rels(&xml))
            .unwrap_or_default();

        let notes = notes_path
            .and_then(|np| read_zip_text(zip, &np, 256 * 1024))
            .map(|xml| {
                let raw = extract_tag_text_paragraphs(&xml, &["/a:p"], &["a:tab"]);
                raw.lines()
                    .filter(|l| l.trim() != num.to_string())
                    .collect::<Vec<_>>()
                    .join("\n")
            })
            .unwrap_or_default();

        let title = text
            .lines()
            .map(str::trim)
            .find(|l| !l.is_empty())
            .map(|s| {
                if s.chars().count() > 40 {
                    let t: String = s.chars().take(40).collect();
                    format!("{t}…")
                } else {
                    s.to_owned()
                }
            })
            .unwrap_or_else(|| {
                if !image_paths.is_empty() {
                    format!("第 {num} 页（图片）")
                } else {
                    format!("第 {num} 页")
                }
            });

        slides.push(PptSlideData {
            number: num,
            title,
            text,
            notes,
            image_paths,
        });
    }

    Some(PresentationPreview { slides })
}

pub fn extract_presentation_preview(path: &Path) -> Option<PresentationPreview> {
    let ext = path
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    if !matches!(ext.as_str(), "pptx" | "pptm" | "ppsx" | "potx") {
        return None;
    }
    let f = File::open(path).ok()?;
    let mut zip = ZipArchive::new(f).ok()?;
    extract_pptx_slides_from_zip(&mut zip)
}

pub fn extract_presentation_preview_from_bytes(ext: &str, raw: &[u8]) -> Option<PresentationPreview> {
    if !matches!(ext.to_ascii_lowercase().as_str(), "pptx" | "pptm" | "ppsx" | "potx") {
        return None;
    }
    let mut zip = ZipArchive::new(Cursor::new(raw)).ok()?;
    extract_pptx_slides_from_zip(&mut zip)
}

pub fn read_pptx_media_entries(
    path: &Path,
    inner_paths: &[String],
    max_each_bytes: usize,
) -> Vec<(String, Vec<u8>)> {
    let Ok(f) = File::open(path) else {
        return Vec::new();
    };
    let Ok(mut zip) = ZipArchive::new(f) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for p in inner_paths.iter().take(6) {
        if let Some(bytes) = read_zip_bytes(&mut zip, p, max_each_bytes) {
            out.push((p.clone(), bytes));
        }
    }
    out
}

pub fn read_pptx_media_entries_from_bytes(
    raw: &[u8],
    inner_paths: &[String],
    max_each_bytes: usize,
) -> Vec<(String, Vec<u8>)> {
    let Ok(mut zip) = ZipArchive::new(Cursor::new(raw)) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for p in inner_paths.iter().take(6) {
        if let Some(bytes) = read_zip_bytes(&mut zip, p, max_each_bytes) {
            out.push((p.clone(), bytes));
        }
    }
    out
}

fn extract_pptx<R: Read + Seek>(zip: &mut ZipArchive<R>) -> Option<DocumentPreview> {
    let thumb = read_zip_bytes(zip, "docProps/thumbnail.jpeg", 2 * 1024 * 1024);
    let pres = extract_pptx_slides_from_zip(zip);
    let sections: Vec<String> = pres
        .as_ref()
        .map(|p| {
            p.slides
                .iter()
                .take(40)
                .map(|s| {
                    if s.text.is_empty() {
                        format!("── 第 {} 页 ──\n（无文本内容 / 纯图像幻灯片）", s.number)
                    } else {
                        format!("── 第 {} 页 ──\n{}", s.number, s.text)
                    }
                })
                .collect()
        })
        .unwrap_or_default();
    if sections.is_empty() && thumb.is_none() {
        return None;
    }

    Some(DocumentPreview {
        kind_label: "PowerPoint 演示文稿 (.pptx)".into(),
        text: if sections.is_empty() {
            "（演示文稿仅包含图片或版式对象）".into()
        } else {
            sections.join("\n\n")
        },
        thumbnail_jpeg: thumb,
    })
}

fn extract_opendoc_or_epub<R: Read + Seek>(zip: &mut ZipArchive<R>, ext: &str) -> Option<DocumentPreview> {
    if matches!(ext, "odt" | "ods" | "odp") {
        let thumb = read_zip_bytes(zip, "Thumbnails/thumbnail.png", 2 * 1024 * 1024);
        let xml = read_zip_text(zip, "content.xml", 4 * 1024 * 1024)?;
        let text = extract_tag_text_paragraphs(&xml, &["/text:p", "/text:h", "/table:table-row"], &["text:tab", "/table:table-cell"]);
        return Some(DocumentPreview {
            kind_label: format!("OpenDocument (.{ext})"),
            text,
            thumbnail_jpeg: thumb,
        });
    }
    if ext == "epub" {
        let mut html_files = Vec::new();
        for i in 0..zip.len() {
            if let Ok(e) = zip.by_index(i) {
                let nm = e.name().to_owned();
                let low = nm.to_ascii_lowercase();
                if low.ends_with(".xhtml") || low.ends_with(".html") || low.ends_with(".htm") {
                    html_files.push(nm);
                }
            }
        }
        html_files.sort();
        let mut chunks = Vec::new();
        for nm in html_files.into_iter().take(12) {
            if let Some(html) = read_zip_text(zip, &nm, 512 * 1024) {
                let txt = extract_tag_text_paragraphs(&html, &["/p", "/h1", "/h2", "/h3", "/div", "/li"], &[]);
                if !txt.is_empty() {
                    chunks.push(txt);
                }
            }
        }
        if !chunks.is_empty() {
            return Some(DocumentPreview {
                kind_label: "EPUB 电子书".into(),
                text: chunks.join("\n\n"),
                thumbnail_jpeg: None,
            });
        }
    }
    None
}

fn extract_rtf_text(raw: &[u8]) -> String {
    let s = String::from_utf8_lossy(raw);
    let mut out = String::with_capacity(s.len() / 2);
    let chars: Vec<char> = s.chars().collect();
    let mut i = 0usize;
    let mut skip_depth = 0usize;
    let mut depth = 0usize;

    while i < chars.len() {
        let c = chars[i];
        match c {
            '{' => {
                depth += 1;
                i += 1;
                if i < chars.len() && chars[i] == '\\' {
                    let rest: String = chars[i..chars.len().min(i + 20)].iter().collect();
                    if rest.starts_with(r"\fonttbl")
                        || rest.starts_with(r"\colortbl")
                        || rest.starts_with(r"\stylesheet")
                        || rest.starts_with(r"\info")
                        || rest.starts_with(r"\pict")
                        || rest.starts_with(r"\*\")
                    {
                        if skip_depth == 0 {
                            skip_depth = depth;
                        }
                    }
                }
            }
            '}' => {
                if skip_depth == depth {
                    skip_depth = 0;
                }
                depth = depth.saturating_sub(1);
                i += 1;
            }
            '\\' => {
                i += 1;
                if i >= chars.len() {
                    break;
                }
                let next = chars[i];
                if next == '\\' || next == '{' || next == '}' {
                    if skip_depth == 0 {
                        out.push(next);
                    }
                    i += 1;
                } else if next == '\'' {
                    // Hex escape \'hh
                    i += 1;
                    if i + 2 <= chars.len() {
                        let hex_s: String = chars[i..i + 2].iter().collect();
                        if skip_depth == 0 {
                            if let Ok(b) = u8::from_str_radix(&hex_s, 16) {
                                if b >= 0x20 && b < 0x7F {
                                    out.push(b as char);
                                }
                            }
                        }
                        i += 2;
                    }
                } else if next == 'u' && i + 1 < chars.len() && (chars[i + 1].is_ascii_digit() || chars[i + 1] == '-') {
                    i += 1;
                    let start = i;
                    if chars[i] == '-' {
                        i += 1;
                    }
                    while i < chars.len() && chars[i].is_ascii_digit() {
                        i += 1;
                    }
                    let num_s: String = chars[start..i].iter().collect();
                    if skip_depth == 0 {
                        if let Ok(code) = num_s.parse::<i32>() {
                            let u = if code < 0 { (65536 + code) as u32 } else { code as u32 };
                            if let Some(ch) = char::from_u32(u) {
                                out.push(ch);
                            }
                        }
                    }
                    if i < chars.len() && chars[i] == ' ' {
                        i += 1;
                    }
                    if i < chars.len() && chars[i] == '?' {
                        i += 1;
                    }
                } else {
                    let start = i;
                    while i < chars.len() && chars[i].is_ascii_alphabetic() {
                        i += 1;
                    }
                    let word: String = chars[start..i].iter().collect();
                    if i < chars.len() && (chars[i] == '-' || chars[i].is_ascii_digit()) {
                        i += 1;
                        while i < chars.len() && chars[i].is_ascii_digit() {
                            i += 1;
                        }
                    }
                    if i < chars.len() && chars[i] == ' ' {
                        i += 1;
                    }
                    if skip_depth == 0 {
                        match word.as_str() {
                            "par" | "line" => out.push('\n'),
                            "tab" => out.push('\t'),
                            _ => {}
                        }
                    }
                }
            }
            '\r' | '\n' => i += 1,
            _ => {
                if skip_depth == 0 {
                    out.push(c);
                }
                i += 1;
            }
        }
        if out.len() > 64 * 1024 {
            break;
        }
    }
    out.lines()
        .map(str::trim_end)
        .filter(|l| !l.trim().is_empty())
        .collect::<Vec<_>>()
        .join("\n")
}

fn extract_legacy_ppt_text(raw: &[u8]) -> String {
    // Scan PowerPoint 97-2003 binary record headers for TextCharsAtom (0x0FA0, UTF-16LE)
    // and TextBytesAtom (0x0FA8, single-byte Latin1/ASCII).
    let mut lines: Vec<String> = Vec::new();
    let mut i = 0usize;
    while i + 8 <= raw.len() {
        let rec_ver_inst = u16::from_le_bytes([raw[i], raw[i + 1]]);
        let rec_type = u16::from_le_bytes([raw[i + 2], raw[i + 3]]);
        let rec_len = u32::from_le_bytes([raw[i + 4], raw[i + 5], raw[i + 6], raw[i + 7]]) as usize;
        let rec_ver = rec_ver_inst & 0x0F;
        if rec_ver != 0x0F && (rec_type == 0x0FA0 || rec_type == 0x0FA8) && rec_len > 0 && rec_len <= 64 * 1024 && i + 8 + rec_len <= raw.len() {
            let payload = &raw[i + 8..i + 8 + rec_len];
            let s = if rec_type == 0x0FA0 && rec_len % 2 == 0 {
                let u16s: Vec<u16> = payload
                    .chunks_exact(2)
                    .map(|c| u16::from_le_bytes([c[0], c[1]]))
                    .collect();
                String::from_utf16_lossy(&u16s)
            } else {
                payload.iter().map(|&b| b as char).collect::<String>()
            };
            for part in s.split(['\r', '\n', '\u{000B}']) {
                let trimmed = part.trim();
                if !trimmed.is_empty() && trimmed.chars().any(|c| !c.is_control()) {
                    lines.push(trimmed.to_owned());
                }
            }
            i += 8 + rec_len;
            if lines.len() >= 400 {
                break;
            }
            continue;
        }
        i += 1;
    }
    lines.join("\n")
}

/// Extracts readable structured preview text from a disk path.
pub fn extract_document_preview(path: &Path) -> Option<DocumentPreview> {
    let ext = path
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();

    if matches!(ext.as_str(), "docx" | "docm" | "xlsx" | "xlsm" | "pptx" | "pptm" | "ppsx" | "potx" | "odt" | "ods" | "odp" | "epub") {
        let f = File::open(path).ok()?;
        let mut zip = ZipArchive::new(f).ok()?;
        return match ext.as_str() {
            "docx" | "docm" => extract_docx(&mut zip),
            "xlsx" | "xlsm" => extract_xlsx(&mut zip),
            "pptx" | "pptm" | "ppsx" | "potx" => extract_pptx(&mut zip),
            _ => extract_opendoc_or_epub(&mut zip, &ext),
        };
    }

    if ext == "ppt" {
        if let Ok(f) = File::open(path) {
            let mut raw = Vec::new();
            let _ = f.take(16 * 1024 * 1024).read_to_end(&mut raw);
            return extract_document_preview_from_bytes("ppt", &raw);
        }
    }

    if ext == "rtf" {
        let raw = std::fs::read(path).ok()?;
        return extract_document_preview_from_bytes("rtf", &raw);
    }

    if ext == "csv" || ext == "tsv" {
        let tp = crate::text::read_text_preview(path, 64 * 1024).ok()?;
        if !tp.is_binary {
            return format_csv_preview(&ext, &tp.text);
        }
    }

    None
}

fn format_csv_preview(ext: &str, text: &str) -> Option<DocumentPreview> {
    let sep = if ext == "tsv" { '\t' } else { ',' };
    let formatted = text
        .lines()
        .take(200)
        .map(|line| {
            line.split(sep)
                .map(|c| c.trim().trim_matches('"'))
                .collect::<Vec<_>>()
                .join("  |  ")
        })
        .collect::<Vec<_>>()
        .join("\n");
    Some(DocumentPreview {
        kind_label: if ext == "tsv" { "TSV 表格".into() } else { "CSV 表格".into() },
        text: formatted,
        thumbnail_jpeg: None,
    })
}

/// Extracts readable structured preview text from in-memory file bytes (e.g., archive entries).
pub fn extract_document_preview_from_bytes(ext: &str, raw: &[u8]) -> Option<DocumentPreview> {
    let ext = ext.to_ascii_lowercase();
    if matches!(ext.as_str(), "docx" | "docm" | "xlsx" | "xlsm" | "pptx" | "pptm" | "ppsx" | "potx" | "odt" | "ods" | "odp" | "epub") {
        let mut zip = ZipArchive::new(Cursor::new(raw)).ok()?;
        return match ext.as_str() {
            "docx" | "docm" => extract_docx(&mut zip),
            "xlsx" | "xlsm" => extract_xlsx(&mut zip),
            "pptx" | "pptm" | "ppsx" | "potx" => extract_pptx(&mut zip),
            _ => extract_opendoc_or_epub(&mut zip, &ext),
        };
    }

    if ext == "ppt" {
        let text = extract_legacy_ppt_text(raw);
        return Some(DocumentPreview {
            kind_label: "PowerPoint 97-2003 (.ppt)".into(),
            text: if text.is_empty() {
                "旧版二进制 .ppt 幻灯片（暂未提取到内嵌文字，请点外部打开）".into()
            } else {
                text
            },
            thumbnail_jpeg: None,
        });
    }

    if ext == "rtf" {
        let text = extract_rtf_text(raw);
        if !text.is_empty() {
            return Some(DocumentPreview {
                kind_label: "RTF 富文本文档".into(),
                text,
                thumbnail_jpeg: None,
            });
        }
    }

    if ext == "csv" || ext == "tsv" {
        let (_, text, is_binary) = crate::text::decode_text_bytes(raw);
        if !is_binary {
            return format_csv_preview(&ext, &text);
        }
    }

    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;
    use zip::write::SimpleFileOptions;

    #[test]
    fn extracts_docx_and_xlsx_previews() {
        let dir = tempfile::tempdir().unwrap();

        let docx = dir.path().join("demo.docx");
        {
            let f = File::create(&docx).unwrap();
            let mut zw = zip::ZipWriter::new(f);
            zw.start_file("word/document.xml", SimpleFileOptions::default()).unwrap();
            zw.write_all(r#"<w:document><w:body><w:p><w:r><w:t>Hello &amp; 你好</w:t></w:r></w:p><w:p><w:r><w:t>Second line</w:t></w:r></w:p></w:body></w:document>"#.as_bytes()).unwrap();
            zw.finish().unwrap();
        }
        let d_pv = extract_document_preview(&docx).expect("docx preview");
        assert!(d_pv.text.contains("Hello & 你好"));
        assert!(d_pv.text.contains("Second line"));

        let xlsx = dir.path().join("book.xlsx");
        {
            let f = File::create(&xlsx).unwrap();
            let mut zw = zip::ZipWriter::new(f);
            zw.start_file("xl/workbook.xml", SimpleFileOptions::default()).unwrap();
            zw.write_all(r#"<workbook><sheets><sheet name="销售表" sheetId="1"/></sheets></workbook>"#.as_bytes()).unwrap();
            zw.start_file("xl/sharedStrings.xml", SimpleFileOptions::default()).unwrap();
            zw.write_all(r#"<sst><si><t>项目</t></si><si><t>金额</t></si></sst>"#.as_bytes()).unwrap();
            zw.start_file("xl/worksheets/sheet1.xml", SimpleFileOptions::default()).unwrap();
            zw.write_all(br#"<worksheet><sheetData><row r="1"><c r="A1" t="s"><v>0</v></c><c r="B1" t="s"><v>1</v></c></row></sheetData></worksheet>"#).unwrap();
            zw.finish().unwrap();
        }
        let x_pv = extract_document_preview(&xlsx).expect("xlsx preview");
        assert!(x_pv.text.contains("销售表"));
        assert!(x_pv.text.contains("项目  |  金额"));

        let pptx = dir.path().join("deck.pptx");
        {
            let f = File::create(&pptx).unwrap();
            let mut zw = zip::ZipWriter::new(f);
            zw.start_file("ppt/slides/slide1.xml", SimpleFileOptions::default()).unwrap();
            zw.write_all(r#"<p:sld><p:cSld><p:spTree><p:sp><p:txBody><a:p><a:r><a:t>第一页标题</a:t></a:r></a:p></p:txBody></p:sp></p:spTree></p:cSld></p:sld>"#.as_bytes()).unwrap();
            zw.start_file("ppt/slides/_rels/slide1.xml.rels", SimpleFileOptions::default()).unwrap();
            zw.write_all(br#"<Relationships><Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/image" Target="../media/image1.png"/></Relationships>"#).unwrap();
            zw.start_file("ppt/media/image1.png", SimpleFileOptions::default()).unwrap();
            zw.write_all(b"PNGDATA").unwrap();
            zw.finish().unwrap();
        }
        let pres = extract_presentation_preview(&pptx).expect("pptx slides");
        assert_eq!(pres.slides.len(), 1);
        assert_eq!(pres.slides[0].title, "第一页标题");
        assert_eq!(pres.slides[0].image_paths, vec!["ppt/media/image1.png".to_owned()]);

        let mut ppt_raw = Vec::new();
        let utf16: Vec<u8> = "旧版幻灯片标题\r正文第二行"
            .encode_utf16()
            .flat_map(u16::to_le_bytes)
            .collect();
        ppt_raw.extend_from_slice(&0x0000u16.to_le_bytes());
        ppt_raw.extend_from_slice(&0x0FA0u16.to_le_bytes());
        ppt_raw.extend_from_slice(&(utf16.len() as u32).to_le_bytes());
        ppt_raw.extend_from_slice(&utf16);
        let ppt_pv = extract_document_preview_from_bytes("ppt", &ppt_raw).expect("ppt binary");
        assert!(ppt_pv.text.contains("旧版幻灯片标题"));
        assert!(ppt_pv.text.contains("正文第二行"));
    }
}
