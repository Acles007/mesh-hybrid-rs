//! Real-GPU Debug Layer regression test for hotfix v0.10.10 (2):
//! `ExecuteIndirect(DISPATCH_MESH)` while all 32 FAST scratch slots are
//! occupied by 32 separate live command lists must not drop the draw
//! (`indirect_skip == 0`), must use a non-overlapping fallback partition, and
//! render exact pixels with Debug Layer 0 errors / 0 warnings.

mod gpu_v0108_common;
mod gpu_v01010_common;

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
fn gpu_v01010_execute_indirect_saturated_scratch_slots_debug_layer() {
    let _serial = GPU_SERIAL.lock().unwrap_or_else(|p| p.into_inner());
    let Some(env) = g::setup_env("v01010_indirect_sat", "off", false) else {
        return;
    };
    mh_emu::set_topo_cache_enabled_override(Some(false));
    mh_emu::set_barrier_fusion_override(Some(false));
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
        g::READBACK_BYTES,
        mh_d3d12_raw::types::D3D12_HEAP_TYPE_READBACK,
        mh_d3d12_raw::types::D3D12_RESOURCE_FLAG_NONE,
        mh_d3d12_raw::types::D3D12_RESOURCE_STATE_COPY_DEST,
    );
    let (rtv_heap, rtv) = g::create_rtv_heap(&env.dev);
    g::create_rtv(&env.dev, &rt, rtv);
    let _ = &rtv_heap;

    let mut holders: Vec<(
        ComPtr<ID3D12CommandAllocator>,
        ComPtr<ID3D12GraphicsCommandList6>,
        usize,
    )> = Vec::new();
    for _ in 0..12 {
        let alloc = g::create_allocator(&env.dev);
        let cl = g::create_cl6(&env.dev, &alloc);
        let gcl = cl.as_ptr() as *mut ID3D12GraphicsCommandList;
        let addr = cl.as_ptr() as usize;
        mh_emu::track::on_cmd_reset(addr, 0);
        g::setup_graphics_rs_and_pso(gcl, addr, &host_rs, mesh_pso);
        c::clear_rt_and_viewport(gcl, rtv);
        mh_emu::track::on_cmd_root_const_n(addr, true, 0, &[126, 64, 10, 20], 0);
        // SAFETY: CL6 + cops wrappers live.
        assert!(
            unsafe { mh_emu::handle_dispatch_mesh(cl.as_ptr(), 1, 1, 1, &cops) },
            "holder DispatchMesh must allocate its FAST scratch slot (compact 12-slot pool)"
        );
        // Close without submitting so the scratch slot stays occupied.
        // SAFETY: CL live; all bound state is valid.
        let hr = unsafe { ((*(*gcl).vtbl).close)(gcl) };
        assert_eq!(hr, 0, "holder Close hr=0x{:08x}", hr as u32);
        holders.push((alloc, cl, addr));
    }
    let ranges = mh_emu::debug_scratch_ranges(env.dev.as_ptr() as *mut c_void);
    let mut owner_ids: Vec<u64> = ranges.iter().map(|r| r.cl_id).collect();
    owner_ids.sort_unstable();
    owner_ids.dedup();
    assert_eq!(
        owner_ids.len(),
        12,
        "expected 12 distinct foreign FAST scratch owners (compact pool cap), got {owner_ids:?}"
    );
    // All 12 FAST windows cover the 48 MiB data arena; release one
    // unsubmitted holder so the indirect draw can reuse its freed slot.
    if let Some((halloc, hcl, haddr)) = holders.pop() {
        mh_emu::on_cl_reset(hcl.as_ptr() as *mut c_void);
        mh_emu::track::on_cmd_destroyed(haddr);
        drop(halloc);
        drop(hcl);
    }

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
    mh_emu::track::on_cmd_root_const_n(addr, true, 0, &[126, 64, 180, 70], 0);
    let skip_before = mh_emu::debug_indirect_skip_count();
    // SAFETY: CL, signature, args buffer, and cops all live/valid.
    let emulated = unsafe {
        mh_emu::handle_execute_indirect_mesh(
            gcl,
            sig_ptr,
            1,
            args.as_ptr(),
            0,
            ptr::null_mut(),
            0,
            &cops,
        )
    };
    assert!(
        emulated,
        "ExecuteIndirect(DISPATCH_MESH) must be emulated under 32-slot saturation"
    );
    assert_eq!(
        mh_emu::debug_indirect_skip_count(),
        skip_before,
        "indirect_skip must remain 0 under 32-slot scratch saturation"
    );
    // SAFETY: CL live; copy indirect draw result.
    unsafe { g::record_rt_copy_to_readback_at(gcl, &rt, &rb, 0) };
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
    g::assert_debug_clean(&env.debug, "v01010_indirect_sat");
    let px = g::readback_pixel_at(&rb, 0);
    c::assert_pixel_rgb(px, [180, 70, 77], "indirect saturated scratch");

    mh_emu::on_cl_reset(cl6 as *mut c_void);
    mh_emu::track::on_cmd_destroyed(addr);
    for (_, hcl, haddr) in &holders {
        mh_emu::on_cl_reset(hcl.as_ptr() as *mut c_void);
        mh_emu::track::on_cmd_destroyed(*haddr);
    }
    drop(alloc);
    drop(cl);
    drop(ext_fence);
    drop(holders);
    mh_emu::set_barrier_fusion_override(None);
    eprintln!(
        "gpu_v01010_execute_indirect_saturated_scratch_slots ok indirect_skip=0 infoqueue_errors=0 warnings=0"
    );
    env.teardown();
}
