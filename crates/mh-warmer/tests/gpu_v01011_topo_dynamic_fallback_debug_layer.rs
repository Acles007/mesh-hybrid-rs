//! Real-GPU Debug Layer test for hotfix v0.10.11 (Bloque 3):
//! - Dynamic PSO detector: a TopologyCache-eligible mesh whose topology
//!   dependency root constants change every dispatch for >= 8 dispatches with
//!   `TOPO_CACHE=auto` must fall back to the generic FAST path once the
//!   threshold is reached (`debug_topo_dynamic_skips() > 0`), render exact
//!   pixels every draw, and keep the Debug Layer clean (0 errors/0 warnings).
//! - Pixel parity with `TOPO_CACHE=off` for the same dynamic sequence.
//! - Static mesh in the same test/device keeps hitting TopologyCache
//!   (`hits` increase, no dynamic skips), and the 100%-hit batch path executes
//!   `plan_topo_miss` once per chunk while avoiding `can_admit_batch`.

mod gpu_v01010_common;
mod gpu_v0108_common;

use core::ffi::c_void;
use std::sync::Mutex;

use mh_d3d12_raw::types::D3D12_ROOT_SIGNATURE_FLAG_ALLOW_INPUT_ASSEMBLER_INPUT_LAYOUT;
use mh_d3d12_raw::vtables::{
    ID3D12CommandList, ID3D12GraphicsCommandList, ID3D12Resource,
};
use mh_d3d12_raw::ComPtr;

use gpu_v01010_common as c;
use gpu_v0108_common as g;

static GPU_SERIAL: Mutex<()> = Mutex::new(());

/// Dynamic MS eligible for TopologyCache whose root constants change every
/// dispatch: `p0.x` toggles the triangle index order (topology-affecting) while
/// `p0.z/p0.w` vary the color (still part of the same root-constant CBV that is
/// hashed into the cache key). Counts stay fixed so every dispatch must cover
/// the same 4-vertex quad with exact per-dispatch color.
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

/// Static-count MS whose topology is constant (indices/counts independent of
/// root constants) while colors still come from `p0.z/p0.w` in vertex output.
/// The CBV only feeds `storeVertexOutput`, so TopologyCache stays eligible and
/// its deps hash is constant across dispatches -> cache hits.
const MS_STATIC_COLOR: &str = r#"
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

/// Records `consts` (one DispatchMesh per entry, clearing and copying the RT
/// after each to its own readback slot), submits the CL, waits, verifies the
/// Debug Layer device is healthy and checks all probe pixels. Returns the raw
/// probe pixel values so the caller can compare TopologyCache auto/off parity.
fn run_phase(
    env: &g::GpuEnv,
    host_rs: &ComPtr<mh_d3d12_raw::vtables::ID3D12RootSignature>,
    pso: *mut c_void,
    rt: &ComPtr<ID3D12Resource>,
    rtv: mh_d3d12_raw::types::D3D12CpuDescriptorHandle,
    consts: &[[u32; 4]],
    label: &str,
) -> Vec<u32> {
    let cops = g::cl_ops();
    let rb = g::create_buffer(
        &env.dev,
        (consts.len() as u64) * g::READBACK_BYTES,
        mh_d3d12_raw::types::D3D12_HEAP_TYPE_READBACK,
        mh_d3d12_raw::types::D3D12_RESOURCE_FLAG_NONE,
        mh_d3d12_raw::types::D3D12_RESOURCE_STATE_COPY_DEST,
    );
    let (alloc, cl, unused_fence) = g::create_cmd_objects(&env.dev);
    let cl6 = cl.as_ptr();
    let gcl = cl6 as *mut ID3D12GraphicsCommandList;
    let addr = cl6 as usize;
    mh_emu::track::on_cmd_reset(addr, 0);
    g::setup_graphics_rs_and_pso(gcl, addr, host_rs, pso);
    c::clear_rt_and_viewport(gcl, rtv);

    for (i, vals) in consts.iter().enumerate() {
        // SAFETY: CL + RTV + root constants live; RT is in RENDER_TARGET state.
        unsafe {
            g::cl_clear_rtv(gcl, rtv, [0.0, 0.0, 0.0, 0.0]);
            g::set_gfx_consts(gcl, addr, 0, vals, 0);
        }
        // SAFETY: CL6 + cops wrappers live.
        let drawn = unsafe { mh_emu::handle_dispatch_mesh(cl6, 1, 1, 1, &cops) };
        assert!(
            drawn,
            "{label}: DispatchMesh #{i} must be emulated (consts={vals:?})"
        );
        // SAFETY: CL live; flush pending and copy RT into this draw's slot.
        unsafe {
            mh_emu::flush_emu_state_if_active(gcl, &cops);
            g::record_rt_copy_to_readback_at(
                gcl,
                rt,
                &rb,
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
    assert_eq!(hr, 0, "{label}: CL Close hr=0x{:08x}", hr as u32);

    let lists = [cl.as_ptr() as *mut ID3D12CommandList];
    g::submit_lists(&env.queue, &lists);
    let fence = {
        let (_a, _c, f) = g::create_cmd_objects(&env.dev);
        f
    };
    g::signal_and_wait(&env.queue, &fence, 1);
    assert_eq!(
        g::device_removed_reason(&env.dev),
        0,
        "{label}: device removed"
    );

    let mut pixels = Vec::with_capacity(consts.len() * 3);
    for (i, vals) in consts.iter().enumerate() {
        let exp = [vals[2] & 255, vals[3] & 255, 77];
        let off = (i as u64) * g::READBACK_BYTES;
        for (dx, dy) in [(0u64, 0u64), (4, 4), (7, 7)] {
            let px = g::readback_pixel_at(
                &rb,
                off + dy * u64::from(g::READBACK_ROW_PITCH) + dx * 4,
            );
            c::assert_pixel_rgb(px, exp, &format!("{label} draw {i} ({dx},{dy})"));
            pixels.push(px);
        }
    }

    mh_emu::on_cl_reset(cl6 as *mut c_void);
    mh_emu::track::on_cmd_destroyed(addr);
    drop(alloc);
    drop(cl);
    drop(unused_fence);
    drop(fence);
    drop(rb);
    pixels
}

#[test]
fn gpu_v01011_topo_dynamic_fallback_and_hit_batch_debug_layer() {
    let _serial = GPU_SERIAL.lock().unwrap_or_else(|p| p.into_inner());
    let Some(env) = g::setup_env("v01011_topo_dynamic", "auto", false) else {
        return;
    };
    mh_emu::set_barrier_fusion_override(Some(false));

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
        .expect("compile PS_COLOR_FROM_NRM");
    let dyn_ms_dxil = env
        .dxc
        .compile_hlsl(MS_DYNAMIC_TOPO_COLOR, "ms_6_5", "main")
        .expect("compile MS_DYNAMIC_TOPO_COLOR");
    let static_ms_dxil = env
        .dxc
        .compile_hlsl(MS_STATIC_COLOR, "ms_6_5", "main")
        .expect("compile MS_STATIC_COLOR");
    let dyn_pso = g::create_mesh_pso(&env.dev2, &host_rs, &dyn_ms_dxil, &ps_dxil);
    let static_pso = g::create_mesh_pso(&env.dev2, &host_rs, &static_ms_dxil, &ps_dxil);

    let rt = g::create_texture2d_rt(&env.dev);
    let (rtv_heap, rtv) = g::create_rtv_heap(&env.dev);
    g::create_rtv(&env.dev, &rt, rtv);
    let _ = &rtv_heap;

    let dev_ptr = env.dev.as_ptr() as *mut c_void;
    // Dynamic sequence (>= 8 draws): topology dependency root constants
    // p0.z/p0.w (hashed in deps_hash alongside the topology-feeding p0.x/y)
    // change every dispatch -> all misses with varying signatures.
    let mut dynamic_consts: Vec<[u32; 4]> = Vec::with_capacity(8);
    for i in 0..8u32 {
        dynamic_consts.push([i & 1, 0, 20 + i * 23, 35 + i * 19]);
    }

    // (A) TOPO_CACHE=auto: dynamic mesh triggers detector after threshold and
    // skips the remaining dispatches, while every draw stays pixel-exact.
    mh_emu::debug_reset_topo_dynamic_stats();
    let (hits0, misses0) = mh_emu::debug_topo_cache_stats(dev_ptr);
    let (plan0, admit0) = mh_emu::debug_topo_plan_stats(dev_ptr);
    let auto_pixels = run_phase(
        &env,
        &host_rs,
        dyn_pso,
        &rt,
        rtv,
        &dynamic_consts,
        "dynamic-auto",
    );
    let (hits1, misses1) = mh_emu::debug_topo_cache_stats(dev_ptr);
    let (plan1, admit1) = mh_emu::debug_topo_plan_stats(dev_ptr);
    let skips_dyn = mh_emu::debug_topo_dynamic_skips();
    let dyn_hits = hits1.saturating_sub(hits0);
    let dyn_misses = misses1.saturating_sub(misses0);
    let dyn_plans = plan1.saturating_sub(plan0);
    let dyn_admits = admit1.saturating_sub(admit0);
    assert!(
        skips_dyn > 0,
        "dynamic detector must skip dispatches after threshold (skips={skips_dyn})"
    );
    assert!(
        dyn_misses >= 4,
        "first varying-miss dispatches must miss TopologyCache (misses={dyn_misses})"
    );
    assert_eq!(
        dyn_hits, 0,
        "varying deps_hash dispatches must not hit TopologyCache"
    );
    assert_eq!(
        dyn_plans, 4,
        "plan_topo_miss must run once per non-skipped chunk (miss batch=4; skips avoid planning), got {dyn_plans}"
    );
    assert_eq!(
        dyn_admits, 4,
        "can_admit_batch only on non-skipped miss batches, got {dyn_admits}"
    );

    // (B) TOPO_CACHE=off: same dynamic sequence must produce identical pixels
    // and must not touch the TopologyCache planning/detector state.
    mh_emu::set_topo_cache_enabled_override(Some(false));
    let (hits2, misses2) = mh_emu::debug_topo_cache_stats(dev_ptr);
    let (plan2, admit2) = mh_emu::debug_topo_plan_stats(dev_ptr);
    let off_pixels = run_phase(
        &env,
        &host_rs,
        dyn_pso,
        &rt,
        rtv,
        &dynamic_consts,
        "dynamic-off",
    );
    let (hits3, misses3) = mh_emu::debug_topo_cache_stats(dev_ptr);
    let (plan3, admit3) = mh_emu::debug_topo_plan_stats(dev_ptr);
    assert_eq!(
        off_pixels, auto_pixels,
        "TOPO_CACHE=off pixels must match auto dynamic fallback pixels"
    );
    assert_eq!(
        (hits3, misses3, plan3, admit3, mh_emu::debug_topo_dynamic_skips()),
        (hits2, misses2, plan2, admit2, skips_dyn),
        "TOPO_CACHE=off must not touch TopologyCache stats or dynamic detector"
    );
    mh_emu::set_topo_cache_enabled_override(None);

    // (C) Static mesh in same test/device with changing color root constants:
    // first dispatch misses, subsequent dispatches hit (constant deps_hash),
    // no dynamic skips, and the 100%-hit batch plans once per chunk without
    // calling can_admit_batch on hit dispatches.
    let mut static_consts: Vec<[u32; 4]> = Vec::with_capacity(6);
    for i in 0..6u32 {
        static_consts.push([64, 126, 15 + i * 31, 25 + i * 27]);
    }
    let (sh0, sm0) = mh_emu::debug_topo_cache_stats(dev_ptr);
    let (sp0, sa0) = mh_emu::debug_topo_plan_stats(dev_ptr);
    let skips_before_static = mh_emu::debug_topo_dynamic_skips();
    run_phase(
        &env,
        &host_rs,
        static_pso,
        &rt,
        rtv,
        &static_consts,
        "static-auto",
    );
    let (sh1, sm1) = mh_emu::debug_topo_cache_stats(dev_ptr);
    let (sp1, sa1) = mh_emu::debug_topo_plan_stats(dev_ptr);
    let static_hits = sh1.saturating_sub(sh0);
    let static_misses = sm1.saturating_sub(sm0);
    let static_plans = sp1.saturating_sub(sp0);
    let static_admits = sa1.saturating_sub(sa0);
    assert_eq!(
        static_hits, 5,
        "static mesh must hit TopologyCache on 5/6 dispatches (hits={static_hits})"
    );
    assert_eq!(
        static_misses, 1,
        "static mesh must miss only on its first dispatch (misses={static_misses})"
    );
    assert_eq!(
        static_plans, 6,
        "plan_topo_miss must run exactly once per chunk per dispatch (6), got {static_plans}"
    );
    assert_eq!(
        static_admits, 1,
        "can_admit_batch must not run on 100%-hit batches (only initial miss=1), got {static_admits}"
    );
    assert_eq!(
        mh_emu::debug_topo_dynamic_skips(),
        skips_before_static,
        "static mesh must never be skipped by the dynamic detector"
    );

    g::assert_debug_clean(&env.debug, "v01011_topo_dynamic_fallback");

    drop(rt);
    mh_emu::set_topo_cache_enabled_override(None);
    mh_emu::set_barrier_fusion_override(None);
    eprintln!(
        "gpu_v01011_topo_dynamic ok dynamic_skips={skips_dyn} dyn_misses={dyn_misses} dyn_plans={dyn_plans} static_hits={static_hits} static_plans={static_plans} infoqueue_errors=0 warnings=0"
    );
    env.teardown();
}
