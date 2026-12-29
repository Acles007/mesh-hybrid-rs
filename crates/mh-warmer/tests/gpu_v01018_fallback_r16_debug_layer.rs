//! Real-GPU Debug Layer test for v0.10.18: FALLBACK with 16-bit (R16) indices
//! end-to-end in runtime/warmer, both direct `DispatchMesh` and fused
//! `ExecuteIndirect(DISPATCH_MESH)` batching.
//!
//! Verifies:
//! - `convert_ms` FALLBACK produces `meta.index_size == 2` and emits `i16`
//!   index stores;
//! - a wave-blocked MS (FALLBACK-only) renders identical pixels via direct
//!   dispatch and via `ExecuteIndirect`, with Barrier Fusion ON and OFF;
//! - fused batching still coalesces R16 FALLBACK indirect records
//!   (`flush_delta < calls`, `max_batch >= 2`, `indirect_items == records`);
//! - `debug_indirect_skip_count` delta is 0, `scratch_clamped` is 0, and the
//!   Debug Layer reports 0 errors / 0 warnings.

mod gpu_v01010_common;
mod gpu_v01011_common;
mod gpu_v0108_common;

use core::ffi::c_void;
use core::ptr;
use std::sync::Mutex;

use mh_d3d12_raw::types::D3D12_ROOT_SIGNATURE_FLAG_ALLOW_INPUT_ASSEMBLER_INPUT_LAYOUT;
use mh_d3d12_raw::vtables::{ID3D12CommandList, ID3D12GraphicsCommandList, ID3D12RootSignature};
use mh_d3d12_raw::ComPtr;
use mh_dxil::ConvertMsOptions;

use gpu_v01010_common as c;
use gpu_v01011_common as c11;
use gpu_v0108_common as g;
use g::D3D12_RESOURCE_STATE_RENDER_TARGET;

static GPU_SERIAL: Mutex<()> = Mutex::new(());

/// Wave-op blocked (forces FALLBACK only) full-quad MS using `p0.z/w` color.
/// Geometry winding matches `CullMode=BACK` + `FrontCounterClockwise=0`.
const MS_WAVE_FULLQUAD: &str = r#"
cbuffer Params : register(b0) { uint4 p0; };
struct VSOut { float4 pos : SV_Position; float3 nrm : NORMAL; };
[numthreads(128, 1, 1)]
[outputtopology("triangle")]
void main(uint gtid : SV_GroupThreadID, uint gid : SV_GroupID,
          out vertices VSOut verts[64], out indices uint3 tris[128])
{
    uint lane = WaveReadLaneFirst(gtid);
    SetMeshOutputCounts(4, 2);
    if (gtid < 4u) {
        uint i = gtid & 3u;
        float x = ((i & 1u) == 0u) ? -1.0 : 1.0;
        float y = ((i & 2u) == 0u) ?  1.0 : -1.0;
        VSOut v;
        v.pos = float4(x, y, 0.5, 1.0);
        v.nrm = float3(((p0.z + lane) & 255u) / 255.0, (p0.w & 255u) / 255.0, 0.0);
        verts[gtid] = v;
    }
    if (gtid < 2u) {
        tris[gtid] = ((gtid & 1u) == 0u) ? uint3(0, 1, 2) : uint3(2, 1, 3);
    }
}
"#;

const PS_COLOR_NRM: &str = r#"
struct PSIn { float4 pos : SV_Position; float3 nrm : NORMAL; };
float4 main(PSIn i) : SV_Target {
    return float4(i.nrm.r, i.nrm.g, 77.0 / 255.0, 1.0);
}
"#;

#[allow(clippy::too_many_arguments)]
fn run_batch_case(
    env: &g::GpuEnv,
    host_rs: &ComPtr<ID3D12RootSignature>,
    pso: *mut c_void,
    sig: *mut c_void,
    args: &ComPtr<mh_d3d12_raw::vtables::ID3D12Resource>,
    max_count: u32,
    calls: u32,
    consts: &[u32],
    label: &str,
) -> Vec<u32> {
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
    g::setup_graphics_rs_and_pso(gcl, addr, host_rs, pso);
    c::clear_rt_and_viewport(gcl, rtv);
    // SAFETY: CL live; 4-dword root constant layout matches `one_const_params`.
    unsafe { g::set_gfx_consts(gcl, addr, 0, consts, 0) };

    let skip_before = mh_emu::debug_indirect_skip_count();
    for call in 0..calls {
        // SAFETY: CL, signature, args buffer and ops wrappers are live.
        let emulated = unsafe {
            mh_emu::handle_execute_indirect_mesh(
                gcl,
                sig,
                max_count,
                args.as_ptr(),
                0,
                ptr::null_mut(),
                0,
                &cops,
            )
        };
        assert!(
            emulated,
            "{label}: call{call} ExecuteIndirect(max_count={max_count}) must be emulated"
        );
        assert_eq!(
            mh_emu::debug_indirect_skip_count(),
            skip_before,
            "{label}: call{call} indirect skip delta must be 0"
        );
    }
    assert_eq!(
        mh_emu::debug_scratch_clamped(),
        0,
        "{label}: scratch_clamped must stay 0"
    );

    // SAFETY: CL live; flush/pending state valid; RT in RENDER_TARGET state.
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
    // SAFETY: CL live; all recorded commands complete the submission.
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

    let mut out = Vec::with_capacity(64);
    for y in 0..8u64 {
        for x in 0..8u64 {
            let off = y * u64::from(g::READBACK_ROW_PITCH) + x * 4;
            out.push(g::readback_pixel_at(&rb, off));
        }
    }
    mh_emu::on_cl_reset(cl6 as *mut c_void);
    mh_emu::track::on_cmd_destroyed(addr);
    drop(alloc);
    drop(cl);
    drop(fence);
    out
}

fn run_direct_case(
    env: &g::GpuEnv,
    host_rs: &ComPtr<ID3D12RootSignature>,
    pso: *mut c_void,
    consts: &[u32],
    label: &str,
) -> Vec<u32> {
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
    g::setup_graphics_rs_and_pso(gcl, addr, host_rs, pso);
    c::clear_rt_and_viewport(gcl, rtv);
    // SAFETY: CL live; 4-dword root constant layout matches `one_const_params`.
    unsafe { g::set_gfx_consts(gcl, addr, 0, consts, 0) };

    // SAFETY: CL6 + ops wrappers live.
    let (emulated, reason) = unsafe { mh_emu::handle_dispatch_mesh_reason(cl6, 2, 2, 1, &cops) };
    assert!(
        emulated,
        "{label}: FALLBACK R16 direct DispatchMesh must be emulated (reason={reason})"
    );
    assert_eq!(reason, "none", "{label}: emulated reason must be none");
    assert_eq!(
        mh_emu::debug_scratch_clamped(),
        0,
        "{label}: scratch_clamped must stay 0"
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

    let mut out = Vec::with_capacity(64);
    for y in 0..8u64 {
        for x in 0..8u64 {
            let off = y * u64::from(g::READBACK_ROW_PITCH) + x * 4;
            out.push(g::readback_pixel_at(&rb, off));
        }
    }
    mh_emu::on_cl_reset(cl6 as *mut c_void);
    mh_emu::track::on_cmd_destroyed(addr);
    drop(alloc);
    drop(cl);
    drop(fence);
    out
}

fn assert_all_pixels(pixels: &[u32], exp: [u32; 3], label: &str) {
    assert_eq!(pixels.len(), 64, "{label}: pixel count");
    for (i, &px) in pixels.iter().enumerate() {
        c::assert_pixel_rgb(px, exp, &format!("{label} px{i}"));
    }
}

#[test]
fn gpu_v01018_fallback_r16_debug_layer() {
    let _serial = GPU_SERIAL.lock().unwrap_or_else(|p| p.into_inner());
    let Some(env) = g::setup_env("v01018_fallback_r16", "off", false) else {
        return;
    };
    std::env::set_var("MESH_HYBRID_PACKED_ATTR", "off");
    std::env::set_var("MESH_HYBRID_AUTO_FAST", "1");
    std::env::set_var("MESH_HYBRID_NO_PSO_CACHE", "1");
    std::env::set_var("MESH_HYBRID_FAST_R16_MODE", "compacted");
    mh_emu::set_topo_cache_enabled_override(Some(false));
    mh_emu::debug_reset_scratch_stats();

    let params = c::one_const_params();
    let blob = g::build_rs_blob(
        &env.d3d,
        &params,
        D3D12_ROOT_SIGNATURE_FLAG_ALLOW_INPUT_ASSEMBLER_INPUT_LAYOUT,
    );
    let host_rs = g::register_host_rs(&env.dev, &blob);

    let ps_dxil = env
        .dxc
        .compile_hlsl(PS_COLOR_NRM, "ps_6_5", "main")
        .expect("compile PS");
    let ms_wave = env
        .dxc
        .compile_hlsl(MS_WAVE_FULLQUAD, "ms_6_5", "main")
        .expect("compile wave MS");

    // The FALLBACK conversion used by runtime/warmer must be R16 (index_size=2)
    // and the generated CS stores 16-bit indices.
    let conv = mh_dxil::convert_ms_from_dxbc(
        &ms_wave,
        Some(&ps_dxil),
        &ConvertMsOptions::fallback(false, 0),
    )
    .expect("FALLBACK conversion");
    assert_eq!(conv.meta.index_size, 2, "FALLBACK index_size must be R16");
    assert!(
        conv.ll.contains("rawBufferStore.i16"),
        "FALLBACK R16 shader must store i16 indices"
    );
    assert!(
        conv.ll.contains("to i16"),
        "FALLBACK R16 shader must truncate indices to i16"
    );

    // Wave-blocked MS -> FALLBACK only (no FAST variant).
    let pso_wave = g::create_mesh_pso(&env.dev2, &host_rs, &ms_wave, &ps_dxil);

    // 12-byte stride DISPATCH_MESH signature (no prefix, no extra args).
    let sig = c11::create_mesh_signature_stride(&env.dev, ptr::null_mut(), 12);

    let args_one = c::create_upload_u32s(&env.dev, &[2, 2, 1]);
    let args_four = c::create_upload_u32s(
        &env.dev,
        &[2, 2, 1, 2, 2, 1, 2, 2, 1, 2, 2, 1],
    );
    let consts = [2, 4, 180, 70];
    let exp = [180, 70, 77];

    // (a) Direct draw FALLBACK R16.
    mh_emu::set_barrier_fusion_override(Some(false));
    let px_direct = run_direct_case(&env, &host_rs, pso_wave, &consts, "direct");
    assert_all_pixels(&px_direct, exp, "direct/FALLBACK-R16");

    // (b) ExecuteIndirect(DISPATCH_MESH) FALLBACK R16 with fusion ON/OFF.
    let mut results = Vec::new();
    for (fusion, tag) in [(true, "fusion-on"), (false, "fusion-off")] {
        mh_emu::set_barrier_fusion_override(Some(fusion));
        mh_emu::debug_reset_scratch_stats();
        let skip_before = mh_emu::debug_indirect_skip_count();

        let s0 = mh_emu::debug_barrier_fusion_stats();
        let px_one = run_batch_case(
            &env,
            &host_rs,
            pso_wave,
            sig,
            &args_one,
            1,
            12,
            &consts,
            &format!("{tag}/calls12"),
        );
        let s1 = mh_emu::debug_barrier_fusion_stats();
        assert_all_pixels(&px_one, exp, &format!("{tag}/calls12"));
        let flush_delta = s1.0 - s0.0;
        let indirect_delta = s1.2 - s0.2;
        if fusion {
            assert!(
                flush_delta < 12,
                "{tag}/calls12: R16 FALLBACK must still batch (flush_delta={flush_delta})"
            );
            assert!(
                s1.1 >= 2,
                "{tag}/calls12: max batch must be >= 2 (got {})",
                s1.1
            );
            assert_eq!(
                indirect_delta, 12,
                "{tag}/calls12: indirect_items delta must equal queued records"
            );
        }

        let s2 = mh_emu::debug_barrier_fusion_stats();
        let px_four = run_batch_case(
            &env,
            &host_rs,
            pso_wave,
            sig,
            &args_four,
            4,
            1,
            &consts,
            &format!("{tag}/maxcount4"),
        );
        let s3 = mh_emu::debug_barrier_fusion_stats();
        assert_all_pixels(&px_four, exp, &format!("{tag}/maxcount4"));
        let flush_delta4 = s3.0 - s2.0;
        let indirect_delta4 = s3.2 - s2.2;
        if fusion {
            assert_eq!(
                flush_delta4, 1,
                "{tag}/maxcount4: 4 queued R16 records must flush as one batch"
            );
            assert!(
                s3.1 >= 4,
                "{tag}/maxcount4: max batch must be >= 4 (got {})",
                s3.1
            );
            assert_eq!(
                indirect_delta4, 4,
                "{tag}/maxcount4: indirect_items delta must equal 4"
            );
        }

        assert_eq!(
            mh_emu::debug_indirect_skip_count(),
            skip_before,
            "{tag}: indirect skip delta must be 0"
        );
        assert_eq!(mh_emu::debug_scratch_clamped(), 0, "{tag}: scratch_clamped");
        if fusion {
            eprintln!(
                "gpu_v01018 stats fusion=on calls12: flush_delta={flush_delta} max_batch={} indirect_delta={indirect_delta}; maxcount4: flush_delta={flush_delta4} max_batch={} indirect_delta={indirect_delta4}",
                s1.1, s3.1
            );
        }
        results.push((px_one, px_four));
    }

    assert_eq!(
        results[0].0, results[1].0,
        "calls12 pixels must match between fusion ON/OFF"
    );
    assert_eq!(
        results[0].1, results[1].1,
        "maxcount4 pixels must match between fusion ON/OFF"
    );
    assert_eq!(
        px_direct, results[0].0,
        "direct draw and indirect pixels must match (R16 FALLBACK)"
    );

    assert_eq!(mh_emu::debug_scratch_clamped(), 0, "global scratch_clamped");
    g::assert_debug_clean(&env.debug, "v01018_fallback_r16");

    drop(args_four);
    drop(args_one);
    mh_emu::set_barrier_fusion_override(None);
    mh_emu::set_topo_cache_enabled_override(None);
    mh_emu::debug_reset_scratch_stats();
    std::env::remove_var("MESH_HYBRID_FAST_R16_MODE");
    eprintln!(
        "gpu_v01018_fallback_r16 ok index_size=2 i16=1 direct=1 pixel_equal=1 max_count_4=1 skip=0 clamped=0 infoqueue_errors=0 warnings=0"
    );
    env.teardown();
}
