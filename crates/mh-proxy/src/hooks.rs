//! COM vtable hooks for `ID3D12Device*`, `ID3D12GraphicsCommandList*`,
//! `ID3D12CommandQueue`, `ID3D12PipelineLibrary*`, `ID3D12DeviceFactory`, and
//! `ID3D12SDKConfiguration1`.
//!
//! Fase 3A runs in passthrough mode (plus `CheckFeatureSupport` Mesh Shader
//! Tier 1 / SM 6.5 / FL 12_2 capability reporting and `12_2 -> 12_1` fallback)
//! so `mh-emu` can be wired cleanly in Fase 3B without changing the hook table.

use core::ffi::c_void;
use core::mem::size_of;
use core::ptr;
use core::sync::atomic::{AtomicBool, Ordering};

use mh_d3d12_raw::guids::{
    IID_ID3D12_COMMAND_QUEUE, IID_ID3D12_DEVICE, IID_ID3D12_DEVICE1, IID_ID3D12_DEVICE2,
    IID_ID3D12_DEVICE4, IID_ID3D12_DEVICE8, IID_ID3D12_DEVICE9, IID_ID3D12_DEVICE_FACTORY,
    IID_ID3D12_GRAPHICS_COMMAND_LIST, IID_ID3D12_GRAPHICS_COMMAND_LIST6,
    IID_ID3D12_PIPELINE_LIBRARY, IID_ID3D12_PIPELINE_LIBRARY1, IID_ID3D12_RESOURCE,
    IID_ID3D12_ROOT_SIGNATURE, IID_ID3D12_SDK_CONFIGURATION1,
};
use mh_d3d12_raw::types::{
    D3D12CommandListFlags, D3D12CommandListType, D3D12CommandQueueDesc, D3D12CommandSignatureDesc,
    D3D12ComputePipelineStateDesc, D3D12CpuDescriptorHandle, D3D12DescriptorHeapDesc,
    D3D12Feature, D3D12FeatureDataD3D12Options4, D3D12FeatureDataD3D12Options7,
    D3D12FeatureDataFeatureLevels, D3D12FeatureDataShaderModel, D3D12GpuDescriptorHandle,
    D3D12GpuVirtualAddress, D3D12HeapDesc, D3D12HeapFlags, D3D12HeapProperties, D3D12HeapType,
    D3D12IndexBufferView, D3D12MeshShaderTier, D3D12PipelineStateStreamDesc,
    D3D12PrimitiveTopology, D3D12Rect, D3D12ResourceBarrier, D3D12ResourceDesc,
    D3D12ResourceDesc1, D3D12ResourceFlags, D3D12ResourceStates, D3D12VertexBufferView,
    D3DFeatureLevel, D3D12_FEATURE_D3D12_OPTIONS4, D3D12_FEATURE_D3D12_OPTIONS7,
    D3D12_FEATURE_FEATURE_LEVELS, D3D12_FEATURE_MESH_SHADER_TIER_SENTINEL,
    D3D12_FEATURE_SHADER_MODEL, D3D12_HEAP_FLAG_NONE, D3D12_HEAP_TYPE_DEFAULT,
    D3D12_HEAP_TYPE_UPLOAD, D3D12_INDIRECT_ARGUMENT_TYPE_DISPATCH_MESH,
    D3D12_MESH_SHADER_TIER_1, D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_MS,
    D3D12_RESOURCE_DIMENSION_BUFFER, D3D12_TEXTURE_LAYOUT_ROW_MAJOR, D3D_FEATURE_LEVEL_12_1,
    D3D_FEATURE_LEVEL_12_2, D3D_SHADER_MODEL_6_5, E_FAIL,
};
use mh_d3d12_raw::vtables::{
    slots, ID3D12CommandList, ID3D12CommandQueue, ID3D12Device, ID3D12Device1, ID3D12Device2,
    ID3D12Device4, ID3D12Device8, ID3D12Device9, ID3D12DeviceFactory, ID3D12GraphicsCommandList,
    ID3D12GraphicsCommandList4, ID3D12GraphicsCommandList6, ID3D12Heap, ID3D12PipelineLibrary,
    ID3D12PipelineLibrary1, ID3D12Resource, ID3D12RootSignature, ID3D12SDKConfiguration1,
    IUnknown,
};
use mh_d3d12_raw::{GUID, HRESULT};
use mh_emu::{track, EmuClOps, EmuDeviceOps, RootSigRewrite, StreamView};

use crate::slottab::{pin_self, SlotTab};

/// Tracks whether `12_2 -> 12_1` fallback occurred on device creation.
static SPOOF_12_2: AtomicBool = AtomicBool::new(false);
/// Tracks whether the real adapter reported `Native16BitShaderOpsSupported`.
static NATIVE_16BIT_OPS: AtomicBool = AtomicBool::new(false);

pub fn set_spoof_12_2(enabled: bool) {
    SPOOF_12_2.store(enabled, Ordering::Release);
}

#[allow(dead_code)]
pub fn spoof_12_2() -> bool {
    SPOOF_12_2.load(Ordering::Acquire)
}

#[allow(dead_code)]
pub fn native_16bit_ops() -> bool {
    NATIVE_16BIT_OPS.load(Ordering::Acquire)
}

// ---------------------------------------------------------------------------
// SlotTab tables (mirroring refs/mesh-hybrid-cpp/src/proxy/proxy.cpp:625-640)
// ---------------------------------------------------------------------------
static T_DEV_CREATE_COMMAND_QUEUE: SlotTab = SlotTab::new();
static T_DEV_CREATE_GRAPHICS_PSO: SlotTab = SlotTab::new();
static T_DEV_CREATE_COMPUTE_PSO: SlotTab = SlotTab::new();
static T_DEV_CREATE_COMMAND_LIST: SlotTab = SlotTab::new();
static T_DEV_CHECK_FEATURE_SUPPORT: SlotTab = SlotTab::new();
static T_DEV_CREATE_DESCRIPTOR_HEAP: SlotTab = SlotTab::new();
static T_DEV_CREATE_ROOT_SIGNATURE: SlotTab = SlotTab::new();
static T_DEV_CREATE_CBV: SlotTab = SlotTab::new();
static T_DEV_CREATE_SRV: SlotTab = SlotTab::new();
static T_DEV_CREATE_UAV: SlotTab = SlotTab::new();
static T_DEV_CREATE_COMMITTED_RESOURCE: SlotTab = SlotTab::new();
static T_DEV_CREATE_PLACED_RESOURCE: SlotTab = SlotTab::new();
static T_DEV_CREATE_RESERVED_RESOURCE: SlotTab = SlotTab::new();
static T_DEV_CREATE_COMMAND_SIGNATURE: SlotTab = SlotTab::new();
static T_DEV_CREATE_PIPELINE_LIBRARY: SlotTab = SlotTab::new();
static T_DEV_CREATE_PIPELINE_STATE: SlotTab = SlotTab::new();
static T_DEV_CREATE_COMMAND_LIST1: SlotTab = SlotTab::new();
static T_DEV_CREATE_COMMITTED_RESOURCE1: SlotTab = SlotTab::new();
static T_DEV_CREATE_COMMITTED_RESOURCE2: SlotTab = SlotTab::new();
static T_DEV_CREATE_PLACED_RESOURCE1: SlotTab = SlotTab::new();
static T_DEV_CREATE_COMMAND_QUEUE1: SlotTab = SlotTab::new();

static T_Q_EXECUTE_COMMAND_LISTS: SlotTab = SlotTab::new();

static T_PL_STORE_PIPELINE: SlotTab = SlotTab::new();
static T_PL_LOAD_GRAPHICS_PIPELINE: SlotTab = SlotTab::new();
static T_PL_LOAD_COMPUTE_PIPELINE: SlotTab = SlotTab::new();
static T_PL_LOAD_PIPELINE: SlotTab = SlotTab::new();

static T_CL_CLOSE: SlotTab = SlotTab::new();
static T_CL_RESET: SlotTab = SlotTab::new();
static T_CL_CLEAR_STATE: SlotTab = SlotTab::new();
static T_CL_DRAW_INSTANCED: SlotTab = SlotTab::new();
static T_CL_DRAW_INDEXED_INSTANCED: SlotTab = SlotTab::new();
static T_CL_DISPATCH: SlotTab = SlotTab::new();
static T_CL_COPY_BUFFER_REGION: SlotTab = SlotTab::new();
static T_CL_COPY_TEXTURE_REGION: SlotTab = SlotTab::new();
static T_CL_COPY_RESOURCE: SlotTab = SlotTab::new();
static T_CL_RESOLVE_SUBRESOURCE: SlotTab = SlotTab::new();
static T_CL_IA_SET_PRIMITIVE_TOPOLOGY: SlotTab = SlotTab::new();
static T_CL_RS_SET_VIEWPORTS: SlotTab = SlotTab::new();
static T_CL_RS_SET_SCISSOR_RECTS: SlotTab = SlotTab::new();
static T_CL_OM_SET_BLEND_FACTOR: SlotTab = SlotTab::new();
static T_CL_OM_SET_STENCIL_REF: SlotTab = SlotTab::new();
static T_CL_SET_PIPELINE_STATE: SlotTab = SlotTab::new();
static T_CL_RESOURCE_BARRIER: SlotTab = SlotTab::new();
static T_CL_EXECUTE_BUNDLE: SlotTab = SlotTab::new();
static T_CL_SET_DESCRIPTOR_HEAPS: SlotTab = SlotTab::new();
static T_CL_SET_COMPUTE_RS: SlotTab = SlotTab::new();
static T_CL_SET_GRAPHICS_RS: SlotTab = SlotTab::new();
static T_CL_SET_ROOT: [SlotTab; 12] = [const { SlotTab::new() }; 12];
static T_CL_IA_SET_INDEX_BUFFER: SlotTab = SlotTab::new();
static T_CL_IA_SET_VERTEX_BUFFERS: SlotTab = SlotTab::new();
static T_CL_OM_SET_RENDER_TARGETS: SlotTab = SlotTab::new();
static T_CL_CLEAR_DSV: SlotTab = SlotTab::new();
static T_CL_CLEAR_RTV: SlotTab = SlotTab::new();
static T_CL_CLEAR_UAV_UINT: SlotTab = SlotTab::new();
static T_CL_CLEAR_UAV_FLOAT: SlotTab = SlotTab::new();
static T_CL_DISCARD_RESOURCE: SlotTab = SlotTab::new();
static T_CL_BEGIN_QUERY: SlotTab = SlotTab::new();
static T_CL_END_QUERY: SlotTab = SlotTab::new();
static T_CL_RESOLVE_QUERY_DATA: SlotTab = SlotTab::new();
static T_CL_SET_PREDICATION: SlotTab = SlotTab::new();
static T_CL_EXECUTE_INDIRECT: SlotTab = SlotTab::new();
static T_CL_BEGIN_RENDER_PASS: SlotTab = SlotTab::new();
static T_CL_END_RENDER_PASS: SlotTab = SlotTab::new();
static T_CL_DISPATCH_MESH: SlotTab = SlotTab::new();
static T_CL_RELEASE: SlotTab = SlotTab::new();

static T_RES_RELEASE: SlotTab = SlotTab::new();

static T_FAC_CREATE_DEVICE: SlotTab = SlotTab::new();
static T_SDK_CREATE_DEVICE_FACTORY: SlotTab = SlotTab::new();

// ---------------------------------------------------------------------------
// Helpers
// ---------------------------------------------------------------------------
#[inline]
unsafe fn orig_fn<T: Copy>(tab: &SlotTab, obj: *mut c_void) -> Option<T> {
    // SAFETY: Caller guarantees `obj` is a valid COM object matching `tab`.
    let raw = unsafe { tab.orig_for(obj) };
    if raw.is_null() {
        return None;
    }
    // SAFETY: `raw` was saved from the exact vtable slot matching function pointer type `T`.
    let f: T = unsafe { core::mem::transmute_copy(&raw) };
    Some(f)
}

#[inline]
unsafe fn qi_raw(obj: *mut c_void, iid: &GUID) -> *mut c_void {
    if obj.is_null() {
        return ptr::null_mut();
    }
    let unk = obj as *mut IUnknown;
    // SAFETY: Caller guarantees `obj` is a live COM interface pointer.
    let vtbl = unsafe { (*unk).vtbl };
    if vtbl.is_null() {
        return ptr::null_mut();
    }
    let mut out: *mut c_void = ptr::null_mut();
    // SAFETY: `vtbl` is a valid `IUnknownVtbl`; `out` is writable.
    let hr = unsafe { ((*vtbl).query_interface)(unk, iid, &mut out) };
    if hr >= 0 && !out.is_null() {
        out
    } else {
        ptr::null_mut()
    }
}

#[inline]
unsafe fn release_raw(obj: *mut c_void) {
    if obj.is_null() {
        return;
    }
    let unk = obj as *mut IUnknown;
    // SAFETY: Caller owns one COM reference on `obj`.
    let vtbl = unsafe { (*unk).vtbl };
    if !vtbl.is_null() {
        // SAFETY: `vtbl` is a valid `IUnknownVtbl` and `unk` is live.
        unsafe { ((*vtbl).release)(unk) };
    }
}

/// Policy for `ID3D12Device::CreateCommandList` / `ID3D12Device4::CreateCommandList1`:
/// every non-null returned command list is offered to [`hook_command_list`], regardless
/// of its `D3D12_COMMAND_LIST_TYPE` (DIRECT, COMPUTE, BUNDLE, COPY, VIDEO_* or future
/// values). This guarantees bundles and all graphics-capable lists receive every
/// `ID3D12GraphicsCommandList*` hook. `hook_command_list` probes
/// `ID3D12GraphicsCommandList6` / `ID3D12GraphicsCommandList` via `QueryInterface`, so
/// non-graphics lists (COPY/VIDEO_*) only get the harmless `IUnknown::Release` hook.
#[inline]
fn should_hook_command_list(_typ: D3D12CommandListType) -> bool {
    true
}

// ---------------------------------------------------------------------------
// Unhooked COM callbacks passed to `mh-emu`
// ---------------------------------------------------------------------------
unsafe extern "system" fn orig_emu_create_compute_pso(
    dev: *mut ID3D12Device,
    desc: *const D3D12ComputePipelineStateDesc,
    riid: *const GUID,
    out: *mut *mut c_void,
) -> HRESULT {
    // SAFETY: Caller passes a valid hooked `ID3D12Device*`.
    let Some(o) = (unsafe { orig_fn::<FnDevCreatePsoLegacy>(&T_DEV_CREATE_COMPUTE_PSO, dev as *mut _) }) else {
        return E_FAIL;
    };
    // SAFETY: Forwards to the unhooked original method.
    unsafe { o(dev, desc as *const c_void, riid, out) }
}

unsafe extern "system" fn orig_emu_create_gfx_pso(
    dev2: *mut ID3D12Device2,
    desc: *const D3D12PipelineStateStreamDesc,
    riid: *const GUID,
    out: *mut *mut c_void,
) -> HRESULT {
    // SAFETY: Caller passes a valid hooked `ID3D12Device2*`.
    let Some(o) = (unsafe { orig_fn::<FnDevCreatePipelineState>(&T_DEV_CREATE_PIPELINE_STATE, dev2 as *mut _) }) else {
        return E_FAIL;
    };
    // SAFETY: Forwards to the unhooked original method.
    unsafe { o(dev2, desc, riid, out) }
}

unsafe extern "system" fn orig_emu_create_buffer(
    dev: *mut ID3D12Device,
    heap_type: D3D12HeapType,
    size: u64,
    flags: D3D12ResourceFlags,
    initial_state: D3D12ResourceStates,
    out: *mut *mut ID3D12Resource,
) -> HRESULT {
    // SAFETY: Caller passes a valid hooked `ID3D12Device*`.
    let Some(o) =
        (unsafe { orig_fn::<FnDevCreateCommittedResource>(&T_DEV_CREATE_COMMITTED_RESOURCE, dev as *mut _) })
    else {
        return E_FAIL;
    };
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
        sample_desc: mh_d3d12_raw::types::DxgiSampleDesc {
            count: 1,
            quality: 0,
        },
        layout: D3D12_TEXTURE_LAYOUT_ROW_MAJOR,
        flags,
        ..Default::default()
    };
    // SAFETY: `hp` and `rd` are initialized stack structs; forwards to unhooked original.
    unsafe {
        o(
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

unsafe extern "system" fn orig_emu_create_root_signature(
    dev: *mut ID3D12Device,
    node_mask: u32,
    blob: *const c_void,
    len: usize,
    riid: *const GUID,
    out: *mut *mut c_void,
) -> HRESULT {
    // SAFETY: Caller passes a valid hooked `ID3D12Device*`.
    let Some(o) = (unsafe { orig_fn::<FnDevCreateRootSignature>(&T_DEV_CREATE_ROOT_SIGNATURE, dev as *mut _) }) else {
        return E_FAIL;
    };
    // SAFETY: Forwards to the unhooked original method.
    unsafe { o(dev, node_mask, blob, len, riid, out) }
}

unsafe extern "system" fn orig_emu_create_command_signature(
    dev: *mut ID3D12Device,
    desc: *const D3D12CommandSignatureDesc,
    root_sig: *mut ID3D12RootSignature,
    riid: *const GUID,
    out: *mut *mut c_void,
) -> HRESULT {
    // SAFETY: Caller passes a valid hooked `ID3D12Device*`.
    let Some(o) = (unsafe { orig_fn::<FnDevCreateCommandSignature>(&T_DEV_CREATE_COMMAND_SIGNATURE, dev as *mut _) }) else {
        return E_FAIL;
    };
    // SAFETY: Forwards to the unhooked original method.
    unsafe { o(dev, desc, root_sig as *mut c_void, riid, out) }
}

#[inline]
fn make_emu_device_ops() -> EmuDeviceOps {
    EmuDeviceOps {
        create_compute_pso: Some(orig_emu_create_compute_pso),
        create_gfx_pso: Some(orig_emu_create_gfx_pso),
        create_buffer: Some(orig_emu_create_buffer),
        create_root_signature: Some(orig_emu_create_root_signature),
        create_command_signature: Some(orig_emu_create_command_signature),
    }
}

/// Returns a cached `EmuClOps` table keyed by command-list vtable pointer.
///
/// D3D12 command lists almost always share 1-2 vtable pointers per process, so
/// caching avoids 20 `SlotTab` lookups on every `DispatchMesh` / `ExecuteIndirect`.
///
/// # Safety
/// `cl` must be a live hooked `ID3D12GraphicsCommandList*`.
unsafe fn make_emu_cl_ops(cl: *mut c_void) -> EmuClOps {
    use core::sync::atomic::AtomicUsize;
    use std::sync::RwLock;

    struct SyncOps(core::cell::UnsafeCell<EmuClOps>);
    // SAFETY: `FAST_OPS` is written once under `CACHE` write lock before `FAST_VTBL` Release store.
    unsafe impl Sync for SyncOps {}

    const CACHE_CAP: usize = 4;
    static FAST_VTBL: AtomicUsize = AtomicUsize::new(0);
    static FAST_OPS: SyncOps = SyncOps(core::cell::UnsafeCell::new(EmuClOps {
        resource_barrier: None,
        set_pipeline_state: None,
        set_compute_rs: None,
        set_graphics_rs: None,
        set_compute_table: None,
        set_graphics_table: None,
        set_compute_consts: None,
        set_graphics_consts: None,
        set_compute_cbv: None,
        set_graphics_cbv: None,
        set_compute_srv: None,
        set_graphics_srv: None,
        set_compute_uav: None,
        set_graphics_uav: None,
        ia_set_index_buffer: None,
        ia_set_primitive_topology: None,
        dispatch: None,
        draw_indexed_instanced: None,
        draw_instanced: None,
        execute_indirect: None,
        copy_buffer_region: None,
        end_query: None,
        resolve_query_data: None,
        create_buffer: None,
        create_command_signature: None,
        create_compute_pso: None,
        create_gfx_pso: None,
        create_root_signature: None,
    }));
    static CACHE: RwLock<Vec<(usize, EmuClOps)>> = RwLock::new(Vec::new());

    // SAFETY: `cl` is a live COM object whose first pointer field is its vtable.
    let vtbl = unsafe { *(cl as *const usize) };
    if vtbl != 0 && FAST_VTBL.load(Ordering::Acquire) == vtbl {
        // SAFETY: `FAST_OPS` is written once before `FAST_VTBL` is published with Release.
        return unsafe { *FAST_OPS.0.get() };
    }
    if let Ok(g) = CACHE.read() {
        if let Some((_, ops)) = g.iter().find(|(v, _)| *v == vtbl) {
            return *ops;
        }
    }
    // SAFETY: `cl` is a live command list whose vtable slots were recorded in `SlotTab`.
    let ops = unsafe {
        EmuClOps {
            resource_barrier: orig_fn(&T_CL_RESOURCE_BARRIER, cl),
            set_pipeline_state: orig_fn(&T_CL_SET_PIPELINE_STATE, cl),
            set_compute_rs: orig_fn(&T_CL_SET_COMPUTE_RS, cl),
            set_graphics_rs: orig_fn(&T_CL_SET_GRAPHICS_RS, cl),
            set_compute_table: orig_fn(&T_CL_SET_ROOT[0], cl),
            set_graphics_table: orig_fn(&T_CL_SET_ROOT[1], cl),
            set_compute_consts: orig_fn(&T_CL_SET_ROOT[4], cl),
            set_graphics_consts: orig_fn(&T_CL_SET_ROOT[5], cl),
            set_compute_cbv: orig_fn(&T_CL_SET_ROOT[6], cl),
            set_graphics_cbv: orig_fn(&T_CL_SET_ROOT[7], cl),
            set_compute_srv: orig_fn(&T_CL_SET_ROOT[8], cl),
            set_graphics_srv: orig_fn(&T_CL_SET_ROOT[9], cl),
            set_compute_uav: orig_fn(&T_CL_SET_ROOT[10], cl),
            set_graphics_uav: orig_fn(&T_CL_SET_ROOT[11], cl),
            ia_set_index_buffer: orig_fn(&T_CL_IA_SET_INDEX_BUFFER, cl),
            ia_set_primitive_topology: orig_fn(&T_CL_IA_SET_PRIMITIVE_TOPOLOGY, cl),
            dispatch: orig_fn(&T_CL_DISPATCH, cl),
            draw_indexed_instanced: orig_fn(&T_CL_DRAW_INDEXED_INSTANCED, cl),
            draw_instanced: orig_fn(&T_CL_DRAW_INSTANCED, cl),
            execute_indirect: orig_fn(&T_CL_EXECUTE_INDIRECT, cl),
            copy_buffer_region: orig_fn(&T_CL_COPY_BUFFER_REGION, cl),
            end_query: orig_fn(&T_CL_END_QUERY, cl).or_else(|| {
                let gcl = cl as *mut ID3D12GraphicsCommandList;
                Some((*(*gcl).vtbl).end_query)
            }),
            resolve_query_data: orig_fn(&T_CL_RESOLVE_QUERY_DATA, cl).or_else(|| {
                let gcl = cl as *mut ID3D12GraphicsCommandList;
                Some((*(*gcl).vtbl).resolve_query_data)
            }),
            create_buffer: Some(orig_emu_create_buffer),
            create_command_signature: Some(orig_emu_create_command_signature),
            create_compute_pso: Some(orig_emu_create_compute_pso),
            create_gfx_pso: Some(orig_emu_create_gfx_pso),
            create_root_signature: Some(orig_emu_create_root_signature),
        }
    };
    if vtbl != 0 && ops.execute_indirect.is_some() && ops.resource_barrier.is_some() {
        if let Ok(mut g) = CACHE.write() {
            if let Some((_, existing)) = g.iter_mut().find(|(v, _)| *v == vtbl) {
                *existing = ops;
            } else if g.len() < CACHE_CAP {
                g.push((vtbl, ops));
            }
            if FAST_VTBL.load(Ordering::Acquire) == 0 {
                // SAFETY: Protected by `CACHE` write lock; published via Release store below.
                unsafe { *FAST_OPS.0.get() = ops };
                FAST_VTBL.store(vtbl, Ordering::Release);
            }
        }
    }
    ops
}

fn desc_has_dispatch_mesh(desc: *const D3D12CommandSignatureDesc) -> bool {
    if desc.is_null() {
        return false;
    }
    // SAFETY: Caller passes a valid `D3D12CommandSignatureDesc*`.
    let d = unsafe { &*desc };
    if d.p_argument_descs.is_null() || d.num_argument_descs == 0 {
        return false;
    }
    let count = d.num_argument_descs as usize;
    // SAFETY: D3D12 guarantees `num_argument_descs` readable entries.
    let args = unsafe { core::slice::from_raw_parts(d.p_argument_descs, count) };
    args.iter()
        .any(|a| a.typ == D3D12_INDIRECT_ARGUMENT_TYPE_DISPATCH_MESH)
}

// ---------------------------------------------------------------------------
// Public hook installers
// ---------------------------------------------------------------------------

/// Hooks COM vtable slots on a newly created `ID3D12Device*` hierarchy.
///
/// # Safety
/// `obj` must be null or a live COM interface pointer.
pub unsafe fn hook_device(obj: *mut c_void) {
    if obj.is_null() {
        return;
    }
    let _ = std::panic::catch_unwind(|| {
        // SAFETY: Caller guarantees `obj` is a live COM pointer.
        let dev = unsafe { qi_raw(obj, &IID_ID3D12_DEVICE) };
        if dev.is_null() {
            return;
        }
        pin_self();

        // SAFETY: `dev` is a live `ID3D12Device` with verified vtable slot indices.
        unsafe {
            T_DEV_CREATE_COMMAND_QUEUE.hook_slot(
                dev,
                slots::DEV_CREATE_COMMAND_QUEUE,
                hk_dev_create_command_queue as *const () as *mut c_void,
            );
            T_DEV_CREATE_GRAPHICS_PSO.hook_slot(
                dev,
                slots::DEV_CREATE_GRAPHICS_PIPELINE_STATE,
                hk_dev_create_graphics_pso as *const () as *mut c_void,
            );
            T_DEV_CREATE_COMPUTE_PSO.hook_slot(
                dev,
                slots::DEV_CREATE_COMPUTE_PIPELINE_STATE,
                hk_dev_create_compute_pso as *const () as *mut c_void,
            );
            T_DEV_CREATE_COMMAND_LIST.hook_slot(
                dev,
                slots::DEV_CREATE_COMMAND_LIST,
                hk_dev_create_command_list as *const () as *mut c_void,
            );
            T_DEV_CHECK_FEATURE_SUPPORT.hook_slot(
                dev,
                slots::DEV_CHECK_FEATURE_SUPPORT,
                hk_dev_check_feature_support as *const () as *mut c_void,
            );
            T_DEV_CREATE_DESCRIPTOR_HEAP.hook_slot(
                dev,
                slots::DEV_CREATE_DESCRIPTOR_HEAP,
                hk_dev_create_descriptor_heap as *const () as *mut c_void,
            );
            T_DEV_CREATE_ROOT_SIGNATURE.hook_slot(
                dev,
                slots::DEV_CREATE_ROOT_SIGNATURE,
                hk_dev_create_root_signature as *const () as *mut c_void,
            );
            T_DEV_CREATE_CBV.hook_slot(
                dev,
                slots::DEV_CREATE_CONSTANT_BUFFER_VIEW,
                hk_dev_create_constant_buffer_view as *const () as *mut c_void,
            );
            T_DEV_CREATE_SRV.hook_slot(
                dev,
                slots::DEV_CREATE_SHADER_RESOURCE_VIEW,
                hk_dev_create_srv as *const () as *mut c_void,
            );
            T_DEV_CREATE_UAV.hook_slot(
                dev,
                slots::DEV_CREATE_UNORDERED_ACCESS_VIEW,
                hk_dev_create_uav as *const () as *mut c_void,
            );
            T_DEV_CREATE_COMMITTED_RESOURCE.hook_slot(
                dev,
                slots::DEV_CREATE_COMMITTED_RESOURCE,
                hk_dev_create_committed_resource as *const () as *mut c_void,
            );
            T_DEV_CREATE_PLACED_RESOURCE.hook_slot(
                dev,
                slots::DEV_CREATE_PLACED_RESOURCE,
                hk_dev_create_placed_resource as *const () as *mut c_void,
            );
            T_DEV_CREATE_RESERVED_RESOURCE.hook_slot(
                dev,
                slots::DEV_CREATE_RESERVED_RESOURCE,
                hk_dev_create_reserved_resource as *const () as *mut c_void,
            );
            T_DEV_CREATE_COMMAND_SIGNATURE.hook_slot(
                dev,
                slots::DEV_CREATE_COMMAND_SIGNATURE,
                hk_dev_create_command_signature as *const () as *mut c_void,
            );
        }

        // SAFETY: Query optional higher device interfaces and patch their slots.
        unsafe {
            let dev1 = qi_raw(dev, &IID_ID3D12_DEVICE1);
            if !dev1.is_null() {
                T_DEV_CREATE_PIPELINE_LIBRARY.hook_slot(
                    dev1,
                    slots::DEV_CREATE_PIPELINE_LIBRARY,
                    hk_dev_create_pipeline_library as *const () as *mut c_void,
                );
                release_raw(dev1);
            }
            let dev2 = qi_raw(dev, &IID_ID3D12_DEVICE2);
            if !dev2.is_null() {
                T_DEV_CREATE_PIPELINE_STATE.hook_slot(
                    dev2,
                    slots::DEV_CREATE_PIPELINE_STATE,
                    hk_dev_create_pipeline_state as *const () as *mut c_void,
                );
                release_raw(dev2);
            }
            let dev4 = qi_raw(dev, &IID_ID3D12_DEVICE4);
            if !dev4.is_null() {
                T_DEV_CREATE_COMMAND_LIST1.hook_slot(
                    dev4,
                    slots::DEV_CREATE_COMMAND_LIST1,
                    hk_dev_create_command_list1 as *const () as *mut c_void,
                );
                T_DEV_CREATE_COMMITTED_RESOURCE1.hook_slot(
                    dev4,
                    slots::DEV_CREATE_COMMITTED_RESOURCE1,
                    hk_dev_create_committed_resource1 as *const () as *mut c_void,
                );
                release_raw(dev4);
            }
            let dev8 = qi_raw(dev, &IID_ID3D12_DEVICE8);
            if !dev8.is_null() {
                T_DEV_CREATE_COMMITTED_RESOURCE2.hook_slot(
                    dev8,
                    slots::DEV_CREATE_COMMITTED_RESOURCE2,
                    hk_dev_create_committed_resource2 as *const () as *mut c_void,
                );
                T_DEV_CREATE_PLACED_RESOURCE1.hook_slot(
                    dev8,
                    slots::DEV_CREATE_PLACED_RESOURCE1,
                    hk_dev_create_placed_resource1 as *const () as *mut c_void,
                );
                release_raw(dev8);
            }
            let dev9 = qi_raw(dev, &IID_ID3D12_DEVICE9);
            if !dev9.is_null() {
                T_DEV_CREATE_COMMAND_QUEUE1.hook_slot(
                    dev9,
                    slots::DEV_CREATE_COMMAND_QUEUE1,
                    hk_dev_create_command_queue1 as *const () as *mut c_void,
                );
                release_raw(dev9);
            }

            // Probe native 16-bit shader ops capability via the unhooked original.
            if let Some(cf) =
                orig_fn::<FnDevCheckFeatureSupport>(&T_DEV_CHECK_FEATURE_SUPPORT, dev)
            {
                let mut o4 = D3D12FeatureDataD3D12Options4::default();
                let hr = cf(
                    dev as *mut ID3D12Device,
                    D3D12_FEATURE_D3D12_OPTIONS4,
                    &mut o4 as *mut _ as *mut c_void,
                    size_of::<D3D12FeatureDataD3D12Options4>() as u32,
                );
                if hr >= 0 {
                    let n16 = o4.native_16bit_shader_ops_supported != 0;
                    NATIVE_16BIT_OPS.store(n16, Ordering::Release);
                    mh_emu::set_device_native16(dev as *mut ID3D12Device, n16);
                }
            }

            mh_emu::on_device_created(dev as *mut ID3D12Device);

            release_raw(dev);
        }
    });
}

/// Hooks `ID3D12CommandQueue::ExecuteCommandLists`.
///
/// # Safety
/// `obj` must be null or a live COM interface pointer.
pub unsafe fn hook_command_queue(obj: *mut c_void) {
    if obj.is_null() {
        return;
    }
    let _ = std::panic::catch_unwind(|| {
        // SAFETY: Caller guarantees `obj` is a live COM pointer.
        let q = unsafe { qi_raw(obj, &IID_ID3D12_COMMAND_QUEUE) };
        if q.is_null() {
            return;
        }
        pin_self();
        // SAFETY: `q` is a live `ID3D12CommandQueue`.
        unsafe {
            T_Q_EXECUTE_COMMAND_LISTS.hook_slot(
                q,
                slots::QUEUE_EXECUTE_COMMAND_LISTS,
                hk_q_execute_command_lists as *const () as *mut c_void,
            );
            release_raw(q);
        }
    });
}

/// Hooks `ID3D12PipelineLibrary` and `ID3D12PipelineLibrary1`.
///
/// # Safety
/// `obj` must be null or a live COM interface pointer.
pub unsafe fn hook_pipeline_library(obj: *mut c_void) {
    if obj.is_null() {
        return;
    }
    let _ = std::panic::catch_unwind(|| {
        pin_self();
        // SAFETY: Caller guarantees `obj` is a live COM pointer.
        unsafe {
            let pl = qi_raw(obj, &IID_ID3D12_PIPELINE_LIBRARY);
            if !pl.is_null() {
                T_PL_STORE_PIPELINE.hook_slot(
                    pl,
                    slots::PL_STORE_PIPELINE,
                    hk_pl_store_pipeline as *const () as *mut c_void,
                );
                T_PL_LOAD_GRAPHICS_PIPELINE.hook_slot(
                    pl,
                    slots::PL_LOAD_GRAPHICS_PIPELINE,
                    hk_pl_load_graphics_pipeline as *const () as *mut c_void,
                );
                T_PL_LOAD_COMPUTE_PIPELINE.hook_slot(
                    pl,
                    slots::PL_LOAD_COMPUTE_PIPELINE,
                    hk_pl_load_compute_pipeline as *const () as *mut c_void,
                );
                release_raw(pl);
            }
            let pl1 = qi_raw(obj, &IID_ID3D12_PIPELINE_LIBRARY1);
            if !pl1.is_null() {
                T_PL_LOAD_PIPELINE.hook_slot(
                    pl1,
                    slots::PL_LOAD_PIPELINE,
                    hk_pl_load_pipeline as *const () as *mut c_void,
                );
                release_raw(pl1);
            }
        }
    });
}

unsafe fn hook_base_cl_slots(obj: *mut c_void) {
    // SAFETY: Caller guarantees `obj` is a live `ID3D12GraphicsCommandList*`.
    unsafe {
        T_CL_CLOSE.hook_slot(obj, slots::CL_CLOSE, hk_cl_close as *const () as *mut c_void);
        T_CL_RESET.hook_slot(obj, slots::CL_RESET, hk_cl_reset as *const () as *mut c_void);
        T_CL_CLEAR_STATE.hook_slot(
            obj,
            slots::CL_CLEAR_STATE,
            hk_cl_clear_state as *const () as *mut c_void,
        );
        T_CL_DRAW_INSTANCED.hook_slot(
            obj,
            slots::CL_DRAW_INSTANCED,
            hk_cl_draw_instanced as *const () as *mut c_void,
        );
        T_CL_DRAW_INDEXED_INSTANCED.hook_slot(
            obj,
            slots::CL_DRAW_INDEXED_INSTANCED,
            hk_cl_draw_indexed_instanced as *const () as *mut c_void,
        );
        T_CL_DISPATCH.hook_slot(
            obj,
            slots::CL_DISPATCH,
            hk_cl_dispatch as *const () as *mut c_void,
        );
        T_CL_COPY_BUFFER_REGION.hook_slot(
            obj,
            slots::CL_COPY_BUFFER_REGION,
            hk_cl_copy_buffer_region as *const () as *mut c_void,
        );
        T_CL_COPY_TEXTURE_REGION.hook_slot(
            obj,
            slots::CL_COPY_TEXTURE_REGION,
            hk_cl_copy_texture_region as *const () as *mut c_void,
        );
        T_CL_COPY_RESOURCE.hook_slot(
            obj,
            slots::CL_COPY_RESOURCE,
            hk_cl_copy_resource as *const () as *mut c_void,
        );
        T_CL_RESOLVE_SUBRESOURCE.hook_slot(
            obj,
            slots::CL_RESOLVE_SUBRESOURCE,
            hk_cl_resolve_subresource as *const () as *mut c_void,
        );
        T_CL_IA_SET_PRIMITIVE_TOPOLOGY.hook_slot(
            obj,
            slots::CL_IA_SET_PRIMITIVE_TOPOLOGY,
            hk_cl_ia_set_primitive_topology as *const () as *mut c_void,
        );
        T_CL_RS_SET_VIEWPORTS.hook_slot(
            obj,
            slots::CL_RS_SET_VIEWPORTS,
            hk_cl_rs_set_viewports as *const () as *mut c_void,
        );
        T_CL_RS_SET_SCISSOR_RECTS.hook_slot(
            obj,
            slots::CL_RS_SET_SCISSOR_RECTS,
            hk_cl_rs_set_scissor_rects as *const () as *mut c_void,
        );
        T_CL_OM_SET_BLEND_FACTOR.hook_slot(
            obj,
            slots::CL_OM_SET_BLEND_FACTOR,
            hk_cl_om_set_blend_factor as *const () as *mut c_void,
        );
        T_CL_OM_SET_STENCIL_REF.hook_slot(
            obj,
            slots::CL_OM_SET_STENCIL_REF,
            hk_cl_om_set_stencil_ref as *const () as *mut c_void,
        );
        T_CL_SET_PIPELINE_STATE.hook_slot(
            obj,
            slots::CL_SET_PIPELINE_STATE,
            hk_cl_set_pipeline_state as *const () as *mut c_void,
        );
        T_CL_RESOURCE_BARRIER.hook_slot(
            obj,
            slots::CL_RESOURCE_BARRIER,
            hk_cl_resource_barrier as *const () as *mut c_void,
        );
        T_CL_EXECUTE_BUNDLE.hook_slot(
            obj,
            slots::CL_EXECUTE_BUNDLE,
            hk_cl_execute_bundle as *const () as *mut c_void,
        );
        T_CL_SET_DESCRIPTOR_HEAPS.hook_slot(
            obj,
            slots::CL_SET_DESCRIPTOR_HEAPS,
            hk_cl_set_descriptor_heaps as *const () as *mut c_void,
        );
        T_CL_SET_COMPUTE_RS.hook_slot(
            obj,
            slots::CL_SET_COMPUTE_ROOT_SIGNATURE,
            hk_cl_set_compute_rs as *const () as *mut c_void,
        );
        T_CL_SET_GRAPHICS_RS.hook_slot(
            obj,
            slots::CL_SET_GRAPHICS_ROOT_SIGNATURE,
            hk_cl_set_graphics_rs as *const () as *mut c_void,
        );

        let setters: [*mut c_void; 12] = [
            hk_c_set_table as *const () as *mut c_void,
            hk_g_set_table as *const () as *mut c_void,
            hk_c_set_c1 as *const () as *mut c_void,
            hk_g_set_c1 as *const () as *mut c_void,
            hk_c_set_cn as *const () as *mut c_void,
            hk_g_set_cn as *const () as *mut c_void,
            hk_c_set_cbv as *const () as *mut c_void,
            hk_g_set_cbv as *const () as *mut c_void,
            hk_c_set_srv as *const () as *mut c_void,
            hk_g_set_srv as *const () as *mut c_void,
            hk_c_set_uav as *const () as *mut c_void,
            hk_g_set_uav as *const () as *mut c_void,
        ];
        for (i, &setter) in setters.iter().enumerate() {
            T_CL_SET_ROOT[i].hook_slot(obj, 31 + i, setter);
        }

        T_CL_IA_SET_INDEX_BUFFER.hook_slot(
            obj,
            slots::CL_IA_SET_INDEX_BUFFER,
            hk_cl_ia_set_index_buffer as *const () as *mut c_void,
        );
        T_CL_IA_SET_VERTEX_BUFFERS.hook_slot(
            obj,
            slots::CL_IA_SET_VERTEX_BUFFERS,
            hk_cl_ia_set_vertex_buffers as *const () as *mut c_void,
        );
        T_CL_OM_SET_RENDER_TARGETS.hook_slot(
            obj,
            slots::CL_OM_SET_RENDER_TARGETS,
            hk_cl_om_set_render_targets as *const () as *mut c_void,
        );
        T_CL_CLEAR_DSV.hook_slot(
            obj,
            slots::CL_CLEAR_DEPTH_STENCIL_VIEW,
            hk_cl_clear_dsv as *const () as *mut c_void,
        );
        T_CL_CLEAR_RTV.hook_slot(
            obj,
            slots::CL_CLEAR_RENDER_TARGET_VIEW,
            hk_cl_clear_rtv as *const () as *mut c_void,
        );
        T_CL_CLEAR_UAV_UINT.hook_slot(
            obj,
            slots::CL_CLEAR_UAV_UINT,
            hk_cl_clear_uav_uint as *const () as *mut c_void,
        );
        T_CL_CLEAR_UAV_FLOAT.hook_slot(
            obj,
            slots::CL_CLEAR_UAV_FLOAT,
            hk_cl_clear_uav_float as *const () as *mut c_void,
        );
        T_CL_DISCARD_RESOURCE.hook_slot(
            obj,
            slots::CL_DISCARD_RESOURCE,
            hk_cl_discard_resource as *const () as *mut c_void,
        );
        T_CL_BEGIN_QUERY.hook_slot(
            obj,
            slots::CL_BEGIN_QUERY,
            hk_cl_begin_query as *const () as *mut c_void,
        );
        T_CL_END_QUERY.hook_slot(
            obj,
            slots::CL_END_QUERY,
            hk_cl_end_query as *const () as *mut c_void,
        );
        T_CL_RESOLVE_QUERY_DATA.hook_slot(
            obj,
            slots::CL_RESOLVE_QUERY_DATA,
            hk_cl_resolve_query_data as *const () as *mut c_void,
        );
        T_CL_SET_PREDICATION.hook_slot(
            obj,
            slots::CL_SET_PREDICATION,
            hk_cl_set_predication as *const () as *mut c_void,
        );
        T_CL_EXECUTE_INDIRECT.hook_slot(
            obj,
            slots::CL_EXECUTE_INDIRECT,
            hk_cl_execute_indirect as *const () as *mut c_void,
        );
    }
}

#[inline]
unsafe fn hook_cl_release_slot(obj: *mut c_void) {
    if obj.is_null() {
        return;
    }
    // SAFETY: Caller guarantees `obj` is a live COM interface pointer whose slot 2 is IUnknown::Release.
    unsafe {
        T_CL_RELEASE.hook_slot(
            obj,
            slots::UNKNOWN_RELEASE,
            hk_cl_release as *const () as *mut c_void,
        );
    }
}

/// Hooks `ID3D12GraphicsCommandList` (and `DispatchMesh` on `GraphicsCommandList6`).
///
/// # Safety
/// `obj` must be null or a live COM interface pointer.
pub unsafe fn hook_command_list(obj: *mut c_void) {
    if obj.is_null() {
        return;
    }
    let _ = std::panic::catch_unwind(|| {
        pin_self();
        // SAFETY: Caller guarantees `obj` is a live COM pointer whose IUnknown::Release slot is at index 2.
        unsafe { hook_cl_release_slot(obj) };
        // SAFETY: Caller guarantees `obj` is a live COM pointer.
        unsafe {
            let l6 = qi_raw(obj, &IID_ID3D12_GRAPHICS_COMMAND_LIST6);
            if !l6.is_null() {
                hook_cl_release_slot(l6);
                hook_base_cl_slots(l6);
                T_CL_BEGIN_RENDER_PASS.hook_slot(
                    l6,
                    slots::CL_BEGIN_RENDER_PASS,
                    hk_cl_begin_render_pass as *const () as *mut c_void,
                );
                T_CL_END_RENDER_PASS.hook_slot(
                    l6,
                    slots::CL_END_RENDER_PASS,
                    hk_cl_end_render_pass as *const () as *mut c_void,
                );
                T_CL_DISPATCH_MESH.hook_slot(
                    l6,
                    slots::CL_DISPATCH_MESH,
                    hk_cl_dispatch_mesh as *const () as *mut c_void,
                );
                release_raw(l6);
                return;
            }
            let l = qi_raw(obj, &IID_ID3D12_GRAPHICS_COMMAND_LIST);
            if !l.is_null() {
                hook_cl_release_slot(l);
                hook_base_cl_slots(l);
                release_raw(l);
            }
        }
    });
}

/// Hooks `ID3D12DeviceFactory::CreateDevice`.
///
/// # Safety
/// `obj` must be null or a live COM interface pointer.
pub unsafe fn hook_factory(obj: *mut c_void) {
    if obj.is_null() {
        return;
    }
    let _ = std::panic::catch_unwind(|| {
        // SAFETY: Caller guarantees `obj` is a live COM pointer.
        let fac = unsafe { qi_raw(obj, &IID_ID3D12_DEVICE_FACTORY) };
        if fac.is_null() {
            return;
        }
        pin_self();
        // SAFETY: `fac` is a live `ID3D12DeviceFactory`.
        unsafe {
            T_FAC_CREATE_DEVICE.hook_slot(
                fac,
                slots::FACTORY_CREATE_DEVICE,
                hk_fac_create_device as *const () as *mut c_void,
            );
            release_raw(fac);
        }
    });
}

/// Hooks `ID3D12SDKConfiguration1::CreateDeviceFactory`.
///
/// # Safety
/// `obj` must be null or a live COM interface pointer.
pub unsafe fn hook_sdk_config(obj: *mut c_void) {
    if obj.is_null() {
        return;
    }
    let _ = std::panic::catch_unwind(|| {
        // SAFETY: Caller guarantees `obj` is a live COM pointer.
        let cfg = unsafe { qi_raw(obj, &IID_ID3D12_SDK_CONFIGURATION1) };
        if cfg.is_null() {
            return;
        }
        pin_self();
        // SAFETY: `cfg` is a live `ID3D12SDKConfiguration1`.
        unsafe {
            T_SDK_CREATE_DEVICE_FACTORY.hook_slot(
                cfg,
                slots::SDK_CREATE_DEVICE_FACTORY,
                hk_sdk_create_device_factory as *const () as *mut c_void,
            );
            release_raw(cfg);
        }
    });
}

// ---------------------------------------------------------------------------
// Function pointer aliases for original vtable slots
// ---------------------------------------------------------------------------
type FnDevCreateCommandQueue = unsafe extern "system" fn(
    *mut ID3D12Device,
    *const D3D12CommandQueueDesc,
    *const GUID,
    *mut *mut c_void,
) -> HRESULT;
type FnDevCreatePsoLegacy =
    unsafe extern "system" fn(*mut ID3D12Device, *const c_void, *const GUID, *mut *mut c_void) -> HRESULT;
type FnDevCreateCommandList = unsafe extern "system" fn(
    *mut ID3D12Device,
    u32,
    D3D12CommandListType,
    *mut c_void,
    *mut c_void,
    *const GUID,
    *mut *mut c_void,
) -> HRESULT;
type FnDevCheckFeatureSupport =
    unsafe extern "system" fn(*mut ID3D12Device, D3D12Feature, *mut c_void, u32) -> HRESULT;
type FnDevCreateDescriptorHeap = unsafe extern "system" fn(
    *mut ID3D12Device,
    *const D3D12DescriptorHeapDesc,
    *const GUID,
    *mut *mut c_void,
) -> HRESULT;
type FnDevCreateRootSignature = unsafe extern "system" fn(
    *mut ID3D12Device,
    u32,
    *const c_void,
    usize,
    *const GUID,
    *mut *mut c_void,
) -> HRESULT;
type FnDevCreateCbv =
    unsafe extern "system" fn(*mut ID3D12Device, *const c_void, D3D12CpuDescriptorHandle);
type FnDevCreateSrv =
    unsafe extern "system" fn(*mut ID3D12Device, *mut c_void, *const c_void, D3D12CpuDescriptorHandle);
type FnDevCreateUav = unsafe extern "system" fn(
    *mut ID3D12Device,
    *mut c_void,
    *mut c_void,
    *const c_void,
    D3D12CpuDescriptorHandle,
);
type FnDevCreateCommittedResource = unsafe extern "system" fn(
    *mut ID3D12Device,
    *const D3D12HeapProperties,
    D3D12HeapFlags,
    *const D3D12ResourceDesc,
    D3D12ResourceStates,
    *const c_void,
    *const GUID,
    *mut *mut c_void,
) -> HRESULT;
type FnDevCreatePlacedResource = unsafe extern "system" fn(
    *mut ID3D12Device,
    *mut c_void,
    u64,
    *const D3D12ResourceDesc,
    D3D12ResourceStates,
    *const c_void,
    *const GUID,
    *mut *mut c_void,
) -> HRESULT;
type FnDevCreateReservedResource = unsafe extern "system" fn(
    *mut ID3D12Device,
    *const D3D12ResourceDesc,
    D3D12ResourceStates,
    *const c_void,
    *const GUID,
    *mut *mut c_void,
) -> HRESULT;
type FnDevCreateCommandSignature = unsafe extern "system" fn(
    *mut ID3D12Device,
    *const D3D12CommandSignatureDesc,
    *mut c_void,
    *const GUID,
    *mut *mut c_void,
) -> HRESULT;
type FnDevCreatePipelineLibrary = unsafe extern "system" fn(
    *mut ID3D12Device1,
    *const c_void,
    usize,
    *const GUID,
    *mut *mut c_void,
) -> HRESULT;
type FnDevCreatePipelineState = unsafe extern "system" fn(
    *mut ID3D12Device2,
    *const D3D12PipelineStateStreamDesc,
    *const GUID,
    *mut *mut c_void,
) -> HRESULT;
type FnDevCreateCommandList1 = unsafe extern "system" fn(
    *mut ID3D12Device4,
    u32,
    D3D12CommandListType,
    D3D12CommandListFlags,
    *const GUID,
    *mut *mut c_void,
) -> HRESULT;
type FnDevCreateCommittedResource1 = unsafe extern "system" fn(
    *mut ID3D12Device4,
    *const D3D12HeapProperties,
    D3D12HeapFlags,
    *const D3D12ResourceDesc,
    D3D12ResourceStates,
    *const c_void,
    *mut c_void,
    *const GUID,
    *mut *mut c_void,
) -> HRESULT;
type FnDevCreateCommittedResource2 = unsafe extern "system" fn(
    *mut ID3D12Device8,
    *const D3D12HeapProperties,
    D3D12HeapFlags,
    *const D3D12ResourceDesc1,
    D3D12ResourceStates,
    *const c_void,
    *mut c_void,
    *const GUID,
    *mut *mut c_void,
) -> HRESULT;
type FnDevCreatePlacedResource1 = unsafe extern "system" fn(
    *mut ID3D12Device8,
    *mut c_void,
    u64,
    *const D3D12ResourceDesc1,
    D3D12ResourceStates,
    *const c_void,
    *const GUID,
    *mut *mut c_void,
) -> HRESULT;
type FnDevCreateCommandQueue1 = unsafe extern "system" fn(
    *mut ID3D12Device9,
    *const D3D12CommandQueueDesc,
    *const GUID,
    *const GUID,
    *mut *mut c_void,
) -> HRESULT;

type FnIUnknownRelease = unsafe extern "system" fn(*mut IUnknown) -> u32;

type FnQExecuteCommandLists =
    unsafe extern "system" fn(*mut ID3D12CommandQueue, u32, *const *mut ID3D12CommandList);

type FnPlStorePipeline =
    unsafe extern "system" fn(*mut ID3D12PipelineLibrary, *const u16, *mut c_void) -> HRESULT;
type FnPlLoadLegacy = unsafe extern "system" fn(
    *mut ID3D12PipelineLibrary,
    *const u16,
    *const c_void,
    *const GUID,
    *mut *mut c_void,
) -> HRESULT;
type FnPlLoadPipeline = unsafe extern "system" fn(
    *mut ID3D12PipelineLibrary1,
    *const u16,
    *const D3D12PipelineStateStreamDesc,
    *const GUID,
    *mut *mut c_void,
) -> HRESULT;

type FnClClose = unsafe extern "system" fn(*mut ID3D12GraphicsCommandList) -> HRESULT;
type FnClReset =
    unsafe extern "system" fn(*mut ID3D12GraphicsCommandList, *mut c_void, *mut c_void) -> HRESULT;
type FnClClearState = unsafe extern "system" fn(*mut ID3D12GraphicsCommandList, *mut c_void);
type FnClDrawInstanced =
    unsafe extern "system" fn(*mut ID3D12GraphicsCommandList, u32, u32, u32, u32);
type FnClDrawIndexedInstanced =
    unsafe extern "system" fn(*mut ID3D12GraphicsCommandList, u32, u32, u32, i32, u32);
type FnClDispatch = unsafe extern "system" fn(*mut ID3D12GraphicsCommandList, u32, u32, u32);
type FnClCopyBufferRegion =
    unsafe extern "system" fn(*mut ID3D12GraphicsCommandList, *mut c_void, u64, *mut c_void, u64, u64);
type FnClCopyTextureRegion = unsafe extern "system" fn(
    *mut ID3D12GraphicsCommandList,
    *const c_void,
    u32,
    u32,
    u32,
    *const c_void,
    *const c_void,
);
type FnClCopyResource =
    unsafe extern "system" fn(*mut ID3D12GraphicsCommandList, *mut c_void, *mut c_void);
type FnClIaSetTopology =
    unsafe extern "system" fn(*mut ID3D12GraphicsCommandList, D3D12PrimitiveTopology);
type FnClSetPipelineState = unsafe extern "system" fn(*mut ID3D12GraphicsCommandList, *mut c_void);
type FnClResourceBarrier =
    unsafe extern "system" fn(*mut ID3D12GraphicsCommandList, u32, *const D3D12ResourceBarrier);
type FnClSetRootSig = unsafe extern "system" fn(*mut ID3D12GraphicsCommandList, *mut c_void);
type FnClSetRootTable =
    unsafe extern "system" fn(*mut ID3D12GraphicsCommandList, u32, D3D12GpuDescriptorHandle);
type FnClSetRootConst1 = unsafe extern "system" fn(*mut ID3D12GraphicsCommandList, u32, u32, u32);
type FnClSetRootConstN =
    unsafe extern "system" fn(*mut ID3D12GraphicsCommandList, u32, u32, *const c_void, u32);
type FnClSetRootVa =
    unsafe extern "system" fn(*mut ID3D12GraphicsCommandList, u32, D3D12GpuVirtualAddress);
type FnClIaSetIndexBuffer =
    unsafe extern "system" fn(*mut ID3D12GraphicsCommandList, *const D3D12IndexBufferView);
type FnClIaSetVertexBuffers =
    unsafe extern "system" fn(*mut ID3D12GraphicsCommandList, u32, u32, *const D3D12VertexBufferView);
type FnClClearUavUint = unsafe extern "system" fn(
    *mut ID3D12GraphicsCommandList,
    D3D12GpuDescriptorHandle,
    D3D12CpuDescriptorHandle,
    *mut c_void,
    *const [u32; 4],
    u32,
    *const D3D12Rect,
);
type FnClClearUavFloat = unsafe extern "system" fn(
    *mut ID3D12GraphicsCommandList,
    D3D12GpuDescriptorHandle,
    D3D12CpuDescriptorHandle,
    *mut c_void,
    *const [f32; 4],
    u32,
    *const D3D12Rect,
);
type FnClExecuteIndirect = unsafe extern "system" fn(
    *mut ID3D12GraphicsCommandList,
    *mut c_void,
    u32,
    *mut c_void,
    u64,
    *mut c_void,
    u64,
);

type FnFacCreateDevice = unsafe extern "system" fn(
    *mut ID3D12DeviceFactory,
    *mut IUnknown,
    D3DFeatureLevel,
    *const GUID,
    *mut *mut c_void,
) -> HRESULT;
type FnSdkCreateDeviceFactory = unsafe extern "system" fn(
    *mut ID3D12SDKConfiguration1,
    u32,
    *const u8,
    *const GUID,
    *mut *mut c_void,
) -> HRESULT;

// ---------------------------------------------------------------------------
// Device hooks
// ---------------------------------------------------------------------------
unsafe extern "system" fn hk_dev_create_command_queue(
    self_: *mut ID3D12Device,
    desc: *const D3D12CommandQueueDesc,
    riid: *const GUID,
    pp_queue: *mut *mut c_void,
) -> HRESULT {
    // SAFETY: `self_` is a live `ID3D12Device` hooked by `hook_device`.
    let Some(o) = (unsafe { orig_fn::<FnDevCreateCommandQueue>(&T_DEV_CREATE_COMMAND_QUEUE, self_ as *mut _) }) else {
        return E_FAIL;
    };
    // SAFETY: Forwards exact caller arguments to the original COM method.
    let hr = unsafe { o(self_, desc, riid, pp_queue) };
    if hr >= 0 && !pp_queue.is_null() {
        // SAFETY: Succeeded and `pp_queue` is non-null.
        let q = unsafe { *pp_queue };
        if !q.is_null() {
            // SAFETY: `q` is the newly returned COM queue pointer.
            unsafe { hook_command_queue(q) };
        }
    }
    hr
}

unsafe extern "system" fn hk_dev_create_command_queue1(
    self_: *mut ID3D12Device9,
    desc: *const D3D12CommandQueueDesc,
    creator_id: *const GUID,
    riid: *const GUID,
    pp_queue: *mut *mut c_void,
) -> HRESULT {
    // SAFETY: `self_` is a live `ID3D12Device9`.
    let Some(o) = (unsafe { orig_fn::<FnDevCreateCommandQueue1>(&T_DEV_CREATE_COMMAND_QUEUE1, self_ as *mut _) }) else {
        return E_FAIL;
    };
    // SAFETY: Forwards exact caller arguments to the original COM method.
    let hr = unsafe { o(self_, desc, creator_id, riid, pp_queue) };
    if hr >= 0 && !pp_queue.is_null() {
        // SAFETY: Succeeded and `pp_queue` is non-null.
        let q = unsafe { *pp_queue };
        if !q.is_null() {
            // SAFETY: `q` is the newly returned COM queue pointer.
            unsafe { hook_command_queue(q) };
        }
    }
    hr
}

unsafe extern "system" fn hk_dev_create_graphics_pso(
    self_: *mut ID3D12Device,
    desc: *const c_void,
    riid: *const GUID,
    pp_pso: *mut *mut c_void,
) -> HRESULT {
    // SAFETY: `self_` is a live `ID3D12Device`.
    let Some(o) = (unsafe { orig_fn::<FnDevCreatePsoLegacy>(&T_DEV_CREATE_GRAPHICS_PSO, self_ as *mut _) }) else {
        return E_FAIL;
    };
    // SAFETY: Passthrough to original COM method.
    unsafe { o(self_, desc, riid, pp_pso) }
}

unsafe extern "system" fn hk_dev_create_compute_pso(
    self_: *mut ID3D12Device,
    desc: *const c_void,
    riid: *const GUID,
    pp_pso: *mut *mut c_void,
) -> HRESULT {
    // SAFETY: `self_` is a live `ID3D12Device`.
    let Some(o) = (unsafe { orig_fn::<FnDevCreatePsoLegacy>(&T_DEV_CREATE_COMPUTE_PSO, self_ as *mut _) }) else {
        return E_FAIL;
    };
    // SAFETY: Passthrough to original COM method.
    unsafe { o(self_, desc, riid, pp_pso) }
}

unsafe extern "system" fn hk_dev_create_pipeline_state(
    self_: *mut ID3D12Device2,
    desc: *const D3D12PipelineStateStreamDesc,
    riid: *const GUID,
    pp_pso: *mut *mut c_void,
) -> HRESULT {
    // SAFETY: `self_` is a live `ID3D12Device2`.
    let Some(o) = (unsafe { orig_fn::<FnDevCreatePipelineState>(&T_DEV_CREATE_PIPELINE_STATE, self_ as *mut _) }) else {
        return E_FAIL;
    };
    let intercepted = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        // SAFETY: `desc` is caller-owned and live for the duration of this call.
        let sv = unsafe { StreamView::parse(desc) };
        if sv.ok && sv.find(D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_MS).is_some() {
            let eops = make_emu_device_ops();
            // SAFETY: Arguments match `CreatePipelineState` contract.
            let hr = unsafe { mh_emu::handle_create_mesh_pipeline_state(self_, &sv, riid, pp_pso, &eops) };
            Some(hr)
        } else {
            None
        }
    }));
    if let Ok(Some(hr)) = intercepted {
        return hr;
    }
    // SAFETY: Non-mesh pipeline stream forwarded to original COM method.
    unsafe { o(self_, desc, riid, pp_pso) }
}

unsafe extern "system" fn hk_dev_create_command_list(
    self_: *mut ID3D12Device,
    node_mask: u32,
    typ: D3D12CommandListType,
    allocator: *mut c_void,
    initial_state: *mut c_void,
    riid: *const GUID,
    pp_cl: *mut *mut c_void,
) -> HRESULT {
    // SAFETY: `self_` is a live `ID3D12Device`.
    let Some(o) = (unsafe { orig_fn::<FnDevCreateCommandList>(&T_DEV_CREATE_COMMAND_LIST, self_ as *mut _) }) else {
        return E_FAIL;
    };
    // SAFETY: Never pass a lightweight `EmuStandInPso*` into real D3D12.
    let real_init = if !initial_state.is_null() && mh_emu::is_emu_pso(initial_state) {
        ptr::null_mut()
    } else {
        initial_state
    };
    // SAFETY: Forwards exact caller arguments to the original COM method.
    let hr = unsafe { o(self_, node_mask, typ, allocator, real_init, riid, pp_cl) };
    if hr >= 0 && !pp_cl.is_null() && should_hook_command_list(typ) {
        // SAFETY: Succeeded and `pp_cl` is non-null.
        let cl = unsafe { *pp_cl };
        if !cl.is_null() {
            // SAFETY: `cl` is the newly returned command list.
            unsafe { hook_command_list(cl) };
            track::on_cmd_reset(cl as usize, initial_state as usize);
        }
    }
    hr
}

unsafe extern "system" fn hk_dev_create_command_list1(
    self_: *mut ID3D12Device4,
    node_mask: u32,
    typ: D3D12CommandListType,
    flags: D3D12CommandListFlags,
    riid: *const GUID,
    pp_cl: *mut *mut c_void,
) -> HRESULT {
    // SAFETY: `self_` is a live `ID3D12Device4`.
    let Some(o) = (unsafe { orig_fn::<FnDevCreateCommandList1>(&T_DEV_CREATE_COMMAND_LIST1, self_ as *mut _) }) else {
        return E_FAIL;
    };
    // SAFETY: Forwards exact caller arguments to the original COM method.
    let hr = unsafe { o(self_, node_mask, typ, flags, riid, pp_cl) };
    if hr >= 0 && !pp_cl.is_null() && should_hook_command_list(typ) {
        // SAFETY: Succeeded and `pp_cl` is non-null.
        let cl = unsafe { *pp_cl };
        if !cl.is_null() {
            // SAFETY: `cl` is the newly returned command list.
            unsafe { hook_command_list(cl) };
            track::on_cmd_reset(cl as usize, 0);
        }
    }
    hr
}

unsafe extern "system" fn hk_dev_check_feature_support(
    self_: *mut ID3D12Device,
    feature: D3D12Feature,
    data: *mut c_void,
    size: u32,
) -> HRESULT {
    // SAFETY: `self_` is a live `ID3D12Device`.
    let Some(o) = (unsafe { orig_fn::<FnDevCheckFeatureSupport>(&T_DEV_CHECK_FEATURE_SUPPORT, self_ as *mut _) }) else {
        return E_FAIL;
    };
    // SAFETY: Forward exact query first, then apply capability spoof.
    let mut hr = unsafe { o(self_, feature, data, size) };
    if data.is_null() {
        return hr;
    }

    let usize_len = size as usize;
    match feature {
        D3D12_FEATURE_MESH_SHADER_TIER_SENTINEL
            if usize_len >= size_of::<D3D12MeshShaderTier>() =>
        {
            // SAFETY: Size checked against `D3D12MeshShaderTier`.
            let tier = unsafe { &mut *(data as *mut D3D12MeshShaderTier) };
            if hr < 0 || *tier < D3D12_MESH_SHADER_TIER_1 {
                *tier = D3D12_MESH_SHADER_TIER_1;
                hr = 0;
            }
        }
        D3D12_FEATURE_D3D12_OPTIONS7
            if usize_len >= size_of::<D3D12FeatureDataD3D12Options7>() =>
        {
            if hr < 0 {
                // SAFETY: Caller provided a writable buffer of `size` bytes.
                unsafe { ptr::write_bytes(data as *mut u8, 0, usize_len) };
                hr = 0;
            }
            // SAFETY: Size checked against `D3D12FeatureDataD3D12Options7`.
            let o7 = unsafe { &mut *(data as *mut D3D12FeatureDataD3D12Options7) };
            if o7.mesh_shader_tier != D3D12_MESH_SHADER_TIER_1 {
                o7.mesh_shader_tier = D3D12_MESH_SHADER_TIER_1;
            }
        }
        D3D12_FEATURE_SHADER_MODEL
            if usize_len >= size_of::<D3D12FeatureDataShaderModel>() =>
        {
            // SAFETY: Size checked against `D3D12FeatureDataShaderModel`.
            let sm = unsafe { &mut *(data as *mut D3D12FeatureDataShaderModel) };
            if hr < 0 || sm.highest_shader_model < D3D_SHADER_MODEL_6_5 {
                sm.highest_shader_model = D3D_SHADER_MODEL_6_5;
                hr = 0;
            }
        }
        D3D12_FEATURE_D3D12_OPTIONS4
            if hr >= 0 && usize_len >= size_of::<D3D12FeatureDataD3D12Options4>() =>
        {
            // SAFETY: Size checked against `D3D12FeatureDataD3D12Options4`.
            let o4 = unsafe { &*(data as *const D3D12FeatureDataD3D12Options4) };
            NATIVE_16BIT_OPS.store(o4.native_16bit_shader_ops_supported != 0, Ordering::Release);
            mh_emu::set_device_native16(self_, o4.native_16bit_shader_ops_supported != 0);
        }
        D3D12_FEATURE_FEATURE_LEVELS
            if usize_len >= size_of::<D3D12FeatureDataFeatureLevels>() =>
        {
            // SAFETY: Size checked against `D3D12FeatureDataFeatureLevels`.
            let fl = unsafe { &mut *(data as *mut D3D12FeatureDataFeatureLevels) };
            let mut asks_122 = false;
            if !fl.p_feature_levels_requested.is_null() && fl.num_feature_levels > 0 {
                // SAFETY: Caller promises `num_feature_levels` readable entries.
                let slice = unsafe {
                    core::slice::from_raw_parts(
                        fl.p_feature_levels_requested,
                        fl.num_feature_levels as usize,
                    )
                };
                asks_122 = slice.contains(&D3D_FEATURE_LEVEL_12_2);
            }
            let best = if hr >= 0 {
                fl.max_supported_feature_level
            } else {
                0
            };
            if asks_122 && best < D3D_FEATURE_LEVEL_12_2 {
                fl.max_supported_feature_level = D3D_FEATURE_LEVEL_12_2;
                hr = 0;
            }
        }
        _ => {}
    }
    hr
}

unsafe extern "system" fn hk_dev_create_descriptor_heap(
    self_: *mut ID3D12Device,
    desc: *const D3D12DescriptorHeapDesc,
    riid: *const GUID,
    pp_heap: *mut *mut c_void,
) -> HRESULT {
    // SAFETY: `self_` is a live `ID3D12Device`.
    let Some(o) = (unsafe { orig_fn::<FnDevCreateDescriptorHeap>(&T_DEV_CREATE_DESCRIPTOR_HEAP, self_ as *mut _) }) else {
        return E_FAIL;
    };
    // SAFETY: Passthrough to original COM method.
    unsafe { o(self_, desc, riid, pp_heap) }
}

/// Which auxiliary root-signature variants to request from the real device.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct AuxVariantPlan {
    gfx: bool,
    compute: bool,
}

/// Pure decision helper: auxiliary variants are only built when the rewrite
/// requires a GFX variant and its rewritten blob is non-empty. The compute
/// variant is only requested if `compute_blob` is also non-empty.
#[inline]
fn aux_variant_plan(rw: Option<&RootSigRewrite>) -> AuxVariantPlan {
    match rw {
        Some(r) if r.rewrite_gfx && !r.gfx_blob.is_empty() => AuxVariantPlan {
            gfx: true,
            compute: !r.compute_blob.is_empty(),
        },
        _ => AuxVariantPlan::default(),
    }
}

/// Pure trigger for the host-blob fallback: the original blob is only retried
/// with a sanitized host blob when the original `CreateRootSignature` failed
/// and original bytes are available.
#[inline]
fn should_retry_with_host_blob(orig_hr: HRESULT, slice_len: usize) -> bool {
    orig_hr < 0 && slice_len > 0
}

unsafe extern "system" fn hk_dev_create_root_signature(
    self_: *mut ID3D12Device,
    node_mask: u32,
    blob: *const c_void,
    len: usize,
    riid: *const GUID,
    pp_rs: *mut *mut c_void,
) -> HRESULT {
    // SAFETY: `self_` is a live `ID3D12Device`.
    let Some(o) = (unsafe { orig_fn::<FnDevCreateRootSignature>(&T_DEV_CREATE_ROOT_SIGNATURE, self_ as *mut _) }) else {
        return E_FAIL;
    };
    // REGLA DE ORO: siempre crear primero la root signature original del juego.
    // SAFETY: Forwards exact caller arguments to original COM method.
    let orig_hr = unsafe { o(self_, node_mask, blob, len, riid, pp_rs) };

    let slice: &[u8] = if !blob.is_null() && len > 0 {
        // SAFETY: Caller guarantees `blob` is readable for `len` bytes.
        unsafe { core::slice::from_raw_parts(blob as *const u8, len) }
    } else {
        &[]
    };

    let mut hr = orig_hr;
    let mut rs_host: *mut c_void = ptr::null_mut();

    if hr >= 0 {
        if !pp_rs.is_null() {
            // SAFETY: Succeeded and `pp_rs` is non-null.
            rs_host = unsafe { *pp_rs };
        }
        if rs_host.is_null() {
            return hr;
        }
    } else {
        // Driver rejected the original blob (e.g. GPU without MESH shader support).
        // Retry once with the sanitized host blob (no MESH visibility / space999),
        // still keeping the original bytes for emu registration.
        if !should_retry_with_host_blob(orig_hr, slice.len()) {
            return orig_hr;
        }
        let host_blob = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            mh_emu::build_host_root_signature_blob(slice)
        }))
        .ok()
        .flatten();
        let Some(host_blob) = host_blob else {
            return orig_hr;
        };
        if host_blob.is_empty() {
            return orig_hr;
        }
        // SAFETY: `host_blob` is a valid non-empty blob alive across the call;
        // forwards exact caller args except for the sanitized blob.
        let retry_hr = unsafe {
            o(
                self_,
                node_mask,
                host_blob.as_ptr() as *const c_void,
                host_blob.len(),
                riid,
                pp_rs,
            )
        };
        if retry_hr < 0 || pp_rs.is_null() {
            return orig_hr;
        }
        // SAFETY: Retry succeeded and `pp_rs` is non-null.
        rs_host = unsafe { *pp_rs };
        if rs_host.is_null() {
            return orig_hr;
        }
        hr = retry_hr;
    }

    let mut rw: Option<RootSigRewrite> = None;
    if !slice.is_empty() {
        if let Ok(built) = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            mh_emu::build_root_signature_variants(slice, false)
        })) {
            rw = built;
        }
    }

    let plan = aux_variant_plan(rw.as_ref());
    let default_rw = RootSigRewrite::default();
    let rw_used: &RootSigRewrite = if plan.gfx {
        rw.as_ref().unwrap_or(&default_rw)
    } else {
        &default_rw
    };

    let mut gfx_aux: *mut c_void = ptr::null_mut();
    let mut compute_aux: *mut c_void = ptr::null_mut();
    let mut transferred = false;
    let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        if plan.gfx {
            // Aux variants must be created with IID_ID3D12_ROOT_SIGNATURE (never the
            // caller's `riid`), and never touch `*pp_rs`. `rw_used` blobs already come
            // from the original `slice` via `build_root_signature_variants`.
            // SAFETY: `rw_used.gfx_blob` is valid across the call; `gfx_aux` is writable.
            let ghr = unsafe {
                o(
                    self_,
                    node_mask,
                    rw_used.gfx_blob.as_ptr() as *const c_void,
                    rw_used.gfx_blob.len(),
                    &IID_ID3D12_ROOT_SIGNATURE,
                    &mut gfx_aux,
                )
            };
            if ghr < 0 || gfx_aux.is_null() {
                gfx_aux = ptr::null_mut();
            }
            if plan.compute {
                // SAFETY: `rw_used.compute_blob` is valid across the call; `compute_aux` is writable.
                let chr = unsafe {
                    o(
                        self_,
                        node_mask,
                        rw_used.compute_blob.as_ptr() as *const c_void,
                        rw_used.compute_blob.len(),
                        &IID_ID3D12_ROOT_SIGNATURE,
                        &mut compute_aux,
                    )
                };
                if chr < 0 || compute_aux.is_null() {
                    compute_aux = ptr::null_mut();
                }
            }
        }
        // Mark ownership as transferred immediately before the registration call:
        // `register_root_signature_ext` adopts one ref on each aux (or null) and
        // registers `rs_host` with emulation disabled if any aux is null.
        transferred = true;
        // SAFETY: `rs_host` is the live RS returned by the original/retried method;
        // `slice` is always the original blob; `rw_used` outlives the call; aux
        // pointers own exactly one ref each (or are null).
        unsafe {
            mh_emu::register_root_signature_ext(
                rs_host as *mut ID3D12RootSignature,
                node_mask,
                slice,
                rw_used,
                gfx_aux as *mut ID3D12RootSignature,
                compute_aux as *mut ID3D12RootSignature,
            );
        }
    }));

    if !transferred {
        // Aux creation/registration panicked before ownership transfer: release any aux refs.
        // SAFETY: Each non-null pointer is an owning root-signature reference created above.
        unsafe {
            if !gfx_aux.is_null() {
                release_raw(gfx_aux);
            }
            if !compute_aux.is_null() {
                release_raw(compute_aux);
            }
        }
    }
    hr
}

unsafe extern "system" fn hk_dev_create_constant_buffer_view(
    self_: *mut ID3D12Device,
    desc: *const c_void,
    dest: D3D12CpuDescriptorHandle,
) {
    mh_emu::notify_descriptor_mutated();
    // SAFETY: `self_` is a live `ID3D12Device`.
    if let Some(o) = unsafe { orig_fn::<FnDevCreateCbv>(&T_DEV_CREATE_CBV, self_ as *mut _) } {
        // SAFETY: Passthrough to original COM method.
        unsafe { o(self_, desc, dest) };
    }
}

unsafe extern "system" fn hk_dev_create_srv(
    self_: *mut ID3D12Device,
    res: *mut c_void,
    desc: *const c_void,
    dest: D3D12CpuDescriptorHandle,
) {
    mh_emu::notify_descriptor_mutated();
    // SAFETY: `self_` is a live `ID3D12Device`.
    if let Some(o) = unsafe { orig_fn::<FnDevCreateSrv>(&T_DEV_CREATE_SRV, self_ as *mut _) } {
        // SAFETY: Passthrough to original COM method.
        unsafe { o(self_, res, desc, dest) };
    }
}

unsafe extern "system" fn hk_dev_create_uav(
    self_: *mut ID3D12Device,
    res: *mut c_void,
    counter: *mut c_void,
    desc: *const c_void,
    dest: D3D12CpuDescriptorHandle,
) {
    mh_emu::notify_descriptor_mutated();
    // SAFETY: `self_` is a live `ID3D12Device`.
    if let Some(o) = unsafe { orig_fn::<FnDevCreateUav>(&T_DEV_CREATE_UAV, self_ as *mut _) } {
        // SAFETY: Passthrough to original COM method.
        unsafe { o(self_, res, counter, desc, dest) };
    }
}

#[inline]
fn heap_type_from_properties(hp: *const D3D12HeapProperties) -> D3D12HeapType {
    if hp.is_null() {
        return D3D12_HEAP_TYPE_DEFAULT;
    }
    // SAFETY: Caller passes a readable `D3D12HeapProperties*`.
    unsafe { (*hp).typ }
}

#[inline]
unsafe fn heap_type_from_heap(heap: *mut c_void) -> D3D12HeapType {
    if heap.is_null() {
        return D3D12_HEAP_TYPE_DEFAULT;
    }
    let h = heap as *mut ID3D12Heap;
    // SAFETY: Caller guarantees `heap` is a live `ID3D12Heap*`.
    let vtbl = unsafe { (*h).vtbl };
    if vtbl.is_null() {
        return D3D12_HEAP_TYPE_DEFAULT;
    }
    let mut hd = D3D12HeapDesc::default();
    // SAFETY: `h` is live; MSVC x64 returns `D3D12_HEAP_DESC` via hidden out-pointer.
    let ret = unsafe { ((*vtbl).get_desc)(h, &mut hd) };
    if ret.is_null() {
        D3D12_HEAP_TYPE_DEFAULT
    } else {
        hd.properties.typ
    }
}

#[inline]
unsafe fn track_created_buffer_if_any(
    heap_type: D3D12HeapType,
    dim: u32,
    width: u64,
    hr: HRESULT,
    pp_res: *mut *mut c_void,
) {
    if hr < 0 || pp_res.is_null() || dim != D3D12_RESOURCE_DIMENSION_BUFFER || width == 0 {
        return;
    }
    // SAFETY: `pp_res` points to a valid newly-created `ID3D12Resource*`.
    let raw = unsafe { *pp_res } as *mut ID3D12Resource;
    if raw.is_null() {
        return;
    }
    // SAFETY: `raw` is a live buffer resource.
    let va = unsafe { ((*(*raw).vtbl).get_gpu_virtual_address)(raw) };
    if va == 0 {
        return;
    }
    mh_emu::register_tracked_buffer(
        raw as usize,
        va,
        width,
        heap_type == D3D12_HEAP_TYPE_UPLOAD,
    );
}

unsafe extern "system" fn hk_res_release(self_: *mut IUnknown) -> u32 {
    // SAFETY: `self_` is a live COM interface whose Release slot was hooked by `hook_resource_release`.
    let Some(o) = (unsafe { orig_fn::<FnIUnknownRelease>(&T_RES_RELEASE, self_ as *mut _) }) else {
        return 0;
    };
    // SAFETY: Forwards the Release call to the original slot implementation.
    let r = unsafe { o(self_) };
    if r == 0 {
        mh_emu::unregister_tracked_buffer(self_ as usize);
    }
    r
}

unsafe fn hook_resource_release(obj: *mut c_void) {
    if obj.is_null() {
        return;
    }
    pin_self();
    // SAFETY: Caller guarantees `obj` is a live COM interface pointer with IUnknown::Release at slot 2.
    unsafe {
        T_RES_RELEASE.hook_slot(
            obj,
            slots::UNKNOWN_RELEASE,
            hk_res_release as *const () as *mut c_void,
        );
    }
}

unsafe extern "system" fn hk_dev_create_committed_resource(
    self_: *mut ID3D12Device,
    hp: *const D3D12HeapProperties,
    hf: D3D12HeapFlags,
    desc: *const D3D12ResourceDesc,
    state: D3D12ResourceStates,
    clear: *const c_void,
    riid: *const GUID,
    pp_res: *mut *mut c_void,
) -> HRESULT {
    // SAFETY: `self_` is a live `ID3D12Device`.
    let Some(o) = (unsafe { orig_fn::<FnDevCreateCommittedResource>(&T_DEV_CREATE_COMMITTED_RESOURCE, self_ as *mut _) }) else {
        return E_FAIL;
    };
    // SAFETY: Passthrough to original COM method.
    let hr = unsafe { o(self_, hp, hf, desc, state, clear, riid, pp_res) };
    if hr >= 0 && !pp_res.is_null() {
        // SAFETY: Succeeded and `pp_res` is a non-null output cell.
        let res = unsafe { *pp_res };
        if !res.is_null() {
            if !desc.is_null() {
                // SAFETY: `desc` is readable.
                let (dim, w) = unsafe { ((*desc).dimension, (*desc).width) };
                let heap_type = heap_type_from_properties(hp);
                // SAFETY: `hr` and `pp_res` come from `o`; `res` is the newly created resource.
                unsafe { track_created_buffer_if_any(heap_type, dim, w, hr, pp_res) };
            }
            // SAFETY: `res` is the newly created resource with one caller-owned reference.
            unsafe { hook_resource_release(res) };
        }
    }
    hr
}

unsafe extern "system" fn hk_dev_create_committed_resource1(
    self_: *mut ID3D12Device4,
    hp: *const D3D12HeapProperties,
    hf: D3D12HeapFlags,
    desc: *const D3D12ResourceDesc,
    state: D3D12ResourceStates,
    clear: *const c_void,
    session: *mut c_void,
    riid: *const GUID,
    pp_res: *mut *mut c_void,
) -> HRESULT {
    // SAFETY: `self_` is a live `ID3D12Device4`.
    let Some(o) = (unsafe { orig_fn::<FnDevCreateCommittedResource1>(&T_DEV_CREATE_COMMITTED_RESOURCE1, self_ as *mut _) }) else {
        return E_FAIL;
    };
    // SAFETY: Passthrough to original COM method.
    let hr = unsafe { o(self_, hp, hf, desc, state, clear, session, riid, pp_res) };
    if hr >= 0 && !pp_res.is_null() {
        // SAFETY: Succeeded and `pp_res` is a non-null output cell.
        let res = unsafe { *pp_res };
        if !res.is_null() {
            if !desc.is_null() {
                // SAFETY: `desc` is readable.
                let (dim, w) = unsafe { ((*desc).dimension, (*desc).width) };
                let heap_type = heap_type_from_properties(hp);
                // SAFETY: `hr` and `pp_res` come from `o`; `res` is the newly created resource.
                unsafe { track_created_buffer_if_any(heap_type, dim, w, hr, pp_res) };
            }
            // SAFETY: `res` is the newly created resource with one caller-owned reference.
            unsafe { hook_resource_release(res) };
        }
    }
    hr
}

unsafe extern "system" fn hk_dev_create_committed_resource2(
    self_: *mut ID3D12Device8,
    hp: *const D3D12HeapProperties,
    hf: D3D12HeapFlags,
    desc: *const D3D12ResourceDesc1,
    state: D3D12ResourceStates,
    clear: *const c_void,
    session: *mut c_void,
    riid: *const GUID,
    pp_res: *mut *mut c_void,
) -> HRESULT {
    // SAFETY: `self_` is a live `ID3D12Device8`.
    let Some(o) = (unsafe { orig_fn::<FnDevCreateCommittedResource2>(&T_DEV_CREATE_COMMITTED_RESOURCE2, self_ as *mut _) }) else {
        return E_FAIL;
    };
    // SAFETY: Passthrough to original COM method.
    let hr = unsafe { o(self_, hp, hf, desc, state, clear, session, riid, pp_res) };
    if hr >= 0 && !pp_res.is_null() {
        // SAFETY: Succeeded and `pp_res` is a non-null output cell.
        let res = unsafe { *pp_res };
        if !res.is_null() {
            if !desc.is_null() {
                // SAFETY: `desc` is readable.
                let (dim, w) = unsafe { ((*desc).dimension, (*desc).width) };
                let heap_type = heap_type_from_properties(hp);
                // SAFETY: `hr` and `pp_res` come from `o`; `res` is the newly created resource.
                unsafe { track_created_buffer_if_any(heap_type, dim, w, hr, pp_res) };
            }
            // SAFETY: `res` is the newly created resource with one caller-owned reference.
            unsafe { hook_resource_release(res) };
        }
    }
    hr
}

unsafe extern "system" fn hk_dev_create_placed_resource(
    self_: *mut ID3D12Device,
    heap: *mut c_void,
    offset: u64,
    desc: *const D3D12ResourceDesc,
    state: D3D12ResourceStates,
    clear: *const c_void,
    riid: *const GUID,
    pp_res: *mut *mut c_void,
) -> HRESULT {
    // SAFETY: `self_` is a live `ID3D12Device`.
    let Some(o) = (unsafe { orig_fn::<FnDevCreatePlacedResource>(&T_DEV_CREATE_PLACED_RESOURCE, self_ as *mut _) }) else {
        return E_FAIL;
    };
    // SAFETY: Passthrough to original COM method.
    let hr = unsafe { o(self_, heap, offset, desc, state, clear, riid, pp_res) };
    if hr >= 0 && !pp_res.is_null() {
        // SAFETY: Succeeded and `pp_res` is a non-null output cell.
        let res = unsafe { *pp_res };
        if !res.is_null() {
            if !desc.is_null() {
                // SAFETY: `desc` is readable.
                let (dim, w) = unsafe { ((*desc).dimension, (*desc).width) };
                // SAFETY: `heap` is null or a live `ID3D12Heap*`.
                let heap_type = unsafe { heap_type_from_heap(heap) };
                // SAFETY: `hr` and `pp_res` come from `o`; `res` is the newly created resource.
                unsafe { track_created_buffer_if_any(heap_type, dim, w, hr, pp_res) };
            }
            // SAFETY: `res` is the newly created resource with one caller-owned reference.
            unsafe { hook_resource_release(res) };
        }
    }
    hr
}

unsafe extern "system" fn hk_dev_create_placed_resource1(
    self_: *mut ID3D12Device8,
    heap: *mut c_void,
    offset: u64,
    desc: *const D3D12ResourceDesc1,
    state: D3D12ResourceStates,
    clear: *const c_void,
    riid: *const GUID,
    pp_res: *mut *mut c_void,
) -> HRESULT {
    // SAFETY: `self_` is a live `ID3D12Device8`.
    let Some(o) = (unsafe { orig_fn::<FnDevCreatePlacedResource1>(&T_DEV_CREATE_PLACED_RESOURCE1, self_ as *mut _) }) else {
        return E_FAIL;
    };
    // SAFETY: Passthrough to original COM method.
    let hr = unsafe { o(self_, heap, offset, desc, state, clear, riid, pp_res) };
    if hr >= 0 && !pp_res.is_null() {
        // SAFETY: Succeeded and `pp_res` is a non-null output cell.
        let res = unsafe { *pp_res };
        if !res.is_null() {
            if !desc.is_null() {
                // SAFETY: `desc` is readable.
                let (dim, w) = unsafe { ((*desc).dimension, (*desc).width) };
                // SAFETY: `heap` is null or a live `ID3D12Heap*`.
                let heap_type = unsafe { heap_type_from_heap(heap) };
                // SAFETY: `hr` and `pp_res` come from `o`; `res` is the newly created resource.
                unsafe { track_created_buffer_if_any(heap_type, dim, w, hr, pp_res) };
            }
            // SAFETY: `res` is the newly created resource with one caller-owned reference.
            unsafe { hook_resource_release(res) };
        }
    }
    hr
}

unsafe extern "system" fn hk_dev_create_reserved_resource(
    self_: *mut ID3D12Device,
    desc: *const D3D12ResourceDesc,
    state: D3D12ResourceStates,
    clear: *const c_void,
    riid: *const GUID,
    pp_res: *mut *mut c_void,
) -> HRESULT {
    // SAFETY: `self_` is a live `ID3D12Device`.
    let Some(o) = (unsafe { orig_fn::<FnDevCreateReservedResource>(&T_DEV_CREATE_RESERVED_RESOURCE, self_ as *mut _) }) else {
        return E_FAIL;
    };
    // SAFETY: Passthrough to original COM method.
    let hr = unsafe { o(self_, desc, state, clear, riid, pp_res) };
    if hr >= 0 && !pp_res.is_null() {
        // SAFETY: Succeeded and `pp_res` is a non-null output cell.
        let res = unsafe { *pp_res };
        if !res.is_null() {
            // SAFETY: `res` is the newly created resource with one caller-owned reference.
            unsafe { hook_resource_release(res) };
        }
    }
    hr
}

unsafe extern "system" fn hk_dev_create_command_signature(
    self_: *mut ID3D12Device,
    desc: *const D3D12CommandSignatureDesc,
    root_sig: *mut c_void,
    riid: *const GUID,
    pp_sig: *mut *mut c_void,
) -> HRESULT {
    // SAFETY: `self_` is a live `ID3D12Device`.
    let Some(o) = (unsafe { orig_fn::<FnDevCreateCommandSignature>(&T_DEV_CREATE_COMMAND_SIGNATURE, self_ as *mut _) }) else {
        return E_FAIL;
    };
    let has_mesh = desc_has_dispatch_mesh(desc);
    // SAFETY: Forwards exact caller arguments to original COM method.
    let hr = unsafe { o(self_, desc, root_sig, riid, pp_sig) };
    if hr >= 0 && !pp_sig.is_null() {
        // SAFETY: Succeeded and `pp_sig` is non-null.
        let sig = unsafe { *pp_sig };
        if !sig.is_null() {
            let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                // SAFETY: `sig` and `desc` are valid per caller contract.
                unsafe { mh_emu::register_command_signature(sig, desc, root_sig, has_mesh) };
            }));
        }
    }
    hr
}

unsafe extern "system" fn hk_dev_create_pipeline_library(
    self_: *mut ID3D12Device1,
    blob: *const c_void,
    len: usize,
    riid: *const GUID,
    pp_lib: *mut *mut c_void,
) -> HRESULT {
    // SAFETY: `self_` is a live `ID3D12Device1`.
    let Some(o) = (unsafe { orig_fn::<FnDevCreatePipelineLibrary>(&T_DEV_CREATE_PIPELINE_LIBRARY, self_ as *mut _) }) else {
        return E_FAIL;
    };
    // SAFETY: Forwards exact caller arguments to original method.
    let hr = unsafe { o(self_, blob, len, riid, pp_lib) };
    if hr >= 0 && !pp_lib.is_null() {
        // SAFETY: Succeeded and `pp_lib` is non-null.
        let lib = unsafe { *pp_lib };
        if !lib.is_null() {
            // SAFETY: `lib` is the newly created pipeline library.
            unsafe { hook_pipeline_library(lib) };
        }
    }
    hr
}

// ---------------------------------------------------------------------------
// PipelineLibrary / PipelineLibrary1 hooks
// ---------------------------------------------------------------------------
unsafe extern "system" fn hk_pl_store_pipeline(
    self_: *mut ID3D12PipelineLibrary,
    name: *const u16,
    pso: *mut c_void,
) -> HRESULT {
    // SAFETY: `self_` is a live `ID3D12PipelineLibrary`.
    let Some(o) = (unsafe { orig_fn::<FnPlStorePipeline>(&T_PL_STORE_PIPELINE, self_ as *mut _) }) else {
        return E_FAIL;
    };
    if !pso.is_null() && mh_emu::is_emu_pso(pso) {
        return 0; // S_OK: omit stand-in PSOs from real pipeline libraries.
    }
    // SAFETY: Non-emulated PSO forwarded to original COM method.
    unsafe { o(self_, name, pso) }
}

unsafe extern "system" fn hk_pl_load_graphics_pipeline(
    self_: *mut ID3D12PipelineLibrary,
    name: *const u16,
    desc: *const c_void,
    riid: *const GUID,
    pp_pso: *mut *mut c_void,
) -> HRESULT {
    // SAFETY: `self_` is a live `ID3D12PipelineLibrary`.
    let Some(o) = (unsafe { orig_fn::<FnPlLoadLegacy>(&T_PL_LOAD_GRAPHICS_PIPELINE, self_ as *mut _) }) else {
        return E_FAIL;
    };
    // SAFETY: Passthrough to original COM method.
    unsafe { o(self_, name, desc, riid, pp_pso) }
}

unsafe extern "system" fn hk_pl_load_compute_pipeline(
    self_: *mut ID3D12PipelineLibrary,
    name: *const u16,
    desc: *const c_void,
    riid: *const GUID,
    pp_pso: *mut *mut c_void,
) -> HRESULT {
    // SAFETY: `self_` is a live `ID3D12PipelineLibrary`.
    let Some(o) = (unsafe { orig_fn::<FnPlLoadLegacy>(&T_PL_LOAD_COMPUTE_PIPELINE, self_ as *mut _) }) else {
        return E_FAIL;
    };
    // SAFETY: Passthrough to original COM method.
    unsafe { o(self_, name, desc, riid, pp_pso) }
}

unsafe extern "system" fn hk_pl_load_pipeline(
    self_: *mut ID3D12PipelineLibrary1,
    name: *const u16,
    desc: *const D3D12PipelineStateStreamDesc,
    riid: *const GUID,
    pp_pso: *mut *mut c_void,
) -> HRESULT {
    // SAFETY: `self_` is a live `ID3D12PipelineLibrary1`.
    let Some(o) = (unsafe { orig_fn::<FnPlLoadPipeline>(&T_PL_LOAD_PIPELINE, self_ as *mut _) }) else {
        return E_FAIL;
    };
    let intercepted = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        // SAFETY: `desc` is readable per caller contract.
        let sv = unsafe { StreamView::parse(desc) };
        if !sv.ok || sv.find(D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_MS).is_none() {
            return None;
        }
        let mut dev2_raw: *mut c_void = ptr::null_mut();
        // SAFETY: `self_` inherits `ID3D12DeviceChild::GetDevice` as `base.base.get_device`.
        let ghr = unsafe {
            let vtbl = (*self_).vtbl;
            if vtbl.is_null() {
                E_FAIL
            } else {
                ((*vtbl).base.base.get_device)(
                    self_ as *mut c_void,
                    &IID_ID3D12_DEVICE2,
                    &mut dev2_raw,
                )
            }
        };
        if ghr < 0 || dev2_raw.is_null() {
            return Some(E_FAIL);
        }
        let eops = make_emu_device_ops();
        // SAFETY: `dev2_raw` is a live `ID3D12Device2*` obtained via `GetDevice`.
        let hr = unsafe {
            mh_emu::handle_create_mesh_pipeline_state(
                dev2_raw as *mut ID3D12Device2,
                &sv,
                riid,
                pp_pso,
                &eops,
            )
        };
        // SAFETY: Release our temporary reference from `GetDevice`.
        unsafe { release_raw(dev2_raw) };
        Some(hr)
    }));
    if let Ok(Some(hr)) = intercepted {
        return hr;
    }
    // SAFETY: Non-mesh stream forwarded to original COM method.
    unsafe { o(self_, name, desc, riid, pp_pso) }
}

// ---------------------------------------------------------------------------
// CommandQueue hooks
// ---------------------------------------------------------------------------
unsafe extern "system" fn hk_q_execute_command_lists(
    self_: *mut ID3D12CommandQueue,
    num: u32,
    lists: *const *mut ID3D12CommandList,
) {
    // SAFETY: `self_` is a live `ID3D12CommandQueue`.
    if let Some(o) = unsafe { orig_fn::<FnQExecuteCommandLists>(&T_Q_EXECUTE_COMMAND_LISTS, self_ as *mut _) } {
        let handled = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            // SAFETY: Forwards exact caller arguments with unhooked `o`.
            unsafe { mh_emu::handle_execute_command_lists(self_, num, lists, o) };
        }));
        if handled.is_err() {
            // SAFETY: Fallback passthrough if unwind occurred.
            unsafe { o(self_, num, lists) };
        }
    }
}

// ---------------------------------------------------------------------------
// CommandList hooks (passthrough in Fase 3A; `DispatchMesh` safely skipped)
// ---------------------------------------------------------------------------
#[inline]
unsafe fn maybe_flush_pending(cl: *mut ID3D12GraphicsCommandList) {
    if track::any_pending_dispatches() {
        // SAFETY: `cl` is a live hooked command list.
        let ops = unsafe { make_emu_cl_ops(cl as *mut c_void) };
        // SAFETY: Flushes deferred Barrier Fusion dispatches before incompatible command.
        unsafe { mh_emu::flush_pending_dispatches(cl, &ops) };
    }
}

// Hito 10 (v0.10.1): limpieza de estado al destruir una CL sin haberla enviado.
// Solo se limpia cuando Release devuelve 0 (los releases temporales de QI no limpian).
unsafe extern "system" fn hk_cl_release(self_: *mut IUnknown) -> u32 {
    // SAFETY: `self_` is a live COM interface whose Release slot was hooked by `hook_command_list`.
    let Some(o) = (unsafe { orig_fn::<FnIUnknownRelease>(&T_CL_RELEASE, self_ as *mut _) }) else {
        return 0;
    };
    // SAFETY: Forwards the Release call to the original slot implementation.
    let r = unsafe { o(self_) };
    if r == 0 {
        mh_emu::on_cl_destroyed(self_ as *mut c_void);
    }
    r
}

unsafe extern "system" fn hk_cl_close(self_: *mut ID3D12GraphicsCommandList) -> HRESULT {
    // SAFETY: Flush any queued Barrier Fusion dispatches before closing the CL.
    unsafe { maybe_flush_pending(self_) };
    // SAFETY: `self_` is a live command list.
    let Some(o) = (unsafe { orig_fn::<FnClClose>(&T_CL_CLOSE, self_ as *mut _) }) else {
        return E_FAIL;
    };
    // SAFETY: Passthrough to original COM method.
    unsafe { o(self_) }
}

unsafe extern "system" fn hk_cl_reset(
    self_: *mut ID3D12GraphicsCommandList,
    alloc: *mut c_void,
    init_pso: *mut c_void,
) -> HRESULT {
    // SAFETY: `self_` is a live command list.
    let Some(o) = (unsafe { orig_fn::<FnClReset>(&T_CL_RESET, self_ as *mut _) }) else {
        return E_FAIL;
    };
    // SAFETY: Never pass a lightweight `EmuStandInPso*` into real D3D12.
    let real_init = if !init_pso.is_null() && mh_emu::is_emu_pso(init_pso) {
        ptr::null_mut()
    } else {
        init_pso
    };
    // SAFETY: Forwards to original COM method.
    let hr = unsafe { o(self_, alloc, real_init) };
    if hr >= 0 {
        mh_emu::on_cl_reset(self_ as *mut c_void);
        track::on_cmd_reset(self_ as usize, init_pso as usize);
    }
    hr
}

unsafe extern "system" fn hk_cl_clear_state(
    self_: *mut ID3D12GraphicsCommandList,
    init_pso: *mut c_void,
) {
    // SAFETY: Flush queued dispatches before ClearState.
    unsafe { maybe_flush_pending(self_) };
    // SAFETY: Never pass a lightweight `EmuStandInPso*` into real D3D12.
    let real_init = if !init_pso.is_null() && mh_emu::is_emu_pso(init_pso) {
        ptr::null_mut()
    } else {
        init_pso
    };
    // SAFETY: `self_` is a live command list.
    if let Some(o) = unsafe { orig_fn::<FnClClearState>(&T_CL_CLEAR_STATE, self_ as *mut _) } {
        // SAFETY: Forwards to original COM method.
        unsafe { o(self_, real_init) };
        track::on_cmd_clear_state(self_ as usize, init_pso as usize);
    }
}

unsafe extern "system" fn hk_cl_draw_instanced(
    self_: *mut ID3D12GraphicsCommandList,
    verts: u32,
    insts: u32,
    start_v: u32,
    start_i: u32,
) {
    // SAFETY: Flush deferred Barrier Fusion dispatches before the game's DrawInstanced.
    unsafe { maybe_flush_pending(self_) };
    if track::any_emu_active() {
        // SAFETY: `self_` is a live hooked command list.
        let ops = unsafe { make_emu_cl_ops(self_ as *mut c_void) };
        // SAFETY: Restores game state if an emulated dispatch left emu state active.
        unsafe { mh_emu::flush_emu_state_if_active(self_, &ops) };
    }
    // SAFETY: `self_` is a live command list.
    if let Some(o) = unsafe { orig_fn::<FnClDrawInstanced>(&T_CL_DRAW_INSTANCED, self_ as *mut _) } {
        // SAFETY: Forwards to original COM method.
        unsafe { o(self_, verts, insts, start_v, start_i) };
    }
}

unsafe extern "system" fn hk_cl_draw_indexed_instanced(
    self_: *mut ID3D12GraphicsCommandList,
    indices: u32,
    insts: u32,
    start_idx: u32,
    base_v: i32,
    start_inst: u32,
) {
    if track::any_emu_active() {
        // SAFETY: `self_` is a live hooked command list.
        let ops = unsafe { make_emu_cl_ops(self_ as *mut c_void) };
        // SAFETY: Restores game state if an emulated dispatch left emu state active.
        unsafe { mh_emu::flush_emu_state_if_active(self_, &ops) };
    }
    // SAFETY: `self_` is a live command list.
    if let Some(o) =
        unsafe { orig_fn::<FnClDrawIndexedInstanced>(&T_CL_DRAW_INDEXED_INSTANCED, self_ as *mut _) }
    {
        // SAFETY: Forwards to original COM method.
        unsafe { o(self_, indices, insts, start_idx, base_v, start_inst) };
    }
}

unsafe extern "system" fn hk_cl_dispatch(
    self_: *mut ID3D12GraphicsCommandList,
    x: u32,
    y: u32,
    z: u32,
) {
    if track::any_emu_active() {
        // SAFETY: `self_` is a live hooked command list.
        let ops = unsafe { make_emu_cl_ops(self_ as *mut c_void) };
        // SAFETY: Restores game state if an emulated dispatch left emu state active.
        unsafe { mh_emu::flush_emu_state_if_active(self_, &ops) };
    }
    // SAFETY: `self_` is a live command list.
    if let Some(o) = unsafe { orig_fn::<FnClDispatch>(&T_CL_DISPATCH, self_ as *mut _) } {
        // SAFETY: Forwards to original COM method.
        unsafe { o(self_, x, y, z) };
    }
}

unsafe extern "system" fn hk_cl_copy_buffer_region(
    self_: *mut ID3D12GraphicsCommandList,
    dst: *mut c_void,
    dst_off: u64,
    src: *mut c_void,
    src_off: u64,
    num_bytes: u64,
) {
    // SAFETY: Flush pending dispatches before copy.
    unsafe { maybe_flush_pending(self_) };
    mh_emu::notify_resource_mutated(dst as usize);
    // SAFETY: `self_` is a live command list.
    if let Some(o) =
        unsafe { orig_fn::<FnClCopyBufferRegion>(&T_CL_COPY_BUFFER_REGION, self_ as *mut _) }
    {
        // SAFETY: Passthrough to original COM method.
        unsafe { o(self_, dst, dst_off, src, src_off, num_bytes) };
    }
}

unsafe extern "system" fn hk_cl_copy_texture_region(
    self_: *mut ID3D12GraphicsCommandList,
    dst: *const c_void,
    dx: u32,
    dy: u32,
    dz: u32,
    src: *const c_void,
    src_box: *const c_void,
) {
    // SAFETY: Flush pending dispatches before copy.
    unsafe { maybe_flush_pending(self_) };
    // SAFETY: `self_` is a live command list.
    if let Some(o) =
        unsafe { orig_fn::<FnClCopyTextureRegion>(&T_CL_COPY_TEXTURE_REGION, self_ as *mut _) }
    {
        // SAFETY: Passthrough to original COM method.
        unsafe { o(self_, dst, dx, dy, dz, src, src_box) };
    }
}

unsafe extern "system" fn hk_cl_copy_resource(
    self_: *mut ID3D12GraphicsCommandList,
    dst: *mut c_void,
    src: *mut c_void,
) {
    // SAFETY: Flush pending dispatches before copy.
    unsafe { maybe_flush_pending(self_) };
    mh_emu::notify_resource_mutated(dst as usize);
    // SAFETY: `self_` is a live command list.
    if let Some(o) = unsafe { orig_fn::<FnClCopyResource>(&T_CL_COPY_RESOURCE, self_ as *mut _) } {
        // SAFETY: Passthrough to original COM method.
        unsafe { o(self_, dst, src) };
    }
}

type FnClResolveSubresource = unsafe extern "system" fn(
    *mut ID3D12GraphicsCommandList,
    *mut c_void,
    u32,
    *mut c_void,
    u32,
    u32,
);
type FnClSetViewportsOrScissors =
    unsafe extern "system" fn(*mut ID3D12GraphicsCommandList, u32, *const c_void);
type FnClSetBlendFactor =
    unsafe extern "system" fn(*mut ID3D12GraphicsCommandList, *const f32);
type FnClSetStencilRef = unsafe extern "system" fn(*mut ID3D12GraphicsCommandList, u32);
type FnClExecuteBundle = unsafe extern "system" fn(*mut ID3D12GraphicsCommandList, *mut c_void);
type FnClSetDescriptorHeaps =
    unsafe extern "system" fn(*mut ID3D12GraphicsCommandList, u32, *const *mut c_void);
type FnClOmSetRenderTargets = unsafe extern "system" fn(
    *mut ID3D12GraphicsCommandList,
    u32,
    *const D3D12CpuDescriptorHandle,
    i32,
    *const D3D12CpuDescriptorHandle,
);
type FnClClearDsv = unsafe extern "system" fn(
    *mut ID3D12GraphicsCommandList,
    D3D12CpuDescriptorHandle,
    u32,
    f32,
    u8,
    u32,
    *const D3D12Rect,
);
type FnClClearRtv = unsafe extern "system" fn(
    *mut ID3D12GraphicsCommandList,
    D3D12CpuDescriptorHandle,
    *const f32,
    u32,
    *const D3D12Rect,
);
type FnClDiscardResource =
    unsafe extern "system" fn(*mut ID3D12GraphicsCommandList, *mut c_void, *const c_void);
type FnClQuery =
    unsafe extern "system" fn(*mut ID3D12GraphicsCommandList, *mut c_void, u32, u32);
type FnClResolveQueryData = unsafe extern "system" fn(
    *mut ID3D12GraphicsCommandList,
    *mut c_void,
    u32,
    u32,
    u32,
    *mut c_void,
    u64,
);
type FnClSetPredication =
    unsafe extern "system" fn(*mut ID3D12GraphicsCommandList, *mut c_void, u64, u32);
type FnClBeginRenderPass = unsafe extern "system" fn(
    *mut ID3D12GraphicsCommandList4,
    u32,
    *const c_void,
    *const c_void,
    u32,
);
type FnClEndRenderPass = unsafe extern "system" fn(*mut ID3D12GraphicsCommandList4);

unsafe extern "system" fn hk_cl_resolve_subresource(
    self_: *mut ID3D12GraphicsCommandList,
    dst: *mut c_void,
    dst_sub: u32,
    src: *mut c_void,
    src_sub: u32,
    fmt: u32,
) {
    // SAFETY: Flush pending dispatches before resolve.
    unsafe { maybe_flush_pending(self_) };
    // SAFETY: `self_` is a live command list.
    if let Some(o) =
        unsafe { orig_fn::<FnClResolveSubresource>(&T_CL_RESOLVE_SUBRESOURCE, self_ as *mut _) }
    {
        // SAFETY: Forwards exact arguments.
        unsafe { o(self_, dst, dst_sub, src, src_sub, fmt) };
    }
}

unsafe extern "system" fn hk_cl_rs_set_viewports(
    self_: *mut ID3D12GraphicsCommandList,
    num: u32,
    vps: *const c_void,
) {
    // SAFETY: Flush pending dispatches before viewport change.
    unsafe { maybe_flush_pending(self_) };
    // SAFETY: `self_` is a live command list.
    if let Some(o) =
        unsafe { orig_fn::<FnClSetViewportsOrScissors>(&T_CL_RS_SET_VIEWPORTS, self_ as *mut _) }
    {
        // SAFETY: Forwards exact arguments.
        unsafe { o(self_, num, vps) };
    }
}

unsafe extern "system" fn hk_cl_rs_set_scissor_rects(
    self_: *mut ID3D12GraphicsCommandList,
    num: u32,
    rects: *const c_void,
) {
    // SAFETY: Flush pending dispatches before scissor change.
    unsafe { maybe_flush_pending(self_) };
    // SAFETY: `self_` is a live command list.
    if let Some(o) = unsafe {
        orig_fn::<FnClSetViewportsOrScissors>(&T_CL_RS_SET_SCISSOR_RECTS, self_ as *mut _)
    } {
        // SAFETY: Forwards exact arguments.
        unsafe { o(self_, num, rects) };
    }
}

unsafe extern "system" fn hk_cl_om_set_blend_factor(
    self_: *mut ID3D12GraphicsCommandList,
    factor: *const f32,
) {
    // SAFETY: Flush pending dispatches before blend factor change.
    unsafe { maybe_flush_pending(self_) };
    // SAFETY: `self_` is a live command list.
    if let Some(o) =
        unsafe { orig_fn::<FnClSetBlendFactor>(&T_CL_OM_SET_BLEND_FACTOR, self_ as *mut _) }
    {
        // SAFETY: Forwards exact arguments.
        unsafe { o(self_, factor) };
    }
}

unsafe extern "system" fn hk_cl_om_set_stencil_ref(
    self_: *mut ID3D12GraphicsCommandList,
    stencil_ref: u32,
) {
    // SAFETY: Flush pending dispatches before stencil ref change.
    unsafe { maybe_flush_pending(self_) };
    // SAFETY: `self_` is a live command list.
    if let Some(o) =
        unsafe { orig_fn::<FnClSetStencilRef>(&T_CL_OM_SET_STENCIL_REF, self_ as *mut _) }
    {
        // SAFETY: Forwards exact arguments.
        unsafe { o(self_, stencil_ref) };
    }
}

unsafe extern "system" fn hk_cl_execute_bundle(
    self_: *mut ID3D12GraphicsCommandList,
    bundle: *mut c_void,
) {
    // SAFETY: Flush pending dispatches before ExecuteBundle.
    unsafe { maybe_flush_pending(self_) };
    if bundle.is_null() || mh_emu::is_emu_pso(bundle) {
        // Never forward null or a lightweight `EmuStandInPso*` into the real D3D12 runtime.
        // A real bundle is a command list created through CreateCommandList/CreateCommandList1
        // and therefore already hooked by `hook_command_list` (not a PSO).
        return;
    }
    // SAFETY: `self_` is a live command list.
    if let Some(o) = unsafe { orig_fn::<FnClExecuteBundle>(&T_CL_EXECUTE_BUNDLE, self_ as *mut _) }
    {
        // SAFETY: Forwards exact arguments.
        unsafe { o(self_, bundle) };
    }
}

unsafe extern "system" fn hk_cl_set_descriptor_heaps(
    self_: *mut ID3D12GraphicsCommandList,
    num: u32,
    heaps: *const *mut c_void,
) {
    // SAFETY: Flush pending dispatches before descriptor heap switch.
    unsafe { maybe_flush_pending(self_) };
    // SAFETY: `self_` is a live command list.
    if let Some(o) =
        unsafe { orig_fn::<FnClSetDescriptorHeaps>(&T_CL_SET_DESCRIPTOR_HEAPS, self_ as *mut _) }
    {
        // SAFETY: Forwards exact arguments.
        unsafe { o(self_, num, heaps) };
    }
}

unsafe extern "system" fn hk_cl_om_set_render_targets(
    self_: *mut ID3D12GraphicsCommandList,
    num_rtvs: u32,
    rtvs: *const D3D12CpuDescriptorHandle,
    single_range: i32,
    dsv: *const D3D12CpuDescriptorHandle,
) {
    // SAFETY: Flush pending dispatches before RT/DSV change.
    unsafe { maybe_flush_pending(self_) };
    // SAFETY: `self_` is a live command list.
    if let Some(o) =
        unsafe { orig_fn::<FnClOmSetRenderTargets>(&T_CL_OM_SET_RENDER_TARGETS, self_ as *mut _) }
    {
        // SAFETY: Forwards exact arguments.
        unsafe { o(self_, num_rtvs, rtvs, single_range, dsv) };
    }
}

unsafe extern "system" fn hk_cl_clear_dsv(
    self_: *mut ID3D12GraphicsCommandList,
    dsv: D3D12CpuDescriptorHandle,
    flags: u32,
    depth: f32,
    stencil: u8,
    num_rects: u32,
    rects: *const D3D12Rect,
) {
    // SAFETY: Flush pending dispatches before DSV clear.
    unsafe { maybe_flush_pending(self_) };
    // SAFETY: `self_` is a live command list.
    if let Some(o) = unsafe { orig_fn::<FnClClearDsv>(&T_CL_CLEAR_DSV, self_ as *mut _) } {
        // SAFETY: Forwards exact arguments.
        unsafe { o(self_, dsv, flags, depth, stencil, num_rects, rects) };
    }
}

unsafe extern "system" fn hk_cl_clear_rtv(
    self_: *mut ID3D12GraphicsCommandList,
    rtv: D3D12CpuDescriptorHandle,
    color: *const f32,
    num_rects: u32,
    rects: *const D3D12Rect,
) {
    // SAFETY: Flush pending dispatches before RTV clear.
    unsafe { maybe_flush_pending(self_) };
    // SAFETY: `self_` is a live command list.
    if let Some(o) = unsafe { orig_fn::<FnClClearRtv>(&T_CL_CLEAR_RTV, self_ as *mut _) } {
        // SAFETY: Forwards exact arguments.
        unsafe { o(self_, rtv, color, num_rects, rects) };
    }
}

unsafe extern "system" fn hk_cl_discard_resource(
    self_: *mut ID3D12GraphicsCommandList,
    res: *mut c_void,
    region: *const c_void,
) {
    // SAFETY: Flush pending dispatches before DiscardResource.
    unsafe { maybe_flush_pending(self_) };
    // SAFETY: `self_` is a live command list.
    if let Some(o) =
        unsafe { orig_fn::<FnClDiscardResource>(&T_CL_DISCARD_RESOURCE, self_ as *mut _) }
    {
        // SAFETY: Forwards exact arguments.
        unsafe { o(self_, res, region) };
    }
}

unsafe extern "system" fn hk_cl_begin_query(
    self_: *mut ID3D12GraphicsCommandList,
    heap: *mut c_void,
    typ: u32,
    idx: u32,
) {
    // SAFETY: Flush pending dispatches before BeginQuery so timestamps are exact.
    unsafe { maybe_flush_pending(self_) };
    // SAFETY: `self_` is a live command list.
    if let Some(o) = unsafe { orig_fn::<FnClQuery>(&T_CL_BEGIN_QUERY, self_ as *mut _) } {
        // SAFETY: Forwards exact arguments.
        unsafe { o(self_, heap, typ, idx) };
    }
}

unsafe extern "system" fn hk_cl_end_query(
    self_: *mut ID3D12GraphicsCommandList,
    heap: *mut c_void,
    typ: u32,
    idx: u32,
) {
    // SAFETY: Flush pending dispatches before EndQuery so timestamps are exact.
    unsafe { maybe_flush_pending(self_) };
    // SAFETY: `self_` is a live command list.
    if let Some(o) = unsafe { orig_fn::<FnClQuery>(&T_CL_END_QUERY, self_ as *mut _) } {
        // SAFETY: Forwards exact arguments.
        unsafe { o(self_, heap, typ, idx) };
    }
}

unsafe extern "system" fn hk_cl_resolve_query_data(
    self_: *mut ID3D12GraphicsCommandList,
    heap: *mut c_void,
    typ: u32,
    start_idx: u32,
    num_queries: u32,
    dst: *mut c_void,
    dst_off: u64,
) {
    // SAFETY: Flush pending dispatches before ResolveQueryData.
    unsafe { maybe_flush_pending(self_) };
    // SAFETY: `self_` is a live command list.
    if let Some(o) =
        unsafe { orig_fn::<FnClResolveQueryData>(&T_CL_RESOLVE_QUERY_DATA, self_ as *mut _) }
    {
        // SAFETY: Forwards exact arguments.
        unsafe { o(self_, heap, typ, start_idx, num_queries, dst, dst_off) };
    }
}

unsafe extern "system" fn hk_cl_set_predication(
    self_: *mut ID3D12GraphicsCommandList,
    buf: *mut c_void,
    aligned_off: u64,
    op: u32,
) {
    // SAFETY: Flush pending dispatches before SetPredication.
    unsafe { maybe_flush_pending(self_) };
    // SAFETY: `self_` is a live command list.
    if let Some(o) =
        unsafe { orig_fn::<FnClSetPredication>(&T_CL_SET_PREDICATION, self_ as *mut _) }
    {
        // SAFETY: Forwards exact arguments.
        unsafe { o(self_, buf, aligned_off, op) };
    }
}

unsafe extern "system" fn hk_cl_begin_render_pass(
    self_: *mut ID3D12GraphicsCommandList4,
    num_rt: u32,
    rts: *const c_void,
    ds: *const c_void,
    flags: u32,
) {
    // SAFETY: Flush pending dispatches before BeginRenderPass.
    unsafe { maybe_flush_pending(self_ as *mut ID3D12GraphicsCommandList) };
    // SAFETY: `self_` is a live command list 4+.
    if let Some(o) =
        unsafe { orig_fn::<FnClBeginRenderPass>(&T_CL_BEGIN_RENDER_PASS, self_ as *mut _) }
    {
        // SAFETY: Forwards exact arguments.
        unsafe { o(self_, num_rt, rts, ds, flags) };
    }
}

unsafe extern "system" fn hk_cl_end_render_pass(self_: *mut ID3D12GraphicsCommandList4) {
    // SAFETY: Flush pending dispatches before EndRenderPass.
    unsafe { maybe_flush_pending(self_ as *mut ID3D12GraphicsCommandList) };
    // SAFETY: `self_` is a live command list 4+.
    if let Some(o) =
        unsafe { orig_fn::<FnClEndRenderPass>(&T_CL_END_RENDER_PASS, self_ as *mut _) }
    {
        // SAFETY: Forwards exact arguments.
        unsafe { o(self_) };
    }
}

unsafe extern "system" fn hk_cl_ia_set_primitive_topology(
    self_: *mut ID3D12GraphicsCommandList,
    topo: D3D12PrimitiveTopology,
) {
    track::on_cmd_topology(self_ as usize, topo);
    // SAFETY: `self_` is a live command list.
    if let Some(o) = unsafe {
        orig_fn::<FnClIaSetTopology>(&T_CL_IA_SET_PRIMITIVE_TOPOLOGY, self_ as *mut _)
    } {
        // SAFETY: Forwards to original COM method.
        unsafe { o(self_, topo) };
    }
}

unsafe extern "system" fn hk_cl_set_pipeline_state(
    self_: *mut ID3D12GraphicsCommandList,
    pso: *mut c_void,
) {
    let is_emu = !pso.is_null() && mh_emu::is_emu_pso(pso);
    if !is_emu {
        // SAFETY: Flush pending dispatches before switching to a non-emulated PSO.
        unsafe { maybe_flush_pending(self_) };
    }
    track::on_cmd_set_pso(self_ as usize, pso as usize);
    if is_emu {
        return; // Stand-in PSOs are never bound directly on GPU.
    }
    // SAFETY: `self_` is a live command list.
    if let Some(o) =
        unsafe { orig_fn::<FnClSetPipelineState>(&T_CL_SET_PIPELINE_STATE, self_ as *mut _) }
    {
        // SAFETY: Forwards to original COM method.
        unsafe { o(self_, pso) };
    }
}

unsafe extern "system" fn hk_cl_resource_barrier(
    self_: *mut ID3D12GraphicsCommandList,
    num: u32,
    barriers: *const D3D12ResourceBarrier,
) {
    // SAFETY: Flush pending dispatches before game resource barriers.
    unsafe { maybe_flush_pending(self_) };
    if num > 0 && !barriers.is_null() {
        // SAFETY: Caller guarantees `barriers` holds `num` readable entries.
        let slice = unsafe { core::slice::from_raw_parts(barriers, num as usize) };
        for b in slice {
            match b.typ {
                mh_d3d12_raw::types::D3D12_RESOURCE_BARRIER_TYPE_UAV => {
                    // SAFETY: `typ == UAV` selects `uav` union member.
                    let res = unsafe { b.data.uav.p_resource };
                    mh_emu::notify_resource_mutated(res as usize);
                }
                mh_d3d12_raw::types::D3D12_RESOURCE_BARRIER_TYPE_TRANSITION => {
                    // SAFETY: `typ == TRANSITION` selects `transition` union member.
                    let tr = unsafe { &b.data.transition };
                    const MUTABLE_STATES: u32 =
                        mh_d3d12_raw::types::D3D12_RESOURCE_STATE_UNORDERED_ACCESS
                            | mh_d3d12_raw::types::D3D12_RESOURCE_STATE_COPY_DEST;
                    if (tr.state_before & MUTABLE_STATES) != 0 {
                        mh_emu::notify_resource_mutated(tr.p_resource as usize);
                    }
                }
                _ => {}
            }
        }
    }
    // SAFETY: `self_` is a live command list.
    if let Some(o) =
        unsafe { orig_fn::<FnClResourceBarrier>(&T_CL_RESOURCE_BARRIER, self_ as *mut _) }
    {
        // SAFETY: Passthrough to original COM method.
        unsafe { o(self_, num, barriers) };
    }
}

unsafe extern "system" fn hk_cl_set_compute_rs(
    self_: *mut ID3D12GraphicsCommandList,
    rs: *mut c_void,
) {
    // SAFETY: Flush pending dispatches before compute root signature change.
    unsafe { maybe_flush_pending(self_) };
    track::on_cmd_set_root_signature(self_ as usize, false, rs as usize);
    // SAFETY: `self_` is a live command list.
    if let Some(o) = unsafe { orig_fn::<FnClSetRootSig>(&T_CL_SET_COMPUTE_RS, self_ as *mut _) } {
        // SAFETY: Forwards to original COM method.
        unsafe { o(self_, rs) };
    }
}

unsafe extern "system" fn hk_cl_set_graphics_rs(
    self_: *mut ID3D12GraphicsCommandList,
    rs: *mut c_void,
) {
    track::on_cmd_set_root_signature(self_ as usize, true, rs as usize);
    // SAFETY: `self_` is a live command list.
    if let Some(o) = unsafe { orig_fn::<FnClSetRootSig>(&T_CL_SET_GRAPHICS_RS, self_ as *mut _) } {
        // SAFETY: Forwards to original COM method.
        unsafe { o(self_, rs) };
    }
}

unsafe extern "system" fn hk_c_set_table(
    self_: *mut ID3D12GraphicsCommandList,
    idx: u32,
    desc: D3D12GpuDescriptorHandle,
) {
    track::on_cmd_root_table(self_ as usize, false, idx, desc.ptr);
    // SAFETY: `self_` is a live command list.
    if let Some(o) = unsafe { orig_fn::<FnClSetRootTable>(&T_CL_SET_ROOT[0], self_ as *mut _) } {
        // SAFETY: Forwards to original COM method.
        unsafe { o(self_, idx, desc) };
    }
}
unsafe extern "system" fn hk_g_set_table(
    self_: *mut ID3D12GraphicsCommandList,
    idx: u32,
    desc: D3D12GpuDescriptorHandle,
) {
    track::on_cmd_root_table(self_ as usize, true, idx, desc.ptr);
    // SAFETY: `self_` is a live command list.
    if let Some(o) = unsafe { orig_fn::<FnClSetRootTable>(&T_CL_SET_ROOT[1], self_ as *mut _) } {
        // SAFETY: Forwards to original COM method.
        unsafe { o(self_, idx, desc) };
    }
}
unsafe extern "system" fn hk_c_set_c1(
    self_: *mut ID3D12GraphicsCommandList,
    idx: u32,
    src: u32,
    off: u32,
) {
    track::on_cmd_root_const1(self_ as usize, false, idx, src, off);
    // SAFETY: `self_` is a live command list.
    if let Some(o) = unsafe { orig_fn::<FnClSetRootConst1>(&T_CL_SET_ROOT[2], self_ as *mut _) } {
        // SAFETY: Forwards to original COM method.
        unsafe { o(self_, idx, src, off) };
    }
}
unsafe extern "system" fn hk_g_set_c1(
    self_: *mut ID3D12GraphicsCommandList,
    idx: u32,
    src: u32,
    off: u32,
) {
    track::on_cmd_root_const1(self_ as usize, true, idx, src, off);
    // SAFETY: `self_` is a live command list.
    if let Some(o) = unsafe { orig_fn::<FnClSetRootConst1>(&T_CL_SET_ROOT[3], self_ as *mut _) } {
        // SAFETY: Forwards to original COM method.
        unsafe { o(self_, idx, src, off) };
    }
}
unsafe extern "system" fn hk_c_set_cn(
    self_: *mut ID3D12GraphicsCommandList,
    idx: u32,
    num: u32,
    src: *const c_void,
    off: u32,
) {
    if !src.is_null() && num > 0 {
        // SAFETY: Caller guarantees `num` readable `u32` constants at `src`.
        let vals = unsafe { core::slice::from_raw_parts(src as *const u32, num as usize) };
        track::on_cmd_root_const_n(self_ as usize, false, idx, vals, off);
    }
    // SAFETY: `self_` is a live command list.
    if let Some(o) = unsafe { orig_fn::<FnClSetRootConstN>(&T_CL_SET_ROOT[4], self_ as *mut _) } {
        // SAFETY: Forwards to original COM method.
        unsafe { o(self_, idx, num, src, off) };
    }
}
unsafe extern "system" fn hk_g_set_cn(
    self_: *mut ID3D12GraphicsCommandList,
    idx: u32,
    num: u32,
    src: *const c_void,
    off: u32,
) {
    if !src.is_null() && num > 0 {
        // SAFETY: Caller guarantees `num` readable `u32` constants at `src`.
        let vals = unsafe { core::slice::from_raw_parts(src as *const u32, num as usize) };
        track::on_cmd_root_const_n(self_ as usize, true, idx, vals, off);
    }
    // SAFETY: `self_` is a live command list.
    if let Some(o) = unsafe { orig_fn::<FnClSetRootConstN>(&T_CL_SET_ROOT[5], self_ as *mut _) } {
        // SAFETY: Forwards to original COM method.
        unsafe { o(self_, idx, num, src, off) };
    }
}
unsafe extern "system" fn hk_c_set_cbv(
    self_: *mut ID3D12GraphicsCommandList,
    idx: u32,
    va: D3D12GpuVirtualAddress,
) {
    track::on_cmd_root_va(self_ as usize, false, 0, idx, va);
    // SAFETY: `self_` is a live command list.
    if let Some(o) = unsafe { orig_fn::<FnClSetRootVa>(&T_CL_SET_ROOT[6], self_ as *mut _) } {
        // SAFETY: Forwards to original COM method.
        unsafe { o(self_, idx, va) };
    }
}
unsafe extern "system" fn hk_g_set_cbv(
    self_: *mut ID3D12GraphicsCommandList,
    idx: u32,
    va: D3D12GpuVirtualAddress,
) {
    track::on_cmd_root_va(self_ as usize, true, 0, idx, va);
    // SAFETY: `self_` is a live command list.
    if let Some(o) = unsafe { orig_fn::<FnClSetRootVa>(&T_CL_SET_ROOT[7], self_ as *mut _) } {
        // SAFETY: Forwards to original COM method.
        unsafe { o(self_, idx, va) };
    }
}
unsafe extern "system" fn hk_c_set_srv(
    self_: *mut ID3D12GraphicsCommandList,
    idx: u32,
    va: D3D12GpuVirtualAddress,
) {
    track::on_cmd_root_va(self_ as usize, false, 1, idx, va);
    // SAFETY: `self_` is a live command list.
    if let Some(o) = unsafe { orig_fn::<FnClSetRootVa>(&T_CL_SET_ROOT[8], self_ as *mut _) } {
        // SAFETY: Forwards to original COM method.
        unsafe { o(self_, idx, va) };
    }
}
unsafe extern "system" fn hk_g_set_srv(
    self_: *mut ID3D12GraphicsCommandList,
    idx: u32,
    va: D3D12GpuVirtualAddress,
) {
    track::on_cmd_root_va(self_ as usize, true, 1, idx, va);
    // SAFETY: `self_` is a live command list.
    if let Some(o) = unsafe { orig_fn::<FnClSetRootVa>(&T_CL_SET_ROOT[9], self_ as *mut _) } {
        // SAFETY: Forwards to original COM method.
        unsafe { o(self_, idx, va) };
    }
}
unsafe extern "system" fn hk_c_set_uav(
    self_: *mut ID3D12GraphicsCommandList,
    idx: u32,
    va: D3D12GpuVirtualAddress,
) {
    track::on_cmd_root_va(self_ as usize, false, 2, idx, va);
    // SAFETY: `self_` is a live command list.
    if let Some(o) = unsafe { orig_fn::<FnClSetRootVa>(&T_CL_SET_ROOT[10], self_ as *mut _) } {
        // SAFETY: Forwards to original COM method.
        unsafe { o(self_, idx, va) };
    }
}
unsafe extern "system" fn hk_g_set_uav(
    self_: *mut ID3D12GraphicsCommandList,
    idx: u32,
    va: D3D12GpuVirtualAddress,
) {
    track::on_cmd_root_va(self_ as usize, true, 2, idx, va);
    // SAFETY: `self_` is a live command list.
    if let Some(o) = unsafe { orig_fn::<FnClSetRootVa>(&T_CL_SET_ROOT[11], self_ as *mut _) } {
        // SAFETY: Forwards to original COM method.
        unsafe { o(self_, idx, va) };
    }
}

unsafe extern "system" fn hk_cl_ia_set_index_buffer(
    self_: *mut ID3D12GraphicsCommandList,
    view: *const D3D12IndexBufferView,
) {
    let ib = if view.is_null() {
        None
    } else {
        // SAFETY: Caller passes a valid `D3D12IndexBufferView*`.
        Some(unsafe { *view })
    };
    track::on_cmd_index_buffer(self_ as usize, ib);
    // SAFETY: `self_` is a live command list.
    if let Some(o) =
        unsafe { orig_fn::<FnClIaSetIndexBuffer>(&T_CL_IA_SET_INDEX_BUFFER, self_ as *mut _) }
    {
        // SAFETY: Forwards to original COM method.
        unsafe { o(self_, view) };
    }
}

unsafe extern "system" fn hk_cl_ia_set_vertex_buffers(
    self_: *mut ID3D12GraphicsCommandList,
    start: u32,
    num: u32,
    views: *const D3D12VertexBufferView,
) {
    if !views.is_null() && num > 0 {
        // SAFETY: Caller guarantees `num` readable `D3D12VertexBufferView` entries.
        let slice = unsafe { core::slice::from_raw_parts(views, num as usize) };
        track::on_cmd_vertex_buffers(self_ as usize, start, slice);
    }
    // SAFETY: `self_` is a live command list.
    if let Some(o) =
        unsafe { orig_fn::<FnClIaSetVertexBuffers>(&T_CL_IA_SET_VERTEX_BUFFERS, self_ as *mut _) }
    {
        // SAFETY: Forwards to original COM method.
        unsafe { o(self_, start, num, views) };
    }
}

unsafe extern "system" fn hk_cl_clear_uav_uint(
    self_: *mut ID3D12GraphicsCommandList,
    gpu: D3D12GpuDescriptorHandle,
    cpu: D3D12CpuDescriptorHandle,
    res: *mut c_void,
    values: *const [u32; 4],
    num_rects: u32,
    rects: *const D3D12Rect,
) {
    // SAFETY: Flush pending dispatches before UAV clear.
    unsafe { maybe_flush_pending(self_) };
    // SAFETY: `self_` is a live command list.
    if let Some(o) = unsafe { orig_fn::<FnClClearUavUint>(&T_CL_CLEAR_UAV_UINT, self_ as *mut _) } {
        // SAFETY: Passthrough to original COM method.
        unsafe { o(self_, gpu, cpu, res, values, num_rects, rects) };
    }
}

unsafe extern "system" fn hk_cl_clear_uav_float(
    self_: *mut ID3D12GraphicsCommandList,
    gpu: D3D12GpuDescriptorHandle,
    cpu: D3D12CpuDescriptorHandle,
    res: *mut c_void,
    values: *const [f32; 4],
    num_rects: u32,
    rects: *const D3D12Rect,
) {
    // SAFETY: Flush pending dispatches before UAV clear.
    unsafe { maybe_flush_pending(self_) };
    // SAFETY: `self_` is a live command list.
    if let Some(o) = unsafe { orig_fn::<FnClClearUavFloat>(&T_CL_CLEAR_UAV_FLOAT, self_ as *mut _) } {
        // SAFETY: Passthrough to original COM method.
        unsafe { o(self_, gpu, cpu, res, values, num_rects, rects) };
    }
}

unsafe extern "system" fn hk_cl_execute_indirect(
    self_: *mut ID3D12GraphicsCommandList,
    sig: *mut c_void,
    max_count: u32,
    arg_buf: *mut c_void,
    arg_off: u64,
    cnt_buf: *mut c_void,
    cnt_off: u64,
) {
    if !sig.is_null() {
        let mut outcome = mh_emu::ExecuteIndirectOutcome::NotMesh;
        let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            // SAFETY: Arguments match `ExecuteIndirect` contract; `self_` is a live hooked CL.
            outcome = unsafe {
                mh_emu::try_handle_execute_indirect_mesh(
                    self_,
                    sig,
                    max_count,
                    arg_buf as *mut ID3D12Resource,
                    arg_off,
                    cnt_buf as *mut ID3D12Resource,
                    cnt_off,
                    || make_emu_cl_ops(self_ as *mut c_void),
                )
            };
        }));
        match outcome {
            mh_emu::ExecuteIndirectOutcome::Emulated => {
                mh_emu::cache::capture_dispatch_mesh(max_count, 1, 1, true, true);
                return;
            }
            mh_emu::ExecuteIndirectOutcome::Failed => {
                mh_emu::cache::capture_dispatch_mesh(max_count, 1, 1, false, true);
                return; // Never invoke native ExecuteIndirect(DISPATCH_MESH) on non-mesh GPUs.
            }
            mh_emu::ExecuteIndirectOutcome::NotMesh => {}
        }
    }
    if track::any_emu_active() {
        // SAFETY: `self_` is a live hooked command list.
        let ops = unsafe { make_emu_cl_ops(self_ as *mut c_void) };
        // SAFETY: Restores game state if an emulated dispatch left emu state active.
        unsafe { mh_emu::flush_emu_state_if_active(self_, &ops) };
    }
    // SAFETY: `self_` is a live command list.
    if let Some(o) =
        unsafe { orig_fn::<FnClExecuteIndirect>(&T_CL_EXECUTE_INDIRECT, self_ as *mut _) }
    {
        // SAFETY: Non-mesh `ExecuteIndirect` forwarded to original COM method.
        unsafe { o(self_, sig, max_count, arg_buf, arg_off, cnt_buf, cnt_off) };
    }
}

unsafe extern "system" fn hk_cl_dispatch_mesh(
    self_: *mut ID3D12GraphicsCommandList6,
    x: u32,
    y: u32,
    z: u32,
) {
    // Never call native `DispatchMesh` with a stand-in PSO.
    let mut emulated = false;
    let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        // SAFETY: `self_` is a live hooked `ID3D12GraphicsCommandList6*`.
        let ops = unsafe { make_emu_cl_ops(self_ as *mut c_void) };
        // SAFETY: `self_` and `ops` are valid per contract.
        unsafe {
            emulated = mh_emu::handle_dispatch_mesh(self_, x, y, z, &ops);
        }
    }));
    mh_emu::cache::capture_dispatch_mesh(x, y, z, emulated, false);
}

// ---------------------------------------------------------------------------
// DeviceFactory & SDKConfiguration1 hooks
// ---------------------------------------------------------------------------
unsafe extern "system" fn hk_fac_create_device(
    self_: *mut ID3D12DeviceFactory,
    adapter: *mut IUnknown,
    fl: D3DFeatureLevel,
    riid: *const GUID,
    pp_dev: *mut *mut c_void,
) -> HRESULT {
    // SAFETY: `self_` is a live `ID3D12DeviceFactory`.
    let Some(o) = (unsafe { orig_fn::<FnFacCreateDevice>(&T_FAC_CREATE_DEVICE, self_ as *mut _) }) else {
        return E_FAIL;
    };
    // SAFETY: Forwards exact caller arguments to original method.
    let mut hr = unsafe { o(self_, adapter, fl, riid, pp_dev) };
    if hr < 0 && fl == D3D_FEATURE_LEVEL_12_2 {
        // SAFETY: Retry with feature level 12_1 if 12_2 is unavailable.
        let hr121 = unsafe { o(self_, adapter, D3D_FEATURE_LEVEL_12_1, riid, pp_dev) };
        if hr121 >= 0 {
            hr = hr121;
            set_spoof_12_2(true);
        }
    }
    if hr >= 0 && !pp_dev.is_null() {
        // SAFETY: Succeeded and `pp_dev` is non-null.
        let dev = unsafe { *pp_dev };
        if !dev.is_null() {
            // SAFETY: `dev` is the newly created device.
            unsafe { hook_device(dev) };
        }
    }
    hr
}

unsafe extern "system" fn hk_sdk_create_device_factory(
    self_: *mut ID3D12SDKConfiguration1,
    sdk_version: u32,
    sdk_path: *const u8,
    riid: *const GUID,
    pp_factory: *mut *mut c_void,
) -> HRESULT {
    // SAFETY: `self_` is a live `ID3D12SDKConfiguration1`.
    let Some(o) =
        (unsafe { orig_fn::<FnSdkCreateDeviceFactory>(&T_SDK_CREATE_DEVICE_FACTORY, self_ as *mut _) })
    else {
        return E_FAIL;
    };
    // SAFETY: Forwards exact caller arguments to original method.
    let hr = unsafe { o(self_, sdk_version, sdk_path, riid, pp_factory) };
    if hr >= 0 && !pp_factory.is_null() {
        // SAFETY: Succeeded and `pp_factory` is non-null.
        let fac = unsafe { *pp_factory };
        if !fac.is_null() {
            // SAFETY: `fac` is the newly created device factory.
            unsafe { hook_factory(fac) };
        }
    }
    hr
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::sync::atomic::AtomicUsize;
    use mh_d3d12_raw::types::{
        D3D12_COMMAND_LIST_TYPE_BUNDLE, D3D12_COMMAND_LIST_TYPE_COMPUTE,
        D3D12_COMMAND_LIST_TYPE_COPY, D3D12_COMMAND_LIST_TYPE_DIRECT,
    };

    #[test]
    fn create_command_list1_slot_contract_and_type_policy() {
        // Windows SDK 10.0.26100.0 `d3d12.h`: ID3D12Device4::CreateCommandList1 is slot 51.
        assert_eq!(slots::DEV_CREATE_COMMAND_LIST1, 51);
        // Every list type (DIRECT/COMPUTE/BUNDLE/COPY/VIDEO_*/future) is offered to
        // hook_command_list; graphics capability is decided by QueryInterface there.
        for typ in [
            D3D12_COMMAND_LIST_TYPE_DIRECT,
            D3D12_COMMAND_LIST_TYPE_BUNDLE,
            D3D12_COMMAND_LIST_TYPE_COMPUTE,
            D3D12_COMMAND_LIST_TYPE_COPY,
            4,
            5,
            6,
            u32::MAX,
        ] {
            assert!(
                should_hook_command_list(typ),
                "command list type {typ} must be offered to hook_command_list"
            );
        }
    }

    #[repr(C)]
    struct FakeComObject {
        vtbl: *const c_void,
    }

    static FAKE_QI_CALLS: AtomicUsize = AtomicUsize::new(0);

    unsafe extern "system" fn fake_query_interface(
        this: *mut IUnknown,
        _riid: *const GUID,
        ppv: *mut *mut c_void,
    ) -> HRESULT {
        FAKE_QI_CALLS.fetch_add(1, Ordering::Relaxed);
        if ppv.is_null() {
            return E_FAIL;
        }
        // SAFETY: Caller passed a writable out-pointer per the COM QueryInterface contract.
        unsafe { *ppv = this as *mut c_void };
        0
    }

    unsafe extern "system" fn fake_add_ref(_this: *mut IUnknown) -> u32 {
        2
    }

    unsafe extern "system" fn fake_release(_this: *mut IUnknown) -> u32 {
        1
    }

    unsafe extern "system" fn fake_unused_slot() {}

    #[test]
    fn hook_command_list_installs_every_graphics_cl_hook() {
        const SLOT_COUNT: usize = 80;
        // Leak the fake vtable: SlotTab caches raw vtable addresses for the process lifetime.
        let vtbl: &'static mut [*mut c_void; SLOT_COUNT] =
            Box::leak(Box::new([fake_unused_slot as *const () as *mut c_void; SLOT_COUNT]));
        vtbl[0] = fake_query_interface as *const () as *mut c_void;
        vtbl[1] = fake_add_ref as *const () as *mut c_void;
        vtbl[2] = fake_release as *const () as *mut c_void;

        let mut obj = FakeComObject {
            vtbl: vtbl.as_ptr() as *const c_void,
        };
        // SAFETY: `obj` is a live COM-like object with an 80-slot writable vtable; only our
        // fake QueryInterface/AddRef/Release implementations are invoked during hooking.
        unsafe { hook_command_list(&mut obj as *mut FakeComObject as *mut c_void) };

        let hook_of = |f: *const ()| f as *mut c_void;
        assert_eq!(
            vtbl[slots::UNKNOWN_RELEASE],
            hook_of(hk_cl_release as *const ())
        );
        assert_eq!(vtbl[slots::CL_CLOSE], hook_of(hk_cl_close as *const ()));
        assert_eq!(vtbl[slots::CL_RESET], hook_of(hk_cl_reset as *const ()));
        assert_eq!(
            vtbl[slots::CL_CLEAR_STATE],
            hook_of(hk_cl_clear_state as *const ())
        );
        assert_eq!(
            vtbl[slots::CL_SET_PIPELINE_STATE],
            hook_of(hk_cl_set_pipeline_state as *const ())
        );
        assert_eq!(
            vtbl[slots::CL_EXECUTE_BUNDLE],
            hook_of(hk_cl_execute_bundle as *const ())
        );
        assert_eq!(
            vtbl[slots::CL_EXECUTE_INDIRECT],
            hook_of(hk_cl_execute_indirect as *const ())
        );
        assert_eq!(
            vtbl[slots::CL_BEGIN_RENDER_PASS],
            hook_of(hk_cl_begin_render_pass as *const ())
        );
        assert_eq!(
            vtbl[slots::CL_END_RENDER_PASS],
            hook_of(hk_cl_end_render_pass as *const ())
        );
        assert_eq!(
            vtbl[slots::CL_DISPATCH_MESH],
            hook_of(hk_cl_dispatch_mesh as *const ())
        );
        assert!(FAKE_QI_CALLS.load(Ordering::Relaxed) >= 1);
    }

    #[test]
    fn host_blob_retry_only_triggers_on_original_failure() {
        let e_fail: HRESULT = 0x8000_4005u32 as i32;
        assert!(should_retry_with_host_blob(e_fail, 64));
        assert!(!should_retry_with_host_blob(0, 64));
        assert!(!should_retry_with_host_blob(e_fail, 0));
    }

    #[test]
    fn aux_variant_plan_only_requests_for_gfx_rewrite() {
        let none = aux_variant_plan(None);
        assert_eq!(none, AuxVariantPlan::default());

        let default_rw = RootSigRewrite::default();
        assert_eq!(
            aux_variant_plan(Some(&default_rw)),
            AuxVariantPlan::default()
        );

        let mut rw = RootSigRewrite {
            rewrite_gfx: true,
            gfx_blob: vec![1, 2, 3],
            ..RootSigRewrite::default()
        };
        let gfx_only = aux_variant_plan(Some(&rw));
        assert!(gfx_only.gfx);
        assert!(!gfx_only.compute);

        rw.compute_blob = vec![4, 5];
        let both = aux_variant_plan(Some(&rw));
        assert!(both.gfx);
        assert!(both.compute);

        rw.gfx_blob.clear();
        assert_eq!(
            aux_variant_plan(Some(&rw)),
            AuxVariantPlan::default(),
            "empty gfx_blob must disable auxiliary creation"
        );
    }
}
