//! Real-host GPU integration test for `mh-warmer`:
//! - Generates two synthetic ABI 11 bundles in a temp directory using `mh-dxil` + DXC:
//!   1. MS+PS bundle (`FAST_R16_DIRECT` + `FALLBACK` + `gfx_state.bin` + PS sidecar)
//!   2. AS+MS bundle (`AsCs` + `FALLBACK` + `gfx_state.bin`)
//! - Runs `run_d3d12_warm` with `rayon` (`threads = 4`) covering all 5 stages
//!   (`CsFast`, `CsFallback`, `GfxFast`, `GfxFallback`, `AsCs`).
//! - Verifies **0 rejected blobs** by reloading:
//!   1. Every entry of `pso_cache.bin` v2 via `CreateComputePipelineState` / `CreatePipelineState` (`CachedPSO`).
//!   2. `pipeline_lib.bin` MHPL v1 via a fresh `ID3D12Device` + `ID3D12Device1::CreatePipelineLibrary`
//!      + `LoadComputePipeline` / `LoadPipeline` for every canonical `mh_...` key.
//! - Verifies real `NullVs` PSO creation on the host GPU.
//! - Verifies `--target-exe` staging + `--staged` anti-recursion + cleanup and `--prepare` explicit error
//!   using the compiled `mesh_warmer.exe` binary.

use core::ffi::c_void;
use core::ptr;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{SystemTime, UNIX_EPOCH};

use mh_abi::pipeline_lib::{make_pipeline_key, PipelineLibFile};
use mh_abi::pso_cache::{
    compute_gfx_aux_hash, PsoCacheFile, PsoStage,
};
use mh_abi::registry::{
    MregClassification, MregEntry, MregIdentity, RegistryEntrySpec, RegistryTable,
    CONVERT_ABI_CURRENT,
};
use mh_abi::{compute_layout_hash, crc32_ieee, sha256_u64, LayoutKey};
use mh_d3d12_raw::guids::{
    IID_ID3D12_DEVICE1, IID_ID3D12_DEVICE2, IID_ID3D12_PIPELINE_LIBRARY1,
    IID_ID3D12_PIPELINE_STATE,
};
use mh_d3d12_raw::types::{
    D3D12CachedPipelineState, D3D12ComputePipelineStateDesc, D3D12ShaderBytecode,
    D3D12_PIPELINE_STATE_FLAG_NONE, D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_CACHED_PSO,
    D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_PRIMITIVE_TOPOLOGY,
    D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_PS,
    D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_ROOT_SIGNATURE,
    D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_VS, D3D12_PRIMITIVE_TOPOLOGY_TYPE_TRIANGLE,
};
use mh_d3d12_raw::vtables::{
    ID3D12Device1, ID3D12Device2, ID3D12PipelineLibrary, ID3D12PipelineLibrary1,
    ID3D12PipelineState,
};
use mh_d3d12_raw::{ComPtr, DxcSession, RealD3D12, RealDxgi};
use mh_dxil::convert_as::convert_as_from_dxbc;
use mh_dxil::convert_ms::{convert_ms_from_dxbc, convert_ms_to_vs_from_dxbc, gen_vs, ConvertMsOptions};
use mh_dxil::ir::{disassemble_dxbc_to_ll, parse_ps_inputs};
use mh_dxil::meta::{
    compute_bundle_crc, MetaFile, VariantMeta, K_DRAW_ARGS_OFFSET, K_META_HEADER_SIZE,
    K_META_MAGIC, K_META_VERSION, K_TRASH_OFFSET, VARIANT_FLAG_AMPLIFICATION,
    VARIANT_FLAG_AVAILABLE, VARIANT_FLAG_INDEX_ONLY, VARIANT_FLAG_INDEX_R16,
    VARIANT_FLAG_NAN_FREE_FAST, VARIANT_FLAG_NAN_SANITIZED,
};
use mh_warmer::bundle::{bundle_dir, load_bundle};
use mh_warmer::d3d12::{
    build_default_gfx_state_bytes, create_hidden_device, create_null_vs_pso, create_root_signature,
    query_pso_cache_identity, run_d3d12_warm, serialize_minimal_rs, AlignedStreamBuf, DebugState,
};
use mh_warmer::logic::{plan_all_jobs, BundleSummary, WarmerOptions};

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

const SYNTH_AS: &str = r#"
struct Payload { uint indices[32]; };
groupshared Payload s_Payload;
[numthreads(32, 1, 1)]
void main(uint gtid : SV_GroupThreadID, uint dtid : SV_DispatchThreadID)
{
    bool vis = (dtid & 1) == 0;
    if (vis) s_Payload.indices[WavePrefixCountBits(vis)] = dtid;
    uint count = WaveActiveCountBits(vis);
    DispatchMesh(count, 1, 1, s_Payload);
}
"#;

const SYNTH_MS_AS: &str = r#"
struct Payload { uint indices[32]; };
struct VSOut { float4 pos : SV_Position; };
[numthreads(32, 1, 1)]
[outputtopology("triangle")]
void main(uint gtid : SV_GroupThreadID, uint gid : SV_GroupID, in payload Payload p,
          out vertices VSOut verts[3], out indices uint3 tris[1])
{
    SetMeshOutputCounts(3, 1);
    if (gtid < 3) {
        float off = float(p.indices[gid % 32] & 7) * 0.1;
        VSOut v;
        v.pos = float4(off + gtid * 0.2, gtid * 0.1, 0.5, 1.0);
        verts[gtid] = v;
    }
    if (gtid == 0) {
        tris[0] = uint3(0, 1, 2);
    }
}
"#;

fn temp_dir(tag: &str) -> PathBuf {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let p = std::env::temp_dir().join(format!(
        "mh_warmer_gpu_{tag}_{}_{}",
        std::process::id(),
        nanos
    ));
    let _ = fs::remove_dir_all(&p);
    fs::create_dir_all(&p).unwrap();
    p
}

#[allow(clippy::too_many_arguments)]
fn write_bundle(
    cache_root: &Path,
    layout_hash: u64,
    mgid: u64,
    ms_hash: u64,
    ps_hash: u64,
    as_hash: u64,
    fast_meta: VariantMeta,
    fb_meta: VariantMeta,
    fast_cs: &[u8],
    fast_vs: &[u8],
    fb_cs: &[u8],
    fb_vs: &[u8],
    as_cs: &[u8],
    as_payload_bytes: u32,
    gfx_state: &[u8],
) {
    let dir = bundle_dir(cache_root, layout_hash);
    fs::create_dir_all(&dir).unwrap();
    let mut meta = MetaFile {
        magic: K_META_MAGIC,
        version: K_META_VERSION,
        header_size: K_META_HEADER_SIZE as u16,
        convert_abi: CONVERT_ABI_CURRENT,
        reserved0: 0,
        layout_hash,
        mesh_group_id: mgid,
        dxil_ms_hash: ms_hash,
        dxil_ps_hash: ps_hash,
        dxil_as_hash: as_hash,
        root_sig_hash: 0,
        fast: fast_meta,
        fallback: fb_meta,
        bundle_crc32: 0,
        reserved: if as_cs.is_empty() {
            [0, 0, 0]
        } else {
            [as_cs.len() as u32, crc32_ieee(as_cs), as_payload_bytes]
        },
    };
    meta.bundle_crc32 = compute_bundle_crc(
        &meta,
        fast_cs,
        fast_vs,
        fb_cs,
        fb_vs,
        (!as_cs.is_empty()).then_some(as_cs),
    );
    fs::write(dir.join("meta.bin"), meta.to_le_bytes()).unwrap();
    if !fast_cs.is_empty() {
        fs::write(dir.join("fast_cs.dxil"), fast_cs).unwrap();
    }
    if !fast_vs.is_empty() {
        fs::write(dir.join("fast_vs.dxil"), fast_vs).unwrap();
    }
    fs::write(dir.join("fallback_cs.dxil"), fb_cs).unwrap();
    fs::write(dir.join("fallback_vs.dxil"), fb_vs).unwrap();
    if !as_cs.is_empty() {
        fs::write(dir.join("as_cs.dxil"), as_cs).unwrap();
    }
    fs::write(dir.join("bundle.crc32"), format!("{:08x}\n", meta.bundle_crc32)).unwrap();
    fs::write(dir.join("gfx_state.bin"), gfx_state).unwrap();
}

#[test]
fn gpu_warm_all_5_stages_zero_rejected_blobs_and_null_vs() {
    let Ok(dxc) = DxcSession::discover() else {
        eprintln!("skipping gpu_warm test: DXC unavailable");
        return;
    };
    let Ok(d3d) = RealD3D12::load(ptr::null_mut()) else {
        eprintln!("skipping gpu_warm test: d3d12.dll unavailable");
        return;
    };
    let dxgi = RealDxgi::load().expect("System32\\dxgi.dll should load");

    let root = temp_dir("5stages");
    let cache_root = root.join("cache").join("translated");
    let log_dir = root.join("logs");
    let shaders_dir = root.join("shaders");
    let pso_cache_path = root.join("cache").join("pso_cache.bin");
    let pipe_lib_path = root.join("cache").join("pipeline_lib.bin");
    let reg_path = log_dir.join("mesh_registry.bin");
    fs::create_dir_all(&log_dir).unwrap();
    fs::create_dir_all(&shaders_dir).unwrap();

    // Compile synthetic HLSL shaders.
    let ms_dxbc = dxc.compile_hlsl(SYNTH_MS, "ms_6_5", "main").unwrap();
    let ps_dxbc = dxc.compile_hlsl(SYNTH_PS, "ps_6_5", "main").unwrap();
    let as_dxbc = dxc.compile_hlsl(SYNTH_AS, "as_6_5", "main").unwrap();
    let ms_as_dxbc = dxc.compile_hlsl(SYNTH_MS_AS, "ms_6_5", "main").unwrap();
    let ps_hash = sha256_u64(&ps_dxbc);
    fs::write(shaders_dir.join("synth.ps.dxil"), &ps_dxbc).unwrap();

    // Bundle 1: MS + PS (FAST_R16_DIRECT + FALLBACK).
    let ps_ll = disassemble_dxbc_to_ll(&ps_dxbc).unwrap();
    let ps_inputs = parse_ps_inputs(&ps_ll).unwrap();
    let fast_conv =
        convert_ms_from_dxbc(&ms_dxbc, Some(&ps_dxbc), &ConvertMsOptions::fast_r16_direct(false))
            .unwrap();
    let fast_cs = dxc.assemble_and_validate(&fast_conv.ll).unwrap();
    let fast_vs_conv = convert_ms_to_vs_from_dxbc(&ms_dxbc, false).unwrap();
    let fast_vs = dxc.assemble_and_validate(&fast_vs_conv.ll).unwrap();
    let fb_conv =
        convert_ms_from_dxbc(&ms_dxbc, Some(&ps_dxbc), &ConvertMsOptions::fallback(false, 0))
            .unwrap();
    let fb_cs = dxc.assemble_and_validate(&fb_conv.ll).unwrap();
    let fb_vs_hlsl = gen_vs(&fb_conv.meta, &fb_conv.outputs, Some(&ps_inputs)).unwrap();
    let fb_vs = dxc.compile_hlsl(&fb_vs_hlsl, "vs_6_5", "main").unwrap();

    let lh1 = compute_layout_hash(&LayoutKey::new(sha256_u64(&ms_dxbc), ps_hash, 0, 0)).unwrap();
    let fast_meta1 = VariantMeta {
        max_verts: fast_conv.meta.max_verts as u32,
        max_prims: fast_conv.meta.max_prims as u32,
        vertex_bytes: 0,
        max_groups: fast_conv.meta.max_groups as u32,
        idx_region: fast_conv.meta.idx_region as u32,
        draw_args_offset: K_DRAW_ARGS_OFFSET,
        trash_offset: K_TRASH_OFFSET,
        numthreads_x: 128,
        numthreads_y: 1,
        numthreads_z: 1,
        index_size: 2,
        flags: VARIANT_FLAG_AVAILABLE
            | VARIANT_FLAG_INDEX_ONLY
            | VARIANT_FLAG_INDEX_R16
            | VARIANT_FLAG_NAN_FREE_FAST,
        cs_size: fast_cs.len() as u32,
        vs_size: fast_vs.len() as u32,
        cs_crc32: crc32_ieee(&fast_cs),
        vs_crc32: crc32_ieee(&fast_vs),
        reserved: [0, 0],
    };
    let fb_meta1 = VariantMeta {
        max_verts: fb_conv.meta.max_verts as u32,
        max_prims: fb_conv.meta.max_prims as u32,
        vertex_bytes: fb_conv.meta.vertex_bytes as u32,
        max_groups: fb_conv.meta.max_groups as u32,
        idx_region: fb_conv.meta.idx_region as u32,
        draw_args_offset: K_DRAW_ARGS_OFFSET,
        trash_offset: K_TRASH_OFFSET,
        numthreads_x: 128,
        numthreads_y: 1,
        numthreads_z: 1,
        index_size: fb_conv.meta.index_size as u16,
        flags: VARIANT_FLAG_AVAILABLE
            | VARIANT_FLAG_NAN_SANITIZED
            | if fb_conv.meta.index_size == 2 {
                VARIANT_FLAG_INDEX_R16
            } else {
                0
            },
        cs_size: fb_cs.len() as u32,
        vs_size: fb_vs.len() as u32,
        cs_crc32: crc32_ieee(&fb_cs),
        vs_crc32: crc32_ieee(&fb_vs),
        reserved: [0, 0],
    };
    let gfx_state = build_default_gfx_state_bytes();
    write_bundle(
        &cache_root,
        lh1,
        101,
        sha256_u64(&ms_dxbc),
        ps_hash,
        0,
        fast_meta1,
        fb_meta1,
        &fast_cs,
        &fast_vs,
        &fb_cs,
        &fb_vs,
        &[],
        0,
        &gfx_state,
    );

    // Bundle 2: AS + MS (`AsCs` + `FALLBACK`).
    let as_conv = convert_as_from_dxbc(&as_dxbc, 262_144).unwrap();
    let as_cs = dxc.assemble_and_validate(&as_conv.ll).unwrap();
    let ms2_conv = convert_ms_from_dxbc(
        &ms_as_dxbc,
        None,
        &ConvertMsOptions::fallback(true, as_conv.payload_bytes),
    )
    .unwrap();
    let ms2_cs = dxc.assemble_and_validate(&ms2_conv.ll).unwrap();
    let ms2_vs_hlsl = gen_vs(&ms2_conv.meta, &ms2_conv.outputs, None).unwrap();
    let ms2_vs = dxc.compile_hlsl(&ms2_vs_hlsl, "vs_6_5", "main").unwrap();

    let lh2 = compute_layout_hash(&LayoutKey::new(
        sha256_u64(&ms_as_dxbc),
        0,
        sha256_u64(&as_dxbc),
        0,
    ))
    .unwrap();
    let fb_meta2 = VariantMeta {
        max_verts: ms2_conv.meta.max_verts as u32,
        max_prims: ms2_conv.meta.max_prims as u32,
        vertex_bytes: ms2_conv.meta.vertex_bytes as u32,
        max_groups: ms2_conv.meta.max_groups as u32,
        idx_region: ms2_conv.meta.idx_region as u32,
        draw_args_offset: K_DRAW_ARGS_OFFSET,
        trash_offset: K_TRASH_OFFSET,
        numthreads_x: 32,
        numthreads_y: 1,
        numthreads_z: 1,
        index_size: ms2_conv.meta.index_size as u16,
        flags: VARIANT_FLAG_AVAILABLE
            | VARIANT_FLAG_NAN_SANITIZED
            | VARIANT_FLAG_AMPLIFICATION
            | if ms2_conv.meta.index_size == 2 {
                VARIANT_FLAG_INDEX_R16
            } else {
                0
            },
        cs_size: ms2_cs.len() as u32,
        vs_size: ms2_vs.len() as u32,
        cs_crc32: crc32_ieee(&ms2_cs),
        vs_crc32: crc32_ieee(&ms2_vs),
        reserved: [0, 0],
    };
    write_bundle(
        &cache_root,
        lh2,
        102,
        sha256_u64(&ms_as_dxbc),
        0,
        sha256_u64(&as_dxbc),
        VariantMeta::default(),
        fb_meta2,
        &[],
        &[],
        &ms2_cs,
        &ms2_vs,
        &as_cs,
        as_conv.payload_bytes,
        &gfx_state,
    );

    // Build matching mesh_registry.bin.
    let reg_bytes = RegistryTable::build_bytes(&[
        RegistryEntrySpec::new(MregEntry {
            identity: MregIdentity {
                mesh_group_id: 101,
                layout_hash: lh1,
                dxil_ms_hash: sha256_u64(&ms_dxbc),
                dxil_ps_hash: ps_hash,
                ..MregIdentity::default()
            },
            classify: mh_abi::registry::MregClassify {
                classification: MregClassification::StaticFastPath as u32,
                flags: 0,
                convert_abi: CONVERT_ABI_CURRENT,
                entry_crc32: 0,
            },
            ..MregEntry::default()
        }),
        RegistryEntrySpec::new(MregEntry {
            identity: MregIdentity {
                mesh_group_id: 102,
                layout_hash: lh2,
                dxil_ms_hash: sha256_u64(&ms_as_dxbc),
                dxil_as_hash: sha256_u64(&as_dxbc),
                ..MregIdentity::default()
            },
            classify: mh_abi::registry::MregClassify {
                classification: MregClassification::FullComputeFallback as u32,
                flags: 0,
                convert_abi: CONVERT_ABI_CURRENT,
                entry_crc32: 0,
            },
            ..MregEntry::default()
        }),
    ])
    .unwrap();
    fs::write(&reg_path, reg_bytes).unwrap();

    // Load bundles and plan all 5 stages (7 total PSOs: 4 from bundle1 + 3 from bundle2).
    let b1 = load_bundle(&cache_root, lh1).unwrap();
    let b2 = load_bundle(&cache_root, lh2).unwrap();
    let summaries = vec![
        BundleSummary {
            valid: true,
            layout_hash: lh1,
            mesh_group_id: 101,
            ms_hash: b1.meta.dxil_ms_hash,
            ps_hash: b1.meta.dxil_ps_hash,
            as_hash: 0,
            root_sig_hash: 0,
            fast_available: true,
            fallback_available: true,
            fast_cs_size: b1.meta.fast.cs_size,
            fast_vs_size: b1.meta.fast.vs_size,
            fallback_cs_size: b1.meta.fallback.cs_size,
            fallback_vs_size: b1.meta.fallback.vs_size,
            as_cs_size: 0,
            ..BundleSummary::default()
        },
        BundleSummary {
            valid: true,
            layout_hash: lh2,
            mesh_group_id: 102,
            ms_hash: b2.meta.dxil_ms_hash,
            ps_hash: 0,
            as_hash: b2.meta.dxil_as_hash,
            root_sig_hash: 0,
            fast_available: false,
            fallback_available: true,
            fast_cs_size: 0,
            fast_vs_size: 0,
            fallback_cs_size: b2.meta.fallback.cs_size,
            fallback_vs_size: b2.meta.fallback.vs_size,
            as_cs_size: b2.as_cs.len() as u32,
            ..BundleSummary::default()
        },
    ];
    let jobs = plan_all_jobs(&summaries);
    assert_eq!(jobs.len(), 7, "expected 4 (MS+PS) + 3 (AS+MS) = 7 jobs");

    let artifacts = [b1, b2];
    let opts = WarmerOptions {
        pso_cache: pso_cache_path.to_string_lossy().into_owned(),
        pipeline_lib: pipe_lib_path.to_string_lossy().into_owned(),
        shaders_dir: shaders_dir.to_string_lossy().into_owned(),
        ..WarmerOptions::default()
    };

    let wr = run_d3d12_warm(
        &opts,
        &reg_path.to_string_lossy(),
        &log_dir.to_string_lossy(),
        &cache_root.to_string_lossy(),
        "",
        "",
        &jobs,
        &artifacts,
        4,
    );
    assert!(!wr.fatal, "fatal warm error: {}", wr.fatal_error);
    assert!(wr.identity_ok, "identity failed: {}", wr.identity_error);
    for (i, o) in wr.outcomes.iter().enumerate() {
        assert!(
            o.ok,
            "job {i} ({}) failed: hr=0x{:08x} reason={}",
            jobs[i].stage_name(),
            o.hresult as u32,
            o.reason
        );
    }
    assert!(wr.pso_cache_written, "pso_cache.bin not written: {}", wr.pso_cache_error);
    assert_eq!(wr.pso_cache_entries, 7, "all 7 entries must be in pso_cache.bin v2");
    assert!(
        wr.pipeline_lib_written,
        "pipeline_lib.bin not written: {}",
        wr.pipeline_lib_error
    );
    assert_eq!(
        wr.pipeline_lib_entries, 7,
        "all 7 entries must be stored in pipeline_lib.bin MHPL v1"
    );

    // Reload into a FRESH D3D12 device and verify 0 rejected blobs!
    let reload_opts = WarmerOptions::default();
    let reload_debug = DebugState::new(false);
    let dev = create_hidden_device(&d3d, &reload_opts, &reload_debug).unwrap();
    let (luid, dv, _name) = query_pso_cache_identity(&dev, &dxgi).unwrap();
    assert_eq!(luid, wr.adapter_luid);
    assert_eq!(dv, wr.driver_version);
    // SAFETY: IIDs match `ID3D12Device1` and `ID3D12Device2`.
    let dev1: ComPtr<ID3D12Device1> =
        unsafe { dev.query_interface(&IID_ID3D12_DEVICE1) }.unwrap();
    // SAFETY: same.
    let dev2: ComPtr<ID3D12Device2> =
        unsafe { dev.query_interface(&IID_ID3D12_DEVICE2) }.unwrap();
    let min_rs_blob = serialize_minimal_rs(&d3d).unwrap();
    let min_rs = create_root_signature(&dev, &min_rs_blob).unwrap();

    // Verify NullVs PSO on host GPU.
    let null_vs_pso =
        create_null_vs_pso(&dev2, &min_rs, None).expect("NullVs PSO must compile on host GPU");
    drop(null_vs_pso);

    // 1. Verify pso_cache.bin v2 reload (0 rejected blobs).
    let cache = PsoCacheFile::load_file(&pso_cache_path).expect("load pso_cache.bin v2");
    assert_eq!(cache.adapter_luid, luid);
    assert_eq!(cache.driver_version, dv);
    assert_eq!(cache.entries.len(), 7);
    let aux1 = compute_gfx_aux_hash(&gfx_state, &ps_dxbc);
    let aux2 = compute_gfx_aux_hash(&gfx_state, &[]);
    let mut cache_reloaded = 0usize;
    for e in &cache.entries {
        match e.stage {
            PsoStage::CsFast | PsoStage::CsFallback | PsoStage::AsCs => {
                let cs: &[u8] = match (e.layout_hash, e.stage) {
                    (h, PsoStage::CsFast) if h == lh1 => &fast_cs,
                    (h, PsoStage::CsFallback) if h == lh1 => &fb_cs,
                    (h, PsoStage::CsFallback) if h == lh2 => &ms2_cs,
                    (h, PsoStage::AsCs) if h == lh2 => &as_cs,
                    other => panic!("unexpected compute entry {other:?}"),
                };
                let desc = D3D12ComputePipelineStateDesc {
                    p_root_signature: min_rs.as_ptr() as *mut c_void,
                    cs: D3D12ShaderBytecode {
                        p_shader_bytecode: cs.as_ptr() as *const c_void,
                        bytecode_length: cs.len(),
                    },
                    node_mask: 0,
                    cached_pso: D3D12CachedPipelineState {
                        p_cached_blob: e.blob.as_ptr() as *const c_void,
                        cached_blob_size_in_bytes: e.blob.len(),
                    },
                    flags: D3D12_PIPELINE_STATE_FLAG_NONE,
                };
                let mut out: *mut c_void = ptr::null_mut();
                // SAFETY: `dev`, `desc`, `cs`, and `e.blob` remain valid during the call.
                let hr = unsafe {
                    ((*(*dev.as_ptr()).vtbl).create_compute_pipeline_state)(
                        dev.as_ptr(),
                        &desc as *const _ as *const c_void,
                        &IID_ID3D12_PIPELINE_STATE,
                        &mut out,
                    )
                };
                assert!(hr >= 0, "pso_cache compute blob rejected for {:?}: hr=0x{:08x}", e.stage, hr as u32);
                // SAFETY: `CreateComputePipelineState` succeeded with `IID_ID3D12_PIPELINE_STATE`.
                let _p = unsafe { ComPtr::from_raw(out as *mut ID3D12PipelineState) }.unwrap();
                cache_reloaded += 1;
            }
            PsoStage::GfxFast | PsoStage::GfxFallback => {
                let (vs, ps, expect_aux): (&[u8], Option<&[u8]>, u64) = match (e.layout_hash, e.stage) {
                    (h, PsoStage::GfxFast) if h == lh1 => (&fast_vs, Some(&ps_dxbc), aux1),
                    (h, PsoStage::GfxFallback) if h == lh1 => (&fb_vs, Some(&ps_dxbc), aux1),
                    (h, PsoStage::GfxFallback) if h == lh2 => (&ms2_vs, None, aux2),
                    other => panic!("unexpected gfx entry {other:?}"),
                };
                assert_eq!(e.aux_hash, expect_aux);
                let mut stream = AlignedStreamBuf::from_bytes_aligned(&gfx_state).unwrap();
                stream.append_empty_input_layout();
                stream.append(
                    D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_ROOT_SIGNATURE,
                    min_rs.as_ptr() as *mut c_void,
                );
                if let Some(pb) = ps {
                    stream.append(
                        D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_PS,
                        D3D12ShaderBytecode {
                            p_shader_bytecode: pb.as_ptr() as *const c_void,
                            bytecode_length: pb.len(),
                        },
                    );
                }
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
                stream.append(
                    D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_CACHED_PSO,
                    D3D12CachedPipelineState {
                        p_cached_blob: e.blob.as_ptr() as *const c_void,
                        cached_blob_size_in_bytes: e.blob.len(),
                    },
                );
                let desc = stream.as_mut_stream_desc();
                let mut out: *mut c_void = ptr::null_mut();
                // SAFETY: `dev2`, aligned `stream`, `vs`, `ps`, and `e.blob` remain valid.
                let hr = unsafe {
                    ((*(*dev2.as_ptr()).vtbl).create_pipeline_state)(
                        dev2.as_ptr(),
                        &desc,
                        &IID_ID3D12_PIPELINE_STATE,
                        &mut out,
                    )
                };
                assert!(hr >= 0, "pso_cache gfx blob rejected for {:?}: hr=0x{:08x}", e.stage, hr as u32);
                // SAFETY: `CreatePipelineState` succeeded with `IID_ID3D12_PIPELINE_STATE`.
                let _p = unsafe { ComPtr::from_raw(out as *mut ID3D12PipelineState) }.unwrap();
                cache_reloaded += 1;
            }
            PsoStage::GfxTier0 => panic!("unexpected GfxTier0 entry in synthetic bundle cache"),
        }
    }
    assert_eq!(cache_reloaded, 7, "expected 7/7 pso_cache.bin v2 blobs reloaded");

    // 2. Verify pipeline_lib.bin MHPL v1 reload via ID3D12Device1::CreatePipelineLibrary (0 rejected).
    let pl_file =
        PipelineLibFile::load_file(&pipe_lib_path, luid, dv, CONVERT_ABI_CURRENT)
            .expect("load pipeline_lib.bin MHPL v1");
    assert_eq!(pl_file.entry_count, 7);
    let mut pl_raw: *mut c_void = ptr::null_mut();
    // SAFETY: `dev1` is valid and `pl_file.blob` remains live for `CreatePipelineLibrary`.
    let hr = unsafe {
        ((*(*dev1.as_ptr()).vtbl).create_pipeline_library)(
            dev1.as_ptr(),
            pl_file.blob.as_ptr() as *const c_void,
            pl_file.blob.len(),
            &IID_ID3D12_PIPELINE_LIBRARY1,
            &mut pl_raw,
        )
    };
    assert!(hr >= 0, "CreatePipelineLibrary reload failed: 0x{:08x}", hr as u32);
    // SAFETY: `CreatePipelineLibrary` returned an owning `ID3D12PipelineLibrary1`.
    let pl = unsafe { ComPtr::from_raw(pl_raw as *mut ID3D12PipelineLibrary1) }.unwrap();

    let mut pl_reloaded = 0usize;
    for e in &cache.entries {
        let key = make_pipeline_key(e.layout_hash, e.stage as u32, e.bundle_crc32, e.aux_hash);
        let key_w: Vec<u16> = key.encode_utf16().chain(Some(0)).collect();
        match e.stage {
            PsoStage::CsFast | PsoStage::CsFallback | PsoStage::AsCs => {
                let cs: &[u8] = match (e.layout_hash, e.stage) {
                    (h, PsoStage::CsFast) if h == lh1 => &fast_cs,
                    (h, PsoStage::CsFallback) if h == lh1 => &fb_cs,
                    (h, PsoStage::CsFallback) if h == lh2 => &ms2_cs,
                    (h, PsoStage::AsCs) if h == lh2 => &as_cs,
                    _ => unreachable!(),
                };
                let desc = D3D12ComputePipelineStateDesc {
                    p_root_signature: min_rs.as_ptr() as *mut c_void,
                    cs: D3D12ShaderBytecode {
                        p_shader_bytecode: cs.as_ptr() as *const c_void,
                        bytecode_length: cs.len(),
                    },
                    node_mask: 0,
                    cached_pso: D3D12CachedPipelineState {
                        p_cached_blob: ptr::null(),
                        cached_blob_size_in_bytes: 0,
                    },
                    flags: D3D12_PIPELINE_STATE_FLAG_NONE,
                };
                let mut out: *mut c_void = ptr::null_mut();
                // SAFETY: `pl`, `key_w`, and `desc` remain valid during `LoadComputePipeline`.
                let lhr = unsafe {
                    ((*(*pl.as_ptr()).vtbl).base.load_compute_pipeline)(
                        pl.as_ptr() as *mut ID3D12PipelineLibrary,
                        key_w.as_ptr(),
                        &desc as *const _ as *const c_void,
                        &IID_ID3D12_PIPELINE_STATE,
                        &mut out,
                    )
                };
                assert!(
                    lhr >= 0,
                    "LoadComputePipeline rejected key '{key}': hr=0x{:08x}",
                    lhr as u32
                );
                // SAFETY: `LoadComputePipeline` succeeded with `IID_ID3D12_PIPELINE_STATE`.
                let _p = unsafe { ComPtr::from_raw(out as *mut ID3D12PipelineState) }.unwrap();
                pl_reloaded += 1;
            }
            PsoStage::GfxFast | PsoStage::GfxFallback => {
                let (vs, ps): (&[u8], Option<&[u8]>) = match (e.layout_hash, e.stage) {
                    (h, PsoStage::GfxFast) if h == lh1 => (&fast_vs, Some(&ps_dxbc)),
                    (h, PsoStage::GfxFallback) if h == lh1 => (&fb_vs, Some(&ps_dxbc)),
                    (h, PsoStage::GfxFallback) if h == lh2 => (&ms2_vs, None),
                    _ => unreachable!(),
                };
                let mut stream = AlignedStreamBuf::from_bytes_aligned(&gfx_state).unwrap();
                stream.append_empty_input_layout();
                stream.append(
                    D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_ROOT_SIGNATURE,
                    min_rs.as_ptr() as *mut c_void,
                );
                if let Some(pb) = ps {
                    stream.append(
                        D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_PS,
                        D3D12ShaderBytecode {
                            p_shader_bytecode: pb.as_ptr() as *const c_void,
                            bytecode_length: pb.len(),
                        },
                    );
                }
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
                // SAFETY: `pl`, `key_w`, and aligned `desc` remain valid during `LoadPipeline`.
                let lhr = unsafe {
                    ((*(*pl.as_ptr()).vtbl).load_pipeline)(
                        pl.as_ptr(),
                        key_w.as_ptr(),
                        &desc,
                        &IID_ID3D12_PIPELINE_STATE,
                        &mut out,
                    )
                };
                assert!(
                    lhr >= 0,
                    "LoadPipeline rejected key '{key}': hr=0x{:08x}",
                    lhr as u32
                );
                // SAFETY: `LoadPipeline` succeeded with `IID_ID3D12_PIPELINE_STATE`.
                let _p = unsafe { ComPtr::from_raw(out as *mut ID3D12PipelineState) }.unwrap();
                pl_reloaded += 1;
            }
            PsoStage::GfxTier0 => panic!("unexpected GfxTier0 entry in synthetic pipeline lib"),
        }
    }
    assert_eq!(pl_reloaded, 7, "expected 7/7 pipeline_lib.bin MHPL v1 pipelines reloaded");
    eprintln!(
        "GPU warm ok: adapter='{}' commit={} pso_cache_entries={} pipeline_lib_bytes={} reloaded={}/{}",
        wr.adapter, wr.commit_status, wr.pso_cache_entries, wr.pipeline_lib_bytes, cache_reloaded, pl_reloaded
    );

    drop(pl);
    // Hotfix v0.10.5 (Bloque 1): `pl_file.blob` stays alive until after the
    // `ID3D12PipelineLibrary1` created from it has been released (the driver
    // keeps a raw pointer into the blob for the library lifetime).
    drop(pl_file);
    drop(min_rs);
    drop(dev2);
    drop(dev1);
    drop(dev);
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn cli_target_exe_staging_and_prepare_error() {
    let bin = Path::new(env!("CARGO_BIN_EXE_mesh_warmer"));
    let root = temp_dir("cli_bin");
    let log_dir = root.join("logs");
    let cache_root = root.join("cache").join("translated");
    let reg_path = log_dir.join("mesh_registry.bin");
    let report_path = log_dir.join("warmer_report.json");
    fs::create_dir_all(&log_dir).unwrap();
    fs::create_dir_all(&cache_root).unwrap();
    let empty_reg = RegistryTable::build_bytes(&[]).unwrap();
    fs::write(&reg_path, empty_reg).unwrap();

    // --target-exe staging test (dry-run).
    let out = Command::new(bin)
        .args([
            "--target-exe",
            "FakeGameWarmTest.exe",
            "--registry",
            &reg_path.to_string_lossy(),
            "--cache",
            &cache_root.to_string_lossy(),
            "--log-dir",
            &log_dir.to_string_lossy(),
            "--report",
            &report_path.to_string_lossy(),
            "--jobs",
            "2",
            "--dry-run",
            "--quiet",
        ])
        .output()
        .expect("spawn mesh_warmer.exe");
    assert_eq!(out.status.code(), Some(0), "stderr={}", String::from_utf8_lossy(&out.stderr));
    let report_text = fs::read_to_string(&report_path).unwrap();
    assert!(
        report_text.contains("\"exe_name\":\"FakeGameWarmTest.exe\""),
        "staged child should run with target exe name; report={report_text}"
    );
    let stage_dir = bin.parent().unwrap().join("warmer_stage");
    assert!(
        !stage_dir.exists(),
        "warmer_stage should be cleaned up after exit: {}",
        stage_dir.display()
    );

    // --prepare with missing capture.jsonl returns explicit error (exit code 1).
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
            &report_path.to_string_lossy(),
        ])
        .output()
        .expect("spawn mesh_warmer.exe --prepare");
    assert_eq!(prep.status.code(), Some(1));
    let prep_report = fs::read_to_string(&report_path).unwrap();
    assert!(
        prep_report.contains("\"fatal_error\":\"capture_missing\""),
        "unexpected report: {prep_report}"
    );

    // --prepare with corrupt line / missing sidecar returns deterministic exit code 3.
    let bad_capture = concat!(
        "not json at all\n",
        "{\"type\":\"pso\",\"ms_hash\":\"deadbeefcafebabe\",\"ps_hash\":\"\",\"as_hash\":\"\",\"root_sig_hash\":\"0000000000000000\"}\n"
    );
    fs::write(log_dir.join("capture.jsonl"), bad_capture).unwrap();
    let prep_bad = Command::new(bin)
        .args([
            "--prepare",
            "--registry",
            &reg_path.to_string_lossy(),
            "--cache",
            &cache_root.to_string_lossy(),
            "--log-dir",
            &log_dir.to_string_lossy(),
            "--report",
            &report_path.to_string_lossy(),
        ])
        .output()
        .expect("spawn mesh_warmer.exe --prepare (corrupt)");
    assert_eq!(prep_bad.status.code(), Some(3));
    let bad_report = fs::read_to_string(&report_path).unwrap();
    assert!(
        bad_report.contains("\"prepare_failed\":2"),
        "unexpected bad report: {bad_report}"
    );

    let _ = fs::remove_dir_all(&root);
}

#[test]
fn prepare_from_capture_and_warm_on_gpu() {
    let Ok(dxc) = DxcSession::discover() else {
        eprintln!("skip prepare_from_capture_and_warm_on_gpu: dxcompiler.dll not available");
        return;
    };
    let bin = Path::new(env!("CARGO_BIN_EXE_mesh_warmer"));
    let root = temp_dir("prepare_e2e");
    let log_dir = root.join("logs");
    let shaders_dir = log_dir.join("shaders");
    let rs_dir = log_dir.join("rs");
    let cache_root = root.join("cache").join("translated");
    let reg_path = log_dir.join("mesh_registry.bin");
    let report_path = log_dir.join("warmer_report.json");
    let pso_cache_path = root.join("cache").join("pso_cache.bin");
    let pipeline_lib_path = root.join("cache").join("pipeline_lib.bin");
    fs::create_dir_all(&shaders_dir).unwrap();
    fs::create_dir_all(&rs_dir).unwrap();
    fs::create_dir_all(&cache_root).unwrap();

    let ms_dxil = dxc.compile_hlsl(SYNTH_MS, "ms_6_5", "main").expect("compile SYNTH_MS");
    let ps_dxil = dxc.compile_hlsl(SYNTH_PS, "ps_6_5", "main").expect("compile SYNTH_PS");
    let rs_bytes = serialize_minimal_rs(&RealD3D12::load(ptr::null_mut()).expect("load d3d12"))
        .expect("serialize rs");
    let ms_hash = sha256_u64(&ms_dxil);
    let ps_hash = sha256_u64(&ps_dxil);
    let rs_hash = sha256_u64(&rs_bytes);

    let ms_meta = mh_dxil::extract_ms_meta_from_dxbc(&ms_dxil).expect("extract ms meta");
    let layout_hash = compute_layout_hash(&LayoutKey {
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
        output_topology: ms_meta.output_topology,
        policy: 0,
    })
    .expect("layout_hash");

    // Write sidecars matching proxy capture format.
    fs::write(shaders_dir.join(format!("{ms_hash:016x}.ms.dxil")), &ms_dxil).unwrap();
    fs::write(shaders_dir.join(format!("{ps_hash:016x}.ps.dxil")), &ps_dxil).unwrap();
    fs::write(rs_dir.join(format!("{rs_hash:016x}.orig.bin")), &rs_bytes).unwrap();
    let capture_line = format!(
        "{{\"type\":\"pso\",\"layout_hash\":\"{layout_hash:016x}\",\"ms_hash\":\"{ms_hash:016x}\",\"ps_hash\":\"{ps_hash:016x}\",\"as_hash\":\"\",\"root_sig_hash\":\"{rs_hash:016x}\",\"has_as\":false,\"is_line\":false,\"ok\":true}}\n"
    );
    fs::write(log_dir.join("capture.jsonl"), capture_line).unwrap();

    // Write minimal ABI 11 registry containing this layout_hash.
    let mut entry = MregEntry {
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
    entry.geometry.numthreads_x = ms_meta.numthreads_x;
    entry.geometry.numthreads_y = ms_meta.numthreads_y;
    entry.geometry.numthreads_z = ms_meta.numthreads_z;
    entry.geometry.shader_max_verts = ms_meta.shader_max_verts;
    entry.geometry.shader_max_prims = ms_meta.shader_max_prims;
    entry.geometry.output_topology = ms_meta.output_topology;
    entry.geometry.index_size = 4;
    entry.geometry.unique_vertex_index_size = 4;
    entry.classify.classification = MregClassification::StaticFastPath as u32;
    entry.classify.convert_abi = CONVERT_ABI_CURRENT;
    let reg_bytes = RegistryTable::build_bytes(&[RegistryEntrySpec::new(entry)]).unwrap();
    fs::write(&reg_path, reg_bytes).unwrap();

    // 1. Run `mesh_warmer.exe --prepare`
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
            &report_path.to_string_lossy(),
        ])
        .output()
        .expect("spawn mesh_warmer.exe --prepare (valid)");
    assert_eq!(
        prep.status.code(),
        Some(0),
        "stdout={} stderr={}",
        String::from_utf8_lossy(&prep.stdout),
        String::from_utf8_lossy(&prep.stderr)
    );
    let prep_report = fs::read_to_string(&report_path).unwrap();
    assert!(
        prep_report.contains("\"prepare_converted\":1")
            && prep_report.contains("\"prepare_failed\":0"),
        "unexpected prepare report: {prep_report}"
    );
    let loaded = load_bundle(&cache_root, layout_hash).expect("prepared bundle must be valid");
    assert!(!loaded.fallback_cs.is_empty() && !loaded.fallback_vs.is_empty());

    // 2. Run `mesh_warmer.exe` to compile pso_cache.bin v2 + pipeline_lib.bin (MHPL v1)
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
            &pipeline_lib_path.to_string_lossy(),
            "--report",
            &report_path.to_string_lossy(),
        ])
        .output()
        .expect("spawn mesh_warmer.exe (warm after prepare)");
    assert_eq!(
        warm.status.code(),
        Some(0),
        "stdout={} stderr={}",
        String::from_utf8_lossy(&warm.stdout),
        String::from_utf8_lossy(&warm.stderr)
    );
    let warm_report = fs::read_to_string(&report_path).unwrap();
    assert!(
        warm_report.contains("\"psos_failed\":0")
            && warm_report.contains("\"pso_cache_written\":true")
            && warm_report.contains("\"pipeline_lib_written\":true"),
        "unexpected warm report: {warm_report}"
    );
    assert!(pso_cache_path.is_file());
    assert!(pipeline_lib_path.is_file());

    let _ = fs::remove_dir_all(&root);
}
