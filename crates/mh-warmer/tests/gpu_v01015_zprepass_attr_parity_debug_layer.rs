//! Real-GPU Debug Layer parity test for hotfix v0.10.15:
//! 1) Z-prepass (`PS == null`) + color pass with `DEPTH_FUNC_EQUAL`
//!    (`D3D12_COMPARISON_FUNC_EQUAL = 3`), `CullMode = BACK` and adequate
//!    `FrontCounterClockwise`, D32_FLOAT DSV. Both a FAST-eligible MS and a
//!    wave-blocked/FALLBACK MS must produce 100% expected pixels with no
//!    depth holes, identical to depth-disabled/ALWAYS references.
//! 2) FAST vs FALLBACK parity with `nointerpolation` attributes, alpha cutout
//!    (`clip`/discard), `SV_IsFrontFace` and `SV_PrimitiveID`: the opaque
//!    triangle is visible, the alpha=0 triangle is discarded, and both
//!    variants match exact pixels. Debug Layer 0 errors / 0 warnings.

mod gpu_v01010_common;
mod gpu_v01015_common;
mod gpu_v0108_common;

use core::ffi::c_void;
use std::sync::Mutex;

use mh_d3d12_raw::types::{
    D3D12CpuDescriptorHandle, D3D12_ROOT_SIGNATURE_FLAG_ALLOW_INPUT_ASSEMBLER_INPUT_LAYOUT,
};
use mh_d3d12_raw::vtables::{ID3D12CommandList, ID3D12GraphicsCommandList};
use mh_d3d12_raw::ComPtr;

use gpu_v01010_common as c;
use gpu_v01015_common as k;
use gpu_v0108_common as g;
use g::D3D12_RESOURCE_STATE_RENDER_TARGET;

static GPU_SERIAL: Mutex<()> = Mutex::new(());

const DEPTH_WRITE_ALL: u32 = 1;
const DEPTH_WRITE_ZERO: u32 = 0;

/// Full-quad MS with static counts and `p0.z/w` color. Clockwise in NDC
/// (TL, TR, BL / BL, TR, BR) so `CullMode=BACK` + `FrontCounterClockwise=0`
/// keeps both triangles front-facing.
const MS_FAST_Z: &str = r#"
cbuffer Params : register(b0) { uint4 p0; };
struct VSOut { float4 pos : SV_Position; float3 nrm : NORMAL; };
[numthreads(128, 1, 1)]
[outputtopology("triangle")]
void main(uint gtid : SV_GroupThreadID, uint gid : SV_GroupID,
          out vertices VSOut verts[64], out indices uint3 tris[128])
{
    SetMeshOutputCounts(4, 2);
    if (gtid < 4u) {
        uint i = gtid & 3u;
        float x = ((i & 1u) == 0u) ? -1.0 : 1.0;
        float y = ((i & 2u) == 0u) ?  1.0 : -1.0;
        VSOut v;
        v.pos = float4(x, y, 0.5, 1.0);
        v.nrm = float3((p0.z & 255u) / 255.0, (p0.w & 255u) / 255.0, 0.0);
        verts[gtid] = v;
    }
    if (gtid < 2u) {
        tris[gtid] = ((gtid & 1u) == 0u) ? uint3(0, 1, 2) : uint3(2, 1, 3);
    }
}
"#;

/// Same geometry as MS_FAST_Z plus a live wave op -> blocked from FAST, uses
/// the FALLBACK variant.
const MS_WAVE_Z: &str = r#"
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
        v.nrm = float3((p0.z & 255u) / 255.0, (p0.w & 255u) / 255.0, lane / 255.0);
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

/// Two full-screen triangles: primitive 0 opaque (`col.a = 1`), primitive 1
/// alpha cutout (`col.a = 0`). Output uses `nointerpolation` attributes.
const MS_NOINTERP_CUTOUT: &str = r#"
struct VSOut { float4 pos : SV_Position; nointerpolation float4 col : COLOR0; };
[numthreads(128, 1, 1)]
[outputtopology("triangle")]
void main(uint gtid : SV_GroupThreadID, uint gid : SV_GroupID,
          out vertices VSOut verts[64], out indices uint3 tris[2])
{
    SetMeshOutputCounts(6, 2);
    if (gtid < 6u) {
        uint k = gtid % 3u;
        // Full-screen triangle (-1,-1), (-1,3), (3,-1): clockwise in NDC.
        float x = (k == 2u) ? 3.0 : -1.0;
        float y = (k == 1u) ? 3.0 : -1.0;
        VSOut v;
        v.pos = float4(x, y, 0.5, 1.0);
        if (gtid < 3u) {
            v.col = float4(180.0 / 255.0, 70.0 / 255.0, 0.0, 1.0);
        } else {
            v.col = float4(250.0 / 255.0, 10.0 / 255.0, 0.0, 0.0);
        }
        verts[gtid] = v;
    }
    if (gtid == 0u) { tris[0] = uint3(0, 1, 2); }
    if (gtid == 1u) { tris[1] = uint3(3, 4, 5); }
}
"#;

const PS_NOINTERP_CUTOUT: &str = r#"
struct PSIn { float4 pos : SV_Position; nointerpolation float4 col : COLOR0; };
float4 main(PSIn i, uint primId : SV_PrimitiveID, bool front : SV_IsFrontFace) : SV_Target {
    clip(i.col.a - 0.5);
    float r = i.col.r + float(primId) * (5.0 / 255.0);
    float g = front ? i.col.g : (200.0 / 255.0);
    return float4(r, g, 77.0 / 255.0, 1.0);
}
"#;

#[allow(clippy::too_many_arguments)]
fn dispatch_and_copy(
    env: &g::GpuEnv,
    host_rs: &ComPtr<mh_d3d12_raw::vtables::ID3D12RootSignature>,
    pso: *mut c_void,
    rt: &ComPtr<mh_d3d12_raw::vtables::ID3D12Resource>,
    rb: &ComPtr<mh_d3d12_raw::vtables::ID3D12Resource>,
    rb_offset: u64,
    rtv: D3D12CpuDescriptorHandle,
    dsv: Option<D3D12CpuDescriptorHandle>,
    clear_color: Option<[f32; 4]>,
    clear_dsv_depth: Option<f32>,
    consts: &[u32],
    label: &str,
) {
    let cops = g::cl_ops();
    let (alloc, cl, fence) = g::create_cmd_objects(&env.dev);
    let cl6 = cl.as_ptr();
    let gcl = cl6 as *mut ID3D12GraphicsCommandList;
    let addr = cl6 as usize;
    mh_emu::track::on_cmd_reset(addr, 0);
    g::setup_graphics_rs_and_pso(gcl, addr, host_rs, pso);
    // SAFETY: CL, RTV and optional DSV are live descriptor handles.
    unsafe { k::om_set_rt_with_dsv(gcl, rtv, dsv) };
    if let Some(color) = clear_color {
        // SAFETY: CL live and RTV valid.
        unsafe { g::cl_clear_rtv(gcl, rtv, color) };
    }
    if let (Some(dsv_handle), Some(depth)) = (dsv, clear_dsv_depth) {
        // SAFETY: CL live and DSV valid.
        unsafe { k::clear_dsv(gcl, dsv_handle, depth) };
    }
    // SAFETY: CL live; viewport/scissor valid.
    unsafe { g::cl_set_viewport_scissor(gcl) };
    // SAFETY: CL live; root constant layout matches the PSO.
    unsafe { g::set_gfx_consts(gcl, addr, 0, consts, 0) };

    // SAFETY: CL6 + cops wrappers live.
    let (emulated, reason) = unsafe { mh_emu::handle_dispatch_mesh_reason(cl6, 1, 1, 1, &cops) };
    assert!(emulated, "{label}: DispatchMesh must be emulated (reason={reason})");
    assert_eq!(reason, "none", "{label}: emulated reason must be none");
    assert_eq!(mh_emu::debug_scratch_clamped(), 0, "{label}: scratch_clamped");

    // SAFETY: CL live; flush + copy RT to readback.
    unsafe {
        mh_emu::flush_emu_state_if_active(gcl, &cops);
        g::record_rt_copy_to_readback_at(gcl, rt, rb, rb_offset);
    }
    c::rt_transition(
        gcl,
        rt,
        c::COPY_SOURCE_STATE,
        D3D12_RESOURCE_STATE_RENDER_TARGET,
    );
    // SAFETY: CL live; close.
    let hr = unsafe { ((*(*gcl).vtbl).close)(gcl) };
    assert_eq!(hr, 0, "{label}: Close hr=0x{:08x}", hr as u32);
    let lists = [cl6 as *mut ID3D12CommandList];
    g::submit_lists(&env.queue, &lists);
    g::signal_and_wait(&env.queue, &fence, 1);
    assert_eq!(g::device_removed_reason(&env.dev), 0, "{label}: device removed");
    mh_emu::on_cl_reset(cl6 as *mut c_void);
    mh_emu::track::on_cmd_destroyed(addr);
    drop(alloc);
    drop(cl);
    drop(fence);
}

fn pixel_slot(rb: &ComPtr<mh_d3d12_raw::vtables::ID3D12Resource>, slot: usize, x: u64, y: u64) -> u32 {
    let off = (slot as u64) * g::READBACK_BYTES
        + y * u64::from(g::READBACK_ROW_PITCH)
        + x * 4;
    g::readback_pixel_at(rb, off)
}

fn assert_slot_color(
    rb: &ComPtr<mh_d3d12_raw::vtables::ID3D12Resource>,
    slot: usize,
    exp: [u32; 3],
    label: &str,
) {
    for y in 0..8u64 {
        for x in 0..8u64 {
            let px = pixel_slot(rb, slot, x, y);
            c::assert_pixel_rgb(px, exp, &format!("{label} ({x},{y})"));
        }
    }
}

fn assert_slots_equal(
    rb: &ComPtr<mh_d3d12_raw::vtables::ID3D12Resource>,
    a: usize,
    b: usize,
    label: &str,
) {
    for y in 0..8u64 {
        for x in 0..8u64 {
            let pa = pixel_slot(rb, a, x, y);
            let pb = pixel_slot(rb, b, x, y);
            assert_eq!(pa, pb, "{label}: pixel ({x},{y}) differs a=0x{pa:08x} b=0x{pb:08x}");
        }
    }
}

#[test]
fn gpu_v01015_zprepass_attr_parity_debug_layer() {
    let _serial = GPU_SERIAL.lock().unwrap_or_else(|p| p.into_inner());
    let Some(env) = g::setup_env("v01015_zprepass_attr", "off", false) else {
        return;
    };
    std::env::set_var("MESH_HYBRID_PACKED_ATTR", "off");
    std::env::set_var("MESH_HYBRID_AUTO_FAST", "1");
    std::env::set_var("MESH_HYBRID_NO_PSO_CACHE", "1");
    mh_emu::set_topo_cache_enabled_override(Some(false));
    mh_emu::set_barrier_fusion_override(Some(false));
    mh_emu::debug_reset_scratch_stats();

    let params = c::one_const_params();
    let blob = g::build_rs_blob(
        &env.d3d,
        &params,
        D3D12_ROOT_SIGNATURE_FLAG_ALLOW_INPUT_ASSEMBLER_INPUT_LAYOUT,
    );
    let host_rs = g::register_host_rs(&env.dev, &blob);

    let rt = g::create_texture2d_rt(&env.dev);
    let rb = g::create_buffer(
        &env.dev,
        10 * g::READBACK_BYTES,
        mh_d3d12_raw::types::D3D12_HEAP_TYPE_READBACK,
        mh_d3d12_raw::types::D3D12_RESOURCE_FLAG_NONE,
        mh_d3d12_raw::types::D3D12_RESOURCE_STATE_COPY_DEST,
    );
    let (rtv_heap, rtv) = g::create_rtv_heap(&env.dev);
    g::create_rtv(&env.dev, &rt, rtv);
    let depth = k::create_depth_texture(&env.dev);
    let (dsv_heap, dsv) = k::create_dsv(&env.dev, &depth);
    let _ = (&rtv_heap, &dsv_heap);

    // ---------------------------------------------------------------------
    // 1) Z-prepass (PS null) + color pass DEPTH_FUNC_EQUAL vs references.
    // ---------------------------------------------------------------------
    let ps_color = env
        .dxc
        .compile_hlsl(PS_COLOR_NRM, "ps_6_5", "main")
        .expect("compile color PS");
    let consts = [4u32, 4, 200, 60];
    let mut slot = 0usize;
    for (tag, ms_hlsl) in [("fast-z", MS_FAST_Z), ("wave-fallback-z", MS_WAVE_Z)] {
        let ms_dxil = env
            .dxc
            .compile_hlsl(ms_hlsl, "ms_6_5", "main")
            .unwrap_or_else(|e| panic!("{tag}: compile MS failed: {e}"));
        let pso_pre = k::create_mesh_pso_custom(
            &env.dev2,
            &host_rs,
            &ms_dxil,
            None,
            true,
            DEPTH_WRITE_ALL,
            k::D3D12_COMPARISON_FUNC_LESS_EQUAL,
            Some(k::DXGI_FORMAT_D32_FLOAT),
            0,
            k::D3D12_CULL_MODE_BACK,
        );
        let pso_eq = k::create_mesh_pso_custom(
            &env.dev2,
            &host_rs,
            &ms_dxil,
            Some(&ps_color),
            true,
            DEPTH_WRITE_ZERO,
            k::D3D12_COMPARISON_FUNC_EQUAL,
            Some(k::DXGI_FORMAT_D32_FLOAT),
            0,
            k::D3D12_CULL_MODE_BACK,
        );
        let pso_ref_disabled = k::create_mesh_pso_custom(
            &env.dev2,
            &host_rs,
            &ms_dxil,
            Some(&ps_color),
            false,
            DEPTH_WRITE_ZERO,
            k::D3D12_COMPARISON_FUNC_ALWAYS,
            None,
            0,
            k::D3D12_CULL_MODE_BACK,
        );
        let pso_ref_always = k::create_mesh_pso_custom(
            &env.dev2,
            &host_rs,
            &ms_dxil,
            Some(&ps_color),
            true,
            DEPTH_WRITE_ZERO,
            k::D3D12_COMPARISON_FUNC_ALWAYS,
            Some(k::DXGI_FORMAT_D32_FLOAT),
            0,
            k::D3D12_CULL_MODE_BACK,
        );

        let s_pre = slot;
        dispatch_and_copy(
            &env,
            &host_rs,
            pso_pre,
            &rt,
            &rb,
            (s_pre as u64) * g::READBACK_BYTES,
            rtv,
            Some(dsv),
            Some([0.0, 0.0, 0.0, 0.0]),
            Some(1.0),
            &consts,
            &format!("{tag}/prepass"),
        );
        slot += 1;

        let s_eq = slot;
        dispatch_and_copy(
            &env,
            &host_rs,
            pso_eq,
            &rt,
            &rb,
            (s_eq as u64) * g::READBACK_BYTES,
            rtv,
            Some(dsv),
            None,
            None,
            &consts,
            &format!("{tag}/color-equal"),
        );
        slot += 1;

        let s_ref_dis = slot;
        dispatch_and_copy(
            &env,
            &host_rs,
            pso_ref_disabled,
            &rt,
            &rb,
            (s_ref_dis as u64) * g::READBACK_BYTES,
            rtv,
            None,
            Some([0.0, 0.0, 0.0, 0.0]),
            None,
            &consts,
            &format!("{tag}/ref-disabled"),
        );
        slot += 1;

        let s_ref_alw = slot;
        dispatch_and_copy(
            &env,
            &host_rs,
            pso_ref_always,
            &rt,
            &rb,
            (s_ref_alw as u64) * g::READBACK_BYTES,
            rtv,
            Some(dsv),
            Some([0.0, 0.0, 0.0, 0.0]),
            Some(1.0),
            &consts,
            &format!("{tag}/ref-always"),
        );
        slot += 1;

        assert_slot_color(&rb, s_eq, [200, 60, 77], &format!("{tag}/color-equal"));
        assert_slots_equal(&rb, s_eq, s_ref_dis, &format!("{tag}/equal-vs-disabled"));
        assert_slots_equal(&rb, s_eq, s_ref_alw, &format!("{tag}/equal-vs-always"));
    }

    // ---------------------------------------------------------------------
    // 2) FAST vs FALLBACK parity: nointerpolation + alpha cutout +
    //    SV_PrimitiveID / SV_IsFrontFace.
    // ---------------------------------------------------------------------
    let ms_attr = env
        .dxc
        .compile_hlsl(MS_NOINTERP_CUTOUT, "ms_6_5", "main")
        .expect("compile nointerpolation MS");
    let ps_attr = env
        .dxc
        .compile_hlsl(PS_NOINTERP_CUTOUT, "ps_6_5", "main")
        .expect("compile nointerpolation PS");
    let consts_zero = [0u32, 0, 0, 0];

    std::env::set_var("MESH_HYBRID_AUTO_FAST", "1");
    std::env::set_var("MESH_HYBRID_NO_PSO_CACHE", "1");
    let pso_fast = g::create_mesh_pso(&env.dev2, &host_rs, &ms_attr, &ps_attr);
    let s_fast = slot;
    dispatch_and_copy(
        &env,
        &host_rs,
        pso_fast,
        &rt,
        &rb,
        (s_fast as u64) * g::READBACK_BYTES,
        rtv,
        None,
        Some([0.0, 0.0, 0.0, 0.0]),
        None,
        &consts_zero,
        "attr/fast",
    );
    slot += 1;

    std::env::set_var("MESH_HYBRID_AUTO_FAST", "0");
    std::env::set_var("MESH_HYBRID_NO_PSO_CACHE", "1");
    let pso_fb = g::create_mesh_pso(&env.dev2, &host_rs, &ms_attr, &ps_attr);
    let s_fb = slot;
    dispatch_and_copy(
        &env,
        &host_rs,
        pso_fb,
        &rt,
        &rb,
        (s_fb as u64) * g::READBACK_BYTES,
        rtv,
        None,
        Some([0.0, 0.0, 0.0, 0.0]),
        None,
        &consts_zero,
        "attr/fallback",
    );

    assert_slot_color(&rb, s_fast, [180, 70, 77], "attr/fast");
    assert_slot_color(&rb, s_fb, [180, 70, 77], "attr/fallback");
    assert_slots_equal(&rb, s_fast, s_fb, "attr/fast-vs-fallback");

    assert_eq!(mh_emu::debug_scratch_clamped(), 0, "global scratch_clamped");
    g::assert_debug_clean(&env.debug, "v01015_zprepass_attr");

    mh_emu::set_barrier_fusion_override(None);
    mh_emu::set_topo_cache_enabled_override(None);
    mh_emu::debug_reset_scratch_stats();
    std::env::set_var("MESH_HYBRID_AUTO_FAST", "1");
    drop(rb);
    drop(rt);
    drop(depth);
    eprintln!(
        "gpu_v01015_zprepass_attr_parity ok zprepass=exact refs=exact attr_fast_fallback=exact cutout=discarded clamped=0 infoqueue_errors=0 warnings=0"
    );
    env.teardown();
}
