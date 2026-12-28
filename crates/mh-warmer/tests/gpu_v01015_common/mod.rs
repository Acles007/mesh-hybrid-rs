//! Shared real-GPU helpers for hotfix v0.10.15 regression tests: custom mesh
//! pipeline state (depth prepass/color state, cull/front-face), D32_FLOAT
//! depth target + DSV descriptor heap, and `OMSetRenderTargets` with DSV.

#![allow(dead_code)]

use core::ffi::c_void;
use core::ptr;

use mh_d3d12_raw::guids::{
    IID_ID3D12_DESCRIPTOR_HEAP, IID_ID3D12_PIPELINE_STATE, IID_ID3D12_RESOURCE,
};
use mh_d3d12_raw::types::{
    D3D12CpuDescriptorHandle, D3D12DescriptorHeapDesc, D3D12HeapProperties,
    D3D12PipelineStateStreamDesc, D3D12ResourceDesc, D3D12ShaderBytecode, DxgiSampleDesc,
    D3D12_HEAP_FLAG_NONE, D3D12_HEAP_TYPE_DEFAULT, D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_DEPTH_STENCIL,
    D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_DEPTH_STENCIL_FORMAT, D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_MS,
    D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_PS, D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_RASTERIZER,
    D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_ROOT_SIGNATURE,
};
use mh_d3d12_raw::vtables::{
    ID3D12DescriptorHeap, ID3D12Device, ID3D12Device2, ID3D12GraphicsCommandList, ID3D12Resource,
    ID3D12RootSignature, OpaqueSlot,
};
use mh_d3d12_raw::ComPtr;
use mh_emu::StreamView;
use mh_warmer::d3d12::{build_default_gfx_state_bytes, AlignedStreamBuf};

use crate::gpu_v0108_common as g;

pub const D3D12_COMPARISON_FUNC_EQUAL: u32 = 3;
pub const D3D12_COMPARISON_FUNC_LESS_EQUAL: u32 = 4;
pub const D3D12_COMPARISON_FUNC_ALWAYS: u32 = 8;

pub const DXGI_FORMAT_D32_FLOAT: u32 = 40;
pub const D3D12_CULL_MODE_BACK: u32 = 3;
pub const D3D12_RESOURCE_FLAG_ALLOW_DEPTH_STENCIL: u32 = 0x2;
pub const D3D12_RESOURCE_STATE_DEPTH_WRITE: u32 = 0x10;
pub const D3D12_CLEAR_FLAG_DEPTH: u32 = 0x1;

const D3D12_RESOURCE_DIMENSION_TEXTURE2D: u32 = 3;
const D3D12_TEXTURE_LAYOUT_UNKNOWN: u32 = 0;
const D3D12_DESCRIPTOR_HEAP_TYPE_DSV: u32 = 3;
const D3D12_DSV_DIMENSION_TEXTURE2D: u32 = 3;

/// Full 24-byte `D3D12_DEPTH_STENCIL_VIEW_DESC` (union sized for
/// `D3D12_TEX2D_ARRAY_DSV`: MipSlice/FirstArraySlice/ArraySize).
#[repr(C)]
#[derive(Clone, Copy)]
struct D3D12DepthStencilViewDesc {
    format: u32,
    view_dimension: u32,
    flags: u32,
    mip_slice: u32,
    first_array_slice: u32,
    array_size: u32,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct D3D12ClearValueRaw {
    format: u32,
    data: [u32; 4],
}

type PfnOmSetRenderTargets = unsafe extern "system" fn(
    *mut ID3D12GraphicsCommandList,
    u32,
    *const D3D12CpuDescriptorHandle,
    i32,
    *const D3D12CpuDescriptorHandle,
);
type PfnClearDepthStencilView = unsafe extern "system" fn(
    *mut ID3D12GraphicsCommandList,
    D3D12CpuDescriptorHandle,
    u32,
    f32,
    u8,
    u32,
    *const mh_d3d12_raw::types::D3D12Rect,
);

/// Builds a mesh PSO from the default synthetic gfx state, patching the
/// rasterizer (cull mode / FrontCounterClockwise) and depth-stencil state,
/// optionally appending `DEPTH_STENCIL_FORMAT` and omitting the PS subobject.
#[allow(clippy::too_many_arguments)]
pub fn create_mesh_pso_custom(
    dev2: &ComPtr<ID3D12Device2>,
    rs: &ComPtr<ID3D12RootSignature>,
    ms_dxil: &[u8],
    ps_dxil: Option<&[u8]>,
    depth_enable: bool,
    depth_write: u32,
    depth_func: u32,
    dsv_format: Option<u32>,
    front_counter_clockwise: i32,
    cull_mode: u32,
) -> *mut c_void {
    let mut gfx_state = build_default_gfx_state_bytes();
    {
        let desc = D3D12PipelineStateStreamDesc {
            size_in_bytes: gfx_state.len(),
            p_pipeline_state_subobject_stream: gfx_state.as_mut_ptr() as *mut c_void,
        };
        // SAFETY: `desc` points to `gfx_state` which stays alive for the parse.
        let sv = unsafe { StreamView::parse(&desc) };
        assert!(sv.ok, "synthetic gfx state must parse");
        let base = gfx_state.as_ptr() as usize;
        let mut off_ras = None;
        let mut off_ds = None;
        for it in &sv.items {
            if it.typ == D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_RASTERIZER {
                off_ras = Some(it.ptr as usize - base);
            }
            if it.typ == D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_DEPTH_STENCIL {
                off_ds = Some(it.ptr as usize - base);
            }
        }
        drop(sv);
        // SubObj<D3D12RasterizerDesc>: type +0, cull_mode +8, front_ccw +12.
        let off = off_ras.expect("RASTERIZER subobject present");
        gfx_state[off + 8..off + 12].copy_from_slice(&cull_mode.to_le_bytes());
        gfx_state[off + 12..off + 16]
            .copy_from_slice(&front_counter_clockwise.to_le_bytes());
        // SubObj<D3D12DepthStencilDesc>: type +0, depth_enable +4,
        // depth_write_mask +8, depth_func +12.
        let off = off_ds.expect("DEPTH_STENCIL subobject present");
        let depth_enable_i32: i32 = if depth_enable { 1 } else { 0 };
        gfx_state[off + 4..off + 8].copy_from_slice(&depth_enable_i32.to_le_bytes());
        gfx_state[off + 8..off + 12].copy_from_slice(&depth_write.to_le_bytes());
        gfx_state[off + 12..off + 16].copy_from_slice(&depth_func.to_le_bytes());
    }
    let mut stream = AlignedStreamBuf::from_bytes_aligned(&gfx_state).expect("mesh stream");
    if let Some(fmt) = dsv_format {
        stream.append(D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_DEPTH_STENCIL_FORMAT, fmt);
    }
    stream.append(
        D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_MS,
        D3D12ShaderBytecode {
            p_shader_bytecode: ms_dxil.as_ptr() as *const c_void,
            bytecode_length: ms_dxil.len(),
        },
    );
    if let Some(ps) = ps_dxil {
        stream.append(
            D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_PS,
            D3D12ShaderBytecode {
                p_shader_bytecode: ps.as_ptr() as *const c_void,
                bytecode_length: ps.len(),
            },
        );
    }
    stream.append(
        D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_ROOT_SIGNATURE,
        rs.as_ptr() as *mut c_void,
    );
    let sdesc = stream.as_mut_stream_desc();
    // SAFETY: `stream` stays alive while `sv` is used.
    let sv = unsafe { StreamView::parse(&sdesc) };
    assert!(sv.ok, "runtime mesh stream failed to parse");
    let eops = g::device_ops();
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

pub fn create_depth_texture(dev: &ComPtr<ID3D12Device>) -> ComPtr<ID3D12Resource> {
    let hp = D3D12HeapProperties {
        typ: D3D12_HEAP_TYPE_DEFAULT,
        ..Default::default()
    };
    let rd = D3D12ResourceDesc {
        dimension: D3D12_RESOURCE_DIMENSION_TEXTURE2D,
        alignment: 0,
        width: u64::from(g::RT_SIZE),
        height: g::RT_SIZE,
        depth_or_array_size: 1,
        mip_levels: 1,
        format: DXGI_FORMAT_D32_FLOAT,
        sample_desc: DxgiSampleDesc {
            count: 1,
            quality: 0,
        },
        layout: D3D12_TEXTURE_LAYOUT_UNKNOWN,
        flags: D3D12_RESOURCE_FLAG_ALLOW_DEPTH_STENCIL,
    };
    let clear = D3D12ClearValueRaw {
        format: DXGI_FORMAT_D32_FLOAT,
        data: [1.0f32.to_bits(), 0, 0, 0],
    };
    let mut raw: *mut c_void = ptr::null_mut();
    // SAFETY: `dev` is live and `hp`/`rd`/`clear` are valid stack structs.
    let hr = unsafe {
        ((*(*dev.as_ptr()).vtbl).create_committed_resource)(
            dev.as_ptr(),
            &hp,
            D3D12_HEAP_FLAG_NONE,
            &rd,
            D3D12_RESOURCE_STATE_DEPTH_WRITE,
            &clear as *const D3D12ClearValueRaw as *const c_void,
            &IID_ID3D12_RESOURCE,
            &mut raw,
        )
    };
    assert!(
        hr >= 0 && !raw.is_null(),
        "CreateCommittedResource depth hr=0x{:08x}",
        hr as u32
    );
    // SAFETY: create succeeded.
    unsafe { ComPtr::from_raw(raw as *mut ID3D12Resource) }.unwrap()
}

/// Creates a DSV descriptor heap, calls `ID3D12Device::CreateDepthStencilView`
/// (vtable slot 21), and returns `(heap, cpu_handle)`.
pub fn create_dsv(
    dev: &ComPtr<ID3D12Device>,
    depth: &ComPtr<ID3D12Resource>,
) -> (ComPtr<ID3D12DescriptorHeap>, D3D12CpuDescriptorHandle) {
    let hd = D3D12DescriptorHeapDesc {
        typ: D3D12_DESCRIPTOR_HEAP_TYPE_DSV,
        num_descriptors: 1,
        flags: 0,
        node_mask: 0,
    };
    let mut raw: *mut c_void = ptr::null_mut();
    // SAFETY: `dev` is live and `hd` is a valid stack struct.
    let hr = unsafe {
        ((*(*dev.as_ptr()).vtbl).create_descriptor_heap)(
            dev.as_ptr(),
            &hd,
            &IID_ID3D12_DESCRIPTOR_HEAP,
            &mut raw,
        )
    };
    assert!(
        hr >= 0 && !raw.is_null(),
        "CreateDescriptorHeap(DSV) hr=0x{:08x}",
        hr as u32
    );
    // SAFETY: create succeeded.
    let heap = unsafe { ComPtr::from_raw(raw as *mut ID3D12DescriptorHeap) }.unwrap();
    let mut cpu = D3D12CpuDescriptorHandle::default();
    // SAFETY: `heap` is live; `cpu` is writable.
    unsafe {
        ((*(*heap.as_ptr()).vtbl).get_cpu_descriptor_handle_for_heap_start)(heap.as_ptr(), &mut cpu);
    }
    let desc = D3D12DepthStencilViewDesc {
        format: DXGI_FORMAT_D32_FLOAT,
        view_dimension: D3D12_DSV_DIMENSION_TEXTURE2D,
        flags: 0,
        mip_slice: 0,
        first_array_slice: 0,
        array_size: 0,
    };
    // SAFETY: `dev` is live; read vtable slot 21 (`CreateDepthStencilView`).
    let slot: OpaqueSlot = unsafe { (*(*dev.as_ptr()).vtbl).create_depth_stencil_view };
    // SAFETY: slot 21 matches `CreateDepthStencilView(this, resource, desc, dsv)`.
    let f: unsafe extern "system" fn(
        *mut ID3D12Device,
        *mut c_void,
        *const D3D12DepthStencilViewDesc,
        D3D12CpuDescriptorHandle,
    ) = unsafe { core::mem::transmute(slot) };
    // SAFETY: `dev`/`depth` live; `desc` valid stack struct; `cpu` DSV slot.
    unsafe { f(dev.as_ptr(), depth.as_ptr() as *mut c_void, &desc, cpu) };
    (heap, cpu)
}

/// `ID3D12GraphicsCommandList::OMSetRenderTargets` (slot 46) with one RTV and
/// an optional DSV.
pub unsafe fn om_set_rt_with_dsv(
    cl: *mut ID3D12GraphicsCommandList,
    rtv: D3D12CpuDescriptorHandle,
    dsv: Option<D3D12CpuDescriptorHandle>,
) {
    // SAFETY: `cl` is a live ID3D12GraphicsCommandList.
    let slot: OpaqueSlot = unsafe { (*(*cl).vtbl).om_set_render_targets };
    // SAFETY: slot 46 is `OMSetRenderTargets`.
    let f: PfnOmSetRenderTargets = unsafe { core::mem::transmute(slot) };
    let rtvs = [rtv];
    let dsv_val = dsv.unwrap_or_default();
    let dsv_ptr = if dsv.is_some() {
        &dsv_val as *const D3D12CpuDescriptorHandle
    } else {
        ptr::null()
    };
    // SAFETY: `cl` live; `rtvs`/`dsv_val` valid for the call.
    unsafe { f(cl, 1, rtvs.as_ptr(), 0, dsv_ptr) };
}

/// `ID3D12GraphicsCommandList::ClearDepthStencilView` (slot 47), depth only.
pub unsafe fn clear_dsv(cl: *mut ID3D12GraphicsCommandList, dsv: D3D12CpuDescriptorHandle, depth: f32) {
    // SAFETY: `cl` is a live ID3D12GraphicsCommandList.
    let slot: OpaqueSlot = unsafe { (*(*cl).vtbl).clear_depth_stencil_view };
    // SAFETY: slot 47 is `ClearDepthStencilView`.
    let f: PfnClearDepthStencilView = unsafe { core::mem::transmute(slot) };
    // SAFETY: `cl` live; `dsv` valid; no rect list requested.
    unsafe { f(cl, dsv, D3D12_CLEAR_FLAG_DEPTH, depth, 0, 0, ptr::null()) };
}
