//! `d3d12.dll` proxy cdylib scaffold for `mesh-hybrid-rs`.
//!
//! Planned for Hito 3:
//! - `.def` export table generated via `build.rs`
//! - `core::arch::global_asm!` forwarding thunks to `System32\d3d12.dll`
//! - COM vtable hooks (`ID3D12Device*`, `ID3D12GraphicsCommandList*`, `ID3D12CommandQueue`, `ID3D12PipelineLibrary*`)
//!
//! Strictly NO static imports from `d3d12.dll` or `dxcompiler.dll`.

use core::ffi::c_void;
use windows_sys::core::BOOL;
use windows_sys::Win32::Foundation::{HINSTANCE, TRUE};

/// Re-exports used to validate the Hito 0 crate wiring without adding dead code.
pub fn proxy_abi_version() -> u32 {
    let _ = mh_d3d12_raw::vtables::slots::CL_DISPATCH_MESH;
    let _ = mh_emu::EMU_SCRATCH_SPACE;
    mh_abi::registry::CONVERT_ABI_CURRENT
}

/// Stub DLL entry point for Hito 0 scaffolding.
#[no_mangle]
pub extern "system" fn DllMain(_module: HINSTANCE, _reason: u32, _reserved: *mut c_void) -> BOOL {
    TRUE
}
