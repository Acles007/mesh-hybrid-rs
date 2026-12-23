//! Real-GPU Debug Layer regression tests for hotfix v0.10.6 (Bloques 2 y 3):
//! (a) normal vertex+pixel graphics PSO with FUSION=on + TOPO=on: repeated
//!     `Reset`/`Close` must return `S_OK` with zero InfoQueue errors/warnings.
//! (b) TopologyCache miss/compact path with the forensic v0.10.5 hang case
//!     (`x=130`, `max_prims=128`, `bytes=100608`, `compact=true`) and repeated
//!     misses with deferred release retention; plus Enhanced Barriers fail-safe
//!     fallback to dynamic FAST. Requires zero InfoQueue errors/warnings.
//! Also exercises Bloque 3 root signature rewriting end-to-end: the game root
//! signature denies VERTEX/HULL/DOMAIN/GEOMETRY/PIXEL/MESH/AMPLIFICATION access;
//! the converted GFX variant must clear all DENY flags and add ALLOW_IA so a
//! vertex+pixel PSO can be created instead of E_INVALIDARG.

use core::ffi::c_void;
use core::ptr;
use std::fs;
use std::path::PathBuf;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use mh_abi::hash::{compute_layout_hash, sha256_u64, LayoutKey, LAYOUT_POLICY_NEEDS_LOWER16};
use mh_d3d12_raw::guids::{
    IID_ID3D12_COMMAND_ALLOCATOR, IID_ID3D12_COMMAND_QUEUE, IID_ID3D12_COMMAND_SIGNATURE,
    IID_ID3D12_DEVICE2, IID_ID3D12_FENCE, IID_ID3D12_GRAPHICS_COMMAND_LIST6,
    IID_ID3D12_PIPELINE_STATE, IID_ID3D12_RESOURCE,
};
use mh_d3d12_raw::types::{
    D3D12CommandListType, D3D12CommandQueueDesc, D3D12CommandSignatureDesc,
    D3D12ComputePipelineStateDesc, D3D12GpuDescriptorHandle, D3D12HeapProperties, D3D12HeapType,
    D3D12IndexBufferView, D3D12IndirectArgRootDescriptor, D3D12IndirectArgumentDesc,
    D3D12IndirectArgumentDescUnion, D3D12PipelineStateStreamDesc, D3D12PrimitiveTopology,
    D3D12Range, D3D12ResourceBarrier, D3D12ResourceDesc, D3D12ResourceFlags, D3D12ResourceStates,
    D3D12RootConstants, D3D12RootParameter1, D3D12RootParameter1Union, D3D12ShaderBytecode,
    DxgiSampleDesc, D3D12_COMMAND_LIST_TYPE_DIRECT, D3D12_FENCE_FLAG_NONE, D3D12_HEAP_FLAG_NONE,
    D3D12_HEAP_TYPE_UPLOAD, D3D12_INDIRECT_ARGUMENT_TYPE_DISPATCH_MESH,
    D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_DEPTH_STENCIL, D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_MS,
    D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_PRIMITIVE_TOPOLOGY, D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_PS,
    D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_ROOT_SIGNATURE, D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_VS,
    D3D12_PRIMITIVE_TOPOLOGY_TYPE_TRIANGLE, D3D12_RESOURCE_DIMENSION_BUFFER,
    D3D12_ROOT_PARAMETER_TYPE_32BIT_CONSTANTS, D3D12_SHADER_VISIBILITY_ALL,
    D3D12_TEXTURE_LAYOUT_ROW_MAJOR, DXGI_FORMAT_UNKNOWN,
};
use mh_d3d12_raw::vtables::{
    ID3D12CommandAllocator, ID3D12CommandList, ID3D12CommandQueue, ID3D12Device, ID3D12Device2,
    ID3D12Fence, ID3D12GraphicsCommandList, ID3D12GraphicsCommandList6,
    ID3D12Resource, ID3D12RootSignature,
};
use mh_d3d12_raw::{ComPtr, DxcSession, RealD3D12, GUID, HRESULT};
use mh_dxil::meta::extract_ms_meta_from_dxbc;
use mh_emu::{EmuClOps, EmuDeviceOps, StreamView};
use mh_warmer::d3d12::{
    build_default_gfx_state_bytes, create_hidden_device, create_root_signature, serialize_rs,
    AlignedStreamBuf, DebugState,
};
use mh_warmer::logic::WarmerOptions;

const NORMAL_VS: &str = r#"
struct VSOut { float4 pos : SV_Position; };
VSOut main(uint id : SV_VertexID) {
    VSOut o;
    o.pos = float4(0.0, 0.0, 0.0, 1.0);
    return o;
}
"#;

const NORMAL_PS: &str = r#"
struct PSIn { float4 pos : SV_Position; };
float4 main(PSIn i) : SV_Target { return float4(0.25, 0.5, 0.75, 1.0); }
"#;

/// Mesh shader matching the forensic TopologyCache hang case:
/// `max_verts=64`, `max_prims=128` (tris[128]) with constant output count 126
/// -> `const_prim_count != max_prims` => `need_compact=true`.
const TOPO_MS: &str = r#"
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

const TOPO_PS: &str = r#"
struct PSIn { float4 pos : SV_Position; float3 nrm : NORMAL; };
float4 main(PSIn i) : SV_Target { return float4(i.nrm * 0.5 + 0.5, 1.0); }
"#;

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

fn temp_dir(tag: &str) -> PathBuf {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let p = std::env::temp_dir().join(format!(
        "mh_warmer_block2_topo_{tag}_{}_{}",
        std::process::id(),
        nanos
    ));
    let _ = fs::remove_dir_all(&p);
    fs::create_dir_all(&p).expect("create temp dir");
    p
}

// ---------------------------------------------------------------------------
// Real D3D12 vtable wrappers as EmuDeviceOps / EmuClOps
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
    heap_type: D3D12HeapType,
    size: u64,
    flags: D3D12ResourceFlags,
    initial_state: D3D12ResourceStates,
    out: *mut *mut ID3D12Resource,
) -> HRESULT {
    let hp = D3D12HeapProperties {
        typ: heap_type,
        ..Default::default()
    };
    let rd = D3D12ResourceDesc {
        dimension: D3D12_RESOURCE_DIMENSION_BUFFER,
        width: size,
        height: 1,
        depth_or_array_size: 1,
        mip_levels: 1,
        format: DXGI_FORMAT_UNKNOWN,
        sample_desc: DxgiSampleDesc {
            count: 1,
            quality: 0,
        },
        layout: D3D12_TEXTURE_LAYOUT_ROW_MAJOR,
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
    // SAFETY: `dev` is live and `desc` is valid per engine caller contract.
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
    // SAFETY: `cl` is a live command list; barriers are valid for `num` entries.
    unsafe { ((*(*cl).vtbl).resource_barrier)(cl, num, barriers as *const c_void) }
}

unsafe extern "system" fn wrap_set_pipeline_state(
    cl: *mut ID3D12GraphicsCommandList,
    pso: *mut c_void,
) {
    // SAFETY: `cl` is live.
    unsafe { ((*(*cl).vtbl).set_pipeline_state)(cl, pso) }
}

unsafe extern "system" fn wrap_set_compute_rs(cl: *mut ID3D12GraphicsCommandList, rs: *mut c_void) {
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
    root_index: u32,
    num_values: u32,
    data: *const c_void,
    dest_offset: u32,
) {
    // SAFETY: `cl` is live and `data` is valid for `num_values` u32 values.
    unsafe {
        ((*(*cl).vtbl).set_compute_root_32bit_constants)(
            cl,
            root_index,
            num_values,
            data,
            dest_offset,
        )
    }
}

unsafe extern "system" fn wrap_set_graphics_consts(
    cl: *mut ID3D12GraphicsCommandList,
    root_index: u32,
    num_values: u32,
    data: *const c_void,
    dest_offset: u32,
) {
    // SAFETY: `cl` is live and `data` is valid for `num_values` u32 values.
    unsafe {
        ((*(*cl).vtbl).set_graphics_root_32bit_constants)(
            cl,
            root_index,
            num_values,
            data,
            dest_offset,
        )
    }
}

unsafe extern "system" fn wrap_set_compute_cbv(
    cl: *mut ID3D12GraphicsCommandList,
    root_index: u32,
    va: u64,
) {
    // SAFETY: `cl` is live.
    unsafe { ((*(*cl).vtbl).set_compute_root_constant_buffer_view)(cl, root_index, va) }
}

unsafe extern "system" fn wrap_set_graphics_cbv(
    cl: *mut ID3D12GraphicsCommandList,
    root_index: u32,
    va: u64,
) {
    // SAFETY: `cl` is live.
    unsafe { ((*(*cl).vtbl).set_graphics_root_constant_buffer_view)(cl, root_index, va) }
}

unsafe extern "system" fn wrap_set_compute_srv(
    cl: *mut ID3D12GraphicsCommandList,
    root_index: u32,
    va: u64,
) {
    // SAFETY: `cl` is live.
    unsafe { ((*(*cl).vtbl).set_compute_root_shader_resource_view)(cl, root_index, va) }
}

unsafe extern "system" fn wrap_set_graphics_srv(
    cl: *mut ID3D12GraphicsCommandList,
    root_index: u32,
    va: u64,
) {
    // SAFETY: `cl` is live.
    unsafe { ((*(*cl).vtbl).set_graphics_root_shader_resource_view)(cl, root_index, va) }
}

unsafe extern "system" fn wrap_set_compute_uav(
    cl: *mut ID3D12GraphicsCommandList,
    root_index: u32,
    va: u64,
) {
    // SAFETY: `cl` is live.
    unsafe { ((*(*cl).vtbl).set_compute_root_unordered_access_view)(cl, root_index, va) }
}

unsafe extern "system" fn wrap_set_graphics_uav(
    cl: *mut ID3D12GraphicsCommandList,
    root_index: u32,
    va: u64,
) {
    // SAFETY: `cl` is live.
    unsafe { ((*(*cl).vtbl).set_graphics_root_unordered_access_view)(cl, root_index, va) }
}

unsafe extern "system" fn wrap_ia_set_index_buffer(
    cl: *mut ID3D12GraphicsCommandList,
    view: *const D3D12IndexBufferView,
) {
    // SAFETY: `cl` is live and `view` is valid per engine caller contract.
    unsafe { ((*(*cl).vtbl).ia_set_index_buffer)(cl, view) }
}

unsafe extern "system" fn wrap_ia_set_primitive_topology(
    cl: *mut ID3D12GraphicsCommandList,
    topo: D3D12PrimitiveTopology,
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
    // SAFETY: `cl` is live and arguments follow the engine caller contract.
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
    // SAFETY: `cl` is live and resources are valid per engine caller contract.
    unsafe {
        ((*(*cl).vtbl).copy_buffer_region)(cl, dst, dst_offset, src, src_offset, num_bytes)
    }
}

fn device_ops() -> EmuDeviceOps {
    EmuDeviceOps {
        create_compute_pso: Some(wrap_create_compute_pso),
        create_gfx_pso: Some(wrap_create_gfx_pso),
        create_buffer: Some(wrap_create_buffer),
        create_root_signature: Some(wrap_create_root_signature),
        create_command_signature: Some(wrap_create_command_signature),
    }
}

fn cl_ops() -> EmuClOps {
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

struct CmdObjects {
    queue: ComPtr<ID3D12CommandQueue>,
    alloc: ComPtr<ID3D12CommandAllocator>,
    cl: ComPtr<ID3D12GraphicsCommandList6>,
    fence: ComPtr<ID3D12Fence>,
}

fn create_cmd_objects(dev: &ComPtr<ID3D12Device>) -> CmdObjects {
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
    // SAFETY: CreateCommandQueue returned an owning ID3D12CommandQueue.
    let queue = unsafe { ComPtr::from_raw(raw_queue as *mut ID3D12CommandQueue) }.unwrap();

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
    CmdObjects {
        queue,
        alloc,
        cl,
        fence,
    }
}

fn wait_fence(fence: &ComPtr<ID3D12Fence>, value: u64) {
    let deadline = Instant::now() + Duration::from_secs(20);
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

fn submit_and_wait(dev: &ComPtr<ID3D12Device>, objs: &CmdObjects, signal_value: u64) {
    let gcl = objs.cl.as_ptr() as *mut ID3D12GraphicsCommandList;
    // SAFETY: `objs.cl` is live and open.
    let close_hr = unsafe { ((*(*gcl).vtbl).close)(gcl) };
    assert_eq!(close_hr, 0, "CL Close() must return S_OK, got 0x{:08x}", close_hr as u32);
    let lists = [objs.cl.as_ptr() as *mut ID3D12CommandList];
    let orig_exec = {
        // SAFETY: `objs.queue` is live; read the real vtable slot.
        unsafe { (*(*objs.queue.as_ptr()).vtbl).execute_command_lists }
    };
    // SAFETY: queue, lists, and the unhooked original are valid.
    unsafe {
        mh_emu::handle_execute_command_lists(objs.queue.as_ptr(), 1, lists.as_ptr(), orig_exec);
    }
    // SAFETY: `objs.queue` and `objs.fence` are live.
    let shr = unsafe {
        ((*(*objs.queue.as_ptr()).vtbl).signal)(
            objs.queue.as_ptr(),
            objs.fence.as_ptr() as *mut c_void,
            signal_value,
        )
    };
    assert!(shr >= 0, "Queue::Signal hr=0x{:08x}", shr as u32);
    wait_fence(&objs.fence, signal_value);
    let _ = dev;
}

#[test]
fn gpu_block2_block3_topo_and_normal_gfx_debug_layer() {
    let Ok(dxc) = DxcSession::discover() else {
        eprintln!("skipping gpu_block2_block3 test: dxcompiler.dll unavailable");
        return;
    };
    let Ok(d3d) = RealD3D12::load(ptr::null_mut()) else {
        eprintln!("skipping gpu_block2_block3 test: d3d12.dll unavailable");
        return;
    };
    let root = temp_dir("block23");
    let log_dir = root.join("logs");
    let cache_root = root.join("cache").join("translated");
    fs::create_dir_all(&log_dir).unwrap();
    fs::create_dir_all(&cache_root).unwrap();

    // Environment is read once via OnceLocks; configure before any engine call.
    std::env::set_var("MESH_HYBRID_CACHE_DIR", &cache_root);
    std::env::set_var("MESH_HYBRID_LOG_DIR", &log_dir);
    std::env::set_var("MESH_HYBRID_CAPTURE", "1");
    std::env::set_var("MESH_HYBRID_BARRIER_FUSION", "1");
    std::env::set_var("MESH_HYBRID_TOPO_CACHE", "auto");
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
            eprintln!("skipping gpu_block2_block3 test: debug device unavailable: {e}");
            let _ = fs::remove_dir_all(&root);
            return;
        }
    };
    if !debug.has_info_queue() {
        eprintln!(
            "skipping gpu_block2_block3 test: Debug Layer/InfoQueue unavailable ({})",
            debug.status()
        );
        let _ = fs::remove_dir_all(&root);
        return;
    }
    // SAFETY: `dev` is a live ID3D12Device.
    unsafe {
        mh_emu::on_device_created(dev.as_ptr());
    }
    // SAFETY: `dev` is live during the whole test.
    let dev2 = unsafe { dev.query_interface::<ID3D12Device2>(&IID_ID3D12_DEVICE2) }.unwrap();

    // -----------------------------------------------------------------------
    // (a) Normal vertex+pixel PSO with FUSION=on + TOPO=on: repeated
    //     Reset/Close must return S_OK with zero debug errors/warnings.
    // -----------------------------------------------------------------------
    let vs_n = dxc.compile_hlsl(NORMAL_VS, "vs_6_0", "main").expect("compile VS");
    let ps_n = dxc.compile_hlsl(NORMAL_PS, "ps_6_0", "main").expect("compile PS");
    // Root signature with ALLOW_INPUT_ASSEMBLER_INPUT_LAYOUT (0x1).
    let normal_rs_blob = serialize_rs(&d3d, &[], 0x1).expect("serialize normal RS");
    let normal_rs = create_root_signature(&dev, &normal_rs_blob).expect("CreateRootSignature normal");
    let mut normal_gfx_state = build_default_gfx_state_bytes();
    disable_depth_in_gfx_state(&mut normal_gfx_state);
    let mut normal_stream = AlignedStreamBuf::from_bytes_aligned(&normal_gfx_state)
        .expect("gfx state stream");
    normal_stream.append_empty_input_layout();
    normal_stream.append(
        D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_ROOT_SIGNATURE,
        normal_rs.as_ptr() as *mut c_void,
    );
    normal_stream.append(
        D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_VS,
        D3D12ShaderBytecode {
            p_shader_bytecode: vs_n.as_ptr() as *const c_void,
            bytecode_length: vs_n.len(),
        },
    );
    normal_stream.append(
        D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_PS,
        D3D12ShaderBytecode {
            p_shader_bytecode: ps_n.as_ptr() as *const c_void,
            bytecode_length: ps_n.len(),
        },
    );
    normal_stream.append(
        D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_PRIMITIVE_TOPOLOGY,
        D3D12_PRIMITIVE_TOPOLOGY_TYPE_TRIANGLE,
    );
    let ndesc = normal_stream.as_mut_stream_desc();
    let mut raw_normal_pso: *mut c_void = ptr::null_mut();
    // SAFETY: `dev2`, `ndesc`, and the referenced shaders/RS stay alive.
    let nhr = unsafe {
        ((*(*dev2.as_ptr()).vtbl).create_pipeline_state)(
            dev2.as_ptr(),
            &ndesc,
            &IID_ID3D12_PIPELINE_STATE,
            &mut raw_normal_pso,
        )
    };
    assert_eq!(nhr, 0, "normal gfx PSO creation failed hr=0x{:08x}", nhr as u32);
    // SAFETY: CreatePipelineState succeeded with IID_ID3D12_PIPELINE_STATE.
    let normal_pso =
        unsafe { ComPtr::from_raw(raw_normal_pso as *mut mh_d3d12_raw::vtables::ID3D12PipelineState) }
            .unwrap();
    {
        let objs = create_cmd_objects(&dev);
        let cl_addr = objs.cl.as_ptr() as usize;
        let gcl = objs.cl.as_ptr() as *mut ID3D12GraphicsCommandList;
        for iter in 0..4u32 {
            mh_emu::track::on_cmd_reset(cl_addr, normal_pso.as_ptr() as usize);
            mh_emu::track::on_cmd_set_pso(cl_addr, normal_pso.as_ptr() as usize);
            mh_emu::track::on_cmd_set_root_signature(cl_addr, true, normal_rs.as_ptr() as usize);
            // SAFETY: `gcl` is live and open.
            let close_hr = unsafe { ((*(*gcl).vtbl).close)(gcl) };
            assert_eq!(
                close_hr, 0,
                "iter={iter} normal gfx CL Close() must be S_OK, got 0x{:08x}",
                close_hr as u32
            );
            mh_emu::track::on_cmd_close(cl_addr);
            if iter < 3 {
                // SAFETY: allocator is live and CL is closed.
                let rhr = unsafe {
                    ((*(*objs.alloc.as_ptr()).vtbl).reset)(objs.alloc.as_ptr())
                };
                assert_eq!(rhr, 0, "allocator Reset hr=0x{:08x}", rhr as u32);
                // SAFETY: CL is closed, allocator reset, PSO/RS live.
                let clr = unsafe {
                    ((*(*gcl).vtbl).reset)(
                        gcl,
                        objs.alloc.as_ptr() as *mut c_void,
                        normal_pso.as_ptr() as *mut c_void,
                    )
                };
                assert_eq!(clr, 0, "CL Reset hr=0x{:08x}", clr as u32);
            }
        }
        drop(objs);
    }
    {
        let messages = debug.capture_debug_messages(Some("normal_gfx"), true);
        let (errors, warnings, _) = debug.counters();
        assert_eq!(
            errors, 0,
            "normal gfx (a) InfoQueue errors={errors} warnings={warnings} msgs={messages:#?}"
        );
        assert_eq!(
            warnings, 0,
            "normal gfx (a) InfoQueue warnings={warnings} errors={errors} msgs={messages:#?}"
        );
    }

    // -----------------------------------------------------------------------
    // (b) TopologyCache miss/compact hang case (x=130, max_prims=128,
    //     bytes=100608) with a game root signature carrying every DENY flag.
    // -----------------------------------------------------------------------
    let game_rs_param = [D3D12RootParameter1 {
        parameter_type: D3D12_ROOT_PARAMETER_TYPE_32BIT_CONSTANTS,
        data: D3D12RootParameter1Union {
            constants: D3D12RootConstants {
                shader_register: 1,
                register_space: 0,
                num_32bit_values: 4,
            },
        },
        shader_visibility: D3D12_SHADER_VISIBILITY_ALL,
    }];
    // DENY VERTEX(0x2)|HULL(0x4)|DOMAIN(0x8)|GEOMETRY(0x10)|PIXEL(0x20)|
    // AMPLIFICATION(0x100)|MESH(0x200) = 0x33e.
    let game_rs_flags = 0x33eu32;
    let raw_rs_blob = serialize_rs(&d3d, &game_rs_param, game_rs_flags).expect("serialize game RS");
    let game_rs_blob = mh_emu::canonicalize_root_signature(&raw_rs_blob).unwrap_or(raw_rs_blob);
    let rs_hash = sha256_u64(&game_rs_blob);
    let rw = mh_emu::build_root_signature_variants(&game_rs_blob, false).expect("build RS variants");
    assert!(rw.rewrite_gfx && !rw.gfx_blob.is_empty() && !rw.compute_blob.is_empty());

    let game_rs = create_root_signature(&dev, &game_rs_blob).expect("CreateRootSignature game");
    let game_rs_ptr = game_rs.as_ptr();
    let gfx_aux = create_root_signature(&dev, &rw.gfx_blob).expect("CreateRootSignature gfx aux");
    let compute_aux =
        create_root_signature(&dev, &rw.compute_blob).expect("CreateRootSignature compute aux");
    // SAFETY: `game_rs` is live; aux pointers transfer their owning refs exactly once;
    // `game_rs_blob` and `rw` outlive the call.
    unsafe {
        mh_emu::register_root_signature_ext(
            game_rs_ptr,
            0,
            &game_rs_blob,
            &rw,
            gfx_aux.into_raw(),
            compute_aux.into_raw(),
        );
    }

    let ms_dxil = dxc.compile_hlsl(TOPO_MS, "ms_6_5", "main").expect("compile TOPO_MS");
    let ps_dxil = dxc.compile_hlsl(TOPO_PS, "ps_6_5", "main").expect("compile TOPO_PS");
    let ms_hash = sha256_u64(&ms_dxil);
    let ps_hash = sha256_u64(&ps_dxil);
    let ms_meta = extract_ms_meta_from_dxbc(&ms_dxil).expect("extract MS meta");
    assert_eq!(ms_meta.shader_max_prims, 128, "forensic max_prims must be 128");
    assert_eq!(ms_meta.shader_max_verts, 64);
    let needs_lower16 = ms_meta.needs_lower16;
    let layout_key = LayoutKey {
        layout_version: 1,
        convert_abi: mh_abi::registry::CONVERT_ABI_CURRENT,
        dxil_ms_hash: ms_hash,
        dxil_ps_hash: ps_hash,
        dxil_as_hash: 0,
        root_sig_hash: rs_hash,
        numthreads_x: ms_meta.numthreads_x,
        numthreads_y: ms_meta.numthreads_y,
        numthreads_z: ms_meta.numthreads_z,
        shader_max_verts: ms_meta.shader_max_verts,
        shader_max_prims: ms_meta.shader_max_prims,
        output_topology: ms_meta.output_topology,
        policy: if needs_lower16 {
            LAYOUT_POLICY_NEEDS_LOWER16
        } else {
            0
        },
    };
    let _layout_hash = compute_layout_hash(&layout_key).expect("layout_hash");

    // Runtime pipeline stream identical in shape to the game's mesh pipeline:
    // POD gfx_state + MS + PS + ROOT_SIGNATURE (with DENY_* flags in game RS).
    let mut gfx_state = build_default_gfx_state_bytes();
    disable_depth_in_gfx_state(&mut gfx_state);
    let mut stream = AlignedStreamBuf::from_bytes_aligned(&gfx_state).expect("gfx stream");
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
        game_rs_ptr as *mut c_void,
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
    assert_eq!(
        hr, 0,
        "mesh PSO creation failed (Bloque 3 root sig/flags?) hr=0x{:08x}",
        hr as u32
    );
    assert!(!out_pso.is_null());

    let objs = create_cmd_objects(&dev);
    let cl_addr = objs.cl.as_ptr() as usize;
    let cops = cl_ops();
    mh_emu::track::on_cmd_reset(cl_addr, 0);
    mh_emu::track::on_cmd_set_pso(cl_addr, out_pso as usize);
    mh_emu::track::on_cmd_set_root_signature(cl_addr, true, game_rs_ptr as usize);
    mh_emu::track::on_cmd_root_const_n(cl_addr, true, 0, &[4], 0);

    // Repeated misses with the forensic x=130 case (bytes=100608, compact=true).
    // `notify_resource_mutated(0)` forces global invalidation between dispatches
    // so every dispatch misses; with 1 MiB budget this also exercises eviction
    // and deferred retention (resources must remain alive until the submission
    // fence completes).
    for i in 0..6u32 {
        // SAFETY: `cl` is a live open ID3D12GraphicsCommandList6; ops are real vtables.
        let drawn = unsafe { mh_emu::handle_dispatch_mesh(objs.cl.as_ptr(), 130, 1, 1, &cops) };
        assert!(drawn, "iter={i} TopologyCache miss x=130 did not emit commands");
        mh_emu::notify_resource_mutated(0);
    }
    submit_and_wait(&dev, &objs, 1);

    // Reset allocator/list after the submission fence completed before
    // recording the next batch.
    // SAFETY: fence completed; allocator and CL are live and closed.
    let ar = unsafe { ((*(*objs.alloc.as_ptr()).vtbl).reset)(objs.alloc.as_ptr()) };
    assert_eq!(ar, 0, "allocator Reset hr=0x{:08x}", ar as u32);
    let gcl = objs.cl.as_ptr() as *mut ID3D12GraphicsCommandList;
    // SAFETY: allocator reset, CL closed.
    let cr = unsafe {
        ((*(*gcl).vtbl).reset)(
            gcl,
            objs.alloc.as_ptr() as *mut c_void,
            ptr::null_mut(),
        )
    };
    assert_eq!(cr, 0, "CL Reset hr=0x{:08x}", cr as u32);
    mh_emu::track::on_cmd_reset(cl_addr, 0);
    mh_emu::track::on_cmd_set_pso(cl_addr, out_pso as usize);
    mh_emu::track::on_cmd_set_root_signature(cl_addr, true, game_rs_ptr as usize);
    mh_emu::track::on_cmd_root_const_n(cl_addr, true, 0, &[4], 0);

    // Next dispatch after the fence completes: refresh_topo_retire drains the
    // retired entries (their resources were retained across the submission).
    // Also force enhanced barriers on this CL: TopologyCache must be skipped
    // fail-safe and dynamic FAST used instead.
    mh_emu::track::on_cl_enhanced_barrier(cl_addr);
    let drawn_eb = unsafe { mh_emu::handle_dispatch_mesh(objs.cl.as_ptr(), 4, 1, 1, &cops) };
    assert!(drawn_eb, "enhanced_barrier fail-safe dynamic FAST dispatch did not emit");
    submit_and_wait(&dev, &objs, 2);

    {
        let messages = debug.capture_debug_messages(Some("topo_block2"), false);
        let (errors, warnings, _) = debug.counters();
        assert_eq!(
            errors, 0,
            "TopologyCache (b) InfoQueue errors={errors} warnings={warnings} msgs={messages:#?}"
        );
        assert_eq!(
            warnings, 0,
            "TopologyCache (b) InfoQueue warnings={warnings} errors={errors} msgs={messages:#?}"
        );
    }

    let capture_text = fs::read_to_string(log_dir.join("capture.jsonl")).unwrap_or_default();
    assert!(
        capture_text.contains("topo_cache=miss compact=true bytes=100608"),
        "forensic TopologyCache miss case not exercised; capture={capture_text}"
    );
    assert!(
        capture_text.contains("TopologyCache omitido (enhanced_barriers)"),
        "enhanced barrier fail-safe log missing; capture={capture_text}"
    );
    assert!(
        !capture_text.contains("driver_pso_failure"),
        "unexpected driver_pso_failure during test; capture={capture_text}"
    );

    // -----------------------------------------------------------------------
    // (c) Real ExecuteIndirect(DISPATCH_MESH) on GPU: emulated destination
    //     args record dispatch x=2,y=1,z=1 with zero debug errors/warnings.
    // -----------------------------------------------------------------------
    // Reset allocator/list for a fresh recording.
    // SAFETY: fence 2 completed; allocator and CL are live and closed.
    let ar2 = unsafe { ((*(*objs.alloc.as_ptr()).vtbl).reset)(objs.alloc.as_ptr()) };
    assert_eq!(ar2, 0, "allocator Reset hr=0x{:08x}", ar2 as u32);
    let gcl2 = objs.cl.as_ptr() as *mut ID3D12GraphicsCommandList;
    // SAFETY: allocator reset, CL closed.
    let cr2 = unsafe {
        ((*(*gcl2).vtbl).reset)(
            gcl2,
            objs.alloc.as_ptr() as *mut c_void,
            ptr::null_mut(),
        )
    };
    assert_eq!(cr2, 0, "CL Reset hr=0x{:08x}", cr2 as u32);

    // Command signature { DISPATCH_MESH } (stride 12).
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
    // SAFETY: `dev` is live and `sig_desc`/`sig_arg` are valid stack structs.
    let sig_hr = unsafe {
        ((*(*dev.as_ptr()).vtbl).create_command_signature)(
            dev.as_ptr(),
            &sig_desc,
            ptr::null_mut(),
            &IID_ID3D12_COMMAND_SIGNATURE,
            &mut raw_sig,
        )
    };
    assert!(sig_hr >= 0 && !raw_sig.is_null(), "CreateCommandSignature hr=0x{:08x}", sig_hr as u32);
    // SAFETY: CreateCommandSignature succeeded.
    let sig_ptr = raw_sig;
    // SAFETY: `sig_desc`/`sig_arg` live for the synchronous registration call.
    unsafe {
        mh_emu::register_command_signature(sig_ptr, &sig_desc, ptr::null_mut(), true);
    }

    // UPLOAD argument buffer with {x=2,y=1,z=1,pad=0}.
    let mut raw_args: *mut ID3D12Resource = ptr::null_mut();
    // SAFETY: `dev` is live; wrap_create_buffer is the unhooked-style helper.
    let barg = unsafe {
        wrap_create_buffer(
            dev.as_ptr(),
            D3D12_HEAP_TYPE_UPLOAD,
            64,
            mh_d3d12_raw::types::D3D12_RESOURCE_FLAG_NONE,
            mh_d3d12_raw::types::D3D12_RESOURCE_STATE_GENERIC_READ,
            &mut raw_args,
        )
    };
    assert!(barg >= 0 && !raw_args.is_null(), "CreateUpload args hr=0x{:08x}", barg as u32);
    // SAFETY: CreateCommittedResource succeeded.
    let args_res = unsafe { ComPtr::from_raw(raw_args) }.unwrap();
    let mut mapped: *mut c_void = ptr::null_mut();
    let none_range = D3D12Range { begin: 0, end: 0 };
    // SAFETY: `args_res` is a live 64-byte upload buffer.
    let mhr = unsafe {
        ((*(*args_res.as_ptr()).vtbl).map)(args_res.as_ptr(), 0, &none_range, &mut mapped)
    };
    assert!(mhr >= 0 && !mapped.is_null(), "Map args hr=0x{:08x}", mhr as u32);
    // SAFETY: `mapped` is writable for at least 16 bytes.
    unsafe {
        let p = mapped as *mut u32;
        *p.add(0) = 2;
        *p.add(1) = 1;
        *p.add(2) = 1;
        *p.add(3) = 0;
        ((*(*args_res.as_ptr()).vtbl).unmap)(args_res.as_ptr(), 0, ptr::null());
    }

    mh_emu::track::on_cmd_reset(cl_addr, 0);
    mh_emu::track::on_cmd_set_pso(cl_addr, out_pso as usize);
    mh_emu::track::on_cmd_set_root_signature(cl_addr, true, game_rs_ptr as usize);
    mh_emu::track::on_cmd_root_const_n(cl_addr, true, 0, &[4], 0);

    // SAFETY: CL live, fake mesh signature registered, args buffer live.
    let outcome = unsafe {
        mh_emu::try_handle_execute_indirect_mesh(
            objs.cl.as_ptr() as *mut ID3D12GraphicsCommandList,
            sig_ptr,
            1,
            args_res.as_ptr(),
            0,
            ptr::null_mut(),
            0,
            cl_ops,
        )
    };
    assert_eq!(
        outcome,
        mh_emu::ExecuteIndirectOutcome::Emulated,
        "ExecuteIndirect(DISPATCH_MESH) must be emulated"
    );
    submit_and_wait(&dev, &objs, 3);

    {
        let messages = debug.capture_debug_messages(Some("execute_indirect"), false);
        let (errors, warnings, _) = debug.counters();
        assert_eq!(
            errors, 0,
            "ExecuteIndirect (c) InfoQueue errors={errors} warnings={warnings} msgs={messages:#?}"
        );
        assert_eq!(
            warnings, 0,
            "ExecuteIndirect (c) InfoQueue warnings={warnings} errors={errors} msgs={messages:#?}"
        );
    }
    {
        let cap = fs::read_to_string(log_dir.join("capture.jsonl")).unwrap_or_default();
        assert!(
            cap.contains("indirect=1"),
            "ExecuteIndirect emulated log missing; capture={cap}"
        );
    }

    eprintln!(
        "gpu_block2_block3_topo_and_normal_gfx_debug_layer ok: infoqueue_errors=0 warnings=0"
    );

    drop(objs);
    drop(normal_pso);
    drop(normal_rs);
    drop(game_rs);
    let _ = out_pso;
    let _ = fs::remove_dir_all(&root);
}
