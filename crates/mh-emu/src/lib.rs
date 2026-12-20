//! Mesh/Amplification Shader emulation engine (`mesh-hybrid-rs`).
//!
//! Planned for Hito 3:
//! - `ClState` dirty-tracking and lazy restore (`FlushEmuStateIfActive`)
//! - `AS + MS` emulation pipeline using scratch layout `space 999`
//! - `ExecuteIndirect` (up to 64 indirect args)
//! - `ID3D12PipelineLibrary1` prewarmed pipeline reuse and `pso_cache.bin` v2 fallback

/// Emulation scratch space register set (`space 999`).
pub const EMU_SCRATCH_SPACE: u32 = 999;

/// Converter ABI expected by the emulation engine.
pub const EMU_CONVERT_ABI: u32 = mh_abi::registry::CONVERT_ABI_CURRENT;

/// `ID3D12GraphicsCommandList6::DispatchMesh` vtable slot index.
pub const DISPATCH_MESH_SLOT: usize = mh_d3d12_raw::vtables::slots::CL_DISPATCH_MESH;

/// Scratch layout offsets aligned with `docs/HITO7_AS_DESIGN.md`.
pub mod scratch {
    pub const DRAW_ARGS_OFFSET: u64 = 0x1000_0000;
    pub const TRASH_OFFSET: u64 = 0x1001_0000;
    pub const AS_HEADER_OFFSET: u64 = 0x1011_0000;
    pub const AS_WORKLIST_OFFSET: u64 = 0x1011_0100;
    pub const AS_PAYLOAD_POOL_OFFSET: u64 = 0x1051_0100;
    pub const AS_MAX_PAYLOAD_BYTES: usize = 16_384;
    pub const MAX_COMMAND_SIGNATURE_ARGS: u32 = 64;
}
