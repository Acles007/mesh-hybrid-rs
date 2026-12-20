//! Offline PSO warmer CLI scaffold (`mesh_warmer.exe`).
//!
//! Planned for Hito 2:
//! - Parallel precompilation with `rayon`
//! - `--pipeline-lib <path>` and `--target-exe <game.exe>`
//! - `D3D12Core.dll` runtime identity matching (`adapter_luid` + `driver_version`)

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.iter().any(|a| a == "--help" || a == "-h") {
        println!(
            "mesh_warmer {} (Hito 0 scaffold)\n\
             Planned flags: --registry <path> --cache-root <dir> --pso-cache <path> \
             --pipeline-lib <path> --target-exe <game.exe>",
            env!("CARGO_PKG_VERSION")
        );
    } else {
        println!(
            "mesh_warmer {}: Hito 0 scaffold (convert_abi={}, dev_pl_slot={})",
            env!("CARGO_PKG_VERSION"),
            mh_abi::registry::CONVERT_ABI_CURRENT,
            mh_d3d12_raw::vtables::slots::DEV_CREATE_PIPELINE_LIBRARY
        );
    }
}
