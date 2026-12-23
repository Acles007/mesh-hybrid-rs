//! Shared real-GPU Debug Layer helpers for hotfix v0.10.7 (Bloque 3):
//! root signature state isolation (`host_cs_rs`/`host_gfx_rs` restore before
//! root parameter writes, compactor/trimmed variants never leak into host use).

use core::ffi::c_void;
use core::ptr;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use mh_abi::hash::{compute_layout_hash, sha256_u64, LayoutKey, LAYOUT_POLICY_NEEDS_LOWER16};
use mh_d3d12_raw::guids::{
    IID_ID3D12_COMMAND_ALLOCATOR, IID_ID3D12_COMMAND_QUEUE, IID_ID3D12_COMMAND_SIGNATURE,
    IID_ID3D12_DESCRIPTOR_HEAP, IID_ID3D12_DEVICE2, IID_ID3D12_FENCE,
    IID_ID3D12_GRAPHICS_COMMAND_LIST6, IID_ID3D12_PIPELINE_STATE, IID_ID3D12_RESOURCE,
};
use mh_d3d12_raw::types::{
    D3D12CommandListType, D3D12CommandQueueDesc, D3D12CommandSignatureDesc,
    D3D12ComputePipelineStateDesc, D3D12DescriptorHeapDesc, D3D12GpuDescriptorHandle,
    D3D12HeapProperties, D3D12IndexBufferView, D3D12IndirectArgRootDescriptor,
    D3D12IndirectArgumentDesc, D3D12IndirectArgumentDescUnion, D3D12PipelineStateStreamDesc,
    D3D12Range, D3D12ResourceBarrier, D3D12ResourceBarrierUnion, D3D12ResourceDesc,
    D3D12ResourceTransitionBarrier, D3D12RootConstants, D3D12RootDescriptor1,
    D3D12RootDescriptorTable1, D3D12RootParameter1, D3D12RootParameter1Union,
    D3D12ShaderBytecode, DxgiSampleDesc, D3D12_COMMAND_LIST_TYPE_DIRECT,
    D3D12_DESCRIPTOR_HEAP_FLAG_SHADER_VISIBLE, D3D12_DESCRIPTOR_HEAP_TYPE_CBV_SRV_UAV,
    D3D12_DESCRIPTOR_HEAP_TYPE_RTV, D3D12_FENCE_FLAG_NONE, D3D12_HEAP_FLAG_NONE,
    D3D12_HEAP_TYPE_DEFAULT, D3D12_HEAP_TYPE_READBACK, D3D12_HEAP_TYPE_UPLOAD,
    D3D12_INDIRECT_ARGUMENT_TYPE_DRAW, D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_DEPTH_STENCIL,
    D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_MS, D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_PRIMITIVE_TOPOLOGY,
    D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_PS, D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_ROOT_SIGNATURE,
    D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_VS, D3D_PRIMITIVE_TOPOLOGY_TRIANGLELIST,
    D3D12_PRIMITIVE_TOPOLOGY_TYPE_TRIANGLE, D3D12_RESOURCE_BARRIER_ALL_SUBRESOURCES,
    D3D12_RESOURCE_BARRIER_FLAG_NONE, D3D12_RESOURCE_BARRIER_TYPE_TRANSITION,
    D3D12_RESOURCE_FLAG_NONE,
    D3D12_RESOURCE_STATE_COPY_DEST, D3D12_RESOURCE_STATE_COPY_SOURCE,
    D3D12_RESOURCE_STATE_GENERIC_READ, D3D12_ROOT_PARAMETER_TYPE_32BIT_CONSTANTS,
    D3D12_ROOT_PARAMETER_TYPE_CBV, D3D12_ROOT_PARAMETER_TYPE_DESCRIPTOR_TABLE,
    D3D12_ROOT_SIGNATURE_FLAG_ALLOW_INPUT_ASSEMBLER_INPUT_LAYOUT,
    D3D12_ROOT_SIGNATURE_FLAG_NONE, D3D12_SHADER_VISIBILITY_ALL, D3D12_SHADER_VISIBILITY_PIXEL,
    D3D12_SHADER_VISIBILITY_VERTEX, DXGI_FORMAT_R16_UINT, DXGI_FORMAT_R8G8B8A8_UNORM,
};
use mh_d3d12_raw::vtables::{
    ID3D12CommandAllocator, ID3D12CommandList, ID3D12CommandQueue, ID3D12DescriptorHeap,
    ID3D12Device, ID3D12Device2, ID3D12Fence, ID3D12GraphicsCommandList,
    ID3D12GraphicsCommandList6, ID3D12Resource, ID3D12RootSignature, OpaqueSlot,
};
use mh_d3d12_raw::{ComPtr, DxcSession, RealD3D12, GUID, HRESULT};
use mh_dxil::meta::extract_ms_meta_from_dxbc;
use mh_emu::{EmuClOps, EmuDeviceOps, StreamView};
use mh_warmer::d3d12::{
    build_default_gfx_state_bytes, create_root_signature, serialize_rs, AlignedStreamBuf,
    DebugState,
};

// Constants not defined in `mh-d3d12-raw::types` for the render-target/readback path.
const D3D12_RESOURCE_DIMENSION_TEXTURE2D: u32 = 3;
const D3D12_RESOURCE_FLAG_ALLOW_RENDER_TARGET: u32 = 0x1;
const D3D12_RESOURCE_STATE_RENDER_TARGET: u32 = 0x4;
const D3D12_TEXTURE_LAYOUT_UNKNOWN: u32 = 0;
const D3D12_SRV_DIMENSION_BUFFER: u32 = 1;
const D3D12_DEFAULT_SHADER_4_COMPONENT_MAPPING: u32 = 0x1688;
const D3D12_TEXTURE_COPY_TYPE_SUBRESOURCE_INDEX: u32 = 0;
const D3D12_TEXTURE_COPY_TYPE_PLACED_FOOTPRINT: u32 = 1;
const RT_SIZE: u32 = 8;
const READBACK_ROW_PITCH: u32 = 256;
const READBACK_BYTES: u64 = (READBACK_ROW_PITCH as u64) * (RT_SIZE as u64);

pub const HOST_CS: &str = r#"
[numthreads(1, 1, 1)]
void main() {}
"#;

pub const FULLSCREEN_VS: &str = r#"
struct VSOut { float4 pos : SV_Position; };
VSOut main(uint id : SV_VertexID) {
    float2 p = float2((id << 1) & 2, id & 2);
    VSOut o;
    o.pos = float4(p * float2(2.0, -2.0) + float2(-1.0, 1.0), 0.0, 1.0);
    return o;
}
"#;

pub const COLOR_PS: &str = r#"
struct PSIn { float4 pos : SV_Position; };
float4 main(PSIn i) : SV_Target { return float4(0.25, 0.5, 0.75, 1.0); }
"#;

/// Mesh shader with `const_prim_count = 126 != max_prims = 128`: forces the
/// deterministic 3-pass compactor (`compactor_rs`) when TopologyCache is on.
pub const TOPO_MS_COMPACT: &str = r#"
struct VSOut { float4 pos : SV_Position; float3 nrm : NORMAL; };
[numthreads(128, 1, 1)]
[outputtopology("triangle")]
void main(uint gtid : SV_GroupThreadID, uint gid : SV_GroupID,
          out vertices VSOut verts[64], out indices uint3 tris[128])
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

/// Mesh shader with `const_prim_count = 128 == max_prims`: no compactor; with
/// TopologyCache auto it still exercises the trimmed `e.compute_rs`/`e.gfx_rs`
/// variants (direct FAST into persistent IB), and with TopologyCache off it
/// falls through to the generic FAST path using the same trimmed variants.
pub const TOPO_MS_FULL: &str = r#"
struct VSOut { float4 pos : SV_Position; float3 nrm : NORMAL; };
[numthreads(128, 1, 1)]
[outputtopology("triangle")]
void main(uint gtid : SV_GroupThreadID, uint gid : SV_GroupID,
          out vertices VSOut verts[64], out indices uint3 tris[128])
{
    SetMeshOutputCounts(64, 128);
    if (gtid < 64) {
        VSOut v;
        v.pos = float4(gtid * 0.01, gid * 0.01, 0.5, 1.0);
        v.nrm = float3(0, 0, 1);
        verts[gtid] = v;
    }
    if (gtid < 128) {
        tris[gtid] = uint3(gtid % 64, (gtid + 1) % 64, (gtid + 2) % 64);
    }
}
"#;

pub const TOPO_PS: &str = r#"
struct PSIn { float4 pos : SV_Position; float3 nrm : NORMAL; };
float4 main(PSIn i) : SV_Target { return float4(i.nrm * 0.5 + 0.5, 1.0); }
"#;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ScenarioKind {
    /// 8 root params mixing tables/CBVs/constants with PIXEL/VERTEX visibility;
    /// PIXEL/VERTEX params are trimmed from the compute variant.
    SmallCompactor,
    /// Host root signature of 61 DWORDs (56-64 range); PIXEL/VERTEX params trim
    /// the compute variant down to 3 user params (+4 aux = 7 total) so host
    /// indices 4/5/7 would hit/overrun the trimmed table if not restored.
    BigTrimmed,
}

#[derive(Clone, Copy, Debug)]
enum BindKind {
    Table(usize),
    Cbv,
    Consts(u32),
}

#[derive(Clone, Copy, Debug)]
struct ParamSpec {
    typ: u32,
    reg: u32,
    num: u32,
    vis: u32,
}

fn param_specs(kind: ScenarioKind, for_gfx: bool) -> Vec<ParamSpec> {
    let vis_all = D3D12_SHADER_VISIBILITY_ALL;
    let vis_pix = if for_gfx {
        D3D12_SHADER_VISIBILITY_PIXEL
    } else {
        D3D12_SHADER_VISIBILITY_ALL
    };
    let vis_vtx = if for_gfx {
        D3D12_SHADER_VISIBILITY_VERTEX
    } else {
        D3D12_SHADER_VISIBILITY_ALL
    };
    match kind {
        ScenarioKind::SmallCompactor => vec![
            ParamSpec { typ: D3D12_ROOT_PARAMETER_TYPE_DESCRIPTOR_TABLE, reg: 0, num: 0, vis: vis_all },
            ParamSpec { typ: D3D12_ROOT_PARAMETER_TYPE_CBV, reg: 0, num: 0, vis: vis_all },
            ParamSpec { typ: D3D12_ROOT_PARAMETER_TYPE_32BIT_CONSTANTS, reg: 1, num: 4, vis: vis_all },
            ParamSpec { typ: D3D12_ROOT_PARAMETER_TYPE_DESCRIPTOR_TABLE, reg: 1, num: 0, vis: vis_pix },
            ParamSpec { typ: D3D12_ROOT_PARAMETER_TYPE_DESCRIPTOR_TABLE, reg: 2, num: 0, vis: vis_all },
            ParamSpec { typ: D3D12_ROOT_PARAMETER_TYPE_32BIT_CONSTANTS, reg: 2, num: 4, vis: vis_all },
            ParamSpec { typ: D3D12_ROOT_PARAMETER_TYPE_CBV, reg: 3, num: 0, vis: vis_vtx },
            ParamSpec { typ: D3D12_ROOT_PARAMETER_TYPE_CBV, reg: 4, num: 0, vis: vis_all },
        ],
        ScenarioKind::BigTrimmed => vec![
            ParamSpec { typ: D3D12_ROOT_PARAMETER_TYPE_32BIT_CONSTANTS, reg: 0, num: 12, vis: vis_all },
            ParamSpec { typ: D3D12_ROOT_PARAMETER_TYPE_32BIT_CONSTANTS, reg: 3, num: 10, vis: vis_pix },
            ParamSpec { typ: D3D12_ROOT_PARAMETER_TYPE_32BIT_CONSTANTS, reg: 6, num: 7, vis: vis_vtx },
            ParamSpec { typ: D3D12_ROOT_PARAMETER_TYPE_32BIT_CONSTANTS, reg: 8, num: 10, vis: vis_pix },
            ParamSpec { typ: D3D12_ROOT_PARAMETER_TYPE_DESCRIPTOR_TABLE, reg: 0, num: 0, vis: vis_pix },
            ParamSpec { typ: D3D12_ROOT_PARAMETER_TYPE_32BIT_CONSTANTS, reg: 11, num: 12, vis: vis_all },
            ParamSpec { typ: D3D12_ROOT_PARAMETER_TYPE_32BIT_CONSTANTS, reg: 14, num: 7, vis: vis_vtx },
            ParamSpec { typ: D3D12_ROOT_PARAMETER_TYPE_CBV, reg: 16, num: 0, vis: vis_all },
        ],
    }
}

fn binding_plan(kind: ScenarioKind) -> Vec<BindKind> {
    match kind {
        ScenarioKind::SmallCompactor => vec![
            BindKind::Table(0),
            BindKind::Cbv,
            BindKind::Consts(4),
            BindKind::Table(1),
            BindKind::Table(2),
            BindKind::Consts(4),
            BindKind::Cbv,
            BindKind::Cbv,
        ],
        ScenarioKind::BigTrimmed => vec![
            BindKind::Consts(12),
            BindKind::Consts(10),
            BindKind::Consts(7),
            BindKind::Consts(10),
            BindKind::Table(0),
            BindKind::Consts(12),
            BindKind::Consts(7),
            BindKind::Cbv,
        ],
    }
}

#[allow(clippy::vec_box)]
fn build_root_params(specs: &[ParamSpec]) -> (Vec<D3D12RootParameter1>, Vec<Box<mh_d3d12_raw::types::D3D12DescriptorRange1>>) {
    let mut ranges: Vec<Box<mh_d3d12_raw::types::D3D12DescriptorRange1>> = Vec::new();
    let mut params = Vec::with_capacity(specs.len());
    for sp in specs {
        let p = match sp.typ {
            D3D12_ROOT_PARAMETER_TYPE_DESCRIPTOR_TABLE => {
                let range = Box::new(mh_d3d12_raw::types::D3D12DescriptorRange1 {
                    range_type: mh_d3d12_raw::types::D3D12_DESCRIPTOR_RANGE_TYPE_SRV,
                    num_descriptors: 1,
                    base_shader_register: sp.reg,
                    register_space: 0,
                    flags: mh_d3d12_raw::types::D3D12_DESCRIPTOR_RANGE_FLAG_NONE,
                    offset_in_descriptors_from_table_start: 0,
                });
                let ptr = &*range as *const _ as *const c_void;
                ranges.push(range);
                D3D12RootParameter1 {
                    parameter_type: D3D12_ROOT_PARAMETER_TYPE_DESCRIPTOR_TABLE,
                    data: D3D12RootParameter1Union {
                        descriptor_table: D3D12RootDescriptorTable1 {
                            num_descriptor_ranges: 1,
                            p_descriptor_ranges: ptr,
                        },
                    },
                    shader_visibility: sp.vis,
                }
            }
            D3D12_ROOT_PARAMETER_TYPE_32BIT_CONSTANTS => D3D12RootParameter1 {
                parameter_type: D3D12_ROOT_PARAMETER_TYPE_32BIT_CONSTANTS,
                data: D3D12RootParameter1Union {
                    constants: D3D12RootConstants {
                        shader_register: sp.reg,
                        register_space: 0,
                        num_32bit_values: sp.num,
                    },
                },
                shader_visibility: sp.vis,
            },
            _ => D3D12RootParameter1 {
                parameter_type: D3D12_ROOT_PARAMETER_TYPE_CBV,
                data: D3D12RootParameter1Union {
                    descriptor: D3D12RootDescriptor1 {
                        shader_register: sp.reg,
                        register_space: 0,
                        flags: mh_d3d12_raw::types::D3D12_ROOT_DESCRIPTOR_FLAG_NONE,
                    },
                },
                shader_visibility: sp.vis,
            },
        };
        params.push(p);
    }
    (params, ranges)
}

fn serialize_scenario_rs(
    d3d: &RealD3D12,
    kind: ScenarioKind,
    for_gfx: bool,
) -> Vec<u8> {
    let specs = param_specs(kind, for_gfx);
    let (params, _ranges) = build_root_params(&specs);
    let flags = if for_gfx {
        D3D12_ROOT_SIGNATURE_FLAG_ALLOW_INPUT_ASSEMBLER_INPUT_LAYOUT
    } else {
        D3D12_ROOT_SIGNATURE_FLAG_NONE
    };
    serialize_rs(d3d, &params, flags).expect("serialize scenario root signature")
}

// ---------------------------------------------------------------------------
// Local ABI structs for render-target / copy paths (OpaqueSlot slots)
// ---------------------------------------------------------------------------

#[repr(C)]
#[derive(Clone, Copy)]
struct D3D12Viewport {
    top_left_x: f32,
    top_left_y: f32,
    width: f32,
    height: f32,
    min_depth: f32,
    max_depth: f32,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct D3D12BufferSrv {
    first_element: u64,
    num_elements: u32,
    structure_byte_stride: u32,
    flags: u32,
    _pad: u32,
}

#[repr(C)]
#[derive(Clone, Copy)]
union D3D12SrvUnion {
    buffer: D3D12BufferSrv,
    _raw: [u64; 3],
}

#[repr(C)]
#[derive(Clone, Copy)]
struct D3D12ShaderResourceViewDesc {
    format: u32,
    view_dimension: u32,
    shader4_component_mapping: u32,
    _pad: u32,
    data: D3D12SrvUnion,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct D3D12PlacedSubresourceFootprint {
    offset: u64,
    format: u32,
    width: u32,
    height: u32,
    depth: u32,
    row_pitch: u32,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct D3D12ClearValue {
    format: u32,
    color: [f32; 4],
}

#[repr(C)]
#[derive(Clone, Copy)]
union D3D12TextureCopyLocationUnion {
    placed_footprint: D3D12PlacedSubresourceFootprint,
    subresource_index: u32,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct D3D12TextureCopyLocation {
    resource: *mut c_void,
    typ: u32,
    _pad: u32,
    data: D3D12TextureCopyLocationUnion,
}

type PfnCreateSrv = unsafe extern "system" fn(
    *mut ID3D12Device,
    *mut c_void,
    *const D3D12ShaderResourceViewDesc,
    mh_d3d12_raw::types::D3D12CpuDescriptorHandle,
);
type PfnCreateRtv = unsafe extern "system" fn(
    *mut ID3D12Device,
    *mut c_void,
    *const c_void,
    mh_d3d12_raw::types::D3D12CpuDescriptorHandle,
);
type PfnSetDescriptorHeaps =
    unsafe extern "system" fn(*mut ID3D12GraphicsCommandList, u32, *const *mut c_void);
type PfnOmSetRenderTargets = unsafe extern "system" fn(
    *mut ID3D12GraphicsCommandList,
    u32,
    *const mh_d3d12_raw::types::D3D12CpuDescriptorHandle,
    i32,
    *const mh_d3d12_raw::types::D3D12CpuDescriptorHandle,
);
type PfnClearRtv = unsafe extern "system" fn(
    *mut ID3D12GraphicsCommandList,
    mh_d3d12_raw::types::D3D12CpuDescriptorHandle,
    *const [f32; 4],
    u32,
    *const mh_d3d12_raw::types::D3D12Rect,
);
type PfnRsSetViewports =
    unsafe extern "system" fn(*mut ID3D12GraphicsCommandList, u32, *const D3D12Viewport);
type PfnRsSetScissorRects = unsafe extern "system" fn(
    *mut ID3D12GraphicsCommandList,
    u32,
    *const mh_d3d12_raw::types::D3D12Rect,
);
type PfnCopyTextureRegion = unsafe extern "system" fn(
    *mut ID3D12GraphicsCommandList,
    *const D3D12TextureCopyLocation,
    u32,
    u32,
    u32,
    *const D3D12TextureCopyLocation,
    *const c_void,
);

unsafe fn cl_set_descriptor_heaps(cl: *mut ID3D12GraphicsCommandList, heap: &ComPtr<ID3D12DescriptorHeap>) {
    // SAFETY: `cl` is a live ID3D12GraphicsCommandList whose vtable is valid.
    let slot: OpaqueSlot = unsafe { (*(*cl).vtbl).set_descriptor_heaps };
    // SAFETY: slot 28 is `SetDescriptorHeaps(UINT, ID3D12DescriptorHeap* const*)`.
    let f = unsafe { core::mem::transmute::<OpaqueSlot, PfnSetDescriptorHeaps>(slot) };
    let raw = heap.as_ptr() as *mut c_void;
    // SAFETY: `cl` is live and `raw` points to a live shader-visible heap.
    unsafe { f(cl, 1, &raw as *const *mut c_void) };
}

unsafe fn cl_om_set_render_targets(
    cl: *mut ID3D12GraphicsCommandList,
    rtv: mh_d3d12_raw::types::D3D12CpuDescriptorHandle,
) {
    // SAFETY: `cl` is a live ID3D12GraphicsCommandList whose vtable is valid.
    let slot: OpaqueSlot = unsafe { (*(*cl).vtbl).om_set_render_targets };
    // SAFETY: slot 46 is `OMSetRenderTargets(UINT, const D3D12_CPU_DESCRIPTOR_HANDLE*, BOOL, const D3D12_CPU_DESCRIPTOR_HANDLE*)`.
    let f = unsafe { core::mem::transmute::<OpaqueSlot, PfnOmSetRenderTargets>(slot) };
    let rtvs = [rtv];
    // SAFETY: `cl` is live and `rtvs` holds one valid RTV handle.
    unsafe { f(cl, 1, rtvs.as_ptr(), 0, ptr::null()) };
}

unsafe fn cl_clear_rtv(
    cl: *mut ID3D12GraphicsCommandList,
    rtv: mh_d3d12_raw::types::D3D12CpuDescriptorHandle,
) {
    // SAFETY: `cl` is a live ID3D12GraphicsCommandList whose vtable is valid.
    let slot: OpaqueSlot = unsafe { (*(*cl).vtbl).clear_render_target_view };
    // SAFETY: slot 48 is `ClearRenderTargetView(D3D12_CPU_DESCRIPTOR_HANDLE, const FLOAT[4], UINT, const D3D12_RECT*)`.
    let f = unsafe { core::mem::transmute::<OpaqueSlot, PfnClearRtv>(slot) };
    let color = [0.0f32, 0.0, 0.0, 0.0];
    // SAFETY: `cl` is live and `rtv` is a live RTV handle.
    unsafe { f(cl, rtv, &color as *const [f32; 4], 0, ptr::null()) };
}

unsafe fn cl_set_viewport_scissor(cl: *mut ID3D12GraphicsCommandList) {
    // SAFETY: `cl` is a live ID3D12GraphicsCommandList whose vtable is valid.
    let vslot: OpaqueSlot = unsafe { (*(*cl).vtbl).rs_set_viewports };
    // SAFETY: slot 21 is `RSSetViewports(UINT, const D3D12_VIEWPORT*)`.
    let vf = unsafe { core::mem::transmute::<OpaqueSlot, PfnRsSetViewports>(vslot) };
    let vp = D3D12Viewport {
        top_left_x: 0.0,
        top_left_y: 0.0,
        width: RT_SIZE as f32,
        height: RT_SIZE as f32,
        min_depth: 0.0,
        max_depth: 1.0,
    };
    // SAFETY: `cl` is live and `vp` is a valid viewport.
    unsafe { vf(cl, 1, &vp as *const D3D12Viewport) };

    // SAFETY: `cl` is a live ID3D12GraphicsCommandList whose vtable is valid.
    let sslot: OpaqueSlot = unsafe { (*(*cl).vtbl).rs_set_scissor_rects };
    // SAFETY: slot 22 is `RSSetScissorRects(UINT, const D3D12_RECT*)`.
    let sf = unsafe { core::mem::transmute::<OpaqueSlot, PfnRsSetScissorRects>(sslot) };
    let rect = mh_d3d12_raw::types::D3D12Rect {
        left: 0,
        top: 0,
        right: RT_SIZE as i32,
        bottom: RT_SIZE as i32,
    };
    // SAFETY: `cl` is live and `rect` is a valid scissor rect.
    unsafe { sf(cl, 1, &rect as *const _) };
}

unsafe fn cl_copy_texture_region(
    cl: *mut ID3D12GraphicsCommandList,
    dst: &D3D12TextureCopyLocation,
    src: &D3D12TextureCopyLocation,
) {
    // SAFETY: `cl` is a live ID3D12GraphicsCommandList whose vtable is valid.
    let slot: OpaqueSlot = unsafe { (*(*cl).vtbl).copy_texture_region };
    // SAFETY: slot 16 is `CopyTextureRegion(const D3D12_TEXTURE_COPY_LOCATION*, UINT, UINT, UINT, const D3D12_TEXTURE_COPY_LOCATION*, const D3D12_BOX*)`.
    let f = unsafe { core::mem::transmute::<OpaqueSlot, PfnCopyTextureRegion>(slot) };
    // SAFETY: `cl`, `dst`, and `src` are valid live objects.
    unsafe { f(cl, dst, 0, 0, 0, src, ptr::null()) };
}

// ---------------------------------------------------------------------------
// Real D3D12 vtable wrappers as EmuDeviceOps / EmuClOps (same shape as block2)
// ---------------------------------------------------------------------------

unsafe extern "system" fn wrap_create_compute_pso(
    dev: *mut ID3D12Device,
    desc: *const D3D12ComputePipelineStateDesc,
    riid: *const GUID,
    out: *mut *mut c_void,
) -> HRESULT {
    // SAFETY: `dev` is a live device supplied by the engine.
    unsafe {
        ((*(*dev).vtbl).create_compute_pipeline_state)(
            dev,
            desc as *const c_void,
            riid,
            out,
        )
    }
}

unsafe extern "system" fn wrap_create_gfx_pso(
    dev2: *mut ID3D12Device2,
    desc: *const D3D12PipelineStateStreamDesc,
    riid: *const GUID,
    out: *mut *mut c_void,
) -> HRESULT {
    // SAFETY: `dev2` is a live device supplied by the engine.
    unsafe { ((*(*dev2).vtbl).create_pipeline_state)(dev2, desc, riid, out) }
}

unsafe extern "system" fn wrap_create_buffer(
    dev: *mut ID3D12Device,
    heap_type: mh_d3d12_raw::types::D3D12HeapType,
    size: u64,
    flags: mh_d3d12_raw::types::D3D12ResourceFlags,
    initial_state: mh_d3d12_raw::types::D3D12ResourceStates,
    out: *mut *mut ID3D12Resource,
) -> HRESULT {
    let hp = D3D12HeapProperties {
        typ: heap_type,
        ..Default::default()
    };
    let rd = D3D12ResourceDesc {
        dimension: mh_d3d12_raw::types::D3D12_RESOURCE_DIMENSION_BUFFER,
        width: size,
        height: 1,
        depth_or_array_size: 1,
        mip_levels: 1,
        format: mh_d3d12_raw::types::DXGI_FORMAT_UNKNOWN,
        sample_desc: DxgiSampleDesc {
            count: 1,
            quality: 0,
        },
        layout: mh_d3d12_raw::types::D3D12_TEXTURE_LAYOUT_ROW_MAJOR,
        flags,
        ..Default::default()
    };
    // SAFETY: `dev` is live; `hp`/`rd` are valid stack structs.
    unsafe {
        ((*(*dev).vtbl).create_committed_resource)(
            dev,
            &hp,
            D3D12_HEAP_FLAG_NONE,
            &rd,
            initial_state,
            ptr::null(),
            &IID_ID3D12_RESOURCE,
            out as *mut *mut c_void,
        )
    }
}

unsafe extern "system" fn wrap_create_root_signature(
    dev: *mut ID3D12Device,
    node_mask: u32,
    blob: *const c_void,
    len: usize,
    riid: *const GUID,
    out: *mut *mut c_void,
) -> HRESULT {
    // SAFETY: `dev` is live and `blob` is readable for `len` bytes.
    unsafe { ((*(*dev).vtbl).create_root_signature)(dev, node_mask, blob, len, riid, out) }
}

unsafe extern "system" fn wrap_create_command_signature(
    dev: *mut ID3D12Device,
    desc: *const D3D12CommandSignatureDesc,
    root_sig: *mut ID3D12RootSignature,
    riid: *const GUID,
    out: *mut *mut c_void,
) -> HRESULT {
    // SAFETY: `dev` is live and `desc` is valid per caller contract.
    unsafe {
        ((*(*dev).vtbl).create_command_signature)(
            dev,
            desc,
            root_sig as *mut c_void,
            riid,
            out,
        )
    }
}

unsafe extern "system" fn wrap_resource_barrier(
    cl: *mut ID3D12GraphicsCommandList,
    num: u32,
    barriers: *const D3D12ResourceBarrier,
) {
    // SAFETY: `cl` is live and barriers are valid for `num` entries.
    unsafe { ((*(*cl).vtbl).resource_barrier)(cl, num, barriers as *const c_void) }
}

unsafe extern "system" fn wrap_set_pipeline_state(cl: *mut ID3D12GraphicsCommandList, pso: *mut c_void) {
    // SAFETY: `cl` is live.
    unsafe { ((*(*cl).vtbl).set_pipeline_state)(cl, pso) }
}

unsafe extern "system" fn wrap_set_compute_rs(cl: *mut ID3D12GraphicsCommandList, rs: *mut c_void) {
    // SAFETY: `cl` is live.
    unsafe { ((*(*cl).vtbl).set_compute_root_signature)(cl, rs) }
}

unsafe extern "system" fn wrap_set_graphics_rs(cl: *mut ID3D12GraphicsCommandList, rs: *mut c_void) {
    // SAFETY: `cl` is live.
    unsafe { ((*(*cl).vtbl).set_graphics_root_signature)(cl, rs) }
}

unsafe extern "system" fn wrap_set_compute_table(
    cl: *mut ID3D12GraphicsCommandList,
    idx: u32,
    h: D3D12GpuDescriptorHandle,
) {
    // SAFETY: `cl` is live.
    unsafe { ((*(*cl).vtbl).set_compute_root_descriptor_table)(cl, idx, h) }
}

unsafe extern "system" fn wrap_set_graphics_table(
    cl: *mut ID3D12GraphicsCommandList,
    idx: u32,
    h: D3D12GpuDescriptorHandle,
) {
    // SAFETY: `cl` is live.
    unsafe { ((*(*cl).vtbl).set_graphics_root_descriptor_table)(cl, idx, h) }
}

unsafe extern "system" fn wrap_set_compute_consts(
    cl: *mut ID3D12GraphicsCommandList,
    idx: u32,
    num: u32,
    data: *const c_void,
    off: u32,
) {
    // SAFETY: `cl` is live and `data` is valid for `num` u32 values.
    unsafe { ((*(*cl).vtbl).set_compute_root_32bit_constants)(cl, idx, num, data, off) }
}

unsafe extern "system" fn wrap_set_graphics_consts(
    cl: *mut ID3D12GraphicsCommandList,
    idx: u32,
    num: u32,
    data: *const c_void,
    off: u32,
) {
    // SAFETY: `cl` is live and `data` is valid for `num` u32 values.
    unsafe { ((*(*cl).vtbl).set_graphics_root_32bit_constants)(cl, idx, num, data, off) }
}

unsafe extern "system" fn wrap_set_compute_cbv(
    cl: *mut ID3D12GraphicsCommandList,
    idx: u32,
    va: u64,
) {
    // SAFETY: `cl` is live.
    unsafe { ((*(*cl).vtbl).set_compute_root_constant_buffer_view)(cl, idx, va) }
}

unsafe extern "system" fn wrap_set_graphics_cbv(
    cl: *mut ID3D12GraphicsCommandList,
    idx: u32,
    va: u64,
) {
    // SAFETY: `cl` is live.
    unsafe { ((*(*cl).vtbl).set_graphics_root_constant_buffer_view)(cl, idx, va) }
}

unsafe extern "system" fn wrap_set_compute_srv(
    cl: *mut ID3D12GraphicsCommandList,
    idx: u32,
    va: u64,
) {
    // SAFETY: `cl` is live.
    unsafe { ((*(*cl).vtbl).set_compute_root_shader_resource_view)(cl, idx, va) }
}

unsafe extern "system" fn wrap_set_graphics_srv(
    cl: *mut ID3D12GraphicsCommandList,
    idx: u32,
    va: u64,
) {
    // SAFETY: `cl` is live.
    unsafe { ((*(*cl).vtbl).set_graphics_root_shader_resource_view)(cl, idx, va) }
}

unsafe extern "system" fn wrap_set_compute_uav(
    cl: *mut ID3D12GraphicsCommandList,
    idx: u32,
    va: u64,
) {
    // SAFETY: `cl` is live.
    unsafe { ((*(*cl).vtbl).set_compute_root_unordered_access_view)(cl, idx, va) }
}

unsafe extern "system" fn wrap_set_graphics_uav(
    cl: *mut ID3D12GraphicsCommandList,
    idx: u32,
    va: u64,
) {
    // SAFETY: `cl` is live.
    unsafe { ((*(*cl).vtbl).set_graphics_root_unordered_access_view)(cl, idx, va) }
}

unsafe extern "system" fn wrap_ia_set_index_buffer(
    cl: *mut ID3D12GraphicsCommandList,
    view: *const D3D12IndexBufferView,
) {
    // SAFETY: `cl` is live and `view` is valid per contract.
    unsafe { ((*(*cl).vtbl).ia_set_index_buffer)(cl, view) }
}

unsafe extern "system" fn wrap_ia_set_primitive_topology(
    cl: *mut ID3D12GraphicsCommandList,
    topo: u32,
) {
    // SAFETY: `cl` is live.
    unsafe { ((*(*cl).vtbl).ia_set_primitive_topology)(cl, topo) }
}

unsafe extern "system" fn wrap_dispatch(cl: *mut ID3D12GraphicsCommandList, x: u32, y: u32, z: u32) {
    // SAFETY: `cl` is live.
    unsafe { ((*(*cl).vtbl).dispatch)(cl, x, y, z) }
}

unsafe extern "system" fn wrap_draw_indexed_instanced(
    cl: *mut ID3D12GraphicsCommandList,
    index_count: u32,
    instance_count: u32,
    start_index: u32,
    base_vertex: i32,
    start_instance: u32,
) {
    // SAFETY: `cl` is live.
    unsafe {
        ((*(*cl).vtbl).draw_indexed_instanced)(
            cl,
            index_count,
            instance_count,
            start_index,
            base_vertex,
            start_instance,
        )
    }
}

unsafe extern "system" fn wrap_draw_instanced(
    cl: *mut ID3D12GraphicsCommandList,
    vertex_count: u32,
    instance_count: u32,
    start_vertex: u32,
    start_instance: u32,
) {
    // SAFETY: `cl` is live.
    unsafe {
        ((*(*cl).vtbl).draw_instanced)(
            cl,
            vertex_count,
            instance_count,
            start_vertex,
            start_instance,
        )
    }
}

unsafe extern "system" fn wrap_execute_indirect(
    cl: *mut ID3D12GraphicsCommandList,
    sig: *mut c_void,
    max_count: u32,
    args: *mut c_void,
    args_offset: u64,
    count_buf: *mut c_void,
    count_offset: u64,
) {
    // SAFETY: `cl` is live and arguments follow the contract.
    unsafe {
        ((*(*cl).vtbl).execute_indirect)(
            cl,
            sig,
            max_count,
            args,
            args_offset,
            count_buf,
            count_offset,
        )
    }
}

unsafe extern "system" fn wrap_copy_buffer_region(
    cl: *mut ID3D12GraphicsCommandList,
    dst: *mut c_void,
    dst_offset: u64,
    src: *mut c_void,
    src_offset: u64,
    num_bytes: u64,
) {
    // SAFETY: `cl` is live and resources are valid per contract.
    unsafe {
        ((*(*cl).vtbl).copy_buffer_region)(cl, dst, dst_offset, src, src_offset, num_bytes)
    }
}

pub fn device_ops() -> EmuDeviceOps {
    EmuDeviceOps {
        create_compute_pso: Some(wrap_create_compute_pso),
        create_gfx_pso: Some(wrap_create_gfx_pso),
        create_buffer: Some(wrap_create_buffer),
        create_root_signature: Some(wrap_create_root_signature),
        create_command_signature: Some(wrap_create_command_signature),
    }
}

pub fn cl_ops() -> EmuClOps {
    EmuClOps {
        resource_barrier: Some(wrap_resource_barrier),
        set_pipeline_state: Some(wrap_set_pipeline_state),
        set_compute_rs: Some(wrap_set_compute_rs),
        set_graphics_rs: Some(wrap_set_graphics_rs),
        set_compute_table: Some(wrap_set_compute_table),
        set_graphics_table: Some(wrap_set_graphics_table),
        set_compute_consts: Some(wrap_set_compute_consts),
        set_graphics_consts: Some(wrap_set_graphics_consts),
        set_compute_cbv: Some(wrap_set_compute_cbv),
        set_graphics_cbv: Some(wrap_set_graphics_cbv),
        set_compute_srv: Some(wrap_set_compute_srv),
        set_graphics_srv: Some(wrap_set_graphics_srv),
        set_compute_uav: Some(wrap_set_compute_uav),
        set_graphics_uav: Some(wrap_set_graphics_uav),
        ia_set_index_buffer: Some(wrap_ia_set_index_buffer),
        ia_set_primitive_topology: Some(wrap_ia_set_primitive_topology),
        dispatch: Some(wrap_dispatch),
        draw_indexed_instanced: Some(wrap_draw_indexed_instanced),
        draw_instanced: Some(wrap_draw_instanced),
        execute_indirect: Some(wrap_execute_indirect),
        copy_buffer_region: Some(wrap_copy_buffer_region),
        end_query: None,
        resolve_query_data: None,
        create_buffer: Some(wrap_create_buffer),
        create_command_signature: Some(wrap_create_command_signature),
        create_compute_pso: Some(wrap_create_compute_pso),
        create_gfx_pso: Some(wrap_create_gfx_pso),
        create_root_signature: Some(wrap_create_root_signature),
    }
}

// ---------------------------------------------------------------------------
// Command objects
// ---------------------------------------------------------------------------

pub fn create_queue(dev: &ComPtr<ID3D12Device>) -> ComPtr<ID3D12CommandQueue> {
    let qdesc = D3D12CommandQueueDesc {
        typ: D3D12_COMMAND_LIST_TYPE_DIRECT as D3D12CommandListType,
        priority: 0,
        flags: 0,
        node_mask: 0,
    };
    let mut raw_queue: *mut c_void = ptr::null_mut();
    // SAFETY: `dev` is live and `qdesc` is valid.
    let qhr = unsafe {
        ((*(*dev.as_ptr()).vtbl).create_command_queue)(
            dev.as_ptr(),
            &qdesc,
            &IID_ID3D12_COMMAND_QUEUE,
            &mut raw_queue,
        )
    };
    assert!(qhr >= 0 && !raw_queue.is_null(), "CreateCommandQueue hr=0x{:08x}", qhr as u32);
    // SAFETY: CreateCommandQueue returned an owning queue.
    unsafe { ComPtr::from_raw(raw_queue as *mut ID3D12CommandQueue) }.unwrap()
}

pub fn create_cmd_objects(dev: &ComPtr<ID3D12Device>, queue: &ComPtr<ID3D12CommandQueue>) -> (ComPtr<ID3D12CommandAllocator>, ComPtr<ID3D12GraphicsCommandList6>, ComPtr<ID3D12Fence>) {
    let mut raw_alloc: *mut c_void = ptr::null_mut();
    // SAFETY: `dev` is live.
    let ahr = unsafe {
        ((*(*dev.as_ptr()).vtbl).create_command_allocator)(
            dev.as_ptr(),
            D3D12_COMMAND_LIST_TYPE_DIRECT,
            &IID_ID3D12_COMMAND_ALLOCATOR,
            &mut raw_alloc,
        )
    };
    assert!(ahr >= 0 && !raw_alloc.is_null(), "CreateCommandAllocator hr=0x{:08x}", ahr as u32);
    // SAFETY: CreateCommandAllocator returned an owning allocator.
    let alloc = unsafe { ComPtr::from_raw(raw_alloc as *mut ID3D12CommandAllocator) }.unwrap();

    let mut raw_cl: *mut c_void = ptr::null_mut();
    // SAFETY: `dev`, `alloc`, and IID match `ID3D12GraphicsCommandList6`.
    let clhr = unsafe {
        ((*(*dev.as_ptr()).vtbl).create_command_list)(
            dev.as_ptr(),
            0,
            D3D12_COMMAND_LIST_TYPE_DIRECT,
            alloc.as_ptr() as *mut c_void,
            ptr::null_mut(),
            &IID_ID3D12_GRAPHICS_COMMAND_LIST6,
            &mut raw_cl,
        )
    };
    assert!(clhr >= 0 && !raw_cl.is_null(), "CreateCommandList6 hr=0x{:08x}", clhr as u32);
    // SAFETY: CreateCommandList6 returned an owning command list.
    let cl = unsafe { ComPtr::from_raw(raw_cl as *mut ID3D12GraphicsCommandList6) }.unwrap();

    let mut raw_fence: *mut c_void = ptr::null_mut();
    // SAFETY: `dev` is live.
    let fhr = unsafe {
        ((*(*dev.as_ptr()).vtbl).create_fence)(
            dev.as_ptr(),
            0,
            D3D12_FENCE_FLAG_NONE,
            &IID_ID3D12_FENCE,
            &mut raw_fence,
        )
    };
    assert!(fhr >= 0 && !raw_fence.is_null(), "CreateFence hr=0x{:08x}", fhr as u32);
    // SAFETY: CreateFence returned an owning fence.
    let fence = unsafe { ComPtr::from_raw(raw_fence as *mut ID3D12Fence) }.unwrap();
    let _ = queue;
    (alloc, cl, fence)
}

pub fn wait_fence(fence: &ComPtr<ID3D12Fence>, value: u64) {
    let deadline = Instant::now() + Duration::from_secs(30);
    loop {
        // SAFETY: `fence` is live.
        let v = unsafe { ((*(*fence.as_ptr()).vtbl).get_completed_value)(fence.as_ptr()) };
        if v >= value {
            return;
        }
        if Instant::now() > deadline {
            panic!("fence wait timeout (target={value} got={v})");
        }
        std::thread::sleep(Duration::from_millis(5));
    }
}

fn disable_depth_in_gfx_state(bytes: &mut [u8]) {
    let desc = D3D12PipelineStateStreamDesc {
        size_in_bytes: bytes.len(),
        p_pipeline_state_subobject_stream: bytes.as_mut_ptr() as *mut c_void,
    };
    // SAFETY: `desc` points to `bytes` which stays alive for the parse.
    let sv = unsafe { StreamView::parse(&desc) };
    assert!(sv.ok, "synthetic gfx state must parse");
    let base = bytes.as_ptr() as usize;
    let mut off_opt = None;
    for it in &sv.items {
        if it.typ == D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_DEPTH_STENCIL {
            off_opt = Some(it.ptr as usize - base);
            break;
        }
    }
    drop(sv);
    let off = off_opt.expect("DEPTH_STENCIL subobject present");
    // SubObj<D3D12DepthStencilDesc>: type u32 at +0, depth_enable i32 at +4.
    bytes[off + 4..off + 8].copy_from_slice(&0i32.to_le_bytes());
}

fn create_buffer_upload(
    dev: &ComPtr<ID3D12Device>,
    size: u64,
    heap: mh_d3d12_raw::types::D3D12HeapType,
    initial_state: mh_d3d12_raw::types::D3D12ResourceStates,
) -> ComPtr<ID3D12Resource> {
    let mut raw: *mut ID3D12Resource = ptr::null_mut();
    // SAFETY: `dev` is live; wrap_create_buffer is the unhooked-style helper.
    let hr = unsafe {
        wrap_create_buffer(
            dev.as_ptr(),
            heap,
            size,
            D3D12_RESOURCE_FLAG_NONE,
            initial_state,
            &mut raw,
        )
    };
    assert!(hr >= 0 && !raw.is_null(), "CreateCommittedResource buffer hr=0x{:08x}", hr as u32);
    // SAFETY: create succeeded.
    unsafe { ComPtr::from_raw(raw) }.unwrap()
}

fn create_texture2d_rt(dev: &ComPtr<ID3D12Device>) -> ComPtr<ID3D12Resource> {
    let hp = D3D12HeapProperties {
        typ: D3D12_HEAP_TYPE_DEFAULT,
        ..Default::default()
    };
    let rd = D3D12ResourceDesc {
        dimension: D3D12_RESOURCE_DIMENSION_TEXTURE2D,
        alignment: 0,
        width: u64::from(RT_SIZE),
        height: RT_SIZE,
        depth_or_array_size: 1,
        mip_levels: 1,
        format: DXGI_FORMAT_R8G8B8A8_UNORM,
        sample_desc: DxgiSampleDesc { count: 1, quality: 0 },
        layout: D3D12_TEXTURE_LAYOUT_UNKNOWN,
        flags: D3D12_RESOURCE_FLAG_ALLOW_RENDER_TARGET,
    };
    let clear_value = D3D12ClearValue {
        format: DXGI_FORMAT_R8G8B8A8_UNORM,
        color: [0.0, 0.0, 0.0, 0.0],
    };
    let mut raw: *mut c_void = ptr::null_mut();
    // SAFETY: `dev` is live and `hp`/`rd`/`clear_value` are valid stack structs.
    let hr = unsafe {
        ((*(*dev.as_ptr()).vtbl).create_committed_resource)(
            dev.as_ptr(),
            &hp,
            D3D12_HEAP_FLAG_NONE,
            &rd,
            D3D12_RESOURCE_STATE_RENDER_TARGET,
            &clear_value as *const _ as *const c_void,
            &IID_ID3D12_RESOURCE,
            &mut raw,
        )
    };
    assert!(hr >= 0 && !raw.is_null(), "CreateCommittedResource RT hr=0x{:08x}", hr as u32);
    // SAFETY: create succeeded.
    unsafe { ComPtr::from_raw(raw as *mut ID3D12Resource) }.unwrap()
}

fn create_descriptor_heap(
    dev: &ComPtr<ID3D12Device>,
    typ: u32,
    count: u32,
    flags: u32,
) -> ComPtr<ID3D12DescriptorHeap> {
    let hd = D3D12DescriptorHeapDesc {
        typ,
        num_descriptors: count,
        flags,
        node_mask: 0,
    };
    let mut raw: *mut c_void = ptr::null_mut();
    // SAFETY: `dev` is live and `hd` is valid.
    let hr = unsafe {
        ((*(*dev.as_ptr()).vtbl).create_descriptor_heap)(
            dev.as_ptr(),
            &hd,
            &IID_ID3D12_DESCRIPTOR_HEAP,
            &mut raw,
        )
    };
    assert!(hr >= 0 && !raw.is_null(), "CreateDescriptorHeap hr=0x{:08x}", hr as u32);
    // SAFETY: create succeeded.
    unsafe { ComPtr::from_raw(raw as *mut ID3D12DescriptorHeap) }.unwrap()
}

fn create_srv(dev: &ComPtr<ID3D12Device>, res: &ComPtr<ID3D12Resource>, cpu: mh_d3d12_raw::types::D3D12CpuDescriptorHandle) {
    let desc = D3D12ShaderResourceViewDesc {
        format: mh_d3d12_raw::types::DXGI_FORMAT_UNKNOWN,
        view_dimension: D3D12_SRV_DIMENSION_BUFFER,
        shader4_component_mapping: D3D12_DEFAULT_SHADER_4_COMPONENT_MAPPING,
        _pad: 0,
        data: D3D12SrvUnion {
            buffer: D3D12BufferSrv {
                first_element: 0,
                num_elements: 16,
                structure_byte_stride: 4,
                flags: 0,
                _pad: 0,
            },
        },
    };
    // SAFETY: `dev` is a live ID3D12Device whose vtable is valid.
    let slot: OpaqueSlot = unsafe { (*(*dev.as_ptr()).vtbl).create_shader_resource_view };
    // SAFETY: slot 18 is `CreateShaderResourceView(ID3D12Resource*, const D3D12_SHADER_RESOURCE_VIEW_DESC*, D3D12_CPU_DESCRIPTOR_HANDLE)`.
    let f = unsafe { core::mem::transmute::<OpaqueSlot, PfnCreateSrv>(slot) };
    // SAFETY: `dev`, `res`, and `desc` are valid and live.
    unsafe { f(dev.as_ptr(), res.as_ptr() as *mut c_void, &desc as *const _, cpu) };
}

fn create_rtv(dev: &ComPtr<ID3D12Device>, res: &ComPtr<ID3D12Resource>, cpu: mh_d3d12_raw::types::D3D12CpuDescriptorHandle) {
    // SAFETY: `dev` is a live ID3D12Device whose vtable is valid.
    let slot: OpaqueSlot = unsafe { (*(*dev.as_ptr()).vtbl).create_render_target_view };
    // SAFETY: slot 20 is `CreateRenderTargetView(ID3D12Resource*, const D3D12_RENDER_TARGET_VIEW_DESC*, D3D12_CPU_DESCRIPTOR_HANDLE)`.
    let f = unsafe { core::mem::transmute::<OpaqueSlot, PfnCreateRtv>(slot) };
    // SAFETY: `dev` and `res` are live; null desc uses the resource format.
    unsafe { f(dev.as_ptr(), res.as_ptr() as *mut c_void, ptr::null(), cpu) };
}

fn create_compute_pso(
    dev: &ComPtr<ID3D12Device>,
    rs: &ComPtr<ID3D12RootSignature>,
    cs: &[u8],
) -> ComPtr<mh_d3d12_raw::vtables::ID3D12PipelineState> {
    let desc = D3D12ComputePipelineStateDesc {
        p_root_signature: rs.as_ptr() as *mut c_void,
        cs: D3D12ShaderBytecode {
            p_shader_bytecode: cs.as_ptr() as *const c_void,
            bytecode_length: cs.len(),
        },
        node_mask: 0,
        cached_pso: mh_d3d12_raw::types::D3D12CachedPipelineState {
            p_cached_blob: ptr::null(),
            cached_blob_size_in_bytes: 0,
        },
        flags: 0,
    };
    let mut raw: *mut c_void = ptr::null_mut();
    // SAFETY: `dev` is live and `desc`/`cs` stay alive for the call.
    let hr = unsafe {
        ((*(*dev.as_ptr()).vtbl).create_compute_pipeline_state)(
            dev.as_ptr(),
            &desc as *const _ as *const c_void,
            &IID_ID3D12_PIPELINE_STATE,
            &mut raw,
        )
    };
    assert!(hr >= 0 && !raw.is_null(), "CreateComputePipelineState hr=0x{:08x}", hr as u32);
    // SAFETY: create succeeded.
    unsafe { ComPtr::from_raw(raw as *mut mh_d3d12_raw::vtables::ID3D12PipelineState) }.unwrap()
}

fn create_normal_gfx_pso(
    dev2: &ComPtr<ID3D12Device2>,
    rs: &ComPtr<ID3D12RootSignature>,
    vs: &[u8],
    ps: &[u8],
) -> ComPtr<mh_d3d12_raw::vtables::ID3D12PipelineState> {
    let mut gfx_state = build_default_gfx_state_bytes();
    disable_depth_in_gfx_state(&mut gfx_state);
    let mut stream = AlignedStreamBuf::from_bytes_aligned(&gfx_state).expect("gfx state stream");
    stream.append_empty_input_layout();
    stream.append(
        D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_ROOT_SIGNATURE,
        rs.as_ptr() as *mut c_void,
    );
    stream.append(
        D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_VS,
        D3D12ShaderBytecode {
            p_shader_bytecode: vs.as_ptr() as *const c_void,
            bytecode_length: vs.len(),
        },
    );
    stream.append(
        D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_PS,
        D3D12ShaderBytecode {
            p_shader_bytecode: ps.as_ptr() as *const c_void,
            bytecode_length: ps.len(),
        },
    );
    stream.append(
        D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_PRIMITIVE_TOPOLOGY,
        D3D12_PRIMITIVE_TOPOLOGY_TYPE_TRIANGLE,
    );
    let desc = stream.as_mut_stream_desc();
    let mut raw: *mut c_void = ptr::null_mut();
    // SAFETY: `dev2`, `desc`, and referenced shaders/RS stay alive.
    let hr = unsafe {
        ((*(*dev2.as_ptr()).vtbl).create_pipeline_state)(
            dev2.as_ptr(),
            &desc,
            &IID_ID3D12_PIPELINE_STATE,
            &mut raw,
        )
    };
    assert_eq!(hr, 0, "normal gfx PSO creation failed hr=0x{:08x}", hr as u32);
    // SAFETY: create succeeded.
    unsafe { ComPtr::from_raw(raw as *mut mh_d3d12_raw::vtables::ID3D12PipelineState) }.unwrap()
}

fn create_mesh_pso(
    dev2: &ComPtr<ID3D12Device2>,
    rs: &ComPtr<ID3D12RootSignature>,
    ms_dxil: &[u8],
    ps_dxil: &[u8],
) -> *mut c_void {
    let mut gfx_state = build_default_gfx_state_bytes();
    disable_depth_in_gfx_state(&mut gfx_state);
    let mut stream = AlignedStreamBuf::from_bytes_aligned(&gfx_state).expect("mesh stream");
    stream.append(
        D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_MS,
        D3D12ShaderBytecode {
            p_shader_bytecode: ms_dxil.as_ptr() as *const c_void,
            bytecode_length: ms_dxil.len(),
        },
    );
    stream.append(
        D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_PS,
        D3D12ShaderBytecode {
            p_shader_bytecode: ps_dxil.as_ptr() as *const c_void,
            bytecode_length: ps_dxil.len(),
        },
    );
    stream.append(
        D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_ROOT_SIGNATURE,
        rs.as_ptr() as *mut c_void,
    );
    let sdesc = stream.as_mut_stream_desc();
    // SAFETY: `stream` stays alive while `sv` is used.
    let sv = unsafe { StreamView::parse(&sdesc) };
    assert!(sv.ok, "runtime mesh stream failed to parse");
    let eops = device_ops();
    let mut out_pso: *mut c_void = ptr::null_mut();
    // SAFETY: `dev2`, stream view, riid, out, and ops satisfy engine contract.
    let hr = unsafe {
        mh_emu::handle_create_mesh_pipeline_state(
            dev2.as_ptr(),
            &sv,
            &IID_ID3D12_PIPELINE_STATE,
            &mut out_pso,
            &eops,
        )
    };
    assert_eq!(hr, 0, "mesh PSO creation failed hr=0x{:08x}", hr as u32);
    assert!(!out_pso.is_null());
    out_pso
}

#[allow(clippy::too_many_arguments)]
unsafe fn bind_one_param(
    cl: *mut ID3D12GraphicsCommandList,
    cl_addr: usize,
    graphics: bool,
    idx: usize,
    kind: BindKind,
    gpu_base: D3D12GpuDescriptorHandle,
    gpu_inc: u32,
    data_va: u64,
) {
    match kind {
        BindKind::Table(slot) => {
            let h = D3D12GpuDescriptorHandle {
                ptr: gpu_base.ptr + u64::from(gpu_inc) * (slot as u64),
            };
            mh_emu::trace_host_root_param(graphics, idx as u32, "SetRootDescriptorTable", cl_addr);
            // SAFETY: `cl` is live and `h` points into the bound shader-visible heap.
            unsafe {
                if graphics {
                    wrap_set_graphics_table(cl, idx as u32, h);
                } else {
                    wrap_set_compute_table(cl, idx as u32, h);
                }
            }
            mh_emu::track::on_cmd_root_table(cl_addr, graphics, idx as u32, h.ptr);
        }
        BindKind::Cbv => {
            mh_emu::trace_host_root_param(graphics, idx as u32, "SetRootConstantBufferView", cl_addr);
            // SAFETY: `cl` is live and `data_va` is a live 256-byte-aligned CBV VA.
            unsafe {
                if graphics {
                    wrap_set_graphics_cbv(cl, idx as u32, data_va);
                } else {
                    wrap_set_compute_cbv(cl, idx as u32, data_va);
                }
            }
            mh_emu::track::on_cmd_root_va(cl_addr, graphics, 0, idx as u32, data_va);
        }
        BindKind::Consts(n) => {
            let vals = vec![0x1000u32 + idx as u32; n as usize];
            mh_emu::trace_host_root_param(graphics, idx as u32, "SetRoot32BitConstants", cl_addr);
            // SAFETY: `cl` is live and `vals` is valid for `n` u32 values.
            unsafe {
                if graphics {
                    wrap_set_graphics_consts(
                        cl,
                        idx as u32,
                        n,
                        vals.as_ptr() as *const c_void,
                        0,
                    );
                } else {
                    wrap_set_compute_consts(
                        cl,
                        idx as u32,
                        n,
                        vals.as_ptr() as *const c_void,
                        0,
                    );
                }
            }
            mh_emu::track::on_cmd_root_const_n(cl_addr, graphics, idx as u32, &vals, 0);
        }
    }
}

fn trace_event_positions(lines: &[&str], event: &str) -> Vec<usize> {
    let needle = format!("\"event\":\"{event}\"");
    lines
        .iter()
        .enumerate()
        .filter(|(_, l)| l.contains(&needle))
        .map(|(i, _)| i)
        .collect()
}

fn new_trace_lines(before: &str, after: &str) -> Vec<String> {
    assert!(
        after.len() >= before.len() && after.starts_with(before),
        "capture.jsonl must be append-only"
    );
    after[before.len()..]
        .lines()
        .filter(|l| l.contains("\"type\":\"roots_trace\""))
        .map(str::to_string)
        .collect()
}

/// Runs one full host/compute -> DispatchMesh emulation -> host compute root
/// params + Dispatch -> host graphics root params + DrawInstanced +
/// ExecuteIndirect flow with real GPU and Debug Layer validation.
#[allow(clippy::too_many_arguments)]
pub fn run_scenario(
    d3d: &RealD3D12,
    dxc: &DxcSession,
    dev: &ComPtr<ID3D12Device>,
    queue: &ComPtr<ID3D12CommandQueue>,
    debug: &DebugState,
    log_dir: &Path,
    kind: ScenarioKind,
    expect_topology_path: bool,
    expect_compactor: bool,
) {
    // SAFETY: `dev` is live during the test.
    let dev2 = unsafe { dev.query_interface::<ID3D12Device2>(&IID_ID3D12_DEVICE2) }.unwrap();
    let cops = cl_ops();

    // --- Root signatures ---------------------------------------------------
    let host_cs_blob = serialize_scenario_rs(d3d, kind, false);
    let host_cs_rs = create_root_signature(dev, &host_cs_blob).expect("CreateRootSignature host_cs_rs");

    let raw_gfx_blob = serialize_scenario_rs(d3d, kind, true);
    let host_gfx_blob =
        mh_emu::canonicalize_root_signature(&raw_gfx_blob).unwrap_or(raw_gfx_blob);
    let rw = mh_emu::build_root_signature_variants(&host_gfx_blob, false)
        .expect("build_root_signature_variants");
    assert!(rw.rewrite_gfx && !rw.gfx_blob.is_empty() && !rw.compute_blob.is_empty());
    match kind {
        ScenarioKind::SmallCompactor => {
            assert_eq!(rw.compute_param_map[3], -1, "PIXEL table trimmed from compute variant");
            assert_eq!(rw.compute_param_map[6], -1, "VERTEX CBV trimmed from compute variant");
            assert_eq!(rw.gfx_param_map[6], -1, "VERTEX CBV trimmed from gfx variant");
            assert!(rw.compute_param_map[4] >= 0 && rw.gfx_param_map[4] == 4);
        }
        ScenarioKind::BigTrimmed => {
            assert_eq!(
                rw.compute_param_map,
                vec![0, -1, -1, -1, -1, 1, -1, 2],
                "compute variant keeps only ALL params 0/5/7"
            );
            // 3 user params + 4 aux params = 7 total; host indices 4/5/7 would
            // hit/overrun the trimmed table if not restored.
            assert_eq!(rw.emu_off_compute, 6);
            assert_eq!(rw.emu_off_compute as usize + 1, 7);
            assert_eq!(rw.gfx_param_map[4], 3);
            assert_eq!(rw.gfx_param_map[5], 4);
            assert_eq!(rw.gfx_param_map[7], 5);
        }
    }
    let host_gfx_rs = create_root_signature(dev, &host_gfx_blob).expect("CreateRootSignature host_gfx_rs");
    let host_gfx_rs_ptr = host_gfx_rs.as_ptr() as usize;
    let host_cs_rs_ptr = host_cs_rs.as_ptr() as usize;
    let gfx_aux = create_root_signature(dev, &rw.gfx_blob).expect("CreateRootSignature gfx aux");
    let compute_aux =
        create_root_signature(dev, &rw.compute_blob).expect("CreateRootSignature compute aux");
    // SAFETY: `host_gfx_rs` is live; aux pointers transfer their owning refs
    // exactly once; `host_gfx_blob`/`rw` outlive the call.
    unsafe {
        mh_emu::register_root_signature_ext(
            host_gfx_rs_ptr as *mut ID3D12RootSignature,
            0,
            &host_gfx_blob,
            &rw,
            gfx_aux.into_raw(),
            compute_aux.into_raw(),
        );
    }

    // --- PSOs --------------------------------------------------------------
    let cs_dxil = dxc.compile_hlsl(HOST_CS, "cs_6_5", "main").expect("compile CS");
    let compute_pso = create_compute_pso(dev, &host_cs_rs, &cs_dxil);

    let vs_dxil = dxc.compile_hlsl(FULLSCREEN_VS, "vs_6_0", "main").expect("compile VS");
    let ps_dxil = dxc.compile_hlsl(COLOR_PS, "ps_6_0", "main").expect("compile PS");
    let normal_gfx_pso = create_normal_gfx_pso(&dev2, &host_gfx_rs, &vs_dxil, &ps_dxil);

    let ms_src = if expect_compactor {
        TOPO_MS_COMPACT
    } else {
        TOPO_MS_FULL
    };
    let ms_dxil = dxc.compile_hlsl(ms_src, "ms_6_5", "main").expect("compile MS");
    let topo_ps_dxil = dxc.compile_hlsl(TOPO_PS, "ps_6_5", "main").expect("compile TOPO PS");
    // Sanity check the layout metadata (parity with block2 forensic case).
    let ms_meta = extract_ms_meta_from_dxbc(&ms_dxil).expect("extract MS meta");
    assert_eq!(ms_meta.shader_max_prims, 128);
    assert_eq!(ms_meta.shader_max_verts, 64);
    let _ = compute_layout_hash(&LayoutKey {
        layout_version: 1,
        convert_abi: mh_abi::registry::CONVERT_ABI_CURRENT,
        dxil_ms_hash: sha256_u64(&ms_dxil),
        dxil_ps_hash: sha256_u64(&topo_ps_dxil),
        dxil_as_hash: 0,
        root_sig_hash: sha256_u64(&host_gfx_blob),
        numthreads_x: ms_meta.numthreads_x,
        numthreads_y: ms_meta.numthreads_y,
        numthreads_z: ms_meta.numthreads_z,
        shader_max_verts: ms_meta.shader_max_verts,
        shader_max_prims: ms_meta.shader_max_prims,
        output_topology: ms_meta.output_topology,
        policy: if ms_meta.needs_lower16 {
            LAYOUT_POLICY_NEEDS_LOWER16
        } else {
            0
        },
    })
    .expect("layout_hash");
    let mesh_pso = create_mesh_pso(&dev2, &host_gfx_rs, &ms_dxil, &topo_ps_dxil);
    let mesh_pso_ptr = mesh_pso as usize;

    // --- Resources ---------------------------------------------------------
    let data_buf = create_buffer_upload(
        dev,
        1024,
        D3D12_HEAP_TYPE_UPLOAD,
        D3D12_RESOURCE_STATE_GENERIC_READ,
    );
    let mut mapped: *mut c_void = ptr::null_mut();
    let range = D3D12Range { begin: 0, end: 0 };
    // SAFETY: `data_buf` is a live 1024-byte upload buffer.
    let mhr = unsafe {
        ((*(*data_buf.as_ptr()).vtbl).map)(data_buf.as_ptr(), 0, &range, &mut mapped)
    };
    assert!(mhr >= 0 && !mapped.is_null(), "Map data_buf hr=0x{:08x}", mhr as u32);
    // SAFETY: `mapped` is writable for 1024 bytes.
    unsafe {
        ptr::write_bytes(mapped as *mut u8, 0, 1024);
        ((*(*data_buf.as_ptr()).vtbl).unmap)(data_buf.as_ptr(), 0, ptr::null());
    }
    // SAFETY: valid buffer resource.
    let data_va = unsafe { ((*(*data_buf.as_ptr()).vtbl).get_gpu_virtual_address)(data_buf.as_ptr()) };
    assert_ne!(data_va, 0);

    let ib_buf = create_buffer_upload(
        dev,
        256,
        D3D12_HEAP_TYPE_UPLOAD,
        D3D12_RESOURCE_STATE_GENERIC_READ,
    );
    // SAFETY: valid buffer resource.
    let ib_va = unsafe { ((*(*ib_buf.as_ptr()).vtbl).get_gpu_virtual_address)(ib_buf.as_ptr()) };
    assert_ne!(ib_va, 0);

    let rt_res = create_texture2d_rt(dev);
    let rb_res = create_buffer_upload(
        dev,
        READBACK_BYTES,
        D3D12_HEAP_TYPE_READBACK,
        D3D12_RESOURCE_STATE_COPY_DEST,
    );

    let srv_heap = create_descriptor_heap(
        dev,
        D3D12_DESCRIPTOR_HEAP_TYPE_CBV_SRV_UAV,
        4,
        D3D12_DESCRIPTOR_HEAP_FLAG_SHADER_VISIBLE,
    );
    let mut cpu_start = mh_d3d12_raw::types::D3D12CpuDescriptorHandle::default();
    let mut gpu_start = D3D12GpuDescriptorHandle::default();
    // SAFETY: `srv_heap` is live; out structs are writable.
    unsafe {
        ((*(*srv_heap.as_ptr()).vtbl).get_cpu_descriptor_handle_for_heap_start)(
            srv_heap.as_ptr(),
            &mut cpu_start,
        );
        ((*(*srv_heap.as_ptr()).vtbl).get_gpu_descriptor_handle_for_heap_start)(
            srv_heap.as_ptr(),
            &mut gpu_start,
        );
    }
    // SAFETY: `dev` is live.
    let gpu_inc = unsafe {
        ((*(*dev.as_ptr()).vtbl).get_descriptor_handle_increment_size)(
            dev.as_ptr(),
            D3D12_DESCRIPTOR_HEAP_TYPE_CBV_SRV_UAV,
        )
    };
    for i in 0..4u32 {
        let cpu = mh_d3d12_raw::types::D3D12CpuDescriptorHandle {
            ptr: cpu_start.ptr + (i * gpu_inc) as usize,
        };
        create_srv(dev, &data_buf, cpu);
    }

    let rtv_heap = create_descriptor_heap(dev, D3D12_DESCRIPTOR_HEAP_TYPE_RTV, 1, 0);
    let mut rtv_cpu = mh_d3d12_raw::types::D3D12CpuDescriptorHandle::default();
    // SAFETY: `rtv_heap` is live; out struct writable.
    unsafe {
        ((*(*rtv_heap.as_ptr()).vtbl).get_cpu_descriptor_handle_for_heap_start)(
            rtv_heap.as_ptr(),
            &mut rtv_cpu,
        );
    }
    create_rtv(dev, &rt_res, rtv_cpu);

    // DRAW command signature + indirect args (3 vertices, 1 instance).
    let draw_arg = D3D12IndirectArgumentDesc {
        typ: D3D12_INDIRECT_ARGUMENT_TYPE_DRAW,
        data: D3D12IndirectArgumentDescUnion {
            constant_buffer_view: D3D12IndirectArgRootDescriptor {
                root_parameter_index: 0,
            },
        },
    };
    let sig_desc = D3D12CommandSignatureDesc {
        byte_stride: 16,
        num_argument_descs: 1,
        p_argument_descs: &draw_arg,
        node_mask: 0,
    };
    let mut raw_sig: *mut c_void = ptr::null_mut();
    // SAFETY: `dev`, `sig_desc`, `draw_arg` live for the call.
    let sig_hr = unsafe {
        ((*(*dev.as_ptr()).vtbl).create_command_signature)(
            dev.as_ptr(),
            &sig_desc,
            ptr::null_mut(),
            &IID_ID3D12_COMMAND_SIGNATURE,
            &mut raw_sig,
        )
    };
    assert!(sig_hr >= 0 && !raw_sig.is_null(), "CreateCommandSignature(DRAW) hr=0x{:08x}", sig_hr as u32);
    // SAFETY: command signature COM ref owned for the scenario.
    let _draw_sig = unsafe { ComPtr::from_raw(raw_sig as *mut mh_d3d12_raw::vtables::ID3D12CommandSignature) }.unwrap();

    let args_buf = create_buffer_upload(
        dev,
        64,
        D3D12_HEAP_TYPE_UPLOAD,
        D3D12_RESOURCE_STATE_GENERIC_READ,
    );
    let mut args_mapped: *mut c_void = ptr::null_mut();
    // SAFETY: `args_buf` is a live 64-byte upload buffer.
    let amhr = unsafe {
        ((*(*args_buf.as_ptr()).vtbl).map)(args_buf.as_ptr(), 0, &range, &mut args_mapped)
    };
    assert!(amhr >= 0 && !args_mapped.is_null(), "Map args_buf hr=0x{:08x}", amhr as u32);
    // SAFETY: `args_mapped` is writable for 16 bytes.
    unsafe {
        let p = args_mapped as *mut u32;
        *p.add(0) = 3;
        *p.add(1) = 1;
        *p.add(2) = 0;
        *p.add(3) = 0;
        ((*(*args_buf.as_ptr()).vtbl).unmap)(args_buf.as_ptr(), 0, ptr::null());
    }

    let plan = binding_plan(kind);
    assert_eq!(plan.len(), 8);
    let (alloc, cl6, fence) = create_cmd_objects(dev, queue);
    let _ = &alloc;
    let cl_addr = cl6.as_ptr() as usize;
    let gcl = cl6.as_ptr() as *mut ID3D12GraphicsCommandList;
    let cl6_ptr = cl6.as_ptr();
    let cl8 = cl6.as_ptr();
    mh_emu::track::on_cmd_reset(cl_addr, 0);

    let capture_path = log_dir.join("capture.jsonl");
    let capture_before = fs::read_to_string(&capture_path).unwrap_or_default();

    // SAFETY: `gcl` is live; the SRV heap is shader-visible.
    unsafe { cl_set_descriptor_heaps(gcl, &srv_heap) };

    // --- Host compute: SetComputeRootSignature(host_cs_rs) + bind 0..7 + Dispatch
    // SAFETY: hooks call prepare_new_* before Set*RootSignature.
    unsafe { mh_emu::prepare_new_compute_root_signature(gcl, &cops) };
    mh_emu::track::on_cmd_set_root_signature(cl_addr, false, host_cs_rs_ptr);
    // SAFETY: `gcl` is live.
    unsafe { wrap_set_compute_rs(gcl, host_cs_rs.as_ptr() as *mut c_void) };
    for (idx, bkind) in plan.iter().enumerate() {
        // SAFETY: `gcl` is live and bindings reference valid heap/CBV VAs.
        unsafe {
            bind_one_param(
                gcl,
                cl_addr,
                false,
                idx,
                *bkind,
                gpu_start,
                gpu_inc,
                data_va,
            )
        };
    }
    mh_emu::track::on_cmd_set_pso(cl_addr, compute_pso.as_ptr() as usize);
    // SAFETY: `gcl` is live and `compute_pso` is valid against host_cs_rs.
    unsafe {
        wrap_set_pipeline_state(gcl, compute_pso.as_ptr() as *mut c_void);
        wrap_dispatch(gcl, 1, 1, 1);
    }

    // --- Host graphics: SetGraphicsRootSignature(host_gfx_rs) + bind 0..7 + mesh PSO
    // SAFETY: hooks call prepare_new_* before Set*RootSignature.
    unsafe { mh_emu::prepare_new_graphics_root_signature(gcl, &cops) };
    mh_emu::track::on_cmd_set_root_signature(cl_addr, true, host_gfx_rs_ptr);
    // SAFETY: `gcl` is live.
    unsafe { wrap_set_graphics_rs(gcl, host_gfx_rs_ptr as *mut c_void) };
    for (idx, bkind) in plan.iter().enumerate() {
        // SAFETY: `gcl` is live and bindings reference valid heap/CBV VAs.
        unsafe {
            bind_one_param(
                gcl,
                cl_addr,
                true,
                idx,
                *bkind,
                gpu_start,
                gpu_inc,
                data_va,
            )
        };
    }
    let ibv = D3D12IndexBufferView {
        buffer_location: ib_va,
        size_in_bytes: 12,
        format: DXGI_FORMAT_R16_UINT,
    };
    // SAFETY: `gcl` is live and `ibv` references a live upload buffer.
    unsafe {
        wrap_ia_set_index_buffer(gcl, &ibv);
        wrap_ia_set_primitive_topology(gcl, D3D_PRIMITIVE_TOPOLOGY_TRIANGLELIST);
    }
    mh_emu::track::on_cmd_index_buffer(cl_addr, Some(ibv));
    mh_emu::track::on_cmd_topology(cl_addr, D3D_PRIMITIVE_TOPOLOGY_TRIANGLELIST);
    mh_emu::track::on_cmd_set_pso(cl_addr, mesh_pso_ptr);
    // SAFETY: `gcl` is live and mesh_pso is the emulated game handle.
    unsafe { wrap_set_pipeline_state(gcl, mesh_pso_ptr as *mut c_void) };

    // SAFETY: `cl6` is live and `cops` are real vtable wrappers.
    let drawn = unsafe { mh_emu::handle_dispatch_mesh(cl8, 1, 1, 1, &cops) };
    assert!(drawn, "{kind:?}: handle_dispatch_mesh must emulate the dispatch");
    {
        let arc = mh_emu::track::find_cl_state(cl_addr).expect("CL state");
        let s = arc.lock().unwrap();
        assert!(s.compute_state_dirty, "{kind:?}: compute dirty after DispatchMesh");
        assert!(s.graphics_state_dirty, "{kind:?}: graphics dirty after DispatchMesh");
        assert!(s.emu_active, "{kind:?}: emu_active after DispatchMesh");
    }

    // --- Host compute root params WITHOUT SetComputeRootSignature -------------
    // Hook contract: restore_host_compute_state_if_dirty BEFORE SetComputeRoot*.
    // SAFETY: `gcl` is live and `cops` are real vtable wrappers.
    unsafe { mh_emu::restore_host_compute_state_if_dirty(gcl, &cops) };
    {
        let arc = mh_emu::track::find_cl_state(cl_addr).expect("CL state");
        let s = arc.lock().unwrap();
        assert!(!s.compute_state_dirty, "{kind:?}: compute dirty cleared");
        assert!(s.graphics_state_dirty, "{kind:?}: graphics still dirty");
        assert!(s.emu_active, "{kind:?}: emu_active kept while graphics dirty");
        assert_eq!(s.cmp.rs, host_cs_rs_ptr, "{kind:?}: host compute RS restored");
        assert_eq!(s.emu_bound_compute_rs, 0);
        assert!(!s.emu_bound_off_valid);
    }
    for idx in [4usize, 5, 7] {
        // SAFETY: `gcl` is live; host_cs_rs param types at 4/5/7 match `plan`.
        unsafe {
            bind_one_param(
                gcl,
                cl_addr,
                false,
                idx,
                plan[idx],
                gpu_start,
                gpu_inc,
                data_va,
            )
        };
    }
    mh_emu::track::on_cmd_set_pso(cl_addr, compute_pso.as_ptr() as usize);
    // SAFETY: `gcl` is live and host_cs_rs is active with indices 4/5/7 valid.
    unsafe {
        wrap_set_pipeline_state(gcl, compute_pso.as_ptr() as *mut c_void);
        wrap_dispatch(gcl, 1, 1, 1);
    }

    // --- Host graphics root params WITHOUT SetGraphicsRootSignature -----------
    // SAFETY: `gcl` is live and `cops` are real vtable wrappers.
    unsafe { mh_emu::restore_host_graphics_state_if_dirty(gcl, &cops) };
    {
        let arc = mh_emu::track::find_cl_state(cl_addr).expect("CL state");
        let s = arc.lock().unwrap();
        assert!(!s.graphics_state_dirty, "{kind:?}: graphics dirty cleared");
        assert!(!s.compute_state_dirty, "{kind:?}: compute remains clean");
        assert!(!s.emu_active, "{kind:?}: emu_active dropped once clean");
        assert_eq!(s.gfx.rs, host_gfx_rs_ptr, "{kind:?}: host graphics RS restored");
        assert_eq!(s.emu_bound_gfx_rs, 0);
        assert_eq!(s.emu_bound_args_ver, 0);
        assert!(!s.emu_bound_off_valid);
    }
    for idx in [4usize, 5, 7] {
        // SAFETY: `gcl` is live; host_gfx_rs param types at 4/5/7 match `plan`.
        unsafe {
            bind_one_param(
                gcl,
                cl_addr,
                true,
                idx,
                plan[idx],
                gpu_start,
                gpu_inc,
                data_va,
            )
        };
    }
    mh_emu::track::on_cmd_set_pso(cl_addr, normal_gfx_pso.as_ptr() as usize);
    // SAFETY: `gcl` is live and normal_gfx_pso is valid against host_gfx_rs.
    unsafe {
        wrap_set_pipeline_state(gcl, normal_gfx_pso.as_ptr() as *mut c_void);
        cl_om_set_render_targets(gcl, rtv_cpu);
        cl_clear_rtv(gcl, rtv_cpu);
        cl_set_viewport_scissor(gcl);
        wrap_draw_instanced(gcl, 3, 1, 0, 0);
        wrap_execute_indirect(
            gcl,
            raw_sig,
            1,
            args_buf.as_ptr() as *mut c_void,
            0,
            ptr::null_mut(),
            0,
        );
    }

    // Copy RT -> readback to validate plausible output parity.
    let rt_to_copy = D3D12ResourceBarrier {
        typ: D3D12_RESOURCE_BARRIER_TYPE_TRANSITION,
        flags: D3D12_RESOURCE_BARRIER_FLAG_NONE,
        data: D3D12ResourceBarrierUnion {
            transition: D3D12ResourceTransitionBarrier {
                p_resource: rt_res.as_ptr() as *mut c_void,
                subresource: D3D12_RESOURCE_BARRIER_ALL_SUBRESOURCES,
                state_before: D3D12_RESOURCE_STATE_RENDER_TARGET,
                state_after: D3D12_RESOURCE_STATE_COPY_SOURCE,
            },
        },
    };
    let dst_loc = D3D12TextureCopyLocation {
        resource: rb_res.as_ptr() as *mut c_void,
        typ: D3D12_TEXTURE_COPY_TYPE_PLACED_FOOTPRINT,
        _pad: 0,
        data: D3D12TextureCopyLocationUnion {
            placed_footprint: D3D12PlacedSubresourceFootprint {
                offset: 0,
                format: DXGI_FORMAT_R8G8B8A8_UNORM,
                width: RT_SIZE,
                height: RT_SIZE,
                depth: 1,
                row_pitch: READBACK_ROW_PITCH,
            },
        },
    };
    let src_loc = D3D12TextureCopyLocation {
        resource: rt_res.as_ptr() as *mut c_void,
        typ: D3D12_TEXTURE_COPY_TYPE_SUBRESOURCE_INDEX,
        _pad: 0,
        data: D3D12TextureCopyLocationUnion {
            subresource_index: 0,
        },
    };
    // SAFETY: `gcl` is live; RT is in COPY_SOURCE and readback buffer is COPY_DEST.
    unsafe {
        wrap_resource_barrier(gcl, 1, &rt_to_copy);
        cl_copy_texture_region(gcl, &dst_loc, &src_loc);
    }

    // --- Close / submit / wait / readback ----------------------------------
    // SAFETY: `gcl` is live and recording.
    let close_hr = unsafe { ((*(*gcl).vtbl).close)(gcl) };
    if close_hr != 0 {
        let msgs = debug.capture_debug_messages(Some(kind_label(kind)), false);
        panic!(
            "{kind:?}: CL Close() must be S_OK, got 0x{:08x}; msgs={msgs:#?}",
            close_hr as u32
        );
    }
    let lists = [cl6_ptr as *mut ID3D12CommandList];
    // SAFETY: `queue` is live; read the original vtable slot.
    let orig_exec = unsafe { (*(*queue.as_ptr()).vtbl).execute_command_lists };
    // SAFETY: queue, lists, and the unhooked original are valid.
    unsafe {
        mh_emu::handle_execute_command_lists(queue.as_ptr(), 1, lists.as_ptr(), orig_exec);
    }
    // SAFETY: `queue` and `fence` are live.
    let shr = unsafe {
        ((*(*queue.as_ptr()).vtbl).signal)(
            queue.as_ptr(),
            fence.as_ptr() as *mut c_void,
            1,
        )
    };
    assert!(shr >= 0, "{kind:?}: Queue::Signal hr=0x{:08x}", shr as u32);
    wait_fence(&fence, 1);

    let mut rb_mapped: *mut c_void = ptr::null_mut();
    let rb_range = D3D12Range {
        begin: 0,
        end: READBACK_BYTES as usize,
    };
    // SAFETY: readback buffer is a live READBACK resource of READBACK_BYTES.
    let rb_hr = unsafe {
        ((*(*rb_res.as_ptr()).vtbl).map)(rb_res.as_ptr(), 0, &rb_range, &mut rb_mapped)
    };
    assert!(rb_hr >= 0 && !rb_mapped.is_null(), "{kind:?}: Map readback hr=0x{:08x}", rb_hr as u32);
    // SAFETY: mapped readback covers the 8x8 RGBA8 footprint.
    let pixel = unsafe { *(rb_mapped as *const u32) };
    // SAFETY: readback unmap.
    unsafe { ((*(*rb_res.as_ptr()).vtbl).unmap)(rb_res.as_ptr(), 0, ptr::null()) };
    let r = pixel & 0xff;
    let g = (pixel >> 8) & 0xff;
    assert!(
        r > 0 && g > 0,
        "{kind:?}: rendered pixel must match PS output color, got 0x{pixel:08x}"
    );

    // --- Debug Layer and trace assertions ----------------------------------
    let messages = debug.capture_debug_messages(Some(kind_label(kind)), true);
    let (errors, warnings, _) = debug.counters();
    assert_eq!(
        errors, 0,
        "{kind:?}: InfoQueue errors={errors} warnings={warnings} msgs={messages:#?}"
    );
    assert_eq!(
        warnings, 0,
        "{kind:?}: InfoQueue warnings={warnings} errors={errors} msgs={messages:#?}"
    );

    let capture_after = fs::read_to_string(&capture_path).unwrap_or_default();
    let trace_new = new_trace_lines(&capture_before, &capture_after);
    let trace_refs: Vec<&str> = trace_new.iter().map(String::as_str).collect();
    let pos_emu_cs = trace_event_positions(&trace_refs, "emu_cs_rs");
    let pos_compactor = trace_event_positions(&trace_refs, "compactor_rs");
    let pos_emu_gfx = trace_event_positions(&trace_refs, "emu_gfx_rs");
    let pos_rc = trace_event_positions(&trace_refs, "restore_compute");
    let pos_rg = trace_event_positions(&trace_refs, "restore_graphics");
    assert!(
        !pos_emu_cs.is_empty() && !pos_emu_gfx.is_empty(),
        "{kind:?}: expected emu_cs_rs/emu_gfx_rs traces, got {trace_new:#?}"
    );
    assert!(!pos_rc.is_empty() && !pos_rg.is_empty(), "{kind:?}: missing restore traces");
    if expect_compactor {
        assert!(
            !pos_compactor.is_empty(),
            "{kind:?}: expected compactor_rs trace, got {trace_new:#?}"
        );
    } else {
        assert!(
            pos_compactor.is_empty(),
            "{kind:?}: did not expect compactor_rs trace, got {trace_new:#?}"
        );
    }
    let last_emu_cmp_idx = pos_compactor
        .iter()
        .chain(pos_emu_cs.iter())
        .copied()
        .max()
        .unwrap();
    assert!(
        last_emu_cmp_idx < pos_rc[0],
        "{kind:?}: restore_compute must run after emu/compactor RS binds"
    );
    assert!(
        pos_rc[0] < pos_rg[0],
        "{kind:?}: restore_compute must precede restore_graphics"
    );
    // Restore details reference the host root signatures, not emu/compactor ones.
    assert!(
        trace_refs[pos_rc[0]].contains(&format!("cmp_rs=0x{host_cs_rs_ptr:x}")),
        "{kind:?}: restore_compute trace = {}",
        trace_refs[pos_rc[0]]
    );
    assert!(
        trace_refs[pos_rg[0]].contains(&format!("gfx_rs=0x{host_gfx_rs_ptr:x}")),
        "{kind:?}: restore_graphics trace = {}",
        trace_refs[pos_rg[0]]
    );
    // Host compute params 4/5/7 are logged only after restore_compute and before
    // restore_graphics; host graphics params 4/5/7 only after restore_graphics.
    // Initial host bindings (before DispatchMesh) are ignored.
    let mut post_restore_compute_idx: Vec<u32> = Vec::new();
    let mut post_restore_graphics_idx: Vec<u32> = Vec::new();
    for (i, line) in trace_refs.iter().enumerate() {
        if !line.contains("\"event\":\"host_root_param\"") || i < pos_rc[0] {
            continue;
        }
        let idx = line
            .split("root_param=")
            .nth(1)
            .and_then(|s| s.split_whitespace().next())
            .and_then(|s| s.parse::<u32>().ok())
            .unwrap_or(u32::MAX);
        if line.contains("graphics=0") {
            assert!(i < pos_rg[0], "{kind:?}: compute param after restore_graphics: {line}");
            post_restore_compute_idx.push(idx);
        } else {
            assert!(i > pos_rg[0], "{kind:?}: graphics param before restore_graphics: {line}");
            post_restore_graphics_idx.push(idx);
        }
    }
    assert_eq!(
        post_restore_compute_idx,
        vec![4, 5, 7],
        "{kind:?}: host compute params 4/5/7 after restore"
    );
    assert_eq!(
        post_restore_graphics_idx,
        vec![4, 5, 7],
        "{kind:?}: host graphics params 4/5/7 after restore"
    );
    // No emu/compactor RS bind may appear after restore_compute/restore_graphics.
    for p in pos_emu_cs.iter().chain(pos_compactor.iter()) {
        assert!(*p < pos_rc[0], "{kind:?}: emu compute RS bind after restore");
    }
    for p in pos_emu_gfx.iter() {
        assert!(*p < pos_rg[0], "{kind:?}: emu graphics RS bind after restore");
    }
    // Restore traces must not be followed by any emu/compactor RS event before
    // the host params; the compute segment contains only host_root_param/bind
    // events traced with host root signatures.
    for line in trace_refs.iter().skip(pos_rc[0]).take(pos_rg[0] - pos_rc[0]) {
        assert!(
            !line.contains("\"event\":\"emu_cs_rs\""),
            "{kind:?}: emu_cs_rs inside restored compute segment: {line}"
        );
        assert!(
            !line.contains("\"event\":\"compactor_rs\""),
            "{kind:?}: compactor_rs inside restored compute segment: {line}"
        );
    }
    // Pose-side logs confirm the intended path executed.
    if expect_topology_path {
        assert!(
            capture_after.contains("topo_cache=miss"),
            "{kind:?}: TopologyCache path not exercised; capture={capture_after}"
        );
    } else {
        assert!(
            capture_after.contains("DispatchMesh emulado variant=FAST"),
            "{kind:?}: generic FAST path not exercised; capture={capture_after}"
        );
    }
    if expect_compactor {
        assert!(
            capture_after.contains("compact=true"),
            "{kind:?}: compactor miss path not exercised; capture={capture_after}"
        );
    }
    assert!(
        !capture_after.contains("driver_pso_failure"),
        "{kind:?}: unexpected driver_pso_failure; capture={capture_after}"
    );

    mh_emu::on_cl_destroyed(cl_addr as *mut c_void);
}

fn kind_label(kind: ScenarioKind) -> &'static str {
    match kind {
        ScenarioKind::SmallCompactor => "block3_small_compactor",
        ScenarioKind::BigTrimmed => "block3_big_trimmed",
    }
}

pub fn setup_common_env(
    cache_root: &Path,
    log_dir: &Path,
    topo_cache: &str,
) -> PathBuf {
    fs::create_dir_all(cache_root).expect("create cache dir");
    fs::create_dir_all(log_dir).expect("create log dir");
    std::env::set_var("MESH_HYBRID_CACHE_DIR", cache_root);
    std::env::set_var("MESH_HYBRID_LOG_DIR", log_dir);
    std::env::set_var("MESH_HYBRID_CAPTURE", "1");
    std::env::set_var("MESH_HYBRID_BARRIER_FUSION", "0");
    std::env::set_var("MESH_HYBRID_TOPO_CACHE", topo_cache);
    std::env::set_var("MESH_HYBRID_TOPO_CACHE_MB", "1");
    std::env::set_var("MESH_HYBRID_AUTO_FAST", "1");
    std::env::set_var("MESH_HYBRID_NO_PSO_CACHE", "1");
    std::env::set_var("MESH_HYBRID_TRACE_ROOTS", "1");
    std::env::remove_var("MESH_HYBRID_REGISTRY");
    log_dir.to_path_buf()
}
