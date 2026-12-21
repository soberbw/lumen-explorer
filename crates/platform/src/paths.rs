use std::path::PathBuf;

pub fn app_data_dir() -> PathBuf {
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            if dir.join("portable.flag").exists() || dir.join("lumen-portable.json").exists() {
                return dir.join("data");
            }
        }
    }
    if let Ok(custom) = std::env::var("LUMEN_PROFILE_DIR") {
        if !custom.trim().is_empty() {
            return PathBuf::from(custom);
        }
    }
    dirs::config_dir()
        .unwrap_or_else(|| PathBuf::from("."))
        .join("Lumen")
}

pub fn local_cache_dir() -> PathBuf {
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            if dir.join("portable.flag").exists() || dir.join("lumen-portable.json").exists() {
                return dir.join("cache");
            }
        }
    }
    if let Ok(custom) = std::env::var("LUMEN_PROFILE_DIR") {
        if !custom.trim().is_empty() {
            return PathBuf::from(custom).join("cache");
        }
    }
    dirs::cache_dir()
        .unwrap_or_else(|| PathBuf::from("."))
        .join("Lumen")
}
