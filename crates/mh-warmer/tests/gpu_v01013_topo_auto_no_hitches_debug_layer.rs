//! Real-GPU Debug Layer regression test for hotfix v0.10.13 (Block 3):
//! TopologyCache=auto on a mesh whose entry is repeatedly invalidated between
//! dispatches (same-signature miss thrash) plus a high-miss varying-signature
//! sequence must:
//! - render exact pixels for every draw,
//! - cap missing rebuilds / plans after the adaptive detector bypasses the
//!   TopologyCache route (`debug_topo_dynamic_skips() > 0`, bounded misses and
//!   plan/admit calls, no repeated per-dispatch compactor/miss churn),
//! - keep scratch/indirect counters clean and Debug Layer 0 errors / 0 warnings.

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
use g::D3D12_RESOURCE_STATE_RENDER_TARGET;

static GPU_SERIAL: Mutex<()> = Mutex::new(());

/// Static-count MS whose topology is constant (indices/counts independent of
/// root constants) while color comes from `p0.z/p0.w`: TopologyCache eligible
/// with a constant deps hash across dispatches when the same constants stay
/// bound.
const MS_STATIC_TOPO_CONST_COLOR: &str = r#"
cbuffer Params : register(b0) { uint4 p0; };
struct VSOut { float4 pos : SV_Position; float3 nrm : NORMAL; };
[numthreads(128, 1, 1)]
[outputtopology("triangle")]
void main(uint gtid : SV_GroupThreadID, uint gid : SV_GroupID,
          out vertices VSOut verts[64], out indices uint3 tris[128])
{
    SetMeshOutputCounts(64, 126);
    if (gtid < 64) {
        uint k = gtid & 3u;
        float x = ((k & 1u) == 0u) ? -1.0 : 1.0;
        float y = ((k & 2u) == 0u) ?  1.0 : -1.0;
        VSOut v;
        v.pos = float4(x, y, 0.0, 1.0);
        v.nrm = float3((p0.z & 255u) / 255.0, (p0.w & 255u) / 255.0, 0.0);
        verts[gtid] = v;
    }
    if (gtid < 126) {
        tris[gtid] = ((gtid & 1u) == 0u) ? uint3(0, 1, 2) : uint3(2, 1, 3);
    }
}
"#;

/// Dynamic-topology MS eligible for TopologyCache whose root constants change
/// every dispatch (varying-signature miss streak path). Counts are fixed so
/// exact pixels are deterministic.
const MS_DYNAMIC_TOPO_COLOR: &str = r#"
cbuffer Params : register(b0) { uint4 p0; };
struct VSOut { float4 pos : SV_Position; float3 nrm : NORMAL; };
[numthreads(128, 1, 1)]
[outputtopology("triangle")]
void main(uint gtid : SV_GroupThreadID, uint gid : SV_GroupID,
          out vertices VSOut verts[64], out indices uint3 tris[128])
{
    SetMeshOutputCounts(4, 2);
    if (gtid < 4) {
        uint k = gtid & 3u;
        float x = ((k & 1u) == 0u) ? -1.0 : 1.0;
        float y = ((k & 2u) == 0u) ?  1.0 : -1.0;
        VSOut v;
        v.pos = float4(x, y, 0.0, 1.0);
        v.nrm = float3((p0.z & 255u) / 255.0, (p0.w & 255u) / 255.0, 0.0);
        verts[gtid] = v;
    }
    if (gtid < 2) {
        uint swap = p0.x & 1u;
        uint t = gtid ^ swap;
        tris[gtid] = ((t & 1u) == 0u) ? uint3(0, 1, 2) : uint3(2, 1, 3);
    }
}
"#;

fn create_cl_and_reset(
    env: &g::GpuEnv,
    host_rs: &ComPtr<mh_d3d12_raw::vtables::ID3D12RootSignature>,
    pso: *mut c_void,
) -> (
    ComPtr<mh_d3d12_raw::vtables::ID3D12CommandAllocator>,
    ComPtr<ID3D12GraphicsCommandList6>,
    usize,
) {
    let (alloc, cl, _fence) = g::create_cmd_objects(&env.dev);
    let addr = cl.as_ptr() as usize;
    mh_emu::track::on_cmd_reset(addr, 0);
    let gcl = cl.as_ptr() as *mut ID3D12GraphicsCommandList;
    g::setup_graphics_rs_and_pso(gcl, addr, host_rs, pso);
    (alloc, cl, addr)
}

#[test]
fn gpu_v01013_topo_auto_no_hitches_debug_layer() {
    let _serial = GPU_SERIAL.lock().unwrap_or_else(|p| p.into_inner());
    let Some(env) = g::setup_env("v01013_topo_auto", "auto", false) else {
        return;
    };
    mh_emu::set_scratch_pool_mb_override(Some(96));
    mh_emu::set_barrier_fusion_override(Some(false));
    mh_emu::set_topo_cache_enabled_override(Some(true));
    mh_emu::debug_reset_topo_dynamic_stats();
    mh_emu::debug_reset_scratch_stats();

    let cops = g::cl_ops();
    let params = c::one_const_params();
    let blob = g::build_rs_blob(
        &env.d3d,
        &params,
        D3D12_ROOT_SIGNATURE_FLAG_ALLOW_INPUT_ASSEMBLER_INPUT_LAYOUT,
    );
    let host_rs = g::register_host_rs(&env.dev, &blob);
    let ps_dxil = env
        .dxc
        .compile_hlsl(c::PS_COLOR_FROM_NRM, "ps_6_5", "main")
        .expect("compile PS color from nrm");
    let static_ms_dxil = env
        .dxc
        .compile_hlsl(MS_STATIC_TOPO_CONST_COLOR, "ms_6_5", "main")
        .expect("compile static MS");
    let dynamic_ms_dxil = env
        .dxc
        .compile_hlsl(MS_DYNAMIC_TOPO_COLOR, "ms_6_5", "main")
        .expect("compile dynamic topo MS");
    let static_pso = g::create_mesh_pso(&env.dev2, &host_rs, &static_ms_dxil, &ps_dxil);
    let dynamic_pso = g::create_mesh_pso(&env.dev2, &host_rs, &dynamic_ms_dxil, &ps_dxil);

    let rt = g::create_texture2d_rt(&env.dev);
    let (rtv_heap, rtv) = g::create_rtv_heap(&env.dev);
    g::create_rtv(&env.dev, &rt, rtv);
    let _ = &rtv_heap;
    let dev_ptr = env.dev.as_ptr() as *mut c_void;

    // (A) Same-signature miss thrash: static eligible mesh whose cache entry is
    // invalidated by a global resource mutation between every dispatch.
    const STATIC_N: usize = 12;
    let rb_static = g::create_buffer(
        &env.dev,
        (STATIC_N as u64) * g::READBACK_BYTES,
        mh_d3d12_raw::types::D3D12_HEAP_TYPE_READBACK,
        mh_d3d12_raw::types::D3D12_RESOURCE_FLAG_NONE,
        mh_d3d12_raw::types::D3D12_RESOURCE_STATE_COPY_DEST,
    );
    let (hits0, misses0) = mh_emu::debug_topo_cache_stats(dev_ptr);
    let (plan0, admit0) = mh_emu::debug_topo_plan_stats(dev_ptr);
    let (salloc, scl, saddr) = create_cl_and_reset(&env, &host_rs, static_pso);
    let scl6 = scl.as_ptr();
    let sgcl = scl6 as *mut ID3D12GraphicsCommandList;
    c::clear_rt_and_viewport(sgcl, rtv);
    for i in 0..STATIC_N {
        // Simulate a global barrier/resource mutation invalidating all cached
        // entries before every dispatch (same key/signature each time).
        mh_emu::notify_resource_mutated(0);
        // SAFETY: CL + RTV live; RT is in RENDER_TARGET; same constants each
        // draw keep the topology deps hash constant.
        unsafe {
            g::cl_clear_rtv(sgcl, rtv, [0.0, 0.0, 0.0, 0.0]);
            g::set_gfx_consts(sgcl, saddr, 0, &[64, 126, 12, 34], 0);
        }
        // SAFETY: CL6 + cops wrappers live.
        let (drawn, reason) =
            unsafe { mh_emu::handle_dispatch_mesh_reason(scl6, 1, 1, 1, &cops) };
        assert!(drawn, "static thrash draw {i} must be emulated (reason={reason})");
        assert_eq!(reason, "none");
        // SAFETY: CL live; flush + copy RT into per-draw readback slot.
        unsafe {
            mh_emu::flush_emu_state_if_active(sgcl, &cops);
            g::record_rt_copy_to_readback_at(
                sgcl,
                &rt,
                &rb_static,
                (i as u64) * g::READBACK_BYTES,
            );
        }
        c::rt_transition(
            sgcl,
            &rt,
            c::COPY_SOURCE_STATE,
            D3D12_RESOURCE_STATE_RENDER_TARGET,
        );
    }
    let (hits1, misses1) = mh_emu::debug_topo_cache_stats(dev_ptr);
    let (plan1, admit1) = mh_emu::debug_topo_plan_stats(dev_ptr);
    let static_misses = misses1.saturating_sub(misses0);
    let static_plans = plan1.saturating_sub(plan0);
    let static_admits = admit1.saturating_sub(admit0);
    let skips_after_static = mh_emu::debug_topo_dynamic_skips();
    assert_eq!(
        hits1, hits0,
        "repeatedly invalidated same-signature mesh must not report TopologyCache hits"
    );
    assert!(
        (2..=4).contains(&static_misses),
        "same-signature thrash misses must be capped by adaptive bypass, got {static_misses}"
    );
    assert!(
        static_plans <= 4 && static_admits <= 4,
        "steady-state dispatches after bypass must not plan/admit misses (plans={static_plans}, admits={static_admits})"
    );
    assert!(
        skips_after_static > 0,
        "adaptive detector must skip steady-state dispatches (skips={skips_after_static})"
    );
    // SAFETY: CL live; close.
    let hr = unsafe { ((*(*sgcl).vtbl).close)(sgcl) };
    assert_eq!(hr, 0, "static CL Close hr=0x{:08x}", hr as u32);
    let lists = [scl6 as *mut ID3D12CommandList];
    g::submit_lists(&env.queue, &lists);
    {
        let (_a, _c, f) = g::create_cmd_objects(&env.dev);
        g::signal_and_wait(&env.queue, &f, 1);
    }
    for i in 0..STATIC_N {
        let off = (i as u64) * g::READBACK_BYTES;
        for (dx, dy) in [(0u64, 0u64), (4, 4), (7, 7)] {
            let px = g::readback_pixel_at(
                &rb_static,
                off + dy * u64::from(g::READBACK_ROW_PITCH) + dx * 4,
            );
            c::assert_pixel_rgb(px, [12, 34, 77], &format!("static thrash draw {i} ({dx},{dy})"));
        }
    }
    mh_emu::on_cl_reset(scl6 as *mut c_void);
    mh_emu::track::on_cmd_destroyed(saddr);
    drop(salloc);
    drop(scl);
    drop(rb_static);

    // (B) Varying-signature high-miss sequence: 8 dispatches with distinct
    // topology consts -> 4 misses then adaptive bypass; exact pixels.
    const DYN_N: usize = 8;
    let rb_dyn = g::create_buffer(
        &env.dev,
        (DYN_N as u64) * g::READBACK_BYTES,
        mh_d3d12_raw::types::D3D12_HEAP_TYPE_READBACK,
        mh_d3d12_raw::types::D3D12_RESOURCE_FLAG_NONE,
        mh_d3d12_raw::types::D3D12_RESOURCE_STATE_COPY_DEST,
    );
    let (hits2, misses2) = mh_emu::debug_topo_cache_stats(dev_ptr);
    let (plan2, admit2) = mh_emu::debug_topo_plan_stats(dev_ptr);
    let skips_before_dyn = mh_emu::debug_topo_dynamic_skips();
    let (dalloc, dcl, daddr) = create_cl_and_reset(&env, &host_rs, dynamic_pso);
    let dcl6 = dcl.as_ptr();
    let dgcl = dcl6 as *mut ID3D12GraphicsCommandList;
    c::clear_rt_and_viewport(dgcl, rtv);
    let mut dyn_consts = Vec::with_capacity(DYN_N);
    for i in 0..DYN_N {
        let vals = [
            (i as u32) & 1,
            0,
            20 + (i as u32) * 23,
            35 + (i as u32) * 19,
        ];
        dyn_consts.push(vals);
        // SAFETY: CL + RTV live; RT is in RENDER_TARGET.
        unsafe {
            g::cl_clear_rtv(dgcl, rtv, [0.0, 0.0, 0.0, 0.0]);
            g::set_gfx_consts(dgcl, daddr, 0, &vals, 0);
        }
        // SAFETY: CL6 + cops wrappers live.
        let (drawn, reason) =
            unsafe { mh_emu::handle_dispatch_mesh_reason(dcl6, 1, 1, 1, &cops) };
        assert!(drawn, "dynamic draw {i} must be emulated (reason={reason})");
        assert_eq!(reason, "none");
        // SAFETY: CL live; flush + copy RT into per-draw readback slot.
        unsafe {
            mh_emu::flush_emu_state_if_active(dgcl, &cops);
            g::record_rt_copy_to_readback_at(
                dgcl,
                &rt,
                &rb_dyn,
                (i as u64) * g::READBACK_BYTES,
            );
        }
        c::rt_transition(
            dgcl,
            &rt,
            c::COPY_SOURCE_STATE,
            D3D12_RESOURCE_STATE_RENDER_TARGET,
        );
    }
    let (hits3, misses3) = mh_emu::debug_topo_cache_stats(dev_ptr);
    let (plan3, admit3) = mh_emu::debug_topo_plan_stats(dev_ptr);
    let dyn_misses = misses3.saturating_sub(misses2);
    let dyn_plans = plan3.saturating_sub(plan2);
    let dyn_admits = admit3.saturating_sub(admit2);
    assert_eq!(hits3, hits2, "varying topology dispatches must not hit cache");
    assert_eq!(
        dyn_misses, 4,
        "varying-signature threshold must cap misses at 4"
    );
    assert_eq!(dyn_plans, 4, "plan_topo_miss must run only for non-skipped draws");
    assert_eq!(dyn_admits, 4, "can_admit_batch must run only for non-skipped draws");
    assert!(
        mh_emu::debug_topo_dynamic_skips() > skips_before_dyn,
        "varying sequence must trigger adaptive skips"
    );
    // SAFETY: CL live; close.
    let hr = unsafe { ((*(*dgcl).vtbl).close)(dgcl) };
    assert_eq!(hr, 0, "dynamic CL Close hr=0x{:08x}", hr as u32);
    let lists = [dcl6 as *mut ID3D12CommandList];
    g::submit_lists(&env.queue, &lists);
    {
        let (_a, _c, f) = g::create_cmd_objects(&env.dev);
        g::signal_and_wait(&env.queue, &f, 1);
    }
    for (i, vals) in dyn_consts.iter().enumerate() {
        let exp = [vals[2] & 255, vals[3] & 255, 77];
        let off = (i as u64) * g::READBACK_BYTES;
        for (dx, dy) in [(0u64, 0u64), (4, 4), (7, 7)] {
            let px = g::readback_pixel_at(
                &rb_dyn,
                off + dy * u64::from(g::READBACK_ROW_PITCH) + dx * 4,
            );
            c::assert_pixel_rgb(px, exp, &format!("dynamic draw {i} ({dx},{dy})"));
        }
    }
    assert_eq!(g::device_removed_reason(&env.dev), 0, "device removed/removed reason nonzero");
    assert_eq!(mh_emu::debug_scratch_clamped(), 0, "no scratch_clamped expected");
    g::assert_debug_clean(&env.debug, "v01013_topo_auto");

    mh_emu::on_cl_reset(dcl6 as *mut c_void);
    mh_emu::track::on_cmd_destroyed(daddr);
    drop(dalloc);
    drop(dcl);
    drop(rb_dyn);
    drop(rt);
    mh_emu::set_topo_cache_enabled_override(None);
    mh_emu::set_barrier_fusion_override(None);
    mh_emu::set_scratch_pool_mb_override(None);
    let total_skips = mh_emu::debug_topo_dynamic_skips();
    mh_emu::debug_reset_scratch_stats();
    mh_emu::debug_reset_topo_dynamic_stats();
    eprintln!(
        "gpu_v01013_topo_auto_no_hitches ok static_misses={static_misses} static_plans={static_plans} static_admits={static_admits} dyn_misses={dyn_misses} dyn_plans={dyn_plans} skips={total_skips} clamped=0 infoqueue_errors=0 warnings=0"
    );
    env.teardown();
}
