//! Real-GPU Debug Layer regression test for hotfix v0.10.9 (Bloque 2):
//! 1 CL records >=40 consecutive `DispatchMesh` calls with dynamic
//! `SetMeshOutputCounts(v, p)` driven by root constants (p = 0, p = 1,
//! p < max_prims, p = max_prims), alternating colors and RT readbacks into one
//! readback buffer. Verifies:
//! - 0 Debug Layer errors/warnings,
//! - barrier read->write on scratch slot reuse (both BARRIER_FUSION off and on),
//! - 0 residual vertices/triangles from previous draws (exact expected pixels
//!   and outside-geometry pixels remain clear Black),
//! - `compute_state_dirty` is never set by a TopologyCache HIT (stage flags).

mod gpu_v0108_common;

use core::ffi::c_void;
use std::sync::Mutex;

use mh_d3d12_raw::types::{
    D3D12ResourceBarrier, D3D12ResourceBarrierUnion, D3D12ResourceTransitionBarrier,
    D3D12RootConstants, D3D12RootParameter1, D3D12RootParameter1Union,
    D3D12_RESOURCE_BARRIER_ALL_SUBRESOURCES, D3D12_RESOURCE_BARRIER_FLAG_NONE,
    D3D12_RESOURCE_BARRIER_TYPE_TRANSITION, D3D12_RESOURCE_FLAG_NONE,
    D3D12_RESOURCE_STATE_COPY_DEST, D3D12_RESOURCE_STATE_COPY_SOURCE,
    D3D12_ROOT_PARAMETER_TYPE_32BIT_CONSTANTS,
    D3D12_ROOT_SIGNATURE_FLAG_ALLOW_INPUT_ASSEMBLER_INPUT_LAYOUT, D3D12_SHADER_VISIBILITY_ALL,
};
use mh_d3d12_raw::ComPtr;
use mh_dxil::ConvertMsOptions;

use gpu_v0108_common as g;
use g::D3D12_RESOURCE_STATE_RENDER_TARGET;

static GPU_SERIAL: Mutex<()> = Mutex::new(());

const MS_DYN_COUNTS: &str = r#"
cbuffer Params : register(b0) { uint4 p0; };
struct VSOut { float4 pos : SV_Position; float3 nrm : NORMAL; };
[numthreads(128, 1, 1)]
[outputtopology("triangle")]
void main(uint gtid : SV_GroupThreadID, uint gid : SV_GroupID,
          out vertices VSOut verts[64], out indices uint3 tris[128])
{
    uint prims = p0.x;
    uint verts_n = p0.y;
    SetMeshOutputCounts(verts_n, prims);
    if (gtid < 64 && gtid < verts_n) {
        uint k = gtid & 3u;
        float x = ((k & 1u) == 0u) ? -1.0 : 1.0;
        float y = ((k & 2u) == 0u) ?  1.0 : -1.0;
        VSOut v;
        v.pos = float4(x, y, 0.0, 1.0);
        v.nrm = float3((p0.z & 255u) / 255.0, (p0.w & 255u) / 255.0, 0.0);
        verts[gtid] = v;
    }
    if (gtid < 128 && gtid < prims) {
        // Even primitives cover the top-left half (pixel 0,0); odd primitives
        // cover the bottom-right half (pixel 7,7) so p=1 leaves (7,7) clear.
        tris[gtid] = ((gtid & 1u) == 0u) ? uint3(0, 1, 2) : uint3(2, 1, 3);
    }
}
"#;

const PS_SCRATCH: &str = r#"
struct PSIn { float4 pos : SV_Position; float3 nrm : NORMAL; };
float4 main(PSIn i) : SV_Target {
    return float4(i.nrm.x, i.nrm.y, 77.0 / 255.0, 1.0);
}
"#;

fn root_sig_params() -> Vec<D3D12RootParameter1> {
    vec![D3D12RootParameter1 {
        parameter_type: D3D12_ROOT_PARAMETER_TYPE_32BIT_CONSTANTS,
        data: D3D12RootParameter1Union {
            constants: D3D12RootConstants {
                shader_register: 0,
                register_space: 0,
                num_32bit_values: 4,
            },
        },
        shader_visibility: D3D12_SHADER_VISIBILITY_ALL,
    }]
}

fn rt_transition(
    cl: *mut mh_d3d12_raw::vtables::ID3D12GraphicsCommandList,
    rt: &ComPtr<mh_d3d12_raw::vtables::ID3D12Resource>,
    before: u32,
    after: u32,
) {
    let tb = D3D12ResourceBarrier {
        typ: D3D12_RESOURCE_BARRIER_TYPE_TRANSITION,
        flags: D3D12_RESOURCE_BARRIER_FLAG_NONE,
        data: D3D12ResourceBarrierUnion {
            transition: D3D12ResourceTransitionBarrier {
                p_resource: rt.as_ptr() as *mut c_void,
                subresource: D3D12_RESOURCE_BARRIER_ALL_SUBRESOURCES,
                state_before: before,
                state_after: after,
            },
        },
    };
    // SAFETY: `cl` and `rt` are live; states follow the test's explicit chain.
    unsafe { g::wrap_resource_barrier(cl, 1, &tb) };
}

#[test]
fn gpu_v0109_scratch_reuse_dynamic_counts_debug_layer() {
    let _serial = GPU_SERIAL.lock().unwrap_or_else(|p| p.into_inner());
    let Some(env) = g::setup_env("v0109_scratch_reuse", "off", false) else {
        return;
    };
    mh_emu::set_topo_cache_enabled_override(Some(false));
    let cops = g::cl_ops();

    let params = root_sig_params();
    let blob = g::build_rs_blob(
        &env.d3d,
        &params,
        D3D12_ROOT_SIGNATURE_FLAG_ALLOW_INPUT_ASSEMBLER_INPUT_LAYOUT,
    );
    let host_rs = g::register_host_rs(&env.dev, &blob);
    let ms_dxil = env
        .dxc
        .compile_hlsl(MS_DYN_COUNTS, "ms_6_5", "main")
        .expect("compile MS");
    let ps_dxil = env
        .dxc
        .compile_hlsl(PS_SCRATCH, "ps_6_5", "main")
        .expect("compile PS");

    // Determine declared max_prims from the FAST conversion (fallback uses the
    // same declared limit).
    let conv = mh_dxil::convert_ms_from_dxbc(
        &ms_dxil,
        Some(&ps_dxil),
        &ConvertMsOptions::fast_r16_direct(true),
    );
    let max_prims = match &conv {
        Ok(r) => {
            eprintln!(
                "dynamic MS convert ok: index_size={} max_prims={} max_verts={} compacted={} tail_fill={}",
                r.meta.index_size, r.meta.max_prims, r.meta.max_verts, r.meta.compacted, r.meta.tail_fill
            );
            r.meta.max_prims as u32
        }
        Err(e) => {
            eprintln!("FAST conversion unavailable for dynamic-count MS: {e}");
            128
        }
    };
    assert!(max_prims >= 4, "max_prims unexpectedly small: {max_prims}");
    let mesh_pso = g::create_mesh_pso(&env.dev2, &host_rs, &ms_dxil, &ps_dxil);

    const NUM_DRAWS: usize = 44;
    let rt = g::create_texture2d_rt(&env.dev);
    let rb = g::create_buffer(
        &env.dev,
        (NUM_DRAWS as u64) * g::READBACK_BYTES,
        mh_d3d12_raw::types::D3D12_HEAP_TYPE_READBACK,
        D3D12_RESOURCE_FLAG_NONE,
        D3D12_RESOURCE_STATE_COPY_DEST,
    );
    let (rtv_heap, rtv_cpu) = g::create_rtv_heap(&env.dev);
    g::create_rtv(&env.dev, &rt, rtv_cpu);
    let _ = &rtv_heap;

    for &fusion in &[false, true] {
        mh_emu::set_barrier_fusion_override(Some(fusion));
        let (alloc, cl0, fence) = g::create_cmd_objects(&env.dev);
        let cl6 = cl0.as_ptr();
        let gcl = cl6 as *mut mh_d3d12_raw::vtables::ID3D12GraphicsCommandList;
        let cl_addr = cl6 as usize;
        mh_emu::track::on_cmd_reset(cl_addr, 0);
        g::setup_graphics_rs_and_pso(gcl, cl_addr, &host_rs, mesh_pso);
        // SAFETY: CL live; RTV bound and viewport set.
        unsafe {
            g::cl_om_set_render_targets(gcl, rtv_cpu);
            g::cl_set_viewport_scissor(gcl);
        }

        // Per-draw expected color & coverage.
        let mut expectations: Vec<(u32, u32, u32, u32)> = Vec::new(); // (r,g) p00 expected, p77 expected
        for i in 0..NUM_DRAWS {
            let (p, v) = match i % 5 {
                0 => (0u32, 4u32),
                1 => (1u32, 4u32),
                2 => (max_prims, 64u32),
                3 => ((max_prims / 2).max(2).min(max_prims - 1), 64u32),
                _ => (max_prims - 1, 64u32),
            };
            let r = ((i * 17 + 40) % 255 + 1) as u32;
            let gr = ((i * 29 + 80) % 255 + 1) as u32;
            let color = r | (gr << 8) | (77u32 << 16) | (0xffu32 << 24);
            let black = 0u32; // clear [0,0,0,0] matches RT creation clear value
            let exp00 = if p == 0 { black } else { color };
            let exp77 = if p >= 2 { color } else { black };
            expectations.push((exp00, exp77, r, gr));

            // SAFETY: CL live; clear while RT is in RENDER_TARGET.
            unsafe {
                g::cl_clear_rtv(gcl, rtv_cpu, [0.0, 0.0, 0.0, 0.0]);
                g::set_gfx_consts(gcl, cl_addr, 0, &[p, v, r, gr], 0);
            }
            // SAFETY: CL6 live; real vtable wrappers.
            let drawn = unsafe { mh_emu::handle_dispatch_mesh(cl6, 1, 1, 1, &cops) };
            assert!(
                drawn,
                "pass fusion={fusion} draw {i} (p={p}, v={v}): DispatchMesh must be emulated"
            );
            // Flush pending fusion batch + restore host state before host clear/copy.
            // SAFETY: CL live; real wrappers.
            unsafe {
                mh_emu::flush_emu_state_if_active(gcl, &cops);
                g::record_rt_copy_to_readback_at(
                    gcl,
                    &rt,
                    &rb,
                    (i as u64) * g::READBACK_BYTES,
                );
                rt_transition(
                    gcl,
                    &rt,
                    D3D12_RESOURCE_STATE_COPY_SOURCE,
                    D3D12_RESOURCE_STATE_RENDER_TARGET,
                );
            }
        }
        // SAFETY: CL live and recording.
        let close_hr = unsafe { ((*(*gcl).vtbl).close)(gcl) };
        assert_eq!(close_hr, 0, "CL Close hr=0x{:08x}", close_hr as u32);
        let lists = [cl6 as *mut mh_d3d12_raw::vtables::ID3D12CommandList];
        g::submit_lists(&env.queue, &lists);
        let fv = if fusion { 2 } else { 1 } as u64;
        g::signal_and_wait(&env.queue, &fence, fv);
        g::assert_debug_clean(
            &env.debug,
            &format!("scratch_reuse_fusion_{fusion}"),
        );

        for (i, &(exp00, exp77, r, gr)) in expectations.iter().enumerate() {
            let off = (i as u64) * g::READBACK_BYTES;
            let px00 = g::readback_pixel_at(&rb, off);
            let px77 = g::readback_pixel_at(
                &rb,
                off + 7 * u64::from(g::READBACK_ROW_PITCH) + 7 * 4,
            );
            let check = |px: u32, exp: u32, which: &str| {
                let e = [exp & 0xFF, (exp >> 8) & 0xFF, (exp >> 16) & 0xFF];
                let g = [px & 0xFF, (px >> 8) & 0xFF, (px >> 16) & 0xFF];
                for c in 0..3 {
                    assert!(
                        g[c].abs_diff(e[c]) <= 1,
                        "fusion={fusion} draw={i} r={r} g={gr} {which}: channel {c} got={} expected={} px=0x{px:08x}",
                        g[c],
                        e[c]
                    );
                }
            };
            check(px00, exp00, "pixel(0,0)");
            check(px77, exp77, "pixel(7,7)");
        }
        // Release CL state after fence; drop allocator/CL owners explicitly.
        mh_emu::on_cl_reset(cl6 as *mut c_void);
        mh_emu::track::on_cmd_destroyed(cl_addr);
        drop(alloc);
        drop(cl0);
        drop(fence);
    }
    mh_emu::set_barrier_fusion_override(None);
    eprintln!(
        "gpu_v0109_scratch_reuse_dynamic_counts ok: draws={NUM_DRAWS} max_prims={max_prims} passes=2 infoqueue_errors=0 warnings=0"
    );
    env.teardown();
}

/// Verifies a TopologyCache HIT marks only graphics dirty (never compute) via
/// `cl_stage_emu_flags`.
#[test]
fn gpu_v0109_topo_hit_only_graphics_dirty() {
    let _serial = GPU_SERIAL.lock().unwrap_or_else(|p| p.into_inner());
    let Some(env) = g::setup_env("v0109_topo_hit_flags", "on", false) else {
        return;
    };
    mh_emu::set_topo_cache_enabled_override(Some(true));
    mh_emu::set_barrier_fusion_override(Some(false));
    let cops = g::cl_ops();

    let params = root_sig_params();
    let blob = g::build_rs_blob(
        &env.d3d,
        &params,
        D3D12_ROOT_SIGNATURE_FLAG_ALLOW_INPUT_ASSEMBLER_INPUT_LAYOUT,
    );
    let host_rs = g::register_host_rs(&env.dev, &blob);
    // Static-count mesh shader (max_prims=126, R16 index-only FAST) eligible
    // for TopologyCache: same MS/PS shape as the other TopologyCache tests.
    const MS_STATIC: &str = r#"
struct VSOut { float4 pos : SV_Position; float3 nrm : NORMAL; };
[numthreads(128, 1, 1)]
[outputtopology("triangle")]
void main(uint gtid : SV_GroupThreadID, uint gid : SV_GroupID,
          out vertices VSOut verts[64], out indices uint3 tris[128])
{
    SetMeshOutputCounts(64, 126);
    if (gtid < 64) {
        uint k = gtid & 3u;
        float2 p = float2((k << 1) & 2u, k & 2u);
        VSOut v;
        v.pos = float4(p * float2(2.0, -2.0) + float2(-1.0, 1.0), 0.0, 1.0);
        v.nrm = float3(0.0, 0.0, 1.0);
        verts[gtid] = v;
    }
    if (gtid < 126) {
        tris[gtid] = uint3(0, 1, 2);
    }
}
"#;
    const PS_S: &str = r#"
struct PSIn { float4 pos : SV_Position; float3 nrm : NORMAL; };
float4 main(PSIn i) : SV_Target { return float4(0.1, 0.2, 0.3, 1.0); }
"#;
    let ms_dxil = env
        .dxc
        .compile_hlsl(MS_STATIC, "ms_6_5", "main")
        .expect("compile static MS");
    let ps_dxil = env
        .dxc
        .compile_hlsl(PS_S, "ps_6_5", "main")
        .expect("compile PS");
    let mesh_pso = g::create_mesh_pso(&env.dev2, &host_rs, &ms_dxil, &ps_dxil);

    let rt = g::create_texture2d_rt(&env.dev);
    let rb = g::create_buffer(
        &env.dev,
        g::READBACK_BYTES,
        mh_d3d12_raw::types::D3D12_HEAP_TYPE_READBACK,
        D3D12_RESOURCE_FLAG_NONE,
        D3D12_RESOURCE_STATE_COPY_DEST,
    );
    let (rtv_heap, rtv_cpu) = g::create_rtv_heap(&env.dev);
    g::create_rtv(&env.dev, &rt, rtv_cpu);
    let _ = &rtv_heap;
    let (_alloc, cl0, fence) = g::create_cmd_objects(&env.dev);
    let cl6 = cl0.as_ptr();
    let gcl = cl6 as *mut mh_d3d12_raw::vtables::ID3D12GraphicsCommandList;
    let cl_addr = cl6 as usize;
    mh_emu::track::on_cmd_reset(cl_addr, 0);
    g::setup_graphics_rs_and_pso(gcl, cl_addr, &host_rs, mesh_pso);
    // SAFETY: CL live.
    unsafe {
        g::cl_om_set_render_targets(gcl, rtv_cpu);
        g::cl_set_viewport_scissor(gcl);
        g::cl_clear_rtv(gcl, rtv_cpu, [0.0, 0.0, 0.0, 0.0]);
        g::set_gfx_consts(gcl, cl_addr, 0, &[0, 0, 0, 0], 0);
    }
    // Frame 1: TopologyCache MISS (writes persistent IB + compactor).
    // SAFETY: CL6 live; cops are real vtable wrappers.
    let d1 = unsafe { mh_emu::handle_dispatch_mesh(cl6, 1, 1, 1, &cops) };
    assert!(d1, "topo miss DispatchMesh must be emulated");
    // Flush + restore clears both dirty flags (bitmap now in VRAM).
    // SAFETY: CL live; cops are real vtable wrappers.
    unsafe { mh_emu::flush_emu_state_if_active(gcl, &cops) };
    // Frame 2: TOPO_CACHE HIT: draw from persistent IB; must mark ONLY graphics.
    // SAFETY: CL6 live; cops are real vtable wrappers.
    let d2 = unsafe { mh_emu::handle_dispatch_mesh(cl6, 1, 1, 1, &cops) };
    assert!(d2, "topo hit DispatchMesh must be emulated");
    let (gfx_dirty, cmp_dirty) = mh_emu::cl_stage_emu_flags(cl6 as *mut c_void);
    assert!(
        gfx_dirty,
        "TopologyCache HIT must mark graphics state dirty"
    );
    assert!(
        !cmp_dirty,
        "TopologyCache HIT must NOT mark compute state dirty (got gfx={gfx_dirty} cmp={cmp_dirty})"
    );
    // SAFETY: CL live; finish frame and readback.
    unsafe {
        mh_emu::flush_emu_state_if_active(gcl, &cops);
        g::record_rt_copy_to_readback(gcl, &rt, &rb);
        let hr = ((*(*gcl).vtbl).close)(gcl);
        assert_eq!(hr, 0, "CL Close hr=0x{:08x}", hr as u32);
    }
    let lists = [cl6 as *mut mh_d3d12_raw::vtables::ID3D12CommandList];
    g::submit_lists(&env.queue, &lists);
    g::signal_and_wait(&env.queue, &fence, 1);
    g::assert_debug_clean(&env.debug, "topo_hit_flags");
    let px = g::readback_pixel(&rb);
    let got = [px & 0xFF, (px >> 8) & 0xFF, (px >> 16) & 0xFF];
    for (c, e) in [26u32, 51, 77].iter().enumerate() {
        assert!(
            got[c].abs_diff(*e) <= 2,
            "topo hit pixel channel {c} got={} expected={} px=0x{px:08x}",
            got[c],
            e
        );
    }
    eprintln!("gpu_v0109_topo_hit_only_graphics_dirty ok: gfx_dirty=true cmp_dirty=false pixel=0x{px:08x}");
    mh_emu::track::on_cmd_destroyed(cl_addr);
    env.teardown();
}
