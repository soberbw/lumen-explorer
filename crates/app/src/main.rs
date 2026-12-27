#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod bench;
mod commands;
mod dialog_views;
mod dialogs;
mod preview;
mod settings;
mod state;
mod window;

use std::path::PathBuf;

fn main() {
    let _ = env_logger::Builder::from_env(env_logger::Env::default().default_filter_or("warn")).try_init();

    let args: Vec<String> = std::env::args().skip(1).collect();
    if let Some(pos) = args.iter().position(|a| a == "--bench") {
        let keep = args.iter().any(|a| a == "--keep");
        let target = args
            .get(pos + 1)
            .filter(|a| !a.starts_with("--"))
            .map(PathBuf::from)
            .unwrap_or_else(|| std::env::temp_dir().join("lumen_bench_sandbox"));
        if let Err(e) = bench::run_headless_bench(&target, keep) {
            eprintln!("基准测试失败: {e}");
            std::process::exit(1);
        }
        return;
    }

    if lumen_platform::updater::prepare_and_apply_on_startup(&args) {
        return;
    }

    let mut paths: Vec<PathBuf> = Vec::new();
    let mut shell_forward: Vec<String> = Vec::new();
    let mut idx = 0usize;
    while idx < args.len() {
        let a = &args[idx];
        let lower = a.to_ascii_lowercase();
        if a.starts_with("--") {
            idx += 1;
            continue;
        }
        if lower.starts_with("::") || lower.starts_with("shell:") {
            shell_forward.push(a.clone());
            idx += 1;
            continue;
        }
        if lower == "/select," || lower == "/select" {
            if let Some(next) = args.get(idx + 1) {
                let p = PathBuf::from(next.trim_matches('"'));
                if p.exists() {
                    paths.push(p);
                }
                idx += 2;
                continue;
            }
        } else if let Some(rest) = a
            .strip_prefix("/select,")
            .or_else(|| a.strip_prefix("/SELECT,"))
        {
            let p = PathBuf::from(rest.trim_matches('"'));
            if p.exists() {
                paths.push(p);
            }
            idx += 1;
            continue;
        } else if matches!(lower.as_str(), "/e," | "/e" | "/n," | "/n" | "/separate") {
            idx += 1;
            continue;
        }
        let p = PathBuf::from(a);
        if p.exists() {
            paths.push(p);
        }
        idx += 1;
    }

    if !shell_forward.is_empty() && paths.is_empty() {
        let _ = std::process::Command::new("explorer.exe")
            .args(&shell_forward)
            .spawn();
        return;
    }

    window::open_main_window(paths);
}
