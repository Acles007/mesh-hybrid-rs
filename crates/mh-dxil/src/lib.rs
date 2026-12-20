//! Pure Rust LLVM 3.7 DXIL parser and rewriter (`mesh-hybrid-rs`).
//!
//! 100% safe Rust (`#![forbid(unsafe_code)]`) with zero LLVM or `dxcompiler.dll`
//! runtime dependencies. Handles DXBC containers (including the DirectX DXBC
//! MD5 hash), LLVM 3.7 bitstreams, binary-to-text IR decoding, `MsMeta`/`AsInfo`
//! extraction, `lower16`, `AS -> CS`, and `MS -> CS`/`VS` lowering (ABI 11).

#![forbid(unsafe_code)]

use std::fmt;

pub mod bitcode;
pub mod convert_as;
pub mod convert_ms;
pub mod dxbc;
pub mod ir;
pub mod meta;

/// Converter ABI version aligned with `mh_abi::registry::CONVERT_ABI_CURRENT`.
pub const CONVERT_ABI_CURRENT: u32 = mh_abi::registry::CONVERT_ABI_CURRENT;

/// Typed error returned by all fallible operations in `mh-dxil`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DxilError {
    /// Structural or bounds error in a DXBC container or chunk.
    InvalidDxbc(&'static str),
    /// Descriptive error in a DXBC container or chunk.
    InvalidDxbcMsg(String),
    /// Malformed or unsupported LLVM 3.7 bitstream encoding.
    InvalidBitcode(String),
    /// Malformed or incomplete LLVM 3.7 IR or DXIL metadata.
    InvalidIr(String),
    /// Feature or shader model not supported by the converter.
    Unsupported(String),
    /// Unsupported primitive output topology code.
    InvalidTopology(u32),
    /// Amplification/mesh payload byte size out of supported range.
    PayloadOutOfRange { actual: i64, max: u32 },
    /// `MetaFile` / `VariantMeta` contract validation failure.
    MetaValidation(String),
}

impl fmt::Display for DxilError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidDxbc(msg) => write!(f, "invalid DXBC: {msg}"),
            Self::InvalidDxbcMsg(msg) => write!(f, "invalid DXBC: {msg}"),
            Self::InvalidBitcode(msg) => write!(f, "invalid LLVM 3.7 bitcode: {msg}"),
            Self::InvalidIr(msg) => write!(f, "invalid DXIL IR: {msg}"),
            Self::Unsupported(msg) => write!(f, "unsupported DXIL feature: {msg}"),
            Self::InvalidTopology(t) => write!(f, "unsupported output topology: {t}"),
            Self::PayloadOutOfRange { actual, max } => {
                write!(f, "payload_bytes {actual} out of supported range (max {max})")
            }
            Self::MetaValidation(msg) => write!(f, "meta validation failed: {msg}"),
        }
    }
}

impl std::error::Error for DxilError {}

pub use convert_as::{convert_as, convert_as_from_dxbc, AsConvertResult};
pub use convert_ms::{
    convert_ms, convert_ms_from_dxbc, convert_ms_to_vs, convert_ms_to_vs_from_dxbc,
    counts_can_exceed_prims, gen_vs, vs_mode_blocker, ConvertMsOptions, MsConvertMeta,
    MsConvertResult, VsConvertResult,
};
pub use dxbc::{
    build_dxil_part, dxbc_md5, null_vs_bytecode, parse_dxil_part, parse_hash_part, parse_psv0,
    parse_rdef_header, parse_sfi0, parse_sig1, shader_needs_native16, DxbcContainer, DxbcPart,
    DxbcSigElement, DxilProgramHeader, Psv0Info, RdefHeader,
};
pub use meta::{
    cache_meta_matches_request, compute_bundle_crc, extract_as_info_from_dxbc,
    extract_ms_meta_from_dxbc, parse_as_info, parse_ms_disassembly, parse_ms_info,
    should_prefer_direct_r16, should_prefer_direct_r16_from_dxbc,
    should_prefer_direct_r16_with_mode, validate_variant_basic, AsInfo, CacheMatchRequest,
    MetaFile, MsInfo, MsMeta, VariantMeta,
};

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn convert_abi_matches_mh_abi() {
        assert_eq!(CONVERT_ABI_CURRENT, 11);
    }
}
