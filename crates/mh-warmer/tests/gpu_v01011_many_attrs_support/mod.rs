//! Shared GPU harness for the v0.10.11 many-attributes scratch tests.

#![allow(dead_code)]

use core::ffi::c_void;
use std::sync::Mutex;

use mh_d3d12_raw::types::D3D12_ROOT_SIGNATURE_FLAG_ALLOW_INPUT_ASSEMBLER_INPUT_LAYOUT;
use mh_d3d12_raw::vtables::ID3D12GraphicsCommandList;
use mh_d3d12_raw::ComPtr;

use crate::gpu_v01010_common as c;
use crate::gpu_v01011_common as c11;
use crate::gpu_v0108_common as g;
use g::D3D12_RESOURCE_STATE_RENDER_TARGET;

static GPU_SERIAL: Mutex<()> = Mutex::new(());

fn run_mode(
    env: &g::GpuEnv,
    host_rs: &ComPtr<mh_d3d12_raw::vtables::ID3D12RootSignature>,
    mesh_pso: *mut c_void,
    expected: [u32; 3],
    expect_fast_owner: bool,
    label: &str,
) {
    let cops = g::cl_ops();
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
    unsafe { g::set_gfx_consts(gcl, addr, 0, &[2, 4, expected[0], expected[1]], 0) };

    const DRAWS: usize = 70;
    for i in 0..DRAWS {
        // SAFETY: CL6 + cops wrappers live; state was set above.
        let drawn = unsafe { mh_emu::handle_dispatch_mesh(cl6, 32, 32, 1, &cops) };
        assert!(
            drawn,
            "{label}: many-attr DispatchMesh #{i} must be emulated (footprint > 2 MiB/batch)"
        );
    }
    let ranges = mh_emu::debug_scratch_ranges(env.dev.as_ptr() as *mut c_void);
    if expect_fast_owner {
        // v0.10.13 compact slot geometry: FAST items (single or multi-slot
        // runs, kind 0 or 1) always reserve the full 64 KiB draw-args region
        // relative to their base; legacy FALLBACK owners reserve only 20 B.
        let extra_lo_delta = u64::from(mh_dxil::meta::K_DRAW_ARGS_OFFSET);
        let extra_len = u64::from(mh_dxil::meta::K_DRAW_ARGS_REGION_BYTES);
        assert!(
            ranges.iter().any(|r| {
                r.base < 48 << 20
                    && r.lo == r.base + extra_lo_delta
                    && r.hi - r.lo == extra_len
            }),
            "{label}: expected FAST slot-run owners, got {ranges:#?}"
        );
    } else {
        assert!(
            ranges.iter().any(|r| r.kind == 1 && r.base < 48 << 20),
            "{label}: expected FALLBACK scratch owners, got {ranges:#?}"
        );
    }
    // SAFETY: CL live; flush pending fusion + copy RT to readback.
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

    let lists = [cl6 as *mut mh_d3d12_raw::vtables::ID3D12CommandList];
    g::submit_lists(&env.queue, &lists);
    g::signal_and_wait(&env.queue, &fence, 1);
    let removed = g::device_removed_reason(&env.dev);
    assert_eq!(
        removed, 0,
        "{label}: device removed reason 0x{:08x}",
        removed as u32
    );

    // Only the top-left 2x2 pixels (the emitted quad) may be non-black.
    for y in 0..8u64 {
        for x in 0..8u64 {
            let off = y * u64::from(g::READBACK_ROW_PITCH) + x * 4;
            let px = g::readback_pixel_at(&rb, off);
            if x < 2 && y < 2 {
                c::assert_pixel_rgb(px, expected, &format!("{label}: corner ({x},{y})"));
            } else {
                assert_eq!(
                    px, 0,
                    "{label}: spurious pixel ({x},{y}) near NDC(0,0)/outside quad px=0x{px:08x}"
                );
            }
        }
    }

    mh_emu::on_cl_reset(cl6 as *mut c_void);
    mh_emu::track::on_cmd_destroyed(addr);
    drop(alloc);
    drop(cl);
    drop(fence);
    drop(rt);
    drop(rb);
}

/// Runs FAST + FALLBACK for the many-attribute MS with the requested PACKED_ATTR
/// setting (must be configured before the first PSO conversion in this process).
pub fn run_many_attrs_case(tag: &str, packed_attr: &str) {
    let _serial = GPU_SERIAL.lock().unwrap_or_else(|p| p.into_inner());
    std::env::set_var("MESH_HYBRID_PACKED_ATTR", packed_attr);
    let Some(env) = g::setup_env(tag, "off", true) else {
        return;
    };
    std::env::set_var("MESH_HYBRID_PACKED_ATTR", packed_attr);
    mh_emu::set_topo_cache_enabled_override(Some(false));
    mh_emu::set_barrier_fusion_override(Some(true));

    let params = c::one_const_params();
    let blob = g::build_rs_blob(
        &env.d3d,
        &params,
        D3D12_ROOT_SIGNATURE_FLAG_ALLOW_INPUT_ASSEMBLER_INPUT_LAYOUT,
    );
    let host_rs = g::register_host_rs(&env.dev, &blob);
    let ms_dxil = env
        .dxc
        .compile_hlsl(c11::MS_MANY_ATTRS, "ms_6_5", "main")
        .expect("compile many-attr MS");
    let ps_dxil = env
        .dxc
        .compile_hlsl(c11::PS_MANY_ATTRS, "ps_6_5", "main")
        .expect("compile many-attr PS");

    // FAST variant (AUTO_FAST=1, dynamic MS => auto FAST path).
    std::env::set_var("MESH_HYBRID_AUTO_FAST", "1");
    std::env::set_var("MESH_HYBRID_NO_PSO_CACHE", "1");
    let pso_fast = g::create_mesh_pso(&env.dev2, &host_rs, &ms_dxil, &ps_dxil);
    run_mode(&env, &host_rs, pso_fast, [180, 70, 77], true, "many_attrs FAST");

    // FALLBACK variant (AUTO_FAST=0 disables auto promotion for unregistered MS).
    std::env::set_var("MESH_HYBRID_AUTO_FAST", "0");
    std::env::set_var("MESH_HYBRID_NO_PSO_CACHE", "1");
    let pso_fb = g::create_mesh_pso(&env.dev2, &host_rs, &ms_dxil, &ps_dxil);
    run_mode(&env, &host_rs, pso_fb, [90, 200, 77], false, "many_attrs FALLBACK");

    let removed = g::device_removed_reason(&env.dev);
    assert_eq!(removed, 0, "device removed after many-attr runs");
    g::assert_debug_clean(&env.debug, tag);
    eprintln!("{tag} packed_attr={packed_attr} ok draws=70x2 infoqueue_errors=0 warnings=0");
    mh_emu::set_barrier_fusion_override(None);
    env.teardown();
}
