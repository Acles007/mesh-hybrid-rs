//! Runtime O(1) RAM caches, `pso_cache.bin` v2 / `pipeline_lib.bin` MHPL v1
//! loading, `mesh_registry.bin` resolution, and DXIL translated bundle management.
//!
//! Mirrors `refs/mesh-hybrid-cpp/src/proxy/emu.cpp` cache/identity logic and
//! `refs/mesh-hybrid-cpp/src/proxy/pso_cache_identity.h`.

use core::ffi::c_void;
use core::ptr;
use std::collections::HashMap;
use std::fs;
use std::os::windows::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};

use mh_abi::crc32::crc32_ieee;
use mh_abi::meta_index::{default_meta_index_path, MetaIndexTable};
use mh_abi::pipeline_lib::{default_pipeline_lib_path, PipelineLibFile};
use mh_abi::pso_cache::{default_pso_cache_path, write_atomic, PsoCacheFile, PsoStage};
use mh_abi::registry::{RegistryTable, CONVERT_ABI_CURRENT};
use mh_abi::{fnv1a64_le16, mix_identity_with_core};
use mh_d3d12_raw::guids::{
    IID_ID3D10_DEVICE, IID_ID3D11_DEVICE, IID_ID3D12_DEVICE1, IID_ID3D12_PIPELINE_LIBRARY1,
    IID_IDXGI_ADAPTER1, IID_IDXGI_FACTORY4,
};
use mh_d3d12_raw::types::{DxgiAdapterDesc, Luid};
use mh_d3d12_raw::vtables::{
    ID3D12Device, ID3D12Device1, ID3D12PipelineLibrary1, ID3D12PipelineState, ID3D12RootSignature,
    IDXGIAdapter, IDXGIAdapter1, IDXGIFactory4,
};
use mh_d3d12_raw::{ComPtr, DxcSession, RealDxgi};
use mh_dxil::convert_as::convert_as_from_dxbc;
use mh_dxil::convert_ms::{
    convert_ms_from_dxbc, convert_ms_to_vs_from_dxbc, gen_vs, ConvertMsOptions,
};
use mh_dxil::convert_ms_to_pull_vs_from_dxbc;
use mh_dxil::dxbc::shader_needs_native16;
use mh_dxil::ir::{disassemble_dxbc_to_ll, lower_native16, parse_ps_inputs};
use mh_dxil::meta::{
    cache_meta_matches_request, compute_bundle_crc_ex, set_tier0_vs_meta,
    should_prefer_direct_r16_with_mode, tier0_vs_meta, CacheMatchRequest, MetaFile, MsMeta,
    VariantMeta, K_DRAW_ARGS_OFFSET, K_MAX_FAST_GROUPS, K_META_HEADER_SIZE, K_META_MAGIC,
    K_META_VERSION, K_SCRATCH_CAP, K_TRASH_OFFSET, VARIANT_FLAG_AMPLIFICATION,
    VARIANT_FLAG_AVAILABLE, VARIANT_FLAG_COMPACTED, VARIANT_FLAG_INDEX_ONLY,
    VARIANT_FLAG_INDEX_R16, VARIANT_FLAG_NAN_FREE_FAST, VARIANT_FLAG_NAN_SANITIZED,
    VARIANT_FLAG_PACKED_ATTR,
};
use windows_sys::Win32::System::LibraryLoader::{GetModuleFileNameW, GetModuleHandleW};

// ---------------------------------------------------------------------------
// Paths & global registry
// ---------------------------------------------------------------------------

#[derive(Clone, Debug, Default)]
pub struct EmuPaths {
    pub proxy_dir: PathBuf,
    pub exe_dir: PathBuf,
    pub log_dir: PathBuf,
    pub cache_root: PathBuf,
    pub failed_dir: PathBuf,
    pub registry_path: Option<PathBuf>,
}

fn paths_cell() -> &'static Mutex<EmuPaths> {
    static P: OnceLock<Mutex<EmuPaths>> = OnceLock::new();
    P.get_or_init(|| Mutex::new(EmuPaths::default()))
}

fn registry_cell() -> &'static OnceLock<Option<RegistryTable>> {
    static R: OnceLock<OnceLock<Option<RegistryTable>>> = OnceLock::new();
    R.get_or_init(OnceLock::new)
}

fn env_var_nonempty(name: &str) -> Option<String> {
    std::env::var(name).ok().filter(|s| !s.is_empty())
}

fn env_flag_enabled(name: &str) -> bool {
    match std::env::var(name) {
        Ok(v) => v != "0" && !v.is_empty(),
        Err(_) => false,
    }
}

pub fn dump_enabled() -> bool {
    env_flag_enabled("MESH_HYBRID_DUMP")
}

pub fn auto_fast_enabled() -> bool {
    let val = std::env::var("MESH_HYBRID_AUTO_FAST").ok();
    crate::logic::auto_fast_policy_from_env(val.as_deref())
}

pub fn fast_r16_mode_override() -> Option<String> {
    std::env::var("MESH_HYBRID_FAST_R16_MODE")
        .ok()
        .map(|s| s.trim().to_ascii_lowercase())
        .filter(|s| !s.is_empty())
}

pub fn packed_attr_enabled() -> bool {
    static ENABLED: OnceLock<bool> = OnceLock::new();
    *ENABLED.get_or_init(|| {
        let val = std::env::var("MESH_HYBRID_PACKED_ATTR").ok();
        crate::logic::packed_attr_enabled_from_env(val.as_deref())
    })
}

fn resolve_registry_path(log_dir: &Path, proxy_dir: &Path, exe_dir: &Path) -> Option<PathBuf> {
    if let Some(env_p) = env_var_nonempty("MESH_HYBRID_REGISTRY") {
        let p = PathBuf::from(env_p);
        if p.is_file() {
            return Some(p);
        }
    }
    let candidates = [
        log_dir.join("mesh_registry.bin"),
        log_dir.join("..").join("mesh_registry.bin"),
        proxy_dir.join("mesh_registry.bin"),
        proxy_dir.join("cache").join("mesh_registry.bin"),
        exe_dir.join("mesh_registry.bin"),
        exe_dir.join("cache").join("mesh_registry.bin"),
    ];
    candidates.into_iter().find(|c| c.is_file())
}

/// Initializes paths and loads `mesh_registry.bin` once into RAM (safe outside `DllMain`).
pub fn init_paths(proxy_dir: PathBuf, exe_dir: PathBuf, log_dir: PathBuf) {
    let cache_root = if let Some(env_c) = env_var_nonempty("MESH_HYBRID_CACHE_DIR") {
        PathBuf::from(env_c)
    } else if !proxy_dir.as_os_str().is_empty() {
        proxy_dir.join("cache").join("translated")
    } else if !exe_dir.as_os_str().is_empty() {
        exe_dir.join("cache").join("translated")
    } else {
        PathBuf::from("cache").join("translated")
    };
    let failed_dir = if !log_dir.as_os_str().is_empty() {
        log_dir.join("failed")
    } else if !proxy_dir.as_os_str().is_empty() {
        proxy_dir.join("logs").join("failed")
    } else {
        PathBuf::from("logs").join("failed")
    };
    let reg_path = resolve_registry_path(&log_dir, &proxy_dir, &exe_dir);
    if let Ok(mut g) = paths_cell().lock() {
        *g = EmuPaths {
            proxy_dir,
            exe_dir,
            log_dir,
            cache_root,
            failed_dir,
            registry_path: reg_path.clone(),
        };
    }
    let _ = registry_cell().get_or_init(|| {
        let p = reg_path?;
        RegistryTable::from_file(&p).ok()
    });
    if capture_enabled() {
        emit_capture_line(r#"{"type":"proxy_attach","backend":"rust"}"#);
        emit_capture_line(r#"{"type":"session_start","backend":"rust"}"#);
    }
}

pub fn capture_enabled() -> bool {
    static ENABLED: OnceLock<bool> = OnceLock::new();
    *ENABLED.get_or_init(|| {
        std::env::var("MESH_HYBRID_CAPTURE")
            .ok()
            .is_some_and(|v| v == "1" || v.eq_ignore_ascii_case("true"))
    })
}

fn capture_lock() -> &'static Mutex<()> {
    static L: OnceLock<Mutex<()>> = OnceLock::new();
    L.get_or_init(|| Mutex::new(()))
}

fn json_escape_simple(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for ch in s.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if c.is_control() => out.push(' '),
            c => out.push(c),
        }
    }
    out
}

pub fn emit_capture_line(line: &str) {
    if !capture_enabled() {
        return;
    }
    let _g = match capture_lock().lock() {
        Ok(g) => g,
        Err(p) => p.into_inner(),
    };
    let log_dir = get_paths().log_dir;
    if log_dir.as_os_str().is_empty() {
        return;
    }
    let _ = fs::create_dir_all(&log_dir);
    let path = log_dir.join("capture.jsonl");
    use std::io::Write;
    if let Ok(mut f) = fs::OpenOptions::new().create(true).append(true).open(path) {
        let _ = writeln!(f, "{line}");
    }
}

pub fn capture_log(level: &str, msg: &str) {
    if !capture_enabled() {
        return;
    }
    let esc_lvl = json_escape_simple(level);
    let esc_msg = json_escape_simple(msg);
    emit_capture_line(&format!(r#"{{"type":"log","level":"{esc_lvl}","msg":"{esc_msg}"}}"#));
}

#[allow(clippy::too_many_arguments)]
pub fn capture_pso(
    layout_hash: u64,
    ms_hash: u64,
    ps_hash: u64,
    as_hash: u64,
    root_sig_hash: u64,
    has_as: bool,
    is_line: bool,
    ok: bool,
) {
    if !capture_enabled() {
        return;
    }
    let ms_hex = if ms_hash != 0 {
        format!("{ms_hash:016x}")
    } else {
        String::new()
    };
    let ps_hex = if ps_hash != 0 {
        format!("{ps_hash:016x}")
    } else {
        String::new()
    };
    let as_hex = if as_hash != 0 {
        format!("{as_hash:016x}")
    } else {
        String::new()
    };
    let rs_hex = if root_sig_hash != 0 {
        format!("{root_sig_hash:016x}")
    } else {
        String::new()
    };
    emit_capture_line(&format!(
        r#"{{"type":"pso","layout_hash":"{layout_hash:016x}","ms_hash":"{ms_hex}","ps_hash":"{ps_hex}","as_hash":"{as_hex}","root_sig_hash":"{rs_hex}","has_as":{has_as},"is_line":{is_line},"ok":{ok}}}"#
    ));
}

pub fn capture_dispatch_mesh(x: u32, y: u32, z: u32, emulated: bool, indirect: bool) {
    if !capture_enabled() {
        return;
    }
    emit_capture_line(&format!(
        r#"{{"type":"dispatch_mesh","x":{x},"y":{y},"z":{z},"emulated":{emulated},"indirect":{indirect}}}"#
    ));
}

pub fn get_paths() -> EmuPaths {
    match paths_cell().lock() {
        Ok(g) => g.clone(),
        Err(p) => p.into_inner().clone(),
    }
}

pub fn global_registry() -> Option<&'static RegistryTable> {
    registry_cell().get().and_then(|o| o.as_ref())
}

pub fn resolve_pso_cache_path() -> PathBuf {
    if let Some(env_p) = env_var_nonempty("MESH_HYBRID_PSO_CACHE") {
        return PathBuf::from(env_p);
    }
    let p = get_paths();
    PathBuf::from(default_pso_cache_path(&p.cache_root.to_string_lossy()))
}

pub fn resolve_pipeline_lib_path(pso_cache_path: &Path) -> PathBuf {
    if let Some(env_p) = env_var_nonempty("MESH_HYBRID_PIPELINE_LIB") {
        return PathBuf::from(env_p);
    }
    if let Some(parent) = pso_cache_path.parent() {
        if !parent.as_os_str().is_empty() {
            return parent.join("pipeline_lib.bin");
        }
    }
    default_pipeline_lib_path(&get_paths().cache_root)
}

pub fn meta_index_enabled() -> bool {
    static ENABLED: OnceLock<bool> = OnceLock::new();
    *ENABLED.get_or_init(|| match std::env::var("MESH_HYBRID_META_INDEX") {
        Ok(v) => {
            let t = v.trim();
            !(t == "0" || t.eq_ignore_ascii_case("false") || t.eq_ignore_ascii_case("off"))
        }
        Err(_) => true,
    })
}

pub fn resolve_meta_index_path(pipe_lib_path: &Path) -> PathBuf {
    if let Some(env_p) = env_var_nonempty("MESH_HYBRID_META_INDEX_PATH") {
        return PathBuf::from(env_p);
    }
    default_meta_index_path(pipe_lib_path)
}

// ---------------------------------------------------------------------------
// Per-device PSO cache + PipelineLibrary1 + stand-in blobs + RS dedup
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct PsoCacheKey {
    pub layout_hash: u64,
    pub bundle_crc32: u32,
    pub stage: u32,
    pub aux_hash: u64,
}

#[derive(Default)]
pub struct PsoCacheDeviceState {
    pub tried: bool,
    pub enabled: bool,
    pub adapter_luid: u64,
    pub driver_version: u64,
    pub blobs: HashMap<PsoCacheKey, Vec<u8>>,
    pub pipe_lib: Option<ComPtr<ID3D12PipelineLibrary1>>,
    pub pipe_lib_entries: u32,
    pub meta_index: Option<Arc<MetaIndexTable>>,
    pub cs_pso_cache: HashMap<(usize, u32, u32), ComPtr<ID3D12PipelineState>>,
    pub global_standin_pso: Option<ComPtr<ID3D12PipelineState>>,
    pub stand_in_blobs: HashMap<u64, Vec<u8>>,
    pub rs_cache: HashMap<u64, (ComPtr<ID3D12RootSignature>, ComPtr<ID3D12RootSignature>)>,
}

// SAFETY: Access to `PsoCacheDeviceState` is always serialized through its `Mutex`.
unsafe impl Send for PsoCacheDeviceState {}
// SAFETY: Access to `PsoCacheDeviceState` is always serialized through its `Mutex`.
unsafe impl Sync for PsoCacheDeviceState {}

type PsoCacheMap = Mutex<HashMap<usize, &'static Mutex<PsoCacheDeviceState>>>;

fn pso_cache_map() -> &'static PsoCacheMap {
    static M: OnceLock<&'static PsoCacheMap> = OnceLock::new();
    M.get_or_init(|| Box::leak(Box::new(Mutex::new(HashMap::new()))))
}

pub fn get_pso_cache_state(dev: usize) -> Option<&'static Mutex<PsoCacheDeviceState>> {
    if dev == 0 {
        return None;
    }
    let mut g = pso_cache_map().lock().ok()?;
    if let Some(&ptr) = g.get(&dev) {
        return Some(ptr);
    }
    let leaked: &'static Mutex<PsoCacheDeviceState> =
        Box::leak(Box::new(Mutex::new(PsoCacheDeviceState::default())));
    g.insert(dev, leaked);
    Some(leaked)
}

fn core_module_fingerprint() -> Option<u64> {
    let name: Vec<u16> = "D3D12Core.dll\0".encode_utf16().collect();
    // SAFETY: `name` is NUL-terminated UTF-16.
    let mod_h = unsafe { GetModuleHandleW(name.as_ptr()) };
    if mod_h.is_null() {
        return None;
    }
    let mut cap = 1024usize;
    let mut path_w = Vec::new();
    while cap <= 32_768 {
        path_w.resize(cap, 0u16);
        // SAFETY: `mod_h` is valid and `path_w` has length `cap`.
        let n = unsafe { GetModuleFileNameW(mod_h, path_w.as_mut_ptr(), cap as u32) } as usize;
        if n == 0 {
            return None;
        }
        if n < cap - 1 || cap >= 32_768 {
            path_w.truncate(n);
            break;
        }
        cap *= 2;
    }
    let path_str = String::from_utf16_lossy(&path_w);
    let md = fs::metadata(&path_str).ok()?;
    Some(fnv1a64_le16(md.file_size(), md.last_write_time()))
}

/// Queries `(adapter_luid, driver_version)` with exact `pso_cache_identity.h` parity.
///
/// # Safety
/// `dev` must be a valid live `ID3D12Device*`.
pub unsafe fn query_pso_cache_identity(dev: *mut ID3D12Device) -> Option<(u64, u64)> {
    if dev.is_null() {
        return None;
    }
    let mut luid = Luid::default();
    // SAFETY: `dev` is live; MSVC x64 returns `LUID` via hidden out-pointer 2nd argument.
    unsafe {
        ((*(*dev).vtbl).get_adapter_luid)(dev, &mut luid);
    }
    let adapter_luid = luid.pack_u64();

    let dxgi = RealDxgi::load().ok()?;
    let mut factory_raw: *mut c_void = ptr::null_mut();
    let mut hr = if let Some(f2) = dxgi.create_factory2 {
        // SAFETY: `f2` resolved from System32\dxgi.dll; IID matches `IDXGIFactory4`.
        unsafe { f2(0, &IID_IDXGI_FACTORY4, &mut factory_raw) }
    } else {
        -1
    };
    if hr < 0 || factory_raw.is_null() {
        factory_raw = ptr::null_mut();
        if let Some(f1) = dxgi.create_factory1 {
            // SAFETY: `f1` resolved from System32\dxgi.dll; IID matches `IDXGIFactory4`.
            hr = unsafe { f1(&IID_IDXGI_FACTORY4, &mut factory_raw) };
        }
    }
    let mut umd_version: u64 = 0;
    if hr >= 0 && !factory_raw.is_null() {
        // SAFETY: Factory creation succeeded with `IID_IDXGI_FACTORY4`.
        if let Some(factory) = unsafe { ComPtr::from_raw(factory_raw as *mut IDXGIFactory4) } {
            let mut adp_raw: *mut c_void = ptr::null_mut();
            // SAFETY: `factory` is valid; `Luid` is passed by value on Win64.
            let ahr = unsafe {
                ((*(*factory.as_ptr()).vtbl).enum_adapter_by_luid)(
                    factory.as_ptr(),
                    luid,
                    &IID_IDXGI_ADAPTER1,
                    &mut adp_raw,
                )
            };
            if ahr >= 0 && !adp_raw.is_null() {
                // SAFETY: `EnumAdapterByLuid` succeeded with `IID_IDXGI_ADAPTER1`.
                if let Some(adapter) = unsafe { ComPtr::from_raw(adp_raw as *mut IDXGIAdapter1) } {
                    let mut desc = DxgiAdapterDesc::default();
                    // SAFETY: `IDXGIAdapter1` inherits `IDXGIAdapter`.
                    let _ = unsafe {
                        ((*(*adapter.as_ptr()).vtbl).base.get_desc)(
                            adapter.as_ptr() as *mut IDXGIAdapter,
                            &mut desc,
                        )
                    };
                    let mut umd: i64 = 0;
                    // SAFETY: `adapter` is valid and `umd` is writable.
                    let mut uhr = unsafe {
                        ((*(*adapter.as_ptr()).vtbl).base.check_interface_support)(
                            adapter.as_ptr() as *mut IDXGIAdapter,
                            &IID_ID3D11_DEVICE,
                            &mut umd,
                        )
                    };
                    if uhr < 0 {
                        umd = 0;
                        // SAFETY: Fallback query for `IID_ID3D10_DEVICE`.
                        uhr = unsafe {
                            ((*(*adapter.as_ptr()).vtbl).base.check_interface_support)(
                                adapter.as_ptr() as *mut IDXGIAdapter,
                                &IID_ID3D10_DEVICE,
                                &mut umd,
                            )
                        };
                    }
                    if uhr >= 0 {
                        umd_version = umd as u64;
                    }
                }
            }
        }
    }
    let driver_version = match core_module_fingerprint() {
        Some(core_fnv) => mix_identity_with_core(umd_version, core_fnv),
        None => umd_version,
    };
    Some((adapter_luid, driver_version))
}

/// Loads `pipeline_lib.bin` (MHPL v1) and `pso_cache.bin` v2 into RAM once per device.
///
/// # Safety
/// `dev` must be a valid live `ID3D12Device*`.
pub unsafe fn init_pso_cache_locked(dev: *mut ID3D12Device, st: &mut PsoCacheDeviceState) {
    if st.tried {
        return;
    }
    st.tried = true;
    if env_flag_enabled("MESH_HYBRID_NO_PSO_CACHE") {
        return;
    }
    let cache_path = resolve_pso_cache_path();
    let lib_path = resolve_pipeline_lib_path(&cache_path);

    // SAFETY: Caller guarantees `dev` is live.
    let Some((luid, dv)) = (unsafe { query_pso_cache_identity(dev) }) else {
        return;
    };
    st.adapter_luid = luid;
    st.driver_version = dv;

    // 1. Try pipeline_lib.bin (MHPL v1) first.
    if let Ok(lib_file) = PipelineLibFile::load_file(&lib_path, luid, dv, CONVERT_ABI_CURRENT) {
        let mut dev1_raw: *mut c_void = ptr::null_mut();
        // SAFETY: `dev` is a live `ID3D12Device`; querying `ID3D12Device1`.
        let qhr = unsafe {
            ((*(*dev).vtbl).base.base.query_interface)(
                dev as *mut _,
                &IID_ID3D12_DEVICE1,
                &mut dev1_raw,
            )
        };
        if qhr >= 0 && !dev1_raw.is_null() {
            // SAFETY: QI succeeded for `ID3D12Device1`.
            if let Some(dev1) = unsafe { ComPtr::from_raw(dev1_raw as *mut ID3D12Device1) } {
                let mut pl_raw: *mut c_void = ptr::null_mut();
                // SAFETY: `lib_file.blob` remains live during `CreatePipelineLibrary`.
                let lhr = unsafe {
                    ((*(*dev1.as_ptr()).vtbl).create_pipeline_library)(
                        dev1.as_ptr(),
                        lib_file.blob.as_ptr() as *const c_void,
                        lib_file.blob.len(),
                        &IID_ID3D12_PIPELINE_LIBRARY1,
                        &mut pl_raw,
                    )
                };
                if lhr >= 0 && !pl_raw.is_null() {
                    // SAFETY: `CreatePipelineLibrary` succeeded with `IID_ID3D12_PIPELINE_LIBRARY1`.
                    st.pipe_lib =
                        unsafe { ComPtr::from_raw(pl_raw as *mut ID3D12PipelineLibrary1) };
                    st.pipe_lib_entries = lib_file.entry_count;
                    capture_log(
                        "info",
                        &format!(
                            "emu: pipeline_lib cargado entries={}",
                            lib_file.entry_count
                        ),
                    );
                    if meta_index_enabled() {
                        let mi_path = resolve_meta_index_path(&lib_path);
                        match MetaIndexTable::load_file(&mi_path, luid, dv, CONVERT_ABI_CURRENT) {
                            Ok(tbl) => {
                                let count = tbl.entry_count();
                                let blobs = tbl.blob_count();
                                st.meta_index = Some(Arc::new(tbl));
                                capture_log(
                                    "info",
                                    &format!(
                                        "emu: meta_index cargado entries={count} blobs={blobs}"
                                    ),
                                );
                            }
                            Err(e) => {
                                capture_log(
                                    "warn",
                                    &format!("emu: meta_index ignorado reason={}", e.0),
                                );
                            }
                        }
                    }
                } else {
                    capture_log(
                        "warn",
                        &format!("emu: pso_cache rechazado pipeline_lib hr=0x{:08x}", lhr as u32),
                    );
                }
            }
        }
    }

    // 2. Load pso_cache.bin v2 as fallback.
    if let Ok(cache) = PsoCacheFile::load_file(&cache_path) {
        if cache.adapter_luid == luid && cache.driver_version == dv {
            let count = cache.entries.len();
            st.blobs.reserve(count);
            for e in cache.entries {
                st.blobs.insert(
                    PsoCacheKey {
                        layout_hash: e.layout_hash,
                        bundle_crc32: e.bundle_crc32,
                        stage: e.stage as u32,
                        aux_hash: e.aux_hash,
                    },
                    e.blob,
                );
            }
            st.enabled = true;
            capture_log("info", &format!("emu: pso_cache cargado entries={count}"));
        } else {
            capture_log("warn", "emu: pso_cache rechazado identity_mismatch");
        }
    }
}

/// # Safety
/// If non-null, `dev` must be a live `ID3D12Device*`.
pub unsafe fn lookup_cached_pso(
    dev: *mut ID3D12Device,
    layout_hash: u64,
    bundle_crc32: u32,
    stage: PsoStage,
    aux_hash: u64,
) -> Option<Vec<u8>> {
    if dev.is_null() || bundle_crc32 == 0 {
        return None;
    }
    let cell = get_pso_cache_state(dev as usize)?;
    let mut g = cell.lock().ok()?;
    if !g.tried {
        // SAFETY: `dev` is a live device pointer passed by caller.
        unsafe { init_pso_cache_locked(dev, &mut g) };
    }
    if !g.enabled {
        return None;
    }
    g.blobs
        .get(&PsoCacheKey {
            layout_hash,
            bundle_crc32,
            stage: stage as u32,
            aux_hash,
        })
        .cloned()
}

/// # Safety
/// If non-null, `dev` must be a live `ID3D12Device*`.
pub unsafe fn get_pipeline_library_ptr(dev: *mut ID3D12Device) -> *mut ID3D12PipelineLibrary1 {
    if dev.is_null() {
        return ptr::null_mut();
    }
    let Some(cell) = get_pso_cache_state(dev as usize) else {
        return ptr::null_mut();
    };
    let Ok(mut g) = cell.lock() else {
        return ptr::null_mut();
    };
    if !g.tried {
        // SAFETY: `dev` is a live device pointer passed by caller.
        unsafe { init_pso_cache_locked(dev, &mut g) };
    }
    match g.pipe_lib {
        Some(ref pl) => {
            // SAFETY: AddRef so caller holds a valid reference even after dropping the mutex.
            unsafe {
                ((*(*pl.as_ptr()).vtbl).base.base.base.base.add_ref)(pl.as_ptr() as *mut _);
            }
            pl.as_ptr()
        }
        None => ptr::null_mut(),
    }
}

// ---------------------------------------------------------------------------
// DXC session & PS lower16 helper
// ---------------------------------------------------------------------------

fn global_dxc() -> Option<&'static DxcSession> {
    static DXC: OnceLock<Option<DxcSession>> = OnceLock::new();
    DXC.get_or_init(|| DxcSession::discover().ok()).as_ref()
}

/// Lowers 16-bit native ops in a pixel shader if the device lacks native 16-bit support.
pub fn lower_ps_if_needed(ps_bytes: &[u8], native16_supported: bool) -> Option<Vec<u8>> {
    if ps_bytes.is_empty() || native16_supported {
        return None;
    }
    if !shader_needs_native16(ps_bytes) {
        return None;
    }
    let dxc = global_dxc()?;
    let ll = disassemble_dxbc_to_ll(ps_bytes).ok()?;
    let lowered = lower_native16(&ll).ok()?;
    dxc.assemble_and_validate(&lowered).ok()
}

// ---------------------------------------------------------------------------
// Translated DXIL bundle cache (`<cacheRoot>/v11/<layout16>/`)
// ---------------------------------------------------------------------------

#[derive(Clone, Debug, Default)]
pub struct TranslatedBundle {
    pub ok: bool,
    pub from_cache: bool,
    pub bundle_dir: PathBuf,
    pub meta: MetaFile,
    pub artifact_crc32: u32,
    pub fast_cs: Vec<u8>,
    pub fast_vs: Vec<u8>,
    pub fallback_cs: Vec<u8>,
    pub fallback_vs: Vec<u8>,
    pub as_cs: Vec<u8>,
    pub tier0_vs: Vec<u8>,
    pub reason: String,
}

#[derive(Clone, Debug)]
pub struct ConvertBundleRequest<'a> {
    pub ms_bytes: &'a [u8],
    pub ps_bytes: &'a [u8],
    pub as_bytes: &'a [u8],
    pub ms_meta: MsMeta,
    pub layout_hash: u64,
    pub mesh_group_id: u64,
    pub ms_hash64: u64,
    pub ps_hash64: u64,
    pub as_hash64: u64,
    pub root_sig_hash64: u64,
    pub allow_fast: bool,
    pub force_fallback: bool,
    pub trust_asset_finite: bool,
    pub packed_attr: bool,
}

pub fn cached_bundle_exists(cache_root: &Path, layout_hash: u64) -> bool {
    if cache_root.as_os_str().is_empty() || layout_hash == 0 {
        return false;
    }
    let p = cache_root
        .join(format!("v{CONVERT_ABI_CURRENT}"))
        .join(format!("{layout_hash:016x}"))
        .join("meta.bin");
    p.is_file()
}

fn read_opt(path: &Path) -> Vec<u8> {
    fs::read(path).unwrap_or_default()
}

pub fn write_gfx_state_sidecar_if_missing(bundle_dir: &Path, pod_state: &[u8]) {
    if bundle_dir.as_os_str().is_empty() || pod_state.is_empty() || !pod_state.len().is_multiple_of(8) {
        return;
    }
    let dst = bundle_dir.join("gfx_state.bin");
    if dst.exists() {
        return;
    }
    let _ = write_atomic(&dst, pod_state);
}

pub fn queue_shader_sidecar(hash64: u64, ext: &str, bytes: &[u8]) {
    if !(dump_enabled() || capture_enabled()) || hash64 == 0 || bytes.is_empty() {
        return;
    }
    let p = get_paths();
    if p.log_dir.as_os_str().is_empty() {
        return;
    }
    let dir = p.log_dir.join("shaders");
    let dst = dir.join(format!("{hash64:016x}.{ext}"));
    if dst.exists() {
        return;
    }
    let _ = fs::create_dir_all(&dir);
    let _ = write_atomic(&dst, bytes);
}

pub fn queue_rs_sidecar(root_sig_hash64: u64, kind: &str, bytes: &[u8]) {
    if !(dump_enabled() || capture_enabled()) || root_sig_hash64 == 0 || bytes.is_empty() {
        return;
    }
    let p = get_paths();
    if p.log_dir.as_os_str().is_empty() {
        return;
    }
    let dir = p.log_dir.join("rs");
    let _ = fs::create_dir_all(&dir);
    let _ = write_atomic(&dir.join(format!("{root_sig_hash64:016x}.{kind}.bin")), bytes);
}

pub fn write_failure_json(stem: &str, stage: &str, hr: i32, reason: &str, layout_hex: &str) {
    let dir = get_paths().failed_dir;
    if dir.as_os_str().is_empty() {
        return;
    }
    let _ = fs::create_dir_all(&dir);
    let content = format!(
        "{{\"stage\":\"{stage}\",\"hresult\":\"0x{:08x}\",\"reason\":\"{reason}\",\"layout_hash\":\"{layout_hex}\"}}\n",
        hr as u32
    );
    let _ = write_atomic(&dir.join(format!("{stem}.json")), content.as_bytes());
}

fn load_bundle_from_disk(bundle_dir: &Path, req: &ConvertBundleRequest<'_>) -> Option<TranslatedBundle> {
    let meta_bytes = fs::read(bundle_dir.join("meta.bin")).ok()?;
    let meta_arr: &[u8; 208] = meta_bytes.as_slice().try_into().ok()?;
    let meta = MetaFile::from_le_bytes(meta_arr);
    if meta.magic != K_META_MAGIC
        || meta.version != K_META_VERSION
        || meta.header_size != K_META_HEADER_SIZE as u16
        || meta.convert_abi != CONVERT_ABI_CURRENT
        || meta.layout_hash != req.layout_hash
    {
        return None;
    }

    let match_req = CacheMatchRequest {
        dxil_ms_hash: req.ms_hash64,
        dxil_ps_hash: req.ps_hash64,
        root_sig_hash: req.root_sig_hash64,
        eff_ms: req.ms_hash64,
        eff_ps: req.ps_hash64,
        eff_as: req.as_hash64,
        output_topology: req.ms_meta.output_topology,
        allow_fast: req.allow_fast,
        force_fallback: req.force_fallback,
        allow_nan_free_fast: req.trust_asset_finite,
    };
    if !cache_meta_matches_request(&meta, &match_req) {
        return None;
    }
    if !req.packed_attr && (meta.fallback.flags & VARIANT_FLAG_PACKED_ATTR) != 0 {
        return None;
    }

    let fast_cs = read_opt(&bundle_dir.join("fast_cs.dxil"));
    let fast_vs = read_opt(&bundle_dir.join("fast_vs.dxil"));
    let fallback_cs = read_opt(&bundle_dir.join("fallback_cs.dxil"));
    let fallback_vs = read_opt(&bundle_dir.join("fallback_vs.dxil"));
    let as_cs = if req.as_hash64 != 0 {
        read_opt(&bundle_dir.join("as_cs.dxil"))
    } else {
        Vec::new()
    };
    let tier0_vs = if req.as_hash64 == 0 && meta.dxil_as_hash == 0 {
        match tier0_vs_meta(&meta) {
            Some((size, crc)) => {
                let bytes = read_opt(&bundle_dir.join("tier0_vs.dxil"));
                if bytes.is_empty()
                    || bytes.len() != size as usize
                    || crc32_ieee(&bytes) != crc
                {
                    return None;
                }
                bytes
            }
            None => Vec::new(),
        }
    } else {
        Vec::new()
    };

    if meta.fast.cs_size != fast_cs.len() as u32
        || meta.fast.vs_size != fast_vs.len() as u32
        || meta.fallback.cs_size != fallback_cs.len() as u32
        || meta.fallback.vs_size != fallback_vs.len() as u32
    {
        return None;
    }
    if req.as_hash64 != 0 && (as_cs.is_empty() || meta.reserved[0] != as_cs.len() as u32) {
        return None;
    }

    let crc = compute_bundle_crc_ex(
        &meta,
        &fast_cs,
        &fast_vs,
        &fallback_cs,
        &fallback_vs,
        if as_cs.is_empty() { None } else { Some(&as_cs) },
        if tier0_vs.is_empty() {
            None
        } else {
            Some(&tier0_vs)
        },
    );
    if crc != meta.bundle_crc32 {
        return None;
    }

    Some(TranslatedBundle {
        ok: true,
        from_cache: true,
        bundle_dir: bundle_dir.to_path_buf(),
        meta,
        artifact_crc32: crc,
        fast_cs,
        fast_vs,
        fallback_cs,
        fallback_vs,
        as_cs,
        tier0_vs,
        reason: "ok".to_string(),
    })
}

/// Loads a pre-translated DXIL bundle from `<cacheRoot>/v11/<layout16>/`, or
/// translates it in-process using `mh-dxil` + `DxcSession` and saves atomically.
pub fn convert_or_load_bundle(req: &ConvertBundleRequest<'_>) -> TranslatedBundle {
    let cache_root = get_paths().cache_root;
    let bundle_dir = cache_root
        .join(format!("v{CONVERT_ABI_CURRENT}"))
        .join(format!("{:016x}", req.layout_hash));

    if let Some(hit) = load_bundle_from_disk(&bundle_dir, req) {
        return hit;
    }

    let fail = |reason: String| TranslatedBundle {
        ok: false,
        bundle_dir: bundle_dir.clone(),
        reason,
        ..Default::default()
    };

    let Some(dxc) = global_dxc() else {
        return fail("dxcompiler_not_found".to_string());
    };

    let ps_opt = if req.ps_bytes.is_empty() {
        None
    } else {
        Some(req.ps_bytes)
    };
    let ps_inputs = if let Some(ps) = ps_opt {
        let Ok(ps_ll) = disassemble_dxbc_to_ll(ps) else {
            return fail("ps_disasm_failed".to_string());
        };
        parse_ps_inputs(&ps_ll).ok()
    } else {
        None
    };

    let has_as = !req.as_bytes.is_empty();
    let mut as_cs = Vec::new();
    let mut as_payload_bytes = 0u32;

    // For AS+MS, we convert MS fallback first (or compute max_groups after converting MS)
    let mut meta = MetaFile {
        magic: K_META_MAGIC,
        version: K_META_VERSION,
        header_size: K_META_HEADER_SIZE as u16,
        convert_abi: CONVERT_ABI_CURRENT,
        reserved0: 0,
        layout_hash: req.layout_hash,
        mesh_group_id: req.mesh_group_id,
        dxil_ms_hash: req.ms_hash64,
        dxil_ps_hash: req.ps_hash64,
        dxil_as_hash: req.as_hash64,
        root_sig_hash: req.root_sig_hash64,
        fast: VariantMeta::default(),
        fallback: VariantMeta::default(),
        bundle_crc32: 0,
        reserved: [0; 3],
    };

    // Convert AS first if present so we know payload_bytes for MS_CS.
    if has_as {
        // Use conservative initial max_ms_groups estimate, then convert AS with exact max_groups.
        let as_info = match mh_dxil::meta::extract_as_info_from_dxbc(req.as_bytes) {
            Ok(i) => i,
            Err(e) => return fail(format!("as_info_failed: {e}")),
        };
        as_payload_bytes = as_info.payload_bytes;
    }

    // 1. FALLBACK (always required for safety and AS+MS/LINE).
    let mut fb_opts = ConvertMsOptions::fallback(has_as, as_payload_bytes);
    fb_opts.packed_attr = req.packed_attr;
    let fb_res = match convert_ms_from_dxbc(req.ms_bytes, ps_opt, &fb_opts) {
        Ok(r) => r,
        Err(e) => return fail(format!("fb_convert_ms_failed: {e}")),
    };
    let fb_vs_ll = match gen_vs(&fb_res.meta, &fb_res.outputs, ps_inputs.as_deref()) {
        Ok(v) => v,
        Err(e) => return fail(format!("fb_gen_vs_failed: {e}")),
    };
    let fallback_cs = match dxc.assemble_and_validate(&fb_res.ll) {
        Ok(b) => b,
        Err(e) => return fail(format!("fb_cs_assemble_failed: {e}")),
    };
    let fallback_vs = match dxc.compile_hlsl(&fb_vs_ll, "vs_6_0", "main") {
        Ok(b) => b,
        Err(e) => return fail(format!("fb_vs_compile_failed: {e}")),
    };

    let mut fb_flags = VARIANT_FLAG_AVAILABLE | VARIANT_FLAG_NAN_SANITIZED;
    if has_as {
        fb_flags |= VARIANT_FLAG_AMPLIFICATION;
    }
    if fb_res.meta.packed_attr {
        fb_flags |= VARIANT_FLAG_PACKED_ATTR;
    }
    meta.fallback = VariantMeta {
        max_verts: fb_res.meta.max_verts as u32,
        max_prims: fb_res.meta.max_prims as u32,
        vertex_bytes: fb_res.meta.vertex_bytes as u32,
        max_groups: fb_res.meta.max_groups as u32,
        idx_region: fb_res.meta.idx_region as u32,
        draw_args_offset: K_DRAW_ARGS_OFFSET,
        trash_offset: K_TRASH_OFFSET,
        numthreads_x: req.ms_meta.numthreads_x,
        numthreads_y: req.ms_meta.numthreads_y,
        numthreads_z: req.ms_meta.numthreads_z,
        index_size: 4,
        flags: fb_flags,
        cs_size: fallback_cs.len() as u32,
        vs_size: fallback_vs.len() as u32,
        cs_crc32: crc32_ieee(&fallback_cs),
        vs_crc32: crc32_ieee(&fallback_vs),
        reserved: [0; 2],
    };

    // Assemble AS_CS now that we have exact `fb_res.meta.max_groups`.
    if has_as {
        let as_res = match convert_as_from_dxbc(req.as_bytes, fb_res.meta.max_groups) {
            Ok(r) => r,
            Err(e) => return fail(format!("as_convert_failed: {e}")),
        };
        as_cs = match dxc.assemble_and_validate(&as_res.ll) {
            Ok(b) => b,
            Err(e) => return fail(format!("as_cs_assemble_failed: {e}")),
        };
        let as_cs_crc = crc32_ieee(&as_cs);
        as_payload_bytes = as_res.payload_bytes;
        meta.reserved = [as_cs.len() as u32, as_cs_crc, as_payload_bytes];
    }

    // 2. FAST (triangle, no AS, when allowed).
    let mut fast_cs = Vec::new();
    let mut fast_vs = Vec::new();
    let mut tier0_vs = Vec::new();
    let can_try_fast = req.allow_fast
        && !req.force_fallback
        && !has_as
        && req.ms_meta.output_topology == 3;
    if can_try_fast {
        let ms_ll = disassemble_dxbc_to_ll(req.ms_bytes).ok();
        let mode = fast_r16_mode_override();
        let prefer_direct = ms_ll
            .as_deref()
            .map(|ll| should_prefer_direct_r16_with_mode(ll, mode.as_deref()))
            .unwrap_or(false);
        let sanitize_nan = !req.trust_asset_finite;
        let fast_opts = if prefer_direct {
            ConvertMsOptions::fast_r16_direct(sanitize_nan)
        } else {
            ConvertMsOptions::fast_r16_compacted(sanitize_nan)
        };
        if let (Ok(fcs_res), Ok(fvs_res)) = (
            convert_ms_from_dxbc(req.ms_bytes, ps_opt, &fast_opts),
            convert_ms_to_vs_from_dxbc(req.ms_bytes, sanitize_nan),
        ) {
            if let (Ok(cs_bin), Ok(vs_bin)) = (
                dxc.assemble_and_validate(&fcs_res.ll),
                dxc.assemble_and_validate(&fvs_res.ll),
            ) {
                let mut f_flags = VARIANT_FLAG_AVAILABLE | VARIANT_FLAG_INDEX_ONLY;
                if fcs_res.meta.index_size == 2 {
                    f_flags |= VARIANT_FLAG_INDEX_R16;
                }
                if fcs_res.meta.compacted {
                    f_flags |= VARIANT_FLAG_COMPACTED;
                }
                if sanitize_nan {
                    f_flags |= VARIANT_FLAG_NAN_SANITIZED;
                } else {
                    f_flags |= VARIANT_FLAG_NAN_FREE_FAST;
                }
                let mut max_groups = fcs_res.meta.max_groups as u32;
                if max_groups > K_MAX_FAST_GROUPS {
                    max_groups = K_MAX_FAST_GROUPS;
                }
                let idx_bytes =
                    u64::from(fcs_res.meta.max_prims as u32) * 3 * u64::from(fcs_res.meta.index_size as u32);
                let idx_region = ((u64::from(max_groups) * idx_bytes + 255) & !255) as u32;
                if idx_region <= K_SCRATCH_CAP {
                    meta.fast = VariantMeta {
                        max_verts: fcs_res.meta.max_verts as u32,
                        max_prims: fcs_res.meta.max_prims as u32,
                        vertex_bytes: 0,
                        max_groups,
                        idx_region,
                        draw_args_offset: K_DRAW_ARGS_OFFSET,
                        trash_offset: K_TRASH_OFFSET,
                        numthreads_x: req.ms_meta.numthreads_x,
                        numthreads_y: req.ms_meta.numthreads_y,
                        numthreads_z: req.ms_meta.numthreads_z,
                        index_size: fcs_res.meta.index_size as u16,
                        flags: f_flags,
                        cs_size: cs_bin.len() as u32,
                        vs_size: vs_bin.len() as u32,
                        cs_crc32: crc32_ieee(&cs_bin),
                        vs_crc32: crc32_ieee(&vs_bin),
                        reserved: [0; 2],
                    };
                    fast_cs = cs_bin;
                    fast_vs = vs_bin;
                }
            }
        }
    }

    // 2b. TIER-0 direct pull-VS (non-fatal: keeps fast on failure).
    if can_try_fast
        && !has_as
        && req.ms_meta.output_topology == 3
        && !fast_cs.is_empty()
        && !fast_vs.is_empty()
    {
        let sanitize_nan = !req.trust_asset_finite;
        if let Ok(t0_res) = convert_ms_to_pull_vs_from_dxbc(req.ms_bytes, sanitize_nan) {
            if let Ok(t0_bin) = dxc.assemble_and_validate(&t0_res.ll) {
                if !t0_bin.is_empty() {
                    let t0_crc = crc32_ieee(&t0_bin);
                    if t0_crc != 0 {
                        set_tier0_vs_meta(&mut meta, t0_bin.len() as u32, t0_crc);
                        tier0_vs = t0_bin;
                    }
                }
            }
        }
    }

    let crc = compute_bundle_crc_ex(
        &meta,
        &fast_cs,
        &fast_vs,
        &fallback_cs,
        &fallback_vs,
        if as_cs.is_empty() { None } else { Some(&as_cs) },
        if tier0_vs.is_empty() {
            None
        } else {
            Some(&tier0_vs)
        },
    );
    meta.bundle_crc32 = crc;

    // Persist atomically to cache directory.
    let _ = fs::create_dir_all(&bundle_dir);
    if !fast_cs.is_empty() {
        let _ = write_atomic(&bundle_dir.join("fast_cs.dxil"), &fast_cs);
    }
    if !fast_vs.is_empty() {
        let _ = write_atomic(&bundle_dir.join("fast_vs.dxil"), &fast_vs);
    }
    let _ = write_atomic(&bundle_dir.join("fallback_cs.dxil"), &fallback_cs);
    let _ = write_atomic(&bundle_dir.join("fallback_vs.dxil"), &fallback_vs);
    if !as_cs.is_empty() {
        let _ = write_atomic(&bundle_dir.join("as_cs.dxil"), &as_cs);
    }
    if !tier0_vs.is_empty() {
        let _ = write_atomic(&bundle_dir.join("tier0_vs.dxil"), &tier0_vs);
    }
    let _ = write_atomic(&bundle_dir.join("meta.bin"), &meta.to_le_bytes());
    let _ = write_atomic(
        &bundle_dir.join("bundle.crc32"),
        format!("{:08x}\n", meta.bundle_crc32).as_bytes(),
    );

    TranslatedBundle {
        ok: true,
        from_cache: false,
        bundle_dir,
        meta,
        artifact_crc32: crc,
        fast_cs,
        fast_vs,
        fallback_cs,
        fallback_vs,
        as_cs,
        tier0_vs,
        reason: "ok".to_string(),
    }
}
