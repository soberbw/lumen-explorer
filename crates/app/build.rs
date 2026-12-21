use std::path::PathBuf;
use std::process::Command;

fn main() {
    println!("cargo:rerun-if-changed=assets/lumen.rc");
    println!("cargo:rerun-if-changed=assets/lumen.ico");

    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
        return;
    }

    let Some(rc_exe) = find_rc_exe() else {
        return;
    };

    let manifest_dir = PathBuf::from(std::env::var("CARGO_MANIFEST_DIR").unwrap());
    let out_dir = PathBuf::from(std::env::var("OUT_DIR").unwrap());
    let rc_path = manifest_dir.join("assets").join("lumen.rc");
    let res_path = out_dir.join("lumen.res");

    let status = Command::new(rc_exe)
        .arg("/nologo")
        .arg("/fo")
        .arg(&res_path)
        .arg(&rc_path)
        .status();

    if status.is_ok_and(|s| s.success()) {
        println!("cargo:rustc-link-arg-bin=lumen={}", res_path.display());
    }
}

fn find_rc_exe() -> Option<PathBuf> {
    if let Ok(path) = which_rc() {
        return Some(path);
    }
    let kits = PathBuf::from(r"C:\Program Files (x86)\Windows Kits\10\bin");
    let entries = std::fs::read_dir(&kits).ok()?;
    let mut best: Option<PathBuf> = None;
    for ent in entries.flatten() {
        let candidate = ent.path().join("x64").join("rc.exe");
        if candidate.is_file() {
            best = Some(candidate);
        }
    }
    best
}

fn which_rc() -> std::io::Result<PathBuf> {
    let out = Command::new("where.exe").arg("rc.exe").output()?;
    if out.status.success() {
        if let Some(line) = String::from_utf8_lossy(&out.stdout).lines().next() {
            let p = PathBuf::from(line.trim());
            if p.is_file() {
                return Ok(p);
            }
        }
    }
    Err(std::io::Error::from(std::io::ErrorKind::NotFound))
}
