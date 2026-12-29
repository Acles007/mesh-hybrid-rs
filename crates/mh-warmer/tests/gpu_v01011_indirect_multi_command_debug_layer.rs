//! Real-GPU Debug Layer test for hotfix v0.10.11 (2): ExecuteIndirect(DISPATCH_MESH)
//! multi-command (max_count=2) with prefix root-constant args, non-zero bytes at
//! record offset +16, PACKED_ATTR=off and FALLBACK; plus a real FAST compacted
//! multi-command ExecuteIndirect without prefixes (non-zero padding at +16) to
//! exercise the compacted CS path. Debug Layer 0/0.

mod gpu_v01010_common;
mod gpu_v01011_common;
mod gpu_v0108_common;

use core::ffi::c_void;
use core::ptr;
use std::sync::Mutex;

use mh_d3d12_raw::types::D3D12_ROOT_SIGNATURE_FLAG_ALLOW_INPUT_ASSEMBLER_INPUT_LAYOUT;
use mh_d3d12_raw::vtables::{ID3D12CommandList, ID3D12GraphicsCommandList};
use mh_d3d12_raw::ComPtr;

use gpu_v01010_common as c;
use gpu_v01011_common as c11;
use gpu_v0108_common as g;
use g::D3D12_RESOURCE_STATE_RENDER_TARGET;

static GPU_SERIAL: Mutex<()> = Mutex::new(());

fn run_case(
    env: &g::GpuEnv,
    host_rs: &ComPtr<mh_d3d12_raw::vtables::ID3D12RootSignature>,
    mesh_pso: *mut c_void,
    label: &str,
) {
    let cops = g::cl_ops();
    let sig = c11::create_prefix_mesh_signature(&env.dev, host_rs.as_ptr() as *mut c_void);
    // Two records, stride 32:
    //  rec0 prefix p0=[2,4,100,21] (odd g => bottom-right quadrant, color 100/21),
    //  rec1 prefix p0=[2,4,200,40] (even g => top-left quadrant, color 200/40),
    //  dims at record+16 = [2,1,1], padding at +28 non-zero.
    let recs: [u32; 16] = [
        2, 4, 100, 21, 2, 1, 1, 0xDEAD_BEEF,
        2, 4, 200, 40, 2, 1, 1, 0xCAFE_BABE,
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
    // Global p0 is non-zero too, but prefix args must override it per command.
    // SAFETY: CL, root bindings, and root constants layout are valid.
    unsafe { g::set_gfx_consts(gcl, addr, 0, &[0, 0, 1, 1], 0) };
    let skip_before = mh_emu::debug_indirect_skip_count();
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
    assert!(emulated, "{label}: multi-command ExecuteIndirect must be emulated");
    assert_eq!(
        mh_emu::debug_indirect_skip_count(),
        skip_before,
        "{label}: multi-command indirect must not skip"
    );
    // SAFETY: CL live; flush + copy RT to readback.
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
    assert_eq!(hr, 0, "{label}: Close hr=0x{:08x}", hr as u32);

    let lists = [cl6 as *mut ID3D12CommandList];
    g::submit_lists(&env.queue, &lists);
    g::signal_and_wait(&env.queue, &fence, 1);
    assert_eq!(
        g::device_removed_reason(&env.dev),
        0,
        "{label}: device removed"
    );

    // Command 1 (even g=40) paints top-left 2x2; command 0 (odd g=21) paints
    // bottom-right 2x2; everything else (including center probes) stays black.
    for y in 0..8u64 {
        for x in 0..8u64 {
            let off = y * u64::from(g::READBACK_ROW_PITCH) + x * 4;
            let px = g::readback_pixel_at(&rb, off);
            let in_tl = x < 2 && y < 2;
            let in_br = x >= 6 && y >= 6;
            if in_tl {
                c::assert_pixel_rgb(px, [200, 40, 77], &format!("{label}: cmd1 TL ({x},{y})"));
            } else if in_br {
                c::assert_pixel_rgb(px, [100, 21, 77], &format!("{label}: cmd0 BR ({x},{y})"));
            } else {
                assert_eq!(
                    px, 0,
                    "{label}: spurious cross-command pixel ({x},{y}) px=0x{px:08x}"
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

fn run_compacted_case(
    env: &g::GpuEnv,
    host_rs: &ComPtr<mh_d3d12_raw::vtables::ID3D12RootSignature>,
    mesh_pso: *mut c_void,
) {
    let cops = g::cl_ops();
    // DISPATCH_MESH-only signature: no root arguments, so D3D12 requires a null
    // root signature (passing a root signature returns E_INVALIDARG). Stride 32
    // leaves non-zero padding at +12..+31 beyond the 12-byte mesh args.
    let sig = c11::create_mesh_signature_stride(&env.dev, ptr::null_mut(), 32);
    // Two DISPATCH_MESH records at stride 32; dims at +0, non-zero padding at
    // +16 (record 0) / +48 (record 1 from base). Compacted CS writes draw args
    // and K_INDIRECT_COUNT_OFFSET inside its 64 KiB extra region.
    let recs: [u32; 16] = [
        2, 1, 1, 0, 0x1111_1111, 0x2222_2222, 0x3333_3333, 0x4444_4444,
        2, 1, 1, 0, 0x5555_5555, 0x6666_6666, 0x7777_7777, 0x8888_8888,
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
    // SAFETY: CL, root bindings, and root constants layout are valid.
    unsafe { g::set_gfx_consts(gcl, addr, 0, &[2, 4, 150, 60], 0) };
    let skip_before = mh_emu::debug_indirect_skip_count();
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
    assert!(emulated, "compacted multi-command indirect must be emulated");
    assert_eq!(
        mh_emu::debug_indirect_skip_count(),
        skip_before,
        "compacted multi-command indirect must not skip"
    );
    let ranges = mh_emu::debug_scratch_ranges(env.dev.as_ptr() as *mut c_void);
    // v0.10.13 compact slot-run geometry: single-slot FAST owners are kind 0,
    // multi-slot FAST runs (large compacted item) are kind 1.
    assert!(
        ranges.iter().any(|r| r.kind <= 1),
        "compacted multi-command case must use a FAST slot-run owner, got {ranges:#?}"
    );
    // SAFETY: CL live; flush + copy RT to readback.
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
    assert_eq!(hr, 0, "compacted Close hr=0x{:08x}", hr as u32);
    let lists = [cl6 as *mut ID3D12CommandList];
    g::submit_lists(&env.queue, &lists);
    g::signal_and_wait(&env.queue, &fence, 1);
    assert_eq!(g::device_removed_reason(&env.dev), 0);
    for y in 0..8u64 {
        for x in 0..8u64 {
            let off = y * u64::from(g::READBACK_ROW_PITCH) + x * 4;
            let px = g::readback_pixel_at(&rb, off);
            if x < 2 && y < 2 {
                c::assert_pixel_rgb(px, [150, 60, 77], &format!("compacted TL ({x},{y})"));
            } else {
                assert_eq!(
                    px, 0,
                    "compacted spurious pixel ({x},{y}) px=0x{px:08x}"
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
fn gpu_v01011_indirect_multi_command_prefix_debug_layer() {
    let _serial = GPU_SERIAL.lock().unwrap_or_else(|p| p.into_inner());
    std::env::set_var("MESH_HYBRID_PACKED_ATTR", "off");
    let Some(env) = g::setup_env("v01011_indirect_multi", "off", false) else {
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
    let ms_dxil = env
        .dxc
        .compile_hlsl(c11::MS_PREFIX_CMD, "ms_6_5", "main")
        .expect("compile prefix MS");
    let ps_dxil = env
        .dxc
        .compile_hlsl(c11::PS_PREFIX_COLOR, "ps_6_5", "main")
        .expect("compile prefix PS");

    // FALLBACK variant (AUTO_FAST off).
    std::env::set_var("MESH_HYBRID_AUTO_FAST", "0");
    std::env::set_var("MESH_HYBRID_NO_PSO_CACHE", "1");
    let pso_fb = g::create_mesh_pso(&env.dev2, &host_rs, &ms_dxil, &ps_dxil);
    run_case(&env, &host_rs, pso_fb, "indirect multi FALLBACK");

    // AUTO_FAST on with compacted FAST: prefix arg path must degrade safely to
    // the non-compacted FALLBACK variant (R16 indices) without skipping or
    // corrupting commands.
    std::env::set_var("MESH_HYBRID_AUTO_FAST", "1");
    std::env::set_var("MESH_HYBRID_NO_PSO_CACHE", "1");
    let pso_auto = g::create_mesh_pso(&env.dev2, &host_rs, &ms_dxil, &ps_dxil);
    run_case(&env, &host_rs, pso_auto, "indirect multi FAST->FALLBACK");
    // Real FAST compacted multi-command ExecuteIndirect without prefix args:
    // max_count=2, non-zero record padding at +16 must not corrupt the
    // compacted draw-args/count slots; both commands use the global p0 root
    // constants and paint the top-left quadrant with exact pixels.
    run_compacted_case(&env, &host_rs, pso_auto);

    g::assert_debug_clean(&env.debug, "v01011_indirect_multi");
    eprintln!(
        "gpu_v01011_indirect_multi_command_prefix ok max_count=2 skip=0 compacted=ok infoqueue_errors=0 warnings=0"
    );
    mh_emu::set_barrier_fusion_override(None);
    std::env::remove_var("MESH_HYBRID_FAST_R16_MODE");
    env.teardown();
}
