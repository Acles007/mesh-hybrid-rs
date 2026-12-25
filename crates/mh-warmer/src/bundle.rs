//! Translated bundle loader and validator (`meta.bin`, artifacts, `bundle.crc32`).
//!
//! Mirrors `refs/mesh-hybrid-cpp/src/dxil/dxil_converter.cpp::LoadBundle` using
//! `mh_dxil::meta` and `mh_abi::crc32_ieee`.

use std::fs;
use std::path::{Path, PathBuf};

use mh_abi::crc32_ieee;
use mh_abi::registry::CONVERT_ABI_CURRENT;
use mh_dxil::meta::{
    compute_bundle_crc_ex, tier0_vs_meta, validate_variant_basic, MetaFile,
    K_AS_MAX_PAYLOAD_BYTES, K_META_HEADER_SIZE, K_META_MAGIC, K_META_VERSION,
};

const MAX_ARTIFACT_BYTES: u64 = 256 << 20;

#[derive(Clone, Debug, Default)]
pub struct LoadedBundle {
    pub meta: MetaFile,
    pub dir: PathBuf,
    pub fast_cs: Vec<u8>,
    pub fast_vs: Vec<u8>,
    pub fallback_cs: Vec<u8>,
    pub fallback_vs: Vec<u8>,
    pub as_cs: Vec<u8>,
    pub tier0_vs: Vec<u8>,
}

/// Returns `<cache_root>/<DXIL_CODEGEN_REV>/<layout_hash_hex16>` (packed
/// attribute default parity). The versioned subdirectory comes from
/// `mh_abi::dxil_cache_dir`, shared verbatim with `d3d12.dll`.
pub fn bundle_dir(cache_root: &Path, layout_hash: u64) -> PathBuf {
    bundle_dir_with_parity(cache_root, layout_hash, true)
}

/// Returns the canonical parity-specific bundle directory:
/// `<cache_root>/<DXIL_CODEGEN_REV>/<layout16>` for packed attribute FALLBACK
/// bundles and `<cache_root>/<DXIL_CODEGEN_REV>/<layout16>_np` for non-packed
/// bundles. Canonical writers select this directory from the **effective**
/// `VARIANT_FLAG_PACKED_ATTR` in `meta.bin` (LINE / no compressible attributes
/// are written to `_np`). Legacy non-packed bundles may exist in `<layout16>`.
pub fn bundle_dir_with_parity(cache_root: &Path, layout_hash: u64, packed_attr: bool) -> PathBuf {
    let base = mh_abi::dxil_cache_dir(cache_root);
    if packed_attr {
        base.join(format!("{layout_hash:016x}"))
    } else {
        base.join(format!("{layout_hash:016x}_np"))
    }
}

/// Parity compatibility between a requested packing mode / directory parity
/// and the effective FALLBACK flag stored in `meta.bin` (same contract as
/// `mh_emu::cache::bundle_parity_compatible`):
/// - `effective_packed = true` requires `requested_packed = true`;
/// - `effective_packed = false` is valid for both modes (LINE / shaders without
///   compressible attributes can only produce the non-packed layout, and
///   legacy `<layout16>` non-packed bundles stay readable when packing is on).
#[inline]
pub fn parity_compatible(requested_packed: bool, effective_packed: bool) -> bool {
    !effective_packed || requested_packed
}

/// Reads a raw 208-byte `meta.bin` for diagnostics on invalid bundles.
pub fn read_meta_raw(dir: &Path) -> Option<MetaFile> {
    let bytes = fs::read(dir.join("meta.bin")).ok()?;
    let arr: [u8; 208] = bytes.try_into().ok()?;
    let m = MetaFile::from_le_bytes(&arr);
    (m.magic == K_META_MAGIC).then_some(m)
}

fn read_artifact(
    dir: &Path,
    name: &str,
    expect_size: u32,
    expect_crc: u32,
) -> Result<Vec<u8>, String> {
    if expect_size == 0 {
        if expect_crc != 0 {
            return Err(format!("{name}: zero-size artifact has non-zero crc"));
        }
        return Ok(Vec::new());
    }
    let path = dir.join(name);
    let md = fs::metadata(&path).map_err(|e| format!("{name}: stat failed: {e}"))?;
    if md.len() > MAX_ARTIFACT_BYTES {
        return Err(format!("{name}: file too large"));
    }
    let data = fs::read(&path).map_err(|e| format!("{name}: read failed: {e}"))?;
    if data.len() != expect_size as usize {
        return Err(format!("{name}: artifact size mismatch"));
    }
    if crc32_ieee(&data) != expect_crc {
        return Err(format!("{name}: artifact crc mismatch"));
    }
    Ok(data)
}

/// Loads and fully validates an ABI 11 translated shader bundle from the
/// default `<layout16>` directory, falling back to the canonical
/// `<layout16>_np` directory (legacy wrapper: parity is not enforced by the
/// caller; use [`load_bundle_with_parity`] for request-aware loading).
pub fn load_bundle(cache_root: &Path, layout_hash: u64) -> Result<LoadedBundle, String> {
    let packed_dir = bundle_dir_with_parity(cache_root, layout_hash, true);
    match load_bundle_from_dir(&packed_dir, layout_hash, Some(true)) {
        Ok(bundle) => Ok(bundle),
        Err(first_err) => {
            let np_dir = bundle_dir_with_parity(cache_root, layout_hash, false);
            load_bundle_from_dir(&np_dir, layout_hash, Some(false)).map_err(|_| first_err)
        }
    }
}

/// Loads and validates a bundle compatible with the requested packing mode
/// (`PACKED_ATTR`):
/// - requested `true`: accepts a packed bundle in `<layout16>` (preferred),
///   otherwise canonical non-packed in `_np`, otherwise legacy non-packed in
///   `<layout16>`;
/// - requested `false`: accepts only canonical non-packed in `_np` (a legacy
///   `<layout16>` non-packed cache is regenerated into `_np`).
pub fn load_bundle_with_parity(
    cache_root: &Path,
    layout_hash: u64,
    packed_attr: bool,
) -> Result<LoadedBundle, String> {
    if !packed_attr {
        let dir = bundle_dir_with_parity(cache_root, layout_hash, false);
        return load_bundle_from_dir(&dir, layout_hash, Some(false));
    }
    let packed_dir = bundle_dir_with_parity(cache_root, layout_hash, true);
    let np_dir = bundle_dir_with_parity(cache_root, layout_hash, false);
    let packed_attempt = load_bundle_from_dir(&packed_dir, layout_hash, Some(true));
    if let Ok(bundle) = &packed_attempt {
        if (bundle.meta.fallback.flags & mh_dxil::meta::VARIANT_FLAG_PACKED_ATTR) != 0 {
            return packed_attempt;
        }
    }
    if let Ok(bundle) = load_bundle_from_dir(&np_dir, layout_hash, Some(false)) {
        return Ok(bundle);
    }
    packed_attempt
}

/// Loads and validates a bundle from an explicit discovered directory.
///
/// `expected_packed` is the directory/request parity: `Some(true)` (`<layout16>`)
/// accepts packed meta and legacy non-packed meta; `Some(false)` (`_np`) accepts
/// only non-packed meta (packed meta in `_np` is rejected as inconsistent);
/// `None` skips the directory parity compatibility check.
pub fn load_bundle_from_dir(
    dir: &Path,
    layout_hash: u64,
    expected_packed: Option<bool>,
) -> Result<LoadedBundle, String> {
    let meta_bytes =
        fs::read(dir.join("meta.bin")).map_err(|e| format!("meta.bin: read failed: {e}"))?;
    let meta_arr: [u8; 208] = meta_bytes
        .try_into()
        .map_err(|_| "meta.bin size mismatch".to_string())?;
    let meta = MetaFile::from_le_bytes(&meta_arr);

    if meta.magic != K_META_MAGIC {
        return Err("meta.bin invalid magic".to_string());
    }
    if meta.version != K_META_VERSION {
        return Err("meta.bin unsupported version".to_string());
    }
    if meta.header_size != K_META_HEADER_SIZE as u16 {
        return Err("meta.bin header_size mismatch".to_string());
    }
    if meta.convert_abi != CONVERT_ABI_CURRENT {
        return Err("meta.bin convert_abi mismatch".to_string());
    }
    if meta.reserved0 != 0 {
        return Err("meta.bin reserved0 non-zero".to_string());
    }

    let has_as = meta.dxil_as_hash != 0;
    let as_cs_size = meta.reserved[0];
    let as_cs_crc = meta.reserved[1];
    let as_payload_bytes = meta.reserved[2];
    let tier0_meta: Option<(u32, u32)> = if !has_as {
        let all_zero = as_cs_size == 0 && as_cs_crc == 0 && as_payload_bytes == 0;
        if all_zero {
            None
        } else {
            if as_payload_bytes != 0 {
                return Err("meta.bin reserved fields non-zero".to_string());
            }
            let Some(t) = tier0_vs_meta(&meta) else {
                return Err("meta.bin invalid Tier-0 metadata in reserved fields".to_string());
            };
            Some(t)
        }
    } else {
        if as_cs_size == 0
            || as_cs_crc == 0
            || as_payload_bytes == 0
            || as_payload_bytes > K_AS_MAX_PAYLOAD_BYTES
        {
            return Err("meta.bin invalid AS metadata in reserved fields".to_string());
        }
        None
    };

    if meta.layout_hash != layout_hash {
        return Err("meta.bin layout_hash mismatch".to_string());
    }
    validate_variant_basic(&meta.fast, true).map_err(|e| e.to_string())?;
    validate_variant_basic(&meta.fallback, false).map_err(|e| e.to_string())?;
    if let Some(expect) = expected_packed {
        let is_packed = (meta.fallback.flags & mh_dxil::meta::VARIANT_FLAG_PACKED_ATTR) != 0;
        if !parity_compatible(expect, is_packed) {
            return Err("meta.bin fallback parity mismatch".to_string());
        }
    }

    let fast_cs = read_artifact(dir, "fast_cs.dxil", meta.fast.cs_size, meta.fast.cs_crc32)?;
    let fast_vs = read_artifact(dir, "fast_vs.dxil", meta.fast.vs_size, meta.fast.vs_crc32)?;
    let fallback_cs = read_artifact(
        dir,
        "fallback_cs.dxil",
        meta.fallback.cs_size,
        meta.fallback.cs_crc32,
    )?;
    let fallback_vs = read_artifact(
        dir,
        "fallback_vs.dxil",
        meta.fallback.vs_size,
        meta.fallback.vs_crc32,
    )?;
    let as_cs = if has_as {
        read_artifact(dir, "as_cs.dxil", as_cs_size, as_cs_crc)?
    } else {
        Vec::new()
    };
    let tier0_vs = match tier0_meta {
        Some((sz, crc)) => read_artifact(dir, "tier0_vs.dxil", sz, crc)?,
        None => Vec::new(),
    };

    let crc_bytes =
        fs::read(dir.join("bundle.crc32")).map_err(|e| format!("bundle.crc32: {e}"))?;
    let crc_text = String::from_utf8_lossy(&crc_bytes)
        .trim_end_matches(['\n', '\r', ' '])
        .to_string();
    if crc_text.len() != 8 || !crc_text.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err("bundle.crc32 invalid format".to_string());
    }
    let file_crc =
        u32::from_str_radix(&crc_text, 16).map_err(|_| "bundle.crc32 invalid hex".to_string())?;
    if file_crc != meta.bundle_crc32 {
        return Err("bundle.crc32 mismatch".to_string());
    }

    let computed = compute_bundle_crc_ex(
        &meta,
        &fast_cs,
        &fast_vs,
        &fallback_cs,
        &fallback_vs,
        (!as_cs.is_empty()).then_some(as_cs.as_slice()),
        (!tier0_vs.is_empty()).then_some(tier0_vs.as_slice()),
    );
    if computed != meta.bundle_crc32 {
        return Err("bundle crc32 content mismatch".to_string());
    }

    Ok(LoadedBundle {
        meta,
        dir: dir.to_path_buf(),
        fast_cs,
        fast_vs,
        fallback_cs,
        fallback_vs,
        as_cs,
        tier0_vs,
    })
}
