//! Mesh/Amplification Shader emulation engine (`mesh-hybrid-rs`).
//!
//! Production emulation runtime for D3D12 Mesh and Amplification Shaders on
//! GPUs without native DirectX 12 Ultimate support:
//! - [`track`]: `ClState` dirty-tracking and lazy restore (`flush_emu_state_if_active`)
//! - [`stream`]: `D3D12_PIPELINE_STATE_STREAM_DESC` parser and 8-byte-aligned builder
//! - [`logic`]: pure validation, variant selection, chunking, upload slot tokens,
//!   and command signature parsing (up to 64 arguments)
//! - [`cache`]: O(1) RAM caches (`mesh_registry.bin`, `pipeline_lib.bin` MHPL v1,
//!   `pso_cache.bin` v2, stand-in blobs, RS dedup), capture sidecars, and DXIL bundles
//! - [`root_sig`]: `space 999` root signature rewriting and canonicalization
//! - [`engine`]: `handle_create_mesh_pipeline_state`, `handle_dispatch_mesh`,
//!   `try_handle_execute_indirect_mesh`, `AS + MS`, `LINE`, `FAST_R16`

pub mod cache;
pub mod engine;
pub mod logic;
pub mod root_sig;
pub mod standin;
pub mod stream;
pub mod topo_cache;
pub mod track;

/// Emulation scratch space register set (`space 999`).
pub const EMU_SCRATCH_SPACE: u32 = 999;

/// Converter ABI expected by the emulation engine.
pub const EMU_CONVERT_ABI: u32 = mh_abi::registry::CONVERT_ABI_CURRENT;

/// `ID3D12GraphicsCommandList6::DispatchMesh` vtable slot index.
pub const DISPATCH_MESH_SLOT: usize = mh_d3d12_raw::vtables::slots::CL_DISPATCH_MESH;

/// Scratch layout offsets aligned with `mh_dxil::meta`.
pub mod scratch {
    pub const DRAW_ARGS_OFFSET: u64 = mh_dxil::meta::K_DRAW_ARGS_OFFSET as u64;
    pub const TRASH_OFFSET: u64 = mh_dxil::meta::K_TRASH_OFFSET as u64;
    pub const AS_HEADER_OFFSET: u64 = mh_dxil::meta::K_AS_HEADER_OFFSET as u64;
    pub const AS_WORKLIST_OFFSET: u64 = mh_dxil::meta::K_AS_WORKLIST_OFFSET as u64;
    pub const AS_PAYLOAD_POOL_OFFSET: u64 = mh_dxil::meta::K_AS_PAYLOAD_POOL_OFFSET as u64;
    pub const AS_MAX_PAYLOAD_BYTES: usize = mh_dxil::meta::K_AS_MAX_PAYLOAD_BYTES as usize;
    pub const MAX_COMMAND_SIGNATURE_ARGS: u32 = 64;
}

pub use cache::{
    init_paths as init, queue_rs_sidecar, queue_shader_sidecar, trace_cl_rs_event,
    trace_host_root_param, trace_root_param, trace_roots_enabled, trace_roots_event,
    trace_roots_line, write_capture_line,
};
pub use engine::{
    cl_emu_active, cl_emu_compute_active, cl_emu_graphics_active, cl_stage_emu_flags,
    debug_barrier_fusion_stats, debug_indirect_skip_count, debug_inflight_wait_count,
    debug_max_observed_inflight,
    debug_reset_inflight_stats, debug_reset_scratch_stats, debug_scratch_clamped,
    debug_scratch_fast_slot_count, debug_scratch_fusion_batch_cap, debug_scratch_ranges,
    debug_scratch_total_bytes, debug_topo_cache_stats, debug_topo_fence_queries,
    debug_topo_plan_stats, debug_upload_slots,
    flush_emu_state_if_active, flush_pending_dispatches, get_device_native16,
    handle_create_mesh_pipeline_state, handle_dispatch_mesh, handle_dispatch_mesh_reason,
    handle_execute_command_lists, handle_execute_indirect_mesh, is_emu_pso,
    is_mesh_command_signature, on_cl_destroyed, on_cl_reset, on_device_created,
    on_device_destroyed, prepare_new_compute_root_signature,
    prepare_new_graphics_root_signature, register_command_signature,
    restore_host_compute_state_if_dirty, restore_host_graphics_state_if_dirty,
    set_barrier_fusion_override, set_device_native16, take_scratch_alloc_diag,
    try_handle_execute_indirect_mesh, try_handle_execute_indirect_mesh_reason, EmuClOps,
    EmuDeviceOps, ExecuteIndirectOutcome, PfnQueueExecuteCommandLists, ScratchDebugRange,
};
pub use logic::{
    max_inflight_submissions, set_max_inflight_override, set_scratch_pool_mb_override,
    ScratchAllocDiag, SCRATCH_FUSION_BATCH_CAP,
};
pub use track::{mark_emu_compute_dirty, mark_emu_graphics_dirty};
pub use root_sig::{
    build_host_root_signature_blob, build_root_signature_variants,
    build_root_signature_variants_diag, canonicalize_root_signature, register_root_signature,
    register_root_signature_ext, set_root_sig_api, RootSigRewrite,
};
pub use stream::{AlignedStreamBuf, StreamView};
pub use topo_cache::{
    debug_reset_topo_analysis_stats, debug_reset_topo_dynamic_stats, debug_topo_active_direct_entries,
    debug_topo_active_entries, debug_topo_analysis_calls, debug_topo_cl_bypass_skips,
    debug_topo_dynamic_skips, debug_topo_inv_queue_pushes, debug_topo_ms_pool_len,
    notify_descriptor_mutated,
    notify_pso_released, notify_resource_mutated, register_ms_dxbc_for_topo,
    register_tracked_buffer, set_topo_cache_enabled_override, topo_cache_enabled,
    unregister_tracked_buffer, TOPO_CL_MISS_BYPASS_THRESHOLD, TOPO_LOW_HIT_ANALYSIS_BUDGET,
    TOPO_LOW_HIT_REPROBE_INTERVAL,
};
