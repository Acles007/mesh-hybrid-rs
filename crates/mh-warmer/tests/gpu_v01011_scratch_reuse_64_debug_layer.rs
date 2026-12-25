//! Real-GPU Debug Layer test for hotfix v0.10.11 (4): >64 consecutive
//! DispatchMesh draws recycling the same CL scratch slot (immediate path)
//! plus a second CL submitted in the same ExecuteCommandLists batch.
//! Verifies exact per-draw colors, 0 residual geometry and Debug Layer 0/0
//! (exercises K_SCRATCH_READ -> UNORDERED_ACCESS barrier on every reuse).

mod gpu_v01010_common;
mod gpu_v0108_common;

use core::ffi::c_void;
use std::sync::Mutex;

use mh_d3d12_raw::types::D3D12_ROOT_SIGNATURE_FLAG_ALLOW_INPUT_ASSEMBLER_INPUT_LAYOUT;
use mh_d3d12_raw::vtables::{
    ID3D12CommandList, ID3D12GraphicsCommandList, ID3D12GraphicsCommandList6,
};
use mh_d3d12_raw::ComPtr;

use gpu_v01010_common as c;
use gpu_v0108_common as g;

static GPU_SERIAL: Mutex<()> = Mutex::new(());

#[allow(clippy::too_many_arguments)]
fn record_reuse_cl(
    env: &g::GpuEnv,
    host_rs: &ComPtr<mh_d3d12_raw::vtables::ID3D12RootSignature>,
    mesh_pso: *mut c_void,
    rt: &ComPtr<mh_d3d12_raw::vtables::ID3D12Resource>,
    rtv: mh_d3d12_raw::types::D3D12CpuDescriptorHandle,
    rb: &ComPtr<mh_d3d12_raw::vtables::ID3D12Resource>,
    n_draws: usize,
    seed: u32,
) -> (ComPtr<mh_d3d12_raw::vtables::ID3D12CommandAllocator>, ComPtr<ID3D12GraphicsCommandList6>, Vec<[u32; 3]>) {
    let cops = g::cl_ops();
    let (alloc, cl, _fence) = g::create_cmd_objects(&env.dev);
    let cl6 = cl.as_ptr();
    let gcl = cl6 as *mut ID3D12GraphicsCommandList;
    let addr = cl6 as usize;
    mh_emu::track::on_cmd_reset(addr, 0);
    g::setup_graphics_rs_and_pso(gcl, addr, host_rs, mesh_pso);
    c::clear_rt_and_viewport(gcl, rtv);

    let mut expected = Vec::with_capacity(n_draws);
    for i in 0..n_draws {
        let r = ((seed as usize + i * 17) % 240 + 5) as u32;
        let gr = ((seed as usize * 3 + i * 29) % 240 + 5) as u32;
        expected.push([r, gr, 77]);
        // SAFETY: CL live; clear while RT is RENDER_TARGET, set root consts.
        unsafe {
            g::cl_clear_rtv(gcl, rtv, [0.0, 0.0, 0.0, 0.0]);
            g::set_gfx_consts(gcl, addr, 0, &[2, 4, r, gr], 0);
        }
        // SAFETY: CL6 + cops wrappers live.
        let drawn = unsafe { mh_emu::handle_dispatch_mesh(cl6, 1, 1, 1, &cops) };
        assert!(
            drawn,
            "reuse CL draw #{i} (seed={seed}) must be emulated"
        );
        // SAFETY: CL live; flush pending and copy RT for this draw offset.
        unsafe {
            mh_emu::flush_emu_state_if_active(gcl, &cops);
            g::record_rt_copy_to_readback_at(
                gcl,
                rt,
                rb,
                (i as u64) * g::READBACK_BYTES,
            );
        }
        c::rt_transition(
            gcl,
            rt,
            c::COPY_SOURCE_STATE,
            g::D3D12_RESOURCE_STATE_RENDER_TARGET,
        );
    }
    // SAFETY: CL live; close.
    let hr = unsafe { ((*(*gcl).vtbl).close)(gcl) };
    assert_eq!(hr, 0, "reuse CL Close hr=0x{:08x}", hr as u32);
    (alloc, cl, expected)
}

#[test]
fn gpu_v01011_scratch_reuse_64_plus_debug_layer() {
    let _serial = GPU_SERIAL.lock().unwrap_or_else(|p| p.into_inner());
    let Some(env) = g::setup_env("v01011_scratch_reuse64", "off", false) else {
        return;
    };
    mh_emu::set_topo_cache_enabled_override(Some(false));
    mh_emu::set_barrier_fusion_override(Some(false));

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
    let (rtv_heap, rtv) = g::create_rtv_heap(&env.dev);
    g::create_rtv(&env.dev, &rt, rtv);
    let _ = &rtv_heap;

    const N0: usize = 70;
    const N1: usize = 12;
    let rb0 = g::create_buffer(
        &env.dev,
        (N0 as u64) * g::READBACK_BYTES,
        mh_d3d12_raw::types::D3D12_HEAP_TYPE_READBACK,
        mh_d3d12_raw::types::D3D12_RESOURCE_FLAG_NONE,
        mh_d3d12_raw::types::D3D12_RESOURCE_STATE_COPY_DEST,
    );
    let rb1 = g::create_buffer(
        &env.dev,
        (N1 as u64) * g::READBACK_BYTES,
        mh_d3d12_raw::types::D3D12_HEAP_TYPE_READBACK,
        mh_d3d12_raw::types::D3D12_RESOURCE_FLAG_NONE,
        mh_d3d12_raw::types::D3D12_RESOURCE_STATE_COPY_DEST,
    );

    let (a0, cl0, exp0) = record_reuse_cl(&env, &host_rs, mesh_pso, &rt, rtv, &rb0, N0, 11);
    let (a1, cl1, exp1) = record_reuse_cl(&env, &host_rs, mesh_pso, &rt, rtv, &rb1, N1, 97);

    let lists = [
        cl0.as_ptr() as *mut ID3D12CommandList,
        cl1.as_ptr() as *mut ID3D12CommandList,
    ];
    g::submit_lists(&env.queue, &lists);
    let fence = {
        let (_a, _c, f) = g::create_cmd_objects(&env.dev);
        f
    };
    g::signal_and_wait(&env.queue, &fence, 1);
    assert_eq!(
        g::device_removed_reason(&env.dev),
        0,
        "device removed after >64 scratch reuses"
    );

    for (i, exp) in exp0.iter().enumerate() {
        let off = (i as u64) * g::READBACK_BYTES;
        for (dx, dy) in [(0u64, 0u64), (4, 4), (7, 7)] {
            let px = g::readback_pixel_at(
                &rb0,
                off + dy * u64::from(g::READBACK_ROW_PITCH) + dx * 4,
            );
            c::assert_pixel_rgb(px, *exp, &format!("CL0 reuse draw {i} pixel ({dx},{dy})"));
        }
    }
    for (i, exp) in exp1.iter().enumerate() {
        let off = (i as u64) * g::READBACK_BYTES;
        let px = g::readback_pixel_at(&rb1, off + 4 * u64::from(g::READBACK_ROW_PITCH) + 4 * 4);
        c::assert_pixel_rgb(px, *exp, &format!("CL1 reuse draw {i} center"));
    }

    g::assert_debug_clean(&env.debug, "v01011_scratch_reuse64");

    mh_emu::on_cl_reset(cl0.as_ptr() as *mut c_void);
    mh_emu::track::on_cmd_destroyed(cl0.as_ptr() as usize);
    mh_emu::on_cl_reset(cl1.as_ptr() as *mut c_void);
    mh_emu::track::on_cmd_destroyed(cl1.as_ptr() as usize);
    drop(a0);
    drop(a1);
    drop(cl0);
    drop(cl1);
    drop(fence);
    drop(rb0);
    drop(rb1);
    drop(rt);
    mh_emu::set_barrier_fusion_override(None);
    eprintln!(
        "gpu_v01011_scratch_reuse_64_plus ok draws={} infoqueue_errors=0 warnings=0",
        N0 + N1
    );
    env.teardown();
}
