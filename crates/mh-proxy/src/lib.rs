//! `d3d12.dll` proxy cdylib for `mesh-hybrid-rs`.
//!
//! Fase 3A:
//! - Exact 70-export `.def` table (`d3d12.def` via `build.rs`)
//! - `core::arch::global_asm!` forwarding thunks to `System32\d3d12.dll`
//! - Anti-recursion dynamic loader with Agility SDK deferred loading
//! - Thread-safe COM vtable hooks (`SlotTab`) on `ID3D12Device*`,
//!   `ID3D12GraphicsCommandList*`, `ID3D12CommandQueue`, `ID3D12PipelineLibrary*`,
//!   `ID3D12DeviceFactory`, and `ID3D12SDKConfiguration1`
//!
//! Strictly NO static imports from `d3d12.dll`, `dxgi.dll`, or `dxcompiler.dll`.

mod hooks;
mod slottab;
mod stubs;

use core::ffi::c_void;
use core::ptr;
use core::sync::atomic::{AtomicPtr, AtomicU8, Ordering};
use std::path::PathBuf;
use std::sync::{Mutex, OnceLock};

use mh_d3d12_raw::guids::{guid_eq, CLSID_D3D12_DEVICE_FACTORY, CLSID_D3D12_SDK_CONFIGURATION};
use mh_d3d12_raw::types::{
    D3DFeatureLevel, D3DRootSignatureVersion, D3D_FEATURE_LEVEL_12_1, D3D_FEATURE_LEVEL_12_2,
    E_NOINTERFACE, E_NOTIMPL,
};
use mh_d3d12_raw::vtables::{ID3DBlob, IUnknown};
use mh_d3d12_raw::{RealD3D12, GUID, HRESULT};
use windows_sys::core::BOOL;
use windows_sys::Win32::Foundation::{HINSTANCE, HMODULE, MAX_PATH, TRUE};
use windows_sys::Win32::System::LibraryLoader::{
    DisableThreadLibraryCalls, GetModuleFileNameW, GetModuleHandleW, GetProcAddress,
};
use windows_sys::Win32::System::SystemInformation::GetSystemDirectoryW;

const DLL_PROCESS_ATTACH: u32 = 1;

static SELF_MODULE: AtomicPtr<c_void> = AtomicPtr::new(ptr::null_mut());
static REAL_STATE: AtomicU8 = AtomicU8::new(0); // 0 = unloaded/retryable, 2 = ready
static REAL_LOAD_LOCK: Mutex<()> = Mutex::new(());
static REAL_D3D12: OnceLock<RealD3D12> = OnceLock::new();
static EMU_INIT: OnceLock<()> = OnceLock::new();

fn module_dir(module: HMODULE) -> PathBuf {
    let mut buf = vec![0u16; MAX_PATH as usize];
    // SAFETY: `buf` has capacity `MAX_PATH` UTF-16 code units.
    let n = unsafe { GetModuleFileNameW(module, buf.as_mut_ptr(), MAX_PATH) } as usize;
    if n == 0 || n >= buf.len() {
        return PathBuf::new();
    }
    let s = String::from_utf16_lossy(&buf[..n]);
    PathBuf::from(s)
        .parent()
        .map(|p| p.to_path_buf())
        .unwrap_or_default()
}

fn ensure_emu_init(real: &RealD3D12) {
    let _ = EMU_INIT.get_or_init(|| {
        let self_mod = SELF_MODULE.load(Ordering::Acquire) as HMODULE;
        let proxy_dir = module_dir(self_mod);
        let exe_dir = module_dir(ptr::null_mut());
        let log_dir = std::env::var("MESH_HYBRID_LOG_DIR")
            .ok()
            .filter(|s| !s.is_empty())
            .map(PathBuf::from)
            .unwrap_or_else(|| proxy_dir.join("logs"));
        mh_emu::init(proxy_dir, exe_dir, log_dir);
        mh_emu::set_root_sig_api(
            real.serialize_versioned_root_signature,
            real.create_versioned_rs_deserializer,
        );
    });
}

/// Re-exports used to validate crate wiring.
pub fn proxy_abi_version() -> u32 {
    let _ = mh_d3d12_raw::vtables::slots::CL_DISPATCH_MESH;
    let _ = mh_emu::EMU_SCRATCH_SPACE;
    mh_abi::registry::CONVERT_ABI_CURRENT
}

/// Checks whether loading `System32\d3d12.dll` should be deferred out of `DllMain`
/// when the host executable declares an Agility SDK (`D3D12SDKPath` / `D3D12SDKVersion`).
fn should_defer_real_load() -> bool {
    // SAFETY: Null returns the host executable module handle without incrementing refcount.
    let exe: HMODULE = unsafe { GetModuleHandleW(ptr::null()) };
    if exe.is_null() {
        return false;
    }
    // SAFETY: `exe` is valid; C string literals are NUL-terminated.
    let sdk_path_sym = unsafe { GetProcAddress(exe, c"D3D12SDKPath".as_ptr() as *const u8) };
    // SAFETY: `exe` is valid; C string literal is NUL-terminated.
    let sdk_ver_sym = unsafe { GetProcAddress(exe, c"D3D12SDKVersion".as_ptr() as *const u8) };
    let (Some(sdk_path_fn), Some(_)) = (sdk_path_sym, sdk_ver_sym) else {
        return false;
    };
    let sdk_path_ptr = sdk_path_fn as *const () as *const *const u8;
    // SAFETY: `D3D12SDKPath` is exported as `const char*` data in Agility SDK hosts.
    let sdk_path_val = unsafe { *sdk_path_ptr };
    if !sdk_path_val.is_null() {
        return false;
    }

    let mut sys = [0u16; MAX_PATH as usize];
    // SAFETY: `sys` has capacity `MAX_PATH` UTF-16 code units.
    let n = unsafe { GetSystemDirectoryW(sys.as_mut_ptr(), MAX_PATH) } as usize;
    if n == 0 || n + 11 >= sys.len() {
        return false;
    }
    let suffix = b"\\d3d12.dll\0";
    for (i, &b) in suffix.iter().enumerate() {
        sys[n + i] = b as u16;
    }
    // SAFETY: `sys` is NUL-terminated UTF-16.
    let sys_loaded = unsafe { GetModuleHandleW(sys.as_ptr()) };
    sys_loaded.is_null()
}

/// Ensures `System32\d3d12.dll` is loaded and all 66 forwarding stubs are resolved.
/// Retryable on transient failure (never caches a permanent load failure).
/// When `init_emu` is true (never inside `DllMain`), initializes `mh-emu` paths and
/// root-signature API pointers.
fn ensure_real_loaded(init_emu: bool) -> Option<&'static RealD3D12> {
    let real = if REAL_STATE.load(Ordering::Acquire) == 2 {
        REAL_D3D12.get()
    } else {
        let _guard = match REAL_LOAD_LOCK.lock() {
            Ok(g) => g,
            Err(poisoned) => poisoned.into_inner(),
        };
        if REAL_STATE.load(Ordering::Relaxed) == 2 {
            REAL_D3D12.get()
        } else {
            let self_mod = SELF_MODULE.load(Ordering::Acquire) as HMODULE;
            let loaded = RealD3D12::load(self_mod).ok()?;
            stubs::resolve_all_stubs(&loaded);
            let _ = REAL_D3D12.set(loaded);
            REAL_STATE.store(2, Ordering::Release);
            REAL_D3D12.get()
        }
    }?;
    if init_emu {
        ensure_emu_init(real);
    }
    Some(real)
}

// ---------------------------------------------------------------------------
// Locally intercepted exports (referenced by `d3d12.def` via non-dllexport
// COFF `.global` thunks so `rustc` does not auto-export internal symbols)
// ---------------------------------------------------------------------------

/// Proxy export for `D3D12CreateDevice` (`@101`).
///
/// # Safety
/// Caller must pass valid COM pointers per the `D3D12CreateDevice` contract.
unsafe extern "system" fn proxy_d3d12_create_device(
    p_adapter: *mut IUnknown,
    minimum_feature_level: D3DFeatureLevel,
    riid: *const GUID,
    pp_device: *mut *mut c_void,
) -> HRESULT {
    let Some(real) = ensure_real_loaded(true) else {
        return E_NOTIMPL;
    };
    let Some(create_dev) = real.create_device else {
        return E_NOTIMPL;
    };
    // SAFETY: Forwards exact caller arguments to `System32\d3d12.dll!D3D12CreateDevice`.
    let mut hr = unsafe { create_dev(p_adapter, minimum_feature_level, riid, pp_device) };
    if hr < 0 && minimum_feature_level == D3D_FEATURE_LEVEL_12_2 {
        // SAFETY: Retry with feature level 12_1 if runtime/GPU rejects 12_2.
        let hr121 = unsafe { create_dev(p_adapter, D3D_FEATURE_LEVEL_12_1, riid, pp_device) };
        if hr121 >= 0 {
            hr = hr121;
            hooks::set_spoof_12_2(true);
        }
    }
    if hr >= 0 && !pp_device.is_null() {
        // SAFETY: Call succeeded and `pp_device` is non-null.
        let dev = unsafe { *pp_device };
        if !dev.is_null() {
            // SAFETY: `dev` is the newly created COM device.
            unsafe { hooks::hook_device(dev) };
        }
    }
    hr
}

/// Proxy export for `D3D12GetInterface` (`@111`).
///
/// # Safety
/// Caller must pass valid GUID and output pointers per the `D3D12GetInterface` contract.
unsafe extern "system" fn proxy_d3d12_get_interface(
    rclsid: *const GUID,
    riid: *const GUID,
    ppv_debug: *mut *mut c_void,
) -> HRESULT {
    let Some(real) = ensure_real_loaded(true) else {
        return E_NOINTERFACE;
    };
    let Some(get_iface) = real.get_interface else {
        return E_NOINTERFACE;
    };
    // SAFETY: Forwards exact caller arguments to `System32\d3d12.dll!D3D12GetInterface`.
    let hr = unsafe { get_iface(rclsid, riid, ppv_debug) };
    if hr < 0 || rclsid.is_null() || ppv_debug.is_null() {
        return hr;
    }
    // SAFETY: Call succeeded and both pointers are non-null.
    let obj = unsafe { *ppv_debug };
    if obj.is_null() {
        return hr;
    }
    // SAFETY: `rclsid` is non-null and readable per caller contract.
    let clsid = unsafe { &*rclsid };
    if guid_eq(clsid, &CLSID_D3D12_DEVICE_FACTORY) {
        // SAFETY: Returned object matches `CLSID_D3D12_DEVICE_FACTORY`.
        unsafe { hooks::hook_factory(obj) };
    } else if guid_eq(clsid, &CLSID_D3D12_SDK_CONFIGURATION) {
        // SAFETY: Returned object matches `CLSID_D3D12_SDK_CONFIGURATION`.
        unsafe { hooks::hook_sdk_config(obj) };
    }
    hr
}

/// Proxy export for `D3D12SerializeRootSignature` (`@116`).
///
/// # Safety
/// Caller must pass valid descriptor and blob output pointers.
unsafe extern "system" fn proxy_d3d12_serialize_root_signature(
    p_root_signature: *const c_void,
    version: D3DRootSignatureVersion,
    pp_blob: *mut *mut ID3DBlob,
    pp_error_blob: *mut *mut ID3DBlob,
) -> HRESULT {
    let Some(real) = ensure_real_loaded(true) else {
        return E_NOTIMPL;
    };
    let Some(serialize_rs) = real.serialize_root_signature else {
        return E_NOTIMPL;
    };
    // SAFETY: Passthrough to `System32\d3d12.dll!D3D12SerializeRootSignature`.
    unsafe { serialize_rs(p_root_signature, version, pp_blob, pp_error_blob) }
}

/// Proxy export for `D3D12SerializeVersionedRootSignature` (`@117`).
///
/// # Safety
/// Caller must pass valid descriptor and blob output pointers.
unsafe extern "system" fn proxy_d3d12_serialize_versioned_root_signature(
    p_root_signature: *const c_void,
    pp_blob: *mut *mut ID3DBlob,
    pp_error_blob: *mut *mut ID3DBlob,
) -> HRESULT {
    let Some(real) = ensure_real_loaded(true) else {
        return E_NOTIMPL;
    };
    let Some(serialize_vrs) = real.serialize_versioned_root_signature else {
        return E_NOTIMPL;
    };
    // SAFETY: Passthrough to `System32\d3d12.dll!D3D12SerializeVersionedRootSignature`.
    unsafe { serialize_vrs(p_root_signature, pp_blob, pp_error_blob) }
}

/// Minimal loader-lock-safe DLL entry point.
///
/// # Safety
/// Invoked by the Windows OS loader with a valid `HINSTANCE` for this DLL.
unsafe extern "system" fn dll_main(
    module: HINSTANCE,
    reason: u32,
    _reserved: *mut c_void,
) -> BOOL {
    if reason == DLL_PROCESS_ATTACH {
        // SAFETY: `module` is the DLL's own handle during `DLL_PROCESS_ATTACH`.
        unsafe { DisableThreadLibraryCalls(module) };
        SELF_MODULE.store(module, Ordering::Release);
        if !should_defer_real_load() {
            let _ = ensure_real_loaded(false);
        }
    }
    TRUE
}

#[cfg(target_arch = "x86_64")]
core::arch::global_asm!(
    ".global Proxy_D3D12CreateDevice",
    "Proxy_D3D12CreateDevice:",
    "    jmp {create_device}",
    ".global Proxy_D3D12GetInterface",
    "Proxy_D3D12GetInterface:",
    "    jmp {get_interface}",
    ".global Proxy_D3D12SerializeRootSignature",
    "Proxy_D3D12SerializeRootSignature:",
    "    jmp {serialize_rs}",
    ".global Proxy_D3D12SerializeVersionedRootSignature",
    "Proxy_D3D12SerializeVersionedRootSignature:",
    "    jmp {serialize_vrs}",
    ".global DllMain",
    "DllMain:",
    "    jmp {dll_main}",
    create_device = sym proxy_d3d12_create_device,
    get_interface = sym proxy_d3d12_get_interface,
    serialize_rs = sym proxy_d3d12_serialize_root_signature,
    serialize_vrs = sym proxy_d3d12_serialize_versioned_root_signature,
    dll_main = sym dll_main,
);
