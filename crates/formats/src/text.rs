use std::fs::File;
use std::io::Read;
use std::path::Path;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TextEncoding {
    Utf8,
    Utf8Bom,
    Utf16Le,
    Utf16Be,
    LossyUtf8,
}

impl TextEncoding {
    pub fn label(self) -> &'static str {
        match self {
            Self::Utf8 => "UTF-8",
            Self::Utf8Bom => "UTF-8 BOM",
            Self::Utf16Le => "UTF-16 LE",
            Self::Utf16Be => "UTF-16 BE",
            Self::LossyUtf8 => "ANSI / UTF-8",
        }
    }
}

#[derive(Debug, Clone)]
pub struct TextPreview {
    pub encoding: TextEncoding,
    pub text: String,
    pub total_bytes: u64,
    pub truncated: bool,
    pub is_binary: bool,
}

pub fn decode_text_bytes(bytes: &[u8]) -> (TextEncoding, String, bool) {
    if bytes.starts_with(&[0xEF, 0xBB, 0xBF]) {
        let s = String::from_utf8_lossy(&bytes[3..]).into_owned();
        return (TextEncoding::Utf8Bom, s, false);
    }
    if bytes.starts_with(&[0xFF, 0xFE]) {
        let mut units = Vec::with_capacity((bytes.len() - 2) / 2);
        for pair in bytes[2..].chunks_exact(2) {
            units.push(u16::from_le_bytes([pair[0], pair[1]]));
        }
        return (TextEncoding::Utf16Le, String::from_utf16_lossy(&units), false);
    }
    if bytes.starts_with(&[0xFE, 0xFF]) {
        let mut units = Vec::with_capacity((bytes.len() - 2) / 2);
        for pair in bytes[2..].chunks_exact(2) {
            units.push(u16::from_be_bytes([pair[0], pair[1]]));
        }
        return (TextEncoding::Utf16Be, String::from_utf16_lossy(&units), false);
    }

    if memchr::memchr(0, &bytes[..bytes.len().min(8192)]).is_some() {
        return (TextEncoding::Utf8, String::new(), true);
    }

    match std::str::from_utf8(bytes) {
        Ok(s) => (TextEncoding::Utf8, s.to_owned(), false),
        Err(_) => (
            TextEncoding::LossyUtf8,
            String::from_utf8_lossy(bytes).into_owned(),
            false,
        ),
    }
}

pub fn read_text_preview(path: &Path, max_bytes: usize) -> std::io::Result<TextPreview> {
    let mut f = File::open(path)?;
    let total_bytes = f.metadata()?.len();
    let cap = (max_bytes as u64).min(total_bytes) as usize;
    let mut buf = vec![0u8; cap];
    let n = f.read(&mut buf)?;
    buf.truncate(n);
    let truncated = total_bytes > cap as u64;
    let (encoding, text, is_binary) = decode_text_bytes(&buf);
    Ok(TextPreview {
        encoding,
        text,
        total_bytes,
        truncated,
        is_binary,
    })
}

/// Fast streaming line/substring search inside text files; skips binary files cleanly.
pub fn search_file_contains(path: &Path, needle_lower: &str, max_bytes: usize) -> Option<(usize, String)> {
    let mut f = File::open(path).ok()?;
    let len = f.metadata().ok()?.len();
    if len > max_bytes as u64 {
        return None;
    }
    let mut buf = Vec::with_capacity(len as usize);
    f.read_to_end(&mut buf).ok()?;
    let (_, text, is_binary) = decode_text_bytes(&buf);
    if is_binary {
        return None;
    }
    for (idx, line) in text.lines().enumerate() {
        if line.to_lowercase().contains(needle_lower) {
            let trimmed = line.trim();
            let snippet = if trimmed.chars().count() > 140 {
                let s: String = trimmed.chars().take(140).collect();
                format!("{s}…")
            } else {
                trimmed.to_owned()
            };
            return Some((idx + 1, snippet));
        }
    }
    None
}
