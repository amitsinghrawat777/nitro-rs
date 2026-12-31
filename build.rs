//! Build script for nitro-rs: generates a multi-size Windows `.ico` (16, 32, 48, 64, 256)
//! directly from `src/branding_icon.rs` and embeds it into `nitro-rs.exe` via Windows SDK `rc.exe`.

#[allow(dead_code)]
mod branding_icon {
    include!("src/branding_icon.rs");
}

use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-changed=src/branding_icon.rs");

    if env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
        return;
    }

    let out_dir = PathBuf::from(env::var("OUT_DIR").expect("OUT_DIR not set"));
    let ico_path = out_dir.join("nitro-rs.ico");
    let rc_path = out_dir.join("nitro-rs.rc");
    let res_path = out_dir.join("nitro-rs.res");

    // 1. Generate multi-size `.ico` (16, 32, 48, 64, 256) from single source of truth.
    let ico_bytes = branding_icon::build_multi_size_ico(&[16, 32, 48, 64, 256]);
    fs::write(&ico_path, &ico_bytes).expect("failed to write generated nitro-rs.ico");

    // 2. Write Win32 resource script with primary icon ID 1 and version metadata.
    let version = env::var("CARGO_PKG_VERSION").unwrap_or_else(|_| "0.5.1".into());
    let parts: Vec<u16> = version
        .split('.')
        .filter_map(|p| p.parse::<u16>().ok())
        .collect();
    let v_maj = parts.first().copied().unwrap_or(0);
    let v_min = parts.get(1).copied().unwrap_or(5);
    let v_pat = parts.get(2).copied().unwrap_or(0);

    let rc_content = format!(
        "1 ICON \"nitro-rs.ico\"\n\
         \n\
         1 VERSIONINFO\n\
         FILEVERSION {v_maj},{v_min},{v_pat},0\n\
         PRODUCTVERSION {v_maj},{v_min},{v_pat},0\n\
         FILEFLAGSMASK 0x3fL\n\
         FILEFLAGS 0x0L\n\
         FILEOS 0x40004L\n\
         FILETYPE 0x1L\n\
         FILESUBTYPE 0x0L\n\
         BEGIN\n\
             BLOCK \"StringFileInfo\"\n\
             BEGIN\n\
                 BLOCK \"040904B0\"\n\
                 BEGIN\n\
                     VALUE \"FileDescription\", \"nitro-rs Hardware Monitor & Fan Controller\\0\"\n\
                     VALUE \"FileVersion\", \"{version}\\0\"\n\
                     VALUE \"InternalName\", \"nitro-rs\\0\"\n\
                     VALUE \"OriginalFilename\", \"nitro-rs.exe\\0\"\n\
                     VALUE \"ProductName\", \"nitro-rs\\0\"\n\
                     VALUE \"ProductVersion\", \"{version}\\0\"\n\
                 END\n\
             END\n\
             BLOCK \"VarFileInfo\"\n\
             BEGIN\n\
                 VALUE \"Translation\", 0x0409, 1200\n\
             END\n\
         END\n"
    );
    fs::write(&rc_path, rc_content).expect("failed to write nitro-rs.rc");

    // 3. Locate Windows SDK `rc.exe` and compile `.rc` -> `.res`.
    let rc_exe = find_rc_exe().expect(
        "Windows SDK rc.exe not found in PATH or Windows Kits\\10\\bin; required to embed exe icon",
    );

    let status = Command::new(&rc_exe)
        .current_dir(&out_dir)
        .args(["/nologo", "/fo", "nitro-rs.res", "nitro-rs.rc"])
        .status()
        .expect("failed to invoke rc.exe");
    assert!(
        status.success(),
        "rc.exe failed with exit status {status} while compiling {}",
        rc_path.display()
    );

    // 4. Link compiled `.res` into the `nitro-rs` binary only (keeps unit tests clean).
    println!("cargo:rustc-link-arg-bin=nitro-rs={}", res_path.display());
}

fn find_rc_exe() -> Option<PathBuf> {
    if let Ok(path_var) = env::var("PATH") {
        for dir in env::split_paths(&path_var) {
            let candidate = dir.join("rc.exe");
            if candidate.is_file() {
                return Some(candidate);
            }
        }
    }

    let arch = match env::var("CARGO_CFG_TARGET_ARCH").as_deref() {
        Ok("x86_64") => "x64",
        Ok("aarch64") => "arm64",
        _ => "x86",
    };

    let kits_roots = [
        PathBuf::from(r"C:\Program Files (x86)\Windows Kits\10\bin"),
        PathBuf::from(r"C:\Program Files\Windows Kits\10\bin"),
    ];

    let mut versions: Vec<PathBuf> = Vec::new();
    for root in &kits_roots {
        if let Ok(entries) = fs::read_dir(root) {
            for entry in entries.flatten() {
                let p = entry.path();
                if p.is_dir() {
                    versions.push(p);
                }
            }
        }
    }
    // Prefer newest SDK version first.
    versions.sort_by(|a, b| b.file_name().cmp(&a.file_name()));

    for ver_dir in &versions {
        let candidate = ver_dir.join(arch).join("rc.exe");
        if candidate.is_file() {
            return Some(candidate);
        }
    }

    // Fallback to x64/x86 in any SDK folder.
    for ver_dir in &versions {
        for fallback_arch in ["x64", "x86"] {
            let candidate = ver_dir.join(fallback_arch).join("rc.exe");
            if candidate.is_file() {
                return Some(candidate);
            }
        }
    }

    let direct = Path::new(r"C:\Program Files (x86)\Windows Kits\10\bin\x64\rc.exe");
    direct.is_file().then(|| direct.to_path_buf())
}
