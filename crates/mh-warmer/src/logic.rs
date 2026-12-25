//! Pure logic for `mesh_warmer.exe` (no D3D12/DXGI/DXC dependencies).
//!
//! Mirrors `refs/mesh-hybrid-cpp/src/warmer/warmer_logic.{h,cpp}` with `rayon`
//! backing the deterministic parallel job scheduler.

use std::fmt::Write as _;
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::path::{Path, PathBuf};
use std::time::{Instant, SystemTime, UNIX_EPOCH};

use mh_abi::fnv1a64;
use rayon::prelude::*;

pub const HR_FAIL: i32 = 0x8000_4005u32 as i32;
pub const HR_INVALID_ARG: i32 = 0x8007_0057u32 as i32;
pub const HR_FILE_NOT_FOUND: i32 = 0x8007_0002u32 as i32;

// ---------------------------------------------------------------------------
// CLI
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Priority {
    #[default]
    Below = 0,
    Normal = 1,
    Idle = 2,
}

pub const fn priority_name(p: Priority) -> &'static str {
    match p {
        Priority::Normal => "normal",
        Priority::Idle => "idle",
        Priority::Below => "below",
    }
}

/// Maps [`Priority`] to Win32 process priority class constants.
pub const fn priority_class_value(p: Priority) -> u32 {
    match p {
        Priority::Idle => 0x0000_0040,   // IDLE_PRIORITY_CLASS
        Priority::Normal => 0x0000_0020, // NORMAL_PRIORITY_CLASS
        Priority::Below => 0x0000_4000,  // BELOW_NORMAL_PRIORITY_CLASS
    }
}

#[derive(Clone, Debug)]
pub struct WarmerOptions {
    pub registry: String,
    pub cache_root: String,
    pub log_dir: String,
    pub failed_dir: String,
    pub report: String,
    pub threads: i32,
    pub priority: Priority,
    pub exe_name: String,
    pub staged: bool,
    pub shaders_dir: String,
    pub rs_dir: String,
    pub ps_dir: String,
    pub pso_cache: String,
    pub pipeline_lib: String,
    pub commit_timeout_ms: i32,
    pub dry_run: bool,
    pub quiet: bool,
    pub prepare: bool,
    pub emit_sample_rs: bool,
    pub emit_sample_rs_dir: String,
    pub help: bool,
    pub sdk_version: u32,
    pub sdk_path: String,
    pub keep_stage: bool,
    pub d3d12_debug: bool,
    pub d3d12_debug_smoke: bool,
}

impl Default for WarmerOptions {
    fn default() -> Self {
        Self {
            registry: String::new(),
            cache_root: String::new(),
            log_dir: String::new(),
            failed_dir: String::new(),
            report: String::new(),
            threads: 0,
            priority: Priority::Below,
            exe_name: String::new(),
            staged: false,
            shaders_dir: String::new(),
            rs_dir: String::new(),
            ps_dir: String::new(),
            pso_cache: String::new(),
            pipeline_lib: String::new(),
            commit_timeout_ms: 30_000,
            dry_run: false,
            quiet: false,
            prepare: false,
            emit_sample_rs: false,
            emit_sample_rs_dir: String::new(),
            help: false,
            sdk_version: 0,
            sdk_path: String::new(),
            keep_stage: false,
            d3d12_debug: false,
            d3d12_debug_smoke: false,
        }
    }
}

/// Parses the `MESH_HYBRID_WARMER_DEBUG` value: only exactly `"1"` enables the
/// opt-in (parity with C++ `ParseDebugEnvValue`).
pub fn parse_debug_env_value(value: Option<&str>) -> bool {
    value == Some("1")
}

/// Resolves D3D12 Debug Layer opt-in from CLI flag or environment value
/// (parity with C++ `ShouldEnableD3D12Debug`).
pub fn should_enable_d3d12_debug(flag: bool, env_value: Option<&str>) -> bool {
    flag || parse_debug_env_value(env_value)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CliResult {
    Ok = 0,
    Error = 1,
    Help = 2,
}

pub fn usage_text() -> &'static str {
    "mesh_warmer.exe [--registry <path>] [--cache-root|--cache <dir>] [--log-dir <dir>]\n\
     \x20               [--failed-dir <dir>] [--report <path>] [--threads|--jobs|-j N]\n\
     \x20               [--priority normal|below|idle] [--exe-name|--target-exe <game.exe>]\n\
     \x20               [--staged] [--shaders-dir <dir>] [--rs-dir <dir>]\n\
     \x20               [--ps-dir <dir>] [--pso-cache <path>] [--pipeline-lib <path>]\n\
     \x20               [--commit-timeout-ms N] [--dry-run] [--quiet] [--prepare]\n\
     \x20               [--emit-sample-rs <dir>] [--sdk-version N] [--sdk-path <dir>]\n\
     \x20               [--keep-stage] [--d3d12-debug] [--d3d12-debug-smoke]\n"
}

fn parse_signed_i64(s: &str) -> Option<i64> {
    if s.is_empty() {
        return None;
    }
    let bytes = s.as_bytes();
    let (neg, start) = match bytes[0] {
        b'-' => (true, 1),
        b'+' => (false, 1),
        _ => (false, 0),
    };
    if start == bytes.len() {
        return None;
    }
    let mut v: u64 = 0;
    for &b in &bytes[start..] {
        if !b.is_ascii_digit() {
            return None;
        }
        v = v.checked_mul(10)?.checked_add(u64::from(b - b'0'))?;
        if v > 0x7FFF_FFFF_FFFF_FFFF {
            return None;
        }
    }
    Some(if neg { -(v as i64) } else { v as i64 })
}

fn parse_u32(s: &str) -> Option<u32> {
    let v = parse_signed_i64(s)?;
    if (0..=i64::from(u32::MAX)).contains(&v) {
        Some(v as u32)
    } else {
        None
    }
}

/// Parses CLI arguments (excluding `argv[0]`).
pub fn parse_cli(args: &[String]) -> (CliResult, WarmerOptions, String) {
    let mut out = WarmerOptions::default();
    let mut i = 0usize;
    while i < args.len() {
        let a = args[i].as_str();
        let need_value = |idx: &mut usize, name: &str| -> Result<String, String> {
            if *idx + 1 >= args.len() {
                return Err(format!("missing value for {name}"));
            }
            *idx += 1;
            let val = &args[*idx];
            if val.is_empty() {
                return Err(format!("empty value for {name}"));
            }
            Ok(val.clone())
        };
        let res: Result<(), String> = match a {
            "--help" | "-h" => {
                out.help = true;
                Ok(())
            }
            "--registry" => need_value(&mut i, "--registry").map(|v| out.registry = v),
            "--cache-root" | "--cache" => need_value(&mut i, a).map(|v| out.cache_root = v),
            "--log-dir" => need_value(&mut i, "--log-dir").map(|v| out.log_dir = v),
            "--failed-dir" => need_value(&mut i, "--failed-dir").map(|v| out.failed_dir = v),
            "--report" => need_value(&mut i, "--report").map(|v| out.report = v),
            "--threads" | "--jobs" | "-j" => need_value(&mut i, a).and_then(|v| {
                let n = parse_signed_i64(&v)
                    .ok_or_else(|| "invalid --threads value (expected positive integer)".to_string())?;
                if !(1..=1_000_000).contains(&n) {
                    return Err("invalid --threads value (expected positive integer)".to_string());
                }
                out.threads = n as i32;
                Ok(())
            }),
            "--priority" => need_value(&mut i, "--priority").and_then(|v| match v.as_str() {
                "normal" => {
                    out.priority = Priority::Normal;
                    Ok(())
                }
                "below" => {
                    out.priority = Priority::Below;
                    Ok(())
                }
                "idle" => {
                    out.priority = Priority::Idle;
                    Ok(())
                }
                _ => Err("invalid --priority value (expected normal|below|idle)".to_string()),
            }),
            "--exe-name" | "--target-exe" => {
                need_value(&mut i, "--exe-name").map(|v| out.exe_name = v)
            }
            "--staged" => {
                out.staged = true;
                Ok(())
            }
            "--shaders-dir" => need_value(&mut i, "--shaders-dir").map(|v| out.shaders_dir = v),
            "--rs-dir" => need_value(&mut i, "--rs-dir").map(|v| out.rs_dir = v),
            "--ps-dir" => need_value(&mut i, "--ps-dir").map(|v| out.ps_dir = v),
            "--pso-cache" => need_value(&mut i, "--pso-cache").map(|v| out.pso_cache = v),
            "--pipeline-lib" => {
                need_value(&mut i, "--pipeline-lib").map(|v| out.pipeline_lib = v)
            }
            "--commit-timeout-ms" => need_value(&mut i, "--commit-timeout-ms").and_then(|v| {
                let n = parse_signed_i64(&v)
                    .ok_or_else(|| "invalid --commit-timeout-ms value".to_string())?;
                if !(0..=3_600_000).contains(&n) {
                    return Err("invalid --commit-timeout-ms value".to_string());
                }
                out.commit_timeout_ms = n as i32;
                Ok(())
            }),
            "--dry-run" => {
                out.dry_run = true;
                Ok(())
            }
            "--quiet" => {
                out.quiet = true;
                Ok(())
            }
            "--prepare" => {
                out.prepare = true;
                Ok(())
            }
            "--emit-sample-rs" => need_value(&mut i, "--emit-sample-rs").map(|v| {
                out.emit_sample_rs_dir = v;
                out.emit_sample_rs = true;
            }),
            "--sdk-version" => need_value(&mut i, "--sdk-version").and_then(|v| {
                let n = parse_u32(&v).ok_or_else(|| "invalid --sdk-version value".to_string())?;
                out.sdk_version = n;
                Ok(())
            }),
            "--sdk-path" => need_value(&mut i, "--sdk-path").map(|v| out.sdk_path = v),
            "--d3d12-debug" => {
                out.d3d12_debug = true;
                Ok(())
            }
            "--d3d12-debug-smoke" => {
                out.d3d12_debug_smoke = true;
                Ok(())
            }
            "--keep-stage" => {
                out.keep_stage = true;
                Ok(())
            }
            other => Err(format!("unknown option: {other}")),
        };
        if let Err(err) = res {
            return (CliResult::Error, out, err);
        }
        i += 1;
    }
    if out.help {
        return (CliResult::Help, out, String::new());
    }
    (CliResult::Ok, out, String::new())
}

/// Clamps effective worker threads into `[1, 32]`.
pub fn clamp_thread_count(requested: i32, hardware_threads: usize) -> usize {
    let n = if requested > 0 {
        requested as usize
    } else if hardware_threads > 0 {
        hardware_threads
    } else {
        1
    };
    n.clamp(1, 32)
}

// ---------------------------------------------------------------------------
// Formatting / JSON / UTC timestamp
// ---------------------------------------------------------------------------

pub fn format_hex16(v: u64) -> String {
    format!("{v:016x}")
}

pub fn format_hex32(v: u32) -> String {
    format!("{v:08x}")
}

pub fn hash_hex64(v: u64) -> String {
    format!("0x{v:016x}")
}

pub fn json_escape(utf8: &str) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(utf8.len() + 2);
    out.push('"');
    for b in utf8.bytes() {
        match b {
            b'"' => out.push_str("\\\""),
            b'\\' => out.push_str("\\\\"),
            0x08 => out.push_str("\\b"),
            0x0C => out.push_str("\\f"),
            b'\n' => out.push_str("\\n"),
            b'\r' => out.push_str("\\r"),
            b'\t' => out.push_str("\\t"),
            c if c < 0x20 => {
                out.push_str("\\u00");
                out.push(HEX[(c >> 4) as usize] as char);
                out.push(HEX[(c & 15) as usize] as char);
            }
            c => out.push(c as char),
        }
    }
    out.push('"');
    out
}

/// Returns current UTC timestamp in ISO-8601 (`YYYY-MM-DDTHH:MM:SSZ`) without external crates.
pub fn utc_timestamp_iso8601() -> String {
    let secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0);
    let days = secs.div_euclid(86_400);
    let tod = secs.rem_euclid(86_400);
    let hour = tod / 3600;
    let min = (tod % 3600) / 60;
    let sec = tod % 60;

    // Howard Hinnant's civil_from_days algorithm.
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let mut y = yoe as i64 + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    if m <= 2 {
        y += 1;
    }
    format!("{y:04}-{m:02}-{d:02}T{hour:02}:{min:02}:{sec:02}Z")
}

// ---------------------------------------------------------------------------
// Path helpers (Windows semantics)
// ---------------------------------------------------------------------------

pub fn join_path(dir: &str, name: &str) -> String {
    if dir.is_empty() {
        return name.to_string();
    }
    if dir.ends_with('\\') || dir.ends_with('/') {
        format!("{dir}{name}")
    } else {
        format!("{dir}\\{name}")
    }
}

pub fn parent_path(path: &str) -> String {
    let Some(pos) = path.rfind(['\\', '/']) else {
        return String::new();
    };
    if pos == 0 {
        return path[..1].to_string();
    }
    if pos == 2 && path.len() > 2 && path.as_bytes()[1] == b':' {
        return path[..2].to_string();
    }
    path[..pos].to_string()
}

pub fn file_name_of_path(path: &str) -> String {
    match path.rfind(['\\', '/']) {
        Some(pos) => path[pos + 1..].to_string(),
        None => path.to_string(),
    }
}

pub fn remove_extension(name: &str) -> String {
    let slash = name.rfind(['\\', '/']);
    let dot = name.rfind('.');
    match dot {
        Some(d) if slash.is_none_or(|s| d > s) => name[..d].to_string(),
        _ => name.to_string(),
    }
}

fn lexically_normalize_windows(path: &str) -> String {
    let s = path.replace('/', "\\");
    let mut prefix = String::new();
    let mut rest = s.as_str();
    if rest.len() >= 2 && rest.as_bytes()[1] == b':' {
        prefix.push_str(&rest[..2]);
        rest = &rest[2..];
        if rest.starts_with('\\') {
            prefix.push('\\');
            rest = rest.trim_start_matches('\\');
        }
    } else if rest.starts_with("\\\\") {
        prefix.push_str("\\\\");
        rest = rest.trim_start_matches('\\');
    } else if rest.starts_with('\\') {
        prefix.push('\\');
        rest = rest.trim_start_matches('\\');
    }

    let is_abs = prefix.ends_with('\\');
    let mut parts: Vec<&str> = Vec::new();
    for seg in rest.split('\\') {
        if seg.is_empty() || seg == "." {
            continue;
        }
        if seg == ".." {
            if let Some(&last) = parts.last() {
                if last != ".." {
                    parts.pop();
                    continue;
                }
            }
            if !is_abs {
                parts.push("..");
            }
        } else {
            parts.push(seg);
        }
    }

    let mut out = String::with_capacity(s.len());
    out.push_str(&prefix);
    out.push_str(&parts.join("\\"));
    while out.len() > 1 && out.ends_with('\\') {
        if out.len() == 3 && out.as_bytes()[1] == b':' {
            break;
        }
        out.pop();
    }
    out
}

fn add_candidate(v: &mut Vec<String>, p: String) {
    if p.is_empty() {
        return;
    }
    let key = lexically_normalize_windows(&p);
    if v.iter()
        .any(|e| lexically_normalize_windows(e).eq_ignore_ascii_case(&key))
    {
        return;
    }
    v.push(p);
}

fn join3(a: &str, b: &str, c: &str) -> String {
    join_path(&join_path(a, b), c)
}

fn add_rels_under(out: &mut Vec<String>, base: &str, rel_dirs: &[&str]) {
    if base.is_empty() {
        return;
    }
    for rel in rel_dirs {
        let mut p = base.to_string();
        for part in rel.split('\\') {
            if !part.is_empty() {
                p = join_path(&p, part);
            }
        }
        add_candidate(out, p);
    }
}

fn add_ancestor_candidates(out: &mut Vec<String>, base: &str, rel_dirs: &[&str]) {
    let mut anc = parent_path(base);
    for _ in 0..4 {
        if anc.is_empty() {
            break;
        }
        add_rels_under(out, &anc, rel_dirs);
        let next = parent_path(&anc);
        if next.is_empty() || next.eq_ignore_ascii_case(&anc) {
            break;
        }
        anc = next;
    }
}

// ---------------------------------------------------------------------------
// Bundle discovery
// ---------------------------------------------------------------------------

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DiscoveredBundle {
    pub dir_path: PathBuf,
    pub dir_name: String,
    pub layout_hash: u64,
    /// Directory-name parity: `true` for `<layout16>`, `false` for
    /// `<layout16>_np`. A `<layout16>` directory may contain a legacy
    /// non-packed bundle (LINE / no compressible attributes with PACKED_ATTR
    /// on); the effective parity comes from `meta.fallback.flags`.
    pub packed_attr: bool,
    pub name_valid: bool,
}

/// Parses an exact 16-hex-digit layout hash directory name.
pub fn parse_layout_hash_dir_name(name: &str) -> Option<u64> {
    if name.len() != 16 || !name.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    u64::from_str_radix(name, 16).ok()
}

/// Parses `<layout16>` (packed) or `<layout16>_np` (non-packed) bundle dirs.
pub fn parse_bundle_dir_name(name: &str) -> Option<(u64, bool)> {
    if let Some(base) = name.strip_suffix("_np") {
        parse_layout_hash_dir_name(base).map(|h| (h, false))
    } else {
        parse_layout_hash_dir_name(name).map(|h| (h, true))
    }
}

/// Scans `<cache_root>/<DXIL_CODEGEN_REV>/<layout_hash_hex16>/` (directories
/// only), sorted deterministically by directory name. The versioned
/// subdirectory is resolved with `mh_abi::dxil_cache_dir`, exactly like
/// `d3d12.dll` and `mesh_warmer` bundle writers.
pub fn discover_bundles(cache_root: &str) -> Vec<DiscoveredBundle> {
    if cache_root.is_empty() {
        return Vec::new();
    }
    let base = mh_abi::dxil_cache_dir(Path::new(cache_root));
    let Ok(rd) = std::fs::read_dir(&base) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for entry in rd.flatten() {
        let Ok(ft) = entry.file_type() else {
            continue;
        };
        if !ft.is_dir() {
            continue;
        }
        let path = entry.path();
        let dir_name = entry.file_name().to_string_lossy().into_owned();
        let parsed = parse_bundle_dir_name(&dir_name);
        out.push(DiscoveredBundle {
            dir_path: path,
            dir_name,
            layout_hash: parsed.map(|(h, _)| h).unwrap_or(0),
            packed_attr: parsed.map(|(_, p)| p).unwrap_or(false),
            name_valid: parsed.is_some(),
        });
    }
    out.sort_by(|a, b| a.dir_name.cmp(&b.dir_name));
    out
}

// ---------------------------------------------------------------------------
// Auto-discovery for registry, cache root, and sidecar directories
// ---------------------------------------------------------------------------

pub fn build_registry_candidates(log_dir: &str, exe_dir: &str, cwd: &str) -> Vec<String> {
    let mut out = Vec::new();
    if !log_dir.is_empty() {
        add_candidate(&mut out, join_path(log_dir, "mesh_registry.bin"));
    }
    if !exe_dir.is_empty() {
        add_candidate(&mut out, join_path(exe_dir, "mesh_registry.bin"));
        add_candidate(&mut out, join3(exe_dir, "logs", "mesh_registry.bin"));
    }
    if !cwd.is_empty() {
        add_candidate(&mut out, join3(cwd, "logs", "mesh_registry.bin"));
        add_candidate(&mut out, join_path(cwd, "mesh_registry.bin"));
        add_candidate(&mut out, join3(cwd, "warm_sample\\reg", "mesh_registry.bin"));
        add_candidate(
            &mut out,
            join3(&join_path(cwd, "build\\warm_sample"), "reg", "mesh_registry.bin"),
        );
    }
    let rels = [
        "logs\\mesh_registry.bin",
        "mesh_registry.bin",
        "warm_sample\\reg\\mesh_registry.bin",
        "build\\warm_sample\\reg\\mesh_registry.bin",
    ];
    if !cwd.is_empty() {
        add_ancestor_candidates(&mut out, cwd, &rels);
    }
    if !exe_dir.is_empty() {
        add_ancestor_candidates(&mut out, exe_dir, &rels);
    }
    out
}

pub fn discover_registry_path(candidates: &[String]) -> (String, bool) {
    for c in candidates {
        if Path::new(c).is_file() {
            return (c.clone(), true);
        }
    }
    (candidates.first().cloned().unwrap_or_default(), false)
}

pub fn build_cache_root_candidates(exe_dir: &str, cwd: &str) -> Vec<String> {
    let mut out = Vec::new();
    if !exe_dir.is_empty() {
        add_candidate(&mut out, join3(exe_dir, "cache", "translated"));
    }
    if !cwd.is_empty() {
        add_candidate(&mut out, join3(cwd, "cache", "translated"));
        add_candidate(
            &mut out,
            join3(&join_path(cwd, "build\\warm_sample"), "cache", "translated"),
        );
    }
    let rels = ["cache\\translated"];
    if !cwd.is_empty() {
        add_ancestor_candidates(&mut out, cwd, &rels);
    }
    if !exe_dir.is_empty() {
        add_ancestor_candidates(&mut out, exe_dir, &rels);
    }
    out
}

pub fn discover_cache_root(candidates: &[String]) -> (String, bool) {
    for c in candidates {
        if !Path::new(c).is_dir() {
            continue;
        }
        if !discover_bundles(c).is_empty() {
            return (c.clone(), true);
        }
    }
    (candidates.first().cloned().unwrap_or_default(), false)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SidecarDirKind {
    RootSignature = 0,
    Shaders = 1,
}

pub fn build_sidecar_dir_candidates(
    kind: SidecarDirKind,
    explicit_dirs: &[String],
    registry_path: &str,
    cache_root: &str,
    log_dir: &str,
    exe_dir: &str,
    cwd: &str,
) -> Vec<String> {
    let mut out = Vec::new();
    let sub = match kind {
        SidecarDirKind::RootSignature => "rs",
        SidecarDirKind::Shaders => "shaders",
    };
    for d in explicit_dirs {
        add_candidate(&mut out, d.clone());
    }
    if !log_dir.is_empty() {
        add_candidate(&mut out, join_path(log_dir, sub));
    }
    if !registry_path.is_empty() {
        let reg_dir = parent_path(registry_path);
        if !reg_dir.is_empty() {
            add_candidate(&mut out, join_path(&reg_dir, sub));
            if file_name_of_path(&reg_dir).eq_ignore_ascii_case("reg") {
                let reg_parent = parent_path(&reg_dir);
                if !reg_parent.is_empty() {
                    add_candidate(&mut out, join_path(&reg_parent, sub));
                }
            }
        }
    }
    if !cache_root.is_empty() {
        let parent = parent_path(cache_root);
        if !parent.is_empty() {
            add_candidate(&mut out, join_path(&parent, sub));
            let grand = parent_path(&parent);
            if !grand.is_empty() {
                add_candidate(&mut out, join_path(&grand, sub));
            }
        }
    }
    let rels: &[&str] = match kind {
        SidecarDirKind::RootSignature => &["rs", "warm_sample\\rs", "build\\warm_sample\\rs"],
        SidecarDirKind::Shaders => &[
            "shaders",
            "warm_sample\\shaders",
            "build\\warm_sample\\shaders",
        ],
    };
    if !cwd.is_empty() {
        add_rels_under(&mut out, cwd, rels);
        add_ancestor_candidates(&mut out, cwd, rels);
    }
    if !exe_dir.is_empty() {
        add_candidate(&mut out, join_path(exe_dir, sub));
        add_ancestor_candidates(&mut out, exe_dir, rels);
    }
    out
}

pub fn registry_failure_file_name(registry_path: &str, reason: &str) -> String {
    let key = if !registry_path.is_empty() {
        registry_path
    } else if !reason.is_empty() {
        reason
    } else {
        "unknown_registry"
    };
    let h = fnv1a64(key.as_bytes());
    format!("unknown_registry_{h:016x}.json")
}

pub fn build_registry_failure_json(
    hresult: i32,
    reason: &str,
    searched: &[String],
    registry_path: &str,
) -> String {
    let hr_hex = format!("0x{}", format_hex32(hresult as u32));
    let mut s = String::with_capacity(512);
    let mut first = true;
    s.push('{');
    add_field(&mut s, &mut first, "type", &json_escape("mesh_warmer_registry_failed"));
    add_field(&mut s, &mut first, "hresult", &json_escape(&hr_hex));
    add_field(&mut s, &mut first, "hr", &json_escape(&hr_hex));
    add_field(&mut s, &mut first, "reason", &json_escape(reason));
    add_field(&mut s, &mut first, "source", &json_escape("mesh_warmer"));
    add_field(&mut s, &mut first, "layout_hash", "null");
    add_field(&mut s, &mut first, "root_sig_hash", "null");
    add_field(&mut s, &mut first, "flags", "null");
    add_field(&mut s, &mut first, "mesh_group_id", "null");
    add_field(&mut s, &mut first, "ms_hash", "null");
    add_field(&mut s, &mut first, "ps_hash", "null");
    add_field(&mut s, &mut first, "as_hash", "null");
    add_field(&mut s, &mut first, "stage", &json_escape("registry"));
    add_field(&mut s, &mut first, "variant", &json_escape(""));
    add_field(&mut s, &mut first, "ps_source", &json_escape("none"));
    add_field(&mut s, &mut first, "root_sig_source", &json_escape("none"));
    if !registry_path.is_empty() {
        add_field(&mut s, &mut first, "registry", &json_escape(registry_path));
    }
    let mut arr = String::from("[");
    for (i, p) in searched.iter().enumerate() {
        if i > 0 {
            arr.push(',');
        }
        arr.push_str(&json_escape(p));
    }
    arr.push(']');
    add_field(&mut s, &mut first, "searched", &arr);
    s.push_str("}\n");
    s
}

// ---------------------------------------------------------------------------
// Bundle summary & job planning (6 stages)
// ---------------------------------------------------------------------------

#[derive(Clone, Debug, Default)]
pub struct BundleSummary {
    pub valid: bool,
    pub layout_hash: u64,
    pub mesh_group_id: u64,
    pub ms_hash: u64,
    pub ps_hash: u64,
    pub as_hash: u64,
    pub root_sig_hash: u64,
    pub flags: u32,
    pub fast_available: bool,
    pub fallback_available: bool,
    pub fast_cs_size: u32,
    pub fast_vs_size: u32,
    pub fallback_cs_size: u32,
    pub fallback_vs_size: u32,
    pub as_cs_size: u32,
    pub tier0_vs_size: u32,
    pub dir_name: String,
    pub invalid_reason: String,
}

#[repr(u32)]
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum JobStage {
    CsFast = 0,
    CsFallback = 1,
    VsFast = 2,
    VsFallback = 3,
    AsCs = 4,
    VsTier0 = 5,
}

pub const fn stage_name(s: JobStage) -> &'static str {
    match s {
        JobStage::CsFast => "cs_fast",
        JobStage::CsFallback => "cs_fallback",
        JobStage::VsFast => "vs_fast",
        JobStage::VsFallback => "vs_fallback",
        JobStage::AsCs => "as_cs",
        JobStage::VsTier0 => "vs_tier0",
    }
}

pub const fn stage_variant(s: JobStage) -> &'static str {
    match s {
        JobStage::CsFast | JobStage::VsFast => "fast",
        JobStage::CsFallback | JobStage::VsFallback | JobStage::AsCs => "fallback",
        JobStage::VsTier0 => "tier0",
    }
}

pub const fn is_graphics_stage(s: JobStage) -> bool {
    matches!(s, JobStage::VsFast | JobStage::VsFallback | JobStage::VsTier0)
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PlannedJob {
    pub bundle_index: usize,
    pub layout_hash: u64,
    pub mesh_group_id: u64,
    pub ms_hash: u64,
    pub ps_hash: u64,
    pub as_hash: u64,
    pub root_sig_hash: u64,
    pub stage: JobStage,
}

impl PlannedJob {
    pub const fn stage_name(&self) -> &'static str {
        stage_name(self.stage)
    }
    pub const fn variant_name(&self) -> &'static str {
        stage_variant(self.stage)
    }
}

/// Deterministic plan per valid bundle: `CsFast`, `CsFallback`, `AsCs`, `VsFast`, `VsFallback`, `VsTier0`.
pub fn plan_bundle_jobs(b: &BundleSummary, bundle_index: usize) -> Vec<PlannedJob> {
    if !b.valid {
        return Vec::new();
    }
    let mut out = Vec::new();
    let mut push = |stage: JobStage| {
        out.push(PlannedJob {
            bundle_index,
            layout_hash: b.layout_hash,
            mesh_group_id: b.mesh_group_id,
            ms_hash: b.ms_hash,
            ps_hash: b.ps_hash,
            as_hash: b.as_hash,
            root_sig_hash: b.root_sig_hash,
            stage,
        });
    };
    if b.fast_available && b.fast_cs_size > 0 {
        push(JobStage::CsFast);
    }
    if b.fallback_available && b.fallback_cs_size > 0 {
        push(JobStage::CsFallback);
    }
    if b.as_cs_size > 0 {
        push(JobStage::AsCs);
    }
    if b.fast_available && b.fast_vs_size > 0 {
        push(JobStage::VsFast);
    }
    if b.fallback_available && b.fallback_vs_size > 0 {
        push(JobStage::VsFallback);
    }
    if b.tier0_vs_size > 0 {
        push(JobStage::VsTier0);
    }
    out
}

pub fn plan_all_jobs(bundles: &[BundleSummary]) -> Vec<PlannedJob> {
    let mut out = Vec::new();
    for (i, b) in bundles.iter().enumerate() {
        out.extend(plan_bundle_jobs(b, i));
    }
    out
}

// ---------------------------------------------------------------------------
// Deterministic parallel scheduler (`rayon`)
// ---------------------------------------------------------------------------

#[derive(Clone, Debug)]
pub struct JobOutcome {
    pub ok: bool,
    pub hresult: i32,
    pub reason: String,
    pub ps_source: String,
    pub root_sig_source: String,
    pub minimal_retry: bool,
    pub time_ms: u64,
}

impl Default for JobOutcome {
    fn default() -> Self {
        Self {
            ok: false,
            hresult: HR_FAIL,
            reason: String::new(),
            ps_source: "none".to_string(),
            root_sig_source: "minimal".to_string(),
            minimal_retry: false,
            time_ms: 0,
        }
    }
}

/// Runs `jobs` in parallel using a `rayon` thread pool capped at `threads.max(1).min(jobs.len())`.
///
/// Always returns outcomes in the exact input order of `jobs`. Panics inside `f`
/// are caught and turned into `HR_FAIL` with `reason = "exception"`.
pub fn run_jobs_parallel<F>(jobs: &[PlannedJob], threads: usize, f: F) -> (Vec<JobOutcome>, u64)
where
    F: Fn(&PlannedJob) -> JobOutcome + Sync,
{
    if jobs.is_empty() {
        return (Vec::new(), 0);
    }
    let n = threads.max(1).min(jobs.len());
    let t0 = Instant::now();
    let run_one = |job: &PlannedJob| -> JobOutcome {
        let s = Instant::now();
        let mut o = match catch_unwind(AssertUnwindSafe(|| f(job))) {
            Ok(res) => res,
            Err(_) => JobOutcome {
                ok: false,
                hresult: HR_FAIL,
                reason: "exception".to_string(),
                ..JobOutcome::default()
            },
        };
        o.time_ms = s.elapsed().as_millis() as u64;
        o
    };

    let outcomes = if n <= 1 {
        jobs.iter().map(run_one).collect()
    } else {
        match rayon::ThreadPoolBuilder::new().num_threads(n).build() {
            Ok(pool) => pool.install(|| jobs.par_iter().map(run_one).collect()),
            Err(_) => jobs.iter().map(run_one).collect(),
        }
    };
    (outcomes, t0.elapsed().as_millis() as u64)
}

// ---------------------------------------------------------------------------
// Failures & deterministic report JSON
// ---------------------------------------------------------------------------

pub fn failure_file_name(mesh_group_id: u64, ms_hash64: u64) -> String {
    if mesh_group_id != 0 {
        format!("{mesh_group_id}_{ms_hash64:016x}.json")
    } else {
        format!("unknown_{ms_hash64:016x}.json")
    }
}

#[derive(Clone, Debug)]
pub struct FailureRecord {
    pub layout_hash: u64,
    pub root_sig_hash: u64,
    pub flags: u32,
    pub mesh_group_id: u64,
    pub ms_hash: u64,
    pub ps_hash: u64,
    pub as_hash: u64,
    pub reason: String,
    pub source: String,
    pub stage: String,
    pub variant: String,
    pub ps_source: String,
    pub root_sig_source: String,
    pub hresult: i32,
}

impl Default for FailureRecord {
    fn default() -> Self {
        Self {
            layout_hash: 0,
            root_sig_hash: 0,
            flags: 0,
            mesh_group_id: 0,
            ms_hash: 0,
            ps_hash: 0,
            as_hash: 0,
            reason: "create_failed".to_string(),
            source: "mesh_warmer".to_string(),
            stage: String::new(),
            variant: String::new(),
            ps_source: "none".to_string(),
            root_sig_source: "none".to_string(),
            hresult: HR_FAIL,
        }
    }
}

pub fn build_failure_json(r: &FailureRecord) -> String {
    let hr_hex = format!("0x{}", format_hex32(r.hresult as u32));
    let mut s = String::with_capacity(512);
    let mut first = true;
    s.push('{');
    add_field(&mut s, &mut first, "type", &json_escape("mesh_warmer_pso_failed"));
    add_field(&mut s, &mut first, "hresult", &json_escape(&hr_hex));
    add_field(&mut s, &mut first, "hr", &json_escape(&hr_hex));
    add_field(&mut s, &mut first, "reason", &json_escape(&r.reason));
    add_field(&mut s, &mut first, "source", &json_escape(&r.source));
    add_field(
        &mut s,
        &mut first,
        "layout_hash",
        &json_escape(&hash_hex64(r.layout_hash)),
    );
    add_field(
        &mut s,
        &mut first,
        "root_sig_hash",
        &json_escape(&hash_hex64(r.root_sig_hash)),
    );
    add_field(&mut s, &mut first, "flags", &r.flags.to_string());
    add_field(
        &mut s,
        &mut first,
        "mesh_group_id",
        &r.mesh_group_id.to_string(),
    );
    add_field(
        &mut s,
        &mut first,
        "ms_hash",
        &json_escape(&hash_hex64(r.ms_hash)),
    );
    add_field(
        &mut s,
        &mut first,
        "ps_hash",
        &json_escape(&hash_hex64(r.ps_hash)),
    );
    add_field(
        &mut s,
        &mut first,
        "as_hash",
        &json_escape(&hash_hex64(r.as_hash)),
    );
    add_field(&mut s, &mut first, "stage", &json_escape(&r.stage));
    add_field(&mut s, &mut first, "variant", &json_escape(&r.variant));
    add_field(&mut s, &mut first, "ps_source", &json_escape(&r.ps_source));
    add_field(
        &mut s,
        &mut first,
        "root_sig_source",
        &json_escape(&r.root_sig_source),
    );
    s.push_str("}\n");
    s
}

#[derive(Clone, Debug)]
pub struct ReportFailedEntry {
    pub mesh_group_id: u64,
    pub layout_hash: u64,
    pub root_sig_hash: u64,
    pub ms_hash: u64,
    pub ps_hash: u64,
    pub as_hash: u64,
    pub flags: u32,
    pub hresult: i32,
    pub stage: String,
    pub variant: String,
    pub ps_source: String,
    pub root_sig_source: String,
    pub reason: String,
    pub source: String,
    pub file: String,
}

impl Default for ReportFailedEntry {
    fn default() -> Self {
        Self {
            mesh_group_id: 0,
            layout_hash: 0,
            root_sig_hash: 0,
            ms_hash: 0,
            ps_hash: 0,
            as_hash: 0,
            flags: 0,
            hresult: HR_FAIL,
            stage: String::new(),
            variant: String::new(),
            ps_source: "none".to_string(),
            root_sig_source: "none".to_string(),
            reason: String::new(),
            source: "mesh_warmer".to_string(),
            file: String::new(),
        }
    }
}

#[derive(Clone, Debug)]
pub struct ReportJobEntry {
    pub layout_hash: u64,
    pub mesh_group_id: u64,
    pub hresult: i32,
    pub time_ms: u64,
    pub stage: String,
    pub variant: String,
    pub state: String,
    pub reason: String,
    pub ps_source: String,
    pub root_sig_source: String,
    pub minimal_retry: bool,
}

impl Default for ReportJobEntry {
    fn default() -> Self {
        Self {
            layout_hash: 0,
            mesh_group_id: 0,
            hresult: 0,
            time_ms: 0,
            stage: String::new(),
            variant: String::new(),
            state: String::new(),
            reason: String::new(),
            ps_source: "none".to_string(),
            root_sig_source: "minimal".to_string(),
            minimal_retry: false,
        }
    }
}

#[derive(Clone, Debug)]
pub struct WarmerReport {
    pub timestamp_utc: String,
    pub exe_name: String,
    pub registry: String,
    pub cache_root: String,
    pub failed_dir: String,
    pub priority: String,
    pub commit_status: String,
    pub adapter: String,
    pub warning: String,
    pub fatal_error: String,
    pub fatal_hresult: String,
    pub registry_candidates: Vec<String>,
    pub rs_dirs: Vec<String>,
    pub ps_dirs: Vec<String>,
    pub dry_run: bool,
    pub registry_loaded: bool,
    pub priority_applied: bool,
    pub priority_error: String,
    pub threads: u32,
    pub bundles_total: u32,
    pub bundles_valid: u32,
    pub bundles_invalid: u32,
    pub psos_total: u32,
    pub psos_compiled: u32,
    pub psos_failed: u32,
    pub prepare_converted: u32,
    pub prepare_failed: u32,
    pub pso_cache_path: String,
    pub pso_cache_written: bool,
    pub pso_cache_entries: u32,
    pub pso_cache_error: String,
    pub pipeline_lib_path: String,
    pub pipeline_lib_written: bool,
    pub pipeline_lib_entries: u32,
    pub pipeline_lib_bytes: u64,
    pub pipeline_lib_error: String,
    pub d3d12_core_path: String,
    pub d3d12_core_version: String,
    pub d3d12_debug: bool,
    pub d3d12_debug_layer: bool,
    pub d3d12_debug_status: String,
    pub d3d12_debug_messages: Vec<String>,
    pub d3d12_infoqueue_errors: u32,
    pub d3d12_infoqueue_warnings: u32,
    pub d3d12_infoqueue_messages: u32,
    pub d3d12_sdk_status: String,
    pub total_time_ms: u64,
    pub failed: Vec<ReportFailedEntry>,
    pub jobs: Vec<ReportJobEntry>,
}

impl Default for WarmerReport {
    fn default() -> Self {
        Self {
            timestamp_utc: String::new(),
            exe_name: String::new(),
            registry: String::new(),
            cache_root: String::new(),
            failed_dir: String::new(),
            priority: "below".to_string(),
            commit_status: "not_run".to_string(),
            adapter: "unknown".to_string(),
            warning: String::new(),
            fatal_error: String::new(),
            fatal_hresult: String::new(),
            registry_candidates: Vec::new(),
            rs_dirs: Vec::new(),
            ps_dirs: Vec::new(),
            dry_run: false,
            registry_loaded: false,
            priority_applied: false,
            priority_error: String::new(),
            threads: 0,
            bundles_total: 0,
            bundles_valid: 0,
            bundles_invalid: 0,
            psos_total: 0,
            psos_compiled: 0,
            psos_failed: 0,
            prepare_converted: 0,
            prepare_failed: 0,
            pso_cache_path: String::new(),
            pso_cache_written: false,
            pso_cache_entries: 0,
            pso_cache_error: String::new(),
            pipeline_lib_path: String::new(),
            pipeline_lib_written: false,
            pipeline_lib_entries: 0,
            pipeline_lib_bytes: 0,
            pipeline_lib_error: String::new(),
            d3d12_core_path: String::new(),
            d3d12_core_version: String::new(),
            d3d12_debug: false,
            d3d12_debug_layer: false,
            d3d12_debug_status: String::new(),
            d3d12_debug_messages: Vec::new(),
            d3d12_infoqueue_errors: 0,
            d3d12_infoqueue_warnings: 0,
            d3d12_infoqueue_messages: 0,
            d3d12_sdk_status: String::new(),
            total_time_ms: 0,
            failed: Vec::new(),
            jobs: Vec::new(),
        }
    }
}

fn add_field(obj: &mut String, first: &mut bool, key: &str, raw: &str) {
    if !*first {
        obj.push(',');
    }
    *first = false;
    obj.push('"');
    obj.push_str(key);
    obj.push_str("\":");
    obj.push_str(raw);
}

fn jbool(b: bool) -> &'static str {
    if b { "true" } else { "false" }
}

fn format_str_array(items: &[String]) -> String {
    let mut arr = String::from("[");
    for (i, it) in items.iter().enumerate() {
        if i > 0 {
            arr.push(',');
        }
        arr.push_str(&json_escape(it));
    }
    arr.push(']');
    arr
}

/// Builds deterministic report JSON with alphabetically sorted object keys.
pub fn build_report_json(r: &WarmerReport) -> String {
    let mut s = String::with_capacity(2048 + r.jobs.len() * 256 + r.failed.len() * 256);
    let mut first = true;
    s.push('{');
    add_field(&mut s, &mut first, "adapter", &json_escape(&r.adapter));
    add_field(&mut s, &mut first, "bundles_invalid", &r.bundles_invalid.to_string());
    add_field(&mut s, &mut first, "bundles_total", &r.bundles_total.to_string());
    add_field(&mut s, &mut first, "bundles_valid", &r.bundles_valid.to_string());
    add_field(&mut s, &mut first, "cache_root", &json_escape(&r.cache_root));
    add_field(&mut s, &mut first, "commit_status", &json_escape(&r.commit_status));
    add_field(&mut s, &mut first, "d3d12_core_path", &json_escape(&r.d3d12_core_path));
    add_field(&mut s, &mut first, "d3d12_core_version", &json_escape(&r.d3d12_core_version));
    add_field(&mut s, &mut first, "d3d12_debug", jbool(r.d3d12_debug));
    add_field(&mut s, &mut first, "d3d12_debug_layer", jbool(r.d3d12_debug_layer));
    add_field(
        &mut s,
        &mut first,
        "d3d12_debug_messages",
        &format_str_array(&r.d3d12_debug_messages),
    );
    add_field(&mut s, &mut first, "d3d12_debug_status", &json_escape(&r.d3d12_debug_status));
    add_field(
        &mut s,
        &mut first,
        "d3d12_infoqueue_errors",
        &r.d3d12_infoqueue_errors.to_string(),
    );
    add_field(
        &mut s,
        &mut first,
        "d3d12_infoqueue_messages",
        &r.d3d12_infoqueue_messages.to_string(),
    );
    add_field(
        &mut s,
        &mut first,
        "d3d12_infoqueue_warnings",
        &r.d3d12_infoqueue_warnings.to_string(),
    );
    add_field(&mut s, &mut first, "d3d12_sdk_status", &json_escape(&r.d3d12_sdk_status));
    add_field(&mut s, &mut first, "dry_run", jbool(r.dry_run));
    add_field(&mut s, &mut first, "exe_name", &json_escape(&r.exe_name));

    let mut failed_arr = String::from("[");
    for (i, f) in r.failed.iter().enumerate() {
        if i > 0 {
            failed_arr.push(',');
        }
        let mut o = String::new();
        let mut of = true;
        o.push('{');
        add_field(&mut o, &mut of, "as_hash", &json_escape(&hash_hex64(f.as_hash)));
        add_field(&mut o, &mut of, "file", &json_escape(&f.file));
        add_field(&mut o, &mut of, "flags", &f.flags.to_string());
        let _ = write!(&mut o, ",\"hresult\":\"0x{:08x}\"", f.hresult as u32);
        add_field(&mut o, &mut of, "layout_hash", &json_escape(&hash_hex64(f.layout_hash)));
        add_field(&mut o, &mut of, "mesh_group_id", &f.mesh_group_id.to_string());
        add_field(&mut o, &mut of, "ms_hash", &json_escape(&hash_hex64(f.ms_hash)));
        add_field(&mut o, &mut of, "ps_hash", &json_escape(&hash_hex64(f.ps_hash)));
        add_field(&mut o, &mut of, "ps_source", &json_escape(&f.ps_source));
        add_field(&mut o, &mut of, "reason", &json_escape(&f.reason));
        add_field(&mut o, &mut of, "root_sig_hash", &json_escape(&hash_hex64(f.root_sig_hash)));
        add_field(&mut o, &mut of, "root_sig_source", &json_escape(&f.root_sig_source));
        add_field(&mut o, &mut of, "source", &json_escape(&f.source));
        add_field(&mut o, &mut of, "stage", &json_escape(&f.stage));
        add_field(&mut o, &mut of, "variant", &json_escape(&f.variant));
        o.push('}');
        failed_arr.push_str(&o);
    }
    failed_arr.push(']');
    add_field(&mut s, &mut first, "failed", &failed_arr);

    add_field(&mut s, &mut first, "failed_dir", &json_escape(&r.failed_dir));
    if !r.fatal_error.is_empty() {
        add_field(&mut s, &mut first, "fatal_error", &json_escape(&r.fatal_error));
    }
    if !r.fatal_hresult.is_empty() {
        add_field(&mut s, &mut first, "fatal_hresult", &json_escape(&r.fatal_hresult));
    }

    let mut jobs_arr = String::from("[");
    for (i, j) in r.jobs.iter().enumerate() {
        if i > 0 {
            jobs_arr.push(',');
        }
        let mut o = String::new();
        let mut of = true;
        o.push('{');
        add_field(
            &mut o,
            &mut of,
            "hresult",
            &json_escape(&format!("0x{:08x}", j.hresult as u32)),
        );
        add_field(&mut o, &mut of, "layout_hash", &json_escape(&hash_hex64(j.layout_hash)));
        add_field(&mut o, &mut of, "mesh_group_id", &j.mesh_group_id.to_string());
        add_field(&mut o, &mut of, "minimal_retry", jbool(j.minimal_retry));
        add_field(&mut o, &mut of, "ps_source", &json_escape(&j.ps_source));
        add_field(&mut o, &mut of, "reason", &json_escape(&j.reason));
        add_field(&mut o, &mut of, "root_sig_source", &json_escape(&j.root_sig_source));
        add_field(&mut o, &mut of, "stage", &json_escape(&j.stage));
        add_field(&mut o, &mut of, "state", &json_escape(&j.state));
        add_field(&mut o, &mut of, "time_ms", &j.time_ms.to_string());
        add_field(&mut o, &mut of, "variant", &json_escape(&j.variant));
        o.push('}');
        jobs_arr.push_str(&o);
    }
    jobs_arr.push(']');
    add_field(&mut s, &mut first, "jobs", &jobs_arr);

    add_field(&mut s, &mut first, "pipeline_lib_bytes", &r.pipeline_lib_bytes.to_string());
    add_field(&mut s, &mut first, "pipeline_lib_entries", &r.pipeline_lib_entries.to_string());
    add_field(&mut s, &mut first, "pipeline_lib_error", &json_escape(&r.pipeline_lib_error));
    add_field(&mut s, &mut first, "pipeline_lib_path", &json_escape(&r.pipeline_lib_path));
    add_field(&mut s, &mut first, "pipeline_lib_written", jbool(r.pipeline_lib_written));
    add_field(&mut s, &mut first, "prepare_converted", &r.prepare_converted.to_string());
    add_field(&mut s, &mut first, "prepare_failed", &r.prepare_failed.to_string());
    add_field(&mut s, &mut first, "priority", &json_escape(&r.priority));
    add_field(&mut s, &mut first, "priority_applied", jbool(r.priority_applied));
    if !r.priority_error.is_empty() {
        add_field(&mut s, &mut first, "priority_error", &json_escape(&r.priority_error));
    }
    if !r.ps_dirs.is_empty() {
        add_field(&mut s, &mut first, "ps_dirs", &format_str_array(&r.ps_dirs));
    }
    add_field(&mut s, &mut first, "pso_cache_entries", &r.pso_cache_entries.to_string());
    add_field(&mut s, &mut first, "pso_cache_error", &json_escape(&r.pso_cache_error));
    add_field(&mut s, &mut first, "pso_cache_path", &json_escape(&r.pso_cache_path));
    add_field(&mut s, &mut first, "pso_cache_written", jbool(r.pso_cache_written));
    add_field(&mut s, &mut first, "psos_compiled", &r.psos_compiled.to_string());
    add_field(&mut s, &mut first, "psos_failed", &r.psos_failed.to_string());
    add_field(&mut s, &mut first, "psos_total", &r.psos_total.to_string());
    add_field(&mut s, &mut first, "registry", &json_escape(&r.registry));
    if !r.registry_candidates.is_empty() {
        add_field(
            &mut s,
            &mut first,
            "registry_candidates",
            &format_str_array(&r.registry_candidates),
        );
    }
    add_field(&mut s, &mut first, "registry_loaded", jbool(r.registry_loaded));
    if !r.rs_dirs.is_empty() {
        add_field(&mut s, &mut first, "rs_dirs", &format_str_array(&r.rs_dirs));
    }
    add_field(&mut s, &mut first, "threads", &r.threads.to_string());
    add_field(&mut s, &mut first, "timestamp_utc", &json_escape(&r.timestamp_utc));
    add_field(&mut s, &mut first, "total_time_ms", &r.total_time_ms.to_string());
    if !r.warning.is_empty() {
        add_field(&mut s, &mut first, "warning", &json_escape(&r.warning));
    }
    s.push_str("}\n");
    s
}

#[cfg(test)]
mod tests {
    use super::*;

    fn svec(args: &[&str]) -> Vec<String> {
        args.iter().map(|s| (*s).to_string()).collect()
    }

    #[test]
    fn cli_parses_d3d12_debug_flags() {
        let (cr, o, err) = parse_cli(&[]);
        assert_eq!(cr, CliResult::Ok, "{err}");
        assert!(!o.d3d12_debug);
        assert!(!o.d3d12_debug_smoke);

        let (cr, o, err) = parse_cli(&svec(&["--d3d12-debug", "--d3d12-debug-smoke"]));
        assert_eq!(cr, CliResult::Ok, "{err}");
        assert!(o.d3d12_debug);
        assert!(o.d3d12_debug_smoke);
        assert!(usage_text().contains("--d3d12-debug"));
        assert!(usage_text().contains("--d3d12-debug-smoke"));
    }

    #[test]
    fn should_enable_d3d12_debug_matches_cpp_semantics() {
        assert!(parse_debug_env_value(Some("1")));
        assert!(!parse_debug_env_value(Some("0")));
        assert!(!parse_debug_env_value(Some("")));
        assert!(!parse_debug_env_value(Some("11")));
        assert!(!parse_debug_env_value(None));

        assert!(should_enable_d3d12_debug(true, None));
        assert!(should_enable_d3d12_debug(true, Some("0")));
        assert!(should_enable_d3d12_debug(false, Some("1")));
        assert!(!should_enable_d3d12_debug(false, Some("0")));
        assert!(!should_enable_d3d12_debug(false, Some("")));
        assert!(!should_enable_d3d12_debug(false, None));
    }

    #[test]
    fn report_json_emits_d3d12_fields_in_alphabetical_order() {
        let r = WarmerReport {
            d3d12_core_path: "C:\\x\\D3D12Core.dll".to_string(),
            d3d12_debug_messages: vec!["severity=ERROR id=1 desc=bad".to_string()],
            d3d12_debug: true,
            d3d12_sdk_status: "exports_enabled".to_string(),
            ..WarmerReport::default()
        };
        let j = build_report_json(&r);
        let p_commit = j.find("\"commit_status\"").unwrap();
        let p_core = j.find("\"d3d12_core_path\"").unwrap();
        let p_core_v = j.find("\"d3d12_core_version\"").unwrap();
        let p_dbg = j.find("\"d3d12_debug\":true").unwrap();
        let p_layer = j.find("\"d3d12_debug_layer\"").unwrap();
        let p_msgs = j.find("\"d3d12_debug_messages\"").unwrap();
        let p_status = j.find("\"d3d12_debug_status\"").unwrap();
        let p_ierr = j.find("\"d3d12_infoqueue_errors\"").unwrap();
        let p_imsg = j.find("\"d3d12_infoqueue_messages\"").unwrap();
        let p_iwarn = j.find("\"d3d12_infoqueue_warnings\"").unwrap();
        let p_sdk = j.find("\"d3d12_sdk_status\"").unwrap();
        let p_dry = j.find("\"dry_run\"").unwrap();
        assert!(
            p_commit < p_core
                && p_core < p_core_v
                && p_core_v < p_dbg
                && p_dbg < p_layer
                && p_layer < p_msgs
                && p_msgs < p_status
                && p_status < p_ierr
                && p_ierr < p_imsg
                && p_imsg < p_iwarn
                && p_iwarn < p_sdk
                && p_sdk < p_dry
        );
        assert!(j.contains("\"d3d12_debug_messages\":[\"severity=ERROR id=1 desc=bad\"]"));
        assert!(j.contains("\"d3d12_sdk_status\":\"exports_enabled\""));
        // Existing keys are kept intact alongside the additive d3d12_* keys.
        assert!(j.contains("\"psos_compiled\":0"));
        assert!(j.contains("\"adapter\":\"unknown\""));
    }
}
