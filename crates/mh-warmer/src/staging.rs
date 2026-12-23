//! SCSKiller-style process-identity staging for `--target-exe` / `--exe-name`.
//!
//! Copies `mesh_warmer.exe` to a temporary directory named `<game.exe>` so the
//! GPU driver stores compiled pipelines under the target game's profile name.
//! Never copies `d3d12.dll` into the staging folder and guards against recursion
//! via `--staged`.
//!
//! The copied EXE preserves the PE `D3D12SDKVersion`/`D3D12SDKPath` data
//! exports, and the Agility SDK tree (`<sdk-path>` including
//! `D3D12SDKLayers.dll` when present) is copied recursively next to the child
//! so Debug Layer and Agility behave identically in staged runs.

use std::fs;
use std::path::{Component, Path, PathBuf};
use std::process::Command;
use std::thread;
use std::time::Duration;

use crate::logic::WarmerOptions;

pub fn same_exe_name(a: &str, b: &str) -> bool {
    let na = Path::new(a)
        .file_name()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_else(|| a.to_string());
    let nb = Path::new(b)
        .file_name()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_else(|| b.to_string());
    na.eq_ignore_ascii_case(&nb)
}

/// Resolves the original `exe_dir` when running inside `<orig>\warmer_stage\<pid>\<game.exe>`.
pub fn resolve_default_exe_dir(exe_dir: &Path, staged: bool) -> PathBuf {
    if staged {
        if let Some(stage_parent) = exe_dir.parent() {
            if stage_parent
                .file_name()
                .is_some_and(|n| n.eq_ignore_ascii_case("warmer_stage"))
            {
                if let Some(orig) = stage_parent.parent() {
                    return orig.to_path_buf();
                }
            }
        }
    }
    exe_dir.to_path_buf()
}

fn copy_if_exists(src: &Path, dst_dir: &Path) {
    if src.is_file() {
        if let Some(name) = src.file_name() {
            let _ = fs::copy(src, dst_dir.join(name));
        }
    }
}

fn path_key_abs(p: &Path) -> String {
    let abs = fs::canonicalize(p).unwrap_or_else(|_| {
        if p.is_absolute() {
            p.to_path_buf()
        } else {
            std::env::current_dir().unwrap_or_default().join(p)
        }
    });
    let mut s = abs.to_string_lossy().replace('/', "\\");
    while s.len() > 1 && s.ends_with('\\') {
        if s.len() == 3 && s.as_bytes()[1] == b':' {
            break;
        }
        s.pop();
    }
    s.to_ascii_lowercase()
}

fn is_same_or_inside(child: &Path, parent: &Path) -> bool {
    let c = path_key_abs(child);
    let p = path_key_abs(parent);
    if p.is_empty() {
        return true;
    }
    if c.len() < p.len() || !c.starts_with(&p) {
        return false;
    }
    if c.len() == p.len() || p.ends_with('\\') {
        return true;
    }
    c.as_bytes().get(p.len()) == Some(&b'\\')
}

fn copy_dir_tree_safe(src: &Path, dst: &Path, skip_root: &Path) -> Result<(), String> {
    if is_same_or_inside(src, skip_root) {
        return Ok(());
    }
    fs::create_dir_all(dst).map_err(|e| format!("create_directories {}: {e}", dst.display()))?;
    let rd = fs::read_dir(src).map_err(|e| format!("read_dir {}: {e}", src.display()))?;
    for entry in rd.flatten() {
        let sp = entry.path();
        if is_same_or_inside(&sp, skip_root) {
            continue;
        }
        let dp = dst.join(entry.file_name());
        let ft = entry
            .file_type()
            .map_err(|e| format!("file_type {}: {e}", sp.display()))?;
        if ft.is_dir() {
            copy_dir_tree_safe(&sp, &dp, skip_root)?;
        } else if ft.is_file() {
            if let Some(parent) = dp.parent() {
                fs::create_dir_all(parent)
                    .map_err(|e| format!("create parent {}: {e}", parent.display()))?;
            }
            fs::copy(&sp, &dp)
                .map_err(|e| format!("copy {} -> {}: {e}", sp.display(), dp.display()))?;
        }
    }
    Ok(())
}

fn validate_game_exe_name(raw: &str) -> Result<String, String> {
    let name = Path::new(raw)
        .file_name()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_default();
    if name.is_empty() || name == "." || name == ".." {
        return Err(format!("invalid --target-exe name: '{raw}'"));
    }
    Ok(name)
}

fn validate_relative_sdk_path(sdk_rel: &str) -> Result<PathBuf, String> {
    let p = PathBuf::from(sdk_rel);
    let mut clean = PathBuf::new();
    for comp in p.components() {
        match comp {
            Component::CurDir => {}
            Component::Normal(seg) => clean.push(seg),
            Component::ParentDir | Component::RootDir | Component::Prefix(_) => {
                return Err(format!("invalid --sdk-path for staging: {sdk_rel}"));
            }
        }
    }
    Ok(clean)
}

fn cleanup_stage_dir(stage_dir: &Path) {
    for _ in 0..5 {
        match fs::remove_dir_all(stage_dir) {
            Ok(()) => break,
            Err(_) => {
                if !stage_dir.exists() {
                    break;
                }
                thread::sleep(Duration::from_millis(50));
            }
        }
    }
    if let Some(parent) = stage_dir.parent() {
        if parent
            .file_name()
            .is_some_and(|n| n.eq_ignore_ascii_case("warmer_stage"))
        {
            let _ = fs::remove_dir(parent);
        }
    }
}

/// Copies the current executable as `<game.exe>` and runs it with `--staged`.
pub fn run_staged_child(
    exe_path: &Path,
    exe_dir: &Path,
    opts: &WarmerOptions,
    raw_args: &[String],
) -> i32 {
    let game_name = match validate_game_exe_name(&opts.exe_name) {
        Ok(n) => n,
        Err(e) => {
            eprintln!("mesh_warmer: {e}");
            return 1;
        }
    };
    let pid = std::process::id();
    let primary_stage = exe_dir.join("warmer_stage").join(pid.to_string());
    let mut stage_dir = primary_stage.clone();
    let _ = fs::remove_dir_all(&stage_dir);
    let mut copied = fs::create_dir_all(&stage_dir).is_ok()
        && fs::copy(exe_path, stage_dir.join(&game_name)).is_ok();

    if !copied {
        let _ = fs::remove_dir_all(&stage_dir);
        stage_dir = std::env::temp_dir().join(format!("mesh_hybrid_warmer_stage_{pid}"));
        let _ = fs::remove_dir_all(&stage_dir);
        copied = fs::create_dir_all(&stage_dir).is_ok()
            && fs::copy(exe_path, stage_dir.join(&game_name)).is_ok();
    }
    if !copied {
        eprintln!("mesh_warmer: staging copy failed");
        return 1;
    }

    // Copy optional DXC helpers alongside the staged child (NEVER copy d3d12.dll).
    copy_if_exists(&exe_dir.join("dxcompiler.dll"), &stage_dir);
    copy_if_exists(&exe_dir.join("dxil.dll"), &stage_dir);

    if opts.sdk_version != 0 || !opts.sdk_path.is_empty() {
        let sdk_rel = if opts.sdk_path.is_empty() {
            ".\\D3D12\\"
        } else {
            opts.sdk_path.as_str()
        };
        let rel = match validate_relative_sdk_path(sdk_rel) {
            Ok(r) => r,
            Err(e) => {
                eprintln!("mesh_warmer: {e}");
                cleanup_stage_dir(&stage_dir);
                return 1;
            }
        };
        let src_sdk = exe_dir.join(&rel);
        let src_core = src_sdk.join("D3D12Core.dll");
        if !src_core.is_file() {
            eprintln!(
                "mesh_warmer: Agility SDK requested but D3D12Core.dll not found at '{}'",
                src_core.display()
            );
            cleanup_stage_dir(&stage_dir);
            return 1;
        }
        let dst_sdk = stage_dir.join(&rel);
        if let Err(e) = copy_dir_tree_safe(&src_sdk, &dst_sdk, &stage_dir) {
            eprintln!("mesh_warmer: failed to stage Agility SDK: {e}");
            cleanup_stage_dir(&stage_dir);
            return 1;
        }
    }

    let staged_exe = stage_dir.join(&game_name);
    let status = Command::new(&staged_exe)
        .args(raw_args)
        .arg("--staged")
        .status();

    let exit_code = match status {
        Ok(st) => st.code().unwrap_or(1),
        Err(e) => {
            eprintln!("mesh_warmer: failed to spawn staged child: {e}");
            1
        }
    };

    let keep = opts.keep_stage
        || std::env::var("MESH_HYBRID_KEEP_STAGE")
            .map(|v| !v.is_empty() && v != "0")
            .unwrap_or(false);
    if keep {
        println!(
            "mesh_warmer: staged directory kept: {}",
            stage_dir.display()
        );
    } else {
        cleanup_stage_dir(&stage_dir);
    }
    exit_code
}
