//! Shared DXIL codegen revision / cache directory contract.
//!
//! The codegen revision is intentionally independent from the binary ABI
//! version ([`crate::CONVERT_ABI_CURRENT`] = 11): headers, registry entries,
//! MHMI/MHPL and `pso_cache.bin` v2 keep their exact byte layout. Only the
//! directory name under the cache root changes whenever the emitted DXIL
//! changes, so stale artifacts from older converter revisions are never
//! reused.

/// Explicit DXIL codegen revision.
///
/// `v0.10.16` (`v11_cg14`): invalidates previously generated `v11_cg13`
/// bundles. The FALLBACK VS output signature register layout is now aligned
/// with the real PS input signature (ISG1) registers in the VS LL metadata
/// (`mh-dxil::align_vs_output_signature`), so HLSL+DXC register packing
/// differences no longer break PSO linkage. Binary ABI 11, MHMI v1, MHPL v1
/// and `pso_cache.bin` v2 remain byte-for-byte unchanged.
pub const DXIL_CODEGEN_REV: &str = "v11_cg14";

/// Returns the cache subdirectory name for the current DXIL codegen revision.
#[inline]
pub fn dxil_cache_dir_name() -> &'static str {
    DXIL_CODEGEN_REV
}

/// Returns `<cache_root>/<DXIL_CODEGEN_REV>` for the current codegen revision.
#[inline]
pub fn dxil_cache_dir(cache_root: &std::path::Path) -> std::path::PathBuf {
    cache_root.join(DXIL_CODEGEN_REV)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::Path;

    #[test]
    fn dxil_cache_dir_tracks_codegen_rev() {
        let dir = dxil_cache_dir(Path::new("C:/x"));
        assert!(dir.ends_with("v11_cg14"));
        assert!(dir.ends_with(DXIL_CODEGEN_REV));
        assert_eq!(dir, Path::new("C:/x").join(DXIL_CODEGEN_REV));
        assert_eq!(dxil_cache_dir_name(), DXIL_CODEGEN_REV);
        assert_eq!(dxil_cache_dir_name(), "v11_cg14");
    }
}
