//! Real-GPU Debug Layer test for v0.10.11 in-flight submission pacing
//! (`MESH_HYBRID_MAX_INFLIGHT`): 40 back-to-back emulated submissions with cap
//! 2 must stay <= 2 in flight (wait_count > 0), render exact pixels and keep
//! Debug Layer 0/0; disabled/under-cap runs must incur zero waits.

mod gpu_v01010_common;
mod gpu_v0108_common;

use core::ffi::c_void;
use std::sync::Mutex;

use mh_d3d12_raw::types::D3D12_ROOT_SIGNATURE_FLAG_ALLOW_INPUT_ASSEMBLER_INPUT_LAYOUT;
use mh_d3d12_raw::vtables::{
    ID3D12CommandAllocator, ID3D12CommandList, ID3D12GraphicsCommandList,
    ID3D12GraphicsCommandList6, ID3D12Resource,
};
use mh_d3d12_raw::ComPtr;

use gpu_v01010_common as c;
use gpu_v0108_common as g;

static GPU_SERIAL: Mutex<()> = Mutex::new(());

#[allow(clippy::too_many_arguments)]
fn record_and_submit(
    env: &g::GpuEnv,
    host_rs: &ComPtr<mh_d3d12_raw::vtables::ID3D12RootSignature>,
    mesh_pso: *mut c_void,
    rt: &ComPtr<ID3D12Resource>,
    rtv: mh_d3d12_raw::types::D3D12CpuDescriptorHandle,
    rb: &ComPtr<ID3D12Resource>,
    n: usize,
    seed: u32,
) {
    let cops = g::cl_ops();
    let mut allocs: Vec<ComPtr<ID3D12CommandAllocator>> = Vec::with_capacity(n);
    let mut cls: Vec<ComPtr<ID3D12GraphicsCommandList6>> = Vec::with_capacity(n);
    let mut addrs: Vec<usize> = Vec::with_capacity(n);
    let mut expected: Vec<[u32; 3]> = Vec::with_capacity(n);
    let fence = {
        let (_a, _c, f) = g::create_cmd_objects(&env.dev);
        f
    };
    // Compact scratch has at most 12 simultaneous FAST windows; record in
    // chunks of 6 and submit each chunk back-to-back without waiting so the
    // pacing cap is exercised while unsubmitted owners stay well under 12.
    const CHUNK: usize = 6;
    let mut i = 0usize;
    while i < n {
        let end = (i + CHUNK).min(n);
        for j in i..end {
            let (alloc, cl, _fence) = g::create_cmd_objects(&env.dev);
            let cl6 = cl.as_ptr();
            let gcl = cl6 as *mut ID3D12GraphicsCommandList;
            let addr = cl6 as usize;
            mh_emu::track::on_cmd_reset(addr, 0);
            g::setup_graphics_rs_and_pso(gcl, addr, host_rs, mesh_pso);
            c::clear_rt_and_viewport(gcl, rtv);
            let r = ((seed as usize + j * 13) % 240 + 5) as u32;
            let gr = ((seed as usize * 5 + j * 19) % 240 + 5) as u32;
            expected.push([r, gr, 77]);
            // SAFETY: CL live; set root constants before emulated dispatch.
            unsafe { g::set_gfx_consts(gcl, addr, 0, &[2, 4, r, gr], 0) };
            // 8x8 groups per submission to keep the GPU queue non-trivial.
            // SAFETY: CL6 + cops wrappers live.
            let drawn = unsafe { mh_emu::handle_dispatch_mesh(cl6, 8, 8, 1, &cops) };
            assert!(drawn, "pacing submission {j} must be emulated");
            // SAFETY: CL live; flush + copy RT to this submission's readback slot.
            unsafe {
                mh_emu::flush_emu_state_if_active(gcl, &cops);
                g::record_rt_copy_to_readback_at(
                    gcl,
                    rt,
                    rb,
                    (j as u64) * g::READBACK_BYTES,
                );
            }
            c::rt_transition(
                gcl,
                rt,
                c::COPY_SOURCE_STATE,
                g::D3D12_RESOURCE_STATE_RENDER_TARGET,
            );
            // SAFETY: CL live; close.
            let hr = unsafe { ((*(*gcl).vtbl).close)(gcl) };
            assert_eq!(hr, 0, "pacing CL {j} Close hr=0x{:08x}", hr as u32);
            allocs.push(alloc);
            cls.push(cl);
            addrs.push(addr);
        }
        // Submit this chunk back-to-back without waiting (pacing must cap).
        for cl in &cls[i..end] {
            let lists = [cl.as_ptr() as *mut ID3D12CommandList];
            g::submit_lists(&env.queue, &lists);
        }
        i = end;
    }
    g::signal_and_wait(&env.queue, &fence, 1);
    assert_eq!(g::device_removed_reason(&env.dev), 0, "device removed");

    for (j, exp) in expected.iter().enumerate() {
        let off = (j as u64) * g::READBACK_BYTES;
        for (dx, dy) in [(0u64, 0u64), (4, 4), (7, 7)] {
            let px = g::readback_pixel_at(
                rb,
                off + dy * u64::from(g::READBACK_ROW_PITCH) + dx * 4,
            );
            c::assert_pixel_rgb(px, *exp, &format!("pacing submission {j} ({dx},{dy})"));
        }
    }

    for j in 0..n {
        mh_emu::on_cl_reset(cls[j].as_ptr() as *mut c_void);
        mh_emu::track::on_cmd_destroyed(addrs[j]);
    }
    drop(allocs);
    drop(cls);
    drop(fence);
}

#[test]
fn gpu_v01011_inflight_pacing_debug_layer() {
    let _serial = GPU_SERIAL.lock().unwrap_or_else(|p| p.into_inner());
    let Some(env) = g::setup_env("v01011_inflight_pacing", "off", false) else {
        return;
    };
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
    const MAX_N: usize = 40;
    let rb = g::create_buffer(
        &env.dev,
        (MAX_N as u64) * g::READBACK_BYTES,
        mh_d3d12_raw::types::D3D12_HEAP_TYPE_READBACK,
        mh_d3d12_raw::types::D3D12_RESOURCE_FLAG_NONE,
        mh_d3d12_raw::types::D3D12_RESOURCE_STATE_COPY_DEST,
    );

    // A) Cap 2 with 40 submissions: pacing must engage and keep <= 2 active.
    mh_emu::set_max_inflight_override(Some(2));
    mh_emu::debug_reset_inflight_stats();
    record_and_submit(&env, &host_rs, mesh_pso, &rt, rtv, &rb, 40, 11);
    let waits_a = mh_emu::debug_inflight_wait_count();
    let max_a = mh_emu::debug_max_observed_inflight();
    assert!(
        waits_a > 0,
        "cap=2 with 40 submissions must trigger pacing waits (waits={waits_a})"
    );
    assert!(
        max_a <= 2,
        "cap=2 observed in-flight must stay <= 2, got {max_a}"
    );

    // B) Disabled (0) with 4 submissions: zero waits, max observed <= 4.
    mh_emu::set_max_inflight_override(Some(0));
    mh_emu::debug_reset_inflight_stats();
    record_and_submit(&env, &host_rs, mesh_pso, &rt, rtv, &rb, 4, 37);
    assert_eq!(
        mh_emu::debug_inflight_wait_count(),
        0,
        "cap=0 must disable pacing waits"
    );
    assert!(
        mh_emu::debug_max_observed_inflight() <= 4,
        "cap=0 with 4 submissions observed max {}",
        mh_emu::debug_max_observed_inflight()
    );

    // C) Default (12) with 4 submissions (< cap): zero waits, max <= 4.
    mh_emu::set_max_inflight_override(None);
    mh_emu::debug_reset_inflight_stats();
    record_and_submit(&env, &host_rs, mesh_pso, &rt, rtv, &rb, 4, 73);
    assert_eq!(
        mh_emu::debug_inflight_wait_count(),
        0,
        "under default cap=12 with 4 submissions must not wait"
    );
    assert!(
        mh_emu::debug_max_observed_inflight() <= 4,
        "under-cap observed max {}",
        mh_emu::debug_max_observed_inflight()
    );

    g::assert_debug_clean(&env.debug, "v01011_inflight_pacing");
    mh_emu::set_max_inflight_override(None);
    mh_emu::set_topo_cache_enabled_override(None);
    mh_emu::set_barrier_fusion_override(None);
    drop(rb);
    drop(rt);
    eprintln!(
        "gpu_v01011_inflight_pacing ok cap2_waits={waits_a} max={max_a} infoqueue_errors=0 warnings=0"
    );
    env.teardown();
}
