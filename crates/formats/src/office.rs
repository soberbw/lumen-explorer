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

fn extract_pptx<R: Read + Seek>(zip: &mut ZipArchive<R>) -> Option<DocumentPreview> {
    let thumb = read_zip_bytes(zip, "docProps/thumbnail.jpeg", 2 * 1024 * 1024);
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
    if slide_names.is_empty() && thumb.is_none() {
        return None;
    }

    let mut sections = Vec::new();
    for (num, name) in slide_names.into_iter().take(40) {
        if let Some(xml) = read_zip_text(zip, &name, 1024 * 1024) {
            let txt = extract_tag_text_paragraphs(&xml, &["/a:p"], &["a:tab"]);
            if !txt.is_empty() {
                sections.push(format!("── 第 {num} 页 ──\n{txt}"));
            } else {
                sections.push(format!("── 第 {num} 页 ──\n（无文本内容 / 纯图像幻灯片）"));
            }
        }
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

/// Extracts readable structured preview text from a disk path.
pub fn extract_document_preview(path: &Path) -> Option<DocumentPreview> {
    let ext = path
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();

    if matches!(ext.as_str(), "docx" | "docm" | "xlsx" | "xlsm" | "pptx" | "pptm" | "odt" | "ods" | "odp" | "epub") {
        let f = File::open(path).ok()?;
        let mut zip = ZipArchive::new(f).ok()?;
        return match ext.as_str() {
            "docx" | "docm" => extract_docx(&mut zip),
            "xlsx" | "xlsm" => extract_xlsx(&mut zip),
            "pptx" | "pptm" => extract_pptx(&mut zip),
            _ => extract_opendoc_or_epub(&mut zip, &ext),
        };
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
    if matches!(ext.as_str(), "docx" | "docm" | "xlsx" | "xlsm" | "pptx" | "pptm" | "odt" | "ods" | "odp" | "epub") {
        let mut zip = ZipArchive::new(Cursor::new(raw)).ok()?;
        return match ext.as_str() {
            "docx" | "docm" => extract_docx(&mut zip),
            "xlsx" | "xlsm" => extract_xlsx(&mut zip),
            "pptx" | "pptm" => extract_pptx(&mut zip),
            _ => extract_opendoc_or_epub(&mut zip, &ext),
        };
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
    }
}
