//! Agility SDK export policy for `mesh_warmer.exe`.
//!
//! Mirrors `ConfigureAgilitySdkExports` / `GetAgilitySdkStatus` from
//! `refs/mesh-hybrid-cpp/src/warmer/warmer_d3d12.cpp`: the binary exports the
//! PE data symbols `D3D12SDKVersion` and `D3D12SDKPath` so the D3D12 loader
//! reads `<exe>\<sdkRel>\D3D12Core.dll` without depending on Developer Mode.
//! Without an explicit `--sdk-version`/`--sdk-path` request (or when
//! `D3D12Core.dll` is missing) the exports are neutralized (`version = 0`,
//! `path = ""`) to fall back to the inbox runtime.

use std::ffi::CString;
use std::path::Path;
use std::sync::{Mutex, MutexGuard, OnceLock};

use crate::logic::WarmerOptions;

/// NUL-terminated empty path used when exports are neutralized.
static EMPTY_SDK_PATH: [u8; 1] = [0];

/// Agility SDK version exported as PE data (`D3D12SDKVersion`).
#[no_mangle]
pub static mut D3D12SDKVersion: u32 = 0;

/// Agility SDK relative path exported as PE data (`D3D12SDKPath`),
/// NUL-terminated UTF-8/ANSI bytes. Lifetime-of-process storage.
#[no_mangle]
pub static mut D3D12SDKPath: *const u8 = EMPTY_SDK_PATH.as_ptr();

/// Snapshot of the Agility SDK policy state (parity with C++ `AgilitySdkStatus`).
#[derive(Clone, Debug)]
pub struct AgilitySdkStatus {
    pub requested: bool,
    pub exports_enabled: bool,
    pub core_present: bool,
    pub sdk_path: String,
    pub status: String,
}

impl Default for AgilitySdkStatus {
    fn default() -> Self {
        Self {
            requested: false,
            exports_enabled: false,
            core_present: false,
            sdk_path: String::new(),
            status: "not_requested".to_string(),
        }
    }
}

struct AgilityState {
    status: AgilitySdkStatus,
    diagnostic: String,
}

fn state() -> &'static Mutex<AgilityState> {
    static STATE: OnceLock<Mutex<AgilityState>> = OnceLock::new();
    STATE.get_or_init(|| {
        Mutex::new(AgilityState {
            status: AgilitySdkStatus::default(),
            diagnostic: String::new(),
        })
    })
}

fn lock_state() -> MutexGuard<'static, AgilityState> {
    state().lock().unwrap_or_else(|e| e.into_inner())
}

/// Updates the exported PE data symbols. Callers must hold the global state
/// lock and must invoke this before loading/using `d3d12.dll`.
fn set_exports(version: u32, path: *const u8) {
    // SAFETY: `D3D12SDKVersion`/`D3D12SDKPath` are crate-owned exported data
    // symbols; writes are serialized by the global agility mutex and happen
    // before any D3D12 runtime load.
    unsafe {
        D3D12SDKVersion = version;
        D3D12SDKPath = path;
    }
}

/// Reads the currently exported `D3D12SDKVersion` value.
pub fn exported_sdk_version() -> u32 {
    // SAFETY: plain read of a crate-owned exported `u32` data symbol; writers
    // are serialized and happen before workload execution.
    unsafe { D3D12SDKVersion }
}

/// Reads the currently exported `D3D12SDKPath` NUL-terminated byte string.
pub fn exported_sdk_path_string() -> String {
    // SAFETY: `D3D12SDKPath` is always either `EMPTY_SDK_PATH` or a
    // `Box::leak`-ed `CString`, so it points to a NUL-terminated buffer valid
    // for the whole process lifetime.
    unsafe {
        let p = D3D12SDKPath;
        if p.is_null() {
            return String::new();
        }
        let mut len = 0usize;
        while len < 4096 && *p.add(len) != 0 {
            len += 1;
        }
        let bytes = std::slice::from_raw_parts(p, len);
        String::from_utf8_lossy(bytes).into_owned()
    }
}

/// Configures the Agility SDK exports for this process (parity with C++
/// `ConfigureAgilitySdkExports`). Must run before loading `d3d12.dll`.
pub fn configure_agility_sdk_exports(opts: &WarmerOptions, exe_dir: &Path) {
    let requested = opts.sdk_version != 0 || !opts.sdk_path.is_empty();
    let ver = if opts.sdk_version != 0 {
        opts.sdk_version
    } else {
        618
    };
    let rel = if opts.sdk_path.is_empty() {
        ".\\D3D12\\"
    } else {
        opts.sdk_path.as_str()
    };
    let core = exe_dir.join(rel).join("D3D12Core.dll");
    let core_present = core.is_file();
    let rel_utf8 = rel.to_string();

    let mut st = AgilitySdkStatus {
        requested,
        core_present,
        sdk_path: rel_utf8.clone(),
        ..AgilitySdkStatus::default()
    };

    let mut guard = lock_state();
    guard.diagnostic.clear();
    if requested && core_present {
        // Path bytes must stay valid for the whole process lifetime because
        // the D3D12 loader reads the exported pointer on first device creation.
        let path_c = CString::new(rel_utf8.as_bytes())
            .unwrap_or_else(|_| CString::new(".\\D3D12\\").expect("static sdk path has no NUL"));
        let leaked: &'static CString = Box::leak(Box::new(path_c));
        set_exports(ver, leaked.as_ptr() as *const u8);
        st.exports_enabled = true;
        st.status = "exports_enabled".to_string();
    } else {
        // No explicit request or missing D3D12Core.dll: neutralize exports so
        // the process degrades cleanly to the inbox runtime.
        set_exports(0, EMPTY_SDK_PATH.as_ptr());
        st.exports_enabled = false;
        st.status = if requested {
            format!("core_missing:{}", core.to_string_lossy())
        } else {
            "not_requested".to_string()
        };
    }
    guard.status = st;
}

/// Returns a snapshot of the Agility SDK status plus any `SetSDKVersion`
/// diagnostics appended as `; <diag>` (parity with C++ `GetAgilitySdkStatus`).
pub fn get_agility_sdk_status() -> AgilitySdkStatus {
    let guard = lock_state();
    let mut st = guard.status.clone();
    if !guard.diagnostic.is_empty() {
        if !st.status.is_empty() {
            st.status.push_str("; ");
        }
        st.status.push_str(&guard.diagnostic);
    }
    st
}

/// Appends a `SetSDKVersion` diagnostic token (parity with C++
/// `AppendAgilityDiagnostic`).
pub fn append_agility_diagnostic(diagnostic: &str) {
    if diagnostic.is_empty() {
        return;
    }
    let mut guard = lock_state();
    if !guard.diagnostic.is_empty() {
        guard.diagnostic.push_str("; ");
    }
    guard.diagnostic.push_str(diagnostic);
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::path::PathBuf;
    use std::time::{SystemTime, UNIX_EPOCH};

    fn temp_dir(tag: &str) -> PathBuf {
        let nonce = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let p = std::env::temp_dir().join(format!(
            "mh_warmer_agility_{tag}_{}_{nonce}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&p);
        fs::create_dir_all(&p).unwrap();
        p
    }

    #[test]
    fn agility_export_policy() {
        let dir = temp_dir("policy");

        // 1. Not requested -> neutralized.
        let opts = WarmerOptions::default();
        configure_agility_sdk_exports(&opts, &dir);
        let st = get_agility_sdk_status();
        assert!(!st.requested);
        assert!(!st.exports_enabled);
        assert!(!st.core_present);
        assert_eq!(st.status, "not_requested");
        assert_eq!(exported_sdk_version(), 0);
        assert_eq!(exported_sdk_path_string(), "");

        // 2. Requested without D3D12Core.dll -> neutralized + core_missing.
        let req_opts = |version: u32, path: &str| WarmerOptions {
            sdk_version: version,
            sdk_path: path.to_string(),
            ..WarmerOptions::default()
        };
        let opts618 = req_opts(618, ".\\D3D12\\");
        configure_agility_sdk_exports(&opts618, &dir);
        let st = get_agility_sdk_status();
        assert!(st.requested);
        assert!(!st.exports_enabled);
        assert!(!st.core_present);
        assert!(st.status.starts_with("core_missing:"), "status={}", st.status);
        assert!(st.status.contains("D3D12Core.dll"), "status={}", st.status);
        assert_eq!(st.sdk_path, ".\\D3D12\\");
        assert_eq!(exported_sdk_version(), 0);
        assert_eq!(exported_sdk_path_string(), "");

        // 3. Requested with D3D12\D3D12Core.dll present -> exports enabled.
        let sdk_dir = dir.join("D3D12");
        fs::create_dir_all(&sdk_dir).unwrap();
        fs::write(sdk_dir.join("D3D12Core.dll"), b"stub").unwrap();
        configure_agility_sdk_exports(&opts618, &dir);
        let st = get_agility_sdk_status();
        assert!(st.requested);
        assert!(st.core_present);
        assert!(st.exports_enabled);
        assert_eq!(st.status, "exports_enabled");
        assert_eq!(st.sdk_path, ".\\D3D12\\");
        assert_eq!(exported_sdk_version(), 618);
        assert_eq!(exported_sdk_path_string(), ".\\D3D12\\");

        // 4. Custom version.
        let opts620 = req_opts(620, ".\\D3D12\\");
        configure_agility_sdk_exports(&opts620, &dir);
        let st = get_agility_sdk_status();
        assert_eq!(st.status, "exports_enabled");
        assert_eq!(exported_sdk_version(), 620);
        assert_eq!(exported_sdk_path_string(), ".\\D3D12\\");

        // 5. Default version (sdk_version == 0 but sdk_path provided) -> 618.
        let opts_default_ver = req_opts(0, "D3D12\\");
        configure_agility_sdk_exports(&opts_default_ver, &dir);
        let st = get_agility_sdk_status();
        assert!(st.exports_enabled);
        assert_eq!(st.status, "exports_enabled");
        assert_eq!(exported_sdk_version(), 618);
        assert_eq!(exported_sdk_path_string(), "D3D12\\");

        // 6. Restore neutral global state for other tests.
        configure_agility_sdk_exports(&WarmerOptions::default(), &dir);
        let st = get_agility_sdk_status();
        assert_eq!(st.status, "not_requested");
        assert_eq!(exported_sdk_version(), 0);

        let _ = fs::remove_dir_all(&dir);
    }
}
