//! Shared real-GPU Debug Layer helpers for hotfix v0.10.8 regression tests
//! (v0.10.8 Bloque 2/3): heterogeneous fused root-arg snapshots, >2 MiB batch
//! flush determinism, and multi-block upload ring with async frames in flight.

#![allow(dead_code)]

use core::ffi::c_void;
use core::ptr;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use mh_d3d12_raw::guids::{
    IID_ID3D12_COMMAND_ALLOCATOR, IID_ID3D12_COMMAND_QUEUE, IID_ID3D12_DESCRIPTOR_HEAP,
    IID_ID3D12_DEVICE2, IID_ID3D12_FENCE, IID_ID3D12_GRAPHICS_COMMAND_LIST6,
    IID_ID3D12_PIPELINE_STATE, IID_ID3D12_RESOURCE,
};
use mh_d3d12_raw::types::{
    D3D12CommandListType, D3D12CommandQueueDesc, D3D12ComputePipelineStateDesc,
    D3D12DescriptorHeapDesc, D3D12GpuDescriptorHandle, D3D12GpuVirtualAddress, D3D12HeapProperties,
    D3D12IndexBufferView, D3D12PipelineStateStreamDesc, D3D12Range, D3D12ResourceBarrier,
    D3D12ResourceDesc, D3D12RootParameter1, D3D12ShaderBytecode, DxgiSampleDesc,
    D3D12_COMMAND_LIST_TYPE_DIRECT, D3D12_DESCRIPTOR_HEAP_TYPE_RTV, D3D12_FENCE_FLAG_NONE,
    D3D12_HEAP_FLAG_NONE, D3D12_HEAP_TYPE_DEFAULT, D3D12_HEAP_TYPE_READBACK,
    D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_DEPTH_STENCIL,
    D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_MS, D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_PS,
    D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_ROOT_SIGNATURE, D3D12_RESOURCE_BARRIER_ALL_SUBRESOURCES,
    D3D12_RESOURCE_BARRIER_FLAG_NONE, D3D12_RESOURCE_BARRIER_TYPE_TRANSITION,
    D3D12_RESOURCE_FLAG_NONE, D3D12_RESOURCE_STATE_COPY_DEST, D3D12_RESOURCE_STATE_COPY_SOURCE,
    DXGI_FORMAT_R8G8B8A8_UNORM,
};
use mh_d3d12_raw::vtables::{
    ID3D12CommandAllocator, ID3D12CommandList, ID3D12CommandQueue, ID3D12DescriptorHeap,
    ID3D12Device, ID3D12Device2, ID3D12Fence, ID3D12GraphicsCommandList,
    ID3D12GraphicsCommandList6, ID3D12Resource, ID3D12RootSignature, OpaqueSlot,
};
use mh_d3d12_raw::{ComPtr, DxcSession, RealD3D12, GUID, HRESULT};
use mh_emu::{EmuClOps, EmuDeviceOps, StreamView};
use mh_warmer::d3d12::{
    build_default_gfx_state_bytes, create_hidden_device, create_root_signature, serialize_rs,
    AlignedStreamBuf, DebugState,
};
use mh_warmer::logic::WarmerOptions;

pub const D3D12_RESOURCE_STATE_RENDER_TARGET: u32 = 0x4;

pub const RT_SIZE: u32 = 8;
pub const READBACK_ROW_PITCH: u32 = 256;
pub const READBACK_BYTES: u64 = (READBACK_ROW_PITCH as u64) * (RT_SIZE as u64);

const D3D12_RESOURCE_DIMENSION_TEXTURE2D: u32 = 3;
const D3D12_RESOURCE_FLAG_ALLOW_RENDER_TARGET: u32 = 0x1;
const D3D12_TEXTURE_LAYOUT_UNKNOWN: u32 = 0;
const D3D12_TEXTURE_COPY_TYPE_SUBRESOURCE_INDEX: u32 = 0;
const D3D12_TEXTURE_COPY_TYPE_PLACED_FOOTPRINT: u32 = 1;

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
union D3D12TextureCopyLocationUnion {
    placed_footprint: D3D12PlacedSubresourceFootprint,
    subresource_index: u32,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct D3D12ClearValue {
    format: u32,
    color: [f32; 4],
}

#[repr(C)]
#[derive(Clone, Copy)]
struct D3D12TextureCopyLocation {
    resource: *mut c_void,
    typ: u32,
    _pad: u32,
    data: D3D12TextureCopyLocationUnion,
}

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

pub struct GpuEnv {
    pub d3d: RealD3D12,
    pub dxc: DxcSession,
    pub dev: ComPtr<ID3D12Device>,
    pub dev2: ComPtr<ID3D12Device2>,
    pub queue: ComPtr<ID3D12CommandQueue>,
    pub debug: DebugState,
    pub root_dir: PathBuf,
    pub log_dir: PathBuf,
}

fn temp_dir(tag: &str) -> PathBuf {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let p = std::env::temp_dir().join(format!(
        "mh_v0108_{tag}_{}_{}",
        std::process::id(),
        nanos
    ));
    let _ = fs::remove_dir_all(&p);
    fs::create_dir_all(&p).expect("create temp dir");
    p
}

/// Sets env vars, loads d3d/dxc, initializes `mh-emu` paths and creates a
/// Debug Layer device. Returns `None` (test skips) when the environment lacks
/// a GPU/Debug Layer/DXC.
pub fn setup_env(tag: &str, topo_cache: &str, barrier_fusion: bool) -> Option<GpuEnv> {
    let Ok(dxc) = DxcSession::discover() else {
        eprintln!("skipping v0108 test: dxcompiler.dll unavailable");
        return None;
    };
    let Ok(d3d) = RealD3D12::load(ptr::null_mut()) else {
        eprintln!("skipping v0108 test: d3d12.dll unavailable");
        return None;
    };
    let root_dir = temp_dir(tag);
    let log_dir = root_dir.join("logs");
    let cache_root = root_dir.join("cache").join("translated");
    fs::create_dir_all(&cache_root).expect("create cache dir");
    fs::create_dir_all(&log_dir).expect("create log dir");
    std::env::set_var("MESH_HYBRID_CACHE_DIR", &cache_root);
    std::env::set_var("MESH_HYBRID_LOG_DIR", &log_dir);
    // Exercise the capture-disabled hot path (zero format/log cost).
    std::env::set_var("MESH_HYBRID_CAPTURE", "0");
    std::env::set_var("MESH_HYBRID_TRACE_ROOTS", "0");
    std::env::set_var(
        "MESH_HYBRID_BARRIER_FUSION",
        if barrier_fusion { "1" } else { "0" },
    );
    std::env::set_var("MESH_HYBRID_TOPO_CACHE", topo_cache);
    std::env::set_var("MESH_HYBRID_TOPO_CACHE_MB", "1");
    std::env::set_var("MESH_HYBRID_AUTO_FAST", "1");
    std::env::set_var("MESH_HYBRID_NO_PSO_CACHE", "1");
    std::env::remove_var("MESH_HYBRID_REGISTRY");

    mh_emu::set_root_sig_api(
        d3d.serialize_versioned_root_signature,
        d3d.create_versioned_rs_deserializer,
    );
    mh_emu::init(log_dir.clone(), log_dir.clone(), log_dir.clone());

    let debug_opts = WarmerOptions {
        d3d12_debug: true,
        ..Default::default()
    };
    let debug = DebugState::new(true);
    let dev = match create_hidden_device(&d3d, &debug_opts, &debug) {
        Ok(d) => d,
        Err(e) => {
            eprintln!("skipping v0108 test: debug device unavailable: {e}");
            let _ = fs::remove_dir_all(&root_dir);
            return None;
        }
    };
    if !debug.has_info_queue() {
        eprintln!(
            "skipping v0108 test: Debug Layer/InfoQueue unavailable ({})",
            debug.status()
        );
        let _ = fs::remove_dir_all(&root_dir);
        return None;
    }
    // SAFETY: `dev` is a live ID3D12Device.
    unsafe { mh_emu::on_device_created(dev.as_ptr()) };
    // SAFETY: `dev` is live and supports ID3D12Device2 on D3D12.
    let dev2 = unsafe {
        dev.query_interface::<ID3D12Device2>(&IID_ID3D12_DEVICE2)
    }
    .expect("ID3D12Device2");
    let queue = create_queue(&dev);
    Some(GpuEnv {
        d3d,
        dxc,
        dev,
        dev2,
        queue,
        debug,
        root_dir,
        log_dir,
    })
}

impl GpuEnv {
    pub fn teardown(self) {
        let root = self.root_dir.clone();
        drop(self.queue);
        drop(self.dev2);
        drop(self.dev);
        let _ = fs::remove_dir_all(&root);
    }
}

// ---------------------------------------------------------------------------
// D3D12 wrapper ops (real vtables as EmuDeviceOps / EmuClOps)
// ---------------------------------------------------------------------------

unsafe extern "system" fn wrap_create_compute_pso(
    dev: *mut ID3D12Device,
    desc: *const D3D12ComputePipelineStateDesc,
    riid: *const GUID,
    out: *mut *mut c_void,
) -> HRESULT {
    // SAFETY: `dev` is a live device supplied by the engine.
    unsafe {
        ((*(*dev).vtbl).create_compute_pipeline_state)(dev, desc as *const c_void, riid, out)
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
    desc: *const mh_d3d12_raw::types::D3D12CommandSignatureDesc,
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

pub unsafe extern "system" fn wrap_resource_barrier(
    cl: *mut ID3D12GraphicsCommandList,
    num: u32,
    barriers: *const D3D12ResourceBarrier,
) {
    // SAFETY: `cl` is live and barriers are valid for `num` entries.
    unsafe { ((*(*cl).vtbl).resource_barrier)(cl, num, barriers as *const c_void) }
}

unsafe extern "system" fn wrap_set_pipeline_state(
    cl: *mut ID3D12GraphicsCommandList,
    pso: *mut c_void,
) {
    // SAFETY: `cl` is live.
    unsafe { ((*(*cl).vtbl).set_pipeline_state)(cl, pso) }
}

unsafe extern "system" fn wrap_set_compute_rs(
    cl: *mut ID3D12GraphicsCommandList,
    rs: *mut c_void,
) {
    // SAFETY: `cl` is live.
    unsafe { ((*(*cl).vtbl).set_compute_root_signature)(cl, rs) }
}

unsafe extern "system" fn wrap_set_graphics_rs(
    cl: *mut ID3D12GraphicsCommandList,
    rs: *mut c_void,
) {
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
    va: D3D12GpuVirtualAddress,
) {
    // SAFETY: `cl` is live.
    unsafe { ((*(*cl).vtbl).set_compute_root_constant_buffer_view)(cl, idx, va) }
}

unsafe extern "system" fn wrap_set_graphics_cbv(
    cl: *mut ID3D12GraphicsCommandList,
    idx: u32,
    va: D3D12GpuVirtualAddress,
) {
    // SAFETY: `cl` is live.
    unsafe { ((*(*cl).vtbl).set_graphics_root_constant_buffer_view)(cl, idx, va) }
}

unsafe extern "system" fn wrap_set_compute_srv(
    cl: *mut ID3D12GraphicsCommandList,
    idx: u32,
    va: D3D12GpuVirtualAddress,
) {
    // SAFETY: `cl` is live.
    unsafe { ((*(*cl).vtbl).set_compute_root_shader_resource_view)(cl, idx, va) }
}

unsafe extern "system" fn wrap_set_graphics_srv(
    cl: *mut ID3D12GraphicsCommandList,
    idx: u32,
    va: D3D12GpuVirtualAddress,
) {
    // SAFETY: `cl` is live.
    unsafe { ((*(*cl).vtbl).set_graphics_root_shader_resource_view)(cl, idx, va) }
}

unsafe extern "system" fn wrap_set_compute_uav(
    cl: *mut ID3D12GraphicsCommandList,
    idx: u32,
    va: D3D12GpuVirtualAddress,
) {
    // SAFETY: `cl` is live.
    unsafe { ((*(*cl).vtbl).set_compute_root_unordered_access_view)(cl, idx, va) }
}

unsafe extern "system" fn wrap_set_graphics_uav(
    cl: *mut ID3D12GraphicsCommandList,
    idx: u32,
    va: D3D12GpuVirtualAddress,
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

unsafe extern "system" fn wrap_dispatch(
    cl: *mut ID3D12GraphicsCommandList,
    x: u32,
    y: u32,
    z: u32,
) {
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

pub unsafe extern "system" fn wrap_copy_buffer_region(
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
// Command / resource helpers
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
    assert!(
        qhr >= 0 && !raw_queue.is_null(),
        "CreateCommandQueue hr=0x{:08x}",
        qhr as u32
    );
    // SAFETY: CreateCommandQueue returned an owning queue.
    unsafe { ComPtr::from_raw(raw_queue as *mut ID3D12CommandQueue) }.unwrap()
}

pub fn create_allocator(dev: &ComPtr<ID3D12Device>) -> ComPtr<ID3D12CommandAllocator> {
    let mut raw: *mut c_void = ptr::null_mut();
    // SAFETY: `dev` is live.
    let hr = unsafe {
        ((*(*dev.as_ptr()).vtbl).create_command_allocator)(
            dev.as_ptr(),
            D3D12_COMMAND_LIST_TYPE_DIRECT,
            &IID_ID3D12_COMMAND_ALLOCATOR,
            &mut raw,
        )
    };
    assert!(
        hr >= 0 && !raw.is_null(),
        "CreateCommandAllocator hr=0x{:08x}",
        hr as u32
    );
    // SAFETY: CreateCommandAllocator returned an owning allocator.
    unsafe { ComPtr::from_raw(raw as *mut ID3D12CommandAllocator) }.unwrap()
}

pub fn create_cl6(
    dev: &ComPtr<ID3D12Device>,
    alloc: &ComPtr<ID3D12CommandAllocator>,
) -> ComPtr<ID3D12GraphicsCommandList6> {
    let mut raw: *mut c_void = ptr::null_mut();
    // SAFETY: `dev`, `alloc`, and IID match `ID3D12GraphicsCommandList6`.
    let hr = unsafe {
        ((*(*dev.as_ptr()).vtbl).create_command_list)(
            dev.as_ptr(),
            0,
            D3D12_COMMAND_LIST_TYPE_DIRECT,
            alloc.as_ptr() as *mut c_void,
            ptr::null_mut(),
            &IID_ID3D12_GRAPHICS_COMMAND_LIST6,
            &mut raw,
        )
    };
    assert!(
        hr >= 0 && !raw.is_null(),
        "CreateCommandList6 hr=0x{:08x}",
        hr as u32
    );
    // SAFETY: CreateCommandList6 returned an owning command list.
    unsafe { ComPtr::from_raw(raw as *mut ID3D12GraphicsCommandList6) }.unwrap()
}

pub fn create_cmd_objects(
    dev: &ComPtr<ID3D12Device>,
) -> (
    ComPtr<ID3D12CommandAllocator>,
    ComPtr<ID3D12GraphicsCommandList6>,
    ComPtr<ID3D12Fence>,
) {
    let alloc = create_allocator(dev);
    let cl = create_cl6(dev, &alloc);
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
    assert!(
        fhr >= 0 && !raw_fence.is_null(),
        "CreateFence hr=0x{:08x}",
        fhr as u32
    );
    // SAFETY: CreateFence returned an owning fence.
    let fence = unsafe { ComPtr::from_raw(raw_fence as *mut ID3D12Fence) }.unwrap();
    (alloc, cl, fence)
}

pub fn wait_fence(fence: &ComPtr<ID3D12Fence>, value: u64) {
    let deadline = Instant::now() + Duration::from_secs(60);
    loop {
        // SAFETY: `fence` is live.
        let v = unsafe { ((*(*fence.as_ptr()).vtbl).get_completed_value)(fence.as_ptr()) };
        if v >= value {
            return;
        }
        if Instant::now() > deadline {
            panic!("fence wait timeout (target={value} got={v})");
        }
        std::thread::sleep(Duration::from_millis(2));
    }
}

pub fn create_buffer(
    dev: &ComPtr<ID3D12Device>,
    size: u64,
    heap: mh_d3d12_raw::types::D3D12HeapType,
    flags: mh_d3d12_raw::types::D3D12ResourceFlags,
    initial_state: mh_d3d12_raw::types::D3D12ResourceStates,
) -> ComPtr<ID3D12Resource> {
    let mut raw: *mut ID3D12Resource = ptr::null_mut();
    // SAFETY: `dev` is live; wrap_create_buffer is the unhooked-style helper.
    let hr = unsafe {
        wrap_create_buffer(dev.as_ptr(), heap, size, flags, initial_state, &mut raw)
    };
    assert!(
        hr >= 0 && !raw.is_null(),
        "CreateCommittedResource buffer hr=0x{:08x}",
        hr as u32
    );
    // SAFETY: create succeeded.
    unsafe { ComPtr::from_raw(raw) }.unwrap()
}

pub fn get_va(res: &ComPtr<ID3D12Resource>) -> u64 {
    // SAFETY: valid buffer resource.
    unsafe { ((*(*res.as_ptr()).vtbl).get_gpu_virtual_address)(res.as_ptr()) }
}

/// Persistently maps an UPLOAD buffer with an empty CPU read range and returns
/// the writable pointer (valid for the resource lifetime).
pub fn map_upload(res: &ComPtr<ID3D12Resource>) -> *mut u8 {
    let range = D3D12Range { begin: 0, end: 0 };
    let mut ptr: *mut c_void = ptr::null_mut();
    // SAFETY: `res` is a live UPLOAD buffer.
    let hr = unsafe { ((*(*res.as_ptr()).vtbl).map)(res.as_ptr(), 0, &range, &mut ptr) };
    assert!(
        hr >= 0 && !ptr.is_null(),
        "Map upload hr=0x{:08x}",
        hr as u32
    );
    ptr as *mut u8
}

pub fn create_texture2d_rt(dev: &ComPtr<ID3D12Device>) -> ComPtr<ID3D12Resource> {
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
        sample_desc: DxgiSampleDesc {
            count: 1,
            quality: 0,
        },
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
    assert!(
        hr >= 0 && !raw.is_null(),
        "CreateCommittedResource RT hr=0x{:08x}",
        hr as u32
    );
    // SAFETY: create succeeded.
    unsafe { ComPtr::from_raw(raw as *mut ID3D12Resource) }.unwrap()
}

pub fn create_rtv_heap(
    dev: &ComPtr<ID3D12Device>,
) -> (
    ComPtr<ID3D12DescriptorHeap>,
    mh_d3d12_raw::types::D3D12CpuDescriptorHandle,
) {
    let hd = D3D12DescriptorHeapDesc {
        typ: D3D12_DESCRIPTOR_HEAP_TYPE_RTV,
        num_descriptors: 1,
        flags: 0,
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
    assert!(
        hr >= 0 && !raw.is_null(),
        "CreateDescriptorHeap(RTV) hr=0x{:08x}",
        hr as u32
    );
    // SAFETY: create succeeded.
    let heap = unsafe { ComPtr::from_raw(raw as *mut ID3D12DescriptorHeap) }.unwrap();
    let mut cpu = mh_d3d12_raw::types::D3D12CpuDescriptorHandle::default();
    // SAFETY: `heap` is live; `cpu` is writable.
    unsafe {
        ((*(*heap.as_ptr()).vtbl).get_cpu_descriptor_handle_for_heap_start)(
            heap.as_ptr(),
            &mut cpu,
        );
    }
    (heap, cpu)
}

pub fn create_rtv(
    dev: &ComPtr<ID3D12Device>,
    res: &ComPtr<ID3D12Resource>,
    cpu: mh_d3d12_raw::types::D3D12CpuDescriptorHandle,
) {
    // SAFETY: `dev` is live.
    let slot: OpaqueSlot = unsafe { (*(*dev.as_ptr()).vtbl).create_render_target_view };
    // SAFETY: slot 20 is `CreateRenderTargetView`.
    let f: unsafe extern "system" fn(
        *mut ID3D12Device,
        *mut c_void,
        *const c_void,
        mh_d3d12_raw::types::D3D12CpuDescriptorHandle,
    ) = unsafe { core::mem::transmute(slot) };
    // SAFETY: `dev`/`res` live and null desc uses resource format.
    unsafe { f(dev.as_ptr(), res.as_ptr() as *mut c_void, ptr::null(), cpu) };
}

pub unsafe fn cl_set_descriptor_heaps(
    cl: *mut ID3D12GraphicsCommandList,
    heap: &ComPtr<ID3D12DescriptorHeap>,
) {
    // SAFETY: `cl` is live.
    let slot: OpaqueSlot = unsafe { (*(*cl).vtbl).set_descriptor_heaps };
    // SAFETY: slot 28 is `SetDescriptorHeaps(UINT, ID3D12DescriptorHeap* const*)`.
    let f: PfnSetDescriptorHeaps = unsafe { core::mem::transmute(slot) };
    let raw = heap.as_ptr() as *mut c_void;
    // SAFETY: `cl` is live and `raw` points to a live heap.
    unsafe { f(cl, 1, &raw as *const *mut c_void) };
}

pub unsafe fn cl_om_set_render_targets(
    cl: *mut ID3D12GraphicsCommandList,
    rtv: mh_d3d12_raw::types::D3D12CpuDescriptorHandle,
) {
    // SAFETY: `cl` is live.
    let slot: OpaqueSlot = unsafe { (*(*cl).vtbl).om_set_render_targets };
    // SAFETY: slot 46 is `OMSetRenderTargets`.
    let f: PfnOmSetRenderTargets = unsafe { core::mem::transmute(slot) };
    let rtvs = [rtv];
    // SAFETY: `cl` is live and `rtvs` holds one valid RTV.
    unsafe { f(cl, 1, rtvs.as_ptr(), 0, ptr::null()) };
}

pub unsafe fn cl_clear_rtv(
    cl: *mut ID3D12GraphicsCommandList,
    rtv: mh_d3d12_raw::types::D3D12CpuDescriptorHandle,
    color: [f32; 4],
) {
    // SAFETY: `cl` is live.
    let slot: OpaqueSlot = unsafe { (*(*cl).vtbl).clear_render_target_view };
    // SAFETY: slot 48 is `ClearRenderTargetView`.
    let f: PfnClearRtv = unsafe { core::mem::transmute(slot) };
    // SAFETY: `cl` is live and `rtv` is valid.
    unsafe { f(cl, rtv, &color as *const [f32; 4], 0, ptr::null()) };
}

pub unsafe fn cl_set_viewport_scissor(cl: *mut ID3D12GraphicsCommandList) {
    // SAFETY: `cl` is live.
    let vslot: OpaqueSlot = unsafe { (*(*cl).vtbl).rs_set_viewports };
    // SAFETY: slot 21 is `RSSetViewports`.
    let vf: PfnRsSetViewports = unsafe { core::mem::transmute(vslot) };
    let vp = D3D12Viewport {
        top_left_x: 0.0,
        top_left_y: 0.0,
        width: RT_SIZE as f32,
        height: RT_SIZE as f32,
        min_depth: 0.0,
        max_depth: 1.0,
    };
    // SAFETY: `cl` is live and `vp` is valid.
    unsafe { vf(cl, 1, &vp as *const D3D12Viewport) };
    // SAFETY: `cl` is live.
    let sslot: OpaqueSlot = unsafe { (*(*cl).vtbl).rs_set_scissor_rects };
    // SAFETY: slot 22 is `RSSetScissorRects`.
    let sf: PfnRsSetScissorRects = unsafe { core::mem::transmute(sslot) };
    let rect = mh_d3d12_raw::types::D3D12Rect {
        left: 0,
        top: 0,
        right: RT_SIZE as i32,
        bottom: RT_SIZE as i32,
    };
    // SAFETY: `cl` is live and `rect` is valid.
    unsafe { sf(cl, 1, &rect) };
}

unsafe fn cl_copy_texture_region(
    cl: *mut ID3D12GraphicsCommandList,
    dst: &D3D12TextureCopyLocation,
    src: &D3D12TextureCopyLocation,
) {
    // SAFETY: `cl` is live.
    let slot: OpaqueSlot = unsafe { (*(*cl).vtbl).copy_texture_region };
    // SAFETY: slot 16 is `CopyTextureRegion`.
    let f: PfnCopyTextureRegion = unsafe { core::mem::transmute(slot) };
    // SAFETY: `cl`, `dst`, `src` are valid live objects.
    unsafe { f(cl, dst, 0, 0, 0, src, ptr::null()) };
}

pub unsafe fn record_rt_copy_to_readback(
    cl: *mut ID3D12GraphicsCommandList,
    rt: &ComPtr<ID3D12Resource>,
    rb: &ComPtr<ID3D12Resource>,
) {
    // SAFETY: caller guarantees CL/RT/readback are live and in valid states.
    unsafe { record_rt_copy_to_readback_at(cl, rt, rb, 0) };
}

pub unsafe fn record_rt_copy_to_readback_at(
    cl: *mut ID3D12GraphicsCommandList,
    rt: &ComPtr<ID3D12Resource>,
    rb: &ComPtr<ID3D12Resource>,
    dst_offset: u64,
) {
    let rt_to_copy = D3D12ResourceBarrier {
        typ: D3D12_RESOURCE_BARRIER_TYPE_TRANSITION,
        flags: D3D12_RESOURCE_BARRIER_FLAG_NONE,
        data: mh_d3d12_raw::types::D3D12ResourceBarrierUnion {
            transition: mh_d3d12_raw::types::D3D12ResourceTransitionBarrier {
                p_resource: rt.as_ptr() as *mut c_void,
                subresource: D3D12_RESOURCE_BARRIER_ALL_SUBRESOURCES,
                state_before: D3D12_RESOURCE_STATE_RENDER_TARGET,
                state_after: D3D12_RESOURCE_STATE_COPY_SOURCE,
            },
        },
    };
    let dst_loc = D3D12TextureCopyLocation {
        resource: rb.as_ptr() as *mut c_void,
        typ: D3D12_TEXTURE_COPY_TYPE_PLACED_FOOTPRINT,
        _pad: 0,
        data: D3D12TextureCopyLocationUnion {
            placed_footprint: D3D12PlacedSubresourceFootprint {
                offset: dst_offset,
                format: DXGI_FORMAT_R8G8B8A8_UNORM,
                width: RT_SIZE,
                height: RT_SIZE,
                depth: 1,
                row_pitch: READBACK_ROW_PITCH,
            },
        },
    };
    let src_loc = D3D12TextureCopyLocation {
        resource: rt.as_ptr() as *mut c_void,
        typ: D3D12_TEXTURE_COPY_TYPE_SUBRESOURCE_INDEX,
        _pad: 0,
        data: D3D12TextureCopyLocationUnion {
            subresource_index: 0,
        },
    };
    // SAFETY: `cl` is live; RT is in COPY_SOURCE and readback is COPY_DEST.
    unsafe {
        wrap_resource_barrier(cl, 1, &rt_to_copy);
        cl_copy_texture_region(cl, &dst_loc, &src_loc);
    }
}

/// Reads one RGBA8 pixel at `offset` (byte offset into the readback buffer).
pub fn readback_pixel_at(rb: &ComPtr<ID3D12Resource>, offset: u64) -> u32 {
    let range = D3D12Range {
        begin: 0,
        end: (offset + 4) as usize,
    };
    let mut p: *mut c_void = ptr::null_mut();
    // SAFETY: `rb` is a live READBACK resource covering `offset + 4`.
    let hr = unsafe { ((*(*rb.as_ptr()).vtbl).map)(rb.as_ptr(), 0, &range, &mut p) };
    assert!(
        hr >= 0 && !p.is_null(),
        "Map readback hr=0x{:08x}",
        hr as u32
    );
    // SAFETY: mapped readback covers `offset + 4`.
    let pixel = unsafe { *((p as *const u8).add(offset as usize) as *const u32) };
    // SAFETY: unmap readback.
    unsafe { ((*(*rb.as_ptr()).vtbl).unmap)(rb.as_ptr(), 0, ptr::null()) };
    pixel
}

pub fn readback_pixel(rb: &ComPtr<ID3D12Resource>) -> u32 {
    let range = D3D12Range {
        begin: 0,
        end: READBACK_BYTES as usize,
    };
    let mut p: *mut c_void = ptr::null_mut();
    // SAFETY: `rb` is a live READBACK resource of READBACK_BYTES.
    let hr = unsafe { ((*(*rb.as_ptr()).vtbl).map)(rb.as_ptr(), 0, &range, &mut p) };
    assert!(
        hr >= 0 && !p.is_null(),
        "Map readback hr=0x{:08x}",
        hr as u32
    );
    // SAFETY: mapped readback covers the 8x8 RGBA8 footprint.
    let pixel = unsafe { *(p as *const u32) };
    // SAFETY: unmap readback.
    unsafe { ((*(*rb.as_ptr()).vtbl).unmap)(rb.as_ptr(), 0, ptr::null()) };
    pixel
}

pub fn readback_hash(rb: &ComPtr<ID3D12Resource>) -> u64 {
    let range = D3D12Range {
        begin: 0,
        end: READBACK_BYTES as usize,
    };
    let mut p: *mut c_void = ptr::null_mut();
    // SAFETY: `rb` is a live READBACK resource of READBACK_BYTES.
    let hr = unsafe { ((*(*rb.as_ptr()).vtbl).map)(rb.as_ptr(), 0, &range, &mut p) };
    assert!(
        hr >= 0 && !p.is_null(),
        "Map readback hr=0x{:08x}",
        hr as u32
    );
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    // SAFETY: each row is 32 valid bytes at `row * READBACK_ROW_PITCH`.
    unsafe {
        let base = p as *const u8;
        for row in 0..RT_SIZE {
            let row_ptr = base.add((row * READBACK_ROW_PITCH) as usize);
            for col in 0..(RT_SIZE * 4) {
                h ^= u64::from(*row_ptr.add(col as usize));
                h = h.wrapping_mul(0x0000_0100_0000_01B3);
            }
        }
        ((*(*rb.as_ptr()).vtbl).unmap)(rb.as_ptr(), 0, ptr::null());
    }
    h
}

pub fn create_u32_readback(dev: &ComPtr<ID3D12Device>) -> ComPtr<ID3D12Resource> {
    create_buffer(
        dev,
        256,
        D3D12_HEAP_TYPE_READBACK,
        D3D12_RESOURCE_FLAG_NONE,
        D3D12_RESOURCE_STATE_COPY_DEST,
    )
}

pub fn read_u32_readback(rb: &ComPtr<ID3D12Resource>) -> u32 {
    let range = D3D12Range { begin: 0, end: 4 };
    let mut p: *mut c_void = ptr::null_mut();
    // SAFETY: `rb` is a live READBACK buffer of at least 4 bytes.
    let hr = unsafe { ((*(*rb.as_ptr()).vtbl).map)(rb.as_ptr(), 0, &range, &mut p) };
    assert!(
        hr >= 0 && !p.is_null(),
        "Map readback hr=0x{:08x}",
        hr as u32
    );
    // SAFETY: mapped readback covers 4 bytes.
    let v = unsafe { *(p as *const u32) };
    // SAFETY: unmap readback.
    unsafe { ((*(*rb.as_ptr()).vtbl).unmap)(rb.as_ptr(), 0, ptr::null()) };
    v
}

// ---------------------------------------------------------------------------
// Root signature / mesh PSO helpers
// ---------------------------------------------------------------------------

pub fn build_rs_blob(
    d3d: &RealD3D12,
    params: &[D3D12RootParameter1],
    flags: u32,
) -> Vec<u8> {
    serialize_rs(d3d, params, flags).expect("serialize root signature")
}

/// Canonicalizes `blob`, builds emu gfx/compute variants, creates the host RS
/// at `blob` and registers all aux variants (transfers variant COM refs).
pub fn register_host_rs(
    dev: &ComPtr<ID3D12Device>,
    blob: &[u8],
) -> ComPtr<ID3D12RootSignature> {
    let gfx_blob = mh_emu::canonicalize_root_signature(blob).unwrap_or_else(|| blob.to_vec());
    let rw = mh_emu::build_root_signature_variants(&gfx_blob, false)
        .expect("build_root_signature_variants");
    assert!(rw.rewrite_gfx && !rw.gfx_blob.is_empty() && !rw.compute_blob.is_empty());
    let host_rs = create_root_signature(dev, &gfx_blob).expect("CreateRootSignature host");
    let host_ptr = host_rs.as_ptr() as usize;
    let gfx_aux = create_root_signature(dev, &rw.gfx_blob).expect("CreateRootSignature gfx aux");
    let compute_aux =
        create_root_signature(dev, &rw.compute_blob).expect("CreateRootSignature compute aux");
    // SAFETY: `host_rs` is live; aux pointers transfer their owning refs once;
    // `gfx_blob`/`rw` outlive the call.
    unsafe {
        mh_emu::register_root_signature_ext(
            host_ptr as *mut ID3D12RootSignature,
            0,
            &gfx_blob,
            &rw,
            gfx_aux.into_raw(),
            compute_aux.into_raw(),
        );
    }
    host_rs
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

pub fn create_mesh_pso(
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

// ---------------------------------------------------------------------------
// Host root-param setters with track::on_cmd_root_* book-keeping
// ---------------------------------------------------------------------------

pub unsafe fn set_gfx_consts(
    cl: *mut ID3D12GraphicsCommandList,
    cl_addr: usize,
    idx: u32,
    vals: &[u32],
    off: u32,
) {
    // SAFETY: `cl` is live and `vals` has `vals.len()` readable u32 values.
    unsafe {
        ((*(*cl).vtbl).set_graphics_root_32bit_constants)(
            cl,
            idx,
            vals.len() as u32,
            vals.as_ptr() as *const c_void,
            off,
        );
        mh_emu::track::on_cmd_root_const_n(cl_addr, true, idx, vals, off);
    }
}

pub unsafe fn set_gfx_const1(
    cl: *mut ID3D12GraphicsCommandList,
    cl_addr: usize,
    idx: u32,
    val: u32,
    off: u32,
) {
    // SAFETY: `cl` is live.
    unsafe {
        ((*(*cl).vtbl).set_graphics_root_32bit_constant)(cl, idx, val, off);
        mh_emu::track::on_cmd_root_const1(cl_addr, true, idx, val, off);
    }
}

pub unsafe fn set_gfx_cbv(
    cl: *mut ID3D12GraphicsCommandList,
    cl_addr: usize,
    idx: u32,
    va: u64,
) {
    // SAFETY: `cl` is live.
    unsafe {
        ((*(*cl).vtbl).set_graphics_root_constant_buffer_view)(cl, idx, va);
        mh_emu::track::on_cmd_root_va(cl_addr, true, 0, idx, va);
    }
}

pub unsafe fn set_gfx_uav(
    cl: *mut ID3D12GraphicsCommandList,
    cl_addr: usize,
    idx: u32,
    va: u64,
) {
    // SAFETY: `cl` is live.
    unsafe {
        ((*(*cl).vtbl).set_graphics_root_unordered_access_view)(cl, idx, va);
        mh_emu::track::on_cmd_root_va(cl_addr, true, 2, idx, va);
    }
}

pub fn setup_graphics_rs_and_pso(
    cl: *mut ID3D12GraphicsCommandList,
    cl_addr: usize,
    host_rs: &ComPtr<ID3D12RootSignature>,
    mesh_pso: *mut c_void,
) {
    let host_rs_ptr = host_rs.as_ptr() as usize;
    mh_emu::track::on_cmd_set_root_signature(cl_addr, true, host_rs_ptr);
    // SAFETY: `cl` is live and `host_rs`/`mesh_pso` are valid.
    unsafe { wrap_set_graphics_rs(cl, host_rs_ptr as *mut c_void) };
    mh_emu::track::on_cmd_set_pso(cl_addr, mesh_pso as usize);
    // SAFETY: `cl` is live and `mesh_pso` is the emulated game handle.
    unsafe { wrap_set_pipeline_state(cl, mesh_pso) };
}

pub fn submit_lists(
    queue: &ComPtr<ID3D12CommandQueue>,
    lists: &[*mut ID3D12CommandList],
) {
    // SAFETY: `queue` is live; read the original vtable slot.
    let orig_exec = unsafe { (*(*queue.as_ptr()).vtbl).execute_command_lists };
    // SAFETY: queue, lists, and the unhooked original are valid.
    unsafe {
        mh_emu::handle_execute_command_lists(queue.as_ptr(), lists.len() as u32, lists.as_ptr(), orig_exec);
    }
}

pub fn signal_and_wait(queue: &ComPtr<ID3D12CommandQueue>, fence: &ComPtr<ID3D12Fence>, value: u64) {
    // SAFETY: `queue` and `fence` are live.
    let shr = unsafe {
        ((*(*queue.as_ptr()).vtbl).signal)(queue.as_ptr(), fence.as_ptr() as *mut c_void, value)
    };
    assert!(
        shr >= 0,
        "Queue::Signal hr=0x{:08x}",
        shr as u32
    );
    wait_fence(fence, value);
}

pub fn assert_debug_clean(debug: &DebugState, label: &str) {
    let messages = debug.capture_debug_messages(Some(label), true);
    let (errors, warnings, _) = debug.counters();
    assert_eq!(
        errors, 0,
        "{label}: InfoQueue errors={errors} warnings={warnings} msgs={messages:#?}"
    );
    assert_eq!(
        warnings, 0,
        "{label}: InfoQueue warnings={warnings} errors={errors} msgs={messages:#?}"
    );
}

/// Calls `ID3D12Device::GetDeviceRemovedReason` and returns the HRESULT.
pub fn device_removed_reason(dev: &ComPtr<ID3D12Device>) -> i32 {
    // SAFETY: `dev` is a live `ID3D12Device` and slot 37 reads its vtable.
    let slot: OpaqueSlot = unsafe { (*(*dev.as_ptr()).vtbl).get_device_removed_reason };
    // SAFETY: slot 37 of ID3D12DeviceVtbl is GetDeviceRemovedReason(this) -> HRESULT.
    let f: unsafe extern "system" fn(*mut c_void) -> i32 = unsafe { core::mem::transmute(slot) };
    // SAFETY: `dev` is a live ID3D12Device.
    unsafe { f(dev.as_ptr() as *mut c_void) }
}

/// Helper for `Path`-typed callers (keeps parity with gpu_block3_common).
pub fn log_dir_of(env: &GpuEnv) -> &Path {
    &env.log_dir
}
