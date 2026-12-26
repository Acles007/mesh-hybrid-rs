//! Real-GPU Debug Layer regression test for hotfix v0.10.13 (Block 2 + Block 1):
//! the compact slot-run bitmap allocator must support >12 concurrent FAST
//! scratch owners (v0.10.12 falsely dropped draws when 12 fixed 4 MiB windows
//! filled the 48 MiB arena). Holds 32 live closed-unsubmitted command lists
//! each owning a DispatchMesh scratch slot, then records a direct
//! `DispatchMesh` and an `ExecuteIndirect(DISPATCH_MESH)` on a fresh CL.
//! Asserts both are emulated with reason `"none"`, zero indirect skips, zero
//! clamped allocations, exact pixels for both draws and Debug Layer 0/0.

mod gpu_v01010_common;
mod gpu_v0108_common;

use core::ffi::c_void;
use core::ptr;
use std::sync::Mutex;

use mh_d3d12_raw::types::D3D12_ROOT_SIGNATURE_FLAG_ALLOW_INPUT_ASSEMBLER_INPUT_LAYOUT;
use mh_d3d12_raw::vtables::{
    ID3D12CommandAllocator, ID3D12CommandList, ID3D12GraphicsCommandList,
    ID3D12GraphicsCommandList6,
};
use mh_d3d12_raw::ComPtr;

use gpu_v01010_common as c;
use gpu_v0108_common as g;
use g::D3D12_RESOURCE_STATE_RENDER_TARGET;

static GPU_SERIAL: Mutex<()> = Mutex::new(());

#[test]
fn gpu_v01013_scratch_slot_runs_direct_and_indirect_reasons_debug_layer() {
    let _serial = GPU_SERIAL.lock().unwrap_or_else(|p| p.into_inner());
    let Some(env) = g::setup_env("v01013_scratch_slots", "off", false) else {
        return;
    };
    mh_emu::set_scratch_pool_mb_override(Some(96));
    mh_emu::set_topo_cache_enabled_override(Some(false));
    mh_emu::set_barrier_fusion_override(Some(false));
    mh_emu::debug_reset_scratch_stats();
    let skip_before = mh_emu::debug_indirect_skip_count();

    let cops = g::cl_ops();
    let params = c::one_const_params();
    let blob = g::build_rs_blob(
        &env.d3d,
        &params,
        D3D12_ROOT_SIGNATURE_FLAG_ALLOW_INPUT_ASSEMBLER_INPUT_LAYOUT,
    );
    let host_rs = g::register_host_rs(&env.dev, &blob);
    let ms_dxil = env
        .dxc
        .compile_hlsl(c::MS_DYN_COLOR, "ms_6_5", "main")
        .expect("compile dynamic MS");
    let ps_dxil = env
        .dxc
        .compile_hlsl(c::PS_COLOR_FROM_NRM, "ps_6_5", "main")
        .expect("compile PS");
    let mesh_pso = g::create_mesh_pso(&env.dev2, &host_rs, &ms_dxil, &ps_dxil);

    let rt = g::create_texture2d_rt(&env.dev);
    let rb = g::create_buffer(
        &env.dev,
        3 * g::READBACK_BYTES,
        mh_d3d12_raw::types::D3D12_HEAP_TYPE_READBACK,
        mh_d3d12_raw::types::D3D12_RESOURCE_FLAG_NONE,
        mh_d3d12_raw::types::D3D12_RESOURCE_STATE_COPY_DEST,
    );
    let (rtv_heap, rtv) = g::create_rtv_heap(&env.dev);
    g::create_rtv(&env.dev, &rt, rtv);
    let _ = &rtv_heap;

    let dev_ptr = env.dev.as_ptr() as *mut c_void;

    // 32 live closed-unsubmitted CLs each with one DispatchMesh: every owner
    // occupies a distinct bitmap run and stays alive (would have saturated the
    // old 12-window / 48 MiB layout after 12 holders).
    let mut holders: Vec<(
        ComPtr<ID3D12CommandAllocator>,
        ComPtr<ID3D12GraphicsCommandList6>,
        usize,
    )> = Vec::new();
    for i in 0..32u32 {
        let alloc = g::create_allocator(&env.dev);
        let cl = g::create_cl6(&env.dev, &alloc);
        let gcl = cl.as_ptr() as *mut ID3D12GraphicsCommandList;
        let addr = cl.as_ptr() as usize;
        mh_emu::track::on_cmd_reset(addr, 0);
        g::setup_graphics_rs_and_pso(gcl, addr, &host_rs, mesh_pso);
        c::clear_rt_and_viewport(gcl, rtv);
        mh_emu::track::on_cmd_root_const_n(addr, true, 0, &[126, 64, 10, 20], 0);
        // SAFETY: CL6 + cops wrappers live.
        let (emulated, reason) =
            unsafe { mh_emu::handle_dispatch_mesh_reason(cl.as_ptr(), 1, 1, 1, &cops) };
        assert!(emulated, "holder {i}: DispatchMesh must be emulated (reason={reason})");
        assert_eq!(reason, "none", "holder {i}: emulated reason must be none");
        // Close without submitting so the slot run stays owned.
        // SAFETY: CL live; all bound state is valid.
        let hr = unsafe { ((*(*gcl).vtbl).close)(gcl) };
        assert_eq!(hr, 0, "holder {i} Close hr=0x{:08x}", hr as u32);
        holders.push((alloc, cl, addr));
    }
    let fast_slots = mh_emu::debug_scratch_fast_slot_count(dev_ptr);
    assert_eq!(
        fast_slots, 749,
        "96 MiB pool override must expose 749 compact slots, got {fast_slots}"
    );
    let ranges = mh_emu::debug_scratch_ranges(dev_ptr);
    let mut owner_ids: Vec<u64> = ranges.iter().map(|r| r.cl_id).collect();
    owner_ids.sort_unstable();
    owner_ids.dedup();
    assert_eq!(
        owner_ids.len(),
        32,
        "expected 32 distinct foreign scratch owners, got {owner_ids:?}"
    );

    let sig_ptr = c::create_command_signature_dispatch_mesh(&env.dev);
    let args = c::create_upload_u32s(&env.dev, &[2, 1, 1, 0]);
    let alloc = g::create_allocator(&env.dev);
    let cl = g::create_cl6(&env.dev, &alloc);
    let cl6 = cl.as_ptr();
    let gcl = cl6 as *mut ID3D12GraphicsCommandList;
    let addr = cl6 as usize;
    mh_emu::track::on_cmd_reset(addr, 0);
    g::setup_graphics_rs_and_pso(gcl, addr, &host_rs, mesh_pso);
    c::clear_rt_and_viewport(gcl, rtv);

    // Direct DispatchMesh with 32 foreign owners live -> slot 32+, reason none.
    mh_emu::track::on_cmd_root_const_n(addr, true, 0, &[126, 64, 200, 60], 0);
    // SAFETY: CL6 + cops wrappers live.
    let (direct_ok, direct_reason) =
        unsafe { mh_emu::handle_dispatch_mesh_reason(cl6, 1, 1, 1, &cops) };
    assert!(direct_ok, "direct DispatchMesh must be emulated (reason={direct_reason})");
    assert_eq!(direct_reason, "none");
    // SAFETY: CL live; flush + copy RT to readback slot 0 + transition back.
    unsafe {
        mh_emu::flush_emu_state_if_active(gcl, &cops);
        g::record_rt_copy_to_readback_at(gcl, &rt, &rb, 0);
    }
    c::rt_transition(
        gcl,
        &rt,
        c::COPY_SOURCE_STATE,
        D3D12_RESOURCE_STATE_RENDER_TARGET,
    );

    // ExecuteIndirect(DISPATCH_MESH) on the same CL with a different color.
    // SAFETY: CL and RTV live; RT is in RENDER_TARGET state.
    unsafe {
        g::cl_clear_rtv(gcl, rtv, [0.0, 0.0, 0.0, 0.0]);
        g::set_gfx_consts(gcl, addr, 0, &[126, 64, 90, 210], 0);
    }
    // SAFETY: CL, signature, args buffer, and cops all live/valid.
    let (outcome, indirect_reason) = unsafe {
        mh_emu::try_handle_execute_indirect_mesh_reason(
            gcl,
            sig_ptr,
            1,
            args.as_ptr(),
            0,
            ptr::null_mut(),
            0,
            || cops,
        )
    };
    assert_eq!(
        outcome,
        mh_emu::ExecuteIndirectOutcome::Emulated,
        "ExecuteIndirect(DISPATCH_MESH) must be emulated with 32 foreign owners (reason={indirect_reason})"
    );
    assert_eq!(indirect_reason, "none");
    assert_eq!(mh_emu::debug_indirect_skip_count(), skip_before, "indirect skip count delta must be 0");
    assert_eq!(mh_emu::debug_scratch_clamped(), 0, "no scratch_clamped expected");
    // SAFETY: CL live; flush + copy indirect RT to readback slot 1 + transition back.
    unsafe {
        mh_emu::flush_emu_state_if_active(gcl, &cops);
        g::record_rt_copy_to_readback_at(gcl, &rt, &rb, g::READBACK_BYTES);
    }
    c::rt_transition(
        gcl,
        &rt,
        c::COPY_SOURCE_STATE,
        D3D12_RESOURCE_STATE_RENDER_TARGET,
    );

    // Another direct draw after indirect to prove the slot allocator keeps
    // allocating (3+ runs for this CL) without conflict.
    mh_emu::track::on_cmd_root_const_n(addr, true, 0, &[126, 64, 33, 177], 0);
    // SAFETY: CL6 + cops wrappers live.
    let (direct2_ok, direct2_reason) =
        unsafe { mh_emu::handle_dispatch_mesh_reason(cl6, 1, 1, 1, &cops) };
    assert!(direct2_ok, "second direct DispatchMesh must be emulated (reason={direct2_reason})");
    assert_eq!(direct2_reason, "none");

    // SAFETY: CL live; flush + copy RT to readback slot 2.
    unsafe {
        mh_emu::flush_emu_state_if_active(gcl, &cops);
        g::record_rt_copy_to_readback_at(gcl, &rt, &rb, 2 * g::READBACK_BYTES);
    }
    c::rt_transition(
        gcl,
        &rt,
        c::COPY_SOURCE_STATE,
        D3D12_RESOURCE_STATE_RENDER_TARGET,
    );
    // SAFETY: CL live; close.
    let hr = unsafe { ((*(*gcl).vtbl).close)(gcl) };
    assert_eq!(hr, 0, "CL Close hr=0x{:08x}", hr as u32);

    let lists = [cl6 as *mut ID3D12CommandList];
    g::submit_lists(&env.queue, &lists);
    let ext_fence = {
        let (_a, _c, f) = g::create_cmd_objects(&env.dev);
        f
    };
    g::signal_and_wait(&env.queue, &ext_fence, 1);
    assert_eq!(g::device_removed_reason(&env.dev), 0, "device removed");
    g::assert_debug_clean(&env.debug, "v01013_scratch_slots");

    // Slot 0 = direct [200,60,77]; slot 1 = ExecuteIndirect [90,210,77];
    // slot 2 = second direct [33,177,77].
    for y in 0..8u64 {
        for x in 0..8u64 {
            let off0 = y * u64::from(g::READBACK_ROW_PITCH) + x * 4;
            let px0 = g::readback_pixel_at(&rb, off0);
            c::assert_pixel_rgb(px0, [200, 60, 77], &format!("direct slot0 ({x},{y})"));
            let px1 = g::readback_pixel_at(&rb, g::READBACK_BYTES + off0);
            c::assert_pixel_rgb(px1, [90, 210, 77], &format!("indirect slot1 ({x},{y})"));
            let px2 = g::readback_pixel_at(&rb, 2 * g::READBACK_BYTES + off0);
            c::assert_pixel_rgb(px2, [33, 177, 77], &format!("direct2 slot2 ({x},{y})"));
        }
    }

    mh_emu::on_cl_reset(cl6 as *mut c_void);
    mh_emu::track::on_cmd_destroyed(addr);
    for (_, hcl, haddr) in &holders {
        mh_emu::on_cl_reset(hcl.as_ptr() as *mut c_void);
        mh_emu::track::on_cmd_destroyed(*haddr);
    }
    drop(alloc);
    drop(cl);
    drop(ext_fence);
    drop(args);
    drop(holders);
    drop(rb);
    drop(rt);
    mh_emu::set_barrier_fusion_override(None);
    mh_emu::set_topo_cache_enabled_override(None);
    mh_emu::set_scratch_pool_mb_override(None);
    mh_emu::debug_reset_scratch_stats();
    eprintln!(
        "gpu_v01013_scratch_slot_runs_direct_and_indirect ok fast_slots={fast_slots} owners=32 indirect_skip=0 clamped=0 infoqueue_errors=0 warnings=0"
    );
    env.teardown();
}
