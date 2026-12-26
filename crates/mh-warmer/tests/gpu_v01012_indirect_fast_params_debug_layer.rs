//! Real-GPU Debug Layer test for hotfix v0.10.12: FAST ExecuteIndirect
//! (DISPATCH_MESH) binds the marker CBV `[0,0,0,1]` and the shared 32-byte VS
//! params record written by the CS at `scratch + K_EMU_VS_PARAMS_OFFSET`.
//!
//! Covers:
//! - FAST compacted multi-command with 16-byte record stride (12 B mesh args
//!   + 4 B garbage) so offset +16 is the next command's non-zero dims/bytes;
//! - prefix root-constant ExecuteIndirect (stride 32, non-zero padding at
//!   +16/+28) with per-command colors;
//! - `debug_indirect_skip_count` unchanged, `debug_scratch_clamped == 0`,
//!   exact pixels and Debug Layer 0/0.

mod gpu_v01010_common;
mod gpu_v01011_common;
mod gpu_v0108_common;

use core::ffi::c_void;
use core::ptr;
use std::sync::Mutex;

use mh_d3d12_raw::types::D3D12_ROOT_SIGNATURE_FLAG_ALLOW_INPUT_ASSEMBLER_INPUT_LAYOUT;
use mh_d3d12_raw::vtables::{ID3D12CommandList, ID3D12GraphicsCommandList};

use gpu_v01010_common as c;
use gpu_v01011_common as c11;
use gpu_v0108_common as g;
use g::D3D12_RESOURCE_STATE_RENDER_TARGET;

static GPU_SERIAL: Mutex<()> = Mutex::new(());

fn run_compacted_no_prefix(
    env: &g::GpuEnv,
    host_rs: &mh_d3d12_raw::ComPtr<mh_d3d12_raw::vtables::ID3D12RootSignature>,
    mesh_pso: *mut c_void,
) {
    let cops = g::cl_ops();
    // Stride 16: each 12-byte DISPATCH_MESH record is followed by 4 bytes of
    // garbage; at record+16 lies the next command's non-zero [nx,ny,nz,...].
    let sig = c11::create_mesh_signature_stride(&env.dev, ptr::null_mut(), 16);
    let recs: [u32; 8] = [
        2, 1, 1, 0xDEAD_BEEF, // cmd0 dims: [2,1,1], pad garbage
        1, 1, 1, 0xCAFE_BABE, // cmd1 dims: [1,1,1] (non-trivial/varying dims)
    ];
    let args = c::create_upload_u32s(&env.dev, &recs);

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

    let (alloc, cl, fence) = g::create_cmd_objects(&env.dev);
    let cl6 = cl.as_ptr();
    let gcl = cl6 as *mut ID3D12GraphicsCommandList;
    let addr = cl6 as usize;
    mh_emu::track::on_cmd_reset(addr, 0);
    g::setup_graphics_rs_and_pso(gcl, addr, host_rs, mesh_pso);
    c::clear_rt_and_viewport(gcl, rtv);
    // SAFETY: CL live; root constant layout matches the PSO.
    unsafe { g::set_gfx_consts(gcl, addr, 0, &[2, 4, 180, 70], 0) };

    let skip_before = mh_emu::debug_indirect_skip_count();
    mh_emu::debug_reset_scratch_stats();
    // SAFETY: CL, signature, args buffer, and cops wrappers live/valid.
    let emulated = unsafe {
        mh_emu::handle_execute_indirect_mesh(
            gcl,
            sig,
            2,
            args.as_ptr(),
            0,
            ptr::null_mut(),
            0,
            &cops,
        )
    };
    assert!(emulated, "compacted FAST indirect must be emulated");
    assert_eq!(
        mh_emu::debug_indirect_skip_count(),
        skip_before,
        "compacted FAST indirect must not skip"
    );
    assert_eq!(
        mh_emu::debug_scratch_clamped(),
        0,
        "no scratch_clamped expected for FAST indirect"
    );
    let ranges = mh_emu::debug_scratch_ranges(env.dev.as_ptr() as *mut c_void);
    // v0.10.13: a compacted FAST item spanning multiple compact slots uses a
    // contiguous slot run owned as kind 1 (multi-slot run); its extra region
    // must still reserve the full 64 KiB params/draw-args window.
    assert!(
        ranges
            .iter()
            .any(|r| r.kind <= 1 && r.hi - r.lo == u64::from(mh_dxil::meta::K_DRAW_ARGS_REGION_BYTES)),
        "FAST owner must reserve the 64 KiB params/draw-args region, got {ranges:#?}"
    );

    // SAFETY: CL live; flush pending and copy RT to readback.
    unsafe {
        mh_emu::flush_emu_state_if_active(gcl, &cops);
        g::record_rt_copy_to_readback(gcl, &rt, &rb);
    }
    c::rt_transition(
        gcl,
        &rt,
        c::COPY_SOURCE_STATE,
        D3D12_RESOURCE_STATE_RENDER_TARGET,
    );
    // SAFETY: CL live; close.
    let hr = unsafe { ((*(*gcl).vtbl).close)(gcl) };
    assert_eq!(hr, 0, "compacted indirect Close hr=0x{:08x}", hr as u32);
    let lists = [cl6 as *mut ID3D12CommandList];
    g::submit_lists(&env.queue, &lists);
    g::signal_and_wait(&env.queue, &fence, 1);
    assert_eq!(g::device_removed_reason(&env.dev), 0);

    // Full-quad geometry: every pixel must have the exact color from p0.zw.
    for y in 0..8u64 {
        for x in 0..8u64 {
            let off = y * u64::from(g::READBACK_ROW_PITCH) + x * 4;
            let px = g::readback_pixel_at(&rb, off);
            c::assert_pixel_rgb(
                px,
                [180, 70, 77],
                &format!("compacted FAST indirect ({x},{y})"),
            );
        }
    }

    mh_emu::on_cl_reset(cl6 as *mut c_void);
    mh_emu::track::on_cmd_destroyed(addr);
    drop(alloc);
    drop(cl);
    drop(fence);
    drop(args);
    drop(rt);
    drop(rb);
}

fn run_prefix_root_constants(
    env: &g::GpuEnv,
    host_rs: &mh_d3d12_raw::ComPtr<mh_d3d12_raw::vtables::ID3D12RootSignature>,
    mesh_pso: *mut c_void,
) {
    let cops = g::cl_ops();
    let sig = c11::create_prefix_mesh_signature(&env.dev, host_rs.as_ptr() as *mut c_void);
    // Two 32-byte records: prefix p0 at +0 (4 dwords), mesh dims at +16,
    // non-zero padding at +28.
    let recs: [u32; 16] = [
        2, 4, 100, 21, 2, 1, 1, 0xDEAD_BEEF,
        2, 4, 200, 40, 3, 2, 1, 0xCAFE_BABE,
    ];
    let args = c::create_upload_u32s(&env.dev, &recs);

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

    let (alloc, cl, fence) = g::create_cmd_objects(&env.dev);
    let cl6 = cl.as_ptr();
    let gcl = cl6 as *mut ID3D12GraphicsCommandList;
    let addr = cl6 as usize;
    mh_emu::track::on_cmd_reset(addr, 0);
    g::setup_graphics_rs_and_pso(gcl, addr, host_rs, mesh_pso);
    c::clear_rt_and_viewport(gcl, rtv);
    // SAFETY: CL live; root constant layout matches the PSO.
    unsafe { g::set_gfx_consts(gcl, addr, 0, &[0, 0, 1, 1], 0) };

    let skip_before = mh_emu::debug_indirect_skip_count();
    mh_emu::debug_reset_scratch_stats();
    // SAFETY: CL, signature, args buffer, and cops wrappers live/valid.
    let emulated = unsafe {
        mh_emu::handle_execute_indirect_mesh(
            gcl,
            sig,
            2,
            args.as_ptr(),
            0,
            ptr::null_mut(),
            0,
            &cops,
        )
    };
    assert!(emulated, "prefix root-constant indirect must be emulated");
    assert_eq!(
        mh_emu::debug_indirect_skip_count(),
        skip_before,
        "prefix indirect must not skip"
    );
    assert_eq!(mh_emu::debug_scratch_clamped(), 0);

    // SAFETY: CL live; flush pending and copy RT to readback.
    unsafe {
        mh_emu::flush_emu_state_if_active(gcl, &cops);
        g::record_rt_copy_to_readback(gcl, &rt, &rb);
    }
    c::rt_transition(
        gcl,
        &rt,
        c::COPY_SOURCE_STATE,
        D3D12_RESOURCE_STATE_RENDER_TARGET,
    );
    // SAFETY: CL live; close.
    let hr = unsafe { ((*(*gcl).vtbl).close)(gcl) };
    assert_eq!(hr, 0, "prefix indirect Close hr=0x{:08x}", hr as u32);
    let lists = [cl6 as *mut ID3D12CommandList];
    g::submit_lists(&env.queue, &lists);
    g::signal_and_wait(&env.queue, &fence, 1);
    assert_eq!(g::device_removed_reason(&env.dev), 0);

    for y in 0..8u64 {
        for x in 0..8u64 {
            let off = y * u64::from(g::READBACK_ROW_PITCH) + x * 4;
            let px = g::readback_pixel_at(&rb, off);
            let in_tl = x < 2 && y < 2;
            let in_br = x >= 6 && y >= 6;
            if in_tl {
                c::assert_pixel_rgb(px, [200, 40, 77], &format!("prefix cmd1 TL ({x},{y})"));
            } else if in_br {
                c::assert_pixel_rgb(px, [100, 21, 77], &format!("prefix cmd0 BR ({x},{y})"));
            } else {
                assert_eq!(
                    px, 0,
                    "prefix spurious pixel ({x},{y}) px=0x{px:08x}"
                );
            }
        }
    }

    mh_emu::on_cl_reset(cl6 as *mut c_void);
    mh_emu::track::on_cmd_destroyed(addr);
    drop(alloc);
    drop(cl);
    drop(fence);
    drop(args);
    drop(rt);
    drop(rb);
}

#[test]
fn gpu_v01012_indirect_fast_params_debug_layer() {
    let _serial = GPU_SERIAL.lock().unwrap_or_else(|p| p.into_inner());
    std::env::set_var("MESH_HYBRID_PACKED_ATTR", "off");
    let Some(env) = g::setup_env("v01012_indirect_fast_params", "off", false) else {
        return;
    };
    std::env::set_var("MESH_HYBRID_PACKED_ATTR", "off");
    mh_emu::set_topo_cache_enabled_override(Some(false));
    mh_emu::set_barrier_fusion_override(Some(false));
    std::env::set_var("MESH_HYBRID_FAST_R16_MODE", "compacted");

    let params = c::one_const_params();
    let blob = g::build_rs_blob(
        &env.d3d,
        &params,
        D3D12_ROOT_SIGNATURE_FLAG_ALLOW_INPUT_ASSEMBLER_INPUT_LAYOUT,
    );
    let host_rs = g::register_host_rs(&env.dev, &blob);

    // Case A: FAST compacted (no prefix) with MS_DYN_COLOR full-quad.
    let ms_dyn = env
        .dxc
        .compile_hlsl(c::MS_DYN_COLOR, "ms_6_5", "main")
        .expect("compile dynamic MS");
    let ps_dyn = env
        .dxc
        .compile_hlsl(c::PS_COLOR_FROM_NRM, "ps_6_5", "main")
        .expect("compile PS");
    std::env::set_var("MESH_HYBRID_AUTO_FAST", "1");
    std::env::set_var("MESH_HYBRID_NO_PSO_CACHE", "1");
    let pso_compacted = g::create_mesh_pso(&env.dev2, &host_rs, &ms_dyn, &ps_dyn);
    run_compacted_no_prefix(&env, &host_rs, pso_compacted);

    // Case B: prefix root-constant ExecuteIndirect (FAST compacted prefix path
    // safely degrades to FALLBACK per-command prefix args).
    let ms_prefix = env
        .dxc
        .compile_hlsl(c11::MS_PREFIX_CMD, "ms_6_5", "main")
        .expect("compile prefix MS");
    let ps_prefix = env
        .dxc
        .compile_hlsl(c11::PS_PREFIX_COLOR, "ps_6_5", "main")
        .expect("compile prefix PS");
    std::env::set_var("MESH_HYBRID_NO_PSO_CACHE", "1");
    let pso_prefix = g::create_mesh_pso(&env.dev2, &host_rs, &ms_prefix, &ps_prefix);
    run_prefix_root_constants(&env, &host_rs, pso_prefix);

    g::assert_debug_clean(&env.debug, "v01012_indirect_fast_params");
    mh_emu::set_barrier_fusion_override(None);
    std::env::remove_var("MESH_HYBRID_FAST_R16_MODE");
    eprintln!(
        "gpu_v01012_indirect_fast_params ok skip=0 clamped=0 infoqueue_errors=0 warnings=0"
    );
    env.teardown();
}
