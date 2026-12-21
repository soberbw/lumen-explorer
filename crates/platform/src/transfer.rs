use std::collections::HashSet;
use std::fs::{self, File};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::{Instant, SystemTime};

use parking_lot::Mutex;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use windows::Win32::Storage::FileSystem::{
    COPY_FILE_FAIL_IF_EXISTS, COPYFILE_FLAGS, COPYFILE2_CALLBACK_CHUNK_FINISHED,
    COPYFILE2_EXTENDED_PARAMETERS, COPYFILE2_MESSAGE, COPYFILE2_MESSAGE_ACTION,
    COPYFILE2_PROGRESS_CANCEL, COPYFILE2_PROGRESS_CONTINUE, CopyFile2, FILE_ATTRIBUTE_READONLY,
    GetFileAttributesW, MOVE_FILE_FLAGS, MOVEFILE_REPLACE_EXISTING, MoveFileExW, SetFileAttributesW,
};
use windows::Win32::System::Com::{CLSCTX_ALL, CoCreateInstance};
use windows::Win32::UI::Shell::{
    FOF_ALLOWUNDO, FOF_NOCONFIRMMKDIR, FOF_NOERRORUI, FOFX_ADDUNDORECORD,
    FOFX_SHOWELEVATIONPROMPT, FileOperation, IFileOperation, IShellItem,
    SHCreateItemFromParsingName,
};
use windows::core::PCWSTR;

use crate::drives::is_same_volume;
use crate::paths::local_cache_dir;
use crate::shell::ensure_com;
use crate::wide::{long_path, wide};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum TransferOp {
    Copy,
    Move,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum VerifyMode {
    #[default]
    Off,
    Quick,
    FullSha256,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ConflictAction {
    Replace,
    Skip,
    KeepBoth,
}

#[derive(Debug, Clone)]
pub struct FileConflict {
    pub src: PathBuf,
    pub dst: PathBuf,
    pub src_size: u64,
    pub dst_size: u64,
    pub src_mtime: Option<SystemTime>,
    pub dst_mtime: Option<SystemTime>,
    pub src_is_dir: bool,
    pub dst_is_dir: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PlannedFile {
    pub src: PathBuf,
    pub dst: PathBuf,
    pub size: u64,
    pub is_rename_move: bool,
    pub replace_existing: bool,
}

#[derive(Debug, Clone)]
pub struct TransferProgress {
    pub id: u64,
    pub title: String,
    pub op: TransferOp,
    pub total_files: usize,
    pub done_files: usize,
    pub total_bytes: u64,
    pub done_bytes: u64,
    pub current_file: String,
    pub speed_bps: f64,
    pub paused: bool,
    pub cancelled: bool,
    pub finished: bool,
    pub errors: Vec<String>,
}

#[derive(Debug, Clone)]
pub struct TransferControl {
    pub cancelled: Arc<AtomicBool>,
    pub paused: Arc<AtomicBool>,
    pub done_bytes: Arc<AtomicU64>,
    pub done_files: Arc<AtomicU64>,
    pub current_file: Arc<Mutex<String>>,
    pub errors: Arc<Mutex<Vec<String>>>,
}

impl TransferControl {
    pub fn new() -> Self {
        Self {
            cancelled: Arc::new(AtomicBool::new(false)),
            paused: Arc::new(AtomicBool::new(false)),
            done_bytes: Arc::new(AtomicU64::new(0)),
            done_files: Arc::new(AtomicU64::new(0)),
            current_file: Arc::new(Mutex::new(String::new())),
            errors: Arc::new(Mutex::new(Vec::new())),
        }
    }
}

#[derive(Debug, Serialize, Deserialize)]
struct TransferJournal {
    op: TransferOp,
    dest_dir: PathBuf,
    completed_srcs: Vec<PathBuf>,
}

fn journal_file() -> PathBuf {
    local_cache_dir().join("active_transfer_journal.json")
}

pub fn unique_keep_both_path(dst: &Path) -> PathBuf {
    let parent = dst.parent().unwrap_or_else(|| Path::new("."));
    let name = dst
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| "file".to_owned());

    let (stem, ext) = if dst.is_dir() {
        (name.as_str(), "")
    } else if let Some(dot) = name.rfind('.') {
        if dot > 0 {
            (&name[..dot], &name[dot..])
        } else {
            (name.as_str(), "")
        }
    } else {
        (name.as_str(), "")
    };

    for idx in 1..10_000 {
        let candidate_name = if idx == 1 {
            format!("{stem} - 副本{ext}")
        } else {
            format!("{stem} - 副本 ({idx}){ext}")
        };
        let cand = parent.join(candidate_name);
        if !cand.exists() {
            return cand;
        }
    }
    parent.join(format!("{stem}_{}{ext}", std::process::id()))
}

/// Scans `sources` -> `dest_dir` and returns any pre-existing filename collisions before copying starts.
pub fn detect_conflicts(sources: &[PathBuf], dest_dir: &Path) -> Vec<FileConflict> {
    let mut conflicts = Vec::new();
    let mut stack: Vec<(PathBuf, PathBuf)> = sources
        .iter()
        .filter_map(|s| {
            let name = s.file_name()?;
            Some((s.clone(), dest_dir.join(name)))
        })
        .collect();

    while let Some((src, dst)) = stack.pop() {
        let Ok(sm) = fs::symlink_metadata(&src) else {
            continue;
        };
        if !dst.exists() {
            continue;
        }
        let Ok(dm) = fs::symlink_metadata(&dst) else {
            continue;
        };

        if sm.is_dir() && dm.is_dir() {
            if let Ok(rd) = fs::read_dir(&src) {
                for e in rd.flatten() {
                    stack.push((e.path(), dst.join(e.file_name())));
                }
            }
        } else {
            conflicts.push(FileConflict {
                src,
                dst,
                src_size: if sm.is_dir() { 0 } else { sm.len() },
                dst_size: if dm.is_dir() { 0 } else { dm.len() },
                src_mtime: sm.modified().ok(),
                dst_mtime: dm.modified().ok(),
                src_is_dir: sm.is_dir(),
                dst_is_dir: dm.is_dir(),
            });
        }
    }
    conflicts
}

pub fn build_transfer_plan(
    sources: &[PathBuf],
    dest_dir: &Path,
    op: TransferOp,
    decisions: &[(PathBuf, ConflictAction)],
    default_conflict: ConflictAction,
) -> anyhow::Result<(Vec<PathBuf>, Vec<PlannedFile>, u64)> {
    // Prevent copying/moving a folder into itself or a descendant.
    for src in sources {
        if src.is_dir() {
            if let (Ok(cs), Ok(cd)) = (fs::canonicalize(src), fs::canonicalize(dest_dir)) {
                if cd == cs || cd.starts_with(&cs) {
                    anyhow::bail!("不能将文件夹复制到其自身或子目录中：{}", src.display());
                }
            }
        }
    }

    let mut dirs_to_create = Vec::new();
    let mut files = Vec::new();
    let mut total_bytes = 0u64;

    let mut stack: Vec<(PathBuf, PathBuf)> = sources
        .iter()
        .filter_map(|s| {
            let name = s.file_name()?;
            Some((s.clone(), dest_dir.join(name)))
        })
        .collect();

    while let Some((src, dst)) = stack.pop() {
        let Ok(sm) = fs::symlink_metadata(&src) else {
            continue;
        };

        // Same-volume folder move can be done with one instant atomic rename if destination doesn't exist!
        if op == TransferOp::Move
            && sm.is_dir()
            && !sm.file_type().is_symlink()
            && is_same_volume(&src, &dst)
            && !dst.exists()
        {
            let size = crate::foldersize::compute_folder_size(&src, &AtomicBool::new(false))
                .map_or(65536, |s| s.bytes.max(65536));
            total_bytes += size;
            files.push(PlannedFile {
                src,
                dst,
                size,
                is_rename_move: true,
                replace_existing: false,
            });
            continue;
        }

        if sm.is_dir() {
            dirs_to_create.push(dst.clone());
            if let Ok(rd) = fs::read_dir(&src) {
                for e in rd.flatten() {
                    stack.push((e.path(), dst.join(e.file_name())));
                }
            }
            continue;
        }

        let mut target_dst = dst.clone();
        let mut replace = false;
        if target_dst.exists() {
            let action = decisions
                .iter()
                .find(|(p, _)| p == &src)
                .map_or(default_conflict, |(_, a)| *a);
            match action {
                ConflictAction::Skip => continue,
                ConflictAction::Replace => replace = true,
                ConflictAction::KeepBoth => target_dst = unique_keep_both_path(&target_dst),
            }
        }

        let size = sm.len();
        total_bytes += size;
        let is_rename_move = op == TransferOp::Move
            && is_same_volume(&src, &target_dst)
            && !sm.file_type().is_symlink();
        files.push(PlannedFile {
            src,
            dst: target_dst,
            size,
            is_rename_move,
            replace_existing: replace,
        });
    }

    Ok((dirs_to_create, files, total_bytes))
}

struct CopyCallbackCtx<'a> {
    ctrl: &'a TransferControl,
    last_reported: u64,
}

unsafe extern "system" fn copy_progress_cb(
    msg: *const COPYFILE2_MESSAGE,
    context: *const std::ffi::c_void,
) -> COPYFILE2_MESSAGE_ACTION {
    let ctx = unsafe { &mut *(context as *mut CopyCallbackCtx<'_>) };
    if ctx.ctrl.cancelled.load(Ordering::Relaxed) {
        return COPYFILE2_PROGRESS_CANCEL;
    }
    while ctx.ctrl.paused.load(Ordering::Relaxed) {
        if ctx.ctrl.cancelled.load(Ordering::Relaxed) {
            return COPYFILE2_PROGRESS_CANCEL;
        }
        std::thread::sleep(std::time::Duration::from_millis(60));
    }

    let message = unsafe { &*msg };
    if message.Type == COPYFILE2_CALLBACK_CHUNK_FINISHED {
        let info = unsafe { &message.Info.ChunkFinished };
        let total_xferred = info.uliTotalBytesTransferred;
        if total_xferred > ctx.last_reported {
            let delta = total_xferred - ctx.last_reported;
            ctx.last_reported = total_xferred;
            ctx.ctrl.done_bytes.fetch_add(delta, Ordering::Relaxed);
        }
    }
    COPYFILE2_PROGRESS_CONTINUE
}

fn sha256_file(path: &Path) -> anyhow::Result<[u8; 32]> {
    let mut f = File::open(path)?;
    let mut hasher = Sha256::new();
    let mut buf = vec![0u8; 256 * 1024];
    loop {
        let n = f.read(&mut buf)?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    Ok(hasher.finalize().into())
}

fn verify_file_integrity(src: &Path, dst: &Path, mode: VerifyMode) -> anyhow::Result<()> {
    match mode {
        VerifyMode::Off => Ok(()),
        VerifyMode::Quick => {
            let sm = fs::metadata(src)?;
            let dm = fs::metadata(dst)?;
            if sm.len() != dm.len() {
                anyhow::bail!("文件大小校验不一致");
            }
            Ok(())
        }
        VerifyMode::FullSha256 => {
            let h1 = sha256_file(src)?;
            let h2 = sha256_file(dst)?;
            if h1 != h2 {
                anyhow::bail!("SHA-256 内容校验不一致");
            }
            Ok(())
        }
    }
}

fn clear_readonly_if_needed(path: &Path) {
    let w = long_path(path);
    unsafe {
        let attrs = GetFileAttributesW(PCWSTR(w.as_ptr()));
        if attrs != u32::MAX && (attrs & FILE_ATTRIBUTE_READONLY.0) != 0 {
            let _ = SetFileAttributesW(
                PCWSTR(w.as_ptr()),
                windows::Win32::Storage::FileSystem::FILE_FLAGS_AND_ATTRIBUTES(
                    attrs & !FILE_ATTRIBUTE_READONLY.0,
                ),
            );
        }
    }
}

pub fn execute_transfer(
    op: TransferOp,
    dest_dir: &Path,
    dirs_to_create: &[PathBuf],
    files: &[PlannedFile],
    verify: VerifyMode,
    ctrl: &TransferControl,
) -> anyhow::Result<()> {
    for d in dirs_to_create {
        if ctrl.cancelled.load(Ordering::Relaxed) {
            anyhow::bail!("操作已取消");
        }
        fs::create_dir_all(d)?;
    }

    let jpath = journal_file();
    if let Some(p) = jpath.parent() {
        let _ = fs::create_dir_all(p);
    }
    let mut journal = TransferJournal {
        op,
        dest_dir: dest_dir.to_path_buf(),
        completed_srcs: Vec::new(),
    };
    let _ = fs::write(&jpath, serde_json::to_vec(&journal).unwrap_or_default());

    let mut shell_fallback_srcs: Vec<(PathBuf, PathBuf)> = Vec::new();
    let _start_ts = Instant::now();

    for item in files {
        if ctrl.cancelled.load(Ordering::Relaxed) {
            break;
        }
        while ctrl.paused.load(Ordering::Relaxed) {
            if ctrl.cancelled.load(Ordering::Relaxed) {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(80));
        }

        if let Some(parent) = item.dst.parent() {
            let _ = fs::create_dir_all(parent);
        }

        let name = item
            .src
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        *ctrl.current_file.lock() = name.clone();

        if item.is_rename_move {
            let sw = long_path(&item.src);
            let dw = long_path(&item.dst);
            let flags = if item.replace_existing {
                MOVEFILE_REPLACE_EXISTING
            } else {
                MOVE_FILE_FLAGS(0)
            };
            let ok = unsafe { MoveFileExW(PCWSTR(sw.as_ptr()), PCWSTR(dw.as_ptr()), flags) };
            if ok.is_ok() {
                ctrl.done_bytes.fetch_add(item.size, Ordering::Relaxed);
                ctrl.done_files.fetch_add(1, Ordering::Relaxed);
                journal.completed_srcs.push(item.src.clone());
                continue;
            }
        }

        // Safe replace: write into a sibling temp file first so original target stays intact on error/cancel!
        let temp_target = if item.replace_existing {
            item.dst.with_file_name(format!(
                ".__lumen_tmp_{}_{}",
                std::process::id(),
                item.dst
                    .file_name()
                    .map(|n| n.to_string_lossy().into_owned())
                    .unwrap_or_default()
            ))
        } else {
            item.dst.clone()
        };

        let sw = long_path(&item.src);
        let tw = long_path(&temp_target);
        let mut cb_ctx = CopyCallbackCtx {
            ctrl,
            last_reported: 0,
        };
        let params = COPYFILE2_EXTENDED_PARAMETERS {
            dwSize: std::mem::size_of::<COPYFILE2_EXTENDED_PARAMETERS>() as u32,
            dwCopyFlags: if item.replace_existing {
                COPYFILE_FLAGS(0)
            } else {
                COPY_FILE_FAIL_IF_EXISTS
            },
            pfCancel: std::ptr::null_mut(),
            pProgressRoutine: Some(copy_progress_cb),
            pvCallbackContext: &mut cb_ctx as *mut _ as *mut _,
        };

        let copy_res = unsafe { CopyFile2(PCWSTR(sw.as_ptr()), PCWSTR(tw.as_ptr()), Some(&params)) };
        if let Err(err) = copy_res {
            let _ = fs::remove_file(&temp_target);
            if ctrl.cancelled.load(Ordering::Relaxed) {
                break;
            }
            // Retry via Windows Shell engine at the end if access denied / elevation / in use.
            let code = err.code().0 as u32;
            if code == 0x8007_0005 || code == 0x8007_0020 {
                shell_fallback_srcs.push((item.src.clone(), item.dst.clone()));
            } else {
                ctrl.errors.lock().push(format!("{name}: {err}"));
            }
            continue;
        }

        // Ensure complete integrity check before replacing existing or deleting cross-volume source!
        let check_mode = if op == TransferOp::Move && verify == VerifyMode::Off {
            VerifyMode::Quick
        } else {
            verify
        };
        if let Err(verr) = verify_file_integrity(&item.src, &temp_target, check_mode) {
            let _ = fs::remove_file(&temp_target);
            ctrl.errors.lock().push(format!("{name}: {verr}"));
            continue;
        }

        if item.replace_existing {
            clear_readonly_if_needed(&item.dst);
            let dw = long_path(&item.dst);
            if unsafe {
                MoveFileExW(
                    PCWSTR(tw.as_ptr()),
                    PCWSTR(dw.as_ptr()),
                    MOVEFILE_REPLACE_EXISTING,
                )
            }
            .is_err()
            {
                let _ = fs::remove_file(&temp_target);
                shell_fallback_srcs.push((item.src.clone(), item.dst.clone()));
                continue;
            }
        }

        if op == TransferOp::Move {
            clear_readonly_if_needed(&item.src);
            if let Err(del_err) = fs::remove_file(&item.src) {
                ctrl.errors
                    .lock()
                    .push(format!("已复制到目标，但移除源文件失败 ({name}): {del_err}"));
            }
        }

        ctrl.done_files.fetch_add(1, Ordering::Relaxed);
        journal.completed_srcs.push(item.src.clone());
    }

    if !shell_fallback_srcs.is_empty() && !ctrl.cancelled.load(Ordering::Relaxed) {
        if let Err(e) = shell_fallback_transfer(op, &shell_fallback_srcs) {
            ctrl.errors.lock().push(format!("系统兜底传输失败：{e}"));
        } else {
            ctrl.done_files
                .fetch_add(shell_fallback_srcs.len() as u64, Ordering::Relaxed);
        }
    }

    // Clean up empty source directories on Move once all items succeeded without errors/cancel.
    if op == TransferOp::Move
        && !ctrl.cancelled.load(Ordering::Relaxed)
        && ctrl.errors.lock().is_empty()
    {
        let mut seen_parents: HashSet<PathBuf> = HashSet::new();
        for f in files {
            if !f.is_rename_move {
                if let Some(p) = f.src.parent() {
                    seen_parents.insert(p.to_path_buf());
                }
            }
        }
        let mut sorted: Vec<PathBuf> = seen_parents.into_iter().collect();
        sorted.sort_by(|a, b| b.as_os_str().len().cmp(&a.as_os_str().len()));
        for d in sorted {
            let _ = fs::remove_dir(&d);
        }
    }

    let _ = fs::remove_file(&jpath);
    Ok(())
}

fn shell_fallback_transfer(op: TransferOp, pairs: &[(PathBuf, PathBuf)]) -> anyhow::Result<()> {
    ensure_com();
    unsafe {
        let iop: IFileOperation = CoCreateInstance(&FileOperation, None, CLSCTX_ALL)?;
        iop.SetOperationFlags(
            FOF_ALLOWUNDO | FOF_NOCONFIRMMKDIR | FOF_NOERRORUI | FOFX_ADDUNDORECORD | FOFX_SHOWELEVATIONPROMPT,
        )?;
        for (src, dst) in pairs {
            let Some(parent) = dst.parent() else { continue };
            let sw = wide(src);
            let pw = wide(parent);
            let s_item: IShellItem = SHCreateItemFromParsingName(PCWSTR(sw.as_ptr()), None)?;
            let d_item: IShellItem = SHCreateItemFromParsingName(PCWSTR(pw.as_ptr()), None)?;
            let new_name = dst.file_name().map(wide);
            let name_ptr = new_name
                .as_ref()
                .map_or(PCWSTR::null(), |v| PCWSTR(v.as_ptr()));
            match op {
                TransferOp::Copy => iop.CopyItem(&s_item, &d_item, name_ptr, None)?,
                TransferOp::Move => iop.MoveItem(&s_item, &d_item, name_ptr, None)?,
            }
        }
        iop.PerformOperations()?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    #[test]
    fn prevent_copy_folder_into_itself_or_child() {
        let tmp = TempDir::new().unwrap();
        let parent = tmp.path().join("项目A");
        let child = parent.join("sub");
        fs::create_dir_all(&child).unwrap();
        assert!(build_transfer_plan(&[parent.clone()], &parent, TransferOp::Copy, &[], ConflictAction::Replace).is_err());
        assert!(build_transfer_plan(&[parent], &child, TransferOp::Move, &[], ConflictAction::Replace).is_err());
    }

    #[test]
    fn copy_conflicts_replace_keep_both_skip_and_sha256_verify() {
        let tmp = TempDir::new().unwrap();
        let src = tmp.path().join("src");
        let dst = tmp.path().join("dst");
        fs::create_dir_all(&src).unwrap();
        fs::create_dir_all(&dst).unwrap();

        let f_rep = src.join("报告_中文.txt");
        let f_keep = src.join("photo.png");
        let f_skip = src.join("unchanged.txt");
        fs::write(&f_rep, b"new content").unwrap();
        fs::write(&f_keep, b"new photo").unwrap();
        fs::write(&f_skip, b"new skip").unwrap();

        fs::write(dst.join("报告_中文.txt"), b"old content").unwrap();
        fs::write(dst.join("photo.png"), b"old photo").unwrap();
        fs::write(dst.join("unchanged.txt"), b"old skip").unwrap();

        let sources = vec![f_rep.clone(), f_keep.clone(), f_skip.clone()];
        let conflicts = detect_conflicts(&sources, &dst);
        assert_eq!(conflicts.len(), 3);

        let decisions = vec![
            (f_rep.clone(), ConflictAction::Replace),
            (f_keep.clone(), ConflictAction::KeepBoth),
            (f_skip.clone(), ConflictAction::Skip),
        ];
        let (dirs, files, _) = build_transfer_plan(
            &sources,
            &dst,
            TransferOp::Copy,
            &decisions,
            ConflictAction::Skip,
        )
        .unwrap();
        let ctrl = TransferControl::new();
        execute_transfer(TransferOp::Copy, &dst, &dirs, &files, VerifyMode::FullSha256, &ctrl).unwrap();
        assert!(ctrl.errors.lock().is_empty());

        assert_eq!(fs::read(dst.join("报告_中文.txt")).unwrap(), b"new content");
        assert_eq!(fs::read(dst.join("photo.png")).unwrap(), b"old photo");
        assert_eq!(fs::read(dst.join("photo - 副本.png")).unwrap(), b"new photo");
        assert_eq!(fs::read(dst.join("unchanged.txt")).unwrap(), b"old skip");
    }

    #[test]
    fn move_folder_same_volume_and_long_path_copy() {
        let tmp = TempDir::new().unwrap();
        let src_dir = tmp.path().join("待移动文件夹");
        fs::create_dir_all(&src_dir).unwrap();
        fs::write(src_dir.join("inner.dat"), &[7u8; 2048]).unwrap();

        let dst_root = tmp.path().join("target_root");
        fs::create_dir_all(&dst_root).unwrap();

        let (dirs, files, _) = build_transfer_plan(
            &[src_dir.clone()],
            &dst_root,
            TransferOp::Move,
            &[],
            ConflictAction::Replace,
        )
        .unwrap();
        let ctrl = TransferControl::new();
        execute_transfer(TransferOp::Move, &dst_root, &dirs, &files, VerifyMode::Quick, &ctrl).unwrap();
        assert!(ctrl.errors.lock().is_empty());
        assert!(!src_dir.exists());
        assert_eq!(
            fs::read(dst_root.join("待移动文件夹").join("inner.dat")).unwrap(),
            vec![7u8; 2048]
        );

        // Long path (> 260 chars) copy verification
        let long_seg = "很长的目录名称片段_1234567890_abcdef";
        let mut deep_src = tmp.path().join("long");
        for _ in 0..8 {
            deep_src = deep_src.join(long_seg);
        }
        let prefix_dir = PathBuf::from(format!(r"\\?\{}", deep_src.display()));
        fs::create_dir_all(&prefix_dir).unwrap();
        let deep_file = deep_src.join("long_target_file.txt");
        fs::write(PathBuf::from(format!(r"\\?\{}", deep_file.display())), b"long-ok").unwrap();

        let dst_long = tmp.path().join("dst_long");
        fs::create_dir_all(&dst_long).unwrap();
        let (d2, f2, _) = build_transfer_plan(
            &[deep_file],
            &dst_long,
            TransferOp::Copy,
            &[],
            ConflictAction::Replace,
        )
        .unwrap();
        let ctrl2 = TransferControl::new();
        execute_transfer(TransferOp::Copy, &dst_long, &d2, &f2, VerifyMode::FullSha256, &ctrl2).unwrap();
        assert!(ctrl2.errors.lock().is_empty());
        assert_eq!(fs::read(dst_long.join("long_target_file.txt")).unwrap(), b"long-ok");
    }

    #[test]
    fn cancelled_transfer_preserves_sources_and_leaves_no_tmp() {
        let tmp = TempDir::new().unwrap();
        let src = tmp.path().join("keep.bin");
        let dst = tmp.path().join("out");
        fs::create_dir_all(&dst).unwrap();
        fs::write(&src, &[9u8; 4096]).unwrap();

        let (dirs, files, _) = build_transfer_plan(
            &[src.clone()],
            &dst,
            TransferOp::Move,
            &[],
            ConflictAction::Replace,
        )
        .unwrap();
        let ctrl = TransferControl::new();
        ctrl.cancelled.store(true, Ordering::Relaxed);
        execute_transfer(TransferOp::Move, &dst, &dirs, &files, VerifyMode::Quick, &ctrl).unwrap();
        assert!(src.exists());
        assert!(!dst.join("keep.bin").exists());
        let has_tmp = fs::read_dir(&dst)
            .unwrap()
            .flatten()
            .any(|e| e.file_name().to_string_lossy().contains("lumen_tmp"));
        assert!(!has_tmp);
    }
}
