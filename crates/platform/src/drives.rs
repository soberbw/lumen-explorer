use std::path::{Path, PathBuf};

use windows::Win32::Foundation::MAX_PATH;
use windows::Win32::Storage::FileSystem::{
    GetDiskFreeSpaceExW, GetDriveTypeW, GetLogicalDriveStringsW, GetVolumeInformationW,
};
use windows::Win32::UI::Shell::{
    FOLDERID_Desktop, FOLDERID_Documents, FOLDERID_Downloads, FOLDERID_Music, FOLDERID_Pictures,
    FOLDERID_Videos, KF_FLAG_DEFAULT, SHGetKnownFolderPath,
};
use windows::core::PCWSTR;

use crate::wide::{from_wide, wide};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DriveKind {
    Fixed,
    Removable,
    Network,
    Optical,
    RamDisk,
    Other,
}

impl DriveKind {
    pub fn label_zh(self) -> &'static str {
        match self {
            Self::Fixed => "本地磁盘",
            Self::Removable => "可移动磁盘",
            Self::Network => "网络驱动器",
            Self::Optical => "光驱",
            Self::RamDisk => "内存盘",
            Self::Other => "驱动器",
        }
    }
}

#[derive(Debug, Clone)]
pub struct DriveInfo {
    pub root: PathBuf,
    pub letter: String,
    pub label: String,
    pub fs_name: String,
    pub kind: DriveKind,
    pub total_bytes: u64,
    pub free_bytes: u64,
}

impl DriveInfo {
    pub fn display_name(&self) -> String {
        if self.label.is_empty() {
            format!("{} ({})", self.kind.label_zh(), self.letter)
        } else {
            format!("{} ({})", self.label, self.letter)
        }
    }

    pub fn used_bytes(&self) -> u64 {
        self.total_bytes.saturating_sub(self.free_bytes)
    }

    pub fn is_ntfs(&self) -> bool {
        self.fs_name.eq_ignore_ascii_case("NTFS")
    }
}

pub fn list_drives() -> Vec<DriveInfo> {
    let mut buf = [0u16; 512];
    let len = unsafe { GetLogicalDriveStringsW(Some(&mut buf)) } as usize;
    if len == 0 || len >= buf.len() {
        return Vec::new();
    }

    let mut out = Vec::new();
    let mut i = 0;
    while i < len {
        let end = buf[i..len].iter().position(|&c| c == 0).unwrap_or(0);
        if end == 0 {
            break;
        }
        let drive_str = from_wide(&buf[i..i + end]);
        i += end + 1;

        let w = wide(&drive_str);
        let raw_type = unsafe { GetDriveTypeW(PCWSTR(w.as_ptr())) };
        let kind = match raw_type {
            2 => DriveKind::Removable,
            3 => DriveKind::Fixed,
            4 => DriveKind::Network,
            5 => DriveKind::Optical,
            6 => DriveKind::RamDisk,
            _ => DriveKind::Other,
        };

        let mut vol_name = [0u16; MAX_PATH as usize + 1];
        let mut fs_name = [0u16; 64];
        let vol_ok = unsafe {
            GetVolumeInformationW(
                PCWSTR(w.as_ptr()),
                Some(&mut vol_name),
                None,
                None,
                None,
                Some(&mut fs_name),
            )
        }
        .is_ok();

        let label = if vol_ok { from_wide(&vol_name) } else { String::new() };
        let fs = if vol_ok { from_wide(&fs_name) } else { String::new() };

        let mut avail = 0u64;
        let mut total = 0u64;
        let mut free = 0u64;
        let _ = unsafe {
            GetDiskFreeSpaceExW(
                PCWSTR(w.as_ptr()),
                Some(&mut avail),
                Some(&mut total),
                Some(&mut free),
            )
        };

        let letter = drive_str.trim_end_matches('\\').to_owned();
        out.push(DriveInfo {
            root: PathBuf::from(&drive_str),
            letter,
            label,
            fs_name: fs,
            kind,
            total_bytes: total,
            free_bytes: avail.max(free),
        });
    }

    out
}

#[derive(Debug, Clone)]
pub struct QuickPlace {
    pub id: &'static str,
    pub name: &'static str,
    pub path: PathBuf,
}

fn known_folder(id: &windows::core::GUID) -> Option<PathBuf> {
    unsafe {
        let ptr = SHGetKnownFolderPath(id, KF_FLAG_DEFAULT, None).ok()?;
        let s = ptr.to_string().ok();
        windows::Win32::System::Com::CoTaskMemFree(Some(ptr.as_ptr() as *const _));
        s.map(PathBuf::from).filter(|p| p.exists())
    }
}

pub fn system_quick_places() -> Vec<QuickPlace> {
    let candidates: [(&'static str, &'static str, &windows::core::GUID); 6] = [
        ("desktop", "桌面", &FOLDERID_Desktop),
        ("downloads", "下载", &FOLDERID_Downloads),
        ("documents", "文档", &FOLDERID_Documents),
        ("pictures", "图片", &FOLDERID_Pictures),
        ("videos", "视频", &FOLDERID_Videos),
        ("music", "音乐", &FOLDERID_Music),
    ];
    candidates
        .into_iter()
        .filter_map(|(id, name, guid)| known_folder(guid).map(|path| QuickPlace { id, name, path }))
        .collect()
}

pub fn volume_root(path: &Path) -> Option<PathBuf> {
    let s = path.to_string_lossy();
    let stripped = s.strip_prefix(r"\\?\").unwrap_or(&s);
    let b = stripped.as_bytes();
    if b.len() >= 2 && b[0].is_ascii_alphabetic() && b[1] == b':' {
        let letter = (b[0] as char).to_ascii_uppercase();
        Some(PathBuf::from(format!("{letter}:\\")))
    } else {
        None
    }
}

pub fn is_same_volume(a: &Path, b: &Path) -> bool {
    match (volume_root(a), volume_root(b)) {
        (Some(va), Some(vb)) => va
            .to_string_lossy()
            .eq_ignore_ascii_case(&vb.to_string_lossy()),
        _ => false,
    }
}

/// Safely ejects a removable drive via Windows volume IOCTL.
pub fn eject_drive(root: &Path) -> anyhow::Result<()> {
    use windows::Win32::Foundation::{CloseHandle, GENERIC_READ, GENERIC_WRITE};
    use windows::Win32::Storage::FileSystem::{
        CreateFileW, FILE_SHARE_READ, FILE_SHARE_WRITE, OPEN_EXISTING,
    };
    use windows::Win32::System::IO::DeviceIoControl;
    use windows::Win32::System::Ioctl::{FSCTL_DISMOUNT_VOLUME, FSCTL_LOCK_VOLUME, IOCTL_STORAGE_EJECT_MEDIA};

    let s = root.to_string_lossy();
    let trimmed = s.trim_end_matches('\\');
    let dev = format!(r"\\.\{trimmed}");
    let w = wide(&dev);
    let handle = unsafe {
        CreateFileW(
            PCWSTR(w.as_ptr()),
            GENERIC_READ.0 | GENERIC_WRITE.0,
            FILE_SHARE_READ | FILE_SHARE_WRITE,
            None,
            OPEN_EXISTING,
            Default::default(),
            None,
        )
    }?;

    struct Guard(windows::Win32::Foundation::HANDLE);
    impl Drop for Guard {
        fn drop(&mut self) {
            unsafe {
                let _ = CloseHandle(self.0);
            }
        }
    }
    let g = Guard(handle);
    let mut bytes = 0u32;
    unsafe {
        let _ = DeviceIoControl(g.0, FSCTL_LOCK_VOLUME, None, 0, None, 0, Some(&mut bytes), None);
        let _ = DeviceIoControl(g.0, FSCTL_DISMOUNT_VOLUME, None, 0, None, 0, Some(&mut bytes), None);
        DeviceIoControl(g.0, IOCTL_STORAGE_EJECT_MEDIA, None, 0, None, 0, Some(&mut bytes), None)?;
    }
    Ok(())
}
