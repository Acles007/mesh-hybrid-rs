//! Real-GPU Debug Layer regression test for hotfix v0.10.9 (same-CL AS+MS +
//! non-AS interleaving, reproducing the official `MeshletCull` sample shape):
//! one Command List alternates `DispatchMesh` with an AS+MS PSO (`has_as=true`)
//! and a non-AS FAST PSO (`has_as=false`). Same-CL scratch reuse is ordered by
//! the CL's own `K_SCRATCH_READ -> UAV -> K_SCRATCH_READ` transitions, so all
//! draws must emulate (no skip), with Debug Layer 0 errors / 0 warnings and
//! deterministic per-draw pixels.

mod gpu_v0108_common;

use core::ffi::c_void;
use core::ptr;
use std::sync::Mutex;

use mh_d3d12_raw::guids::IID_ID3D12_PIPELINE_STATE;
use mh_d3d12_raw::types::{
    D3D12PipelineStateStreamDesc, D3D12ResourceBarrier, D3D12ResourceBarrierUnion,
    D3D12ResourceTransitionBarrier, D3D12RootConstants, D3D12RootParameter1,
    D3D12RootParameter1Union, D3D12ShaderBytecode, D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_AS,
    D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_DEPTH_STENCIL,
    D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_MS, D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_PS,
    D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_ROOT_SIGNATURE, D3D12_RESOURCE_BARRIER_ALL_SUBRESOURCES,
    D3D12_RESOURCE_BARRIER_FLAG_NONE, D3D12_RESOURCE_BARRIER_TYPE_TRANSITION,
    D3D12_RESOURCE_FLAG_NONE, D3D12_RESOURCE_STATE_COPY_DEST, D3D12_RESOURCE_STATE_COPY_SOURCE,
    D3D12_ROOT_PARAMETER_TYPE_32BIT_CONSTANTS,
    D3D12_ROOT_SIGNATURE_FLAG_ALLOW_INPUT_ASSEMBLER_INPUT_LAYOUT, D3D12_SHADER_VISIBILITY_ALL,
};
use mh_d3d12_raw::vtables::{ID3D12CommandList, ID3D12Device2, ID3D12RootSignature};
use mh_d3d12_raw::ComPtr;
use mh_emu::StreamView;
use mh_warmer::d3d12::{build_default_gfx_state_bytes, AlignedStreamBuf};

use gpu_v0108_common as g;
use g::D3D12_RESOURCE_STATE_RENDER_TARGET;

static GPU_SERIAL: Mutex<()> = Mutex::new(());

const AS_SRC: &str = r#"
struct Payload { uint indices[32]; };
groupshared Payload s_Payload;
[numthreads(32, 1, 1)]
void main(uint gtid : SV_GroupThreadID, uint dtid : SV_DispatchThreadID)
{
    bool vis = (dtid & 1u) == 0u;
    if (vis) s_Payload.indices[WavePrefixCountBits(vis)] = dtid;
    uint count = WaveActiveCountBits(vis);
    DispatchMesh(count, 1, 1, s_Payload);
}
"#;

const MS_AS_SRC: &str = r#"
struct Payload { uint indices[32]; };
struct VSOut { float4 pos : SV_Position; float3 nrm : NORMAL; };
[numthreads(32, 1, 1)]
[outputtopology("triangle")]
void main(uint gtid : SV_GroupThreadID, uint gid : SV_GroupID, in payload Payload p,
          out vertices VSOut verts[3], out indices uint3 tris[1])
{
    SetMeshOutputCounts(3, 1);
    if (gtid < 3) {
        float2 q = (gtid == 0u) ? float2(-1.0, 1.0)
                 : ((gtid == 1u) ? float2(1.0, 1.0) : float2(-1.0, -1.0));
        VSOut v;
        v.pos = float4(q, 0.0, 1.0);
        // Fixed AS+MS color: (204, 51, 77) via PS blue constant 77.
        v.nrm = float3(204.0 / 255.0, 51.0 / 255.0, 0.0);
        verts[gtid] = v;
    }
    if (gtid == 0u) {
        tris[0] = uint3(0, 1, 2);
    }
    if (p.indices[gid % 32] == 0xFFFFFFFFu) {
        verts[0].nrm = float3(0.0, 0.0, 0.0);
    }
}
"#;

const MS_NON_AS_SRC: &str = r#"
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
        v.nrm = float3((p0.x & 255u) / 255.0, (p0.y & 255u) / 255.0, 0.0);
        verts[gtid] = v;
    }
    if (gtid < 126) {
        tris[gtid] = ((gtid & 1u) == 0u) ? uint3(0, 1, 2) : uint3(2, 1, 3);
    }
}
"#;

const MS_LINE_SRC: &str = r#"
struct VSOut { float4 pos : SV_Position; float3 nrm : NORMAL; };
[numthreads(32, 1, 1)]
[outputtopology("line")]
void main(uint gtid : SV_GroupThreadID, uint gid : SV_GroupID,
          out vertices VSOut verts[12], out indices uint2 lines[12])
{
    SetMeshOutputCounts(12, 12);
    if (gtid < 12) {
        VSOut v;
        float x = -1.0 + gtid * 0.18;
        v.pos = float4(x, -0.8 + gtid * 0.14, 0.0, 1.0);
        v.nrm = float3(0.9, 0.1, 0.0);
        verts[gtid] = v;
    }
    if (gtid < 12) {
        lines[gtid] = uint2(gtid, (gtid + 5) % 12);
    }
}
"#;

const PS_SRC: &str = r#"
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

fn disable_depth_in_gfx_state(bytes: &mut [u8]) {
    let desc = D3D12PipelineStateStreamDesc {
        size_in_bytes: bytes.len(),
        p_pipeline_state_subobject_stream: bytes.as_mut_ptr() as *mut c_void,
    };
    // SAFETY: `desc` points to `bytes` which stays alive for the parse.
    let sv = unsafe { StreamView::parse(&desc) };
    assert!(sv.ok, "synthetic gfx state must parse");
    let base = bytes.as_ptr() as usize;
    let mut off_opt = None;
    for it in &sv.items {
        if it.typ == D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_DEPTH_STENCIL {
            off_opt = Some(it.ptr as usize - base);
            break;
        }
    }
    drop(sv);
    let off = off_opt.expect("DEPTH_STENCIL subobject present");
    bytes[off + 4..off + 8].copy_from_slice(&0i32.to_le_bytes());
}

fn create_mesh_pso_with_as(
    dev2: &ComPtr<ID3D12Device2>,
    rs: &ComPtr<ID3D12RootSignature>,
    as_dxil: Option<&[u8]>,
    ms_dxil: &[u8],
    ps_dxil: &[u8],
) -> *mut c_void {
    let mut gfx_state = build_default_gfx_state_bytes();
    disable_depth_in_gfx_state(&mut gfx_state);
    let mut stream = AlignedStreamBuf::from_bytes_aligned(&gfx_state).expect("mesh stream");
    if let Some(as_bc) = as_dxil {
        stream.append(
            D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_AS,
            D3D12ShaderBytecode {
                p_shader_bytecode: as_bc.as_ptr() as *const c_void,
                bytecode_length: as_bc.len(),
            },
        );
    }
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
    // SAFETY: dev2, stream view, riid, out, and ops satisfy engine contract.
    let hr = unsafe {
        mh_emu::handle_create_mesh_pipeline_state(
            dev2.as_ptr(),
            &sv,
            &IID_ID3D12_PIPELINE_STATE,
            &mut out_pso,
            &eops,
        )
    };
    assert_eq!(hr, 0, "mesh PSO creation failed hr=0x{:08x}", hr as u32);
    assert!(!out_pso.is_null());
    out_pso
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
fn gpu_v0109_as_and_non_as_same_cl_interleaved_debug_layer() {
    let _serial = GPU_SERIAL.lock().unwrap_or_else(|p| p.into_inner());
    let Some(env) = g::setup_env("v0109_as_nonas_cl", "off", true) else {
        return;
    };
    mh_emu::set_topo_cache_enabled_override(Some(false));
    mh_emu::set_barrier_fusion_override(Some(true));
    let cops = g::cl_ops();

    let params = root_sig_params();
    let blob = g::build_rs_blob(
        &env.d3d,
        &params,
        D3D12_ROOT_SIGNATURE_FLAG_ALLOW_INPUT_ASSEMBLER_INPUT_LAYOUT,
    );
    let host_rs = g::register_host_rs(&env.dev, &blob);
    let ps_dxil = env
        .dxc
        .compile_hlsl(PS_SRC, "ps_6_5", "main")
        .expect("compile PS");
    let as_dxil = env
        .dxc
        .compile_hlsl(AS_SRC, "as_6_5", "main")
        .expect("compile AS");
    let ms_as_dxil = env
        .dxc
        .compile_hlsl(MS_AS_SRC, "ms_6_5", "main")
        .expect("compile MS_AS");
    let ms_fast_dxil = env
        .dxc
        .compile_hlsl(MS_NON_AS_SRC, "ms_6_5", "main")
        .expect("compile MS_NON_AS");
    let ms_line_dxil = env
        .dxc
        .compile_hlsl(MS_LINE_SRC, "ms_6_5", "main")
        .expect("compile MS_LINE");

    let pso_as = create_mesh_pso_with_as(
        &env.dev2,
        &host_rs,
        Some(&as_dxil),
        &ms_as_dxil,
        &ps_dxil,
    );
    let pso_fast =
        create_mesh_pso_with_as(&env.dev2, &host_rs, None, &ms_fast_dxil, &ps_dxil);
    let pso_line =
        create_mesh_pso_with_as(&env.dev2, &host_rs, None, &ms_line_dxil, &ps_dxil);

    const NUM_DRAWS: usize = 40;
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

    let (alloc, cl0, fence) = g::create_cmd_objects(&env.dev);
    let cl6 = cl0.as_ptr();
    let gcl = cl6 as *mut mh_d3d12_raw::vtables::ID3D12GraphicsCommandList;
    let cl_addr = cl6 as usize;
    mh_emu::track::on_cmd_reset(cl_addr, 0);
    // SAFETY: CL live; bind host RS and common render state.
    unsafe {
        mh_emu::track::on_cmd_set_root_signature(cl_addr, true, host_rs.as_ptr() as usize);
        ((*(*gcl).vtbl).set_graphics_root_signature)(
            gcl,
            host_rs.as_ptr() as *mut c_void,
        );
        g::cl_om_set_render_targets(gcl, rtv_cpu);
        g::cl_set_viewport_scissor(gcl);
    }

    // AS+MS, non-AS FAST and non-AS LINE/FALLBACK draws interleaved on the
    // SAME CL (sample MeshletCull shape).
    let mut expectations: Vec<Option<(u32, u32)>> = Vec::new(); // Some((exp00, exp77))
    for i in 0..NUM_DRAWS {
        let (kind, pso) = match i % 6 {
            0 | 1 | 4 => (0u8 /* AS+MS */, pso_as),
            2 | 5 => (1u8 /* FAST non-AS */, pso_fast),
            _ => (2u8 /* LINE/FALLBACK non-AS */, pso_line),
        };
        let is_as = kind == 0;
        let is_line = kind == 2;
        // SAFETY: CL live; root constants + PSO select per draw.
        unsafe {
            mh_emu::track::on_cmd_set_pso(cl_addr, pso as usize);
            ((*(*gcl).vtbl).set_pipeline_state)(gcl, pso);
            g::cl_clear_rtv(gcl, rtv_cpu, [0.0, 0.0, 0.0, 0.0]);
        }
        let expectation = if is_as {
            // Fixed AS+MS color (204, 51, 77); triangle covers pixel(0,0)
            // only (top-left half), pixel(7,7) stays clear black.
            Some((
                204u32 | (51 << 8) | (77 << 16) | (0xff << 24),
                0u32,
            ))
        } else if is_line {
            // LINE/FALLBACK: only emulation/Debug Layer correctness asserted
            // (line rasterization coverage is not a deterministic pixel grid).
            None
        } else {
            let r = ((i * 13 + 50) % 255 + 1) as u32;
            let gr = ((i * 23 + 90) % 255 + 1) as u32;
            // SAFETY: CL live; root constants tracked for non-AS FAST color.
            unsafe {
                g::set_gfx_consts(gcl, cl_addr, 0, &[r, gr, 0, 0], 0);
            }
            let c = r | (gr << 8) | (77 << 16) | (0xff << 24);
            Some((c, c))
        };
        expectations.push(expectation);
        // SAFETY: CL6 live; real vtable wrappers.
        let drawn = unsafe { mh_emu::handle_dispatch_mesh(cl6, 1, 1, 1, &cops) };
        assert!(
            drawn,
            "draw {i} (kind={kind}): DispatchMesh must be emulated (same-CL AS + non-AS)"
        );
        // SAFETY: CL live; flush pending fusion and capture readback for this draw.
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
    // SAFETY: CL live; close and submit.
    unsafe {
        let hr = ((*(*gcl).vtbl).close)(gcl);
        assert_eq!(hr, 0, "CL Close hr=0x{:08x}", hr as u32);
    }
    let lists = [cl6 as *mut ID3D12CommandList];
    g::submit_lists(&env.queue, &lists);
    g::signal_and_wait(&env.queue, &fence, 1);
    g::assert_debug_clean(&env.debug, "as_and_non_as_same_cl");

    for (i, exp) in expectations.iter().enumerate() {
        let Some((exp00, exp77)) = *exp else {
            continue;
        };
        let off = (i as u64) * g::READBACK_BYTES;
        let px00 = g::readback_pixel_at(&rb, off);
        let px77 = g::readback_pixel_at(
            &rb,
            off + 7 * u64::from(g::READBACK_ROW_PITCH) + 7 * 4,
        );
        for (label, px, exp) in [("pixel(0,0)", px00, exp00), ("pixel(7,7)", px77, exp77)] {
            let e = [exp & 0xFF, (exp >> 8) & 0xFF, (exp >> 16) & 0xFF];
            let got = [px & 0xFF, (px >> 8) & 0xFF, (px >> 16) & 0xFF];
            for c in 0..3 {
                assert!(
                    got[c].abs_diff(e[c]) <= 1,
                    "draw {i} {label} channel {c}: got={} expected={} px=0x{px:08x}",
                    got[c],
                    e[c]
                );
            }
        }
    }
    // Keep allocator alive until after CL reset cleanup.
    drop(alloc);
    mh_emu::on_cl_reset(cl6 as *mut c_void);
    mh_emu::track::on_cmd_destroyed(cl_addr);
    mh_emu::set_barrier_fusion_override(None);
    eprintln!(
        "gpu_v0109_as_and_non_as_same_cl_interleaved ok: draws={NUM_DRAWS} emulated={NUM_DRAWS} skipped=0 infoqueue_errors=0 warnings=0"
    );
    env.teardown();
}
