use std::collections::HashSet;
use std::path::Path;

use windows::Win32::Foundation::{CloseHandle, HANDLE};
use windows::Win32::Storage::FileSystem::{
    BY_HANDLE_FILE_INFORMATION, CreateFileW, FILE_FLAG_BACKUP_SEMANTICS, FILE_READ_ATTRIBUTES,
    FILE_SHARE_DELETE, FILE_SHARE_READ, FILE_SHARE_WRITE, GetFileInformationByHandle,
    OPEN_EXISTING,
};
use windows::Win32::System::IO::DeviceIoControl;
use windows::Win32::System::Ioctl::{
    FSCTL_QUERY_USN_JOURNAL, FSCTL_READ_UNPRIVILEGED_USN_JOURNAL, READ_USN_JOURNAL_DATA_V1,
    USN_JOURNAL_DATA_V0, USN_RECORD_V2,
};
use windows::core::PCWSTR;

use crate::wide::wide;

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct UsnJournalCursor {
    pub journal_id: u64,
    pub first_usn: i64,
    pub next_usn: i64,
}

#[derive(Debug, PartialEq, Eq)]
pub enum UsnGap {
    Lost,
    Unreadable,
}

struct HandleGuard(HANDLE);
impl Drop for HandleGuard {
    fn drop(&mut self) {
        unsafe {
            let _ = CloseHandle(self.0);
        }
    }
}

fn open_attr_handle(path: &Path) -> Option<HandleGuard> {
    let w = wide(path);
    unsafe {
        CreateFileW(
            PCWSTR(w.as_ptr()),
            FILE_READ_ATTRIBUTES.0,
            FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
            None,
            OPEN_EXISTING,
            FILE_FLAG_BACKUP_SEMANTICS,
            None,
        )
    }
    .ok()
    .map(HandleGuard)
}

pub fn file_id(path: &Path) -> Option<u64> {
    let h = open_attr_handle(path)?;
    let mut info = BY_HANDLE_FILE_INFORMATION::default();
    unsafe { GetFileInformationByHandle(h.0, &mut info) }.ok()?;
    Some(((info.nFileIndexHigh as u64) << 32) | (info.nFileIndexLow as u64))
}

pub fn query_journal(volume_or_dir: &Path) -> Option<UsnJournalCursor> {
    let h = open_attr_handle(volume_or_dir)?;
    let mut jd = USN_JOURNAL_DATA_V0::default();
    let mut got = 0u32;
    unsafe {
        DeviceIoControl(
            h.0,
            FSCTL_QUERY_USN_JOURNAL,
            None,
            0,
            Some(&mut jd as *mut _ as *mut _),
            std::mem::size_of_val(&jd) as u32,
            Some(&mut got),
            None,
        )
    }
    .ok()?;
    Some(UsnJournalCursor {
        journal_id: jd.UsnJournalID,
        first_usn: jd.FirstUsn,
        next_usn: jd.NextUsn,
    })
}

/// Reads changed parent folder file IDs since `saved_next_usn` without administrator privileges.
pub fn changed_parent_ids(
    volume_root: &Path,
    journal_id: u64,
    from_usn: i64,
    max_folders: usize,
) -> Result<(HashSet<u64>, i64), UsnGap> {
    let h = open_attr_handle(volume_root).ok_or(UsnGap::Unreadable)?;
    let current = query_journal(volume_root).ok_or(UsnGap::Unreadable)?;
    if current.journal_id != journal_id || from_usn < current.first_usn || from_usn > current.next_usn {
        return Err(UsnGap::Lost);
    }

    let mut req = READ_USN_JOURNAL_DATA_V1 {
        StartUsn: from_usn,
        ReasonMask: u32::MAX,
        ReturnOnlyOnClose: 0,
        Timeout: 0,
        BytesToWaitFor: 0,
        UsnJournalID: journal_id,
        MinMajorVersion: 2,
        MaxMajorVersion: 2,
    };

    let mut buf = vec![0u8; 64 * 1024];
    let mut folders = HashSet::new();
    let mut cursor = from_usn;

    while cursor < current.next_usn {
        let mut got = 0u32;
        let ok = unsafe {
            DeviceIoControl(
                h.0,
                FSCTL_READ_UNPRIVILEGED_USN_JOURNAL,
                Some(&req as *const _ as *const _),
                std::mem::size_of_val(&req) as u32,
                Some(buf.as_mut_ptr() as *mut _),
                buf.len() as u32,
                Some(&mut got),
                None,
            )
        };
        if ok.is_err() {
            return Err(match query_journal(volume_root) {
                Some(now) if now.journal_id == journal_id && cursor >= now.first_usn => {
                    UsnGap::Unreadable
                }
                _ => UsnGap::Lost,
            });
        }
        if got < 8 {
            break;
        }
        let next = i64::from_le_bytes(buf[..8].try_into().unwrap_or([0; 8]));
        let mut off = 8usize;
        while off + std::mem::size_of::<USN_RECORD_V2>() <= got as usize {
            let rec: USN_RECORD_V2 =
                unsafe { std::ptr::read_unaligned(buf.as_ptr().add(off) as *const USN_RECORD_V2) };
            if rec.RecordLength == 0 {
                break;
            }
            if rec.MajorVersion == 2 {
                folders.insert(rec.ParentFileReferenceNumber);
                if folders.len() > max_folders {
                    return Err(UsnGap::Lost);
                }
            }
            off += rec.RecordLength as usize;
        }
        if next <= cursor {
            break;
        }
        cursor = next;
        req.StartUsn = next;
    }

    Ok((folders, cursor))
}
