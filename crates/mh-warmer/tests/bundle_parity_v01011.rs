//! No-GPU integration tests for hotfix v0.10.11 B1 parity fix:
//! LINE / MS without compressible attributes with `PACKED_ATTR=on` must write
//! canonical `_np` bundles, load from cache on the next call (without
//! reconversion), and be accepted by the warmer; compressible MS produces two
//! distinct parity dirs for `PACKED_ATTR=on/off`; legacy `<layout16>`
//! non-packed bundles stay readable with `req=true` and regenerate into `_np`
//! for `req=false`; packed meta is rejected for `req=false`; tampered CRCs fail
//! closed. DXC is required for the conversion round-trip (skipped gracefully
//! when `dxcompiler.dll` is unavailable, same as other compiler tests).

use std::fs;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use mh_abi::hash::{compute_layout_hash, sha256_u64, LayoutKey, LAYOUT_POLICY_NEEDS_LOWER16};
use mh_abi::registry::{RegistryTable, CONVERT_ABI_CURRENT};
use mh_d3d12_raw::DxcSession;
use mh_dxil::meta::{extract_ms_meta_from_dxbc, MsMeta, VARIANT_FLAG_PACKED_ATTR};
use mh_emu::cache::{
    bundle_dir_for_parity, convert_or_load_bundle, ConvertBundleRequest,
};
use mh_warmer::bundle::{load_bundle_from_dir, load_bundle_with_parity};
use mh_warmer::logic::discover_bundles;
use mh_warmer::prepare::run_prepare;

const MS_LINE: &str = r#"
struct VSOut { float4 pos : SV_Position; float3 nrm : NORMAL; };
[numthreads(32, 1, 1)]
[outputtopology("line")]
void main(uint gtid : SV_GroupThreadID, uint gid : SV_GroupID,
          out vertices VSOut verts[8], out indices uint2 lines[12])
{
    SetMeshOutputCounts(8, 12);
    if (gtid < 8) {
        VSOut v;
        v.pos = float4(gtid * 0.1, 0.0, 0.5, 1.0);
        v.nrm = float3(0.0, 0.0, 1.0);
        verts[gtid] = v;
    }
    if (gtid < 12) {
        lines[gtid] = uint2(gtid % 8, (gtid + 1) % 8);
    }
}
"#;

/// Only SV_Position output: no compressible attribute -> packed-attribute
/// layout is impossible even with PACKED_ATTR=on.
const MS_NO_COMPRESS: &str = r#"
struct VSOut { float4 pos : SV_Position; };
[numthreads(32, 1, 1)]
[outputtopology("triangle")]
void main(uint gtid : SV_GroupThreadID, uint gid : SV_GroupID,
          out vertices VSOut verts[8], out indices uint3 tris[12])
{
    SetMeshOutputCounts(8, 12);
    if (gtid < 8) {
        VSOut v;
        v.pos = float4(gtid * 0.1, 0.0, 0.5, 1.0);
        verts[gtid] = v;
    }
    if (gtid < 12) {
        tris[gtid] = uint3(0, 1, 2);
    }
}
"#;

/// Triangle MS with a compressible NORMAL output kept by the pixel shader:
/// PACKED_ATTR=on produces packed meta; off produces non-packed meta.
const MS_COMPRESSIBLE: &str = r#"
struct VSOut { float4 pos : SV_Position; float3 nrm : NORMAL; };
[numthreads(32, 1, 1)]
[outputtopology("triangle")]
void main(uint gtid : SV_GroupThreadID, uint gid : SV_GroupID,
          out vertices VSOut verts[8], out indices uint3 tris[12])
{
    SetMeshOutputCounts(8, 12);
    if (gtid < 8) {
        VSOut v;
        v.pos = float4(gtid * 0.1, 0.0, 0.5, 1.0);
        v.nrm = float3(0.0, 0.0, 1.0);
        verts[gtid] = v;
    }
    if (gtid < 12) {
        tris[gtid] = uint3(0, 1, 2);
    }
}
"#;

const PS_POS: &str = r#"
struct PSIn { float4 pos : SV_Position; };
float4 main(PSIn i) : SV_Target { return float4(i.pos.xy, 0.0, 1.0); }
"#;

const PS_NORMAL: &str = r#"
struct PSIn { float4 pos : SV_Position; float3 nrm : NORMAL; };
float4 main(PSIn i) : SV_Target { return float4(i.nrm, 1.0); }
"#;

fn temp_dir(tag: &str) -> PathBuf {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let p = std::env::temp_dir().join(format!(
        "mh_parity_v01011_{tag}_{}_{}",
        std::process::id(),
        nanos
    ));
    let _ = fs::remove_dir_all(&p);
    fs::create_dir_all(&p).unwrap();
    p
}

struct ShaderCase {
    ms: Vec<u8>,
    ps: Vec<u8>,
    ms_meta: MsMeta,
    ms_hash: u64,
    ps_hash: u64,
}

impl ShaderCase {
    fn new(dxc: &DxcSession, ms_hlsl: &str, ps_hlsl: &str) -> Self {
        let ms = dxc
            .compile_hlsl(ms_hlsl, "ms_6_5", "main")
            .expect("compile MS");
        let ps = dxc
            .compile_hlsl(ps_hlsl, "ps_6_5", "main")
            .expect("compile PS");
        let ms_meta = extract_ms_meta_from_dxbc(&ms).expect("extract MS meta");
        Self {
            ms_hash: sha256_u64(&ms),
            ps_hash: sha256_u64(&ps),
            ms,
            ps,
            ms_meta,
        }
    }

    fn layout(&self, root_sig_hash: u64) -> u64 {
        let needs16 = if self.ms_meta.parsed {
            self.ms_meta.needs_lower16
        } else {
            false
        };
        let key = LayoutKey {
            layout_version: 1,
            convert_abi: CONVERT_ABI_CURRENT,
            dxil_ms_hash: self.ms_hash,
            dxil_ps_hash: self.ps_hash,
            dxil_as_hash: 0,
            root_sig_hash,
            numthreads_x: self.ms_meta.numthreads_x,
            numthreads_y: self.ms_meta.numthreads_y,
            numthreads_z: self.ms_meta.numthreads_z,
            shader_max_verts: self.ms_meta.shader_max_verts,
            shader_max_prims: self.ms_meta.shader_max_prims,
            output_topology: if self.ms_meta.parsed {
                self.ms_meta.output_topology
            } else {
                3
            },
            policy: if needs16 {
                LAYOUT_POLICY_NEEDS_LOWER16
            } else {
                0
            },
        };
        compute_layout_hash(&key).expect("layout hash")
    }

    fn request(&self, layout: u64, packed: bool) -> ConvertBundleRequest<'_> {
        ConvertBundleRequest {
            ms_bytes: &self.ms,
            ps_bytes: &self.ps,
            as_bytes: &[],
            ms_meta: self.ms_meta,
            layout_hash: layout,
            mesh_group_id: 0x4242,
            ms_hash64: self.ms_hash,
            ps_hash64: self.ps_hash,
            as_hash64: 0,
            root_sig_hash64: 0x0000_0000_0000_00BB,
            allow_fast: false,
            force_fallback: true,
            trust_asset_finite: false,
            packed_attr: packed,
        }
    }
}

fn meta_flag_packed(conv: &mh_emu::cache::TranslatedBundle) -> bool {
    (conv.meta.fallback.flags & VARIANT_FLAG_PACKED_ATTR) != 0
}

fn dir_ends_with(dir: &Path, suffix: &str) -> bool {
    dir.file_name()
        .and_then(|n| n.to_str())
        .is_some_and(|n| n.ends_with(suffix))
}

fn assert_runtime_np_canonical(
    cache_root: &Path,
    case: &ShaderCase,
    layout: u64,
    tag: &str,
) {
    let req_on = case.request(layout, true);
    let first = convert_or_load_bundle(&req_on);
    assert!(first.ok, "{tag}: convert failed: {}", first.reason);
    assert!(!first.from_cache, "{tag}: first call must convert");
    assert!(
        !meta_flag_packed(&first),
        "{tag}: effective meta must be non-packed"
    );
    let expected_dir = bundle_dir_for_parity(cache_root, layout, false);
    assert_eq!(first.bundle_dir, expected_dir, "{tag}: canonical _np dir");
    assert!(dir_ends_with(&first.bundle_dir, "_np"));
    assert!(expected_dir.join("meta.bin").is_file());
    let packed_dir = bundle_dir_for_parity(cache_root, layout, true);
    assert!(
        !packed_dir.join("meta.bin").is_file(),
        "{tag}: packed dir must not be written for non-packed effective layout"
    );

    // Second call (still PACKED_ATTR requested) reuses cached `_np` bundle.
    let second = convert_or_load_bundle(&req_on);
    assert!(second.ok && second.from_cache, "{tag}: second call must be cache hit");
    assert_eq!(second.bundle_dir, expected_dir);
    assert!(!meta_flag_packed(&second));

    // Warmer request-aware loader and discovery validation accept the bundle.
    let loaded = load_bundle_with_parity(cache_root, layout, true)
        .unwrap_or_else(|e| panic!("{tag}: load_bundle_with_parity(true): {e}"));
    assert_eq!(loaded.dir, expected_dir);
    assert!(!meta_flag_packed_bundle(&loaded));
    let discovered = discover_bundles(&cache_root.to_string_lossy(), CONVERT_ABI_CURRENT);
    let d = discovered
        .iter()
        .find(|d| d.layout_hash == layout)
        .unwrap_or_else(|| panic!("{tag}: bundle not discovered"));
    assert!(!d.packed_attr, "{tag}: discovered dir must be _np");
    load_bundle_from_dir(&d.dir_path, d.layout_hash, Some(d.packed_attr))
        .unwrap_or_else(|e| panic!("{tag}: warmer discovery validation failed: {e}"));
}

fn meta_flag_packed_bundle(b: &mh_warmer::bundle::LoadedBundle) -> bool {
    (b.meta.fallback.flags & VARIANT_FLAG_PACKED_ATTR) != 0
}

#[test]
fn bundle_parity_roundtrip_line_no_compressible_compressible_and_legacy() {
    let Ok(dxc) = DxcSession::discover() else {
        eprintln!("skipping bundle_parity_v01011: dxcompiler.dll unavailable");
        return;
    };
    let root = temp_dir("roundtrip");
    let rt_cache = root.join("rt_cache");
    let rt_logs = root.join("rt_logs");
    fs::create_dir_all(&rt_cache).unwrap();
    fs::create_dir_all(&rt_logs).unwrap();
    std::env::set_var("MESH_HYBRID_CACHE_DIR", &rt_cache);
    std::env::set_var("MESH_HYBRID_LOG_DIR", &rt_logs);
    std::env::set_var("MESH_HYBRID_CAPTURE", "0");
    mh_emu::init(rt_logs.clone(), rt_logs.clone(), rt_logs.clone());

    let line = ShaderCase::new(&dxc, MS_LINE, PS_NORMAL);
    let no_compress = ShaderCase::new(&dxc, MS_NO_COMPRESS, PS_POS);
    let compressible = ShaderCase::new(&dxc, MS_COMPRESSIBLE, PS_NORMAL);

    // (a) MS LINE with PACKED_ATTR=on -> effective non-packed, canonical `_np`.
    let line_root = 0x0000_0000_0000_00B1;
    let line_layout = line.layout(line_root);
    assert_runtime_np_canonical(&rt_cache, &line, line_layout, "LINE");

    // (b) MS without compressible attributes with PACKED_ATTR=on -> `_np`.
    let no_comp_root = 0x0000_0000_0000_00B2;
    let no_comp_layout = no_compress.layout(no_comp_root);
    assert_runtime_np_canonical(&rt_cache, &no_compress, no_comp_layout, "no-compress");

    // (c) Compressible MS: PACKED_ATTR=on -> `<layout16>` packed; off -> `_np`;
    // both dirs coexist and load with their respective requests.
    let comp_root = 0x0000_0000_0000_00B3;
    let comp_layout = compressible.layout(comp_root);
    let req_p = compressible.request(comp_layout, true);
    let p_first = convert_or_load_bundle(&req_p);
    assert!(p_first.ok && !p_first.from_cache, "{}", p_first.reason);
    assert!(meta_flag_packed(&p_first));
    let packed_dir = bundle_dir_for_parity(&rt_cache, comp_layout, true);
    let np_dir = bundle_dir_for_parity(&rt_cache, comp_layout, false);
    assert_eq!(p_first.bundle_dir, packed_dir);
    assert!(dir_ends_with(&p_first.bundle_dir, &format!("{comp_layout:016x}")));
    let p_second = convert_or_load_bundle(&req_p);
    assert!(p_second.ok && p_second.from_cache);
    assert_eq!(p_second.bundle_dir, packed_dir);

    // req=false must reject the packed bundle and generate canonical `_np`.
    assert!(
        load_bundle_with_parity(&rt_cache, comp_layout, false).is_err(),
        "packed-only cache must be rejected for PACKED_ATTR=off"
    );
    let req_np = compressible.request(comp_layout, false);
    let np_first = convert_or_load_bundle(&req_np);
    assert!(np_first.ok && !np_first.from_cache, "{}", np_first.reason);
    assert!(!meta_flag_packed(&np_first));
    assert_eq!(np_first.bundle_dir, np_dir);
    assert_ne!(packed_dir, np_dir);
    assert!(packed_dir.join("meta.bin").is_file());
    assert!(np_dir.join("meta.bin").is_file());
    let np_second = convert_or_load_bundle(&req_np);
    assert!(np_second.ok && np_second.from_cache);
    assert_eq!(np_second.bundle_dir, np_dir);
    assert_eq!(
        load_bundle_with_parity(&rt_cache, comp_layout, true)
            .unwrap()
            .dir,
        packed_dir
    );
    assert_eq!(
        load_bundle_with_parity(&rt_cache, comp_layout, false)
            .unwrap()
            .dir,
        np_dir
    );

    // (d) Legacy `<layout16>` containing non-packed meta (LINE evidence):
    // accepted with req=true; with req=false it is not resolved and canonical
    // `_np` is regenerated.
    let legacy_root = 0x0000_0000_0000_00B4;
    let legacy_layout = line.layout(legacy_root);
    assert_runtime_np_canonical(&rt_cache, &line, legacy_layout, "legacy-setup");
    let legacy_np_dir = bundle_dir_for_parity(&rt_cache, legacy_layout, false);
    let legacy_packed_dir = bundle_dir_for_parity(&rt_cache, legacy_layout, true);
    assert!(!legacy_packed_dir.exists());
    fs::rename(&legacy_np_dir, &legacy_packed_dir).unwrap();
    let legacy_req_on = line.request(legacy_layout, true);
    let legacy_hit = convert_or_load_bundle(&legacy_req_on);
    assert!(legacy_hit.ok && legacy_hit.from_cache, "legacy req=true must load");
    assert_eq!(legacy_hit.bundle_dir, legacy_packed_dir);
    assert!(!meta_flag_packed(&legacy_hit));
    let legacy_req_off = line.request(legacy_layout, false);
    let regenerated = convert_or_load_bundle(&legacy_req_off);
    assert!(
        regenerated.ok && !regenerated.from_cache,
        "legacy <layout16> must be regenerated for req=false"
    );
    assert_eq!(regenerated.bundle_dir, legacy_np_dir);
    assert!(legacy_packed_dir.join("meta.bin").is_file());
    assert!(legacy_np_dir.join("meta.bin").is_file());
    let legacy_req_off_again = convert_or_load_bundle(&legacy_req_off);
    assert!(legacy_req_off_again.ok && legacy_req_off_again.from_cache);
    assert_eq!(legacy_req_off_again.bundle_dir, legacy_np_dir);
    // With both present, requested=true prefers canonical `_np` over legacy.
    let prefer_canon = load_bundle_with_parity(&rt_cache, legacy_layout, true).unwrap();
    assert_eq!(prefer_canon.dir, legacy_np_dir);

    // (e) Packed bundle with req=false: fresh layout, packed created first.
    let packed_only_root = 0x0000_0000_0000_00B5;
    let packed_only_layout = compressible.layout(packed_only_root);
    let po_on = compressible.request(packed_only_layout, true);
    let po_first = convert_or_load_bundle(&po_on);
    assert!(po_first.ok && !po_first.from_cache);
    assert_eq!(
        po_first.bundle_dir,
        bundle_dir_for_parity(&rt_cache, packed_only_layout, true)
    );
    let po_off = compressible.request(packed_only_layout, false);
    let po_off_first = convert_or_load_bundle(&po_off);
    assert!(
        po_off_first.ok && !po_off_first.from_cache,
        "packed bundle must not satisfy req=false"
    );
    assert_eq!(
        po_off_first.bundle_dir,
        bundle_dir_for_parity(&rt_cache, packed_only_layout, false)
    );

    // (f) Tampered artifact CRC must fail closed in warmer and runtime.
    let tamper_root = 0x0000_0000_0000_00B6;
    let tamper_layout = compressible.layout(tamper_root);
    let tamper_req = compressible.request(tamper_layout, true);
    let tamper_first = convert_or_load_bundle(&tamper_req);
    assert!(tamper_first.ok && !tamper_first.from_cache);
    let tamper_dir = bundle_dir_for_parity(&rt_cache, tamper_layout, true);
    let mut vs = fs::read(tamper_dir.join("fallback_vs.dxil")).unwrap();
    vs[0] ^= 0xFF;
    fs::write(tamper_dir.join("fallback_vs.dxil"), &vs).unwrap();
    assert!(
        load_bundle_with_parity(&rt_cache, tamper_layout, true).is_err(),
        "warmer must reject tampered artifact CRC"
    );
    let tamper_reconv = convert_or_load_bundle(&tamper_req);
    assert!(
        tamper_reconv.ok && !tamper_reconv.from_cache,
        "runtime must reject tampered bundle and reconvert"
    );

    // Warmer `--prepare` round-trip: LINE and no-compressible write canonical
    // `_np` with PACKED_ATTR=on; second run skips reconversion; compressible
    // first writes `<layout16>` with on, then `_np` with off.
    let prep_cache = root.join("prep_cache");
    let prep_logs = root.join("prep_logs");
    let prep_shaders = prep_logs.join("shaders");
    fs::create_dir_all(&prep_shaders).unwrap();
    fs::create_dir_all(prep_cache.join(format!("v{CONVERT_ABI_CURRENT}"))).unwrap();
    fs::create_dir_all(prep_logs.join("failed")).unwrap();
    let prep_root_hash = 0x0000_0000_0000_00BBu64;
    let prep_root_hex = format!("{prep_root_hash:016x}");
    let mut capture_lines = Vec::new();
    for (case, ms_hex, ps_hex) in [
        (&line, format!("{:016x}", line.ms_hash), format!("{:016x}", line.ps_hash)),
        (
            &no_compress,
            format!("{:016x}", no_compress.ms_hash),
            format!("{:016x}", no_compress.ps_hash),
        ),
        (
            &compressible,
            format!("{:016x}", compressible.ms_hash),
            format!("{:016x}", compressible.ps_hash),
        ),
    ] {
        fs::write(prep_shaders.join(format!("{ms_hex}.ms.dxil")), &case.ms).unwrap();
        fs::write(prep_shaders.join(format!("{ps_hex}.ps.dxil")), &case.ps).unwrap();
        capture_lines.push(format!(
            r#"{{"type":"pso","ms_hash":"{ms_hex}","ps_hash":"{ps_hex}","as_hash":"","root_sig_hash":"{prep_root_hex}"}}"#
        ));
    }
    fs::write(prep_logs.join("capture.jsonl"), capture_lines.join("\n")).unwrap();
    let reg_bytes = RegistryTable::build_bytes(&[]).expect("empty registry");
    let table = RegistryTable::from_bytes(&reg_bytes).expect("parse empty registry");
    let prep_line_layout = line.layout(prep_root_hash);
    let prep_no_comp_layout = no_compress.layout(prep_root_hash);
    let prep_comp_layout = compressible.layout(prep_root_hash);

    std::env::set_var("MESH_HYBRID_PACKED_ATTR", "on");
    let on_out = run_prepare(
        &prep_logs,
        &prep_cache,
        &prep_logs.join("failed"),
        &[],
        &table,
    );
    assert_eq!(on_out.exit_code, 0, "prepare(on) fatal: {}", on_out.fatal_error);
    assert_eq!(on_out.failed, 0, "prepare(on) failures: {:?}", on_out.failed_entries);
    assert_eq!(on_out.converted, 3, "prepare(on) converted");
    let prep_line_dir = bundle_dir_for_parity(&prep_cache, prep_line_layout, false);
    let prep_no_comp_dir = bundle_dir_for_parity(&prep_cache, prep_no_comp_layout, false);
    let prep_comp_packed = bundle_dir_for_parity(&prep_cache, prep_comp_layout, true);
    let prep_comp_np = bundle_dir_for_parity(&prep_cache, prep_comp_layout, false);
    assert!(prep_line_dir.join("meta.bin").is_file());
    assert!(!bundle_dir_for_parity(&prep_cache, prep_line_layout, true).join("meta.bin").is_file());
    assert!(prep_no_comp_dir.join("meta.bin").is_file());
    assert!(!bundle_dir_for_parity(&prep_cache, prep_no_comp_layout, true).join("meta.bin").is_file());
    assert!(prep_comp_packed.join("meta.bin").is_file());
    assert!(!prep_comp_np.join("meta.bin").is_file());
    // Warmer validation of every discovered bundle (main.rs semantics).
    for d in discover_bundles(&prep_cache.to_string_lossy(), CONVERT_ABI_CURRENT) {
        load_bundle_from_dir(&d.dir_path, d.layout_hash, Some(d.packed_attr))
            .unwrap_or_else(|e| panic!("discovered {} invalid: {e}", d.dir_name));
    }

    // Second prepare with PACKED_ATTR=on: LINE/no-compress hit `_np`; compress
    // hits `<layout16>` -> no failures and the same cache is reused.
    let on_again = run_prepare(
        &prep_logs,
        &prep_cache,
        &prep_logs.join("failed"),
        &[],
        &table,
    );
    assert_eq!(on_again.exit_code, 0);
    assert_eq!(on_again.failed, 0);
    assert_eq!(on_again.converted, 3);

    // Prepare with PACKED_ATTR=off: LINE/no-compress still hit `_np`; the
    // compressible MS now creates `_np` alongside `<layout16>`.
    std::env::set_var("MESH_HYBRID_PACKED_ATTR", "off");
    let off_out = run_prepare(
        &prep_logs,
        &prep_cache,
        &prep_logs.join("failed"),
        &[],
        &table,
    );
    assert_eq!(off_out.exit_code, 0, "prepare(off) fatal: {}", off_out.fatal_error);
    assert_eq!(off_out.failed, 0, "prepare(off) failures: {:?}", off_out.failed_entries);
    assert_eq!(off_out.converted, 3);
    assert!(prep_comp_np.join("meta.bin").is_file());
    assert!(prep_comp_packed.join("meta.bin").is_file());
    let packed_meta = load_bundle_with_parity(&prep_cache, prep_comp_layout, true)
        .expect("packed bundle loads with on");
    assert!(meta_flag_packed_bundle(&packed_meta));
    let np_meta = load_bundle_with_parity(&prep_cache, prep_comp_layout, false)
        .expect("np bundle loads with off");
    assert!(!meta_flag_packed_bundle(&np_meta));
    assert_eq!(
        load_bundle_with_parity(&prep_cache, prep_line_layout, true)
            .expect("LINE bundle loads with on")
            .dir,
        prep_line_dir
    );
    assert_eq!(
        load_bundle_with_parity(&prep_cache, prep_no_comp_layout, true)
            .expect("no-compressible bundle loads with on")
            .dir,
        prep_no_comp_dir
    );

    std::env::remove_var("MESH_HYBRID_PACKED_ATTR");
    let _ = fs::remove_dir_all(&root);
}
