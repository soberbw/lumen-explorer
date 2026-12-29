#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use std::env;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::process::Command;

const LUMEN_EXE_LZMA: &[u8] = include_bytes!("../../../target/release/lumen.exe.lzma");
const LICENSE_TXT: &[u8] = include_bytes!("../../../LICENSE");

#[link(name = "user32")]
unsafe extern "system" {
    fn MessageBoxW(hwnd: isize, text: *const u16, caption: *const u16, utype: u32) -> i32;
}

const MB_OK: u32 = 0x0000_0000;
const MB_OKCANCEL: u32 = 0x0000_0001;
const MB_ICONINFORMATION: u32 = 0x0000_0040;
const MB_ICONERROR: u32 = 0x0000_0010;
const IDOK: i32 = 1;

fn to_wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

fn msg_info(title: &str, body: &str) {
    let t = to_wide(title);
    let b = to_wide(body);
    unsafe {
        MessageBoxW(0, b.as_ptr(), t.as_ptr(), MB_OK | MB_ICONINFORMATION);
    }
}

fn msg_confirm(title: &str, body: &str) -> bool {
    let t = to_wide(title);
    let b = to_wide(body);
    unsafe { MessageBoxW(0, b.as_ptr(), t.as_ptr(), MB_OKCANCEL | MB_ICONINFORMATION) == IDOK }
}

fn msg_err(title: &str, body: &str) {
    let t = to_wide(title);
    let b = to_wide(body);
    unsafe {
        MessageBoxW(0, b.as_ptr(), t.as_ptr(), MB_OK | MB_ICONERROR);
    }
}

fn default_install_dir() -> PathBuf {
    env::var_os("LOCALAPPDATA")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(r"C:\Users\Public"))
        .join("Programs")
        .join("Lumen")
}

fn ps_hidden(script: &str) -> Result<(), String> {
    let status = Command::new("powershell.exe")
        .args(["-NoProfile", "-WindowStyle", "Hidden", "-Command", script])
        .status()
        .map_err(|e| e.to_string())?;
    if status.success() {
        Ok(())
    } else {
        Err(format!("PowerShell exited with {status}"))
    }
}

fn do_install(install_dir: &Path, create_shortcuts: bool, register_uninstall: bool) -> Result<(), String> {
    fs::create_dir_all(install_dir).map_err(|e| e.to_string())?;
    let exe_dst = install_dir.join("lumen.exe");
    let lic_dst = install_dir.join("LICENSE.txt");
    let uninst_dst = install_dir.join("Lumen-Uninstall.exe");

    let mut dec = lzma_rust2::LzmaReader::new_mem_limit(LUMEN_EXE_LZMA, u32::MAX, None)
        .map_err(|e| format!("初始化解压器失败：{e}"))?;
    let mut out = fs::File::create(&exe_dst).map_err(|e| format!("创建 lumen.exe 失败：{e}"))?;
    io::copy(&mut dec, &mut out).map_err(|e| format!("解压写入 lumen.exe 失败：{e}"))?;
    fs::write(&lic_dst, LICENSE_TXT).map_err(|e| format!("写入 LICENSE.txt 失败：{e}"))?;
    if let Ok(self_exe) = env::current_exe() {
        let _ = fs::copy(self_exe, &uninst_dst);
    }

    if create_shortcuts {
        let exe_s = exe_dst.to_string_lossy().replace('\'', "''");
        let work_s = install_dir.to_string_lossy().replace('\'', "''");
        let script = format!(
            "$ws = New-Object -ComObject WScript.Shell; \
             $desk = [Environment]::GetFolderPath('Desktop'); \
             $sm = Join-Path ([Environment]::GetFolderPath('Programs')) 'Lumen.lnk'; \
             foreach ($p in @((Join-Path $desk 'Lumen.lnk'), $sm)) {{ \
               $sc = $ws.CreateShortcut($p); \
               $sc.TargetPath = '{exe_s}'; \
               $sc.WorkingDirectory = '{work_s}'; \
               $sc.Description = 'Lumen 文件资源管理器'; \
               $sc.Save(); \
             }}"
        );
        let _ = ps_hidden(&script);
    }

    if register_uninstall {
        let un_s = uninst_dst.to_string_lossy().replace('\'', "''");
        let dir_s = install_dir.to_string_lossy().replace('\'', "''");
        let exe_s = exe_dst.to_string_lossy().replace('\'', "''");
        let script = format!(
            "$k = 'HKCU:\\Software\\Microsoft\\Windows\\CurrentVersion\\Uninstall\\Lumen'; \
             New-Item -Path $k -Force | Out-Null; \
             Set-ItemProperty -Path $k -Name DisplayName -Value 'Lumen 文件资源管理器'; \
             Set-ItemProperty -Path $k -Name DisplayVersion -Value '0.2.10'; \
             Set-ItemProperty -Path $k -Name Publisher -Value 'Lumen Contributors'; \
             Set-ItemProperty -Path $k -Name InstallLocation -Value '{dir_s}'; \
             Set-ItemProperty -Path $k -Name DisplayIcon -Value '{exe_s}'; \
             Set-ItemProperty -Path $k -Name UninstallString -Value '\"{un_s}\" --uninstall'; \
             Set-ItemProperty -Path $k -Name NoModify -Type DWord -Value 1; \
             Set-ItemProperty -Path $k -Name NoRepair -Type DWord -Value 1"
        );
        let _ = ps_hidden(&script);
    }
    Ok(())
}

fn do_uninstall(install_dir: &Path, remove_shortcuts_and_reg: bool) -> Result<(), String> {
    let _ = fs::remove_file(install_dir.join("lumen.exe"));
    let _ = fs::remove_file(install_dir.join("LICENSE.txt"));
    if remove_shortcuts_and_reg {
        let script = "$desk = Join-Path ([Environment]::GetFolderPath('Desktop')) 'Lumen.lnk'; \
                      $sm = Join-Path ([Environment]::GetFolderPath('Programs')) 'Lumen.lnk'; \
                      Remove-Item $desk,$sm -Force -ErrorAction SilentlyContinue; \
                      Remove-Item 'HKCU:\\Software\\Microsoft\\Windows\\CurrentVersion\\Uninstall\\Lumen' -Recurse -Force -ErrorAction SilentlyContinue";
        let _ = ps_hidden(script);
    }
    Ok(())
}

fn main() {
    let args: Vec<String> = env::args().skip(1).collect();
    let silent = args.iter().any(|a| a == "--silent");
    let uninstall = args.iter().any(|a| a == "--uninstall");
    let no_shortcuts = args.iter().any(|a| a == "--no-shortcuts");
    let no_reg = args.iter().any(|a| a == "--no-registry");

    let mut custom_dir: Option<PathBuf> = None;
    let mut i = 0;
    while i < args.len() {
        if args[i] == "--dir" {
            if let Some(v) = args.get(i + 1) {
                custom_dir = Some(PathBuf::from(v));
                i += 1;
            }
        }
        i += 1;
    }

    let install_dir = custom_dir.unwrap_or_else(default_install_dir);

    if uninstall {
        if !silent
            && !msg_confirm(
                "卸载 Lumen 文件资源管理器",
                &format!("确认从以下目录卸载 Lumen？\n\n{}", install_dir.display()),
            )
        {
            return;
        }
        match do_uninstall(&install_dir, !no_shortcuts && !no_reg) {
            Ok(()) => {
                if !silent {
                    msg_info("卸载完成", "Lumen 已成功卸载（您的个人文件与配置未受影响）。");
                }
            }
            Err(e) => {
                if !silent {
                    msg_err("卸载失败", &e);
                }
                std::process::exit(1);
            }
        }
        return;
    }

    if !silent
        && !msg_confirm(
            "安装 Lumen 文件资源管理器 v0.2.10",
            &format!(
                "将安装轻量级现代文件资源管理器 Lumen 到用户目录：\n\n{}\n\n• 不更改系统默认文件关联或接管 Shell\n• 随时可通过“应用和功能”完全卸载",
                install_dir.display()
            ),
        )
    {
        return;
    }

    match do_install(&install_dir, !no_shortcuts, !no_reg) {
        Ok(()) => {
            if !silent {
                msg_info(
                    "安装完成",
                    &format!("Lumen 已安装至：\n{}\n\n已创建桌面与开始菜单快捷方式。", install_dir.display()),
                );
            }
        }
        Err(e) => {
            if !silent {
                msg_err("安装失败", &e);
            }
            std::process::exit(1);
        }
    }
}
