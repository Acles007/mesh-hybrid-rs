//! Shared real-GPU helpers/shaders for hotfix v0.10.10 regression tests.

#![allow(dead_code)]

use core::ffi::c_void;
use core::ptr;

use mh_d3d12_raw::guids::IID_ID3D12_COMMAND_SIGNATURE;
use mh_d3d12_raw::types::{
    D3D12CommandSignatureDesc, D3D12CpuDescriptorHandle,
    D3D12IndirectArgRootDescriptor, D3D12IndirectArgumentDesc, D3D12IndirectArgumentDescUnion,
    D3D12ResourceBarrier, D3D12ResourceBarrierUnion, D3D12ResourceTransitionBarrier,
    D3D12RootConstants, D3D12RootDescriptor1, D3D12RootParameter1, D3D12RootParameter1Union,
    D3D12_RESOURCE_BARRIER_ALL_SUBRESOURCES, D3D12_RESOURCE_BARRIER_FLAG_NONE,
    D3D12_RESOURCE_BARRIER_TYPE_TRANSITION, D3D12_RESOURCE_FLAG_NONE,
    D3D12_RESOURCE_STATE_GENERIC_READ, D3D12_ROOT_DESCRIPTOR_FLAG_NONE,
    D3D12_ROOT_PARAMETER_TYPE_32BIT_CONSTANTS, D3D12_ROOT_PARAMETER_TYPE_CBV,
    D3D12_SHADER_VISIBILITY_ALL, D3D12_SHADER_VISIBILITY_PIXEL,
    D3D12_INDIRECT_ARGUMENT_TYPE_DISPATCH_MESH,
};
use mh_d3d12_raw::vtables::{
    ID3D12Device, ID3D12GraphicsCommandList, ID3D12Resource,
};
use mh_d3d12_raw::ComPtr;

use super::gpu_v0108_common as g;

pub const POINTLIST: u32 = 1;
pub const COPY_SOURCE_STATE: u32 = 0x800;

/// Dynamic-count MS reading `p0.xy` counts and `p0.zw` color; dynamic
/// `SetMeshOutputCounts` makes it ineligible for TopologyCache (generic FAST).
pub const MS_DYN_COLOR: &str = r#"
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
    if (gtid < 64 && gtid < verts_n) {
        uint k = gtid & 3u;
        float x = ((k & 1u) == 0u) ? -1.0 : 1.0;
        float y = ((k & 2u) == 0u) ?  1.0 : -1.0;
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

/// Static-count MS with no root-param dependency (TopologyCache eligible).
pub const MS_STATIC_ELIGIBLE: &str = r#"
struct VSOut { float4 pos : SV_Position; float3 nrm : NORMAL; };
[numthreads(128, 1, 1)]
[outputtopology("triangle")]
void main(uint gtid : SV_GroupThreadID, uint gid : SV_GroupID,
          out vertices VSOut verts[64], out indices uint3 tris[128])
{
    SetMeshOutputCounts(64, 126);
    if (gtid < 64) {
        uint k = gtid & 3u;
        float x = ((k & 1u) == 0u) ? -1.0 : 1.0;
        float y = ((k & 2u) == 0u) ?  1.0 : -1.0;
        VSOut v;
        v.pos = float4(x, y, 0.0, 1.0);
        v.nrm = float3(0.0, 0.0, 1.0);
        verts[gtid] = v;
    }
    if (gtid < 126) {
        tris[gtid] = ((gtid & 1u) == 0u) ? uint3(0, 1, 2) : uint3(2, 1, 3);
    }
}
"#;

pub const PS_COLOR_FROM_NRM: &str = r#"
struct PSIn { float4 pos : SV_Position; float3 nrm : NORMAL; };
float4 main(PSIn i) : SV_Target {
    return float4(i.nrm.r, i.nrm.g, 77.0 / 255.0, 1.0);
}
"#;

pub const PS_COLOR_FROM_P0: &str = r#"
cbuffer Params : register(b0) { uint4 p0; };
struct PSIn { float4 pos : SV_Position; float3 nrm : NORMAL; };
float4 main(PSIn i) : SV_Target {
    return float4(p0.x / 255.0, p0.y / 255.0, 77.0 / 255.0, 1.0);
}
"#;

pub const MS_SHRINK: &str = r#"
cbuffer Root0 : register(b0) { uint4 c0; uint4 c1; };
struct VSOut { float4 pos : SV_Position; float3 nrm : NORMAL; };
[numthreads(128, 1, 1)]
[outputtopology("triangle")]
void main(uint gtid : SV_GroupThreadID, uint gid : SV_GroupID,
          out vertices VSOut verts[64], out indices uint3 tris[128])
{
    SetMeshOutputCounts(64, 126);
    if (gtid < 64) {
        uint k = gtid & 3u;
        float x = ((k & 1u) == 0u) ? -1.0 : 1.0;
        float y = ((k & 2u) == 0u) ?  1.0 : -1.0;
        VSOut v;
        v.pos = float4(x, y, 0.0, 1.0);
        v.nrm = float3((c0.x & 255u) / 255.0, (c1.y & 255u) / 255.0, 0.0);
        verts[gtid] = v;
    }
    if (gtid < 126) {
        tris[gtid] = ((gtid & 1u) == 0u) ? uint3(0, 1, 2) : uint3(2, 1, 3);
    }
}
"#;

pub const PS_SHRINK: &str = r#"
cbuffer Root1 : register(b1) { uint4 d0; uint4 d1; };
struct PSIn { float4 pos : SV_Position; float3 nrm : NORMAL; };
float4 main(PSIn i) : SV_Target {
    float b = ((d0.x + d1.y) & 255u) / 255.0;
    return float4(i.nrm.r, i.nrm.g, b, 1.0);
}
"#;

pub fn const_param(reg: u32, num: u32, vis: u32) -> D3D12RootParameter1 {
    D3D12RootParameter1 {
        parameter_type: D3D12_ROOT_PARAMETER_TYPE_32BIT_CONSTANTS,
        data: D3D12RootParameter1Union {
            constants: D3D12RootConstants {
                shader_register: reg,
                register_space: 0,
                num_32bit_values: num,
            },
        },
        shader_visibility: vis,
    }
}

pub fn cbv_param(reg: u32, vis: u32) -> D3D12RootParameter1 {
    D3D12RootParameter1 {
        parameter_type: D3D12_ROOT_PARAMETER_TYPE_CBV,
        data: D3D12RootParameter1Union {
            descriptor: D3D12RootDescriptor1 {
                shader_register: reg,
                register_space: 0,
                flags: D3D12_ROOT_DESCRIPTOR_FLAG_NONE,
            },
        },
        shader_visibility: vis,
    }
}

pub fn one_const_params() -> Vec<D3D12RootParameter1> {
    vec![const_param(0, 4, D3D12_SHADER_VISIBILITY_ALL)]
}

pub fn shrink_params() -> Vec<D3D12RootParameter1> {
    let mut v = vec![
        const_param(0, 8, D3D12_SHADER_VISIBILITY_ALL),
        const_param(1, 8, D3D12_SHADER_VISIBILITY_PIXEL),
    ];
    for reg in 2..26u32 {
        v.push(cbv_param(reg, D3D12_SHADER_VISIBILITY_PIXEL));
    }
    assert_eq!(v.len(), 26);
    v
}

pub fn rt_transition(
    cl: *mut ID3D12GraphicsCommandList,
    rt: &ComPtr<ID3D12Resource>,
    before: u32,
    after: u32,
) {
    let tb = D3D12ResourceBarrier {
        typ: D3D12_RESOURCE_BARRIER_TYPE_TRANSITION,
        flags: D3D12_RESOURCE_BARRIER_FLAG_NONE,
        data: D3D12ResourceBarrierUnion {
            transition: D3D12ResourceTransitionBarrier {
                p_resource: rt.as_ptr() as *mut c_void,
                subresource: D3D12_RESOURCE_BARRIER_ALL_SUBRESOURCES,
                state_before: before,
                state_after: after,
            },
        },
    };
    // SAFETY: `cl` and `rt` are live; states follow the test's explicit chain.
    unsafe { g::wrap_resource_barrier(cl, 1, &tb) };
}

pub fn clear_rt_and_viewport(cl: *mut ID3D12GraphicsCommandList, rtv: D3D12CpuDescriptorHandle) {
    // SAFETY: CL + RTV handle live; clear/viewport use valid state.
    unsafe {
        g::cl_om_set_render_targets(cl, rtv);
        g::cl_clear_rtv(cl, rtv, [0.0, 0.0, 0.0, 0.0]);
        g::cl_set_viewport_scissor(cl);
    }
}

pub fn assert_pixel_rgb(px: u32, exp: [u32; 3], label: &str) {
    let got = [px & 0xFF, (px >> 8) & 0xFF, (px >> 16) & 0xFF];
    for c in 0..3 {
        assert!(
            got[c].abs_diff(exp[c]) <= 1,
            "{label}: channel {c} got={} expected={} px=0x{px:08x}",
            got[c],
            exp[c]
        );
    }
}

pub fn create_command_signature_dispatch_mesh(dev: &ComPtr<ID3D12Device>) -> *mut c_void {
    let sig_arg = D3D12IndirectArgumentDesc {
        typ: D3D12_INDIRECT_ARGUMENT_TYPE_DISPATCH_MESH,
        data: D3D12IndirectArgumentDescUnion {
            constant_buffer_view: D3D12IndirectArgRootDescriptor {
                root_parameter_index: 0,
            },
        },
    };
    let sig_desc = D3D12CommandSignatureDesc {
        byte_stride: 12,
        num_argument_descs: 1,
        p_argument_descs: &sig_arg,
        node_mask: 0,
    };
    let mut raw_sig: *mut c_void = ptr::null_mut();
    // SAFETY: `dev` is live; `sig_desc`/`sig_arg` are valid stack structs.
    let hr = unsafe {
        ((*(*dev.as_ptr()).vtbl).create_command_signature)(
            dev.as_ptr(),
            &sig_desc,
            ptr::null_mut(),
            &IID_ID3D12_COMMAND_SIGNATURE,
            &mut raw_sig,
        )
    };
    assert!(
        hr >= 0 && !raw_sig.is_null(),
        "CreateCommandSignature hr=0x{:08x}",
        hr as u32
    );
    // SAFETY: `sig_desc`/`sig_arg` live for the synchronous registration call.
    unsafe {
        mh_emu::register_command_signature(raw_sig, &sig_desc, ptr::null_mut(), true);
    }
    raw_sig
}

pub fn create_upload_u32s(dev: &ComPtr<ID3D12Device>, values: &[u32]) -> ComPtr<ID3D12Resource> {
    let size = (values.len().max(16) as u64) * 4;
    let res = g::create_buffer(
        dev,
        size,
        mh_d3d12_raw::types::D3D12_HEAP_TYPE_UPLOAD,
        D3D12_RESOURCE_FLAG_NONE,
        D3D12_RESOURCE_STATE_GENERIC_READ,
    );
    let p = g::map_upload(&res) as *mut u32;
    // SAFETY: mapped upload buffer has room for `values.len()` u32s.
    unsafe {
        for (i, &v) in values.iter().enumerate() {
            *p.add(i) = v;
        }
    }
    res
}
