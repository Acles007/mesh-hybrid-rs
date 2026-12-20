//! Safe binary ABI contracts for `mesh-hybrid-rs`.
//!
//! Provides byte-for-byte parity with `mesh-hybrid` C++ v0.8.0:
//! - [`registry`]: `mesh_registry.bin` v1 (ABI 11, explicit LE, CRC32, O(1) open-addressing lookup)
//! - [`pso_cache`]: `pso_cache.bin` v2 (`AdapterLuid`, `driver_version`, stages `0..=4` incl. `AsCs`)
//! - [`pipeline_lib`]: `pipeline_lib.bin` MHPL v1 (64-byte header, header + payload CRC32)
//! - [`crc32`]: IEEE 802.3 CRC-32 (`0xEDB88320`)
//! - [`hash`]: SplitMix64 `mix64`, FNV-1a 64, SHA-256 (FIPS 180-4), and canonical `layout_hash`

#![forbid(unsafe_code)]

pub mod crc32;
pub mod hash;
pub mod pipeline_lib;
pub mod pso_cache;
pub mod registry;

pub use crc32::{crc32_ieee, crc32_update};
pub use hash::{
    compute_layout_hash, fnv1a64, fnv1a64_le16, layout_canonical_bytes, mix64,
    mix_identity_with_core, sha256, sha256_u64, LayoutKey,
};
