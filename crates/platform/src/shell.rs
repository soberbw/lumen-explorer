use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::sync::mpsc;

use windows::Win32::Foundation::{
    CloseHandle, ERROR_CANCELLED, HANDLE, HLOCAL, HWND, LPARAM, LRESULT, LocalFree, POINT, WPARAM,
};
use windows::Win32::Graphics::Dwm::{
    DWMWA_SYSTEMBACKDROP_TYPE, DWMWA_USE_IMMERSIVE_DARK_MODE, DwmSetWindowAttribute,
};
use windows::Win32::Security::Authorization::ConvertSidToStringSidW;
use windows::Win32::Security::{GetTokenInformation, TOKEN_QUERY, TOKEN_USER, TokenUser};
use windows::Win32::System::Com::{COINIT_APARTMENTTHREADED, CoInitializeEx, CoTaskMemFree};
use windows::Win32::System::RestartManager::{
    CCH_RM_MAX_APP_NAME, RM_PROCESS_INFO, RmEndSession, RmGetList, RmRegisterResources,
    RmStartSession,
};
use windows::Win32::System::Threading::{
    GetCurrentProcess, GetExitCodeProcess, OpenProcessToken, WaitForSingleObject,
};
use windows::Win32::UI::Shell::Common::ITEMIDLIST;
use windows::Win32::UI::Shell::{
    CMF_EXPLORE, CMF_EXTENDEDVERBS, CMF_NORMAL, CMIC_MASK_PTINVOKE, CMINVOKECOMMANDINFOEX,
    GCS_VERBW, IContextMenu, IContextMenu2, IContextMenu3, IShellFolder, OPENASINFO, OAIF_EXEC,
    SEE_MASK_INVOKEIDLIST, SEE_MASK_NOASYNC, SEE_MASK_NOCLOSEPROCESS, SHBindToParent,
    SHOpenWithDialog, SHParseDisplayName, SHELLEXECUTEINFOW, ShellExecuteExW,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CreatePopupMenu, DestroyMenu, PostMessageW, SW_HIDE, SW_SHOWNORMAL, SetForegroundWindow,
    TPM_RETURNCMD, TPM_RIGHTBUTTON, TrackPopupMenuEx, WM_NULL,
};
use windows::core::{Interface, PCSTR, PCWSTR};

use crate::wide::{from_wide, wide};

thread_local! {
    static COM_INIT: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

pub fn ensure_com() {
    COM_INIT.with(|init| {
        if !init.get() {
            unsafe {
                let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
            }
            init.set(true);
        }
    });
}

type StaJob = Box<dyn FnOnce() + Send>;

fn sta_sender() -> &'static mpsc::Sender<StaJob> {
    static TX: OnceLock<mpsc::Sender<StaJob>> = OnceLock::new();
    TX.get_or_init(|| {
        let (tx, rx) = mpsc::channel::<StaJob>();
        std::thread::Builder::new()
            .name("lumen-shell-sta".into())
            .spawn(move || {
                ensure_com();
                while let Ok(job) = rx.recv() {
                    job();
                }
            })
            .expect("spawn STA shell thread");
        tx
    })
}

pub fn call_sta<T: Send + 'static>(f: impl FnOnce() -> T + Send + 'static) -> anyhow::Result<T> {
    let (tx, rx) = mpsc::sync_channel(1);
    sta_sender()
        .send(Box::new(move || {
            let _ = tx.send(f());
        }))
        .map_err(|_| anyhow::anyhow!("Shell STA 线程不可用"))?;
    rx.recv().map_err(|_| anyhow::anyhow!("Shell 操作未返回结果"))
}

pub fn open_with_default_app(path: &Path) -> anyhow::Result<()> {
    ensure_com();
    let w_path = wide(path);
    let w_verb = wide("open");
    let mut sei = SHELLEXECUTEINFOW {
        cbSize: std::mem::size_of::<SHELLEXECUTEINFOW>() as u32,
        lpVerb: PCWSTR(w_verb.as_ptr()),
        lpFile: PCWSTR(w_path.as_ptr()),
        nShow: SW_SHOWNORMAL.0,
        ..Default::default()
    };
    unsafe { ShellExecuteExW(&mut sei)? };
    Ok(())
}

pub fn open_as_admin(path: &Path) -> anyhow::Result<()> {
    let w_path = wide(path);
    let w_verb = wide("runas");
    let mut sei = SHELLEXECUTEINFOW {
        cbSize: std::mem::size_of::<SHELLEXECUTEINFOW>() as u32,
        lpVerb: PCWSTR(w_verb.as_ptr()),
        lpFile: PCWSTR(w_path.as_ptr()),
        nShow: SW_SHOWNORMAL.0,
        ..Default::default()
    };
    unsafe { ShellExecuteExW(&mut sei)? };
    Ok(())
}

pub fn open_with_dialog(path: &Path) -> anyhow::Result<()> {
    let p = path.to_path_buf();
    call_sta(move || {
        let w = wide(&p);
        let info = OPENASINFO {
            pcszFile: PCWSTR(w.as_ptr()),
            pcszClass: PCWSTR::null(),
            oaifInFlags: OAIF_EXEC,
        };
        unsafe { SHOpenWithDialog(None, &info) }?;
        Ok(())
    })?
}

pub fn show_windows_properties(path: &Path) -> anyhow::Result<()> {
    let p = path.to_path_buf();
    call_sta(move || {
        let w_path = wide(&p);
        let w_verb = wide("properties");
        let mut sei = SHELLEXECUTEINFOW {
            cbSize: std::mem::size_of::<SHELLEXECUTEINFOW>() as u32,
            fMask: SEE_MASK_INVOKEIDLIST | SEE_MASK_NOASYNC,
            lpVerb: PCWSTR(w_verb.as_ptr()),
            lpFile: PCWSTR(w_path.as_ptr()),
            nShow: SW_SHOWNORMAL.0,
            ..Default::default()
        };
        unsafe { ShellExecuteExW(&mut sei) }?;
        Ok(())
    })?
}

pub fn open_terminal_in(dir: &Path, shell_kind: &str) -> anyhow::Result<()> {
    let dir_str = dir.to_string_lossy().into_owned();
    match shell_kind {
        "cmd" => {
            std::process::Command::new("cmd.exe")
                .args(["/K", "cd", "/d", &dir_str])
                .spawn()?;
        }
        "wt" => {
            if std::process::Command::new("wt.exe")
                .args(["-d", &dir_str])
                .spawn()
                .is_err()
            {
                std::process::Command::new("powershell.exe")
                    .args(["-NoExit", "-Command", &format!("Set-Location -LiteralPath '{}'", dir_str.replace('\'', "''"))])
                    .spawn()?;
            }
        }
        _ => {
            let pwsh = std::process::Command::new("pwsh.exe")
                .args(["-NoExit", "-WorkingDirectory", &dir_str])
                .spawn();
            if pwsh.is_err() {
                std::process::Command::new("powershell.exe")
                    .args(["-NoExit", "-Command", &format!("Set-Location -LiteralPath '{}'", dir_str.replace('\'', "''"))])
                    .spawn()?;
            }
        }
    }
    Ok(())
}

pub fn reveal_in_explorer(path: &Path) -> anyhow::Result<()> {
    let arg = format!("/select,\"{}\"", path.to_string_lossy());
    std::process::Command::new("explorer.exe")
        .raw_arg(&arg)
        .spawn()?;
    Ok(())
}

#[allow(unused_imports)]
use std::os::windows::process::CommandExt;

/// Shows the genuine Windows Shell context menu for `paths` at `(screen_x, screen_y)` on the STA thread.
pub fn show_native_context_menu(
    owner_hwnd: isize,
    paths: Vec<PathBuf>,
    screen_x: i32,
    screen_y: i32,
    extended: bool,
) -> anyhow::Result<Option<String>> {
    if paths.is_empty() {
        return Ok(None);
    }
    call_sta(move || unsafe {
        struct Pidl(*mut ITEMIDLIST);
        impl Drop for Pidl {
            fn drop(&mut self) {
                if !self.0.is_null() {
                    unsafe { CoTaskMemFree(Some(self.0 as *const _)) };
                }
            }
        }

        let hwnd = HWND(owner_hwnd as *mut _);
        let mut pidls: Vec<Pidl> = Vec::with_capacity(paths.len());
        for p in &paths {
            let w = wide(p);
            let mut raw = std::ptr::null_mut();
            SHParseDisplayName(PCWSTR(w.as_ptr()), None, &mut raw, 0, None)?;
            pidls.push(Pidl(raw));
        }

        let mut first_rel: *mut ITEMIDLIST = std::ptr::null_mut();
        let parent_folder: IShellFolder =
            SHBindToParent(pidls[0].0, Some(&mut first_rel))?;
        let mut rel_ptrs: Vec<*const ITEMIDLIST> = Vec::with_capacity(pidls.len());
        for p in &pidls {
            let mut rel: *mut ITEMIDLIST = std::ptr::null_mut();
            let _: IShellFolder = SHBindToParent(p.0, Some(&mut rel))?;
            rel_ptrs.push(rel as *const ITEMIDLIST);
        }

        let cm: IContextMenu = parent_folder.GetUIObjectOf(hwnd, &rel_ptrs, None)?;
        let hmenu = CreatePopupMenu()?;
        struct MenuGuard(windows::Win32::UI::WindowsAndMessaging::HMENU);
        impl Drop for MenuGuard {
            fn drop(&mut self) {
                unsafe {
                    let _ = DestroyMenu(self.0);
                }
            }
        }
        let _mg = MenuGuard(hmenu);

        let mut flags = CMF_NORMAL | CMF_EXPLORE;
        if extended {
            flags |= CMF_EXTENDEDVERBS;
        }
        cm.QueryContextMenu(hmenu, 0, 1, 0x7FFF, flags).ok()?;

        let _ = SetForegroundWindow(hwnd);
        let cmd = TrackPopupMenuEx(
            hmenu,
            (TPM_RETURNCMD | TPM_RIGHTBUTTON).0,
            screen_x,
            screen_y,
            hwnd,
            None,
        );
        let _ = PostMessageW(Some(hwnd), WM_NULL, WPARAM(0), LPARAM(0));

        if cmd.0 <= 0 {
            return Ok(None);
        }
        let cmd_id = (cmd.0 as u32).saturating_sub(1);

        let mut verb_buf = [0u16; 128];
        let verb = if cm
            .GetCommandString(
                cmd_id as usize,
                GCS_VERBW,
                None,
                windows::core::PSTR(verb_buf.as_mut_ptr() as *mut u8),
                verb_buf.len() as u32,
            )
            .is_ok()
        {
            from_wide(&verb_buf)
        } else {
            String::new()
        };

        let mut info = CMINVOKECOMMANDINFOEX {
            cbSize: std::mem::size_of::<CMINVOKECOMMANDINFOEX>() as u32,
            fMask: CMIC_MASK_PTINVOKE | 0x4000, // CMIC_MASK_UNICODE
            hwnd,
            lpVerb: PCSTR(cmd_id as usize as *const u8),
            lpVerbW: PCWSTR(cmd_id as usize as *const u16),
            nShow: SW_SHOWNORMAL.0,
            ptInvoke: POINT {
                x: screen_x,
                y: screen_y,
            },
            ..Default::default()
        };
        let _ = cm.InvokeCommand(&mut info as *mut _ as *mut _);
        let _ = (cm.cast::<IContextMenu2>().ok(), cm.cast::<IContextMenu3>().ok());

        Ok(Some(verb))
    })?
}

/// Queries which running processes currently lock `path` via Windows Restart Manager.
pub fn find_locking_processes(path: &Path) -> Vec<(u32, String)> {
    let mut session = 0u32;
    let mut key = [0u16; 64];
    unsafe {
        if RmStartSession(&mut session, Some(0), PWSTR_FROM_SLICE(&mut key)).is_err() {
            return Vec::new();
        }
        struct RmGuard(u32);
        impl Drop for RmGuard {
            fn drop(&mut self) {
                unsafe {
                    let _ = RmEndSession(self.0);
                }
            }
        }
        let _guard = RmGuard(session);

        let w = wide(path);
        let files = [PCWSTR(w.as_ptr())];
        if RmRegisterResources(session, Some(&files), None, None).is_err() {
            return Vec::new();
        }

        let mut needed = 0u32;
        let mut count = 0u32;
        let mut reasons = 0u32;
        let _ = RmGetList(session, &mut needed, &mut count, None, &mut reasons);
        if needed == 0 {
            return Vec::new();
        }
        let mut infos = vec![RM_PROCESS_INFO::default(); needed as usize];
        count = needed;
        if RmGetList(
            session,
            &mut needed,
            &mut count,
            Some(infos.as_mut_ptr()),
            &mut reasons,
        )
        .is_err()
        {
            return Vec::new();
        }

        infos
            .into_iter()
            .take(count as usize)
            .map(|p| {
                let name = from_wide(&p.strAppName[..CCH_RM_MAX_APP_NAME as usize + 1]);
                (p.Process.dwProcessId, name)
            })
            .collect()
    }
}

#[allow(non_snake_case)]
fn PWSTR_FROM_SLICE(buf: &mut [u16]) -> windows::core::PWSTR {
    windows::core::PWSTR(buf.as_mut_ptr())
}

pub fn apply_window_theme_and_backdrop(hwnd_raw: isize, dark: bool, mica: bool) {
    if hwnd_raw == 0 {
        return;
    }
    let hwnd = HWND(hwnd_raw as *mut _);
    let dark_val: i32 = if dark { 1 } else { 0 };
    unsafe {
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_USE_IMMERSIVE_DARK_MODE,
            &dark_val as *const _ as *const _,
            std::mem::size_of::<i32>() as u32,
        );
        // 2 = DWMSBT_MAINWINDOW (Mica), 1 = DWMSBT_NONE
        let backdrop: i32 = if mica { 2 } else { 1 };
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_SYSTEMBACKDROP_TYPE,
            &backdrop as *const _ as *const _,
            std::mem::size_of::<i32>() as u32,
        );
    }
}

pub fn system_prefers_dark_mode() -> bool {
    let output = std::process::Command::new("reg.exe")
        .args([
            "query",
            r"HKCU\Software\Microsoft\Windows\CurrentVersion\Themes\Personalize",
            "/v",
            "AppsUseLightTheme",
        ])
        .creation_flags(0x0800_0000) // CREATE_NO_WINDOW
        .output();
    if let Ok(out) = output {
        let s = String::from_utf8_lossy(&out.stdout);
        return s.contains("0x0");
    }
    false
}

pub fn dummy_lresult() -> LRESULT {
    LRESULT(0)
}

/// Checks if `HKCU\Software\Classes\Directory\shell\open\command` currently points to `lumen.exe`.
pub fn is_registered_as_default_explorer() -> bool {
    let out = std::process::Command::new("reg.exe")
        .args([
            "query",
            r"HKCU\Software\Classes\Directory\shell\open\command",
            "/ve",
        ])
        .creation_flags(0x0800_0000)
        .output();
    if let Ok(o) = out {
        let txt = String::from_utf8_lossy(&o.stdout).to_ascii_lowercase();
        return txt.contains("lumen.exe");
    }
    false
}

/// Registers or unregisters Lumen as the per-user default handler for filesystem folders & drives (`HKCU` only).
/// Never modifies `HKLM`, virtual Shell CLSIDs, or `explorer.exe` taskbar/desktop.
pub fn set_default_explorer(enable: bool) -> anyhow::Result<()> {
    let targets = [
        r"HKCU\Software\Classes\Directory\shell",
        r"HKCU\Software\Classes\Drive\shell",
    ];
    if enable {
        let exe = std::env::current_exe()?;
        let cmd_val = format!("\"{}\" \"%1\"", exe.display());
        for base in targets {
            let open_cmd = format!(r"{base}\open\command");
            let s1 = std::process::Command::new("reg.exe")
                .args(["add", base, "/ve", "/t", "REG_SZ", "/d", "open", "/f"])
                .creation_flags(0x0800_0000)
                .status()?;
            let s2 = std::process::Command::new("reg.exe")
                .args(["add", &open_cmd, "/ve", "/t", "REG_SZ", "/d", &cmd_val, "/f"])
                .creation_flags(0x0800_0000)
                .status()?;
            if !s1.success() || !s2.success() {
                anyhow::bail!("写入注册表项失败: {base}");
            }
        }
    } else {
        for base in targets {
            let open_key = format!(r"{base}\open");
            let _ = std::process::Command::new("reg.exe")
                .args(["delete", &open_key, "/f"])
                .creation_flags(0x0800_0000)
                .status();
            let _ = std::process::Command::new("reg.exe")
                .args(["delete", base, "/ve", "/f"])
                .creation_flags(0x0800_0000)
                .status();
        }
    }
    Ok(())
}

fn current_user_sid_string() -> anyhow::Result<String> {
    unsafe {
        let mut token = HANDLE::default();
        OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token)?;
        struct TokenGuard(HANDLE);
        impl Drop for TokenGuard {
            fn drop(&mut self) {
                unsafe {
                    let _ = CloseHandle(self.0);
                }
            }
        }
        let _tg = TokenGuard(token);

        let mut needed = 0u32;
        let _ = GetTokenInformation(token, TokenUser, None, 0, &mut needed);
        if needed == 0 {
            anyhow::bail!("无法读取当前用户令牌大小");
        }
        let mut buf = vec![0u8; needed as usize];
        GetTokenInformation(
            token,
            TokenUser,
            Some(buf.as_mut_ptr() as *mut _),
            needed,
            &mut needed,
        )?;
        let tu = &*(buf.as_ptr() as *const TOKEN_USER);
        let mut sid_w = windows::core::PWSTR::null();
        ConvertSidToStringSidW(tu.User.Sid, &mut sid_w)?;
        struct LocalGuard(HLOCAL);
        impl Drop for LocalGuard {
            fn drop(&mut self) {
                unsafe {
                    let _ = LocalFree(Some(self.0));
                }
            }
        }
        let _lg = LocalGuard(HLOCAL(sid_w.0 as *mut _));
        let mut len = 0usize;
        while *sid_w.0.add(len) != 0 {
            len += 1;
        }
        let slice = std::slice::from_raw_parts(sid_w.0, len);
        Ok(String::from_utf16_lossy(slice))
    }
}

fn build_grant_acl_cmd_args(dir: &Path, user_sid: &str) -> String {
    let raw = dir.to_string_lossy();
    let clean = raw.strip_prefix(r"\\?\").unwrap_or(&raw).replace('"', "");
    let sid_clean = user_sid.trim().replace('"', "");
    // Prefer direct icacls grant when Administrators already holds WRITE_DAC; fallback to single-folder takeown if needed.
    format!(
        "/c icacls \"{clean}\" /grant *{sid_clean}:(OI)(CI)F /Q >nul 2>&1 || (takeown /F \"{clean}\" >nul 2>&1 && icacls \"{clean}\" /grant *{sid_clean}:(OI)(CI)F /Q >nul 2>&1)"
    )
}

/// Prompts UAC elevation (`runas`) to grant the current user access to `dir`.
/// Returns `Ok(true)` if granted, `Ok(false)` if the user cancelled UAC.
pub fn grant_directory_access(dir: &Path) -> anyhow::Result<bool> {
    let sid = current_user_sid_string()?;
    let args = build_grant_acl_cmd_args(dir, &sid);
    let w_verb = wide("runas");
    let w_file = wide("cmd.exe");
    let w_args = wide(&args);
    let mut sei = SHELLEXECUTEINFOW {
        cbSize: std::mem::size_of::<SHELLEXECUTEINFOW>() as u32,
        fMask: SEE_MASK_NOCLOSEPROCESS,
        lpVerb: PCWSTR(w_verb.as_ptr()),
        lpFile: PCWSTR(w_file.as_ptr()),
        lpParameters: PCWSTR(w_args.as_ptr()),
        nShow: SW_HIDE.0,
        ..Default::default()
    };

    if let Err(e) = unsafe { ShellExecuteExW(&mut sei) } {
        let code = (e.code().0 as u32) & 0xFFFF;
        if code == ERROR_CANCELLED.0 {
            return Ok(false);
        }
        return Err(e.into());
    }

    if sei.hProcess.is_invalid() {
        anyhow::bail!("无法等待管理员授权进程");
    }
    struct ProcGuard(HANDLE);
    impl Drop for ProcGuard {
        fn drop(&mut self) {
            unsafe {
                let _ = CloseHandle(self.0);
            }
        }
    }
    let _pg = ProcGuard(sei.hProcess);
    let _ = unsafe { WaitForSingleObject(sei.hProcess, 30_000) };
    let mut exit_code = 1u32;
    unsafe {
        let _ = GetExitCodeProcess(sei.hProcess, &mut exit_code);
    }
    if exit_code == 0 {
        Ok(true)
    } else {
        anyhow::bail!("权限修改未成功（退出码 {exit_code}），可能受系统核心保护")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resolves_current_sid_and_builds_icacls_cmd() {
        let sid = current_user_sid_string().expect("current user SID");
        assert!(sid.starts_with("S-1-"));
        let cmd = build_grant_acl_cmd_args(Path::new(r"\\?\C:\PerfLogs"), &sid);
        assert!(cmd.contains("icacls \"C:\\PerfLogs\""));
        assert!(cmd.contains(&format!("*{sid}:(OI)(CI)F")));
        assert!(cmd.contains("takeown /F \"C:\\PerfLogs\""));
    }
}
