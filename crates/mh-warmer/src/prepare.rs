//! Offline capture preparation (`mesh_warmer --prepare`).
//!
//! Consumes `<log_dir>/capture.jsonl` and raw shader sidecars
//! (`<log_dir>/shaders/<hash16>.(ms|ps|as).dxil` plus fallback `shader_dirs`),
//! computes canonical ABI 11 `layout_hash` keys, deduplicates entries, and
//! emits translated bundles into
//! `<cache_root>/<DXIL_CODEGEN_REV>/<layout16>` (packed effective parity) or
//! `<cache_root>/<DXIL_CODEGEN_REV>/<layout16>_np` (non-packed effective
//! parity: `PACKED_ATTR=off`, LINE, or MS without compressible attributes)
//! atomically. The versioned subdirectory comes from `mh_abi::dxil_cache_dir`,
//! shared verbatim with `d3d12.dll`.
//!
//! Mirrors `refs/mesh-hybrid-cpp/src/dxil/dxil_converter.cpp::ConvertDumpDirectory`
//! and `refs/mesh-hybrid-cpp/src/warmer/main.cpp` (`--prepare`).

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};

use mh_abi::crc32::crc32_ieee;
use mh_abi::hash::{compute_layout_hash, sha256_u64, LayoutKey, LAYOUT_POLICY_NEEDS_LOWER16};
use mh_abi::pso_cache::write_atomic;
use mh_abi::registry::{is_fallback_required, MregFlags, RegistryTable, CONVERT_ABI_CURRENT};
use mh_d3d12_raw::DxcSession;
use mh_dxil::convert_as::convert_as_from_dxbc;
use mh_dxil::convert_ms::{convert_ms_from_dxbc, convert_ms_to_vs_from_dxbc, gen_vs, ConvertMsOptions};
use mh_dxil::convert_ms_to_pull_vs_from_dxbc;
use mh_dxil::dxbc::shader_needs_native16;
use mh_dxil::ir::{disassemble_dxbc_to_ll, lower_native16, parse_ps_inputs};
use mh_dxil::meta::{
    compute_bundle_crc_ex, extract_as_info_from_dxbc, extract_ms_meta_from_dxbc,
    set_tier0_vs_meta, should_prefer_direct_r16_with_mode, MetaFile, MsMeta, VariantMeta,
    K_DRAW_ARGS_OFFSET, K_MAX_FAST_GROUPS, K_META_HEADER_SIZE, K_META_MAGIC, K_META_VERSION,
    K_SCRATCH_CAP, K_TRASH_OFFSET, VARIANT_FLAG_AMPLIFICATION, VARIANT_FLAG_AVAILABLE,
    VARIANT_FLAG_COMPACTED, VARIANT_FLAG_INDEX_ONLY, VARIANT_FLAG_INDEX_R16,
    VARIANT_FLAG_NAN_FREE_FAST, VARIANT_FLAG_NAN_SANITIZED, VARIANT_FLAG_PACKED_ATTR,
};

use crate::bundle::{bundle_dir_with_parity, load_bundle_with_parity};
use crate::logic::{
    build_failure_json, failure_file_name, join_path, FailureRecord, ReportFailedEntry, HR_FAIL,
    HR_FILE_NOT_FOUND,
};

/// Result summary returned by [`run_prepare`].
#[derive(Clone, Debug, Default)]
pub struct PrepareOutcome {
    pub converted: u32,
    pub failed: u32,
    pub fatal: bool,
    pub fatal_error: String,
    pub fatal_hresult: i32,
    pub exit_code: i32,
    pub failed_entries: Vec<ReportFailedEntry>,
}

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
struct CaptureRec {
    ms_hex: String,
    ps_hex: String,
    as_hex: String,
    root_hex: String,
}

fn extract_json_string(line: &str, key: &str) -> Option<String> {
    let needle = format!("\"{key}\"");
    let mut search_from = 0usize;
    while let Some(rel) = line[search_from..].find(&needle) {
        let p = search_from + rel;
        let bytes = line.as_bytes();
        let mut i = p + needle.len();
        while i < bytes.len() && matches!(bytes[i], b' ' | b'\t') {
            i += 1;
        }
        if i >= bytes.len() || bytes[i] != b':' {
            search_from = p + needle.len();
            continue;
        }
        i += 1;
        while i < bytes.len() && matches!(bytes[i], b' ' | b'\t') {
            i += 1;
        }
        if i >= bytes.len() || bytes[i] != b'"' {
            return None;
        }
        i += 1;
        let mut out = String::new();
        while i < bytes.len() {
            let b = bytes[i];
            if b == b'"' {
                return Some(out);
            }
            if b == b'\\' && i + 1 < bytes.len() {
                i += 1;
                match bytes[i] {
                    b'"' => out.push('"'),
                    b'\\' => out.push('\\'),
                    b'/' => out.push('/'),
                    b'b' => out.push('\x08'),
                    b'f' => out.push('\x0c'),
                    b'n' => out.push('\n'),
                    b'r' => out.push('\r'),
                    b't' => out.push('\t'),
                    b'u' if i + 4 < bytes.len() => {
                        let hx = std::str::from_utf8(&bytes[i + 1..i + 5]).ok()?;
                        let code = u32::from_str_radix(hx, 16).ok()?;
                        if let Some(ch) = char::from_u32(code) {
                            out.push(ch);
                        }
                        i += 4;
                    }
                    other => out.push(other as char),
                }
            } else {
                // Preserve valid UTF-8 characters.
                let rest = &line[i..];
                let ch = rest.chars().next()?;
                out.push(ch);
                i += ch.len_utf8();
                continue;
            }
            i += 1;
        }
        return None;
    }
    None
}

fn parse_hex_u64(s: &str) -> u64 {
    let trimmed = s.trim();
    let hex = trimmed
        .strip_prefix("0x")
        .or_else(|| trimmed.strip_prefix("0X"))
        .unwrap_or(trimmed);
    if hex.is_empty() {
        return 0;
    }
    u64::from_str_radix(hex, 16).unwrap_or(0)
}

fn is_valid_hex_hash(s: &str) -> bool {
    !s.is_empty() && s.len() <= 16 && s.bytes().all(|b| b.is_ascii_hexdigit())
}

fn find_shader_file(search_dirs: &[PathBuf], hash_hex: &str, ext: &str) -> Option<Vec<u8>> {
    if hash_hex.is_empty() {
        return None;
    }
    let fname = format!("{}.{ext}", hash_hex.to_ascii_lowercase());
    for dir in search_dirs {
        let p = dir.join(&fname);
        if p.is_file() {
            if let Ok(bytes) = fs::read(&p) {
                if !bytes.is_empty() {
                    return Some(bytes);
                }
            }
        }
    }
    None
}

fn record_failure(
    failed_dir: &Path,
    out: &mut PrepareOutcome,
    rec: FailureRecord,
) {
    let fname = failure_file_name(rec.mesh_group_id, rec.ms_hash);
    let path = failed_dir.join(&fname);
    if let Some(parent) = path.parent() {
        let _ = fs::create_dir_all(parent);
    }
    let json = build_failure_json(&rec);
    let _ = fs::write(&path, json.as_bytes());
    out.failed_entries.push(ReportFailedEntry {
        mesh_group_id: rec.mesh_group_id,
        layout_hash: rec.layout_hash,
        root_sig_hash: rec.root_sig_hash,
        ms_hash: rec.ms_hash,
        ps_hash: rec.ps_hash,
        as_hash: rec.as_hash,
        flags: rec.flags,
        hresult: rec.hresult,
        stage: rec.stage,
        variant: rec.variant,
        ps_source: rec.ps_source,
        root_sig_source: rec.root_sig_source,
        reason: rec.reason,
        source: rec.source,
        file: join_path(&failed_dir.to_string_lossy(), &fname),
    });
    out.failed += 1;
}

fn fast_r16_mode_override() -> Option<String> {
    std::env::var("MESH_HYBRID_FAST_R16_MODE")
        .ok()
        .map(|s| s.trim().to_ascii_lowercase())
        .filter(|s| !s.is_empty())
}

/// Same env contract as runtime `mh_emu::logic::packed_attr_enabled_from_env`.
fn packed_attr_enabled() -> bool {
    match std::env::var("MESH_HYBRID_PACKED_ATTR") {
        Ok(raw) => {
            let t = raw.trim();
            if t.is_empty() {
                true
            } else {
                !(t.eq_ignore_ascii_case("off")
                    || t == "0"
                    || t.eq_ignore_ascii_case("false"))
            }
        }
        Err(_) => true,
    }
}

#[allow(clippy::too_many_arguments)]
fn convert_and_write_bundle(
    dxc: &DxcSession,
    cache_root: &Path,
    layout_hash: u64,
    mesh_group_id: u64,
    ms_bytes: &[u8],
    ps_bytes: &[u8],
    as_bytes: &[u8],
    ms_meta: &MsMeta,
    ms_hash64: u64,
    ps_hash64: u64,
    as_hash64: u64,
    root_sig_hash64: u64,
    allow_fast: bool,
    force_fallback: bool,
    trust_asset_finite: bool,
    packed_attr: bool,
) -> Result<(), String> {
    let ps_opt = (!ps_bytes.is_empty()).then_some(ps_bytes);
    let mut ps_ll_opt: Option<String> = None;
    let ps_inputs = if let Some(ps) = ps_opt {
        let ps_ll = disassemble_dxbc_to_ll(ps).map_err(|e| format!("ps_disasm_failed: {e}"))?;
        let inputs = parse_ps_inputs(&ps_ll).map_err(|e| format!("ps_inputs_failed: {e}"))?;
        ps_ll_opt = Some(ps_ll);
        Some(inputs)
    } else {
        None
    };

    let has_as = !as_bytes.is_empty();
    let mut as_cs = Vec::new();
    let mut as_payload_bytes = 0u32;
    if has_as {
        let as_info = extract_as_info_from_dxbc(as_bytes)
            .map_err(|e| format!("as_info_failed: {e}"))?;
        as_payload_bytes = as_info.payload_bytes;
    }

    let mut fb_opts = ConvertMsOptions::fallback(has_as, as_payload_bytes);
    fb_opts.packed_attr = packed_attr;
    let fb_res = convert_ms_from_dxbc(ms_bytes, ps_opt, &fb_opts)
        .map_err(|e| format!("fb_convert_ms_failed: {e}"))?;
    let fb_vs_ll = gen_vs(&fb_res.meta, &fb_res.outputs, ps_inputs.as_deref())
        .map_err(|e| format!("fb_gen_vs_failed: {e}"))?;
    let fallback_cs = dxc
        .assemble_and_validate(&fb_res.ll)
        .map_err(|e| format!("fb_cs_assemble_failed: {e}"))?;
    let mut fallback_vs = dxc
        .compile_hlsl(&fb_vs_ll, "vs_6_0", "main")
        .map_err(|e| format!("fb_vs_compile_failed: {e}"))?;
    // DXC may pack the FALLBACK VS outputs into registers different from the
    // PS input signature (ISG1); realign the VS signature metadata and
    // reassemble so PSO creation does not fail linkage (D3D12 id=660).
    if let Some(psi) = ps_inputs.as_deref() {
        let vs_ll = disassemble_dxbc_to_ll(&fallback_vs)
            .map_err(|e| format!("fb_vs_disasm_failed: {e}"))?;
        if let Some(aligned) = mh_dxil::align_vs_output_signature(&vs_ll, psi)
            .map_err(|e| format!("fb_vs_align_failed: {e}"))?
        {
            fallback_vs = dxc
                .assemble_and_validate(&aligned)
                .map_err(|e| format!("fb_vs_align_assemble_failed: {e}"))?;
        }
    }

    let mut meta = MetaFile {
        magic: K_META_MAGIC,
        version: K_META_VERSION,
        header_size: K_META_HEADER_SIZE as u16,
        convert_abi: CONVERT_ABI_CURRENT,
        reserved0: 0,
        layout_hash,
        mesh_group_id,
        dxil_ms_hash: ms_hash64,
        dxil_ps_hash: ps_hash64,
        dxil_as_hash: as_hash64,
        root_sig_hash: root_sig_hash64,
        fast: VariantMeta::default(),
        fallback: VariantMeta::default(),
        bundle_crc32: 0,
        reserved: [0; 3],
    };

    let effective_packed = fb_res.meta.packed_attr;
    let mut fb_flags = VARIANT_FLAG_AVAILABLE | VARIANT_FLAG_NAN_SANITIZED;
    if has_as {
        fb_flags |= VARIANT_FLAG_AMPLIFICATION;
    }
    if effective_packed {
        fb_flags |= VARIANT_FLAG_PACKED_ATTR;
    }
    if fb_res.meta.index_size == 2 {
        fb_flags |= VARIANT_FLAG_INDEX_R16;
    }
    meta.fallback = VariantMeta {
        max_verts: fb_res.meta.max_verts as u32,
        max_prims: fb_res.meta.max_prims as u32,
        vertex_bytes: fb_res.meta.vertex_bytes as u32,
        max_groups: fb_res.meta.max_groups as u32,
        idx_region: fb_res.meta.idx_region as u32,
        draw_args_offset: K_DRAW_ARGS_OFFSET,
        trash_offset: K_TRASH_OFFSET,
        numthreads_x: ms_meta.numthreads_x,
        numthreads_y: ms_meta.numthreads_y,
        numthreads_z: ms_meta.numthreads_z,
        index_size: fb_res.meta.index_size as u16,
        flags: fb_flags,
        cs_size: fallback_cs.len() as u32,
        vs_size: fallback_vs.len() as u32,
        cs_crc32: crc32_ieee(&fallback_cs),
        vs_crc32: crc32_ieee(&fallback_vs),
        reserved: [0; 2],
    };

    if has_as {
        let as_res = convert_as_from_dxbc(as_bytes, fb_res.meta.max_groups)
            .map_err(|e| format!("as_convert_failed: {e}"))?;
        as_cs = dxc
            .assemble_and_validate(&as_res.ll)
            .map_err(|e| format!("as_cs_assemble_failed: {e}"))?;
        let as_cs_crc = crc32_ieee(&as_cs);
        meta.reserved = [as_cs.len() as u32, as_cs_crc, as_res.payload_bytes];
    }

    let mut fast_cs = Vec::new();
    let mut fast_vs = Vec::new();
    let mut tier0_vs = Vec::new();
    let can_try_fast = allow_fast && !force_fallback && !has_as && ms_meta.output_topology == 3;
    if can_try_fast {
        // Disassemble MS once (with native16 lowering) for the FAST gates and
        // R16 heuristic, mirroring the reference C++ FAST path.
        let ms_ll = disassemble_dxbc_to_ll(ms_bytes)
            .ok()
            .and_then(|ll| lower_native16(&ll).ok());
        if let Some(ms_ll) = ms_ll.as_deref() {
            // Gate 1: C++ `VsModeBlocker` (wave/quad/barrier/groupshared/UAV
            // stores/per-primitive outputs/thread layout...).
            let blocked = !matches!(mh_dxil::vs_mode_blocker(ms_ll), Ok(None));
            // Gate 2: `SetMeshOutputCounts` can only exceed the declared
            // maximum when the prim count is not a literal <= bound.
            let declared_max_prims = i64::from(ms_meta.shader_max_prims);
            let bound_prims = declared_max_prims;
            let counts_exceed =
                mh_dxil::counts_can_exceed_prims(ms_ll, bound_prims, declared_max_prims);
            if !blocked && !counts_exceed {
                let sanitize_nan = !trust_asset_finite;
                // Gate 3: MS-as-VS must assemble and link against the PS.
                let mut vs_bin = Vec::new();
                if let Ok(fvs_res) = convert_ms_to_vs_from_dxbc(ms_bytes, sanitize_nan) {
                    if let Ok(vb) = dxc.assemble_and_validate(&fvs_res.ll) {
                        let linkage_ok = match ps_ll_opt.as_deref() {
                            None => true,
                            Some(ps_ll) => match dxc.disassemble(&vb) {
                                Ok(vs_ll) => matches!(
                                    mh_dxil::ir::check_linkage(&vs_ll, ps_ll),
                                    Ok(probs) if probs.is_empty()
                                ),
                                Err(_) => false,
                            },
                        };
                        if linkage_ok {
                            vs_bin = vb;
                        }
                    }
                }
                if !vs_bin.is_empty() {
                    // Gate 4: CS retry chain (preferred R16, other R16, R32
                    // legacy). `MESH_HYBRID_FAST_R16_MODE` feeds the heuristic.
                    let mode = fast_r16_mode_override();
                    let prefer_direct = should_prefer_direct_r16_with_mode(ms_ll, mode.as_deref());
                    let candidates = if prefer_direct {
                        [
                            ConvertMsOptions::fast_r16_direct(sanitize_nan),
                            ConvertMsOptions::fast_r16_compacted(sanitize_nan),
                            ConvertMsOptions::fast_r32_legacy(sanitize_nan),
                        ]
                    } else {
                        [
                            ConvertMsOptions::fast_r16_compacted(sanitize_nan),
                            ConvertMsOptions::fast_r16_direct(sanitize_nan),
                            ConvertMsOptions::fast_r32_legacy(sanitize_nan),
                        ]
                    };
                    for fast_opts in candidates {
                        let Ok(fcs_res) = convert_ms_from_dxbc(ms_bytes, ps_opt, &fast_opts)
                        else {
                            continue;
                        };
                        let Ok(cs_bin) = dxc.assemble_and_validate(&fcs_res.ll) else {
                            continue;
                        };
                        let mut f_flags = VARIANT_FLAG_AVAILABLE | VARIANT_FLAG_INDEX_ONLY;
                        if fcs_res.meta.index_size == 2 {
                            f_flags |= VARIANT_FLAG_INDEX_R16;
                        }
                        if fcs_res.meta.compacted {
                            f_flags |= VARIANT_FLAG_COMPACTED;
                        }
                        if sanitize_nan {
                            f_flags |= VARIANT_FLAG_NAN_SANITIZED;
                        } else {
                            f_flags |= VARIANT_FLAG_NAN_FREE_FAST;
                        }
                        let max_groups =
                            (fcs_res.meta.max_groups as u32).min(K_MAX_FAST_GROUPS);
                        let idx_bytes = u64::from(fcs_res.meta.max_prims as u32)
                            * 3
                            * u64::from(fcs_res.meta.index_size as u32);
                        let idx_region =
                            ((u64::from(max_groups) * idx_bytes + 255) & !255) as u32;
                        if idx_region <= K_SCRATCH_CAP {
                            meta.fast = VariantMeta {
                                max_verts: fcs_res.meta.max_verts as u32,
                                max_prims: fcs_res.meta.max_prims as u32,
                                vertex_bytes: 0,
                                max_groups,
                                idx_region,
                                draw_args_offset: K_DRAW_ARGS_OFFSET,
                                trash_offset: K_TRASH_OFFSET,
                                numthreads_x: ms_meta.numthreads_x,
                                numthreads_y: ms_meta.numthreads_y,
                                numthreads_z: ms_meta.numthreads_z,
                                index_size: fcs_res.meta.index_size as u16,
                                flags: f_flags,
                                cs_size: cs_bin.len() as u32,
                                vs_size: vs_bin.len() as u32,
                                cs_crc32: crc32_ieee(&cs_bin),
                                vs_crc32: crc32_ieee(&vs_bin),
                                reserved: [0; 2],
                            };
                            fast_cs = cs_bin;
                            fast_vs = vs_bin;
                            break;
                        }
                    }
                }
            }
        }
    }

    // Tier-0 direct pull-VS (non-fatal: keeps fast on failure).
    if can_try_fast && !fast_cs.is_empty() && !fast_vs.is_empty() {
        let sanitize_nan = !trust_asset_finite;
        if let Ok(t0_res) = convert_ms_to_pull_vs_from_dxbc(ms_bytes, sanitize_nan) {
            if let Ok(t0_bin) = dxc.assemble_and_validate(&t0_res.ll) {
                if !t0_bin.is_empty() {
                    let t0_crc = crc32_ieee(&t0_bin);
                    if t0_crc != 0 {
                        set_tier0_vs_meta(&mut meta, t0_bin.len() as u32, t0_crc);
                        tier0_vs = t0_bin;
                    }
                }
            }
        }
    }

    meta.bundle_crc32 = compute_bundle_crc_ex(
        &meta,
        &fast_cs,
        &fast_vs,
        &fallback_cs,
        &fallback_vs,
        (!as_cs.is_empty()).then_some(as_cs.as_slice()),
        (!tier0_vs.is_empty()).then_some(tier0_vs.as_slice()),
    );

    // Canonical directory parity = effective FALLBACK layout flag (LINE and
    // shaders without compressible attributes write to `_np` even when
    // PACKED_ATTR was requested).
    let dir = bundle_dir_with_parity(cache_root, layout_hash, effective_packed);
    fs::create_dir_all(&dir).map_err(|e| format!("create_bundle_dir_failed: {e}"))?;
    if !fast_cs.is_empty() {
        write_atomic(&dir.join("fast_cs.dxil"), &fast_cs)
            .map_err(|e| format!("write_fast_cs_failed: {e}"))?;
    }
    if !fast_vs.is_empty() {
        write_atomic(&dir.join("fast_vs.dxil"), &fast_vs)
            .map_err(|e| format!("write_fast_vs_failed: {e}"))?;
    }
    write_atomic(&dir.join("fallback_cs.dxil"), &fallback_cs)
        .map_err(|e| format!("write_fallback_cs_failed: {e}"))?;
    write_atomic(&dir.join("fallback_vs.dxil"), &fallback_vs)
        .map_err(|e| format!("write_fallback_vs_failed: {e}"))?;
    if !as_cs.is_empty() {
        write_atomic(&dir.join("as_cs.dxil"), &as_cs)
            .map_err(|e| format!("write_as_cs_failed: {e}"))?;
    }
    if !tier0_vs.is_empty() {
        write_atomic(&dir.join("tier0_vs.dxil"), &tier0_vs)
            .map_err(|e| format!("write_tier0_vs_failed: {e}"))?;
    }
    write_atomic(&dir.join("meta.bin"), &meta.to_le_bytes())
        .map_err(|e| format!("write_meta_failed: {e}"))?;
    write_atomic(
        &dir.join("bundle.crc32"),
        format!("{:08x}\n", meta.bundle_crc32).as_bytes(),
    )
    .map_err(|e| format!("write_bundle_crc_failed: {e}"))?;
    Ok(())
}

/// Runs `mesh_warmer --prepare` against `<log_dir>/capture.jsonl`.
///
/// Returns deterministic exit codes:
/// - `0`: all captured PSOs prepared (or already valid in cache)
/// - `1`: `capture.jsonl` missing/unreadable or `dxcompiler.dll` unavailable
/// - `3`: one or more entries were corrupted, missing sidecars, or failed conversion
pub fn run_prepare(
    log_dir: &Path,
    cache_root: &Path,
    failed_dir: &Path,
    shader_dirs: &[String],
    table: &RegistryTable,
) -> PrepareOutcome {
    let mut out = PrepareOutcome::default();
    let capture_path = log_dir.join("capture.jsonl");
    if !capture_path.is_file() {
        out.fatal = true;
        out.fatal_error = "capture_missing".to_string();
        out.fatal_hresult = HR_FILE_NOT_FOUND;
        out.exit_code = 1;
        return out;
    }
    let text = match fs::read_to_string(&capture_path) {
        Ok(t) => t,
        Err(e) => {
            out.fatal = true;
            out.fatal_error = format!("capture_read_failed: {e}");
            out.fatal_hresult = HR_FAIL;
            out.exit_code = 1;
            return out;
        }
    };

    let mut groups: BTreeMap<String, CaptureRec> = BTreeMap::new();
    for (idx, raw_line) in text.lines().enumerate() {
        let line = raw_line.trim();
        if line.is_empty() {
            continue;
        }
        if !line.starts_with('{') || !line.ends_with('}') {
            record_failure(
                failed_dir,
                &mut out,
                FailureRecord {
                    reason: format!("capture_corrupt_line_{}", idx + 1),
                    source: "mesh_warmer".to_string(),
                    stage: "bundle".to_string(),
                    hresult: HR_FAIL,
                    ..FailureRecord::default()
                },
            );
            continue;
        }
        let Some(ty) = extract_json_string(line, "type") else {
            record_failure(
                failed_dir,
                &mut out,
                FailureRecord {
                    reason: format!("capture_corrupt_line_{}", idx + 1),
                    source: "mesh_warmer".to_string(),
                    stage: "bundle".to_string(),
                    hresult: HR_FAIL,
                    ..FailureRecord::default()
                },
            );
            continue;
        };
        if ty != "pso" {
            continue;
        }
        let ms_hex = extract_json_string(line, "ms_hash")
            .unwrap_or_default()
            .to_ascii_lowercase();
        if ms_hex.is_empty() {
            continue;
        }
        let ps_hex = extract_json_string(line, "ps_hash")
            .unwrap_or_default()
            .to_ascii_lowercase();
        let as_hex = extract_json_string(line, "as_hash")
            .unwrap_or_default()
            .to_ascii_lowercase();
        let root_hex = extract_json_string(line, "root_sig_hash")
            .unwrap_or_default()
            .to_ascii_lowercase();
        let key = format!("{ms_hex}|{ps_hex}|{as_hex}|{root_hex}");
        groups.entry(key).or_insert(CaptureRec {
            ms_hex,
            ps_hex,
            as_hex,
            root_hex,
        });
    }

    let mut search_dirs: Vec<PathBuf> = vec![log_dir.join("shaders")];
    for d in shader_dirs {
        let pb = PathBuf::from(d);
        if !search_dirs.iter().any(|existing| existing == &pb) {
            search_dirs.push(pb);
        }
    }

    let mut seen_layout = BTreeSet::new();
    let mut dxc: Option<DxcSession> = None;
    let packed_attr = packed_attr_enabled();

    for rec in groups.into_values() {
        let Some(ms_bytes) = find_shader_file(&search_dirs, &rec.ms_hex, "ms.dxil") else {
            record_failure(
                failed_dir,
                &mut out,
                FailureRecord {
                    ms_hash: parse_hex_u64(&rec.ms_hex),
                    ps_hash: parse_hex_u64(&rec.ps_hex),
                    as_hash: parse_hex_u64(&rec.as_hex),
                    root_sig_hash: parse_hex_u64(&rec.root_hex),
                    reason: "ms_sidecar_missing".to_string(),
                    source: "mesh_warmer".to_string(),
                    stage: "bundle".to_string(),
                    hresult: HR_FILE_NOT_FOUND,
                    ..FailureRecord::default()
                },
            );
            continue;
        };

        let ps_bytes = if is_valid_hex_hash(&rec.ps_hex) {
            find_shader_file(&search_dirs, &rec.ps_hex, "ps.dxil").unwrap_or_default()
        } else {
            Vec::new()
        };

        let as_bytes = if is_valid_hex_hash(&rec.as_hex) {
            match find_shader_file(&search_dirs, &rec.as_hex, "as.dxil") {
                Some(b) => b,
                None => {
                    record_failure(
                        failed_dir,
                        &mut out,
                        FailureRecord {
                            ms_hash: parse_hex_u64(&rec.ms_hex),
                            ps_hash: parse_hex_u64(&rec.ps_hex),
                            as_hash: parse_hex_u64(&rec.as_hex),
                            root_sig_hash: parse_hex_u64(&rec.root_hex),
                            reason: "as_sidecar_missing".to_string(),
                            source: "mesh_warmer".to_string(),
                            stage: "bundle".to_string(),
                            hresult: HR_FILE_NOT_FOUND,
                            ..FailureRecord::default()
                        },
                    );
                    continue;
                }
            }
        } else {
            Vec::new()
        };

        let ms8 = sha256_u64(&ms_bytes);
        let ps8 = if ps_bytes.is_empty() { 0 } else { sha256_u64(&ps_bytes) };
        let as8 = if as_bytes.is_empty() { 0 } else { sha256_u64(&as_bytes) };
        let root_u64 = parse_hex_u64(&rec.root_hex);

        let ms_meta = extract_ms_meta_from_dxbc(&ms_bytes).unwrap_or(MsMeta {
            output_topology: 3,
            ..Default::default()
        });
        let sfi_needs16 = shader_needs_native16(&ms_bytes);
        let needs16 = if ms_meta.parsed {
            ms_meta.needs_lower16
        } else {
            sfi_needs16
        };
        let layout_key = LayoutKey {
            layout_version: 1,
            convert_abi: CONVERT_ABI_CURRENT,
            dxil_ms_hash: ms8,
            dxil_ps_hash: ps8,
            dxil_as_hash: as8,
            root_sig_hash: root_u64,
            numthreads_x: ms_meta.numthreads_x,
            numthreads_y: ms_meta.numthreads_y,
            numthreads_z: ms_meta.numthreads_z,
            shader_max_verts: ms_meta.shader_max_verts,
            shader_max_prims: ms_meta.shader_max_prims,
            output_topology: if ms_meta.parsed {
                ms_meta.output_topology
            } else {
                3
            },
            policy: if needs16 {
                LAYOUT_POLICY_NEEDS_LOWER16
            } else {
                0
            },
        };
        let layout_hash = match compute_layout_hash(&layout_key) {
            Ok(h) if h != 0 => h,
            _ => {
                record_failure(
                    failed_dir,
                    &mut out,
                    FailureRecord {
                        ms_hash: ms8,
                        ps_hash: ps8,
                        as_hash: as8,
                        root_sig_hash: root_u64,
                        reason: "layout_hash_invalid".to_string(),
                        source: "mesh_warmer".to_string(),
                        stage: "bundle".to_string(),
                        hresult: HR_FAIL,
                        ..FailureRecord::default()
                    },
                );
                continue;
            }
        };
        if !seen_layout.insert(layout_hash) {
            continue;
        }

        if load_bundle_with_parity(cache_root, layout_hash, packed_attr).is_ok() {
            out.converted += 1;
            continue;
        }

        let reg_res = table.resolve(layout_hash);
        let entry = reg_res.entry;
        let mesh_group_id = entry.map(|e| e.identity.mesh_group_id).unwrap_or(0);
        let flags = entry.map(|e| e.classify.flags).unwrap_or(0);
        let force_fallback = is_fallback_required(flags);
        let trust_asset_finite = (flags & MregFlags::ASSET_VERIFIED) != 0;

        let session = match dxc.as_ref() {
            Some(s) => s,
            None => match DxcSession::discover() {
                Ok(s) => {
                    dxc = Some(s);
                    dxc.as_ref().unwrap()
                }
                Err(e) => {
                    out.fatal = true;
                    out.fatal_error = format!("dxcompiler_not_found: {e}");
                    out.fatal_hresult = HR_FAIL;
                    out.exit_code = 1;
                    return out;
                }
            },
        };

        match convert_and_write_bundle(
            session,
            cache_root,
            layout_hash,
            mesh_group_id,
            &ms_bytes,
            &ps_bytes,
            &as_bytes,
            &ms_meta,
            ms8,
            ps8,
            as8,
            root_u64,
            true,
            force_fallback,
            trust_asset_finite,
            packed_attr,
        ) {
            Ok(()) => out.converted += 1,
            Err(reason) => {
                record_failure(
                    failed_dir,
                    &mut out,
                    FailureRecord {
                        layout_hash,
                        root_sig_hash: root_u64,
                        flags,
                        mesh_group_id,
                        ms_hash: ms8,
                        ps_hash: ps8,
                        as_hash: as8,
                        reason,
                        source: "dxil_converter".to_string(),
                        stage: "bundle".to_string(),
                        hresult: HR_FAIL,
                        ..FailureRecord::default()
                    },
                );
            }
        }
    }

    out.failed_entries.sort_by(|a, b| {
        a.file
            .cmp(&b.file)
            .then_with(|| a.stage.cmp(&b.stage))
            .then_with(|| a.reason.cmp(&b.reason))
            .then_with(|| (a.hresult as u32).cmp(&(b.hresult as u32)))
    });
    out.exit_code = if out.failed > 0 { 3 } else { 0 };
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    const MS_WAVE: &str = r#"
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

    const MS_PLAIN: &str = r#"
struct VSOut { float4 pos : SV_Position; float3 nrm : NORMAL; };
[numthreads(128, 1, 1)]
[outputtopology("triangle")]
void main(uint gtid : SV_GroupThreadID, uint gid : SV_GroupID,
          out vertices VSOut verts[8], out indices uint3 tris[1])
{
    SetMeshOutputCounts(8, 1);
    if (gtid < 3u) {
        float x = (gtid == 0u) ? -1.0 : ((gtid == 1u) ? 1.0 : -1.0);
        float y = (gtid == 2u) ? 1.0 : -1.0;
        VSOut v;
        v.pos = float4(x, y, 0, 1);
        v.nrm = float3(0.25, 0.5, 0.0);
        verts[gtid] = v;
    }
    if (gtid == 0u) { tris[0] = uint3(0, 1, 2); }
}
"#;

    const PS_COLOR: &str = r#"
struct PSIn { float4 pos : SV_Position; float3 nrm : NORMAL; };
float4 main(PSIn i) : SV_Target {
    return float4(i.nrm.r, i.nrm.g, 77.0 / 255.0, 1.0);
}
"#;

    fn run_prepare_case(
        dxc: &DxcSession,
        ms_hlsl: &str,
        layout_hash: u64,
        tag: &str,
    ) -> MetaFile {
        let root = std::env::temp_dir().join(format!(
            "mh_warmer_prepare_fast_{}_{}_{}",
            tag,
            std::process::id(),
            layout_hash & 0xFFFF
        ));
        let _ = fs::remove_dir_all(&root);
        let cache_root = root.join("cache");
        let _ = fs::create_dir_all(&cache_root);
        let ms_bytes = dxc
            .compile_hlsl(ms_hlsl, "ms_6_5", "main")
            .unwrap_or_else(|e| panic!("{tag}: compile MS failed: {e}"));
        let ps_bytes = dxc
            .compile_hlsl(PS_COLOR, "ps_6_5", "main")
            .unwrap_or_else(|e| panic!("{tag}: compile PS failed: {e}"));
        let ms_meta = extract_ms_meta_from_dxbc(&ms_bytes)
            .unwrap_or_else(|e| panic!("{tag}: extract ms meta failed: {e}"));
        let res = convert_and_write_bundle(
            dxc,
            &cache_root,
            layout_hash,
            1,
            &ms_bytes,
            &ps_bytes,
            &[],
            &ms_meta,
            0x1111,
            0x2222,
            0,
            0x3333,
            true,
            false,
            false,
            false,
        );
        res.unwrap_or_else(|e| panic!("{tag}: convert_and_write_bundle failed: {e}"));
        let loaded = load_bundle_with_parity(&cache_root, layout_hash, false)
            .unwrap_or_else(|e| panic!("{tag}: load bundle failed: {e}"));
        let meta = loaded.meta;
        let _ = fs::remove_dir_all(&root);
        meta
    }

    #[test]
    fn prepare_fast_gates_block_wave_and_allow_plain_ms() {
        let Ok(dxc) = DxcSession::discover() else {
            eprintln!("skipping prepare FAST gate test: dxcompiler.dll unavailable");
            return;
        };
        let wave = run_prepare_case(&dxc, MS_WAVE, 0x0B0B_0000_0000_0001, "wave");
        assert_eq!(
            wave.fast.flags & VARIANT_FLAG_AVAILABLE,
            0,
            "prepare must not emit FAST for wave-blocked MS"
        );
        assert_ne!(
            wave.fallback.flags & VARIANT_FLAG_AVAILABLE,
            0,
            "prepare must still emit FALLBACK for wave-blocked MS"
        );

        let plain = run_prepare_case(&dxc, MS_PLAIN, 0x0B0B_0000_0000_0002, "plain");
        let need = VARIANT_FLAG_AVAILABLE | VARIANT_FLAG_INDEX_ONLY;
        assert_eq!(
            plain.fast.flags & need,
            need,
            "prepare must emit FAST for plain MS (flags=0x{:x})",
            plain.fast.flags
        );
        assert_ne!(
            plain.fallback.flags & VARIANT_FLAG_AVAILABLE,
            0,
            "prepare must emit FALLBACK for plain MS"
        );
    }
}
