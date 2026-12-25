//! Real-GPU Debug Layer test for hotfix v0.10.11 (1): many attributes,
//! footprint > 2 MiB per fused batch, PACKED_ATTR=off, FAST + FALLBACK, 70
//! draws recycling scratch in one CL. Verifies zero spurious pixels near NDC
//! (0,0), exact corner color parity and Debug Layer 0 errors / 0 warnings.

mod gpu_v01010_common;
mod gpu_v01011_common;
mod gpu_v01011_many_attrs_support;
mod gpu_v0108_common;

#[test]
fn gpu_v01011_many_attrs_nonpacked_debug_layer() {
    gpu_v01011_many_attrs_support::run_many_attrs_case("v01011_many_attrs_np", "off");
}
