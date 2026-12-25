//! Shared real-GPU helpers/shaders for hotfix v0.10.11 regression tests.

#![allow(dead_code)]

use core::ffi::c_void;
use core::ptr;

use mh_d3d12_raw::guids::IID_ID3D12_COMMAND_SIGNATURE;
use mh_d3d12_raw::types::{
    D3D12CommandSignatureDesc, D3D12IndirectArgConstant, D3D12IndirectArgRootDescriptor,
    D3D12IndirectArgumentDesc, D3D12IndirectArgumentDescUnion,
    D3D12_INDIRECT_ARGUMENT_TYPE_CONSTANT, D3D12_INDIRECT_ARGUMENT_TYPE_DISPATCH_MESH,
};
use mh_d3d12_raw::vtables::ID3D12Device;
use mh_d3d12_raw::ComPtr;

/// Dynamic-count MS emitting 12 extra float4 attributes (footprint > 2 MiB per
/// batch in both packed and non-packed fallback layouts). Geometry is confined
/// to the top-left 2x2 pixels of the 8x8 RT; the remaining pixels (including
/// probes near NDC (0,0) / center) must stay clear black. No vertex is ever at
/// (0,0,*,w!=0).
pub const MS_MANY_ATTRS: &str = r#"
cbuffer Params : register(b0) { uint4 p0; };
struct VSOut {
    float4 pos : SV_Position;
    float4 a0 : TEXCOORD0;
    float4 a1 : TEXCOORD1;
    float4 a2 : TEXCOORD2;
    float4 a3 : TEXCOORD3;
    float4 a4 : TEXCOORD4;
    float4 a5 : TEXCOORD5;
    float4 a6 : TEXCOORD6;
    float4 a7 : TEXCOORD7;
    float4 a8 : TEXCOORD8;
    float4 a9 : TEXCOORD9;
    float4 a10 : TEXCOORD10;
    float4 a11 : TEXCOORD11;
};
[numthreads(128, 1, 1)]
[outputtopology("triangle")]
void main(uint gtid : SV_GroupThreadID, uint gid : SV_GroupID,
          out vertices VSOut verts[64], out indices uint3 tris[32])
{
    SetMeshOutputCounts(4, 2);
    if (gtid < 4) {
        uint k = gtid & 3u;
        float x = ((k & 1u) == 0u) ? -1.0 : -0.5;
        float y = ((k & 2u) == 0u) ?  1.0 :  0.5;
        VSOut v;
        v.pos = float4(x, y, 0.0, 1.0);
        v.a0 = float4((p0.z & 255u) / 255.0, (p0.w & 255u) / 255.0, 77.0 / 255.0, 1.0);
        v.a1 = float4(0.0, 0.0, 0.0, 0.0);
        v.a2 = float4(0.0, 0.0, 0.0, 0.0);
        v.a3 = float4(0.0, 0.0, 0.0, 0.0);
        v.a4 = float4(0.0, 0.0, 0.0, 0.0);
        v.a5 = float4(0.0, 0.0, 0.0, 0.0);
        v.a6 = float4(0.0, 0.0, 0.0, 0.0);
        v.a7 = float4(0.0, 0.0, 0.0, 0.0);
        v.a8 = float4(0.0, 0.0, 0.0, 0.0);
        v.a9 = float4(0.0, 0.0, 0.0, 0.0);
        v.a10 = float4(0.0, 0.0, 0.0, 0.0);
        v.a11 = float4(0.0, 0.0, 0.0, 0.0);
        verts[gtid] = v;
    }
    if (gtid < 2) {
        tris[gtid] = ((gtid & 1u) == 0u) ? uint3(0, 1, 2) : uint3(2, 1, 3);
    }
}
"#;

/// PS consuming every attribute (keeps all 12 in the output/input signature).
pub const PS_MANY_ATTRS: &str = r#"
struct PSIn {
    float4 pos : SV_Position;
    float4 a0 : TEXCOORD0;
    float4 a1 : TEXCOORD1;
    float4 a2 : TEXCOORD2;
    float4 a3 : TEXCOORD3;
    float4 a4 : TEXCOORD4;
    float4 a5 : TEXCOORD5;
    float4 a6 : TEXCOORD6;
    float4 a7 : TEXCOORD7;
    float4 a8 : TEXCOORD8;
    float4 a9 : TEXCOORD9;
    float4 a10 : TEXCOORD10;
    float4 a11 : TEXCOORD11;
};
float4 main(PSIn i) : SV_Target {
    float r = i.a0.x + i.a1.x + i.a2.x + i.a3.x + i.a4.x + i.a5.x
            + i.a6.x + i.a7.x + i.a8.x + i.a9.x + i.a10.x + i.a11.x;
    float g = i.a0.y + i.a1.y + i.a2.y + i.a3.y + i.a4.y + i.a5.y
            + i.a6.y + i.a7.y + i.a8.y + i.a9.y + i.a10.y + i.a11.y;
    return float4(saturate(r), saturate(g), 77.0 / 255.0, 1.0);
}
"#;

/// MS for ExecuteIndirect multi-command tests: p0 = [prims, verts, r, g].
/// Command records with odd `g` draw the bottom-right 2x2 quadrant; even `g`
/// draws the top-left 2x2 quadrant, so each command's prefix color is visible
/// independently and cannot be confused with a stale previous command.
pub const MS_PREFIX_CMD: &str = r#"
cbuffer Params : register(b0) { uint4 p0; };
struct VSOut { float4 pos : SV_Position; float3 nrm : NORMAL; };
[numthreads(128, 1, 1)]
[outputtopology("triangle")]
void main(uint gtid : SV_GroupThreadID, uint gid : SV_GroupID,
          out vertices VSOut verts[64], out indices uint3 tris[128])
{
    uint prims = p0.x;
    uint verts_n = p0.y;
    SetMeshOutputCounts(verts_n, prims);
    bool odd = (p0.w & 1u) != 0u;
    if (gtid < 4 && gtid < verts_n) {
        uint k = gtid & 3u;
        float x = ((k & 1u) == 0u) ? (odd ? 0.5 : -1.0) : (odd ? 1.0 : -0.5);
        float y = ((k & 2u) == 0u) ? (odd ? -0.5 : 1.0) : (odd ? -1.0 : 0.5);
        VSOut v;
        v.pos = float4(x, y, 0.0, 1.0);
        v.nrm = float3((p0.z & 255u) / 255.0, (p0.w & 255u) / 255.0, 0.0);
        verts[gtid] = v;
    }
    if (gtid < 128 && gtid < prims) {
        tris[gtid] = ((gtid & 1u) == 0u) ? uint3(0, 1, 2) : uint3(2, 1, 3);
    }
}
"#;

pub const PS_PREFIX_COLOR: &str = r#"
struct PSIn { float4 pos : SV_Position; float3 nrm : NORMAL; };
float4 main(PSIn i) : SV_Target {
    return float4(i.nrm.r, i.nrm.g, 77.0 / 255.0, 1.0);
}
"#;

/// Command signature with a single `DISPATCH_MESH` arg at offset 0 and an
/// arbitrary 4-byte-aligned stride (padding after the 12-byte mesh args).
pub fn create_mesh_signature_stride(
    dev: &ComPtr<ID3D12Device>,
    root_sig: *mut c_void,
    stride: u32,
) -> *mut c_void {
    let mesh = D3D12IndirectArgumentDesc {
        typ: D3D12_INDIRECT_ARGUMENT_TYPE_DISPATCH_MESH,
        data: D3D12IndirectArgumentDescUnion {
            constant_buffer_view: D3D12IndirectArgRootDescriptor {
                root_parameter_index: 0,
            },
        },
    };
    let desc = D3D12CommandSignatureDesc {
        byte_stride: stride,
        num_argument_descs: 1,
        p_argument_descs: &mesh,
        node_mask: 0,
    };
    let mut raw: *mut c_void = ptr::null_mut();
    // SAFETY: `dev` is live; `desc`/`mesh` are valid stack values; root_sig is live or null.
    let hr = unsafe {
        ((*(*dev.as_ptr()).vtbl).create_command_signature)(
            dev.as_ptr(),
            &desc,
            root_sig,
            &IID_ID3D12_COMMAND_SIGNATURE,
            &mut raw,
        )
    };
    assert!(
        hr >= 0 && !raw.is_null(),
        "CreateCommandSignature(stride={stride}) hr=0x{:08x}",
        hr as u32
    );
    // SAFETY: `desc`/`mesh` live for the synchronous registration call.
    unsafe {
        mh_emu::register_command_signature(raw, &desc, root_sig, true);
    }
    raw
}

/// Command signature `{RootConstant(4 dwords) -> root param 0, DISPATCH_MESH}`
/// with byte stride 32 (mesh args live at record offset +16).
pub fn create_prefix_mesh_signature(
    dev: &ComPtr<ID3D12Device>,
    root_sig: *mut c_void,
) -> *mut c_void {
    let prefix = D3D12IndirectArgumentDesc {
        typ: D3D12_INDIRECT_ARGUMENT_TYPE_CONSTANT,
        data: D3D12IndirectArgumentDescUnion {
            constant: D3D12IndirectArgConstant {
                root_parameter_index: 0,
                dest_offset_in_32bit_values: 0,
                num_32bit_values_to_set: 4,
            },
        },
    };
    let mesh = D3D12IndirectArgumentDesc {
        typ: D3D12_INDIRECT_ARGUMENT_TYPE_DISPATCH_MESH,
        data: D3D12IndirectArgumentDescUnion {
            constant_buffer_view: D3D12IndirectArgRootDescriptor {
                root_parameter_index: 0,
            },
        },
    };
    let descs = [prefix, mesh];
    let desc = D3D12CommandSignatureDesc {
        byte_stride: 32,
        num_argument_descs: descs.len() as u32,
        p_argument_descs: descs.as_ptr(),
        node_mask: 0,
    };
    let mut raw: *mut c_void = ptr::null_mut();
    // SAFETY: `dev` is live; `desc`/`descs` are valid stack values; root_sig is live or null.
    let hr = unsafe {
        ((*(*dev.as_ptr()).vtbl).create_command_signature)(
            dev.as_ptr(),
            &desc,
            root_sig,
            &IID_ID3D12_COMMAND_SIGNATURE,
            &mut raw,
        )
    };
    assert!(
        hr >= 0 && !raw.is_null(),
        "CreateCommandSignature(prefix mesh) hr=0x{:08x}",
        hr as u32
    );
    // SAFETY: `desc`/`descs` live for the synchronous registration call.
    unsafe {
        mh_emu::register_command_signature(raw, &desc, root_sig, true);
    }
    raw
}
