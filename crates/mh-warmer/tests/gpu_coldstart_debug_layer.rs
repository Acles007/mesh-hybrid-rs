//! Real-GPU regression test for hotfix v0.10.5 (Bloques 1 y 2):
//! - warms synthetic MS+PS bundle into real `pipeline_lib.bin` (MHPL v1),
//!   `meta_index.bin` (MHMI v1) and `pso_cache.bin` v2;
//! - creates a fresh device with the D3D12 Debug Layer + InfoQueue active;
//! - loads all three caches through `mh_emu` (`MESH_HYBRID_*` env) and checks
//!   the retained `pipeline_lib` blob is alive/stable and `pipe_lib_entries > 0`;
//! - performs a Zero-Parse ColdStart PSO creation and a real `DispatchMesh`
//!   command recording (TopologyCache miss path) on a real command list/queue;
//! - requires `d3d12_infoqueue_errors == 0` and `d3d12_infoqueue_warnings == 0`.

use core::ffi::c_void;
use core::ptr;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use mh_abi::hash::{compute_layout_hash, sha256_u64, LayoutKey, LAYOUT_POLICY_NEEDS_LOWER16};
use mh_abi::meta_index::default_meta_index_path;
use mh_abi::registry::{
    MregClassification, MregEntry, MregIdentity, RegistryEntrySpec, RegistryTable,
    CONVERT_ABI_CURRENT,
};
use mh_abi::crc32_ieee;
use mh_d3d12_raw::guids::{
    IID_ID3D12_COMMAND_ALLOCATOR, IID_ID3D12_COMMAND_QUEUE, IID_ID3D12_DEVICE2,
    IID_ID3D12_FENCE, IID_ID3D12_GRAPHICS_COMMAND_LIST6, IID_ID3D12_PIPELINE_STATE,
    IID_ID3D12_RESOURCE,
};
use mh_d3d12_raw::types::{
    D3D12CommandListType, D3D12CommandQueueDesc, D3D12CommandSignatureDesc,
    D3D12ComputePipelineStateDesc, D3D12HeapProperties, D3D12HeapType, D3D12IndexBufferView,
    D3D12PipelineStateStreamDesc, D3D12PrimitiveTopology, D3D12ResourceBarrier, D3D12ResourceDesc,
    D3D12ResourceFlags, D3D12ResourceStates, D3D12RootConstants, D3D12RootParameter1,
    D3D12RootParameter1Union, D3D12ShaderBytecode, DxgiSampleDesc, D3D12_COMMAND_LIST_TYPE_DIRECT,
    D3D12_FENCE_FLAG_NONE, D3D12_HEAP_FLAG_NONE,
    D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_MS, D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_PS,
    D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_ROOT_SIGNATURE, D3D12_RESOURCE_DIMENSION_BUFFER,
    D3D12_ROOT_PARAMETER_TYPE_32BIT_CONSTANTS, D3D12_ROOT_SIGNATURE_FLAG_NONE,
    D3D12_SHADER_VISIBILITY_ALL, D3D12_TEXTURE_LAYOUT_ROW_MAJOR, DXGI_FORMAT_UNKNOWN,
};
use mh_d3d12_raw::vtables::{
    ID3D12CommandAllocator, ID3D12CommandQueue, ID3D12Device, ID3D12Device2, ID3D12Fence,
    ID3D12GraphicsCommandList, ID3D12GraphicsCommandList6, ID3D12Resource, ID3D12RootSignature,
};
use mh_d3d12_raw::{ComPtr, DxcSession, RealD3D12, GUID, HRESULT};
use mh_dxil::dxbc::shader_needs_native16;
use mh_dxil::meta::{
    extract_ms_meta_from_dxbc, VARIANT_FLAG_AVAILABLE, VARIANT_FLAG_COMPACTED,
    VARIANT_FLAG_INDEX_R16,
};
use mh_emu::cache::get_pso_cache_state;
use mh_emu::{EmuClOps, EmuDeviceOps, StreamView};
use mh_warmer::bundle::{bundle_dir, load_bundle};
use mh_warmer::d3d12::{
    build_default_gfx_state_bytes, create_hidden_device, create_root_signature, serialize_rs,
    AlignedStreamBuf, DebugState,
};
use mh_warmer::logic::WarmerOptions;

const SYNTH_MS: &str = r#"
struct VSOut { float4 pos : SV_Position; float3 nrm : NORMAL; };
[numthreads(128, 1, 1)]
[outputtopology("triangle")]
void main(uint gtid : SV_GroupThreadID, uint gid : SV_GroupID,
          out vertices VSOut verts[64], out indices uint3 tris[126])
{
    SetMeshOutputCounts(64, 126);
    if (gtid < 64) {
        VSOut v;
        v.pos = float4(gtid * 0.01, gid * 0.01, 0.5, 1.0);
        v.nrm = float3(0, 0, 1);
        verts[gtid] = v;
    }
    if (gtid < 126) {
        tris[gtid] = uint3(gtid % 64, (gtid + 1) % 64, (gtid + 2) % 64);
    }
}
"#;

const SYNTH_PS: &str = r#"
struct PSIn { float4 pos : SV_Position; float3 nrm : NORMAL; };
float4 main(PSIn i) : SV_Target { return float4(i.nrm * 0.5 + 0.5, 1.0); }
"#;

fn temp_dir(tag: &str) -> PathBuf {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let p = std::env::temp_dir().join(format!(
        "mh_warmer_coldstart_dbg_{tag}_{}_{}",
        std::process::id(),
        nanos
    ));
    let _ = fs::remove_dir_all(&p);
    fs::create_dir_all(&p).expect("create temp dir");
    p
}

// ---------------------------------------------------------------------------
// Real D3D12 vtables wrapped as EmuDeviceOps / EmuClOps (no hooks)
// ---------------------------------------------------------------------------

unsafe extern "system" fn wrap_create_compute_pso(
    dev: *mut ID3D12Device,
    desc: *const D3D12ComputePipelineStateDesc,
    riid: *const GUID,
    out: *mut *mut c_void,
) -> HRESULT {
    // SAFETY: `dev` is a live device supplied by the engine.
    unsafe {
        ((*(*dev).vtbl).create_compute_pipeline_state)(
            dev,
            desc as *const c_void,
            riid,
            out,
        )
    }
}

unsafe extern "system" fn wrap_create_gfx_pso(
    dev2: *mut ID3D12Device2,
    desc: *const D3D12PipelineStateStreamDesc,
    riid: *const GUID,
    out: *mut *mut c_void,
) -> HRESULT {
    // SAFETY: `dev2` is a live device supplied by the engine.
    unsafe { ((*(*dev2).vtbl).create_pipeline_state)(dev2, desc, riid, out) }
}

unsafe extern "system" fn wrap_create_buffer(
    dev: *mut ID3D12Device,
    heap_type: D3D12HeapType,
    size: u64,
    flags: D3D12ResourceFlags,
    initial_state: D3D12ResourceStates,
    out: *mut *mut ID3D12Resource,
) -> HRESULT {
    let hp = D3D12HeapProperties {
        typ: heap_type,
        ..Default::default()
    };
    let rd = D3D12ResourceDesc {
        dimension: D3D12_RESOURCE_DIMENSION_BUFFER,
        width: size,
        height: 1,
        depth_or_array_size: 1,
        mip_levels: 1,
        format: DXGI_FORMAT_UNKNOWN,
        sample_desc: DxgiSampleDesc {
            count: 1,
            quality: 0,
        },
        layout: D3D12_TEXTURE_LAYOUT_ROW_MAJOR,
        flags,
        ..Default::default()
    };
    // SAFETY: `dev` is live; `hp`/`rd` are valid stack structs.
    unsafe {
        ((*(*dev).vtbl).create_committed_resource)(
            dev,
            &hp,
            D3D12_HEAP_FLAG_NONE,
            &rd,
            initial_state,
            ptr::null(),
            &IID_ID3D12_RESOURCE,
            out as *mut *mut c_void,
        )
    }
}

unsafe extern "system" fn wrap_create_root_signature(
    dev: *mut ID3D12Device,
    node_mask: u32,
    blob: *const c_void,
    len: usize,
    riid: *const GUID,
    out: *mut *mut c_void,
) -> HRESULT {
    // SAFETY: `dev` is live and `blob` is readable for `len` bytes.
    unsafe {
        ((*(*dev).vtbl).create_root_signature)(dev, node_mask, blob, len, riid, out)
    }
}

unsafe extern "system" fn wrap_create_command_signature(
    dev: *mut ID3D12Device,
    desc: *const D3D12CommandSignatureDesc,
    root_sig: *mut ID3D12RootSignature,
    riid: *const GUID,
    out: *mut *mut c_void,
) -> HRESULT {
    // SAFETY: `dev` is live and `desc` is valid per engine caller contract.
    unsafe {
        ((*(*dev).vtbl).create_command_signature)(
            dev,
            desc,
            root_sig as *mut c_void,
            riid,
            out,
        )
    }
}

unsafe extern "system" fn wrap_resource_barrier(
    cl: *mut ID3D12GraphicsCommandList,
    num: u32,
    barriers: *const D3D12ResourceBarrier,
) {
    // SAFETY: `cl` is a live command list; barriers are valid for `num` entries.
    unsafe {
        ((*(*cl).vtbl).resource_barrier)(cl, num, barriers as *const c_void);
    }
}

unsafe extern "system" fn wrap_set_pipeline_state(
    cl: *mut ID3D12GraphicsCommandList,
    pso: *mut c_void,
) {
    // SAFETY: `cl` is live.
    unsafe { ((*(*cl).vtbl).set_pipeline_state)(cl, pso) }
}

unsafe extern "system" fn wrap_set_compute_rs(
    cl: *mut ID3D12GraphicsCommandList,
    rs: *mut c_void,
) {
    // SAFETY: `cl` is live.
    unsafe { ((*(*cl).vtbl).set_compute_root_signature)(cl, rs) }
}

unsafe extern "system" fn wrap_set_graphics_rs(
    cl: *mut ID3D12GraphicsCommandList,
    rs: *mut c_void,
) {
    // SAFETY: `cl` is live.
    unsafe { ((*(*cl).vtbl).set_graphics_root_signature)(cl, rs) }
}

unsafe extern "system" fn wrap_set_compute_consts(
    cl: *mut ID3D12GraphicsCommandList,
    root_index: u32,
    num_values: u32,
    data: *const c_void,
    dest_offset: u32,
) {
    // SAFETY: `cl` is live and `data` is valid for `num_values` u32 values.
    unsafe {
        ((*(*cl).vtbl).set_compute_root_32bit_constants)(
            cl,
            root_index,
            num_values,
            data,
            dest_offset,
        )
    }
}

unsafe extern "system" fn wrap_set_graphics_consts(
    cl: *mut ID3D12GraphicsCommandList,
    root_index: u32,
    num_values: u32,
    data: *const c_void,
    dest_offset: u32,
) {
    // SAFETY: `cl` is live and `data` is valid for `num_values` u32 values.
    unsafe {
        ((*(*cl).vtbl).set_graphics_root_32bit_constants)(
            cl,
            root_index,
            num_values,
            data,
            dest_offset,
        )
    }
}

unsafe extern "system" fn wrap_set_compute_cbv(
    cl: *mut ID3D12GraphicsCommandList,
    root_index: u32,
    va: u64,
) {
    // SAFETY: `cl` is live.
    unsafe { ((*(*cl).vtbl).set_compute_root_constant_buffer_view)(cl, root_index, va) }
}

unsafe extern "system" fn wrap_set_graphics_cbv(
    cl: *mut ID3D12GraphicsCommandList,
    root_index: u32,
    va: u64,
) {
    // SAFETY: `cl` is live.
    unsafe { ((*(*cl).vtbl).set_graphics_root_constant_buffer_view)(cl, root_index, va) }
}

unsafe extern "system" fn wrap_set_compute_srv(
    cl: *mut ID3D12GraphicsCommandList,
    root_index: u32,
    va: u64,
) {
    // SAFETY: `cl` is live.
    unsafe { ((*(*cl).vtbl).set_compute_root_shader_resource_view)(cl, root_index, va) }
}

unsafe extern "system" fn wrap_set_graphics_srv(
    cl: *mut ID3D12GraphicsCommandList,
    root_index: u32,
    va: u64,
) {
    // SAFETY: `cl` is live.
    unsafe { ((*(*cl).vtbl).set_graphics_root_shader_resource_view)(cl, root_index, va) }
}

unsafe extern "system" fn wrap_set_compute_uav(
    cl: *mut ID3D12GraphicsCommandList,
    root_index: u32,
    va: u64,
) {
    // SAFETY: `cl` is live.
    unsafe { ((*(*cl).vtbl).set_compute_root_unordered_access_view)(cl, root_index, va) }
}

unsafe extern "system" fn wrap_set_graphics_uav(
    cl: *mut ID3D12GraphicsCommandList,
    root_index: u32,
    va: u64,
) {
    // SAFETY: `cl` is live.
    unsafe { ((*(*cl).vtbl).set_graphics_root_unordered_access_view)(cl, root_index, va) }
}

unsafe extern "system" fn wrap_ia_set_index_buffer(
    cl: *mut ID3D12GraphicsCommandList,
    view: *const D3D12IndexBufferView,
) {
    // SAFETY: `cl` is live and `view` is valid per engine caller contract.
    unsafe { ((*(*cl).vtbl).ia_set_index_buffer)(cl, view) }
}

unsafe extern "system" fn wrap_ia_set_primitive_topology(
    cl: *mut ID3D12GraphicsCommandList,
    topo: D3D12PrimitiveTopology,
) {
    // SAFETY: `cl` is live.
    unsafe { ((*(*cl).vtbl).ia_set_primitive_topology)(cl, topo) }
}

unsafe extern "system" fn wrap_dispatch(
    cl: *mut ID3D12GraphicsCommandList,
    x: u32,
    y: u32,
    z: u32,
) {
    // SAFETY: `cl` is live.
    unsafe { ((*(*cl).vtbl).dispatch)(cl, x, y, z) }
}

unsafe extern "system" fn wrap_draw_indexed_instanced(
    cl: *mut ID3D12GraphicsCommandList,
    index_count: u32,
    instance_count: u32,
    start_index: u32,
    base_vertex: i32,
    start_instance: u32,
) {
    // SAFETY: `cl` is live.
    unsafe {
        ((*(*cl).vtbl).draw_indexed_instanced)(
            cl,
            index_count,
            instance_count,
            start_index,
            base_vertex,
            start_instance,
        )
    }
}

unsafe extern "system" fn wrap_draw_instanced(
    cl: *mut ID3D12GraphicsCommandList,
    vertex_count: u32,
    instance_count: u32,
    start_vertex: u32,
    start_instance: u32,
) {
    // SAFETY: `cl` is live.
    unsafe {
        ((*(*cl).vtbl).draw_instanced)(
            cl,
            vertex_count,
            instance_count,
            start_vertex,
            start_instance,
        )
    }
}

unsafe extern "system" fn wrap_execute_indirect(
    cl: *mut ID3D12GraphicsCommandList,
    sig: *mut c_void,
    max_count: u32,
    args: *mut c_void,
    args_offset: u64,
    count_buf: *mut c_void,
    count_offset: u64,
) {
    // SAFETY: `cl` is live and arguments follow the engine caller contract.
    unsafe {
        ((*(*cl).vtbl).execute_indirect)(
            cl,
            sig,
            max_count,
            args,
            args_offset,
            count_buf,
            count_offset,
        )
    }
}

unsafe extern "system" fn wrap_copy_buffer_region(
    cl: *mut ID3D12GraphicsCommandList,
    dst: *mut c_void,
    dst_offset: u64,
    src: *mut c_void,
    src_offset: u64,
    num_bytes: u64,
) {
    // SAFETY: `cl` is live and resources are valid per engine caller contract.
    unsafe {
        ((*(*cl).vtbl).copy_buffer_region)(cl, dst, dst_offset, src, src_offset, num_bytes)
    }
}

fn device_ops() -> EmuDeviceOps {
    EmuDeviceOps {
        create_compute_pso: Some(wrap_create_compute_pso),
        create_gfx_pso: Some(wrap_create_gfx_pso),
        create_buffer: Some(wrap_create_buffer),
        create_root_signature: Some(wrap_create_root_signature),
        create_command_signature: Some(wrap_create_command_signature),
    }
}

fn cl_ops() -> EmuClOps {
    EmuClOps {
        resource_barrier: Some(wrap_resource_barrier),
        set_pipeline_state: Some(wrap_set_pipeline_state),
        set_compute_rs: Some(wrap_set_compute_rs),
        set_graphics_rs: Some(wrap_set_graphics_rs),
        set_compute_table: None,
        set_graphics_table: None,
        set_compute_consts: Some(wrap_set_compute_consts),
        set_graphics_consts: Some(wrap_set_graphics_consts),
        set_compute_cbv: Some(wrap_set_compute_cbv),
        set_graphics_cbv: Some(wrap_set_graphics_cbv),
        set_compute_srv: Some(wrap_set_compute_srv),
        set_graphics_srv: Some(wrap_set_graphics_srv),
        set_compute_uav: Some(wrap_set_compute_uav),
        set_graphics_uav: Some(wrap_set_graphics_uav),
        ia_set_index_buffer: Some(wrap_ia_set_index_buffer),
        ia_set_primitive_topology: Some(wrap_ia_set_primitive_topology),
        dispatch: Some(wrap_dispatch),
        draw_indexed_instanced: Some(wrap_draw_indexed_instanced),
        draw_instanced: Some(wrap_draw_instanced),
        execute_indirect: Some(wrap_execute_indirect),
        copy_buffer_region: Some(wrap_copy_buffer_region),
        end_query: None,
        resolve_query_data: None,
        create_buffer: Some(wrap_create_buffer),
        create_command_signature: Some(wrap_create_command_signature),
        create_compute_pso: Some(wrap_create_compute_pso),
        create_gfx_pso: Some(wrap_create_gfx_pso),
        create_root_signature: Some(wrap_create_root_signature),
    }
}

#[test]
fn gpu_coldstart_debug_layer_caches_and_zero_parse_dispatch_mesh() {
    let Ok(dxc) = DxcSession::discover() else {
        eprintln!("skipping gpu_coldstart_debug_layer: dxcompiler.dll unavailable");
        return;
    };
    let Ok(d3d) = RealD3D12::load(ptr::null_mut()) else {
        eprintln!("skipping gpu_coldstart_debug_layer: System32\\d3d12.dll unavailable");
        return;
    };
    let bin = Path::new(env!("CARGO_BIN_EXE_mesh_warmer"));
    let root = temp_dir("e2e");
    let log_dir = root.join("logs");
    let shaders_dir = log_dir.join("shaders");
    let rs_dir = log_dir.join("rs");
    let cache_root = root.join("cache").join("translated");
    let pso_cache_path = root.join("cache").join("pso_cache.bin");
    let pipe_lib_path = root.join("cache").join("pipeline_lib.bin");
    let reg_path = log_dir.join("mesh_registry.bin");
    fs::create_dir_all(&shaders_dir).unwrap();
    fs::create_dir_all(&rs_dir).unwrap();
    fs::create_dir_all(&cache_root).unwrap();

    // Root signature API for canonicalization / rewrite variants.
    mh_emu::set_root_sig_api(
        d3d.serialize_versioned_root_signature,
        d3d.create_versioned_rs_deserializer,
    );

    // Game root signature with a space0/reg1 constant parameter (index evidence
    // for FAST selection) — aux variants are built by `build_root_signature_variants`.
    let game_rs_param = [D3D12RootParameter1 {
        parameter_type: D3D12_ROOT_PARAMETER_TYPE_32BIT_CONSTANTS,
        data: D3D12RootParameter1Union {
            constants: D3D12RootConstants {
                shader_register: 1,
                register_space: 0,
                num_32bit_values: 4,
            },
        },
        shader_visibility: D3D12_SHADER_VISIBILITY_ALL,
    }];
    let raw_rs_blob =
        serialize_rs(&d3d, &game_rs_param, D3D12_ROOT_SIGNATURE_FLAG_NONE).expect("serialize RS");
    let game_rs_blob = mh_emu::canonicalize_root_signature(&raw_rs_blob).unwrap_or(raw_rs_blob);
    let rs_hash = sha256_u64(&game_rs_blob);
    let rw = mh_emu::build_root_signature_variants(&game_rs_blob, false).expect("build RS variants");
    assert!(rw.rewrite_gfx && !rw.gfx_blob.is_empty() && !rw.compute_blob.is_empty());

    // Compile synthetic shaders.
    let ms_dxil = dxc.compile_hlsl(SYNTH_MS, "ms_6_5", "main").expect("compile MS");
    let ps_dxil = dxc.compile_hlsl(SYNTH_PS, "ps_6_5", "main").expect("compile PS");
    let ms_hash = sha256_u64(&ms_dxil);
    let ps_hash = sha256_u64(&ps_dxil);
    let ms_meta = extract_ms_meta_from_dxbc(&ms_dxil).expect("extract MS meta");
    let needs_lower16 = if ms_meta.parsed {
        ms_meta.needs_lower16
    } else {
        shader_needs_native16(&ms_dxil)
    };
    let layout_key = LayoutKey {
        layout_version: 1,
        convert_abi: CONVERT_ABI_CURRENT,
        dxil_ms_hash: ms_hash,
        dxil_ps_hash: ps_hash,
        dxil_as_hash: 0,
        root_sig_hash: rs_hash,
        numthreads_x: ms_meta.numthreads_x,
        numthreads_y: ms_meta.numthreads_y,
        numthreads_z: ms_meta.numthreads_z,
        shader_max_verts: ms_meta.shader_max_verts,
        shader_max_prims: ms_meta.shader_max_prims,
        output_topology: if ms_meta.parsed { ms_meta.output_topology } else { 3 },
        policy: if needs_lower16 {
            LAYOUT_POLICY_NEEDS_LOWER16
        } else {
            0
        },
    };
    let layout_hash = compute_layout_hash(&layout_key).expect("layout_hash");

    // Shader / RS sidecars + capture + registry.
    fs::write(
        shaders_dir.join(format!("{ms_hash:016x}.ms.dxil")),
        &ms_dxil,
    )
    .unwrap();
    fs::write(
        shaders_dir.join(format!("{ps_hash:016x}.ps.dxil")),
        &ps_dxil,
    )
    .unwrap();
    fs::write(
        rs_dir.join(format!("{rs_hash:016x}.orig.bin")),
        &game_rs_blob,
    )
    .unwrap();
    fs::write(
        rs_dir.join(format!("{rs_hash:016x}.gfx.bin")),
        &rw.gfx_blob,
    )
    .unwrap();
    fs::write(
        rs_dir.join(format!("{rs_hash:016x}.compute.bin")),
        &rw.compute_blob,
    )
    .unwrap();
    let capture_line = format!(
        "{{\"type\":\"pso\",\"layout_hash\":\"{layout_hash:016x}\",\"ms_hash\":\"{ms_hash:016x}\",\"ps_hash\":\"{ps_hash:016x}\",\"as_hash\":\"\",\"root_sig_hash\":\"{rs_hash:016x}\",\"has_as\":false,\"is_line\":false,\"ok\":true}}\n"
    );
    fs::write(log_dir.join("capture.jsonl"), capture_line).unwrap();

    let mut reg_entry = MregEntry {
        identity: MregIdentity {
            mesh_group_id: 1,
            layout_hash,
            dxil_ms_hash: ms_hash,
            dxil_ps_hash: ps_hash,
            dxil_as_hash: 0,
            root_sig_hash: rs_hash,
            asset_hash: 0,
        },
        ..Default::default()
    };
    reg_entry.geometry.numthreads_x = ms_meta.numthreads_x;
    reg_entry.geometry.numthreads_y = ms_meta.numthreads_y;
    reg_entry.geometry.numthreads_z = ms_meta.numthreads_z;
    reg_entry.geometry.shader_max_verts = ms_meta.shader_max_verts;
    reg_entry.geometry.shader_max_prims = ms_meta.shader_max_prims;
    reg_entry.geometry.output_topology = ms_meta.output_topology;
    reg_entry.geometry.index_size = 4;
    reg_entry.geometry.unique_vertex_index_size = 4;
    reg_entry.classify.classification = MregClassification::StaticFastPath as u32;
    reg_entry.classify.convert_abi = CONVERT_ABI_CURRENT;
    let reg_bytes = RegistryTable::build_bytes(&[RegistryEntrySpec::new(reg_entry)]).unwrap();
    fs::write(&reg_path, reg_bytes).unwrap();

    // 1. Warmer --prepare
    let prep_report = log_dir.join("prepare_report.json");
    let prep = Command::new(bin)
        .args([
            "--prepare",
            "--registry",
            &reg_path.to_string_lossy(),
            "--cache",
            &cache_root.to_string_lossy(),
            "--log-dir",
            &log_dir.to_string_lossy(),
            "--report",
            &prep_report.to_string_lossy(),
        ])
        .output()
        .expect("spawn mesh_warmer --prepare");
    assert_eq!(
        prep.status.code(),
        Some(0),
        "prepare failed: stdout={} stderr={} report={}",
        String::from_utf8_lossy(&prep.stdout),
        String::from_utf8_lossy(&prep.stderr),
        fs::read_to_string(&prep_report).unwrap_or_default()
    );

    // Write gfx_state.bin so the warmer can use the exact POD stream and
    // `write_meta_index_for_warm` can hash it.
    let gfx_state = build_default_gfx_state_bytes();
    let bdir = bundle_dir(&cache_root, layout_hash);
    fs::create_dir_all(&bdir).unwrap();
    fs::write(bdir.join("gfx_state.bin"), &gfx_state).unwrap();
    let loaded = load_bundle(&cache_root, layout_hash).expect("prepared bundle");
    assert_eq!(loaded.meta.root_sig_hash, rs_hash);
    assert!(
        (loaded.meta.fast.flags & VARIANT_FLAG_AVAILABLE) != 0
            && (loaded.meta.fast.flags & VARIANT_FLAG_INDEX_R16) != 0
            && (loaded.meta.fast.flags & VARIANT_FLAG_COMPACTED) == 0,
        "fast variant flags must be DIRECT R16 non-compacted: 0x{:08x}",
        loaded.meta.fast.flags
    );
    let fast_cs_ok = loaded.fast_cs.len() as u32 == loaded.meta.fast.cs_size
        && crc32_ieee(&loaded.fast_cs) == loaded.meta.fast.cs_crc32;
    assert!(fast_cs_ok && !loaded.fast_cs.is_empty() && !loaded.fast_vs.is_empty());

    // A STATIC_FAST_PATH registry entry needs a non-zero artifact CRC matching
    // the prepared bundle CRC so runtime resolution selects the fast path.
    reg_entry.name_artifact.artifact_crc32 = loaded.meta.bundle_crc32;
    assert_ne!(loaded.meta.bundle_crc32, 0);
    let reg_bytes = RegistryTable::build_bytes(&[RegistryEntrySpec::new(reg_entry)]).unwrap();
    fs::write(&reg_path, reg_bytes).unwrap();

    // 2. Warmer warm (real pipeline_lib.bin MHPL v1 + meta_index.bin MHMI v1 + pso_cache.bin v2)
    let warm_report = log_dir.join("warmer_report.json");
    let warm = Command::new(bin)
        .args([
            "--registry",
            &reg_path.to_string_lossy(),
            "--cache",
            &cache_root.to_string_lossy(),
            "--log-dir",
            &log_dir.to_string_lossy(),
            "--rs-dir",
            &rs_dir.to_string_lossy(),
            "--shaders-dir",
            &shaders_dir.to_string_lossy(),
            "--pso-cache",
            &pso_cache_path.to_string_lossy(),
            "--pipeline-lib",
            &pipe_lib_path.to_string_lossy(),
            "--report",
            &warm_report.to_string_lossy(),
        ])
        .output()
        .expect("spawn mesh_warmer");
    assert_eq!(
        warm.status.code(),
        Some(0),
        "warmer failed: stdout={} stderr={} report={}",
        String::from_utf8_lossy(&warm.stdout),
        String::from_utf8_lossy(&warm.stderr),
        fs::read_to_string(&warm_report).unwrap_or_default()
    );
    let warm_report_text = fs::read_to_string(&warm_report).unwrap();
    assert!(
        warm_report_text.contains("\"psos_failed\":0")
            && warm_report_text.contains("\"pipeline_lib_written\":true")
            && warm_report_text.contains("\"pso_cache_written\":true"),
        "unexpected warmer report: {warm_report_text}"
    );
    let meta_index_path = default_meta_index_path(&pipe_lib_path);
    assert!(
        pipe_lib_path.is_file(),
        "pipeline_lib.bin missing at {}",
        pipe_lib_path.display()
    );
    assert!(
        pso_cache_path.is_file(),
        "pso_cache.bin missing at {}",
        pso_cache_path.display()
    );
    assert!(
        meta_index_path.is_file(),
        "meta_index.bin missing at {} (stdout={})",
        meta_index_path.display(),
        String::from_utf8_lossy(&warm.stdout)
    );

    // 3. Configure `mh_emu` cache paths (dedicated test process).
    std::env::set_var("MESH_HYBRID_CACHE_DIR", &cache_root);
    std::env::set_var("MESH_HYBRID_PSO_CACHE", &pso_cache_path);
    std::env::set_var("MESH_HYBRID_PIPELINE_LIB", &pipe_lib_path);
    std::env::set_var("MESH_HYBRID_META_INDEX_PATH", &meta_index_path);
    std::env::set_var("MESH_HYBRID_LOG_DIR", &log_dir);
    std::env::set_var("MESH_HYBRID_REGISTRY", &reg_path);
    std::env::set_var("MESH_HYBRID_CAPTURE", "1");
    mh_emu::init(log_dir.clone(), log_dir.clone(), log_dir.clone());

    // 4. Fresh device with Debug Layer + InfoQueue enabled.
    let debug_opts = WarmerOptions {
        d3d12_debug: true,
        ..Default::default()
    };
    let debug = DebugState::new(true);
    let dev = match create_hidden_device(&d3d, &debug_opts, &debug) {
        Ok(d) => d,
        Err(e) => {
            eprintln!("skipping gpu_coldstart_debug_layer: debug device unavailable: {e}");
            let _ = fs::remove_dir_all(&root);
            return;
        }
    };
    if !debug.has_info_queue() {
        eprintln!(
            "skipping gpu_coldstart_debug_layer: Debug Layer/InfoQueue unavailable (status={})",
            debug.status()
        );
        let _ = fs::remove_dir_all(&root);
        return;
    }

    // Ported Bloque 1 check: load caches on the fresh device.
    // SAFETY: `dev` is a live ID3D12Device for the test duration.
    unsafe {
        mh_emu::on_device_created(dev.as_ptr());
    }
    let state_cell = get_pso_cache_state(dev.as_ptr() as usize).expect("pso cache state");
    let (
        blob_ptr,
        blob_len,
        blob_snapshot,
        entries,
        meta_present,
        meta_entries,
        enabled,
        blobs_loaded,
    ) = {
        let st = state_cell.lock().expect("pso cache state lock");
        assert!(st.tried, "pso cache init not attempted");
        assert!(st.pipe_lib.is_some(), "pipeline_lib not loaded");
        assert!(!st.pipe_lib_blob.is_empty(), "pipeline_lib blob not retained");
        (
            st.pipe_lib_blob.as_ptr() as usize,
            st.pipe_lib_blob.len(),
            st.pipe_lib_blob.to_vec(),
            st.pipe_lib_entries,
            st.meta_index.is_some(),
            st.meta_index
                .as_ref()
                .map(|m| m.entry_count())
                .unwrap_or(0),
            st.enabled,
            st.blobs.len(),
        )
    };
    assert!(entries > 0, "pipe_lib_entries must be > 0");
    assert!(meta_present && meta_entries > 0, "meta_index.bin not loaded");
    assert!(enabled && blobs_loaded > 0, "pso_cache.bin v2 not loaded");

    // SAFETY: `dev` es un `ID3D12Device` vivo durante todo el test.
    let dev2 = unsafe { dev.query_interface::<ID3D12Device2>(&IID_ID3D12_DEVICE2) }
        .expect("ID3D12Device2");
    assert_eq!(
        dev2.as_ptr() as usize,
        dev.as_ptr() as usize,
        "ID3D12Device2 QI must share the ID3D12Device address for cache identity"
    );

    // Register game root signature + aux variants exactly like the proxy hook.
    let game_rs = create_root_signature(&dev, &game_rs_blob).expect("CreateRootSignature");
    let game_rs_ptr = game_rs.as_ptr();
    let gfx_aux = create_root_signature(&dev, &rw.gfx_blob).expect("CreateRootSignature gfx aux");
    let compute_aux =
        create_root_signature(&dev, &rw.compute_blob).expect("CreateRootSignature compute aux");
    // SAFETY: `game_rs` is live; aux pointers transfer their owning refs exactly once;
    // `game_rs_blob` and `rw` outlive the call.
    unsafe {
        mh_emu::register_root_signature_ext(
            game_rs_ptr,
            0,
            &game_rs_blob,
            &rw,
            gfx_aux.into_raw(),
            compute_aux.into_raw(),
        );
    }

    // Build runtime pipeline state stream: POD gfx_state subobjects + MS + PS + RS.
    let mut stream = AlignedStreamBuf::from_bytes_aligned(&gfx_state).expect("gfx stream");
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
        game_rs_ptr as *mut c_void,
    );
    let desc = stream.as_mut_stream_desc();
    // SAFETY: `stream` stays alive and readable while `sv` is used.
    let sv = unsafe { StreamView::parse(&desc) };
    assert!(sv.ok, "runtime pipeline stream failed to parse");

    let eops = device_ops();
    let mut out_pso: *mut c_void = ptr::null_mut();
    // SAFETY: `dev2`, stream view, riid, out, and ops satisfy the engine contract.
    let hr = unsafe {
        mh_emu::handle_create_mesh_pipeline_state(
            dev2.as_ptr(),
            &sv,
            &IID_ID3D12_PIPELINE_STATE,
            &mut out_pso,
            &eops,
        )
    };
    assert_eq!(
        hr, 0,
        "Zero-Parse ColdStart CreatePipelineState failed hr=0x{:08x}",
        hr as u32
    );
    assert!(!out_pso.is_null(), "null stand-in PSO handle");

    // Blob address / content must remain stable after PSO creation.
    {
        let st = state_cell.lock().expect("pso cache state lock");
        assert!(st.pipe_lib.is_some(), "pipeline_lib dropped after PSO creation");
        assert_eq!(
            st.pipe_lib_blob.as_ptr() as usize,
            blob_ptr,
            "pipe_lib blob address moved after PSO creation"
        );
        assert_eq!(st.pipe_lib_blob.len(), blob_len);
        assert_eq!(
            &*st.pipe_lib_blob,
            blob_snapshot.as_slice(),
            "pipe_lib blob content changed after PSO creation"
        );
        assert!(st.pipe_lib_entries > 0);
    }

    // 5. Real command list + TopologyCache miss DispatchMesh (exercises rawIb
    //    COMMON -> UNORDERED_ACCESS barrier under the Debug Layer).
    let qdesc = D3D12CommandQueueDesc {
        typ: D3D12_COMMAND_LIST_TYPE_DIRECT as D3D12CommandListType,
        priority: 0,
        flags: 0,
        node_mask: 0,
    };
    let mut raw_queue: *mut c_void = ptr::null_mut();
    // SAFETY: `dev` is live and `qdesc` is valid.
    let qhr = unsafe {
        ((*(*dev.as_ptr()).vtbl).create_command_queue)(
            dev.as_ptr(),
            &qdesc,
            &IID_ID3D12_COMMAND_QUEUE,
            &mut raw_queue,
        )
    };
    assert!(qhr >= 0 && !raw_queue.is_null(), "CreateCommandQueue hr=0x{:08x}", qhr as u32);
    // SAFETY: CreateCommandQueue returned an owning ID3D12CommandQueue.
    let queue = unsafe { ComPtr::from_raw(raw_queue as *mut ID3D12CommandQueue) }.unwrap();

    let mut raw_alloc: *mut c_void = ptr::null_mut();
    // SAFETY: `dev` is live.
    let ahr = unsafe {
        ((*(*dev.as_ptr()).vtbl).create_command_allocator)(
            dev.as_ptr(),
            D3D12_COMMAND_LIST_TYPE_DIRECT,
            &IID_ID3D12_COMMAND_ALLOCATOR,
            &mut raw_alloc,
        )
    };
    assert!(ahr >= 0 && !raw_alloc.is_null(), "CreateCommandAllocator hr=0x{:08x}", ahr as u32);
    // SAFETY: CreateCommandAllocator returned an owning allocator.
    let alloc = unsafe { ComPtr::from_raw(raw_alloc as *mut ID3D12CommandAllocator) }.unwrap();

    let mut raw_cl: *mut c_void = ptr::null_mut();
    // SAFETY: `dev`, `alloc`, and IID match `ID3D12GraphicsCommandList6`.
    let clhr = unsafe {
        ((*(*dev.as_ptr()).vtbl).create_command_list)(
            dev.as_ptr(),
            0,
            D3D12_COMMAND_LIST_TYPE_DIRECT,
            alloc.as_ptr() as *mut c_void,
            ptr::null_mut(),
            &IID_ID3D12_GRAPHICS_COMMAND_LIST6,
            &mut raw_cl,
        )
    };
    assert!(
        clhr >= 0 && !raw_cl.is_null(),
        "CreateCommandList6 hr=0x{:08x}",
        clhr as u32
    );
    // SAFETY: CreateCommandList6 returned an owning command list.
    let cl = unsafe { ComPtr::from_raw(raw_cl as *mut ID3D12GraphicsCommandList6) }.unwrap();

    let mut raw_fence: *mut c_void = ptr::null_mut();
    // SAFETY: `dev` is live.
    let fhr = unsafe {
        ((*(*dev.as_ptr()).vtbl).create_fence)(
            dev.as_ptr(),
            0,
            D3D12_FENCE_FLAG_NONE,
            &IID_ID3D12_FENCE,
            &mut raw_fence,
        )
    };
    assert!(fhr >= 0 && !raw_fence.is_null(), "CreateFence hr=0x{:08x}", fhr as u32);
    // SAFETY: CreateFence returned an owning fence.
    let fence = unsafe { ComPtr::from_raw(raw_fence as *mut ID3D12Fence) }.unwrap();

    // Seed emulation tracking state for this command list.
    mh_emu::track::on_cmd_reset(cl.as_ptr() as usize, 0);
    mh_emu::track::on_cmd_set_pso(cl.as_ptr() as usize, out_pso as usize);
    mh_emu::track::on_cmd_set_root_signature(cl.as_ptr() as usize, true, game_rs_ptr as usize);
    mh_emu::track::on_cmd_root_const_n(cl.as_ptr() as usize, true, 0, &[4], 0);

    let cops = cl_ops();
    // SAFETY: `cl` is a live ID3D12GraphicsCommandList6 and ops are real vtables.
    let drawn = unsafe {
        mh_emu::handle_dispatch_mesh(
            cl.as_ptr(),
            1,
            1,
            1,
            &cops,
        )
    };
    assert!(drawn, "DispatchMesh emulation did not emit commands");

    let gcl = cl.as_ptr() as *mut ID3D12GraphicsCommandList;
    // SAFETY: `cl` is live.
    let close_hr = unsafe { ((*(*gcl).vtbl).close)(gcl) };
    assert!(close_hr >= 0, "Close hr=0x{:08x}", close_hr as u32);
    let lists = [cl.as_ptr() as *mut mh_d3d12_raw::vtables::ID3D12CommandList];
    // SAFETY: `queue` is live and `lists` contains the recorded list.
    unsafe {
        ((*(*queue.as_ptr()).vtbl).execute_command_lists)(queue.as_ptr(), 1, lists.as_ptr());
    }
    // SAFETY: `queue` and `fence` are live.
    let shr = unsafe {
        ((*(*queue.as_ptr()).vtbl).signal)(queue.as_ptr(), fence.as_ptr() as *mut c_void, 1)
    };
    assert!(shr >= 0, "Queue::Signal hr=0x{:08x}", shr as u32);
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        // SAFETY: `fence` is live.
        let v = unsafe { ((*(*fence.as_ptr()).vtbl).get_completed_value)(fence.as_ptr()) };
        if v >= 1 {
            break;
        }
        if Instant::now() > deadline {
            panic!("fence wait timeout");
        }
        std::thread::sleep(Duration::from_millis(5));
    }

    // 6. InfoQueue must report 0 errors and 0 warnings.
    let messages = debug.capture_debug_messages(Some("gpu_coldstart"), false);
    let (errors, warnings, _messages) = debug.counters();
    assert_eq!(
        errors, 0,
        "InfoQueue errors={errors} warnings={warnings} msgs={messages:#?}"
    );
    assert_eq!(
        warnings, 0,
        "InfoQueue warnings={warnings} errors={errors} msgs={messages:#?}"
    );

    // Verify the exercised paths: cache load log (Bloque 1), Zero-Parse
    // pipeline_lib hits and TopologyCache miss (Bloque 2 rawIb barrier).
    let capture_text = fs::read_to_string(log_dir.join("capture.jsonl")).unwrap_or_default();
    assert!(
        capture_text.contains("emu: pipeline_lib cargado entries="),
        "missing pipeline_lib load log in capture.jsonl"
    );
    assert!(
        capture_text.contains("emu: pipeline_lib hit stage=0"),
        "Zero-Parse CsFast pipeline_lib hit not observed"
    );
    assert!(
        capture_text.contains("emu: pipeline_lib hit stage=2"),
        "Zero-Parse GfxFast pipeline_lib hit not observed"
    );
    assert!(
        capture_text.contains("topo_cache=miss"),
        "TopologyCache miss path (rawIb COMMON->UA) not exercised"
    );

    eprintln!(
        "gpu_coldstart_debug_layer ok: pipe_lib_entries={entries} blob_bytes={blob_len} pso_cache_blobs={blobs_loaded} infoqueue_errors={errors} warnings={warnings}"
    );

    // Drop order: release PSO/command objects before tearing down caches/device.
    drop(fence);
    drop(cl);
    drop(alloc);
    drop(queue);
    drop(game_rs);
    let _ = out_pso;
    let _ = fs::remove_dir_all(&root);
}
