//! Real-GPU Debug Layer regression test for hotfix v0.10.9 (Bloque 1):
//! (a) PS `SV_Barycentrics` sanitization flow (unused input stripped via
//! `mh_dxil::sanitize_ps_barycentrics_ll`, reassembled and compiled into a
//! real GFX PSO with Debug Layer 0/0), and
//! (b) synthetic 63-DWORD root signature (17 params: MESH params 0..7 = 28 DW
//! with `b0` 20 DW; PIXEL params 8..16 = 35 DW with `b0` 20 DW) where the GFX
//! variant shrinks param0 to a root CBV, keeps every parameter, fits full mode
//! and renders distinct VS/PS data read from the uploaded root-CBV binding.

mod gpu_v0108_common;

use core::ffi::c_void;
use core::ptr;
use std::sync::Mutex;

use mh_d3d12_raw::guids::IID_ID3D12_PIPELINE_STATE;
use mh_d3d12_raw::types::{
    D3D12DescriptorRange1, D3D12PipelineStateStreamDesc, D3D12RootConstants, D3D12RootDescriptor1,
    D3D12RootParameter1, D3D12RootParameter1Union, D3D12ShaderBytecode,
    D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_DEPTH_STENCIL,
    D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_PRIMITIVE_TOPOLOGY,
    D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_ROOT_SIGNATURE, D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_PS,
    D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_VS, D3D12_PRIMITIVE_TOPOLOGY_TYPE_TRIANGLE,
    D3D12_RESOURCE_FLAG_NONE, D3D12_ROOT_DESCRIPTOR_FLAG_NONE, D3D12_ROOT_PARAMETER_TYPE_CBV,
    D3D12_ROOT_PARAMETER_TYPE_32BIT_CONSTANTS, D3D12_SHADER_VISIBILITY_MESH,
    D3D12_SHADER_VISIBILITY_PIXEL,
};
use mh_d3d12_raw::vtables::{ID3D12Device2, ID3D12PipelineState, ID3D12RootSignature};
use mh_d3d12_raw::ComPtr;
use mh_emu::StreamView;
use mh_warmer::d3d12::{build_default_gfx_state_bytes, AlignedStreamBuf};

use gpu_v0108_common as g;

static GPU_SERIAL: Mutex<()> = Mutex::new(());

const MS_ROOTS: &str = r#"
cbuffer Root : register(b0) {
    uint4 c0; uint4 c1; uint4 c2; uint4 c3; uint4 c4;
};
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
        // VS-side read from root constants b0 (MESH param0 -> shrunk CBV).
        v.nrm = float3((c0.x & 255u) / 255.0, 0.0, 0.0);
        verts[gtid] = v;
    }
    if (gtid < 126) {
        uint pair = gtid & 1u;
        tris[gtid] = (pair == 0u) ? uint3(0, 1, 2) : uint3(2, 1, 3);
    }
}
"#;

const PS_COLOR: &str = r#"
cbuffer Root : register(b0) {
    uint4 c0; uint4 c1; uint4 c2; uint4 c3; uint4 c4;
};
struct PSIn { float4 pos : SV_Position; float3 nrm : NORMAL; };
float4 main(PSIn i) : SV_Target {
    // PS-side read from root constants b0 (PIXEL param8).
    return float4(i.nrm.r, (c1.y & 255u) / 255.0, (c2.z & 255u) / 255.0, 1.0);
}
"#;

const PS_BARY_UNUSED: &str = r#"
struct PSIn {
    float4 pos : SV_Position;
    float3 nrm : NORMAL;
    float3 bary : SV_Barycentrics;
};
float4 main(PSIn i) : SV_Target { return float4(i.nrm, 1.0); }
"#;

fn const_param(reg: u32, num: u32, vis: u32) -> D3D12RootParameter1 {
    D3D12RootParameter1 {
        parameter_type: D3D12_ROOT_PARAMETER_TYPE_32BIT_CONSTANTS,
        data: D3D12RootParameter1Union {
            constants: D3D12RootConstants {
                shader_register: reg,
                register_space: 0,
                num_32bit_values: num,
            },
        },
        shader_visibility: vis,
    }
}

fn cbv_param(reg: u32, vis: u32) -> D3D12RootParameter1 {
    D3D12RootParameter1 {
        parameter_type: D3D12_ROOT_PARAMETER_TYPE_CBV,
        data: D3D12RootParameter1Union {
            descriptor: D3D12RootDescriptor1 {
                shader_register: reg,
                register_space: 0,
                flags: D3D12_ROOT_DESCRIPTOR_FLAG_NONE,
            },
        },
        shader_visibility: vis,
    }
}

fn table_param(reg: u32, vis: u32) -> D3D12RootParameter1 {
    const fn dt_range(reg: u32) -> D3D12DescriptorRange1 {
        D3D12DescriptorRange1 {
            range_type: 0,
            num_descriptors: 1,
            base_shader_register: reg,
            register_space: 0,
            flags: 0,
            offset_in_descriptors_from_table_start: 0,
        }
    }
    static DT_RANGES: [D3D12DescriptorRange1; 6] = [
        dt_range(0),
        dt_range(1),
        dt_range(2),
        dt_range(3),
        dt_range(4),
        dt_range(5),
    ];
    D3D12RootParameter1 {
        parameter_type: mh_d3d12_raw::types::D3D12_ROOT_PARAMETER_TYPE_DESCRIPTOR_TABLE,
        data: D3D12RootParameter1Union {
            descriptor_table: mh_d3d12_raw::types::D3D12RootDescriptorTable1 {
                num_descriptor_ranges: 1,
                p_descriptor_ranges: &DT_RANGES[(reg as usize) % DT_RANGES.len()]
                    as *const D3D12DescriptorRange1 as *const c_void,
            },
        },
        shader_visibility: vis,
    }
}

fn synthetic_63_dword_params() -> Vec<D3D12RootParameter1> {
    let mut params = Vec::new();
    // MESH params 0..7: cost 20 + 2 + 6 = 28.
    params.push(const_param(0, 20, D3D12_SHADER_VISIBILITY_MESH));
    params.push(cbv_param(1, D3D12_SHADER_VISIBILITY_MESH));
    for r in 0..6u32 {
        params.push(table_param(r, D3D12_SHADER_VISIBILITY_MESH));
    }
    // PIXEL params 8..16: cost 20 + 14 + 1 = 35.
    params.push(const_param(0, 20, D3D12_SHADER_VISIBILITY_PIXEL));
    for r in 1..8u32 {
        params.push(cbv_param(r, D3D12_SHADER_VISIBILITY_PIXEL));
    }
    params.push(table_param(0, D3D12_SHADER_VISIBILITY_PIXEL));
    assert_eq!(params.len(), 17);
    params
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

fn create_raw_gfx_pso(
    dev2: &ComPtr<ID3D12Device2>,
    rs: &ComPtr<ID3D12RootSignature>,
    ps: &[u8],
    vs: &[u8],
    debug: &mh_warmer::d3d12::DebugState,
) -> ComPtr<ID3D12PipelineState> {
    let mut gfx_state = build_default_gfx_state_bytes();
    disable_depth_in_gfx_state(&mut gfx_state);
    let mut stream = AlignedStreamBuf::from_bytes_aligned(&gfx_state).expect("gfx stream");
    stream.append_empty_input_layout();
    stream.append(
        D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_ROOT_SIGNATURE,
        rs.as_ptr() as *mut c_void,
    );
    stream.append(
        D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_PS,
        D3D12ShaderBytecode {
            p_shader_bytecode: ps.as_ptr() as *const c_void,
            bytecode_length: ps.len(),
        },
    );
    stream.append(
        D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_VS,
        D3D12ShaderBytecode {
            p_shader_bytecode: vs.as_ptr() as *const c_void,
            bytecode_length: vs.len(),
        },
    );
    stream.append(
        D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_PRIMITIVE_TOPOLOGY,
        D3D12_PRIMITIVE_TOPOLOGY_TYPE_TRIANGLE,
    );
    let desc = stream.as_mut_stream_desc();
    let mut out: *mut c_void = ptr::null_mut();
    // SAFETY: `dev2`, `desc`, and out satisfy CreatePipelineState's contract.
    let hr = unsafe {
        ((*(*dev2.as_ptr()).vtbl).create_pipeline_state)(
            dev2.as_ptr(),
            &desc,
            &IID_ID3D12_PIPELINE_STATE,
            &mut out,
        )
    };
    if hr != 0 {
        let msgs = debug.capture_debug_messages(Some("raw_san_pso"), true);
        panic!(
            "raw sanitized GFX PSO failed hr=0x{:08x} msgs={msgs:#?}",
            hr as u32
        );
    }
    // SAFETY: create_pipeline_state succeeded with an owning reference.
    unsafe { ComPtr::from_raw(out as *mut ID3D12PipelineState) }.unwrap()
}

#[test]
fn gpu_v0109_barycentrics_sanitize_and_cbv_shrunk_root_sig_debug_layer() {
    let _serial = GPU_SERIAL.lock().unwrap_or_else(|p| p.into_inner());
    let Some(env) = g::setup_env("v0109_bary_cbv", "off", false) else {
        return;
    };
    let cops = g::cl_ops();

    // ------------------------------------------------------------------
    // (a) Direct PS barycentrics sanitization path
    // ------------------------------------------------------------------
    let ps_bary = env
        .dxc
        .compile_hlsl(PS_BARY_UNUSED, "ps_6_5", "main")
        .expect("compile barycentric PS");
    assert!(
        mh_dxil::dxbc_requires_barycentrics(&ps_bary),
        "synthetic PS must declare SV_Barycentrics"
    );
    let ps_ll = mh_dxil::ir::disassemble_dxbc_to_ll(&ps_bary).expect("disassemble PS");
    let san_ll = match mh_dxil::sanitize_ps_barycentrics_ll(&ps_ll).expect("sanitize PS") {
        mh_dxil::PsBarycentricsSanitize::Sanitized(ll) => ll,
        other => panic!("expected Sanitized, got {other:?}"),
    };
    let ps_san = env.dxc.assemble_and_validate(&san_ll).expect("assemble sanitized PS");
    assert!(
        !mh_dxil::dxbc_requires_barycentrics(&ps_san),
        "sanitized PS must no longer require barycentrics"
    );

    let ms_dxil = env
        .dxc
        .compile_hlsl(MS_ROOTS, "ms_6_5", "main")
        .expect("compile MS");
    let vs_from_ms = mh_dxil::convert_ms_to_vs_from_dxbc(&ms_dxil, true)
        .expect("convert MS->VS")
        .ll;
    let vs_bin = env.dxc.assemble_and_validate(&vs_from_ms).expect("assemble fast VS");

    // ------------------------------------------------------------------
    // (b) 63-DWORD root signature: GFX variant keeps all 17 params,
    //     shrinks param0 to a root CBV and fits full mode.
    // ------------------------------------------------------------------
    let params = synthetic_63_dword_params();
    let candidates = [0x0d1eu32, 0x011eu32];
    let mut chosen_blob = None;
    let mut chosen_flags = 0u32;
    for flags in candidates {
        if let Ok(blob) = mh_warmer::d3d12::serialize_rs(&env.d3d, &params, flags) {
            chosen_blob = Some(blob);
            chosen_flags = flags;
            break;
        }
    }
    let blob = chosen_blob.expect("serialize synthetic 63 DW root signature");
    let rw = mh_emu::build_root_signature_variants(&blob, false)
        .expect("63-DWORD root signature must fit");
    assert_eq!(rw.gfx_param_map, (0..17).collect::<Vec<i32>>());
    assert_eq!(rw.gfx_cbv_shrink, vec![(0, 20)]);
    assert!(!rw.off_is_cbv, "full aux mode (57 DW)");
    assert_eq!(rw.gfx_flags & 0x01, 0x01, "ALLOW_IA added");
    assert_eq!(rw.gfx_flags & !0x0c01, 0, "all DENY bits cleared");
    if chosen_flags == 0x0d1e {
        assert_eq!(rw.gfx_flags, 0x0c01, "heap-direct bits preserved + ALLOW_IA");
    }
    let fake_ps = env
        .dxc
        .compile_hlsl(PS_COLOR, "ps_6_5", "main")
        .expect("compile PS");
    let canonical = mh_emu::canonicalize_root_signature(&blob).unwrap_or_else(|| blob.clone());
    let rw = mh_emu::build_root_signature_variants(&canonical, false)
        .expect("63-DWORD root signature must fit");
    let host_blob = mh_emu::build_host_root_signature_blob(&canonical)
        .expect("host-safe root signature blob");
    let host_rs = mh_warmer::d3d12::create_root_signature(&env.dev, &host_blob)
        .expect("CreateRootSignature host");
    let host_ptr = host_rs.as_ptr() as usize;
    let gfx_aux = mh_warmer::d3d12::create_root_signature(&env.dev, &rw.gfx_blob)
        .expect("CreateRootSignature gfx aux");
    let compute_aux = mh_warmer::d3d12::create_root_signature(&env.dev, &rw.compute_blob)
        .expect("CreateRootSignature compute aux");
    // SAFETY: `host_rs` is live; aux pointers transfer their owning refs once;
    // `canonical`/`rw` outlive the call.
    unsafe {
        mh_emu::register_root_signature_ext(
            host_ptr as *mut ID3D12RootSignature,
            0,
            &canonical,
            &rw,
            gfx_aux.into_raw(),
            compute_aux.into_raw(),
        );
    }

    // Sanitized PS PSO against the GFX aux root signature (Debug Layer 0/0).
    let gfx_aux_keep = {
        let info = mh_emu::root_sig::get_rs_info(host_ptr).expect("rs info");
        let info = info.lock().expect("rs info lock");
        let p = info.gfx_variant_rs.as_ref().expect("gfx aux").as_ptr();
        // SAFETY: `p` is a live COM root signature retained by the leaked
        // `RsEmuInfo`; this add-refs a second owning reference.
        unsafe {
            ((*(*p).vtbl).base.base.base.add_ref)(p as *mut _);
            ComPtr::from_raw(p)
        }
        .expect("gfx aux ComPtr")
    };
    let _raw_pso = create_raw_gfx_pso(&env.dev2, &gfx_aux_keep, &ps_san, &vs_bin, &env.debug);

    // Integration: mesh PSO with the 63-DWORD root signature renders colors
    // read from the root constants b0 (VS gets them via the uploaded CBV).
    let mesh_pso = g::create_mesh_pso(&env.dev2, &host_rs, &ms_dxil, &fake_ps);
    let _ = &_raw_pso;

    let rt = g::create_texture2d_rt(&env.dev);
    let rb = g::create_buffer(
        &env.dev,
        g::READBACK_BYTES,
        mh_d3d12_raw::types::D3D12_HEAP_TYPE_READBACK,
        D3D12_RESOURCE_FLAG_NONE,
        mh_d3d12_raw::types::D3D12_RESOURCE_STATE_COPY_DEST,
    );
    let (rtv_heap, rtv_cpu) = g::create_rtv_heap(&env.dev);
    g::create_rtv(&env.dev, &rt, rtv_cpu);
    let _ = &rtv_heap;
    let (_alloc, cl0, fence) = g::create_cmd_objects(&env.dev);
    let cl6 = cl0.as_ptr();
    let gcl = cl6 as *mut mh_d3d12_raw::vtables::ID3D12GraphicsCommandList;
    let cl_addr = cl6 as usize;
    g::setup_graphics_rs_and_pso(gcl, cl_addr, &host_rs, mesh_pso);
    // Host root param 0 (MESH / VS via shrunk CBV): c0.x = 200.
    let mut b0_vs = [0u32; 20];
    b0_vs[0] = 200;
    // Host root param 8 (PIXEL): c1.y = 100, c2.z = 50.
    let mut b0_ps = [0u32; 20];
    b0_ps[5] = 100;
    b0_ps[10] = 50;
    // SAFETY: CL live; root constants tracked for the gfx binding path.
    unsafe {
        g::set_gfx_consts(gcl, cl_addr, 0, &b0_vs, 0);
        g::set_gfx_consts(gcl, cl_addr, 8, &b0_ps, 0);
        g::cl_om_set_render_targets(gcl, rtv_cpu);
        g::cl_clear_rtv(gcl, rtv_cpu, [0.0, 0.0, 0.0, 0.0]);
        g::cl_set_viewport_scissor(gcl);
    }
    // SAFETY: CL6 live; cops are real wrappers.
    let drawn = unsafe { mh_emu::handle_dispatch_mesh(cl6, 1, 1, 1, &cops) };
    assert!(drawn, "DispatchMesh must be emulated with shrunk-CBV root sig");
    // SAFETY: CL live; flush and copy RT to readback.
    unsafe {
        mh_emu::flush_emu_state_if_active(gcl, &cops);
        g::record_rt_copy_to_readback(gcl, &rt, &rb);
        let hr = ((*(*gcl).vtbl).close)(gcl);
        assert_eq!(hr, 0, "CL Close hr=0x{:08x}", hr as u32);
    }
    let lists = [cl6 as *mut mh_d3d12_raw::vtables::ID3D12CommandList];
    g::submit_lists(&env.queue, &lists);
    g::signal_and_wait(&env.queue, &fence, 1);
    let pixel = g::readback_pixel(&rb);
    let got = [pixel & 0xFF, (pixel >> 8) & 0xFF, (pixel >> 16) & 0xFF];
    let exp = [200u32, 100, 50];
    for c in 0..3 {
        assert!(
            got[c].abs_diff(exp[c]) <= 1,
            "pixel channel {c}: got={} expected={} pixel=0x{pixel:08x}",
            got[c],
            exp[c]
        );
    }
    g::assert_debug_clean(&env.debug, "v0109_bary_cbv");
    eprintln!(
        "gpu_v0109_barycentrics_sanitize_and_cbv_shrunk_root_sig ok: flags=0x{:x} pixel=0x{pixel:08x} infoqueue_errors=0 warnings=0",
        rw.gfx_flags
    );
    env.teardown();
}
