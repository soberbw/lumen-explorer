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

    let paths: Vec<PathBuf> = args
        .into_iter()
        .filter(|a| !a.starts_with("--"))
        .map(PathBuf::from)
        .filter(|p| p.exists())
        .collect();

    window::open_main_window(paths);
}
