//! Real-GPU Debug Layer regression test for hotfix v0.10.15:
//! FAST variants must NOT be built for mesh shaders with `wave*`/`quad*`/
//! `barrier`/groupshared/UAV-store features. The reference C++ FAST path
//! rejects them with `VsModeBlocker`; without that gate, `ConvertMsToVs`
//! runs the MS body per output vertex and `WaveReadLaneFirst(gtid)` returns
//! the first emitted vertex index (5) instead of lane 0.
//!
//! The synthetic MS below compiles for `ms_6_5` and is blocked by
//! `barrier or wave/quad op`. With FALLBACK/native execution `base == 0` so
//! every pixel is `[0, 0, 77]`; the buggy FAST path produced `[5, 0, 77]`.
//! Asserts exact pixels, `emulated=true`, `scratch_clamped==0`, Debug Layer
//! 0 errors / 0 warnings.

mod gpu_v01010_common;
mod gpu_v0108_common;

use core::ffi::c_void;
use core::ptr;
use std::sync::Mutex;

use mh_d3d12_raw::types::{
    D3D12PipelineStateStreamDesc, D3D12ShaderBytecode, D3D12_ROOT_SIGNATURE_FLAG_ALLOW_INPUT_ASSEMBLER_INPUT_LAYOUT,
    D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_DEPTH_STENCIL, D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_MS,
    D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_PS, D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_RASTERIZER,
    D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_ROOT_SIGNATURE,
};
use mh_d3d12_raw::vtables::{ID3D12CommandList, ID3D12GraphicsCommandList};
use mh_d3d12_raw::ComPtr;
use mh_emu::StreamView;
use mh_warmer::d3d12::{build_default_gfx_state_bytes, AlignedStreamBuf};

use gpu_v01010_common as c;
use gpu_v0108_common as g;
use g::D3D12_RESOURCE_STATE_RENDER_TARGET;

static GPU_SERIAL: Mutex<()> = Mutex::new(());

/// Front-facing `FrontCounterClockwise = TRUE` so the MS triangle
/// `(-1,-1),(3,-1),(-1,3)` (counter-clockwise in NDC) is not back-face culled.
fn create_mesh_pso_front_ccw(
    dev2: &ComPtr<mh_d3d12_raw::vtables::ID3D12Device2>,
    rs: &ComPtr<mh_d3d12_raw::vtables::ID3D12RootSignature>,
    ms_dxil: &[u8],
    ps_dxil: &[u8],
) -> *mut c_void {
    let mut gfx_state = build_default_gfx_state_bytes();
    {
        let desc = D3D12PipelineStateStreamDesc {
            size_in_bytes: gfx_state.len(),
            p_pipeline_state_subobject_stream: gfx_state.as_mut_ptr() as *mut c_void,
        };
        // SAFETY: `desc` points to `gfx_state` which stays alive for the parse.
        let sv = unsafe { StreamView::parse(&desc) };
        assert!(sv.ok, "synthetic gfx state must parse");
        let base = gfx_state.as_ptr() as usize;
        let mut off_ras = None;
        let mut off_ds = None;
        for it in &sv.items {
            if it.typ == D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_RASTERIZER {
                off_ras = Some(it.ptr as usize - base);
            }
            if it.typ == D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_DEPTH_STENCIL {
                off_ds = Some(it.ptr as usize - base);
            }
        }
        drop(sv);
        // SubObj<D3D12RasterizerDesc>: type at +0, cull_mode at +8,
        // front_counter_clockwise at +12.
        let off = off_ras.expect("RASTERIZER subobject present");
        gfx_state[off + 12..off + 16].copy_from_slice(&1i32.to_le_bytes());
        // Depth disabled for this test.
        let off = off_ds.expect("DEPTH_STENCIL subobject present");
        gfx_state[off + 4..off + 8].copy_from_slice(&0i32.to_le_bytes());
    }
    let mut stream = AlignedStreamBuf::from_bytes_aligned(&gfx_state).expect("mesh stream");
    stream.append(
        D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_MS,
        D3D12ShaderBytecode {
            p_shader_bytecode: ms_dxil.as_ptr() as *const c_void,
            bytecode_length: ms_dxil.len(),
        },
    );
    stream.append(
        D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_PS,
        D3D12ShaderBytecode {
            p_shader_bytecode: ps_dxil.as_ptr() as *const c_void,
            bytecode_length: ps_dxil.len(),
        },
    );
    stream.append(
        D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_ROOT_SIGNATURE,
        rs.as_ptr() as *mut c_void,
    );
    let sdesc = stream.as_mut_stream_desc();
    // SAFETY: `stream` stays alive while `sv` is used.
    let sv = unsafe { StreamView::parse(&sdesc) };
    assert!(sv.ok, "runtime mesh stream failed to parse");
    let eops = g::device_ops();
    let mut out_pso: *mut c_void = ptr::null_mut();
    // SAFETY: `dev2`, stream view, riid, out, and ops satisfy engine contract.
    let hr = unsafe {
        mh_emu::handle_create_mesh_pipeline_state(
            dev2.as_ptr(),
            &sv,
            &mh_d3d12_raw::guids::IID_ID3D12_PIPELINE_STATE,
            &mut out_pso,
            &eops,
        )
    };
    assert_eq!(hr, 0, "mesh PSO creation failed hr=0x{:08x}", hr as u32);
    assert!(!out_pso.is_null());
    out_pso
}

const MS_WAVE_BLOCKED: &str = r#"
struct VSOut { float4 pos : SV_Position; float3 nrm : NORMAL; };
[numthreads(128, 1, 1)]
[outputtopology("triangle")]
void main(uint gtid : SV_GroupThreadID, uint gid : SV_GroupID,
          out vertices VSOut verts[8], out indices uint3 tris[1])
{
    uint base = WaveReadLaneFirst(gtid);
    SetMeshOutputCounts(8, 1);
    if (gtid == 5u) { VSOut v; v.pos = float4(-1, -1, 0, 1); v.nrm = float3(base / 255.0, 0, 0); verts[gtid] = v; }
    if (gtid == 6u) { VSOut v; v.pos = float4( 3, -1, 0, 1); v.nrm = float3(base / 255.0, 0, 0); verts[gtid] = v; }
    if (gtid == 7u) { VSOut v; v.pos = float4(-1,  3, 0, 1); v.nrm = float3(base / 255.0, 0, 0); verts[gtid] = v; }
    if (gtid == 0u) { tris[0] = uint3(5, 6, 7); }
}
"#;

const PS_COLOR_FROM_NRM: &str = r#"
struct PSIn { float4 pos : SV_Position; float3 nrm : NORMAL; };
float4 main(PSIn i) : SV_Target {
    return float4(i.nrm.r, i.nrm.g, 77.0 / 255.0, 1.0);
}
"#;

#[test]
fn gpu_v01015_wave_blocker_fallback_debug_layer() {
    let _serial = GPU_SERIAL.lock().unwrap_or_else(|p| p.into_inner());
    let Some(env) = g::setup_env("v01015_wave_blocker", "off", false) else {
        return;
    };
    std::env::set_var("MESH_HYBRID_PACKED_ATTR", "off");
    std::env::set_var("MESH_HYBRID_AUTO_FAST", "1");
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
    let ms_dxil = env
        .dxc
        .compile_hlsl(MS_WAVE_BLOCKED, "ms_6_5", "main")
        .expect("compile wave-blocked MS");
    let ps_dxil = env
        .dxc
        .compile_hlsl(PS_COLOR_FROM_NRM, "ps_6_5", "main")
        .expect("compile PS");

    let ll = mh_dxil::ir::disassemble_dxbc_to_ll(&ms_dxil).expect("disassemble MS");
    match mh_dxil::vs_mode_blocker(&ll) {
        Ok(Some(reason)) => assert!(
            reason.contains("wave") || reason.contains("barrier"),
            "unexpected blocker reason: {reason}"
        ),
        other => panic!("expected wave/barrier blocker, got {other:?}"),
    }

    let mesh_pso = create_mesh_pso_front_ccw(&env.dev2, &host_rs, &ms_dxil, &ps_dxil);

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

    let cops = g::cl_ops();
    let (alloc, cl, fence) = g::create_cmd_objects(&env.dev);
    let cl6 = cl.as_ptr();
    let gcl = cl6 as *mut ID3D12GraphicsCommandList;
    let addr = cl6 as usize;
    mh_emu::track::on_cmd_reset(addr, 0);
    g::setup_graphics_rs_and_pso(gcl, addr, &host_rs, mesh_pso);
    c::clear_rt_and_viewport(gcl, rtv);
    // SAFETY: CL live; root constant layout matches the PSO.
    unsafe { g::set_gfx_consts(gcl, addr, 0, &[0, 0, 0, 0], 0) };

    // SAFETY: CL6 + cops wrappers live.
    let (emulated, reason) = unsafe { mh_emu::handle_dispatch_mesh_reason(cl6, 1, 1, 1, &cops) };
    assert!(emulated, "wave-blocked MS must be emulated (reason={reason})");
    assert_eq!(reason, "none", "emulated reason must be none");
    assert_eq!(
        mh_emu::debug_scratch_clamped(),
        0,
        "no scratch_clamped expected"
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
    assert_eq!(hr, 0, "wave-blocked Close hr=0x{:08x}", hr as u32);
    let lists = [cl6 as *mut ID3D12CommandList];
    g::submit_lists(&env.queue, &lists);
    g::signal_and_wait(&env.queue, &fence, 1);
    assert_eq!(g::device_removed_reason(&env.dev), 0, "device removed");

    for y in 0..8u64 {
        for x in 0..8u64 {
            let off = y * u64::from(g::READBACK_ROW_PITCH) + x * 4;
            let px = g::readback_pixel_at(&rb, off);
            c::assert_pixel_rgb(
                px,
                [0, 0, 77],
                &format!("wave-blocked FALLBACK pixel ({x},{y})"),
            );
        }
    }
    g::assert_debug_clean(&env.debug, "v01015_wave_blocker");

    mh_emu::on_cl_reset(cl6 as *mut c_void);
    mh_emu::track::on_cmd_destroyed(addr);
    drop(alloc);
    drop(cl);
    drop(fence);
    drop(rb);
    drop(rt);
    mh_emu::set_barrier_fusion_override(None);
    mh_emu::set_topo_cache_enabled_override(None);
    mh_emu::debug_reset_scratch_stats();
    eprintln!(
        "gpu_v01015_wave_blocker_fallback ok pixels=[0,0,77] emulated=1 clamped=0 infoqueue_errors=0 warnings=0"
    );
    env.teardown();
}
