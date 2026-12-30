use serde::{Deserialize, Serialize};
use std::path::PathBuf;
use std::sync::Arc;

pub mod attrs {
    pub const READONLY: u32 = 0x0000_0001;
    pub const HIDDEN: u32 = 0x0000_0002;
    pub const SYSTEM: u32 = 0x0000_0004;
    pub const DIRECTORY: u32 = 0x0000_0010;
    pub const ARCHIVE: u32 = 0x0000_0020;
    pub const REPARSE_POINT: u32 = 0x0000_0400;
    pub const OFFLINE: u32 = 0x0000_1000;
    pub const RECALL_ON_OPEN: u32 = 0x0004_0000;
    pub const RECALL_ON_DATA_ACCESS: u32 = 0x0040_0000;
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum EntryKind {
    Dir,
    File,
    SymlinkDir,
    SymlinkFile,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum FileCategory {
    Folder,
    Image,
    Video,
    Audio,
    Document,
    Code,
    Archive,
    Executable,
    Font,
    Other,
}

impl FileCategory {
    pub fn label_zh(self) -> &'static str {
        match self {
            Self::Folder => "文件夹",
            Self::Image => "图片",
            Self::Video => "视频",
            Self::Audio => "音频",
            Self::Document => "文档",
            Self::Code => "代码",
            Self::Archive => "压缩包",
            Self::Executable => "程序",
            Self::Font => "字体",
            Self::Other => "文件",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
pub enum AspectFilter {
    #[default]
    All,
    Landscape,
    Portrait,
    Square,
}

impl AspectFilter {
    pub fn label_zh(self) -> &'static str {
        match self {
            Self::All => "全部画幅",
            Self::Landscape => "横屏",
            Self::Portrait => "竖屏",
            Self::Square => "方形",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct MediaMeta {
    pub width: u32,
    pub height: u32,
    pub duration_ms: u64,
    pub fps_milli: u32,
}

impl MediaMeta {
    pub fn aspect_ratio(&self) -> Option<f32> {
        if self.width > 0 && self.height > 0 {
            Some(self.width as f32 / self.height as f32)
        } else {
            None
        }
    }

    pub fn matches_aspect(&self, filter: AspectFilter) -> bool {
        match filter {
            AspectFilter::All => true,
            AspectFilter::Landscape => self.width > self.height && self.height > 0,
            AspectFilter::Portrait => self.height > self.width && self.width > 0,
            AspectFilter::Square => {
                if self.width == 0 || self.height == 0 {
                    return false;
                }
                let ratio = self.width as f32 / self.height as f32;
                (0.90..=1.12).contains(&ratio)
            }
        }
    }
}

#[derive(Debug, Clone)]
pub struct Entry {
    pub name: Arc<str>,
    pub display_name: Option<Arc<str>>,
    pub ext: Arc<str>,
    pub path: PathBuf,
    pub kind: EntryKind,
    pub category: FileCategory,
    pub size: u64,
    pub modified_ms: i64,
    pub created_ms: i64,
    pub attrs: u32,
    pub media: Option<MediaMeta>,
    /// Computed asynchronously on demand for directories.
    pub computed_dir_size: Option<u64>,
}

impl Entry {
    pub fn is_dir(&self) -> bool {
        matches!(self.kind, EntryKind::Dir | EntryKind::SymlinkDir)
    }

    pub fn is_symlink(&self) -> bool {
        matches!(self.kind, EntryKind::SymlinkDir | EntryKind::SymlinkFile)
    }

    pub fn is_hidden(&self) -> bool {
        self.attrs & attrs::HIDDEN != 0
    }

    pub fn is_system(&self) -> bool {
        self.attrs & attrs::SYSTEM != 0
    }

    pub fn is_cloud_placeholder(&self) -> bool {
        self.attrs & (attrs::OFFLINE | attrs::RECALL_ON_OPEN | attrs::RECALL_ON_DATA_ACCESS) != 0
    }

    pub fn shown_name(&self) -> &str {
        self.display_name.as_deref().unwrap_or(&self.name)
    }

    pub fn effective_size(&self) -> u64 {
        if self.is_dir() {
            self.computed_dir_size.unwrap_or(0)
        } else {
            self.size
        }
    }
}

pub fn split_extension(name: &str, is_dir: bool) -> &str {
    if is_dir {
        return "";
    }
    match name.rfind('.') {
        Some(idx) if idx > 0 && idx + 1 < name.len() => &name[idx + 1..],
        _ => "",
    }
}

pub fn categorize_extension(ext: &str, is_dir: bool) -> FileCategory {
    if is_dir {
        return FileCategory::Folder;
    }
    let lower = ext.to_ascii_lowercase();
    match lower.as_str() {
        "png" | "jpg" | "jpeg" | "webp" | "gif" | "bmp" | "tiff" | "tif" | "ico" | "svg"
        | "svgz" | "avif" | "heic" | "heif" | "raw" | "cr2" | "cr3" | "nef" | "arw" | "dng"
        | "raf" | "psd" | "psb" | "ai" | "eps" => FileCategory::Image,
        "mp4" | "mkv" | "mov" | "avi" | "webm" | "wmv" | "flv" | "m4v" | "mts"
        | "mpg" | "mpeg" => FileCategory::Video,
        "mp3" | "wav" | "flac" | "aac" | "ogg" | "m4a" | "opus" | "wma" | "aiff" => {
            FileCategory::Audio
        }
        "pdf" | "doc" | "docx" | "docm" | "xls" | "xlsx" | "xlsm" | "ppt" | "pptx" | "pptm"
        | "odt" | "ods" | "odp" | "txt" | "md" | "markdown" | "rtf" | "csv" | "tsv" | "epub"
        | "wps" | "et" | "dps" => FileCategory::Document,
        "rs" | "ts" | "tsx" | "js" | "jsx" | "mjs" | "cjs" | "vue" | "svelte" | "py" | "c"
        | "cc" | "cpp" | "h" | "hpp" | "cs" | "go" | "java" | "kt" | "swift" | "rb" | "php"
        | "sh" | "ps1" | "bat" | "cmd" | "json" | "jsonc" | "toml" | "yaml" | "yml" | "xml"
        | "html" | "htm" | "xhtml" | "css" | "scss" | "less" | "sql" | "lua" | "ini" | "conf"
        | "cfg" | "env" | "log" | "lock" => FileCategory::Code,
        "zip" | "7z" | "rar" | "tar" | "gz" | "xz" | "bz2" | "zst" | "tgz" | "iso" | "cab"
        | "pak" | "asar" => {
            FileCategory::Archive
        }
        "exe" | "msi" | "msix" | "appx" | "dll" | "sys" | "lnk" | "url" | "com" => {
            FileCategory::Executable
        }
        "ttf" | "otf" | "woff" | "woff2" | "ttc" | "eot" => FileCategory::Font,
        _ => FileCategory::Other,
    }
}

#[derive(Debug, Clone, Default)]
pub struct FilterSpec {
    pub query: String,
    pub category: Option<FileCategory>,
    pub aspect: AspectFilter,
    pub show_hidden: bool,
    pub show_system: bool,
    pub min_size: Option<u64>,
    pub max_size: Option<u64>,
}

impl FilterSpec {
    pub fn is_empty_filter(&self) -> bool {
        self.query.trim().is_empty()
            && self.category.is_none()
            && self.aspect == AspectFilter::All
            && self.min_size.is_none()
            && self.max_size.is_none()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn categorize_common_extensions() {
        assert_eq!(categorize_extension("PNG", false), FileCategory::Image);
        assert_eq!(categorize_extension("mp4", false), FileCategory::Video);
        assert_eq!(categorize_extension("rs", false), FileCategory::Code);
        assert_eq!(categorize_extension("7z", false), FileCategory::Archive);
        assert_eq!(categorize_extension("anything", true), FileCategory::Folder);
    }

    #[test]
    fn split_ext_handles_dotfiles() {
        assert_eq!(split_extension(".gitignore", false), "");
        assert_eq!(split_extension("report.final.pdf", false), "pdf");
        assert_eq!(split_extension("folder.v1", true), "");
    }
}
