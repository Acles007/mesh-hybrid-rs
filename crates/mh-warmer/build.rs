//! Build script for `mesh_warmer`: exports the Agility SDK data symbols
//! (`D3D12SDKVersion`, `D3D12SDKPath`) from the PE so the D3D12 loader reads
//! `<exe>\D3D12\D3D12Core.dll` even when Windows Developer Mode is disabled.

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    let target_os = std::env::var("CARGO_CFG_TARGET_OS").unwrap_or_default();
    let target_env = std::env::var("CARGO_CFG_TARGET_ENV").unwrap_or_default();
    if target_os == "windows" && target_env == "msvc" {
        // Applied only to the `mesh_warmer` binary so test/example binaries do
        // not reference data symbols they do not define.
        println!("cargo:rustc-link-arg-bin=mesh_warmer=/EXPORT:D3D12SDKVersion,DATA");
        println!("cargo:rustc-link-arg-bin=mesh_warmer=/EXPORT:D3D12SDKPath,DATA");
    }
}
