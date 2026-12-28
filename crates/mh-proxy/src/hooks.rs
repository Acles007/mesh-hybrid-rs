//! COM vtable hooks for `ID3D12Device*`, `ID3D12GraphicsCommandList*`,
//! `ID3D12CommandQueue`, `ID3D12PipelineLibrary*`, `ID3D12DeviceFactory`, and
//! `ID3D12SDKConfiguration1`.
//!
//! Fase 3A runs in passthrough mode (plus `CheckFeatureSupport` Mesh Shader
//! Tier 1 / SM 6.5 / FL 12_2 capability reporting and `12_2 -> 12_1` fallback)
//! so `mh-emu` can be wired cleanly in Fase 3B without changing the hook table.

use core::cell::Cell;
use core::ffi::c_void;
use core::mem::size_of;
use core::ptr;
use core::sync::atomic::{AtomicBool, AtomicPtr, AtomicU64, AtomicU8, Ordering};
use std::collections::HashMap;
use std::sync::{Mutex, RwLock};

use mh_d3d12_raw::guids::{
    IID_ID3D12_COMMAND_LIST, IID_ID3D12_DEVICE_CHILD, IID_ID3D12_OBJECT,
    IID_ID3D12_COMMAND_QUEUE, IID_ID3D12_DEVICE, IID_ID3D12_DEVICE1, IID_ID3D12_DEVICE10,
    IID_ID3D12_DEVICE11, IID_ID3D12_DEVICE12, IID_ID3D12_DEVICE13, IID_ID3D12_DEVICE14,
    IID_ID3D12_DEVICE15, IID_ID3D12_DEVICE16, IID_ID3D12_DEVICE17,
    IID_ID3D12_DEVICE2, IID_ID3D12_DEVICE4, IID_ID3D12_DEVICE8, IID_ID3D12_DEVICE9,
    IID_ID3D12_DEVICE_FACTORY, IID_ID3D12_GRAPHICS_COMMAND_LIST,
    IID_ID3D12_GRAPHICS_COMMAND_LIST10, IID_ID3D12_GRAPHICS_COMMAND_LIST4,
    IID_ID3D12_GRAPHICS_COMMAND_LIST6, IID_ID3D12_GRAPHICS_COMMAND_LIST7,
    IID_ID3D12_GRAPHICS_COMMAND_LIST8, IID_ID3D12_GRAPHICS_COMMAND_LIST9,
    IID_ID3D12_PIPELINE_LIBRARY, IID_ID3D12_PIPELINE_LIBRARY1,
    IID_ID3D12_RESOURCE, IID_ID3D12_ROOT_SIGNATURE, IID_ID3D12_SDK_CONFIGURATION1, IID_IUNKNOWN,
};
use mh_d3d12_raw::types::{
    D3D12BarrierGroup, D3D12BarrierType, D3D12BufferBarrier, D3D12CommandListFlags,
    D3D12CommandListType, D3D12CommandQueueDesc, D3D12CommandSignatureDesc,
    D3D12ComputePipelineStateDesc, D3D12CpuDescriptorHandle, D3D12DescriptorHeapDesc,
    D3D12Feature, D3D12FeatureDataD3D12Options4, D3D12FeatureDataD3D12Options7,
    D3D12FeatureDataFeatureLevels, D3D12FeatureDataShaderModel, D3D12GlobalBarrier,
    D3D12GpuDescriptorHandle, D3D12GpuVirtualAddress, D3D12HeapDesc, D3D12HeapFlags,
    D3D12HeapProperties, D3D12HeapType, D3D12IndexBufferView, D3D12IndirectArgumentDesc,
    D3D12MeshShaderTier, D3D12PipelineStateStreamDesc, D3D12PrimitiveTopology, D3D12Rect,
    D3D12ResourceBarrier, D3D12ResourceDesc, D3D12ResourceDesc1, D3D12ResourceFlags,
    D3D12ResourceStates, D3D12VertexBufferView, D3DFeatureLevel,
    D3D12_FEATURE_D3D12_OPTIONS4, D3D12_FEATURE_D3D12_OPTIONS7,
    D3D12_FEATURE_FEATURE_LEVELS, D3D12_FEATURE_MESH_SHADER_TIER_SENTINEL,
    D3D12_FEATURE_SHADER_MODEL, D3D12_HEAP_FLAG_NONE, D3D12_HEAP_TYPE_DEFAULT,
    D3D12_HEAP_TYPE_UPLOAD, D3D12_INDIRECT_ARGUMENT_TYPE_DISPATCH,
    D3D12_INDIRECT_ARGUMENT_TYPE_DISPATCH_MESH, D3D12_MESH_SHADER_TIER_1,
    D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_MS, D3D12_RESOURCE_DIMENSION_BUFFER,
    D3D12_TEXTURE_LAYOUT_ROW_MAJOR, D3D12_BARRIER_ACCESS_COPY_DEST,
    D3D12_BARRIER_ACCESS_DEPTH_STENCIL_WRITE, D3D12_BARRIER_ACCESS_RENDER_TARGET,
    D3D12_BARRIER_ACCESS_RESOLVE_DEST, D3D12_BARRIER_ACCESS_STREAM_OUTPUT,
    D3D12_BARRIER_ACCESS_UNORDERED_ACCESS, D3D12_BARRIER_ACCESS_VIDEO_DECODE_WRITE,
    D3D12_BARRIER_ACCESS_VIDEO_ENCODE_WRITE, D3D12_BARRIER_ACCESS_VIDEO_PROCESS_WRITE,
    D3D12_BARRIER_ACCESS_RAYTRACING_ACCELERATION_STRUCTURE_WRITE,
    D3D12_BARRIER_TYPE_BUFFER, D3D12_COMMAND_LIST_TYPE_BUNDLE,
    D3D12_COMMAND_LIST_TYPE_COMPUTE, D3D12_COMMAND_LIST_TYPE_DIRECT, D3D12_BARRIER_TYPE_GLOBAL,
    D3D_FEATURE_LEVEL_12_1, D3D_FEATURE_LEVEL_12_2, D3D_SHADER_MODEL_6_5, E_FAIL,
    E_NOINTERFACE,
};
use mh_d3d12_raw::vtables::{
    slots, ID3D12CommandList, ID3D12CommandQueue, ID3D12Device, ID3D12Device1, ID3D12Device2,
    ID3D12Device4, ID3D12Device8, ID3D12Device9, ID3D12DeviceFactory, ID3D12GraphicsCommandList,
    ID3D12GraphicsCommandList4, ID3D12GraphicsCommandList6, ID3D12GraphicsCommandList7,
    ID3D12Heap, ID3D12PipelineLibrary, ID3D12PipelineLibrary1, ID3D12Resource, ID3D12RootSignature,
    ID3D12SDKConfiguration1, IUnknown,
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
static T_CL_BARRIER: SlotTab = SlotTab::new();
static T_CL_RELEASE: SlotTab = SlotTab::new();
static T_CL_QUERY_INTERFACE: SlotTab = SlotTab::new();

static T_RES_RELEASE: SlotTab = SlotTab::new();

static T_FAC_CREATE_DEVICE: SlotTab = SlotTab::new();
static T_SDK_CREATE_DEVICE_FACTORY: SlotTab = SlotTab::new();

static T_DEV_QUERY_INTERFACE: SlotTab = SlotTab::new();
static T_DEV_RELEASE: SlotTab = SlotTab::new();

/// Opt-in command-list hook trace state: 0 = unresolved, 1 = off, 2 = on.
static TRACE_CL_STATE: AtomicU8 = AtomicU8::new(0);

thread_local! {
    /// Reentrancy guard for the hooked `IUnknown::QueryInterface` of command lists.
    static CL_QI_GUARD: Cell<bool> = const { Cell::new(false) };
    /// Reentrancy guard for the hooked `IUnknown::QueryInterface` of devices.
    static DEV_QI_GUARD: Cell<bool> = const { Cell::new(false) };
}

/// Restores a thread-local boolean guard on drop (panic-safe reentrancy guard).
struct ThreadGuard {
    key: &'static std::thread::LocalKey<Cell<bool>>,
    prev: bool,
}

impl ThreadGuard {
    #[inline]
    fn enter(key: &'static std::thread::LocalKey<Cell<bool>>) -> Self {
        let prev = key.with(|c| c.replace(true));
        Self { key, prev }
    }
}

impl Drop for ThreadGuard {
    #[inline]
    fn drop(&mut self) {
        let prev = self.prev;
        self.key.with(|c| c.set(prev));
    }
}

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

#[inline]
unsafe fn vtable_ptr(obj: *mut c_void) -> usize {
    if obj.is_null() {
        return 0;
    }
    // SAFETY: Caller guarantees `obj` is a live COM interface pointer whose first word is its vtable.
    unsafe { *(obj as *const *const c_void) as usize }
}

#[inline]
fn trace_cl_enabled() -> bool {
    match TRACE_CL_STATE.load(Ordering::Acquire) {
        1 => false,
        2 => true,
        _ => {
            let on = std::env::var("MESH_HYBRID_TRACE_CL")
                .map(|v| v == "1")
                .unwrap_or(false);
            TRACE_CL_STATE.store(if on { 2 } else { 1 }, Ordering::Release);
            on
        }
    }
}

/// Formats one `cl_trace` JSON line. `cl_type` is used for the command-list
/// type so the `"type"` object discriminator stays unique (`"cl_trace"`).
#[allow(clippy::too_many_arguments)]
fn cl_trace_line(
    event: &str,
    cl: usize,
    vtable_before: usize,
    vtable_after: usize,
    typ: u32,
    has_list6: bool,
    has_list7: bool,
    hooked: bool,
) -> String {
    format!(
        r#"{{"type":"cl_trace","event":"{event}","cl":"0x{cl:x}","vtable_before":"0x{vtable_before:x}","vtable_after":"0x{vtable_after:x}","cl_type":{typ},"has_list6":{has_list6},"has_list7":{has_list7},"hooked":{hooked}}}"#
    )
}

/// Appends one compact `{"type":"cl_trace",...}` line to the log directory's
/// `capture.jsonl`. Zero-cost when `MESH_HYBRID_TRACE_CL` is not `1`.
#[allow(clippy::too_many_arguments)]
fn emit_cl_trace(
    event: &str,
    cl: usize,
    vtable_before: usize,
    vtable_after: usize,
    typ: u32,
    has_list6: bool,
    has_list7: bool,
    hooked: bool,
) {
    if !trace_cl_enabled() {
        return;
    }
    let line = cl_trace_line(
        event,
        cl,
        vtable_before,
        vtable_after,
        typ,
        has_list6,
        has_list7,
        hooked,
    );
    mh_emu::cache::write_capture_line(&line);
}

/// Runs a `QueryInterface` call with the CL QI post-hook disabled (prevents recursion).
///
/// # Safety
/// `obj` must be null or a live COM interface pointer.
unsafe fn cl_qi_guarded(obj: *mut c_void, iid: &GUID) -> *mut c_void {
    let _guard = ThreadGuard::enter(&CL_QI_GUARD);
    // SAFETY: Caller guarantees `obj` is a live COM interface pointer.
    unsafe { qi_raw(obj, iid) }
}

/// Returns `(has_list6, has_list7, current_vtable_fully_hooked)` for tracing.
///
/// # Safety
/// `cl` must be null or a live COM command-list pointer.
unsafe fn cl_trace_flags(cl: *mut c_void) -> (bool, bool, bool) {
    // SAFETY: Caller guarantees `cl` is a live COM command list.
    let q6 = unsafe { cl_qi_guarded(cl, &IID_ID3D12_GRAPHICS_COMMAND_LIST6) };
    let has_list6 = !q6.is_null();
    if has_list6 {
        // SAFETY: `q6` is an owned temporary reference returned by QueryInterface.
        unsafe { release_raw(q6) };
    }
    // SAFETY: Caller guarantees `cl` is a live COM command list.
    let q7 = unsafe { cl_qi_guarded(cl, &IID_ID3D12_GRAPHICS_COMMAND_LIST7) };
    let has_list7 = !q7.is_null();
    if has_list7 {
        // SAFETY: `q7` is an owned temporary reference returned by QueryInterface.
        unsafe { release_raw(q7) };
    }
    // SAFETY: Caller guarantees `cl` is a live COM command list.
    let hooked = unsafe { cl_core_hooks_installed(cl) };
    (has_list6, has_list7, hooked)
}

/// Reads `ID3D12CommandList::GetType` (slot 8) for trace output.
///
/// # Safety
/// `cl` must be null or a live COM command-list pointer.
unsafe fn cl_get_type(cl: *mut c_void) -> u32 {
    if cl.is_null() {
        return u32::MAX;
    }
    let cli = cl as *mut ID3D12CommandList;
    // SAFETY: `cl` is a live `ID3D12CommandList*`; its vtable starts with a valid `ID3D12CommandListVtbl`.
    let vtbl = unsafe { (*cli).vtbl };
    if vtbl.is_null() {
        return u32::MAX;
    }
    // SAFETY: `vtbl` is a valid `ID3D12CommandListVtbl` and `cli` is live.
    unsafe { ((*vtbl).get_type)(cli as *mut c_void) }
}

#[inline]
fn cl_type_expects_graphics_qi(typ: u32) -> bool {
    typ == D3D12_COMMAND_LIST_TYPE_DIRECT
        || typ == D3D12_COMMAND_LIST_TYPE_BUNDLE
        || typ == D3D12_COMMAND_LIST_TYPE_COMPUTE
}

/// True when the direct command-list vtable already carries our core hooks.
/// Safe to call on COPY/VIDEO lists too: graphics-only slots are read only after
/// a positive `QueryInterface(IID_ID3D12GraphicsCommandList)`.
///
/// # Safety
/// `cl` must be null or a live COM command-list pointer.
unsafe fn cl_core_hooks_installed(cl: *mut c_void) -> bool {
    if cl.is_null() {
        return false;
    }
    // SAFETY: `cl` is a live COM interface pointer starting with a vtable pointer.
    let vt_addr = unsafe { vtable_ptr(cl) };
    if vt_addr == 0 {
        return false;
    }
    let vt = vt_addr as *const *mut c_void;
    // SAFETY: Every COM vtable has at least the 3 `IUnknownVtbl` slots.
    let (slot_qi, slot_release) = unsafe { (*vt.add(0), *vt.add(2)) };
    if slot_qi != hk_cl_query_interface as *const () as *mut c_void
        || slot_release != hk_cl_release as *const () as *mut c_void
    {
        return false;
    }
    // SAFETY: `cl` is a live command list; QueryInterface with the QI post-hook guarded.
    let g = unsafe { cl_qi_guarded(cl, &IID_ID3D12_GRAPHICS_COMMAND_LIST) };
    if g.is_null() {
        // Do not treat a failed QI on a graphics-capable list (DIRECT/BUNDLE/
        // COMPUTE) as "non-graphics": that would hide broken hooks and mask
        // E_FAIL returns. Only COPY/VIDEO/unknown types legitimately have no
        // ID3D12GraphicsCommandList interface and keep just IUnknown hooks.
        // SAFETY: `cl` is a live command list; `cl_get_type` reads slot 8.
        let typ = unsafe { cl_get_type(cl) };
        return !cl_type_expects_graphics_qi(typ);
    }
    // SAFETY: `g` is an owned temporary reference returned by QueryInterface.
    unsafe { release_raw(g) };
    // SAFETY: A graphics command list vtable has at least 60 slots (0..=59).
    let (slot_close, slot_exec_indirect) = unsafe {
        (
            *vt.add(slots::CL_CLOSE),
            *vt.add(slots::CL_EXECUTE_INDIRECT),
        )
    };
    slot_close == hk_cl_close as *const () as *mut c_void
        && slot_exec_indirect == hk_cl_execute_indirect as *const () as *mut c_void
}

/// True when the direct device vtable carries the core QueryInterface/CreateCommandList hooks.
///
/// # Safety
/// `dev` must be null or a live `ID3D12Device*`-compatible interface pointer.
unsafe fn device_direct_hooks_installed(dev: *mut c_void) -> bool {
    if dev.is_null() {
        return false;
    }
    // SAFETY: `dev` is a live device interface starting with a vtable pointer.
    let vt_addr = unsafe { vtable_ptr(dev) };
    if vt_addr == 0 {
        return false;
    }
    let vt = vt_addr as *const *mut c_void;
    // SAFETY: Every `ID3D12DeviceN` vtable has at least IUnknown (slot 0) and
    // `CreateCommandList` (slot 12).
    let (slot_qi, slot_ccl) = unsafe { (*vt.add(0), *vt.add(slots::DEV_CREATE_COMMAND_LIST)) };
    slot_qi == hk_dev_query_interface as *const () as *mut c_void
        && slot_ccl == hk_dev_create_command_list as *const () as *mut c_void
}

/// Re-arms hooks on a list about to be submitted to a queue if D3D12Core swapped
/// its vtable (e.g. after `Reset`/`Close` state transitions).
///
/// # Safety
/// `cl` must be null or a live COM command-list pointer.
unsafe fn ensure_command_list_hooked(cl: *mut c_void) {
    // SAFETY: Caller guarantees `cl` is null or a live command list.
    if !unsafe { cl_core_hooks_installed(cl) } {
        // SAFETY: `cl` is null or a live COM command-list pointer.
        unsafe { hook_command_list(cl) };
    }
}

// ---------------------------------------------------------------------------
// Command-list vtable ownership helpers
// ---------------------------------------------------------------------------

const PRIVATE_VT_MAX_SLOTS: usize = 96;
/// Enough slots for `ID3D12VideoEncodeCommandList` (25) and `ID3D12CommandList` (9).
const NON_GRAPHICS_CL_VTABLE_SLOTS: usize = 32;
const CL_VTBL_SLOTS_BASE_GFX: usize = 60;
const CL_VTBL_SLOTS_LIST4: usize = 77;
const CL_VTBL_SLOTS_LIST6: usize = 80;
const CL_VTBL_SLOTS_LIST7: usize = 81;
const CL_VTBL_SLOTS_LIST8: usize = 82;
const CL_VTBL_SLOTS_LIST9: usize = 84;
const CL_VTBL_SLOTS_LIST10: usize = 86;

#[derive(Clone, Copy)]
struct PrivateClVtable {
    obj: usize,
    source: usize,
    buf: usize,
    len: usize,
}

/// Per-object private copies of shared module-image CL vtables. D3D12Core
/// templates (image `.rdata`/`.data`) must never be patched with state-dependent
/// hooks because future per-instance heap copies inherit the hook without a way
/// to recover their own original function pointer.
static PRIVATE_CL_VTABLES: Mutex<Vec<PrivateClVtable>> = Mutex::new(Vec::new());
/// Last known per-instance heap vtable (`MEM_PRIVATE`) per command list so a
/// final `Release` can unregister it even after Reset/Close vtable swaps.
static CL_HEAP_VTABLES: Mutex<Vec<(usize, usize)>> = Mutex::new(Vec::new());

/// Number of leading pointer-sized slots at `addr` that lie in committed,
/// readable memory. Bounds copies from image vtables so sizing a private copy
/// can never touch an unmapped page past a section boundary.
fn readable_prefix_slots(addr: usize, max_slots: usize) -> usize {
    use windows_sys::Win32::System::Memory::{
        VirtualQuery, MEMORY_BASIC_INFORMATION, MEM_COMMIT, PAGE_GUARD, PAGE_NOACCESS,
    };
    let mut copied = 0usize;
    while copied < max_slots {
        let cur = addr.wrapping_add(copied * size_of::<usize>());
        let mut mbi = MEMORY_BASIC_INFORMATION::default();
        // SAFETY: `mbi` is a valid writable `MEMORY_BASIC_INFORMATION`; VirtualQuery
        // only inspects address metadata and never dereferences `cur`.
        let q = unsafe {
            VirtualQuery(
                cur as *const c_void,
                &mut mbi,
                size_of::<MEMORY_BASIC_INFORMATION>(),
            )
        };
        if q != size_of::<MEMORY_BASIC_INFORMATION>()
            || mbi.State != MEM_COMMIT
            || (mbi.Protect & (PAGE_GUARD | PAGE_NOACCESS)) != 0
        {
            break;
        }
        let base = mbi.BaseAddress as usize;
        let end = base.saturating_add(mbi.RegionSize);
        if end <= cur {
            break;
        }
        let avail = (end - cur) / size_of::<usize>();
        if avail == 0 {
            break;
        }
        copied += avail.min(max_slots - copied);
    }
    copied
}

#[inline]
fn lock_ignore_poison<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    match m.lock() {
        Ok(g) => g,
        Err(p) => p.into_inner(),
    }
}

fn is_private_cl_vtable(vt: usize) -> bool {
    if vt == 0 {
        return false;
    }
    let g = lock_ignore_poison(&PRIVATE_CL_VTABLES);
    g.iter().any(|e| e.buf == vt)
}

unsafe fn free_private_cl_vtable_entry(entry: PrivateClVtable) {
    unregister_cl_vtable(entry.buf);
    // SAFETY: `entry.buf` was allocated as `Box<[usize; PRIVATE_VT_MAX_SLOTS]>`
    // and is no longer referenced by any live COM object.
    unsafe {
        drop(Box::from_raw(
            entry.buf as *mut [usize; PRIVATE_VT_MAX_SLOTS],
        ));
    }
}

/// Ensures `obj`'s vtable is a private heap copy when the runtime points it at
/// a shared module-image template. Per-instance heap vtables (`MEM_PRIVATE`) are
/// left in place and patched with exact per-vtable dynamic originals.
///
/// Returns the effective vtable address.
///
/// # Safety
/// `obj` must be null or a live COM interface pointer starting with a vtable pointer.
unsafe fn ensure_private_cl_vtable(obj: *mut c_void, min_slots: usize) -> usize {
    if obj.is_null() {
        return 0;
    }
    // SAFETY: Caller guarantees `obj` is a live COM interface starting with its vtable pointer.
    let vt = unsafe { vtable_ptr(obj) };
    if vt == 0 {
        return 0;
    }
    let target = min_slots.clamp(1, PRIVATE_VT_MAX_SLOTS);
    let mut old_entry: Option<PrivateClVtable> = None;
    let effective = {
        let mut g = lock_ignore_poison(&PRIVATE_CL_VTABLES);
        if let Some(e) = g.iter_mut().find(|e| e.buf == vt) {
            if e.len < target {
                let copy_slots = readable_prefix_slots(e.source, target);
                if copy_slots > e.len {
                    // SAFETY: `e.source` has `copy_slots` readable slots and
                    // `e.buf` is our allocation of `PRIVATE_VT_MAX_SLOTS` entries.
                    unsafe {
                        let src = e.source as *const usize;
                        let dst = e.buf as *mut usize;
                        for i in e.len..copy_slots {
                            *dst.add(i) = *src.add(i);
                        }
                    }
                }
                e.len = target;
            }
            vt
        } else if !crate::slottab::is_image_page(vt as *const c_void) {
            // Per-instance heap vtable: keep it (state swaps happen in place and
            // D3D12Core may rely on this exact pointer) and patch exact originals.
            vt
        } else {
            if let Some(pos) = g.iter().position(|e| e.obj == obj as usize) {
                old_entry = Some(g.remove(pos));
            }
            let buf = Box::into_raw(Box::new([0usize; PRIVATE_VT_MAX_SLOTS])) as usize;
            let copy_slots = readable_prefix_slots(vt, target);
            // SAFETY: `vt` has `copy_slots` readable slots in committed memory;
            // `buf` is a fresh allocation of `PRIVATE_VT_MAX_SLOTS` zeroed entries.
            unsafe {
                let src = vt as *const usize;
                let dst = buf as *mut usize;
                for i in 0..copy_slots {
                    *dst.add(i) = *src.add(i);
                }
            }
            g.push(PrivateClVtable {
                obj: obj as usize,
                source: vt,
                buf,
                len: target,
            });
            // SAFETY: `obj` is a live COM interface whose first word is an aligned
            // vtable pointer; publishing the private copy before hooking its slots.
            unsafe {
                (*(obj as *const AtomicPtr<c_void>))
                    .store(buf as *mut c_void, Ordering::Release);
            }
            buf
        }
    };
    if let Some(entry) = old_entry {
        // SAFETY: `entry.buf` is replaced and no longer referenced by `obj`.
        unsafe { free_private_cl_vtable_entry(entry) };
    }
    effective
}

fn cleanup_private_cl_vtable(obj: usize) {
    let entry = {
        let mut g = lock_ignore_poison(&PRIVATE_CL_VTABLES);
        g.iter()
            .position(|e| e.obj == obj)
            .map(|pos| g.remove(pos))
    };
    if let Some(entry) = entry {
        // SAFETY: Called after the final COM `Release` (object destroyed).
        unsafe { free_private_cl_vtable_entry(entry) };
    }
}

fn record_cl_heap_vtable(cl: usize, vt: usize) {
    if cl == 0 || vt == 0 {
        return;
    }
    if crate::slottab::is_image_page(vt as *const c_void) {
        return;
    }
    if is_private_cl_vtable(vt) {
        return;
    }
    let old = {
        let mut g = lock_ignore_poison(&CL_HEAP_VTABLES);
        if let Some(entry) = g.iter_mut().find(|(c, _)| *c == cl) {
            if entry.1 == vt {
                return;
            }
            let old = entry.1;
            entry.1 = vt;
            Some(old)
        } else {
            g.push((cl, vt));
            None
        }
    };
    if let Some(old_vt) = old {
        if old_vt != 0 {
            unregister_cl_vtable(old_vt);
        }
    }
}

fn cleanup_cl_heap_vtable(cl: usize) {
    let old = {
        let mut g = lock_ignore_poison(&CL_HEAP_VTABLES);
        g.iter()
            .position(|(c, _)| *c == cl)
            .map(|pos| g.remove(pos).1)
    };
    if let Some(vt) = old {
        if vt != 0 {
            unregister_cl_vtable(vt);
        }
    }
}

/// Removes any per-vtable dynamic original overrides for `vt` from every
/// command-list [`SlotTab`]. Called when a command list's `Release` drops the
/// final reference (its per-instance heap vtable may be reused).
fn unregister_cl_vtable(vt: usize) {
    if vt == 0 {
        return;
    }
    let tabs: [&SlotTab; 37] = [
        &T_CL_CLOSE,
        &T_CL_RESET,
        &T_CL_CLEAR_STATE,
        &T_CL_DRAW_INSTANCED,
        &T_CL_DRAW_INDEXED_INSTANCED,
        &T_CL_DISPATCH,
        &T_CL_COPY_BUFFER_REGION,
        &T_CL_COPY_TEXTURE_REGION,
        &T_CL_COPY_RESOURCE,
        &T_CL_RESOLVE_SUBRESOURCE,
        &T_CL_IA_SET_PRIMITIVE_TOPOLOGY,
        &T_CL_RS_SET_VIEWPORTS,
        &T_CL_RS_SET_SCISSOR_RECTS,
        &T_CL_OM_SET_BLEND_FACTOR,
        &T_CL_OM_SET_STENCIL_REF,
        &T_CL_SET_PIPELINE_STATE,
        &T_CL_RESOURCE_BARRIER,
        &T_CL_EXECUTE_BUNDLE,
        &T_CL_SET_DESCRIPTOR_HEAPS,
        &T_CL_SET_COMPUTE_RS,
        &T_CL_SET_GRAPHICS_RS,
        &T_CL_IA_SET_INDEX_BUFFER,
        &T_CL_IA_SET_VERTEX_BUFFERS,
        &T_CL_OM_SET_RENDER_TARGETS,
        &T_CL_CLEAR_DSV,
        &T_CL_CLEAR_RTV,
        &T_CL_CLEAR_UAV_UINT,
        &T_CL_CLEAR_UAV_FLOAT,
        &T_CL_DISCARD_RESOURCE,
        &T_CL_BEGIN_QUERY,
        &T_CL_END_QUERY,
        &T_CL_RESOLVE_QUERY_DATA,
        &T_CL_SET_PREDICATION,
        &T_CL_EXECUTE_INDIRECT,
        &T_CL_BEGIN_RENDER_PASS,
        &T_CL_END_RENDER_PASS,
        &T_CL_DISPATCH_MESH,
    ];
    for tab in tabs {
        tab.unregister_vtable(vt);
    }
    // Remaining command-list tables: Barrier/Release/QueryInterface + 12 root setters.
    for tab in [
        &T_CL_BARRIER,
        &T_CL_RELEASE,
        &T_CL_QUERY_INTERFACE,
    ] {
        tab.unregister_vtable(vt);
    }
    for tab in &T_CL_SET_ROOT {
        tab.unregister_vtable(vt);
    }
}

/// Returns false for IUnknown/base D3D12 interfaces whose vtables may not have
/// the full graphics command-list slot range. Every other successful QI from a
/// command list is a (current or future) `ID3D12GraphicsCommandListN`.
fn riid_is_hookable_cl_qi(iid: &GUID) -> bool {
    use mh_d3d12_raw::guids::guid_eq;
    !(guid_eq(iid, &IID_IUNKNOWN)
        || guid_eq(iid, &IID_ID3D12_OBJECT)
        || guid_eq(iid, &IID_ID3D12_DEVICE_CHILD)
        || guid_eq(iid, &IID_ID3D12_COMMAND_LIST))
}

/// Accepts ONLY `ID3D12Device` (`Device0`) and `ID3D12Device1..17` IIDs.
/// Any other successful QI on a device (DXGI adapters, debug/removal data,
/// subobjects, etc.) must NOT have its vtable patched as a device vtable.
fn riid_is_device_qi(iid: &GUID) -> bool {
    use mh_d3d12_raw::guids::guid_eq;
    guid_eq(iid, &IID_ID3D12_DEVICE)
        || guid_eq(iid, &IID_ID3D12_DEVICE1)
        || guid_eq(iid, &IID_ID3D12_DEVICE2)
        || guid_eq(iid, &mh_d3d12_raw::guids::IID_ID3D12_DEVICE3)
        || guid_eq(iid, &IID_ID3D12_DEVICE4)
        || guid_eq(iid, &mh_d3d12_raw::guids::IID_ID3D12_DEVICE5)
        || guid_eq(iid, &mh_d3d12_raw::guids::IID_ID3D12_DEVICE6)
        || guid_eq(iid, &mh_d3d12_raw::guids::IID_ID3D12_DEVICE7)
        || guid_eq(iid, &IID_ID3D12_DEVICE8)
        || guid_eq(iid, &IID_ID3D12_DEVICE9)
        || guid_eq(iid, &IID_ID3D12_DEVICE10)
        || guid_eq(iid, &IID_ID3D12_DEVICE11)
        || guid_eq(iid, &IID_ID3D12_DEVICE12)
        || guid_eq(iid, &IID_ID3D12_DEVICE13)
        || guid_eq(iid, &IID_ID3D12_DEVICE14)
        || guid_eq(iid, &IID_ID3D12_DEVICE15)
        || guid_eq(iid, &IID_ID3D12_DEVICE16)
        || guid_eq(iid, &IID_ID3D12_DEVICE17)
}

// Enhanced-barrier access bits that can mutate resource contents (write/UAV/etc.).
const BARRIER_ACCESS_WRITE_MASK: u32 = D3D12_BARRIER_ACCESS_RENDER_TARGET
    | D3D12_BARRIER_ACCESS_UNORDERED_ACCESS
    | D3D12_BARRIER_ACCESS_DEPTH_STENCIL_WRITE
    | D3D12_BARRIER_ACCESS_STREAM_OUTPUT
    | D3D12_BARRIER_ACCESS_COPY_DEST
    | D3D12_BARRIER_ACCESS_RESOLVE_DEST
    | D3D12_BARRIER_ACCESS_RAYTRACING_ACCELERATION_STRUCTURE_WRITE
    | D3D12_BARRIER_ACCESS_VIDEO_DECODE_WRITE
    | D3D12_BARRIER_ACCESS_VIDEO_PROCESS_WRITE
    | D3D12_BARRIER_ACCESS_VIDEO_ENCODE_WRITE;

#[inline]
fn barrier_access_has_write(access: u32) -> bool {
    (access & BARRIER_ACCESS_WRITE_MASK) != 0
}

/// Scans `D3D12_BARRIER_GROUP` entries and reports topology-cache mutations:
/// - `on_global()` for any GLOBAL barrier group with a write/UAV `AccessAfter`
/// - `on_resource(pResource)` for BUFFER barriers referencing a resource
///
/// # Safety
/// `groups` must be null or point to `num` readable `D3D12_BARRIER_GROUP`
/// entries; each non-null group `p*Barriers` array must contain `NumBarriers`
/// readable entries per the D3D12 Enhanced Barriers contract.
unsafe fn scan_barrier_groups(
    groups: *const D3D12BarrierGroup,
    num: u32,
    mut on_global: impl FnMut(),
    mut on_resource: impl FnMut(usize),
) {
    if groups.is_null() || num == 0 {
        return;
    }
    // SAFETY: Caller guarantees `groups` points to `num` readable barrier groups.
    let gs: &[D3D12BarrierGroup] = unsafe { core::slice::from_raw_parts(groups, num as usize) };
    for g in gs {
        let typ: D3D12BarrierType = g.typ;
        match typ {
            D3D12_BARRIER_TYPE_GLOBAL => {
                if g.num_barriers == 0 {
                    continue;
                }
                // SAFETY: GLOBAL group selects the `pGlobalBarriers` union member.
                let ptr = unsafe { g.barriers.p_global_barriers };
                if ptr.is_null() {
                    continue;
                }
                // SAFETY: D3D12 guarantees `NumBarriers` readable global barriers.
                let bars: &[D3D12GlobalBarrier] =
                    unsafe { core::slice::from_raw_parts(ptr, g.num_barriers as usize) };
                if bars.iter().any(|b| barrier_access_has_write(b.access_after)) {
                    on_global();
                }
            }
            D3D12_BARRIER_TYPE_BUFFER => {
                if g.num_barriers == 0 {
                    continue;
                }
                // SAFETY: BUFFER group selects the `pBufferBarriers` union member.
                let ptr = unsafe { g.barriers.p_buffer_barriers };
                if ptr.is_null() {
                    continue;
                }
                // SAFETY: D3D12 guarantees `NumBarriers` readable buffer barriers.
                let bars: &[D3D12BufferBarrier] =
                    unsafe { core::slice::from_raw_parts(ptr, g.num_barriers as usize) };
                for b in bars {
                    if !b.p_resource.is_null() {
                        on_resource(b.p_resource as usize);
                    }
                }
            }
            // TEXTURE barriers do not cover tracked topology-cache buffers.
            _ => {}
        }
    }
}

/// Policy for `ID3D12Device::CreateCommandList` / `ID3D12Device4::CreateCommandList1`:
/// every non-null returned command list is offered to [`hook_command_list`], regardless
/// of its `D3D12_COMMAND_LIST_TYPE` (DIRECT, COMPUTE, BUNDLE, COPY, VIDEO_* or future
/// values). This guarantees bundles and all graphics-capable lists receive every
/// `ID3D12GraphicsCommandList*` hook. `hook_command_list` validates each interface via
/// `QueryInterface`, so non-graphics lists (COPY/VIDEO_*) only get the harmless
/// `IUnknown` QueryInterface/Release hooks.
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

// ---------------------------------------------------------------------------
// EmuClOps cache keyed by `(cl_addr, current_vtable)`
// ---------------------------------------------------------------------------

const CL_OPS_CACHE_CAP: usize = 256;

#[derive(Clone, Copy)]
struct ClOpsTlsEntry {
    cl: usize,
    vtbl: usize,
    epoch: u64,
    ops: EmuClOps,
}

/// Global invalidation generation. Every `invalidate_cl_ops` bumps it so
/// thread-local fast-hit entries on *all* threads miss on their next call
/// without any global lock or cross-thread clearing on the hot path.
static CL_OPS_EPOCH: AtomicU64 = AtomicU64::new(1);
/// Slow-path shared cache; only consulted after the lock-free TLS entry misses.
static CL_OPS_CACHE: std::sync::LazyLock<RwLock<HashMap<(usize, usize), EmuClOps>>> =
    std::sync::LazyLock::new(|| RwLock::new(HashMap::new()));

thread_local! {
    /// Single-entry per-thread cache: `(cl, vtbl, epoch, ops)`. Lock-free and
    /// allocation-free on hit (the common single-CL-per-thread hot path).
    static CL_OPS_TLS: Cell<Option<ClOpsTlsEntry>> = const { Cell::new(None) };
}

#[inline]
fn read_ignore_poison_rw<T>(m: &RwLock<T>) -> std::sync::RwLockReadGuard<'_, T> {
    match m.read() {
        Ok(g) => g,
        Err(p) => p.into_inner(),
    }
}

#[inline]
fn write_ignore_poison_rw<T>(m: &RwLock<T>) -> std::sync::RwLockWriteGuard<'_, T> {
    match m.write() {
        Ok(g) => g,
        Err(p) => p.into_inner(),
    }
}

#[inline]
fn cl_ops_tls_get(cl: usize, vtbl: usize, epoch: u64) -> Option<EmuClOps> {
    CL_OPS_TLS.with(|cell| {
        let e = cell.get()?;
        if e.cl == cl && e.vtbl == vtbl && e.epoch == epoch {
            Some(e.ops)
        } else {
            None
        }
    })
}

#[inline]
fn cl_ops_tls_put(cl: usize, vtbl: usize, epoch: u64, ops: EmuClOps) {
    CL_OPS_TLS.with(|cell| {
        cell.set(Some(ClOpsTlsEntry {
            cl,
            vtbl,
            epoch,
            ops,
        }));
    });
}

/// Drops every cached `EmuClOps` entry for `cl` and bumps the global epoch so
/// thread-local hot-hit entries on every thread also miss. Must be called on
/// Release/Reset/Close because an object can be reused or swap its vtable
/// (D3D12Core per-instance heap vtables) while keeping the same address.
fn invalidate_cl_ops(cl: usize) {
    if cl == 0 {
        return;
    }
    // Remove entries while holding the write lock, then bump the epoch before
    // releasing it: global readers either observe the stale epoch while holding
    // the read lock (linearized before invalidation) or re-read after removal.
    let mut g = write_ignore_poison_rw(&CL_OPS_CACHE);
    g.retain(|&(c, _), _| c != cl);
    CL_OPS_EPOCH.fetch_add(1, Ordering::AcqRel);
    drop(g);
    CL_OPS_TLS.with(|cell| {
        if let Some(e) = cell.get() {
            if e.cl == cl {
                cell.set(None);
            }
        }
    });
}

/// Resolves the unhooked originals for `cl` from the current `SlotTab`s.
///
/// # Safety
/// `cl` must be a live hooked `ID3D12GraphicsCommandList*`.
unsafe fn compute_emu_cl_ops(cl: *mut c_void) -> EmuClOps {
    // SAFETY: `cl` is a live command list whose vtable slots were recorded in `SlotTab`.
    unsafe {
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
            end_query: orig_fn(&T_CL_END_QUERY, cl),
            resolve_query_data: orig_fn(&T_CL_RESOLVE_QUERY_DATA, cl),
            create_buffer: Some(orig_emu_create_buffer),
            create_command_signature: Some(orig_emu_create_command_signature),
            create_compute_pso: Some(orig_emu_create_compute_pso),
            create_gfx_pso: Some(orig_emu_create_gfx_pso),
            create_root_signature: Some(orig_emu_create_root_signature),
        }
    }
}

/// Returns a cached `EmuClOps` table keyed by `(cl_addr, current_vtable)`.
///
/// Fast path: checks the thread-local `(cl, vtbl, epoch, ops)` entry plus the
/// current vtable word with no lock and no allocation. Slow path falls back to
/// the shared `RwLock<HashMap>` and finally recomputes exact originals from the
/// `SlotTab`s. Any Reset/Close/Release or vtable swap bumps the epoch (and drops
/// the cl's shared entries), so it never returns originals from a previous
/// command list/type that reused the same address.
///
/// # Safety
/// `cl` must be a live hooked `ID3D12GraphicsCommandList*`.
unsafe fn make_emu_cl_ops(cl: *mut c_void) -> EmuClOps {
    if cl.is_null() {
        return EmuClOps::default();
    }
    let cl_addr = cl as usize;
    // SAFETY: `cl` is a live COM object whose first pointer field is its vtable.
    let vtbl = unsafe { *(cl as *const usize) };
    if vtbl == 0 {
        // No vtable word to key on: resolve exact originals without caching.
        // SAFETY: `cl` is a live command list.
        return unsafe { compute_emu_cl_ops(cl) };
    }
    for _ in 0..4 {
        let epoch = CL_OPS_EPOCH.load(Ordering::Acquire);
        if let Some(ops) = cl_ops_tls_get(cl_addr, vtbl, epoch) {
            return ops;
        }
        {
            let g = read_ignore_poison_rw(&CL_OPS_CACHE);
            // Re-check epoch while holding the read lock: invalidation removes
            // entries before bumping the epoch under the write lock.
            if CL_OPS_EPOCH.load(Ordering::Acquire) == epoch {
                if let Some(&ops) = g.get(&(cl_addr, vtbl)) {
                    drop(g);
                    cl_ops_tls_put(cl_addr, vtbl, epoch, ops);
                    return ops;
                }
            }
        }
        // Miss (or epoch changed): resolve fresh from SlotTab originals.
        // SAFETY: `cl` is a live command list.
        let ops = unsafe { compute_emu_cl_ops(cl) };
        {
            let mut g = write_ignore_poison_rw(&CL_OPS_CACHE);
            // Only publish if no invalidation happened while we were resolving;
            // otherwise retry so an invalidated cl can never receive stale ops.
            if CL_OPS_EPOCH.load(Ordering::Acquire) == epoch {
                if g.len() >= CL_OPS_CACHE_CAP && !g.contains_key(&(cl_addr, vtbl)) {
                    if let Some(k) = g.keys().next().copied() {
                        g.remove(&k);
                    }
                }
                g.insert((cl_addr, vtbl), ops);
                drop(g);
                cl_ops_tls_put(cl_addr, vtbl, epoch, ops);
                return ops;
            }
        }
    }
    // Extremely churny invalidation window: return a fresh, uncached resolve.
    // SAFETY: `cl` is a live command list.
    unsafe { compute_emu_cl_ops(cl) }
}

fn desc_has_dispatch_mesh(desc: *const D3D12CommandSignatureDesc) -> bool {
    const MAX_COMMAND_SIGNATURE_ARGS: u32 = 64;
    if desc.is_null() {
        return false;
    }
    // SAFETY: Caller passes a valid `D3D12CommandSignatureDesc*`.
    let d = unsafe { &*desc };
    if d.p_argument_descs.is_null()
        || d.num_argument_descs == 0
        || d.num_argument_descs > MAX_COMMAND_SIGNATURE_ARGS
    {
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

unsafe fn hook_dev_query_interface_slot(ptr: *mut c_void) {
    if ptr.is_null() {
        return;
    }
    // SAFETY: `ptr` is a live COM interface pointer; slot 0 is `IUnknown::QueryInterface`.
    unsafe {
        T_DEV_QUERY_INTERFACE.hook_slot(
            ptr,
            slots::UNKNOWN_QUERY_INTERFACE,
            hk_dev_query_interface as *const () as *mut c_void,
        );
    }
}

/// Patches the base `ID3D12Device` (44-slot) hooks on a validated device vtable.
unsafe fn hook_device_base_slots(ptr: *mut c_void) {
    if ptr.is_null() {
        return;
    }
    // SAFETY: Caller validated `ptr` implements `ID3D12Device` (via QI) so its
    // vtable has at least 44 slots with the verified slot indices below.
    unsafe {
        T_DEV_CREATE_COMMAND_QUEUE.hook_slot(
            ptr,
            slots::DEV_CREATE_COMMAND_QUEUE,
            hk_dev_create_command_queue as *const () as *mut c_void,
        );
        T_DEV_CREATE_GRAPHICS_PSO.hook_slot(
            ptr,
            slots::DEV_CREATE_GRAPHICS_PIPELINE_STATE,
            hk_dev_create_graphics_pso as *const () as *mut c_void,
        );
        T_DEV_CREATE_COMPUTE_PSO.hook_slot(
            ptr,
            slots::DEV_CREATE_COMPUTE_PIPELINE_STATE,
            hk_dev_create_compute_pso as *const () as *mut c_void,
        );
        T_DEV_CREATE_COMMAND_LIST.hook_slot(
            ptr,
            slots::DEV_CREATE_COMMAND_LIST,
            hk_dev_create_command_list as *const () as *mut c_void,
        );
        T_DEV_CHECK_FEATURE_SUPPORT.hook_slot(
            ptr,
            slots::DEV_CHECK_FEATURE_SUPPORT,
            hk_dev_check_feature_support as *const () as *mut c_void,
        );
        T_DEV_CREATE_DESCRIPTOR_HEAP.hook_slot(
            ptr,
            slots::DEV_CREATE_DESCRIPTOR_HEAP,
            hk_dev_create_descriptor_heap as *const () as *mut c_void,
        );
        T_DEV_CREATE_ROOT_SIGNATURE.hook_slot(
            ptr,
            slots::DEV_CREATE_ROOT_SIGNATURE,
            hk_dev_create_root_signature as *const () as *mut c_void,
        );
        T_DEV_CREATE_CBV.hook_slot(
            ptr,
            slots::DEV_CREATE_CONSTANT_BUFFER_VIEW,
            hk_dev_create_constant_buffer_view as *const () as *mut c_void,
        );
        T_DEV_CREATE_SRV.hook_slot(
            ptr,
            slots::DEV_CREATE_SHADER_RESOURCE_VIEW,
            hk_dev_create_srv as *const () as *mut c_void,
        );
        T_DEV_CREATE_UAV.hook_slot(
            ptr,
            slots::DEV_CREATE_UNORDERED_ACCESS_VIEW,
            hk_dev_create_uav as *const () as *mut c_void,
        );
        T_DEV_CREATE_COMMITTED_RESOURCE.hook_slot(
            ptr,
            slots::DEV_CREATE_COMMITTED_RESOURCE,
            hk_dev_create_committed_resource as *const () as *mut c_void,
        );
        T_DEV_CREATE_PLACED_RESOURCE.hook_slot(
            ptr,
            slots::DEV_CREATE_PLACED_RESOURCE,
            hk_dev_create_placed_resource as *const () as *mut c_void,
        );
        T_DEV_CREATE_RESERVED_RESOURCE.hook_slot(
            ptr,
            slots::DEV_CREATE_RESERVED_RESOURCE,
            hk_dev_create_reserved_resource as *const () as *mut c_void,
        );
        T_DEV_CREATE_COMMAND_SIGNATURE.hook_slot(
            ptr,
            slots::DEV_CREATE_COMMAND_SIGNATURE,
            hk_dev_create_command_signature as *const () as *mut c_void,
        );
    }
}

/// Patches `ID3D12Device1` (`CreatePipelineLibrary`, slot 44) on a validated vtable.
unsafe fn hook_device1_slots(ptr: *mut c_void) {
    if ptr.is_null() {
        return;
    }
    // SAFETY: Caller validated `ptr` implements `ID3D12Device1` (>=47 slots).
    unsafe {
        hook_device_base_slots(ptr);
        T_DEV_CREATE_PIPELINE_LIBRARY.hook_slot(
            ptr,
            slots::DEV_CREATE_PIPELINE_LIBRARY,
            hk_dev_create_pipeline_library as *const () as *mut c_void,
        );
    }
}

/// Patches `ID3D12Device2` (`CreatePipelineState`, slot 47) on a validated vtable.
unsafe fn hook_device2_slots(ptr: *mut c_void) {
    if ptr.is_null() {
        return;
    }
    // SAFETY: Caller validated `ptr` implements `ID3D12Device2` (>=48 slots).
    unsafe {
        hook_device1_slots(ptr);
        T_DEV_CREATE_PIPELINE_STATE.hook_slot(
            ptr,
            slots::DEV_CREATE_PIPELINE_STATE,
            hk_dev_create_pipeline_state as *const () as *mut c_void,
        );
    }
}

/// Patches `ID3D12Device4` (`CreateCommandList1`, slots 51/53) on a validated vtable.
unsafe fn hook_device4_slots(ptr: *mut c_void) {
    if ptr.is_null() {
        return;
    }
    // SAFETY: Caller validated `ptr` implements `ID3D12Device4` (>=57 slots).
    unsafe {
        hook_device2_slots(ptr);
        T_DEV_CREATE_COMMAND_LIST1.hook_slot(
            ptr,
            slots::DEV_CREATE_COMMAND_LIST1,
            hk_dev_create_command_list1 as *const () as *mut c_void,
        );
        T_DEV_CREATE_COMMITTED_RESOURCE1.hook_slot(
            ptr,
            slots::DEV_CREATE_COMMITTED_RESOURCE1,
            hk_dev_create_committed_resource1 as *const () as *mut c_void,
        );
    }
}

/// Patches `ID3D12Device8` (`CreateCommittedResource2`/`CreatePlacedResource1`, slots 69/70)
/// on a validated vtable.
unsafe fn hook_device8_slots(ptr: *mut c_void) {
    if ptr.is_null() {
        return;
    }
    // SAFETY: Caller validated `ptr` implements `ID3D12Device8` (>=73 slots).
    unsafe {
        hook_device4_slots(ptr);
        T_DEV_CREATE_COMMITTED_RESOURCE2.hook_slot(
            ptr,
            slots::DEV_CREATE_COMMITTED_RESOURCE2,
            hk_dev_create_committed_resource2 as *const () as *mut c_void,
        );
        T_DEV_CREATE_PLACED_RESOURCE1.hook_slot(
            ptr,
            slots::DEV_CREATE_PLACED_RESOURCE1,
            hk_dev_create_placed_resource1 as *const () as *mut c_void,
        );
    }
}

/// Patches `ID3D12Device9` (`CreateCommandQueue1`, slot 75) on a validated vtable.
unsafe fn hook_device9_slots(ptr: *mut c_void) {
    if ptr.is_null() {
        return;
    }
    // SAFETY: Caller validated `ptr` implements `ID3D12Device9` (>=76 slots).
    unsafe {
        hook_device8_slots(ptr);
        T_DEV_CREATE_COMMAND_QUEUE1.hook_slot(
            ptr,
            slots::DEV_CREATE_COMMAND_QUEUE1,
            hk_dev_create_command_queue1 as *const () as *mut c_void,
        );
    }
}

unsafe fn hook_device_locked(obj: *mut c_void) {
    // SAFETY: Caller guarantees `obj` is a live COM pointer.
    let dev = unsafe { qi_raw(obj, &IID_ID3D12_DEVICE) };
    if dev.is_null() {
        return;
    }
    pin_self();
    // Never patch `obj`'s vtable as a device vtable unless the validated
    // `ID3D12Device` QI actually shares that pointer/vtable (non-device QI
    // results such as DXGI interfaces must stay untouched).
    // SAFETY: `obj` and `dev` are live COM interface pointers; `vtable_ptr` only
    // reads the leading vtable pointer word of each.
    let direct_ok = obj == dev || unsafe { vtable_ptr(obj) == vtable_ptr(dev) };

    // SAFETY: `QI(ID3D12Device)` succeeded on `dev`, so it exposes at least the
    // 44-slot `ID3D12Device` vtable and slot 0 QueryInterface. `obj` is only
    // patched when it is the same pointer/vtable as the validated `dev`.
    unsafe {
        hook_dev_query_interface_slot(dev);
        T_DEV_RELEASE.hook_slot(
            dev,
            slots::UNKNOWN_RELEASE,
            hk_dev_release as *const () as *mut c_void,
        );
        hook_device_base_slots(dev);
        if direct_ok {
            hook_dev_query_interface_slot(obj);
            T_DEV_RELEASE.hook_slot(
                obj,
                slots::UNKNOWN_RELEASE,
                hk_dev_release as *const () as *mut c_void,
            );
            hook_device_base_slots(obj);
        }
    }

    // Query each optional device interface; only the slots validated by a positive QI
    // are patched on the QI pointers (and on the direct object vtable only when it is
    // the validated device vtable).
    // SAFETY: Each QI result is a live interface reference released after patching.
    unsafe {
        let dev1 = qi_raw(obj, &IID_ID3D12_DEVICE1);
        if !dev1.is_null() {
            hook_dev_query_interface_slot(dev1);
            hook_device1_slots(dev1);
            if direct_ok {
                hook_device1_slots(obj);
            }
            release_raw(dev1);
        }
        let dev2 = qi_raw(obj, &IID_ID3D12_DEVICE2);
        if !dev2.is_null() {
            hook_dev_query_interface_slot(dev2);
            hook_device2_slots(dev2);
            if direct_ok {
                hook_device2_slots(obj);
            }
            release_raw(dev2);
        }
        let dev4 = qi_raw(obj, &IID_ID3D12_DEVICE4);
        if !dev4.is_null() {
            hook_dev_query_interface_slot(dev4);
            hook_device4_slots(dev4);
            if direct_ok {
                hook_device4_slots(obj);
            }
            release_raw(dev4);
        }
        let dev8 = qi_raw(obj, &IID_ID3D12_DEVICE8);
        if !dev8.is_null() {
            hook_dev_query_interface_slot(dev8);
            hook_device8_slots(dev8);
            if direct_ok {
                hook_device8_slots(obj);
            }
            release_raw(dev8);
        }
        let dev9 = qi_raw(obj, &IID_ID3D12_DEVICE9);
        if !dev9.is_null() {
            hook_dev_query_interface_slot(dev9);
            hook_device9_slots(dev9);
            if direct_ok {
                hook_device9_slots(obj);
            }
            release_raw(dev9);
        }
        // DirectX-Headers / Agility SDK define Device10..Device17; all inherit Device9.
        // Newer runtime interfaces beyond these are still covered on the fly by
        // `hk_dev_query_interface` (filtered by `riid_is_device_qi`).
        for iid in [
            &IID_ID3D12_DEVICE10,
            &IID_ID3D12_DEVICE11,
            &IID_ID3D12_DEVICE12,
            &IID_ID3D12_DEVICE13,
            &IID_ID3D12_DEVICE14,
            &IID_ID3D12_DEVICE15,
            &IID_ID3D12_DEVICE16,
            &IID_ID3D12_DEVICE17,
        ] {
            let dq = qi_raw(obj, iid);
            if !dq.is_null() {
                hook_dev_query_interface_slot(dq);
                hook_device9_slots(dq);
                if direct_ok {
                    hook_device9_slots(obj);
                }
                release_raw(dq);
            }
        }

        // Probe native 16-bit shader ops capability via the unhooked original.
        if let Some(cf) = orig_fn::<FnDevCheckFeatureSupport>(&T_DEV_CHECK_FEATURE_SUPPORT, dev) {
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
}

/// Hooks COM vtable slots on a newly created `ID3D12Device*` hierarchy.
///
/// # Safety
/// `obj` must be null or a live COM interface pointer.
pub unsafe fn hook_device(obj: *mut c_void) {
    if obj.is_null() {
        return;
    }
    let _ = std::panic::catch_unwind(|| {
        let _guard = ThreadGuard::enter(&DEV_QI_GUARD);
        // SAFETY: Caller guarantees `obj` is a live COM pointer.
        unsafe { hook_device_locked(obj) };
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

#[inline]
unsafe fn hook_cl_query_interface_slot(obj: *mut c_void) {
    if obj.is_null() {
        return;
    }
    // SAFETY: Caller guarantees `obj` is a live COM interface pointer whose slot 0 is IUnknown::QueryInterface.
    unsafe {
        T_CL_QUERY_INTERFACE.hook_slot(
            obj,
            slots::UNKNOWN_QUERY_INTERFACE,
            hk_cl_query_interface as *const () as *mut c_void,
        );
    }
}

#[inline]
unsafe fn hook_cl_render_pass_slots(obj: *mut c_void) {
    if obj.is_null() {
        return;
    }
    // SAFETY: Caller validated `ID3D12GraphicsCommandList4` (>=77 slots) for `obj`.
    unsafe {
        T_CL_BEGIN_RENDER_PASS.hook_slot(
            obj,
            slots::CL_BEGIN_RENDER_PASS,
            hk_cl_begin_render_pass as *const () as *mut c_void,
        );
        T_CL_END_RENDER_PASS.hook_slot(
            obj,
            slots::CL_END_RENDER_PASS,
            hk_cl_end_render_pass as *const () as *mut c_void,
        );
    }
}

#[inline]
unsafe fn hook_cl_dispatch_mesh_slot(obj: *mut c_void) {
    if obj.is_null() {
        return;
    }
    // SAFETY: Caller validated `ID3D12GraphicsCommandList6` (>=80 slots) for `obj`.
    unsafe {
        T_CL_DISPATCH_MESH.hook_slot(
            obj,
            slots::CL_DISPATCH_MESH,
            hk_cl_dispatch_mesh as *const () as *mut c_void,
        );
    }
}

#[inline]
unsafe fn hook_cl_barrier_slot(obj: *mut c_void) {
    if obj.is_null() {
        return;
    }
    // SAFETY: Caller validated `ID3D12GraphicsCommandList7` (>=81 slots) for `obj`.
    unsafe {
        T_CL_BARRIER.hook_slot(
            obj,
            slots::CL_BARRIER,
            hk_cl_barrier as *const () as *mut c_void,
        );
    }
}

/// Patches the full graphics command-list hook chain for `ptr`, limited to the
/// interfaces validated by positive QI earlier for this object.
unsafe fn hook_graphics_cl_ptr(
    ptr: *mut c_void,
    has_list4: bool,
    has_list6: bool,
    has_list7: bool,
    vt_slots: usize,
) {
    if ptr.is_null() {
        return;
    }
    // Never patch shared module-image CL templates in place: clone into a
    // per-object heap vtable first (per-instance heap vtables stay in place).
    // SAFETY: Caller guarantees `ptr` is a live COM interface pointer.
    unsafe {
        ensure_private_cl_vtable(ptr, vt_slots);
    }
    // SAFETY: Caller validated `ptr` is a graphics command list (>=60 slots) and
    // each higher interface flag only enables slots within that validated vtable range.
    unsafe {
        hook_cl_query_interface_slot(ptr);
        hook_cl_release_slot(ptr);
        hook_base_cl_slots(ptr);
        if has_list4 {
            hook_cl_render_pass_slots(ptr);
        }
        if has_list6 {
            hook_cl_dispatch_mesh_slot(ptr);
        }
        if has_list7 {
            hook_cl_barrier_slot(ptr);
        }
    }
}

unsafe fn hook_command_list_locked(obj: *mut c_void) {
    if obj.is_null() {
        return;
    }
    // Validate each interface before touching its slots (out-of-range safety).
    // Probe first on the original/current vtable so no shared template is mutated
    // before we decide whether to redirect to a private copy.
    // SAFETY: Caller guarantees `obj` is a live COM pointer; guarded QI avoids recursion.
    let l = unsafe { cl_qi_guarded(obj, &IID_ID3D12_GRAPHICS_COMMAND_LIST) };
    if l.is_null() {
        // Non-graphics list (COPY/VIDEO_*): clone image templates before hooking
        // IUnknown QI/Release; heap vtables are patched in place with exact originals.
        // SAFETY: `obj` is a live COM pointer with at least IUnknown slots 0 and 2.
        unsafe {
            ensure_private_cl_vtable(obj, NON_GRAPHICS_CL_VTABLE_SLOTS);
            hook_cl_query_interface_slot(obj);
            hook_cl_release_slot(obj);
        }
        return;
    }
    // SAFETY: `obj` is a live COM pointer; guarded QI avoids recursion.
    let l4 = unsafe { cl_qi_guarded(obj, &IID_ID3D12_GRAPHICS_COMMAND_LIST4) };
    // SAFETY: `obj` is a live COM pointer; guarded QI avoids recursion.
    let l6 = unsafe { cl_qi_guarded(obj, &IID_ID3D12_GRAPHICS_COMMAND_LIST6) };
    // SAFETY: `obj` is a live COM pointer; guarded QI avoids recursion.
    let l7 = unsafe { cl_qi_guarded(obj, &IID_ID3D12_GRAPHICS_COMMAND_LIST7) };
    // Probe List8/9/10 only to size the private vtable copy; release immediately.
    // SAFETY: `obj` is a live COM pointer; guarded QI avoids recursion.
    let l8 = unsafe { cl_qi_guarded(obj, &IID_ID3D12_GRAPHICS_COMMAND_LIST8) };
    let has_l8 = !l8.is_null();
    if has_l8 {
        // SAFETY: Owned temporary reference returned by QueryInterface.
        unsafe { release_raw(l8) };
    }
    // SAFETY: `obj` is a live COM pointer; guarded QI avoids recursion.
    let l9 = unsafe { cl_qi_guarded(obj, &IID_ID3D12_GRAPHICS_COMMAND_LIST9) };
    let has_l9 = !l9.is_null();
    if has_l9 {
        // SAFETY: Owned temporary reference returned by QueryInterface.
        unsafe { release_raw(l9) };
    }
    // SAFETY: `obj` is a live COM pointer; guarded QI avoids recursion.
    let l10 = unsafe { cl_qi_guarded(obj, &IID_ID3D12_GRAPHICS_COMMAND_LIST10) };
    let has_l10 = !l10.is_null();
    if has_l10 {
        // SAFETY: Owned temporary reference returned by QueryInterface.
        unsafe { release_raw(l10) };
    }
    let has_l7 = !l7.is_null();
    let has_l6 = !l6.is_null() || has_l7;
    let has_l4 = !l4.is_null() || has_l6;
    let vt_slots = if has_l10 {
        CL_VTBL_SLOTS_LIST10
    } else if has_l9 {
        CL_VTBL_SLOTS_LIST9
    } else if has_l8 {
        CL_VTBL_SLOTS_LIST8
    } else if has_l7 {
        CL_VTBL_SLOTS_LIST7
    } else if has_l6 {
        CL_VTBL_SLOTS_LIST6
    } else if has_l4 {
        CL_VTBL_SLOTS_LIST4
    } else {
        CL_VTBL_SLOTS_BASE_GFX
    };
    // Only patch graphics slots on the direct `obj` vtable if the validated
    // `ID3D12GraphicsCommandList` QI shares the same pointer/vtable; otherwise
    // patch only the validated QI interface pointers (l/l4/l6/l7). Compute this
    // before cloning templates so shared template identity is preserved.
    // SAFETY: `l` and `obj` are live COM interface pointers; `vtable_ptr` only
    // reads the leading vtable pointer word of each.
    let direct_graphics_ok = l == obj || unsafe { vtable_ptr(l) == vtable_ptr(obj) };

    // SAFETY: All QI results are live interface references; slots 0/2 on `obj` are
    // safe for every COM interface. Graphics slots are only patched on the validated
    // QI pointers, and on `obj` only when it shares the validated graphics vtable.
    unsafe {
        if direct_graphics_ok {
            hook_graphics_cl_ptr(obj, has_l4, has_l6, has_l7, vt_slots);
        } else {
            hook_graphics_cl_ptr(l, false, false, false, vt_slots);
        }
        if has_l4 {
            hook_graphics_cl_ptr(l4, true, false, false, vt_slots);
            release_raw(l4);
        }
        if has_l6 {
            hook_graphics_cl_ptr(l6, true, true, false, vt_slots);
            release_raw(l6);
        }
        if has_l7 {
            hook_graphics_cl_ptr(l7, true, true, true, vt_slots);
            release_raw(l7);
        }
        release_raw(l);
    }
}

/// Hooks `ID3D12GraphicsCommandList` (and `DispatchMesh`/`Barrier` on
/// `GraphicsCommandList6`/`7` when supported by positive QI).
///
/// # Safety
/// `obj` must be null or a live COM interface pointer.
pub unsafe fn hook_command_list(obj: *mut c_void) {
    if obj.is_null() {
        return;
    }
    let _ = std::panic::catch_unwind(|| {
        pin_self();
        let _guard = ThreadGuard::enter(&CL_QI_GUARD);
        // SAFETY: Caller guarantees `obj` is a live COM pointer.
        unsafe { hook_command_list_locked(obj) };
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
            // Patch the direct pointer only when it shares the validated factory vtable.
            if obj == fac || vtable_ptr(obj) == vtable_ptr(fac) {
                T_FAC_CREATE_DEVICE.hook_slot(
                    obj,
                    slots::FACTORY_CREATE_DEVICE,
                    hk_fac_create_device as *const () as *mut c_void,
                );
            }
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
            if obj == cfg || vtable_ptr(obj) == vtable_ptr(cfg) {
                T_SDK_CREATE_DEVICE_FACTORY.hook_slot(
                    obj,
                    slots::SDK_CREATE_DEVICE_FACTORY,
                    hk_sdk_create_device_factory as *const () as *mut c_void,
                );
            }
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
type FnIUnknownQueryInterface = unsafe extern "system" fn(
    *mut IUnknown,
    *const GUID,
    *mut *mut c_void,
) -> HRESULT;
type FnClBarrier = unsafe extern "system" fn(
    *mut ID3D12GraphicsCommandList7,
    u32,
    *const D3D12BarrierGroup,
);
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
unsafe extern "system" fn hk_dev_query_interface(
    this: *mut IUnknown,
    riid: *const GUID,
    ppv: *mut *mut c_void,
) -> HRESULT {
    // SAFETY: `this` is a live device interface whose slot 0 was hooked from T_DEV_QUERY_INTERFACE.
    let Some(o) =
        (unsafe { orig_fn::<FnIUnknownQueryInterface>(&T_DEV_QUERY_INTERFACE, this as *mut _) })
    else {
        // Defensive: QueryInterface contract reports unsupported IIDs with
        // E_NOINTERFACE, which keeps DXGI/subobject probing working.
        return E_NOINTERFACE;
    };
    // SAFETY: Forwards exact QueryInterface arguments to the original implementation.
    let hr = unsafe { o(this, riid, ppv) };
    if hr >= 0 && !ppv.is_null() && !riid.is_null() && !DEV_QI_GUARD.with(|g| g.get()) {
        // SAFETY: Succeeded and `ppv` is a valid non-null output cell.
        let out = unsafe { *ppv };
        // SAFETY: `riid` is non-null and readable per COM QueryInterface contract.
        let is_device = riid_is_device_qi(unsafe { &*riid });
        if is_device && !out.is_null() {
            // Caller owns the returned reference: `hook_device` validates via QI(ID3D12Device)
            // and patches in place without releasing it (covers Device15+ and future interfaces).
            // Non-device interfaces (DXGI and other subobjects) are never touched.
            // SAFETY: `out` is a live COM interface pointer returned by QueryInterface.
            let already_hooked = unsafe { device_direct_hooks_installed(out) };
            if !already_hooked {
                // SAFETY: `out` is a live device interface pointer whose direct hooks are missing.
                unsafe { hook_device(out) };
            }
        }
    }
    hr
}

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
    // Legacy `D3D12_GRAPHICS_PIPELINE_STATE_DESC` cannot carry MS/AS
    // subobjects, so it can never create a Mesh Shader PSO: pure passthrough.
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
        // SAFETY: Succeeded and `pp_cl` is a non-null output cell.
        let cl = unsafe { *pp_cl };
        if !cl.is_null() {
            let trace = trace_cl_enabled();
            // SAFETY: `cl` is the newly returned command list.
            let before_vt = if trace { unsafe { vtable_ptr(cl) } } else { 0 };
            // SAFETY: `cl` is the newly returned command list.
            unsafe { hook_command_list(cl) };
            invalidate_cl_ops(cl as usize);
            // SAFETY: `cl` is a live command list after hooking.
            record_cl_heap_vtable(cl as usize, unsafe { vtable_ptr(cl) });
            track::on_cmd_reset(cl as usize, initial_state as usize);
            if trace {
                // SAFETY: `cl` is a live command list.
                let (after_vt, (has6, has7, hooked)) =
                    unsafe { (vtable_ptr(cl), cl_trace_flags(cl)) };
                emit_cl_trace(
                    "create_command_list",
                    cl as usize,
                    before_vt,
                    after_vt,
                    typ,
                    has6,
                    has7,
                    hooked,
                );
            }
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
        // SAFETY: Succeeded and `pp_cl` is a non-null output cell.
        let cl = unsafe { *pp_cl };
        if !cl.is_null() {
            let trace = trace_cl_enabled();
            // SAFETY: `cl` is the newly returned (closed) command list.
            let before_vt = if trace { unsafe { vtable_ptr(cl) } } else { 0 };
            // SAFETY: `cl` is the newly returned command list.
            unsafe { hook_command_list(cl) };
            invalidate_cl_ops(cl as usize);
            // SAFETY: `cl` is a live command list after hooking.
            record_cl_heap_vtable(cl as usize, unsafe { vtable_ptr(cl) });
            track::on_cmd_reset(cl as usize, 0);
            if trace {
                // SAFETY: `cl` is a live command list.
                let (after_vt, (has6, has7, hooked)) =
                    unsafe { (vtable_ptr(cl), cl_trace_flags(cl)) };
                emit_cl_trace(
                    "create_command_list1",
                    cl as usize,
                    before_vt,
                    after_vt,
                    typ,
                    has6,
                    has7,
                    hooked,
                );
            }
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

/// Maximum number of deduplicated diagnostic warn lines emitted per category
/// by `hk_dev_create_root_signature` (keeps capture logs from flooding).
const RS_DIAG_LOG_CAP: u64 = 64;

/// Dedup counters for `create_rs` diagnostic warn lines.
static RS_VARIANTS_FAIL_LOGS: AtomicU64 = AtomicU64::new(0);
static RS_AUX_GFX_FAIL_LOGS: AtomicU64 = AtomicU64::new(0);
static RS_AUX_COMPUTE_FAIL_LOGS: AtomicU64 = AtomicU64::new(0);

/// Pure gate for deduplicated diagnostics: returns `true` while fewer than
/// `RS_DIAG_LOG_CAP` lines were granted in `counter`, atomically reserving one.
#[inline]
fn diag_log_allowed(counter: &AtomicU64) -> bool {
    let mut cur = counter.load(Ordering::Relaxed);
    loop {
        if cur >= RS_DIAG_LOG_CAP {
            return false;
        }
        match counter.compare_exchange_weak(cur, cur + 1, Ordering::Relaxed, Ordering::Relaxed) {
            Ok(_) => return true,
            Err(actual) => cur = actual,
        }
    }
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
        let built = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            mh_emu::build_root_signature_variants_diag(slice, false)
        }));
        let fail_reason: Option<String> = match built {
            Ok(Ok(r)) => {
                rw = Some(r);
                None
            }
            Ok(Err(reason)) => Some(reason),
            Err(_) => Some(String::from("panic")),
        };
        if let Some(reason) = fail_reason {
            if diag_log_allowed(&RS_VARIANTS_FAIL_LOGS) {
                mh_emu::cache::capture_log(
                    "warn",
                    &format!(
                        "create_rs: variantes no construidas motivo={reason} slice={} orig_hr=0x{:08x}",
                        slice.len(),
                        orig_hr as u32
                    ),
                );
            }
        }
    }

    // Diagnostic policy: if `rw` is `None` the failure was already logged by the
    // `build_root_signature_variants_diag` step above (or `slice` was empty, in
    // which case no noisy log is emitted). If `rw` is `Some` but `plan.gfx` is
    // `false` (e.g. `rewrite_gfx == false` or empty gfx blob) no aux creation is
    // attempted, so there is nothing to log either.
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
            // from the original `slice` via `build_root_signature_variants_diag`.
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
                if diag_log_allowed(&RS_AUX_GFX_FAIL_LOGS) {
                    mh_emu::cache::capture_log(
                        "warn",
                        &format!(
                            "create_rs: gfx_aux no creada tipo=gfx ghr=0x{:08x} node_mask=0x{:08x} blob_len={} aux_null={} orig_hr=0x{:08x}",
                            ghr as u32,
                            node_mask,
                            rw_used.gfx_blob.len(),
                            gfx_aux.is_null(),
                            orig_hr as u32
                        ),
                    );
                }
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
                    if diag_log_allowed(&RS_AUX_COMPUTE_FAIL_LOGS) {
                        mh_emu::cache::capture_log(
                            "warn",
                            &format!(
                                "create_rs: compute_aux no creada tipo=compute chr=0x{:08x} node_mask=0x{:08x} blob_len={} aux_null={} orig_hr=0x{:08x}",
                                chr as u32,
                                node_mask,
                                rw_used.compute_blob.len(),
                                compute_aux.is_null(),
                                orig_hr as u32
                            ),
                        );
                    }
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
    if !mh_emu::topo_cache_enabled()
        || hr < 0
        || pp_res.is_null()
        || dim != D3D12_RESOURCE_DIMENSION_BUFFER
        || width == 0
    {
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

unsafe extern "system" fn hk_dev_release(self_: *mut IUnknown) -> u32 {
    // SAFETY: `self_` is a live COM interface whose Release slot was hooked by `hook_device_locked`.
    let Some(o) = (unsafe { orig_fn::<FnIUnknownRelease>(&T_DEV_RELEASE, self_ as *mut _) }) else {
        return 0;
    };
    // SAFETY: Forwards the Release call to the original slot implementation.
    let r = unsafe { o(self_) };
    if r == 0 {
        // SAFETY: `self_` was the last reference; on_device_destroyed only uses the address as key.
        mh_emu::on_device_destroyed(self_ as *mut c_void);
    }
    r
}

unsafe extern "system" fn hk_res_release(self_: *mut IUnknown) -> u32 {
    // SAFETY: `self_` is a live COM interface whose Release slot was hooked by `hook_resource_release`.
    let Some(o) = (unsafe { orig_fn::<FnIUnknownRelease>(&T_RES_RELEASE, self_ as *mut _) }) else {
        return 0;
    };
    // SAFETY: Forwards the Release call to the original slot implementation.
    let r = unsafe { o(self_) };
    if r == 0 && mh_emu::topo_cache_enabled() {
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
    let mut hr = unsafe { o(self_, desc, root_sig, riid, pp_sig) };
    if has_mesh && hr < 0 {
        // Mirror C++ `Hk_DevCreateCommandSignature`: the runtime may reject
        // `DISPATCH_MESH` on GPUs without mesh shaders. Retry with a stand-in
        // signature using the exact same stride/layout/root signature but with
        // `DISPATCH_MESH` replaced by `DISPATCH` (only used as a key).
        let retry = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            // SAFETY: `desc_has_dispatch_mesh` validated `desc`, non-null
            // `p_argument_descs` and `num_argument_descs` within `1..=64`.
            let d = unsafe { &*desc };
            let count = d.num_argument_descs as usize;
            // SAFETY: Caller guarantees `num_argument_descs` readable entries.
            let args = unsafe { core::slice::from_raw_parts(d.p_argument_descs, count) };
            let mut standin: Vec<D3D12IndirectArgumentDesc> = args.to_vec();
            for a in &mut standin {
                if a.typ == D3D12_INDIRECT_ARGUMENT_TYPE_DISPATCH_MESH {
                    a.typ = D3D12_INDIRECT_ARGUMENT_TYPE_DISPATCH;
                }
            }
            let d2 = D3D12CommandSignatureDesc {
                p_argument_descs: standin.as_ptr(),
                ..*d
            };
            // SAFETY: `d2` and `standin` stay alive across the call; forwards
            // exact caller args except the stand-in DISPATCH descriptor list.
            let hr2 = unsafe { o(self_, &d2, root_sig, riid, pp_sig) };
            (hr2, standin)
        }));
        if let Ok((hr2, _standin)) = retry {
            mh_emu::cache::capture_log(
                "warn",
                &format!(
                    "emu: CreateCommandSignature(DISPATCH_MESH) rechazado hr=0x{:08x}; stand-in DISPATCH -> 0x{:08x}",
                    hr as u32, hr2 as u32
                ),
            );
            if hr2 >= 0 {
                hr = hr2;
            }
        }
    }
    let succeeded = hr >= 0;
    let sig = if succeeded && !pp_sig.is_null() {
        // SAFETY: Succeeded and `pp_sig` is a non-null output cell.
        unsafe { *pp_sig }
    } else {
        // Never read `*pp_sig` after a failed call.
        ptr::null_mut()
    };
    let mesh_registered = has_mesh && succeeded;
    let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        // SAFETY: `sig` is null or the successfully created signature; `desc`
        // and `root_sig` follow the original caller contract.
        unsafe {
            mh_emu::register_command_signature(sig, desc, root_sig, mesh_registered);
        }
    }));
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
    // Legacy `D3D12_GRAPHICS_PIPELINE_STATE_DESC` cannot carry MS/AS
    // subobjects, so it can never load a Mesh Shader PSO: pure passthrough.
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
    // Only intercept valid streams containing a Mesh Shader subobject; malformed
    // streams and non-mesh streams are forwarded to the original runtime method.
    let mut dev2_raw: *mut c_void = ptr::null_mut();
    let intercepted = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        // SAFETY: `desc` is readable per caller contract.
        let sv = unsafe { StreamView::parse(desc) };
        if !sv.ok || sv.find(D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_MS).is_none() {
            return None;
        }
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
        Some(hr)
    }));
    // SAFETY: Release the temporary reference from `GetDevice` even if the
    // emulator panicked; `release_raw` is a no-op for null.
    unsafe { release_raw(dev2_raw) };
    if let Ok(Some(hr)) = intercepted {
        return hr;
    }
    // SAFETY: Non-mesh stream forwarded to original COM method.
    unsafe { o(self_, name, desc, riid, pp_pso) }
}

// ---------------------------------------------------------------------------
// CommandQueue hooks
// ---------------------------------------------------------------------------
thread_local! {
    /// Active unhooked `ExecuteCommandLists` original for the current thread.
    static Q_EXEC_ORIG: Cell<Option<FnQExecuteCommandLists>> = const { Cell::new(None) };
    /// Whether the current trampoline already invoked the real original once.
    static Q_EXEC_ORIG_CALLED: Cell<bool> = const { Cell::new(false) };
}

unsafe extern "system" fn q_execute_command_lists_trampoline(
    queue: *mut ID3D12CommandQueue,
    num: u32,
    lists: *const *mut ID3D12CommandList,
) {
    let Some(real) = Q_EXEC_ORIG.with(|cell| cell.get()) else {
        return;
    };
    Q_EXEC_ORIG_CALLED.with(|called| called.set(true));
    // SAFETY: `real` is the unhooked original resolved from
    // `T_Q_EXECUTE_COMMAND_LISTS` for this call on this thread; arguments are
    // forwarded verbatim from the caller.
    unsafe { real(queue, num, lists) };
}

unsafe extern "system" fn hk_q_execute_command_lists(
    self_: *mut ID3D12CommandQueue,
    num: u32,
    lists: *const *mut ID3D12CommandList,
) {
    // SAFETY: `self_` is a live `ID3D12CommandQueue`.
    if let Some(o) = unsafe { orig_fn::<FnQExecuteCommandLists>(&T_Q_EXECUTE_COMMAND_LISTS, self_ as *mut _) } {
        let prev_orig = Q_EXEC_ORIG.with(|cell| cell.replace(Some(o)));
        let prev_called = Q_EXEC_ORIG_CALLED.with(|called| called.replace(false));
        let handled = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            // Re-arm command-list hooks if D3D12Core swapped any list vtable after
            // Reset/Close/reuse before submitting it to the GPU.
            if !lists.is_null() && num > 0 {
                for i in 0..num as usize {
                    // SAFETY: `lists` holds `num` readable command-list pointers per contract.
                    let cl = unsafe { *lists.add(i) };
                    if !cl.is_null() {
                        // SAFETY: `cl` is a live command list about to be submitted.
                        unsafe { ensure_command_list_hooked(cl as *mut c_void) };
                    }
                }
            }
            // SAFETY: Forwards exact caller arguments with `real` inside the
            // thread-local trampoline; records whether the original executed.
            unsafe {
                mh_emu::handle_execute_command_lists(
                    self_,
                    num,
                    lists,
                    q_execute_command_lists_trampoline,
                );
            }
        }));
        let orig_called = Q_EXEC_ORIG_CALLED.with(|called| called.replace(prev_called));
        Q_EXEC_ORIG.with(|cell| cell.set(prev_orig));
        if handled.is_err() {
            if !orig_called {
                // SAFETY: Fallback passthrough if unwind occurred before the
                // emulator invoked the original queue method.
                unsafe { o(self_, num, lists) };
            } else {
                // Never re-submit the same closed lists: the original already ran.
                mh_emu::cache::capture_log(
                    "warn",
                    "emu: ExecuteCommandLists panic tras invocar original; no se reenvia",
                );
            }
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

/// Restores tracked host pipeline state when emulation left either stage dirty.
/// `graphics`/`compute` select which stage(s) must be restored before the host
/// mutates or reuses the corresponding driver state.
///
/// # Safety
/// `cl` must be a live hooked `ID3D12GraphicsCommandList*`.
#[inline]
unsafe fn restore_host_state_if_emu_active(
    cl: *mut ID3D12GraphicsCommandList,
    graphics: bool,
    compute: bool,
) {
    if !track::any_emu_active() {
        return;
    }
    // SAFETY: `cl` is a live hooked command list; `make_emu_cl_ops` resolves unhooked originals.
    let ops = unsafe { make_emu_cl_ops(cl as *mut c_void) };
    if compute {
        // SAFETY: `cl` is live and `ops` holds unhooked originals.
        unsafe { mh_emu::restore_host_compute_state_if_dirty(cl, &ops) };
    }
    if graphics {
        // SAFETY: `cl` is live and `ops` holds unhooked originals.
        unsafe { mh_emu::restore_host_graphics_state_if_dirty(cl, &ops) };
    }
}

/// Opt-in `MESH_HYBRID_TRACE_ROOTS=1` trace for host `Set*Root*` setters.
#[inline]
fn trace_host_root(
    graphics: bool,
    idx: u32,
    kind: &str,
    cl: *mut ID3D12GraphicsCommandList,
) {
    if mh_emu::trace_roots_enabled() {
        mh_emu::trace_host_root_param(graphics, idx, kind, cl as usize);
    }
}

unsafe extern "system" fn hk_cl_query_interface(
    this: *mut IUnknown,
    riid: *const GUID,
    ppv: *mut *mut c_void,
) -> HRESULT {
    // SAFETY: `this` is a live COM interface whose slot 0 was hooked from T_CL_QUERY_INTERFACE.
    let Some(o) = (unsafe { orig_fn::<FnIUnknownQueryInterface>(&T_CL_QUERY_INTERFACE, this as *mut _) })
    else {
        // Defensive: QueryInterface contract reports unsupported IIDs with
        // E_NOINTERFACE so DXGI/swap-chain probing is not broken by E_FAIL.
        return E_NOINTERFACE;
    };
    // SAFETY: Forwards exact QueryInterface arguments to the original implementation.
    let hr = unsafe { o(this, riid, ppv) };
    if hr >= 0 && !ppv.is_null() && !riid.is_null() && !CL_QI_GUARD.with(|g| g.get()) {
        // SAFETY: Succeeded and `ppv` is a valid non-null output cell.
        let out = unsafe { *ppv };
        // SAFETY: `riid` is non-null and readable per COM QueryInterface contract.
        let hookable = riid_is_hookable_cl_qi(unsafe { &*riid });
        if !out.is_null() && hookable {
            // Caller owns the returned reference: patch its vtable in place, never Release it.
            // Keep post-hook idempotent to avoid recursive work during DXGI QI probes.
            // SAFETY: `out` is a live COM interface pointer returned by QueryInterface.
            let already_hooked = unsafe { cl_core_hooks_installed(out) };
            if !already_hooked {
                // SAFETY: `out` is a live command-list interface pointer missing hooks.
                unsafe { hook_command_list(out) };
            }
        }
    }
    hr
}

// Hito 10 (v0.10.1): limpieza de estado al destruir una CL sin haberla enviado.
// Solo se limpia cuando Release devuelve 0 (los releases temporales de QI no limpian).
unsafe extern "system" fn hk_cl_release(self_: *mut IUnknown) -> u32 {
    // Read the current vtable before the original Release may destroy the object.
    // SAFETY: `self_` is a live COM interface whose Release slot was hooked by `hook_command_list`.
    let vt = unsafe { vtable_ptr(self_ as *mut c_void) };
    // SAFETY: `self_` is a live COM interface whose Release slot was hooked by `hook_command_list`.
    let Some(o) = (unsafe { orig_fn::<FnIUnknownRelease>(&T_CL_RELEASE, self_ as *mut _) }) else {
        return 0;
    };
    // SAFETY: Forwards the Release call to the original slot implementation.
    let r = unsafe { o(self_) };
    let cl = self_ as usize;
    invalidate_cl_ops(cl);
    if r == 0 {
        cleanup_private_cl_vtable(cl);
        cleanup_cl_heap_vtable(cl);
        if vt != 0 && !crate::slottab::is_image_page(vt as *const c_void) {
            unregister_cl_vtable(vt);
        }
        mh_emu::on_cl_destroyed(self_ as *mut c_void);
    }
    r
}

unsafe extern "system" fn hk_cl_close(self_: *mut ID3D12GraphicsCommandList) -> HRESULT {
    // SAFETY: Flush any queued Barrier Fusion dispatches before closing the CL.
    unsafe { maybe_flush_pending(self_) };
    // SAFETY: Restore host state before Close so the driver does not retain
    // emulated root bindings/PSO/IB/topology across the close transition.
    unsafe { restore_host_state_if_emu_active(self_, true, true) };
    let trace = trace_cl_enabled();
    // SAFETY: `self_` is a live command list.
    let before_vt = if trace {
        unsafe { vtable_ptr(self_ as *mut c_void) }
    } else {
        0
    };
    // SAFETY: `self_` is a live command list.
    let Some(o) = (unsafe { orig_fn::<FnClClose>(&T_CL_CLOSE, self_ as *mut _) }) else {
        return E_FAIL;
    };
    // SAFETY: Passthrough to original COM method.
    let hr = unsafe { o(self_) };
    invalidate_cl_ops(self_ as usize);
    if hr >= 0 {
        mh_emu::track::on_cmd_close(self_ as usize);
    }
    // D3D12Core may swap the vtable on OPEN -> CLOSED; re-hook the current vtable.
    // SAFETY: `self_` is still a live command list after Close.
    unsafe { hook_command_list(self_ as *mut c_void) };
    // SAFETY: `self_` is a live command list after Close/hooking.
    record_cl_heap_vtable(self_ as usize, unsafe { vtable_ptr(self_ as *mut c_void) });
    if trace {
        // SAFETY: `self_` is a live command list.
        let after_vt = unsafe { vtable_ptr(self_ as *mut c_void) };
        if before_vt != after_vt {
            // SAFETY: `self_` is a live command list.
            let (has6, has7, hooked) = unsafe { cl_trace_flags(self_ as *mut c_void) };
            // SAFETY: `self_` is a live command list.
            let typ = unsafe { cl_get_type(self_ as *mut c_void) };
            emit_cl_trace(
                "close_vtable_change",
                self_ as usize,
                before_vt,
                after_vt,
                typ,
                has6,
                has7,
                hooked,
            );
        }
    }
    hr
}

unsafe extern "system" fn hk_cl_reset(
    self_: *mut ID3D12GraphicsCommandList,
    alloc: *mut c_void,
    init_pso: *mut c_void,
) -> HRESULT {
    let trace = trace_cl_enabled();
    // SAFETY: `self_` is a live command list.
    let before_vt = if trace {
        unsafe { vtable_ptr(self_ as *mut c_void) }
    } else {
        0
    };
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
    invalidate_cl_ops(self_ as usize);
    if hr >= 0 {
        mh_emu::on_cl_reset(self_ as *mut c_void);
        track::on_cmd_reset(self_ as usize, init_pso as usize);
        // D3D12Core may swap the vtable on CLOSED -> OPEN: re-hook the current vtable.
        // SAFETY: `self_` is a live command list after a successful Reset.
        unsafe { hook_command_list(self_ as *mut c_void) };
        // SAFETY: `self_` is a live command list after Reset/hooking.
        record_cl_heap_vtable(self_ as usize, unsafe { vtable_ptr(self_ as *mut c_void) });
        if trace {
            // SAFETY: `self_` is a live command list.
            let after_vt = unsafe { vtable_ptr(self_ as *mut c_void) };
            if before_vt != after_vt {
                // SAFETY: `self_` is a live command list.
                let (has6, has7, hooked) = unsafe { cl_trace_flags(self_ as *mut c_void) };
                // SAFETY: `self_` is a live command list.
                let typ = unsafe { cl_get_type(self_ as *mut c_void) };
                emit_cl_trace(
                    "reset_vtable_change",
                    self_ as usize,
                    before_vt,
                    after_vt,
                    typ,
                    has6,
                    has7,
                    hooked,
                );
            }
        }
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
        invalidate_cl_ops(self_ as usize);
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
    // SAFETY: Flush deferred Barrier Fusion dispatches before the game's DrawIndexedInstanced.
    unsafe { maybe_flush_pending(self_) };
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
    // SAFETY: Flush deferred Barrier Fusion dispatches before the game's Dispatch.
    unsafe { maybe_flush_pending(self_) };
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
    // SAFETY: A bundle inherits any state it does not override (PSO, root
    // signature/arguments, descriptor heaps, IB/topology). Restore host state
    // before executing it so it never inherits emulated internal state.
    unsafe { restore_host_state_if_emu_active(self_, true, true) };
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
    // SAFETY: Host heaps replace emulated bindings; restore host RS/PSO/IB/topology first.
    unsafe { restore_host_state_if_emu_active(self_, true, true) };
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
    // SAFETY: Restore host graphics state before starting the pass so the
    // driver never pairs the render pass with an emulated internal PSO or root
    // signature. Compute state is untouched by render passes.
    unsafe {
        restore_host_state_if_emu_active(self_ as *mut ID3D12GraphicsCommandList, true, false)
    };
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
    // SAFETY: Flush pending dispatches before topology change.
    unsafe { maybe_flush_pending(self_) };
    // SAFETY: Restore host graphics state before tracking and forwarding the new topology.
    unsafe { restore_host_state_if_emu_active(self_, true, false) };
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
        // SAFETY: Restore tracked host RS/bindings/IB/topology before the new PSO
        // is bound so the driver never sees emulated state paired with a host PSO.
        unsafe { restore_host_state_if_emu_active(self_, true, true) };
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

unsafe extern "system" fn hk_cl_barrier(
    self_: *mut ID3D12GraphicsCommandList7,
    num_groups: u32,
    groups: *const D3D12BarrierGroup,
) {
    // SAFETY: Flush deferred Barrier Fusion dispatches and restore emu state before
    // an Enhanced Barrier so the GPU barrier is not reordered across emulated work.
    unsafe { maybe_flush_pending(self_ as *mut ID3D12GraphicsCommandList) };
    if mh_emu::topo_cache_enabled() {
        // Mark this CL so TopologyCache enters fail-safe (no mixing legacy/enhanced).
        mh_emu::track::on_cl_enhanced_barrier(self_ as usize);
    }
    if track::any_emu_active() {
        // SAFETY: `self_` is a live hooked command list.
        let ops = unsafe { make_emu_cl_ops(self_ as *mut c_void) };
        // SAFETY: Restores game state if an emulated dispatch left emu state active.
        unsafe { mh_emu::flush_emu_state_if_active(self_ as *mut ID3D12GraphicsCommandList, &ops) };
    }
    if mh_emu::topo_cache_enabled() {
        // SAFETY: Caller passes `num_groups` readable `D3D12_BARRIER_GROUP` entries (or null).
        unsafe {
            scan_barrier_groups(
                groups,
                num_groups,
                || mh_emu::notify_resource_mutated(0),
                mh_emu::notify_resource_mutated,
            );
        }
    }
    // SAFETY: `self_` is a live hooked `ID3D12GraphicsCommandList7`.
    if let Some(o) = unsafe { orig_fn::<FnClBarrier>(&T_CL_BARRIER, self_ as *mut _) } {
        // SAFETY: Forwards exact arguments to the original Barrier implementation.
        unsafe { o(self_, num_groups, groups) };
    }
}

unsafe extern "system" fn hk_cl_set_compute_rs(
    self_: *mut ID3D12GraphicsCommandList,
    rs: *mut c_void,
) {
    // SAFETY: Flush pending dispatches before compute root signature change.
    unsafe { maybe_flush_pending(self_) };
    if mh_emu::trace_roots_enabled() {
        mh_emu::trace_cl_rs_event(self_ as usize, "host_cs_rs", false, rs as usize);
    }
    let (_, c_active) = mh_emu::cl_stage_emu_flags(self_ as *mut c_void);
    if c_active {
        // SAFETY: `self_` is a live hooked command list.
        let ops = unsafe { make_emu_cl_ops(self_ as *mut c_void) };
        // SAFETY: Restores host PSO and drops emulated compute bindings before tracking.
        unsafe { mh_emu::prepare_new_compute_root_signature(self_, &ops) };
    }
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
    // SAFETY: Flush pending dispatches before graphics root signature change.
    unsafe { maybe_flush_pending(self_) };
    if mh_emu::trace_roots_enabled() {
        mh_emu::trace_cl_rs_event(self_ as usize, "host_gfx_rs", true, rs as usize);
    }
    let (g_active, _) = mh_emu::cl_stage_emu_flags(self_ as *mut c_void);
    if g_active {
        // SAFETY: `self_` is a live hooked command list.
        let ops = unsafe { make_emu_cl_ops(self_ as *mut c_void) };
        // SAFETY: Restores host PSO/IB/topology and drops emulated graphics bindings before tracking.
        unsafe { mh_emu::prepare_new_graphics_root_signature(self_, &ops) };
    }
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
    let (_, c_active) = mh_emu::cl_stage_emu_flags(self_ as *mut c_void);
    if c_active {
        // Emulation owns the driver state: track only; the host is restored by
        // replaying tracked state on the next non-dispatch command.
        trace_host_root(false, idx, "SetComputeRootDescriptorTable", self_);
        track::on_cmd_root_table(self_ as usize, false, idx, desc.ptr);
        return;
    }
    // SAFETY: Flush deferred Barrier Fusion dispatches before host root bind.
    unsafe { maybe_flush_pending(self_) };
    trace_host_root(false, idx, "SetComputeRootDescriptorTable", self_);
    // SAFETY: Restore dirty host compute state before tracking/forwarding the new table.
    unsafe { restore_host_state_if_emu_active(self_, false, true) };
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
    let (g_active, _) = mh_emu::cl_stage_emu_flags(self_ as *mut c_void);
    if g_active {
        // Emulation owns the driver state: track only; the host is restored by
        // replaying tracked state on the next non-dispatch command.
        trace_host_root(true, idx, "SetGraphicsRootDescriptorTable", self_);
        track::on_cmd_root_table(self_ as usize, true, idx, desc.ptr);
        return;
    }
    // SAFETY: Flush deferred Barrier Fusion dispatches before host root bind.
    unsafe { maybe_flush_pending(self_) };
    trace_host_root(true, idx, "SetGraphicsRootDescriptorTable", self_);
    // SAFETY: Restore dirty host graphics state before tracking/forwarding the new table.
    unsafe { restore_host_state_if_emu_active(self_, true, false) };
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
    let (_, c_active) = mh_emu::cl_stage_emu_flags(self_ as *mut c_void);
    if c_active {
        // Emulation owns the driver state: track only; the host is restored by
        // replaying tracked state on the next non-dispatch command.
        trace_host_root(false, idx, "SetComputeRoot32BitConstant", self_);
        track::on_cmd_root_const1(self_ as usize, false, idx, src, off);
        return;
    }
    // SAFETY: Flush deferred Barrier Fusion dispatches before host root bind.
    unsafe { maybe_flush_pending(self_) };
    trace_host_root(false, idx, "SetComputeRoot32BitConstant", self_);
    // SAFETY: Restore dirty host compute state before tracking/forwarding the new constant.
    unsafe { restore_host_state_if_emu_active(self_, false, true) };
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
    let (g_active, _) = mh_emu::cl_stage_emu_flags(self_ as *mut c_void);
    if g_active {
        // Emulation owns the driver state: track only; the host is restored by
        // replaying tracked state on the next non-dispatch command.
        trace_host_root(true, idx, "SetGraphicsRoot32BitConstant", self_);
        track::on_cmd_root_const1(self_ as usize, true, idx, src, off);
        return;
    }
    // SAFETY: Flush deferred Barrier Fusion dispatches before host root bind.
    unsafe { maybe_flush_pending(self_) };
    trace_host_root(true, idx, "SetGraphicsRoot32BitConstant", self_);
    // SAFETY: Restore dirty host graphics state before tracking/forwarding the new constant.
    unsafe { restore_host_state_if_emu_active(self_, true, false) };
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
    let (_, c_active) = mh_emu::cl_stage_emu_flags(self_ as *mut c_void);
    if c_active {
        // Emulation owns the driver state: track only; the host is restored by
        // replaying tracked state on the next non-dispatch command.
        trace_host_root(false, idx, "SetComputeRoot32BitConstants", self_);
        if !src.is_null() && num > 0 {
            // SAFETY: Caller guarantees `num` readable `u32` constants at `src`.
            let vals = unsafe { core::slice::from_raw_parts(src as *const u32, num as usize) };
            track::on_cmd_root_const_n(self_ as usize, false, idx, vals, off);
        }
        return;
    }
    // SAFETY: Flush deferred Barrier Fusion dispatches before host root bind.
    unsafe { maybe_flush_pending(self_) };
    trace_host_root(false, idx, "SetComputeRoot32BitConstants", self_);
    // SAFETY: Restore dirty host compute state before tracking/forwarding the new constants.
    unsafe { restore_host_state_if_emu_active(self_, false, true) };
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
    let (g_active, _) = mh_emu::cl_stage_emu_flags(self_ as *mut c_void);
    if g_active {
        // Emulation owns the driver state: track only; the host is restored by
        // replaying tracked state on the next non-dispatch command.
        trace_host_root(true, idx, "SetGraphicsRoot32BitConstants", self_);
        if !src.is_null() && num > 0 {
            // SAFETY: Caller guarantees `num` readable `u32` constants at `src`.
            let vals = unsafe { core::slice::from_raw_parts(src as *const u32, num as usize) };
            track::on_cmd_root_const_n(self_ as usize, true, idx, vals, off);
        }
        return;
    }
    // SAFETY: Flush deferred Barrier Fusion dispatches before host root bind.
    unsafe { maybe_flush_pending(self_) };
    trace_host_root(true, idx, "SetGraphicsRoot32BitConstants", self_);
    // SAFETY: Restore dirty host graphics state before tracking/forwarding the new constants.
    unsafe { restore_host_state_if_emu_active(self_, true, false) };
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
    let (_, c_active) = mh_emu::cl_stage_emu_flags(self_ as *mut c_void);
    if c_active {
        // Emulation owns the driver state: track only; the host is restored by
        // replaying tracked state on the next non-dispatch command.
        trace_host_root(false, idx, "SetComputeRootConstantBufferView", self_);
        track::on_cmd_root_va(self_ as usize, false, 0, idx, va);
        return;
    }
    // SAFETY: Flush deferred Barrier Fusion dispatches before host root bind.
    unsafe { maybe_flush_pending(self_) };
    trace_host_root(false, idx, "SetComputeRootConstantBufferView", self_);
    // SAFETY: Restore dirty host compute state before tracking/forwarding the new CBV.
    unsafe { restore_host_state_if_emu_active(self_, false, true) };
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
    let (g_active, _) = mh_emu::cl_stage_emu_flags(self_ as *mut c_void);
    if g_active {
        // Emulation owns the driver state: track only; the host is restored by
        // replaying tracked state on the next non-dispatch command.
        trace_host_root(true, idx, "SetGraphicsRootConstantBufferView", self_);
        track::on_cmd_root_va(self_ as usize, true, 0, idx, va);
        return;
    }
    // SAFETY: Flush deferred Barrier Fusion dispatches before host root bind.
    unsafe { maybe_flush_pending(self_) };
    trace_host_root(true, idx, "SetGraphicsRootConstantBufferView", self_);
    // SAFETY: Restore dirty host graphics state before tracking/forwarding the new CBV.
    unsafe { restore_host_state_if_emu_active(self_, true, false) };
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
    let (_, c_active) = mh_emu::cl_stage_emu_flags(self_ as *mut c_void);
    if c_active {
        // Emulation owns the driver state: track only; the host is restored by
        // replaying tracked state on the next non-dispatch command.
        trace_host_root(false, idx, "SetComputeRootShaderResourceView", self_);
        track::on_cmd_root_va(self_ as usize, false, 1, idx, va);
        return;
    }
    // SAFETY: Flush deferred Barrier Fusion dispatches before host root bind.
    unsafe { maybe_flush_pending(self_) };
    trace_host_root(false, idx, "SetComputeRootShaderResourceView", self_);
    // SAFETY: Restore dirty host compute state before tracking/forwarding the new SRV.
    unsafe { restore_host_state_if_emu_active(self_, false, true) };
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
    let (g_active, _) = mh_emu::cl_stage_emu_flags(self_ as *mut c_void);
    if g_active {
        // Emulation owns the driver state: track only; the host is restored by
        // replaying tracked state on the next non-dispatch command.
        trace_host_root(true, idx, "SetGraphicsRootShaderResourceView", self_);
        track::on_cmd_root_va(self_ as usize, true, 1, idx, va);
        return;
    }
    // SAFETY: Flush deferred Barrier Fusion dispatches before host root bind.
    unsafe { maybe_flush_pending(self_) };
    trace_host_root(true, idx, "SetGraphicsRootShaderResourceView", self_);
    // SAFETY: Restore dirty host graphics state before tracking/forwarding the new SRV.
    unsafe { restore_host_state_if_emu_active(self_, true, false) };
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
    let (_, c_active) = mh_emu::cl_stage_emu_flags(self_ as *mut c_void);
    if c_active {
        // Emulation owns the driver state: track only; the host is restored by
        // replaying tracked state on the next non-dispatch command.
        trace_host_root(false, idx, "SetComputeRootUnorderedAccessView", self_);
        track::on_cmd_root_va(self_ as usize, false, 2, idx, va);
        return;
    }
    // SAFETY: Flush deferred Barrier Fusion dispatches before host root bind.
    unsafe { maybe_flush_pending(self_) };
    trace_host_root(false, idx, "SetComputeRootUnorderedAccessView", self_);
    // SAFETY: Restore dirty host compute state before tracking/forwarding the new UAV.
    unsafe { restore_host_state_if_emu_active(self_, false, true) };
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
    let (g_active, _) = mh_emu::cl_stage_emu_flags(self_ as *mut c_void);
    if g_active {
        // Emulation owns the driver state: track only; the host is restored by
        // replaying tracked state on the next non-dispatch command.
        trace_host_root(true, idx, "SetGraphicsRootUnorderedAccessView", self_);
        track::on_cmd_root_va(self_ as usize, true, 2, idx, va);
        return;
    }
    // SAFETY: Flush deferred Barrier Fusion dispatches before host root bind.
    unsafe { maybe_flush_pending(self_) };
    trace_host_root(true, idx, "SetGraphicsRootUnorderedAccessView", self_);
    // SAFETY: Restore dirty host graphics state before tracking/forwarding the new UAV.
    unsafe { restore_host_state_if_emu_active(self_, true, false) };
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
    // SAFETY: Flush pending dispatches before index buffer change.
    unsafe { maybe_flush_pending(self_) };
    // SAFETY: Restore host graphics state (IB/topology/RS/PSO) before tracking/forwarding.
    unsafe { restore_host_state_if_emu_active(self_, true, false) };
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
    // SAFETY: Flush pending dispatches before vertex buffer change.
    unsafe { maybe_flush_pending(self_) };
    // SAFETY: Restore host graphics state (IB/topology/RS/PSO) before tracking/forwarding.
    unsafe { restore_host_state_if_emu_active(self_, true, false) };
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
    if sig.is_null() {
        // SAFETY: Flush pending Barrier Fusion dispatches before fail-safe return.
        unsafe { maybe_flush_pending(self_) };
        // Fail-safe: never forward a null command signature to native
        // `ExecuteIndirect` (NV driver dereferences it and crashes on `rcx=-1`).
        mh_emu::cache::capture_log("warn", "emu: ExecuteIndirect(sig=null) omitido (fail-safe)");
        return;
    }
    let is_mesh_sig = mh_emu::is_mesh_command_signature(sig);
    if !is_mesh_sig {
        // SAFETY: Flush pending Barrier Fusion dispatches before native ExecuteIndirect.
        // Mesh signatures are left to the engine so consecutive fallback calls can fuse.
        unsafe { maybe_flush_pending(self_) };
    }
    // Default to `Failed` for mesh signatures so a panic inside the emulator
    // can never fall through to native `ExecuteIndirect` with a mesh signature.
    let mut outcome = if is_mesh_sig {
        mh_emu::ExecuteIndirectOutcome::Failed
    } else {
        mh_emu::ExecuteIndirectOutcome::NotMesh
    };
    let mut reason: &'static str = if is_mesh_sig {
        "default_failed"
    } else {
        "not_mesh"
    };
    let handled = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        // SAFETY: Arguments match `ExecuteIndirect` contract; `self_` is a live hooked CL.
        let (new_outcome, new_reason) = unsafe {
            mh_emu::try_handle_execute_indirect_mesh_reason(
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
        outcome = new_outcome;
        reason = new_reason;
    }));
    if handled.is_err() {
        if is_mesh_sig {
            mh_emu::cache::capture_log(
                "warn",
                "emu: ExecuteIndirect(DISPATCH_MESH) panic; se omite sin llamar nativo",
            );
            outcome = mh_emu::ExecuteIndirectOutcome::Failed;
            reason = "panic";
        } else {
            outcome = mh_emu::ExecuteIndirectOutcome::NotMesh;
            reason = "not_mesh";
        }
    }
    match outcome {
        mh_emu::ExecuteIndirectOutcome::Emulated => {
            mh_emu::cache::capture_dispatch_mesh_reason(max_count, 1, 1, true, true, "none");
            return;
        }
        mh_emu::ExecuteIndirectOutcome::Failed => {
            mh_emu::cache::capture_dispatch_mesh_reason(max_count, 1, 1, false, true, reason);
            return; // Never invoke native ExecuteIndirect(DISPATCH_MESH) on non-mesh GPUs.
        }
        mh_emu::ExecuteIndirectOutcome::NotMesh => {}
    }
    if track::any_emu_active() {
        // SAFETY: `self_` is a live hooked command list.
        let ops = unsafe { make_emu_cl_ops(self_ as *mut c_void) };
        // SAFETY: Restores game state if an emulated dispatch left emu state active.
        unsafe { mh_emu::flush_emu_state_if_active(self_, &ops) };
    }
    // SAFETY: `self_` is a live command list and `sig` is non-null (checked above).
    if sig.is_null() {
        return;
    }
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
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        // SAFETY: `self_` is a live hooked `ID3D12GraphicsCommandList6*`.
        let ops = unsafe { make_emu_cl_ops(self_ as *mut c_void) };
        // SAFETY: `self_` and `ops` are valid per contract.
        unsafe { mh_emu::handle_dispatch_mesh_reason(self_, x, y, z, &ops) }
    }));
    let (emulated, reason) = match result {
        Ok((emulated, reason)) => (emulated, reason),
        Err(_) => (false, "panic"),
    };
    mh_emu::cache::capture_dispatch_mesh_reason(x, y, z, emulated, false, reason);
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
        // SAFETY: Succeeded and `pp_dev` is a non-null output cell.
        let dev = unsafe { *pp_dev };
        if !dev.is_null() {
            let trace = trace_cl_enabled();
            // SAFETY: `dev` is the newly created device.
            let before_vt = if trace { unsafe { vtable_ptr(dev) } } else { 0 };
            // SAFETY: `dev` is the newly created device.
            unsafe { hook_device(dev) };
            if trace {
                // SAFETY: `dev` is a live device interface.
                let after_vt = unsafe { vtable_ptr(dev) };
                // SAFETY: `dev` is a live device interface.
                let hooked = unsafe { device_direct_hooks_installed(dev) };
                emit_cl_trace(
                    "device_factory_create_device",
                    dev as usize,
                    before_vt,
                    after_vt,
                    u32::MAX,
                    false,
                    false,
                    hooked,
                );
            }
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

/// Test-only: clears every global [`SlotTab`] so hook tests start from a clean
/// canonical-original state. Callers must hold `slottab::lock_tests()`.
#[cfg(test)]
fn reset_all_hook_tables_for_tests() {
    let tabs: [&SlotTab; 54] = [
        &T_DEV_CREATE_COMMAND_QUEUE,
        &T_DEV_CREATE_GRAPHICS_PSO,
        &T_DEV_CREATE_COMPUTE_PSO,
        &T_DEV_CREATE_COMMAND_LIST,
        &T_DEV_CHECK_FEATURE_SUPPORT,
        &T_DEV_CREATE_DESCRIPTOR_HEAP,
        &T_DEV_CREATE_ROOT_SIGNATURE,
        &T_DEV_CREATE_CBV,
        &T_DEV_CREATE_SRV,
        &T_DEV_CREATE_UAV,
        &T_DEV_CREATE_COMMITTED_RESOURCE,
        &T_DEV_CREATE_PLACED_RESOURCE,
        &T_DEV_CREATE_RESERVED_RESOURCE,
        &T_DEV_CREATE_COMMAND_SIGNATURE,
        &T_DEV_CREATE_PIPELINE_LIBRARY,
        &T_DEV_CREATE_PIPELINE_STATE,
        &T_DEV_CREATE_COMMAND_LIST1,
        &T_DEV_CREATE_COMMITTED_RESOURCE1,
        &T_DEV_CREATE_COMMITTED_RESOURCE2,
        &T_DEV_CREATE_PLACED_RESOURCE1,
        &T_DEV_CREATE_COMMAND_QUEUE1,
        &T_DEV_QUERY_INTERFACE,
        &T_Q_EXECUTE_COMMAND_LISTS,
        &T_PL_STORE_PIPELINE,
        &T_PL_LOAD_GRAPHICS_PIPELINE,
        &T_PL_LOAD_COMPUTE_PIPELINE,
        &T_PL_LOAD_PIPELINE,
        &T_CL_CLOSE,
        &T_CL_RESET,
        &T_CL_CLEAR_STATE,
        &T_CL_DRAW_INSTANCED,
        &T_CL_DRAW_INDEXED_INSTANCED,
        &T_CL_DISPATCH,
        &T_CL_COPY_BUFFER_REGION,
        &T_CL_COPY_TEXTURE_REGION,
        &T_CL_COPY_RESOURCE,
        &T_CL_RESOLVE_SUBRESOURCE,
        &T_CL_IA_SET_PRIMITIVE_TOPOLOGY,
        &T_CL_RS_SET_VIEWPORTS,
        &T_CL_RS_SET_SCISSOR_RECTS,
        &T_CL_OM_SET_BLEND_FACTOR,
        &T_CL_OM_SET_STENCIL_REF,
        &T_CL_SET_PIPELINE_STATE,
        &T_CL_RESOURCE_BARRIER,
        &T_CL_EXECUTE_BUNDLE,
        &T_CL_SET_DESCRIPTOR_HEAPS,
        &T_CL_SET_COMPUTE_RS,
        &T_CL_SET_GRAPHICS_RS,
        &T_CL_IA_SET_INDEX_BUFFER,
        &T_CL_IA_SET_VERTEX_BUFFERS,
        &T_CL_OM_SET_RENDER_TARGETS,
        &T_CL_CLEAR_DSV,
        &T_CL_CLEAR_RTV,
        &T_CL_CLEAR_UAV_UINT,
    ];
    for tab in tabs {
        tab.reset_for_tests();
    }
    for tab in [
        &T_CL_CLEAR_UAV_FLOAT,
        &T_CL_DISCARD_RESOURCE,
        &T_CL_BEGIN_QUERY,
        &T_CL_END_QUERY,
        &T_CL_RESOLVE_QUERY_DATA,
        &T_CL_SET_PREDICATION,
        &T_CL_EXECUTE_INDIRECT,
        &T_CL_BEGIN_RENDER_PASS,
        &T_CL_END_RENDER_PASS,
        &T_CL_DISPATCH_MESH,
        &T_CL_BARRIER,
        &T_CL_RELEASE,
        &T_CL_QUERY_INTERFACE,
        &T_RES_RELEASE,
        &T_DEV_RELEASE,
        &T_FAC_CREATE_DEVICE,
        &T_SDK_CREATE_DEVICE_FACTORY,
    ] {
        tab.reset_for_tests();
    }
    for tab in &T_CL_SET_ROOT {
        tab.reset_for_tests();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::slottab::lock_tests;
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

    use mh_d3d12_raw::guids::guid_eq;
    use mh_d3d12_raw::guids::IID_ID3D12_COMMAND_SIGNATURE;
    use mh_d3d12_raw::types::{
        D3D12BarrierGroupUnion, D3D12_BARRIER_ACCESS_SHADER_RESOURCE, E_NOINTERFACE,
    };
    use windows_sys::Win32::Foundation::{HINSTANCE, HWND};
    use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        CreateWindowExW, DefWindowProcW, DestroyWindow, RegisterClassExW, UnregisterClassW,
        CS_HREDRAW, CS_VREDRAW, WS_OVERLAPPEDWINDOW, WNDCLASSEXW,
    };

    #[repr(C)]
    struct FakeComObject {
        vtbl: *const c_void,
        caps: u32,
        alt: *mut FakeComObject,
        swap_to: *const c_void,
    }

    const CAP_GRAPHICS: u32 = 1;
    const CAP_LIST4: u32 = 2;
    const CAP_LIST6: u32 = 4;
    const CAP_LIST7: u32 = 8;

    static FAKE_QI_CALLS: AtomicUsize = AtomicUsize::new(0);
    static FAKE_BARRIER_CALLS: AtomicUsize = AtomicUsize::new(0);
    static FAKE_CLOSE_CALLS: AtomicUsize = AtomicUsize::new(0);
    static FAKE_RESET_CALLS: AtomicUsize = AtomicUsize::new(0);
    static FAKE_CMD_SIG_CALLS: AtomicUsize = AtomicUsize::new(0);
    static FAKE_CMD_SIG_LAST_WAS_MESH: AtomicBool = AtomicBool::new(false);
    static FAKE_CMD_SIG_ACCEPT_STANDIN: AtomicBool = AtomicBool::new(false);
    static FAKE_CMD_SIG_OUT: AtomicUsize = AtomicUsize::new(0);
    static FAKE_EXEC_INDIRECT_CALLS: AtomicUsize = AtomicUsize::new(0);

    unsafe extern "system" fn fake_orig_create_command_signature(
        _this: *mut ID3D12Device,
        desc: *const D3D12CommandSignatureDesc,
        _root: *mut c_void,
        _riid: *const GUID,
        pp_sig: *mut *mut c_void,
    ) -> HRESULT {
        FAKE_CMD_SIG_CALLS.fetch_add(1, Ordering::Relaxed);
        let mut is_mesh = false;
        let mut has_dispatch = false;
        if !desc.is_null() {
            // SAFETY: Fake test descriptors are valid stack structs.
            let d = unsafe { &*desc };
            let n = d.num_argument_descs as usize;
            if !d.p_argument_descs.is_null() && n > 0 && n <= 64 {
                // SAFETY: Caller passed `n` readable argument descriptors.
                let args = unsafe { core::slice::from_raw_parts(d.p_argument_descs, n) };
                for a in args {
                    if a.typ == D3D12_INDIRECT_ARGUMENT_TYPE_DISPATCH_MESH {
                        is_mesh = true;
                    }
                    if a.typ == D3D12_INDIRECT_ARGUMENT_TYPE_DISPATCH {
                        has_dispatch = true;
                    }
                }
            }
        }
        FAKE_CMD_SIG_LAST_WAS_MESH.store(is_mesh, Ordering::Relaxed);
        if is_mesh {
            return E_FAIL;
        }
        if has_dispatch
            && FAKE_CMD_SIG_ACCEPT_STANDIN.load(Ordering::Relaxed)
            && !pp_sig.is_null()
        {
            let out = FAKE_CMD_SIG_OUT.load(Ordering::Relaxed) as *mut c_void;
            // SAFETY: `pp_sig` is non-null in the success test.
            unsafe { *pp_sig = out };
            return 0;
        }
        E_FAIL
    }

    unsafe extern "system" fn fake_orig_exec_indirect_a(
        _this: *mut ID3D12GraphicsCommandList,
        _sig: *mut c_void,
        _max_count: u32,
        _arg_buf: *mut c_void,
        _arg_off: u64,
        _cnt_buf: *mut c_void,
        _cnt_off: u64,
    ) {
        FAKE_EXEC_INDIRECT_CALLS.fetch_add(1, Ordering::Relaxed);
    }

    unsafe extern "system" fn fake_orig_exec_indirect_b(
        _this: *mut ID3D12GraphicsCommandList,
        _sig: *mut c_void,
        _max_count: u32,
        _arg_buf: *mut c_void,
        _arg_off: u64,
        _cnt_buf: *mut c_void,
        _cnt_off: u64,
    ) {
        FAKE_EXEC_INDIRECT_CALLS.fetch_add(100, Ordering::Relaxed);
    }

    unsafe extern "system" fn fake_query_interface(
        this: *mut IUnknown,
        riid: *const GUID,
        ppv: *mut *mut c_void,
    ) -> HRESULT {
        FAKE_QI_CALLS.fetch_add(1, Ordering::Relaxed);
        if ppv.is_null() || riid.is_null() {
            return E_FAIL;
        }
        // SAFETY: Fake objects passed to the hooks start with `FakeComObject`.
        let (caps, alt) = unsafe {
            let obj = this as *const FakeComObject;
            ((*obj).caps, (*obj).alt)
        };
        // SAFETY: `riid` is non-null and readable per COM QueryInterface contract.
        let iid = unsafe { &*riid };
        let ok = if guid_eq(iid, &IID_IUNKNOWN) {
            true
        } else if guid_eq(iid, &IID_ID3D12_GRAPHICS_COMMAND_LIST) {
            caps & (CAP_GRAPHICS | CAP_LIST4 | CAP_LIST6 | CAP_LIST7) != 0
        } else if guid_eq(iid, &IID_ID3D12_GRAPHICS_COMMAND_LIST4) {
            caps & (CAP_LIST4 | CAP_LIST6 | CAP_LIST7) != 0
        } else if guid_eq(iid, &IID_ID3D12_GRAPHICS_COMMAND_LIST6) {
            caps & (CAP_LIST6 | CAP_LIST7) != 0
        } else if guid_eq(iid, &IID_ID3D12_GRAPHICS_COMMAND_LIST7) {
            caps & CAP_LIST7 != 0
        } else {
            false
        };
        if !ok {
            return E_NOINTERFACE;
        }
        let out = if alt.is_null() {
            this as *mut c_void
        } else {
            alt as *mut c_void
        };
        // SAFETY: Caller passed a writable out-pointer per the COM QueryInterface contract.
        unsafe { *ppv = out };
        0
    }

    unsafe extern "system" fn fake_add_ref(_this: *mut IUnknown) -> u32 {
        2
    }

    unsafe extern "system" fn fake_release(_this: *mut IUnknown) -> u32 {
        1
    }

    unsafe extern "system" fn fake_unused_slot() {}

    unsafe extern "system" fn fake_orig_barrier(
        _this: *mut ID3D12GraphicsCommandList7,
        _num_groups: u32,
        _groups: *const D3D12BarrierGroup,
    ) {
        FAKE_BARRIER_CALLS.fetch_add(1, Ordering::Relaxed);
    }

    unsafe extern "system" fn fake_orig_close(
        _this: *mut ID3D12GraphicsCommandList,
    ) -> HRESULT {
        FAKE_CLOSE_CALLS.fetch_add(1, Ordering::Relaxed);
        0
    }

    unsafe extern "system" fn fake_orig_reset(
        this: *mut ID3D12GraphicsCommandList,
        _alloc: *mut c_void,
        _pso: *mut c_void,
    ) -> HRESULT {
        FAKE_RESET_CALLS.fetch_add(1, Ordering::Relaxed);
        // SAFETY: Fake command lists are `FakeComObject` values with `vtbl` at offset 0.
        unsafe {
            let obj = this as *mut FakeComObject;
            let next = (*obj).swap_to;
            if !next.is_null() {
                (*obj).vtbl = next;
                (*obj).swap_to = ptr::null();
            }
        }
        0
    }

    fn make_vtable() -> &'static mut [*mut c_void; 81] {
        let vtbl: &'static mut [*mut c_void; 81] =
            Box::leak(Box::new([fake_unused_slot as *const () as *mut c_void; 81]));
        vtbl[0] = fake_query_interface as *const () as *mut c_void;
        vtbl[1] = fake_add_ref as *const () as *mut c_void;
        vtbl[2] = fake_release as *const () as *mut c_void;
        vtbl
    }

    fn fake_cl(vtbl: *const c_void, caps: u32) -> FakeComObject {
        FakeComObject {
            vtbl,
            caps,
            alt: ptr::null_mut(),
            swap_to: ptr::null(),
        }
    }

    #[test]
    fn hook_command_list_installs_every_graphics_cl_hook() {
        let _serial = lock_tests();
        reset_all_hook_tables_for_tests();
        let vtbl = make_vtable();
        let mut obj = fake_cl(
            vtbl.as_ptr() as *const c_void,
            CAP_GRAPHICS | CAP_LIST4 | CAP_LIST6 | CAP_LIST7,
        );
        // SAFETY: `obj` is a live COM-like object with an 81-slot writable vtable; only our
        // fake QueryInterface/AddRef/Release implementations are invoked during hooking.
        unsafe { hook_command_list(&mut obj as *mut FakeComObject as *mut c_void) };

        let hook_of = |f: *const ()| f as *mut c_void;
        assert_eq!(
            vtbl[slots::UNKNOWN_QUERY_INTERFACE],
            hook_of(hk_cl_query_interface as *const ())
        );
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
        assert_eq!(
            vtbl[slots::CL_BARRIER],
            hook_of(hk_cl_barrier as *const ())
        );
        assert!(FAKE_QI_CALLS.load(Ordering::Relaxed) >= 1);
    }

    #[test]
    fn barrier_hook_only_installed_with_list7_and_invokes_original() {
        let _serial = lock_tests();
        reset_all_hook_tables_for_tests();
        let vt6 = make_vtable();
        let mut obj6 = fake_cl(vt6.as_ptr() as *const c_void, CAP_GRAPHICS | CAP_LIST4 | CAP_LIST6);
        // SAFETY: Fake list with a live 81-slot vtable.
        unsafe { hook_command_list(&mut obj6 as *mut FakeComObject as *mut c_void) };
        assert_eq!(
            vt6[slots::CL_DISPATCH_MESH],
            hk_cl_dispatch_mesh as *const () as *mut c_void
        );
        assert_eq!(
            vt6[slots::CL_BARRIER],
            fake_unused_slot as *const () as *mut c_void,
            "Barrier slot 80 must remain untouched when List7 QI fails"
        );

        let vt7 = make_vtable();
        vt7[slots::CL_BARRIER] = fake_orig_barrier as *const () as *mut c_void;
        let mut obj7 = fake_cl(vt7.as_ptr() as *const c_void, CAP_GRAPHICS | CAP_LIST4 | CAP_LIST6 | CAP_LIST7);
        // SAFETY: Fake list with a live 81-slot vtable; slot 80 has a valid original.
        unsafe { hook_command_list(&mut obj7 as *mut FakeComObject as *mut c_void) };
        assert_eq!(
            vt7[slots::CL_BARRIER],
            hk_cl_barrier as *const () as *mut c_void
        );

        // SAFETY: Slot 80 was patched to `hk_cl_barrier`, whose ABI matches `FnClBarrier`.
        let barrier_fn: FnClBarrier = unsafe { core::mem::transmute(vt7[slots::CL_BARRIER]) };
        let before = FAKE_BARRIER_CALLS.load(Ordering::Relaxed);
        // SAFETY: Passing zero groups/null is valid per Barrier contract.
        unsafe {
            barrier_fn(
                &mut obj7 as *mut FakeComObject as *mut ID3D12GraphicsCommandList7,
                0,
                ptr::null(),
            )
        };
        assert_eq!(FAKE_BARRIER_CALLS.load(Ordering::Relaxed), before + 1);
    }

    #[test]
    fn cl_qi_hook_patches_higher_interface_vtable_on_the_fly() {
        let _serial = lock_tests();
        reset_all_hook_tables_for_tests();
        let vt_main = make_vtable();
        let vt_alt = make_vtable();
        let mut alt = fake_cl(vt_alt.as_ptr() as *const c_void, CAP_GRAPHICS | CAP_LIST4 | CAP_LIST6 | CAP_LIST7);
        let mut main = fake_cl(vt_main.as_ptr() as *const c_void, CAP_GRAPHICS | CAP_LIST4 | CAP_LIST6 | CAP_LIST7);

        // SAFETY: Fake list with a live 81-slot vtable.
        unsafe { hook_command_list(&mut main as *mut FakeComObject as *mut c_void) };
        assert_eq!(
            vt_alt[slots::CL_DISPATCH_MESH],
            fake_unused_slot as *const () as *mut c_void
        );

        // Now make QI return a distinct higher-interface pointer/vtable.
        main.alt = &mut alt as *mut FakeComObject;
        // SAFETY: Slot 0 is the patched QueryInterface hook with valid GUID/out pointers.
        let qi_fn: FnIUnknownQueryInterface =
            unsafe { core::mem::transmute(vt_main[slots::UNKNOWN_QUERY_INTERFACE]) };
        let mut out: *mut c_void = ptr::null_mut();
        // SAFETY: `main` is alive and `out` is writable.
        let hr = unsafe {
            qi_fn(
                &mut main as *mut FakeComObject as *mut IUnknown,
                &IID_ID3D12_GRAPHICS_COMMAND_LIST7,
                &mut out,
            )
        };
        assert_eq!(hr, 0);
        assert_eq!(out, &mut alt as *mut FakeComObject as *mut c_void);
        assert_eq!(
            vt_alt[slots::CL_DISPATCH_MESH],
            hk_cl_dispatch_mesh as *const () as *mut c_void
        );
        assert_eq!(
            vt_alt[slots::CL_BARRIER],
            hk_cl_barrier as *const () as *mut c_void
        );
    }

    #[test]
    fn reset_rehooks_new_vtable_after_vtable_swap() {
        let _serial = lock_tests();
        reset_all_hook_tables_for_tests();
        let vt_old = make_vtable();
        let vt_new = make_vtable();
        vt_old[slots::CL_RESET] = fake_orig_reset as *const () as *mut c_void;
        let mut obj = fake_cl(vt_old.as_ptr() as *const c_void, CAP_GRAPHICS | CAP_LIST4 | CAP_LIST6 | CAP_LIST7);
        obj.swap_to = vt_new.as_ptr() as *const c_void;

        // SAFETY: Fake list with a live 81-slot vtable and a valid fake Reset original.
        unsafe { hook_command_list(&mut obj as *mut FakeComObject as *mut c_void) };
        assert_eq!(
            vt_old[slots::CL_RESET],
            hk_cl_reset as *const () as *mut c_void
        );

        // SAFETY: Slot 10 is patched to `hk_cl_reset`, matching `FnClReset`.
        let reset_fn: FnClReset = unsafe { core::mem::transmute(vt_old[slots::CL_RESET]) };
        // SAFETY: Null allocator/state are fine for the fake original.
        let hr = unsafe {
            reset_fn(
                &mut obj as *mut FakeComObject as *mut ID3D12GraphicsCommandList,
                ptr::null_mut(),
                ptr::null_mut(),
            )
        };
        assert_eq!(hr, 0);
        assert_eq!(obj.vtbl, vt_new.as_ptr() as *const c_void);
        assert_eq!(
            vt_new[slots::UNKNOWN_QUERY_INTERFACE],
            hk_cl_query_interface as *const () as *mut c_void
        );
        assert_eq!(
            vt_new[slots::UNKNOWN_RELEASE],
            hk_cl_release as *const () as *mut c_void
        );
        assert_eq!(
            vt_new[slots::CL_CLOSE],
            hk_cl_close as *const () as *mut c_void
        );
        assert_eq!(
            vt_new[slots::CL_RESET],
            hk_cl_reset as *const () as *mut c_void
        );
        assert_eq!(
            vt_new[slots::CL_DISPATCH_MESH],
            hk_cl_dispatch_mesh as *const () as *mut c_void
        );
        assert_eq!(
            vt_new[slots::CL_BARRIER],
            hk_cl_barrier as *const () as *mut c_void
        );
    }

    #[test]
    fn scan_barrier_groups_detects_global_write_and_buffer_resources() {
        assert!(!barrier_access_has_write(D3D12_BARRIER_ACCESS_SHADER_RESOURCE));
        assert!(barrier_access_has_write(D3D12_BARRIER_ACCESS_UNORDERED_ACCESS));
        assert!(barrier_access_has_write(D3D12_BARRIER_ACCESS_COPY_DEST));

        let globals = [
            D3D12GlobalBarrier {
                sync_before: 0,
                sync_after: 0,
                access_before: 0,
                access_after: D3D12_BARRIER_ACCESS_SHADER_RESOURCE,
            },
            D3D12GlobalBarrier {
                sync_before: 0,
                sync_after: 0,
                access_before: 0,
                access_after: D3D12_BARRIER_ACCESS_UNORDERED_ACCESS,
            },
        ];
        let buffers = [
            D3D12BufferBarrier {
                sync_before: 0,
                sync_after: 0,
                access_before: 0,
                access_after: 0,
                p_resource: 0x1234usize as *mut c_void,
                offset: 0,
                size: 64,
            },
            D3D12BufferBarrier {
                sync_before: 0,
                sync_after: 0,
                access_before: 0,
                access_after: 0,
                p_resource: ptr::null_mut(),
                offset: 0,
                size: 64,
            },
        ];
        let groups = [
            D3D12BarrierGroup {
                typ: D3D12_BARRIER_TYPE_GLOBAL,
                num_barriers: globals.len() as u32,
                barriers: D3D12BarrierGroupUnion {
                    p_global_barriers: globals.as_ptr(),
                },
            },
            D3D12BarrierGroup {
                typ: D3D12_BARRIER_TYPE_BUFFER,
                num_barriers: buffers.len() as u32,
                barriers: D3D12BarrierGroupUnion {
                    p_buffer_barriers: buffers.as_ptr(),
                },
            },
        ];

        let mut global_calls = 0usize;
        let mut resources: Vec<usize> = Vec::new();
        // SAFETY: `groups` and the arrays referenced by its unions are live on this stack.
        unsafe {
            scan_barrier_groups(
                groups.as_ptr(),
                groups.len() as u32,
                || global_calls += 1,
                |res| resources.push(res),
            );
        }
        assert_eq!(global_calls, 1);
        assert_eq!(resources, vec![0x1234usize]);

        // A GLOBAL group without write/UAV AccessAfter must not invalidate globally.
        let read_only = [D3D12BarrierGroup {
            typ: D3D12_BARRIER_TYPE_GLOBAL,
            num_barriers: 1,
            barriers: D3D12BarrierGroupUnion {
                p_global_barriers: globals.as_ptr(),
            },
        }];
        let mut ro_global_calls = 0usize;
        // SAFETY: `read_only` references the first (read-only) global barrier entry.
        unsafe {
            scan_barrier_groups(
                read_only.as_ptr(),
                1,
                || ro_global_calls += 1,
                |_| {},
            );
        }
        assert_eq!(ro_global_calls, 0);
    }

    #[test]
    fn device_qi_filter_only_accepts_device_interfaces() {
        for iid in [
            &IID_ID3D12_DEVICE,
            &IID_ID3D12_DEVICE1,
            &IID_ID3D12_DEVICE2,
            &mh_d3d12_raw::guids::IID_ID3D12_DEVICE3,
            &IID_ID3D12_DEVICE4,
            &mh_d3d12_raw::guids::IID_ID3D12_DEVICE5,
            &mh_d3d12_raw::guids::IID_ID3D12_DEVICE6,
            &mh_d3d12_raw::guids::IID_ID3D12_DEVICE7,
            &IID_ID3D12_DEVICE8,
            &IID_ID3D12_DEVICE9,
            &IID_ID3D12_DEVICE10,
            &IID_ID3D12_DEVICE14,
            &IID_ID3D12_DEVICE15,
            &IID_ID3D12_DEVICE16,
            &IID_ID3D12_DEVICE17,
        ] {
            assert!(riid_is_device_qi(iid), "device IID must be accepted");
        }
        for iid in [
            &IID_IUNKNOWN,
            &IID_ID3D12_OBJECT,
            &IID_ID3D12_RESOURCE,
            &IID_ID3D12_COMMAND_LIST,
        ] {
            assert!(!riid_is_device_qi(iid), "non-device IID must be rejected");
        }
    }

    #[repr(C)]
    struct FakeDevObj {
        vtbl: *const c_void,
        other: *mut FakeDevObj,
    }

    const FAKE_DEV_VTBL_SLOTS: usize = 96;

    unsafe extern "system" fn fake_dev_qi(
        this: *mut IUnknown,
        riid: *const GUID,
        ppv: *mut *mut c_void,
    ) -> HRESULT {
        if riid.is_null() || ppv.is_null() {
            return E_FAIL;
        }
        // SAFETY: Fake device objects start with `FakeDevObj` (vtable pointer first).
        let other = unsafe { (*(this as *const FakeDevObj)).other };
        // SAFETY: `riid` is non-null and readable per COM QueryInterface contract.
        let iid = unsafe { &*riid };
        if guid_eq(iid, &IID_ID3D12_DEVICE) {
            // SAFETY: `ppv` is non-null and writable.
            unsafe { *ppv = this as *mut c_void };
            return 0;
        }
        if guid_eq(iid, &IID_ID3D12_RESOURCE) {
            // SAFETY: `ppv` is non-null and writable.
            unsafe { *ppv = other as *mut c_void };
            return 0;
        }
        E_NOINTERFACE
    }

    #[test]
    fn dev_query_interface_hook_does_not_patch_non_device_vtable() {
        let _serial = lock_tests();
        reset_all_hook_tables_for_tests();
        let dev_vt: &'static mut [*mut c_void; FAKE_DEV_VTBL_SLOTS] = Box::leak(Box::new(
            [fake_unused_slot as *const () as *mut c_void; FAKE_DEV_VTBL_SLOTS],
        ));
        let other_vt: &'static mut [*mut c_void; FAKE_DEV_VTBL_SLOTS] = Box::leak(Box::new(
            [fake_unused_slot as *const () as *mut c_void; FAKE_DEV_VTBL_SLOTS],
        ));
        dev_vt[0] = fake_dev_qi as *const () as *mut c_void;
        dev_vt[1] = fake_add_ref as *const () as *mut c_void;
        dev_vt[2] = fake_release as *const () as *mut c_void;
        other_vt[0] = fake_unused_slot as *const () as *mut c_void;

        let mut other = FakeDevObj {
            vtbl: other_vt.as_ptr() as *const c_void,
            other: ptr::null_mut(),
        };
        let mut dev = FakeDevObj {
            vtbl: dev_vt.as_ptr() as *const c_void,
            other: &mut other as *mut FakeDevObj,
        };

        // Install only the device QI hook (no full device slot patching).
        // SAFETY: Fake object has a live vtable with enough slots and QI slot 0.
        unsafe { hook_dev_query_interface_slot(&mut dev as *mut FakeDevObj as *mut c_void) };
        assert_eq!(
            dev_vt[slots::UNKNOWN_QUERY_INTERFACE],
            hk_dev_query_interface as *const () as *mut c_void
        );

        // SAFETY: Slot 0 is the hooked QueryInterface matching `FnIUnknownQueryInterface`.
        let qi_fn: FnIUnknownQueryInterface =
            unsafe { core::mem::transmute(dev_vt[slots::UNKNOWN_QUERY_INTERFACE]) };
        let mut out: *mut c_void = ptr::null_mut();
        // SAFETY: `dev` is alive, `IID_ID3D12_RESOURCE` is a readable GUID, `out` writable.
        let hr = unsafe {
            qi_fn(
                &mut dev as *mut FakeDevObj as *mut IUnknown,
                &IID_ID3D12_RESOURCE,
                &mut out,
            )
        };
        assert_eq!(hr, 0);
        assert_eq!(out, &mut other as *mut FakeDevObj as *mut c_void);
        assert_eq!(
            other_vt[slots::UNKNOWN_QUERY_INTERFACE],
            fake_unused_slot as *const () as *mut c_void,
            "non-device QI result vtable must not be patched"
        );
        assert_eq!(
            other_vt[slots::DEV_CREATE_COMMAND_LIST],
            fake_unused_slot as *const () as *mut c_void,
            "device method slots must not be written into a non-device vtable"
        );
    }

    #[test]
    fn factory_device_and_barrier_slot_contract() {
        assert_eq!(slots::FACTORY_CREATE_DEVICE, 9);
        assert_eq!(slots::DEV_CREATE_COMMAND_LIST, 12);
        assert_eq!(slots::DEV_CREATE_COMMAND_LIST1, 51);
        assert_eq!(slots::UNKNOWN_QUERY_INTERFACE, 0);
        assert_eq!(slots::CL_BARRIER, 80);
    }

    #[test]
    fn copied_hooked_vtable_resolves_originals_and_keeps_close_reset_qi_working() {
        let _serial = lock_tests();
        reset_all_hook_tables_for_tests();

        // 1. Hook the template list so its vtable receives all CL hooks.
        let vt1 = make_vtable();
        vt1[slots::CL_CLOSE] = fake_orig_close as *const () as *mut c_void;
        vt1[slots::CL_RESET] = fake_orig_reset as *const () as *mut c_void;
        let mut obj1 = fake_cl(
            vt1.as_ptr() as *const c_void,
            CAP_GRAPHICS | CAP_LIST4 | CAP_LIST6 | CAP_LIST7,
        );
        // SAFETY: `obj1` is a live COM-like object with an 81-slot writable vtable.
        unsafe { hook_command_list(&mut obj1 as *mut FakeComObject as *mut c_void) };
        assert_eq!(
            vt1[slots::CL_CLOSE],
            hk_cl_close as *const () as *mut c_void
        );

        // 2. Simulate D3D12Core copying the already-patched template per instance.
        let vt2: &'static mut [*mut c_void; 81] = Box::leak(Box::new(*vt1));
        assert_eq!(
            vt2[slots::UNKNOWN_QUERY_INTERFACE],
            hk_cl_query_interface as *const () as *mut c_void
        );
        assert_eq!(
            vt2[slots::UNKNOWN_RELEASE],
            hk_cl_release as *const () as *mut c_void
        );
        assert_eq!(vt2[slots::CL_CLOSE], hk_cl_close as *const () as *mut c_void);
        assert_eq!(vt2[slots::CL_RESET], hk_cl_reset as *const () as *mut c_void);
        let mut obj2 = fake_cl(
            vt2.as_ptr() as *const c_void,
            CAP_GRAPHICS | CAP_LIST4 | CAP_LIST6 | CAP_LIST7,
        );

        // 3. hook_command_list must accept the already-patched vtable without
        // losing the original function pointers.
        // SAFETY: `obj2` is a live COM-like object with an 81-slot writable vtable copy.
        unsafe { hook_command_list(&mut obj2 as *mut FakeComObject as *mut c_void) };

        // 4. QueryInterface must not fail with E_FAIL (regression Issue #1):
        // both supported and unsupported IIDs forward to the original QI.
        // SAFETY: Slot 0 is our hooked QI matching the ABI, `obj2` is alive.
        let qi_fn: FnIUnknownQueryInterface = unsafe {
            core::mem::transmute(vt2[slots::UNKNOWN_QUERY_INTERFACE] as *const ())
        };
        let mut out: *mut c_void = ptr::null_mut();
        // SAFETY: `obj2` is alive and `out` is writable.
        let hr = unsafe {
            qi_fn(
                &mut obj2 as *mut FakeComObject as *mut IUnknown,
                &IID_ID3D12_GRAPHICS_COMMAND_LIST,
                &mut out,
            )
        };
        assert_eq!(hr, 0, "QI(GraphicsCommandList) failed: 0x{:08x}", hr as u32);
        assert_eq!(out, &mut obj2 as *mut FakeComObject as *mut c_void);
        let mut out_unknown: *mut c_void = ptr::null_mut();
        // SAFETY: `obj2` is alive and `out_unknown` is writable.
        let hr = unsafe {
            qi_fn(
                &mut obj2 as *mut FakeComObject as *mut IUnknown,
                &IID_ID3D12_DEVICE,
                &mut out_unknown,
            )
        };
        assert_eq!(hr, E_NOINTERFACE);

        // 5. Close must forward to the original and return S_OK.
        let close_before = FAKE_CLOSE_CALLS.load(Ordering::Relaxed);
        // SAFETY: Slot 9 is our hooked Close matching `FnClClose`; `obj2` is alive.
        let close_fn: FnClClose =
            unsafe { core::mem::transmute(vt2[slots::CL_CLOSE] as *const ()) };
        // SAFETY: `obj2` is a live fake command list.
        let hr = unsafe { close_fn(&mut obj2 as *mut FakeComObject as *mut ID3D12GraphicsCommandList) };
        assert_eq!(hr, 0, "Close failed: 0x{:08x}", hr as u32);
        assert_eq!(FAKE_CLOSE_CALLS.load(Ordering::Relaxed), close_before + 1);

        // 6. Reset must forward to the original and return S_OK.
        let reset_before = FAKE_RESET_CALLS.load(Ordering::Relaxed);
        // SAFETY: Slot 10 is our hooked Reset matching `FnClReset`; `obj2` is alive.
        let reset_fn: FnClReset =
            unsafe { core::mem::transmute(vt2[slots::CL_RESET] as *const ()) };
        // SAFETY: `obj2` is a live fake command list; null alloc/PSO are fine for the fake.
        let hr = unsafe {
            reset_fn(
                &mut obj2 as *mut FakeComObject as *mut ID3D12GraphicsCommandList,
                ptr::null_mut(),
                ptr::null_mut(),
            )
        };
        assert_eq!(hr, 0, "Reset failed: 0x{:08x}", hr as u32);
        assert_eq!(FAKE_RESET_CALLS.load(Ordering::Relaxed), reset_before + 1);

        // 7. cl_core_hooks_installed must report true (still armed).
        // SAFETY: `obj2` is a live fake command list with valid vtable slots.
        assert!(unsafe { cl_core_hooks_installed(&mut obj2 as *mut FakeComObject as *mut c_void) });
    }

    #[test]
    fn gpu_hook_device_closed_list_reset_rehooks_and_close_ok() {
        use mh_d3d12_raw::guids::{
            IID_ID3D12_COMMAND_ALLOCATOR, IID_ID3D12_GRAPHICS_COMMAND_LIST,
        };
        use mh_d3d12_raw::vtables::{ID3D12Device4, ID3D12GraphicsCommandList};
        use mh_d3d12_raw::{ComPtr, RealD3D12};
        let _serial = lock_tests();
        reset_all_hook_tables_for_tests();

        let d3d = RealD3D12::load(ptr::null_mut()).expect("load System32\\d3d12.dll");
        let create = d3d.create_device.expect("D3D12CreateDevice export");

        let mut dev_raw: *mut c_void = ptr::null_mut();
        let mut hr = E_FAIL;
        for fl in [
            D3D_FEATURE_LEVEL_12_2,
            D3D_FEATURE_LEVEL_12_1,
            mh_d3d12_raw::types::D3D_FEATURE_LEVEL_12_0,
        ] {
            // SAFETY: `create` resolved from System32\d3d12.dll; IID matches ID3D12Device.
            hr = unsafe { create(ptr::null_mut(), fl, &IID_ID3D12_DEVICE, &mut dev_raw) };
            if hr >= 0 && !dev_raw.is_null() {
                break;
            }
        }
        assert!(
            hr >= 0 && !dev_raw.is_null(),
            "D3D12CreateDevice failed: 0x{:08x}",
            hr as u32
        );
        // SAFETY: create succeeded with an owning ID3D12Device reference.
        let dev = unsafe { ComPtr::<ID3D12Device>::from_raw(dev_raw as *mut ID3D12Device) }
            .expect("non-null ID3D12Device");

        // SAFETY: `dev` is a live device pointer.
        unsafe { hook_device(dev.as_ptr() as *mut c_void) };

        // DeviceFactory-independent path: QI Device4 and call CreateCommandList1 (slot 51).
        // SAFETY: IID matches ID3D12Device4; QI returns an owning reference on success.
        let dev4: ComPtr<ID3D12Device4> =
            unsafe { dev.query_interface(&IID_ID3D12_DEVICE4) }.expect("QI ID3D12Device4");

        // SAFETY: Slot 9 is ID3D12Device::CreateCommandAllocator; signature matches.
        let mut alloc_raw: *mut c_void = ptr::null_mut();
        // SAFETY: Valid device, IID matches ID3D12CommandAllocator, output writable.
        let hr = unsafe {
            ((*(*dev.as_ptr()).vtbl).create_command_allocator)(
                dev.as_ptr(),
                D3D12_COMMAND_LIST_TYPE_DIRECT,
                &IID_ID3D12_COMMAND_ALLOCATOR,
                &mut alloc_raw,
            )
        };
        assert!(
            hr >= 0 && !alloc_raw.is_null(),
            "CreateCommandAllocator failed: 0x{:08x}",
            hr as u32
        );
        // SAFETY: Owning IUnknown-compatible reference; Drop calls Release via slot 2.
        let alloc = unsafe { ComPtr::<IUnknown>::from_raw(alloc_raw as *mut IUnknown) }
            .expect("non-null allocator");

        let mut cl_raw: *mut c_void = ptr::null_mut();
        // SAFETY: CreateCommandList1 creates a CLOSED list with the requested interface.
        let hr = unsafe {
            ((*(*dev4.as_ptr()).vtbl).create_command_list1)(
                dev4.as_ptr(),
                0,
                D3D12_COMMAND_LIST_TYPE_DIRECT,
                0,
                &IID_ID3D12_GRAPHICS_COMMAND_LIST,
                &mut cl_raw,
            )
        };
        assert!(
            hr >= 0 && !cl_raw.is_null(),
            "CreateCommandList1 failed: 0x{:08x}",
            hr as u32
        );
        // SAFETY: Owning graphics command-list reference from CreateCommandList1.
        let cl = unsafe {
            ComPtr::<ID3D12GraphicsCommandList>::from_raw(cl_raw as *mut ID3D12GraphicsCommandList)
        }
        .expect("non-null command list");

        // Reset with a valid allocator (and null PSO) opens the CLOSED list.
        // SAFETY: `cl` is live, `alloc` is a valid command allocator, PSO null is allowed.
        let hr = unsafe {
            ((*(*cl.as_ptr()).vtbl).reset)(
                cl.as_ptr(),
                alloc.as_ptr() as *mut c_void,
                ptr::null_mut(),
            )
        };
        assert_eq!(hr, 0, "Reset failed: 0x{:08x}", hr as u32);

        // Direct vtable after Reset must remain hooked.
        // SAFETY: `cl` is live; `vtable_ptr` reads its current vtable word.
        let direct_vt = unsafe { vtable_ptr(cl.as_ptr() as *mut c_void) } as *const *mut c_void;
        assert_eq!(
            unsafe { *direct_vt.add(slots::CL_CLOSE) },
            hk_cl_close as *const () as *mut c_void
        );
        assert_eq!(
            // SAFETY: `direct_vt` is the live 81-slot command-list vtable; slot 10 is in range.
            unsafe { *direct_vt.add(slots::CL_RESET) },
            hk_cl_reset as *const () as *mut c_void
        );
        assert_eq!(
            // SAFETY: `direct_vt` is the live 81-slot command-list vtable; slot 0 is in range.
            unsafe { *direct_vt.add(slots::UNKNOWN_QUERY_INTERFACE) },
            hk_cl_query_interface as *const () as *mut c_void
        );

        // List6 (DispatchMesh slot 79) if the runtime supports it.
        // SAFETY: QI on live command list; returned reference released after checks.
        let l6 = unsafe {
            cl_qi_guarded(
                cl.as_ptr() as *mut c_void,
                &IID_ID3D12_GRAPHICS_COMMAND_LIST6,
            )
        };
        if !l6.is_null() {
            // SAFETY: `l6` is a live ID3D12GraphicsCommandList6-compatible interface.
            let l6_vt = unsafe { vtable_ptr(l6) } as *const *mut c_void;
            assert_eq!(
                unsafe { *l6_vt.add(slots::CL_DISPATCH_MESH) },
                hk_cl_dispatch_mesh as *const () as *mut c_void
            );
            assert_eq!(
                // SAFETY: `direct_vt` is the live command-list vtable; List6 validated slot 79.
                unsafe { *direct_vt.add(slots::CL_DISPATCH_MESH) },
                hk_cl_dispatch_mesh as *const () as *mut c_void
            );
            // SAFETY: Owned temporary QI reference.
            unsafe { release_raw(l6) };
        }
        // List7 (Enhanced Barrier slot 80) if the runtime supports it.
        // SAFETY: QI on live command list; returned reference released after checks.
        let l7 = unsafe {
            cl_qi_guarded(
                cl.as_ptr() as *mut c_void,
                &IID_ID3D12_GRAPHICS_COMMAND_LIST7,
            )
        };
        if !l7.is_null() {
            // SAFETY: `l7` is a live ID3D12GraphicsCommandList7-compatible interface.
            let l7_vt = unsafe { vtable_ptr(l7) } as *const *mut c_void;
            assert_eq!(
                unsafe { *l7_vt.add(slots::CL_BARRIER) },
                hk_cl_barrier as *const () as *mut c_void
            );
            assert_eq!(
                // SAFETY: `direct_vt` is the live command-list vtable; List7 validated slot 80.
                unsafe { *direct_vt.add(slots::CL_BARRIER) },
                hk_cl_barrier as *const () as *mut c_void
            );
            // SAFETY: Owned temporary QI reference.
            unsafe { release_raw(l7) };
        }

        // Close must succeed (S_OK) now that hooks survived Reset.
        // SAFETY: `cl` is live; current vtable slot 9 is Close (hooked).
        let hr = unsafe { ((*(*cl.as_ptr()).vtbl).close)(cl.as_ptr()) };
        assert_eq!(hr, 0, "Close failed: 0x{:08x}", hr as u32);
    }

    struct HiddenTestWindow {
        hwnd: HWND,
        class_name: Vec<u16>,
        hinstance: HINSTANCE,
    }

    impl Drop for HiddenTestWindow {
        fn drop(&mut self) {
            // SAFETY: `hwnd` and the class name/hinstance were returned by the
            // Win32 registration and creation calls in `create_hidden_test_window`.
            unsafe {
                DestroyWindow(self.hwnd);
                UnregisterClassW(self.class_name.as_ptr(), self.hinstance);
            }
        }
    }

    fn create_hidden_test_window() -> Option<HiddenTestWindow> {
        // SAFETY: Null requests the host executable module handle.
        let hinstance: HINSTANCE = unsafe { GetModuleHandleW(ptr::null()) };
        if hinstance.is_null() {
            return None;
        }
        let class_name: Vec<u16> =
            format!("MhProxyGpuSwapchain_{}\0", std::process::id())
                .encode_utf16()
                .collect();
        let title: Vec<u16> = "MhProxyGpuSwapchain\0".encode_utf16().collect();
        let wc = WNDCLASSEXW {
            cbSize: size_of::<WNDCLASSEXW>() as u32,
            style: CS_HREDRAW | CS_VREDRAW,
            lpfnWndProc: Some(DefWindowProcW),
            cbClsExtra: 0,
            cbWndExtra: 0,
            hInstance: hinstance,
            hIcon: ptr::null_mut(),
            hCursor: ptr::null_mut(),
            hbrBackground: ptr::null_mut(),
            lpszMenuName: ptr::null(),
            lpszClassName: class_name.as_ptr(),
            hIconSm: ptr::null_mut(),
        };
        // SAFETY: `wc` is fully initialized and `class_name` is NUL-terminated UTF-16.
        let atom = unsafe { RegisterClassExW(&wc) };
        if atom == 0 {
            return None;
        }
        // SAFETY: `class_name` is registered; window is created hidden (never shown).
        let hwnd = unsafe {
            CreateWindowExW(
                0,
                class_name.as_ptr(),
                title.as_ptr(),
                WS_OVERLAPPEDWINDOW,
                0,
                0,
                64,
                64,
                ptr::null_mut(),
                ptr::null_mut(),
                hinstance,
                ptr::null(),
            )
        };
        if hwnd.is_null() {
            // SAFETY: Class was just registered above; unregister it on failure.
            unsafe { UnregisterClassW(class_name.as_ptr(), hinstance) };
            return None;
        }
        Some(HiddenTestWindow {
            hwnd,
            class_name,
            hinstance,
        })
    }

    #[test]
    fn gpu_swapchain_and_command_allocator_reset_sequence() {
        use mh_d3d12_raw::guids::{
            IID_ID3D12_COMMAND_ALLOCATOR, IID_ID3D12_DEVICE, IID_ID3D12_DEVICE4,
            IID_ID3D12_FENCE, IID_ID3D12_GRAPHICS_COMMAND_LIST, IID_IDXGI_FACTORY4,
        };
        use mh_d3d12_raw::types::{
            D3D12CommandQueueDesc, DxgiRational, DxgiSampleDesc, DxgiSwapChainDesc1,
            DxgiSwapChainFullscreenDesc, D3D_FEATURE_LEVEL_12_0, D3D_FEATURE_LEVEL_12_1,
            D3D_FEATURE_LEVEL_12_2, DXGI_ALPHA_MODE_UNSPECIFIED, DXGI_FORMAT_R8G8B8A8_UNORM,
            DXGI_SCALING_STRETCH, DXGI_SWAP_EFFECT_FLIP_DISCARD, DXGI_USAGE_RENDER_TARGET_OUTPUT,
        };
        use mh_d3d12_raw::vtables::{ID3D12CommandAllocator, ID3D12Fence, IDXGIFactory4};
        use mh_d3d12_raw::{ComPtr, RealD3D12, RealDxgi};
        let _serial = lock_tests();
        reset_all_hook_tables_for_tests();

        // 1. Hidden Win32 window for CreateSwapChainForHwnd.
        let window = create_hidden_test_window().expect("create hidden Win32 window");

        // 2. Create device and hook it.
        let d3d = RealD3D12::load(ptr::null_mut()).expect("load System32\\d3d12.dll");
        let create = d3d.create_device.expect("D3D12CreateDevice export");
        let mut dev_raw: *mut c_void = ptr::null_mut();
        let mut hr = E_FAIL;
        for fl in [
            D3D_FEATURE_LEVEL_12_2,
            D3D_FEATURE_LEVEL_12_1,
            D3D_FEATURE_LEVEL_12_0,
        ] {
            // SAFETY: `create` resolved from System32\d3d12.dll; IID matches ID3D12Device.
            hr = unsafe { create(ptr::null_mut(), fl, &IID_ID3D12_DEVICE, &mut dev_raw) };
            if hr >= 0 && !dev_raw.is_null() {
                break;
            }
        }
        assert!(
            hr >= 0 && !dev_raw.is_null(),
            "D3D12CreateDevice failed: 0x{:08x}",
            hr as u32
        );
        // SAFETY: `create` succeeded and returned an owning ID3D12Device reference.
        let dev = unsafe { ComPtr::<ID3D12Device>::from_raw(dev_raw as *mut ID3D12Device) }
            .expect("non-null ID3D12Device");
        // SAFETY: `dev` is a live device pointer.
        unsafe { hook_device(dev.as_ptr() as *mut c_void) };

        // 3. Create IDXGIFactory4 via real dxgi.dll.
        let dxgi = RealDxgi::load().expect("load System32\\dxgi.dll");
        let create_factory2 = dxgi.create_factory2.expect("CreateDXGIFactory2 export");
        let mut fac_raw: *mut c_void = ptr::null_mut();
        // SAFETY: `create_factory2` resolved from System32\dxgi.dll; IID matches factory4.
        let hr = unsafe { create_factory2(0, &IID_IDXGI_FACTORY4, &mut fac_raw) };
        assert!(
            hr >= 0 && !fac_raw.is_null(),
            "CreateDXGIFactory2 failed: 0x{:08x}",
            hr as u32
        );
        // SAFETY: `create_factory2` returned an owning IDXGIFactory4 reference.
        let factory = unsafe { ComPtr::<IDXGIFactory4>::from_raw(fac_raw as *mut IDXGIFactory4) }
            .expect("non-null IDXGIFactory4");

        // 4. Create command queue and hook it.
        let queue_desc = D3D12CommandQueueDesc {
            typ: D3D12_COMMAND_LIST_TYPE_DIRECT,
            priority: 0,
            flags: 0,
            node_mask: 0,
        };
        let mut queue_raw: *mut c_void = ptr::null_mut();
        // SAFETY: Valid device, desc initialized, IID matches ID3D12CommandQueue.
        let hr = unsafe {
            ((*(*dev.as_ptr()).vtbl).create_command_queue)(
                dev.as_ptr(),
                &queue_desc,
                &IID_ID3D12_COMMAND_QUEUE,
                &mut queue_raw,
            )
        };
        assert!(
            hr >= 0 && !queue_raw.is_null(),
            "CreateCommandQueue failed: 0x{:08x}",
            hr as u32
        );
        // SAFETY: CreateCommandQueue succeeded and returned an owning reference.
        let queue = unsafe {
            ComPtr::<ID3D12CommandQueue>::from_raw(queue_raw as *mut ID3D12CommandQueue)
        }
        .expect("non-null ID3D12CommandQueue");
        // SAFETY: `queue` is a live command queue pointer.
        unsafe { hook_command_queue(queue.as_ptr() as *mut c_void) };

        // 5. Create swap chain for the hidden HWND, then release it.
        let sc_desc = DxgiSwapChainDesc1 {
            width: 64,
            height: 64,
            format: DXGI_FORMAT_R8G8B8A8_UNORM,
            stereo: 0,
            sample_desc: DxgiSampleDesc {
                count: 1,
                quality: 0,
            },
            buffer_usage: DXGI_USAGE_RENDER_TARGET_OUTPUT,
            buffer_count: 2,
            scaling: DXGI_SCALING_STRETCH,
            swap_effect: DXGI_SWAP_EFFECT_FLIP_DISCARD,
            alpha_mode: DXGI_ALPHA_MODE_UNSPECIFIED,
            flags: 0,
        };
        let fs_desc = DxgiSwapChainFullscreenDesc {
            refresh_rate: DxgiRational {
                numerator: 0,
                denominator: 0,
            },
            scanline_ordering: 0,
            scaling: 0,
            windowed: 1,
        };
        let mut sc_raw: *mut c_void = ptr::null_mut();
        // SAFETY: factory/queue/window are live; descs are initialized; out writable.
        let hr = unsafe {
            ((*(*factory.as_ptr()).vtbl).base.base.create_swap_chain_for_hwnd)(
                factory.as_ptr() as *mut mh_d3d12_raw::vtables::IDXGIFactory2,
                queue.as_ptr() as *mut c_void,
                window.hwnd,
                &sc_desc,
                &fs_desc,
                ptr::null_mut(),
                &mut sc_raw,
            )
        };
        assert!(
            hr >= 0 && !sc_raw.is_null(),
            "CreateSwapChainForHwnd failed: 0x{:08x}",
            hr as u32
        );
        // SAFETY: Owning IUnknown-compatible swap-chain reference; Drop releases it.
        let swapchain =
            unsafe { ComPtr::<IUnknown>::from_raw(sc_raw as *mut IUnknown) }.expect("swapchain");
        drop(swapchain);

        // 6. Command allocator + initial Reset.
        let mut alloc_raw: *mut c_void = ptr::null_mut();
        // SAFETY: Valid device, IID matches ID3D12CommandAllocator, out writable.
        let hr = unsafe {
            ((*(*dev.as_ptr()).vtbl).create_command_allocator)(
                dev.as_ptr(),
                D3D12_COMMAND_LIST_TYPE_DIRECT,
                &IID_ID3D12_COMMAND_ALLOCATOR,
                &mut alloc_raw,
            )
        };
        assert!(
            hr >= 0 && !alloc_raw.is_null(),
            "CreateCommandAllocator failed: 0x{:08x}",
            hr as u32
        );
        // SAFETY: CreateCommandAllocator succeeded and returned an owning reference.
        let alloc = unsafe {
            ComPtr::<ID3D12CommandAllocator>::from_raw(alloc_raw as *mut ID3D12CommandAllocator)
        }
        .expect("non-null ID3D12CommandAllocator");
        // SAFETY: `alloc` is a live command allocator; Reset has no args.
        let hr = unsafe { ((*(*alloc.as_ptr()).vtbl).reset)(alloc.as_ptr()) };
        assert_eq!(hr, 0, "initial allocator Reset failed: 0x{:08x}", hr as u32);

        // 7. CreateCommandList1 via ID3D12Device4.
        let dev4: ComPtr<ID3D12Device4> =
            // SAFETY: `dev` is live and `IID_ID3D12_DEVICE4` matches `ID3D12Device4`.
            unsafe { dev.query_interface(&IID_ID3D12_DEVICE4) }.expect("QI ID3D12Device4");
        let mut cl_raw: *mut c_void = ptr::null_mut();
        // SAFETY: Valid Device4, IID matches graphics command list, out writable.
        let hr = unsafe {
            ((*(*dev4.as_ptr()).vtbl).create_command_list1)(
                dev4.as_ptr(),
                0,
                D3D12_COMMAND_LIST_TYPE_DIRECT,
                0,
                &IID_ID3D12_GRAPHICS_COMMAND_LIST,
                &mut cl_raw,
            )
        };
        assert!(
            hr >= 0 && !cl_raw.is_null(),
            "CreateCommandList1 failed: 0x{:08x}",
            hr as u32
        );
        // SAFETY: CreateCommandList1 succeeded and returned an owning reference.
        let cl = unsafe {
            ComPtr::<ID3D12GraphicsCommandList>::from_raw(
                cl_raw as *mut ID3D12GraphicsCommandList,
            )
        }
        .expect("non-null command list");

        // 8. Reset, verify current-vtable hooks, Close.
        // SAFETY: `cl`/`alloc` live; null PSO is valid.
        let hr = unsafe {
            ((*(*cl.as_ptr()).vtbl).reset)(
                cl.as_ptr(),
                alloc.as_ptr() as *mut c_void,
                ptr::null_mut(),
            )
        };
        assert_eq!(hr, 0, "Reset failed: 0x{:08x}", hr as u32);
        // SAFETY: `cl` is live; reads current vtable pointer word.
        let cl_vt = unsafe { vtable_ptr(cl.as_ptr() as *mut c_void) } as *const *mut c_void;
        // SAFETY: `cl_vt` is the live 81-slot graphics command-list vtable.
        unsafe {
            assert_eq!(
                *cl_vt.add(slots::UNKNOWN_QUERY_INTERFACE),
                hk_cl_query_interface as *const () as *mut c_void
            );
            assert_eq!(
                *cl_vt.add(slots::UNKNOWN_RELEASE),
                hk_cl_release as *const () as *mut c_void
            );
            assert_eq!(
                *cl_vt.add(slots::CL_CLOSE),
                hk_cl_close as *const () as *mut c_void
            );
            assert_eq!(
                *cl_vt.add(slots::CL_RESET),
                hk_cl_reset as *const () as *mut c_void
            );
            assert_eq!(
                *cl_vt.add(slots::CL_EXECUTE_INDIRECT),
                hk_cl_execute_indirect as *const () as *mut c_void
            );
        }
        // SAFETY: `cl` is live and open; Close has no args.
        let hr = unsafe { ((*(*cl.as_ptr()).vtbl).close)(cl.as_ptr()) };
        assert_eq!(hr, 0, "Close failed: 0x{:08x}", hr as u32);

        // 9. Submit list, signal fence, wait for completion.
        let cl_list = cl.as_ptr() as *mut ID3D12CommandList;
        // SAFETY: `queue` is live; `cl_list` is a closed list owned by this test.
        unsafe {
            ((*(*queue.as_ptr()).vtbl).execute_command_lists)(
                queue.as_ptr(),
                1,
                &cl_list as *const *mut ID3D12CommandList,
            );
        }
        let mut fence_raw: *mut c_void = ptr::null_mut();
        // SAFETY: Valid device, IID matches ID3D12Fence, out writable.
        let hr = unsafe {
            ((*(*dev.as_ptr()).vtbl).create_fence)(
                dev.as_ptr(),
                0,
                0,
                &IID_ID3D12_FENCE,
                &mut fence_raw,
            )
        };
        assert!(
            hr >= 0 && !fence_raw.is_null(),
            "CreateFence failed: 0x{:08x}",
            hr as u32
        );
        // SAFETY: CreateFence succeeded and returned an owning ID3D12Fence reference.
        let fence = unsafe { ComPtr::<ID3D12Fence>::from_raw(fence_raw as *mut ID3D12Fence) }
            .expect("non-null ID3D12Fence");
        // SAFETY: Queue and fence are live; signaling value 1 is valid.
        let hr = unsafe {
            ((*(*queue.as_ptr()).vtbl).signal)(
                queue.as_ptr(),
                fence.as_ptr() as *mut c_void,
                1,
            )
        };
        assert_eq!(hr, 0, "queue Signal failed: 0x{:08x}", hr as u32);
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        loop {
            // SAFETY: `fence` is live; GetCompletedValue takes no args.
            let completed = unsafe {
                ((*(*fence.as_ptr()).vtbl).get_completed_value)(fence.as_ptr())
            };
            if completed >= 1 {
                break;
            }
            assert!(
                std::time::Instant::now() < deadline,
                "timed out waiting for fence (completed={completed})"
            );
            std::thread::yield_now();
            std::thread::sleep(std::time::Duration::from_millis(1));
        }

        // 10. Command allocator must reset again after the GPU work completed.
        // SAFETY: `alloc` is live; all commands referencing it have completed.
        let hr = unsafe { ((*(*alloc.as_ptr()).vtbl).reset)(alloc.as_ptr()) };
        assert_eq!(
            hr, 0,
            "allocator Reset after execution failed: 0x{:08x}",
            hr as u32
        );

        // 11. Orderly cleanup.
        drop(cl);
        drop(fence);
        drop(alloc);
        drop(queue);
        drop(factory);
        drop(dev4);
        drop(dev);
        drop(window);
    }

    #[test]
    fn create_command_signature_mesh_fallback_registers_emulated_failure() {
        let _serial = lock_tests();
        reset_all_hook_tables_for_tests();

        let vt: &'static mut [*mut c_void; 96] =
            Box::leak(Box::new([fake_unused_slot as *const () as *mut c_void; 96]));
        vt[slots::DEV_CREATE_COMMAND_SIGNATURE] =
            fake_orig_create_command_signature as *const () as *mut c_void;
        let mut dev = FakeComObject {
            vtbl: vt.as_ptr() as *const c_void,
            caps: 0,
            alt: ptr::null_mut(),
            swap_to: ptr::null(),
        };
        // SAFETY: `dev` is a live fake object with slot 41 populated.
        unsafe {
            T_DEV_CREATE_COMMAND_SIGNATURE.hook_slot(
                &mut dev as *mut FakeComObject as *mut c_void,
                slots::DEV_CREATE_COMMAND_SIGNATURE,
                hk_dev_create_command_signature as *const () as *mut c_void,
            );
        }

        let mut arg: mh_d3d12_raw::types::D3D12IndirectArgumentDesc =
            // SAFETY: `D3D12IndirectArgumentDesc` is a plain POD union/struct (all zero is valid).
            unsafe { core::mem::zeroed() };
        arg.typ = D3D12_INDIRECT_ARGUMENT_TYPE_DISPATCH_MESH;
        let desc = D3D12CommandSignatureDesc {
            byte_stride: 12,
            num_argument_descs: 1,
            p_argument_descs: &arg as *const _,
            node_mask: 0,
        };

        let mut sig_dummy = 0usize;
        let sig_ptr = &mut sig_dummy as *mut usize as *mut c_void;
        FAKE_CMD_SIG_CALLS.store(0, Ordering::Relaxed);
        FAKE_CMD_SIG_LAST_WAS_MESH.store(false, Ordering::Relaxed);
        FAKE_CMD_SIG_ACCEPT_STANDIN.store(true, Ordering::Relaxed);
        FAKE_CMD_SIG_OUT.store(sig_ptr as usize, Ordering::Relaxed);

        let mut out: *mut c_void = ptr::null_mut();
        // SAFETY: `dev`, `desc` and `out` are valid per the CreateCommandSignature contract.
        let hr = unsafe {
            hk_dev_create_command_signature(
                &mut dev as *mut FakeComObject as *mut ID3D12Device,
                &desc,
                ptr::null_mut(),
                &IID_ID3D12_COMMAND_SIGNATURE,
                &mut out,
            )
        };
        assert_eq!(hr, 0, "stand-in fallback must return S_OK");
        assert_eq!(out, sig_ptr);
        assert_eq!(
            FAKE_CMD_SIG_CALLS.load(Ordering::Relaxed),
            2,
            "original + stand-in attempt expected"
        );
        assert!(
            !FAKE_CMD_SIG_LAST_WAS_MESH.load(Ordering::Relaxed),
            "stand-in must change DISPATCH_MESH to DISPATCH"
        );
        assert!(
            mh_emu::is_mesh_command_signature(out),
            "successful mesh signature must be registered"
        );

        // The registered signature must produce Emulated/Failed, never NotMesh
        // (which would forward native ExecuteIndirect).
        let mut cl_dummy = 0usize;
        let cl_ptr = &mut cl_dummy as *mut usize as *mut ID3D12GraphicsCommandList;
        // SAFETY: `out` is registered as a mesh signature; max_count=0 short-circuits
        // to Emulated without dereferencing resource pointers.
        let emulated = unsafe {
            mh_emu::try_handle_execute_indirect_mesh(
                cl_ptr,
                out,
                0,
                ptr::null_mut(),
                0,
                ptr::null_mut(),
                0,
                EmuClOps::default,
            )
        };
        assert_eq!(emulated, mh_emu::ExecuteIndirectOutcome::Emulated);
        // SAFETY: max_count=1 with null args fails validation -> Failed, not NotMesh.
        let failed = unsafe {
            mh_emu::try_handle_execute_indirect_mesh(
                cl_ptr,
                out,
                1,
                ptr::null_mut(),
                0,
                ptr::null_mut(),
                0,
                EmuClOps::default,
            )
        };
        assert_eq!(failed, mh_emu::ExecuteIndirectOutcome::Failed);

        // End-to-end through `hk_cl_execute_indirect`: both Emulated and Failed
        // outcomes must return without invoking the native original.
        let cl_vt = make_vtable();
        cl_vt[slots::CL_EXECUTE_INDIRECT] =
            fake_orig_exec_indirect_a as *const () as *mut c_void;
        let mut cl_obj = fake_cl(
            cl_vt.as_ptr() as *const c_void,
            CAP_GRAPHICS | CAP_LIST4 | CAP_LIST6 | CAP_LIST7,
        );
        // SAFETY: Fake CL vtable with valid 81 slots and slot 59 hooked.
        unsafe {
            T_CL_EXECUTE_INDIRECT.hook_slot(
                &mut cl_obj as *mut FakeComObject as *mut c_void,
                slots::CL_EXECUTE_INDIRECT,
                hk_cl_execute_indirect as *const () as *mut c_void,
            );
        }
        FAKE_EXEC_INDIRECT_CALLS.store(0, Ordering::Relaxed);
        // SAFETY: Arguments match ExecuteIndirect; max_count=0/1 exercise Emulated/Failed.
        unsafe {
            hk_cl_execute_indirect(
                &mut cl_obj as *mut FakeComObject as *mut ID3D12GraphicsCommandList,
                out,
                0,
                ptr::null_mut(),
                0,
                ptr::null_mut(),
                0,
            );
            hk_cl_execute_indirect(
                &mut cl_obj as *mut FakeComObject as *mut ID3D12GraphicsCommandList,
                out,
                1,
                ptr::null_mut(),
                0,
                ptr::null_mut(),
                0,
            );
        }
        assert_eq!(
            FAKE_EXEC_INDIRECT_CALLS.load(Ordering::Relaxed),
            0,
            "Emulated/Failed must never passthrough to native ExecuteIndirect"
        );

        // Cleanup mesh registration for this fake pointer.
        // SAFETY: `mesh=false` removes `out` from the signature map without reading `desc`.
        unsafe {
            mh_emu::register_command_signature(out, ptr::null(), ptr::null_mut(), false);
        }

        // Failure path: both attempts fail; `pp_sig` must NOT be dereferenced.
        FAKE_CMD_SIG_CALLS.store(0, Ordering::Relaxed);
        FAKE_CMD_SIG_ACCEPT_STANDIN.store(false, Ordering::Relaxed);
        let bogus_pp = 0x10usize as *mut *mut c_void;
        // SAFETY: The hook must not read `pp_sig` when the call fails; `bogus_pp`
        // verifies no dereference occurs.
        let hr_fail = unsafe {
            hk_dev_create_command_signature(
                &mut dev as *mut FakeComObject as *mut ID3D12Device,
                &desc,
                ptr::null_mut(),
                &IID_ID3D12_COMMAND_SIGNATURE,
                bogus_pp,
            )
        };
        assert!(hr_fail < 0);
        assert_eq!(FAKE_CMD_SIG_CALLS.load(Ordering::Relaxed), 2);
    }

    #[test]
    fn execute_indirect_with_null_signature_never_calls_original() {
        let _serial = lock_tests();
        reset_all_hook_tables_for_tests();
        let vt = make_vtable();
        vt[slots::CL_EXECUTE_INDIRECT] = fake_orig_exec_indirect_a as *const () as *mut c_void;
        let mut obj = fake_cl(
            vt.as_ptr() as *const c_void,
            CAP_GRAPHICS | CAP_LIST4 | CAP_LIST6 | CAP_LIST7,
        );
        // SAFETY: Fake CL with a valid 81-slot heap vtable.
        unsafe {
            T_CL_EXECUTE_INDIRECT.hook_slot(
                &mut obj as *mut FakeComObject as *mut c_void,
                slots::CL_EXECUTE_INDIRECT,
                hk_cl_execute_indirect as *const () as *mut c_void,
            );
        }
        FAKE_EXEC_INDIRECT_CALLS.store(0, Ordering::Relaxed);
        // SAFETY: Null sig must be rejected by the hook without calling native ExecuteIndirect.
        unsafe {
            hk_cl_execute_indirect(
                &mut obj as *mut FakeComObject as *mut ID3D12GraphicsCommandList,
                ptr::null_mut(),
                1,
                ptr::null_mut(),
                0,
                ptr::null_mut(),
                0,
            );
        }
        assert_eq!(
            FAKE_EXEC_INDIRECT_CALLS.load(Ordering::Relaxed),
            0,
            "null signature must never be forwarded to the original ExecuteIndirect"
        );
    }

    #[test]
    fn cl_trace_line_has_unique_type_key_and_cl_type_field() {
        let line = cl_trace_line(
            "create_command_list",
            0x1234,
            0xaa,
            0xbb,
            3,
            true,
            false,
            true,
        );
        assert_eq!(
            line.matches(r#""type":"#).count(),
            1,
            "JSON object must contain exactly one `type` key: {line}"
        );
        assert!(line.contains(r#""type":"cl_trace""#));
        assert!(line.contains(r#""cl_type":3"#));
        assert!(!line.contains(r#""type":3"#));
    }

    #[test]
    fn reused_cl_vtable_updates_orig_for_and_ops_cache() {
        let _serial = lock_tests();
        reset_all_hook_tables_for_tests();
        type FnExecInd = unsafe extern "system" fn(
            *mut ID3D12GraphicsCommandList,
            *mut c_void,
            u32,
            *mut c_void,
            u64,
            *mut c_void,
            u64,
        );
        let orig_a: FnExecInd = fake_orig_exec_indirect_a;
        let orig_b: FnExecInd = fake_orig_exec_indirect_b;
        let vt = make_vtable();
        vt[slots::CL_EXECUTE_INDIRECT] = fake_orig_exec_indirect_a as *const () as *mut c_void;
        let mut obj = fake_cl(
            vt.as_ptr() as *const c_void,
            CAP_GRAPHICS | CAP_LIST4 | CAP_LIST6 | CAP_LIST7,
        );
        let cl_addr = &mut obj as *mut FakeComObject as usize;
        // SAFETY: Fake CL with a valid 81-slot heap vtable; slot 59 has an original.
        unsafe {
            T_CL_EXECUTE_INDIRECT.hook_slot(
                &mut obj as *mut FakeComObject as *mut c_void,
                slots::CL_EXECUTE_INDIRECT,
                hk_cl_execute_indirect as *const () as *mut c_void,
            );
            // SAFETY: `obj` is a live fake CL.
            let ops_a = make_emu_cl_ops(&mut obj as *mut FakeComObject as *mut c_void);
            assert_eq!(
                ops_a.execute_indirect.map(|f| f as usize),
                Some(orig_a as usize),
                "initial ops must resolve exact original A"
            );

            // Same object + same vtable address is reused (COPY -> DIRECT);
            // D3D12Core rewrites the slot contents with original B.
            vt[slots::CL_EXECUTE_INDIRECT] =
                fake_orig_exec_indirect_b as *const () as *mut c_void;
            T_CL_EXECUTE_INDIRECT.hook_slot(
                &mut obj as *mut FakeComObject as *mut c_void,
                slots::CL_EXECUTE_INDIRECT,
                hk_cl_execute_indirect as *const () as *mut c_void,
            );
            assert_eq!(
                T_CL_EXECUTE_INDIRECT.orig_for(&mut obj as *mut FakeComObject as *mut c_void),
                fake_orig_exec_indirect_b as *const () as *mut c_void,
                "orig_for must resolve B after same-vtable rewrite"
            );
            // Close/Reset/Release invalidation must drop the old cached ops.
            invalidate_cl_ops(cl_addr);
            let ops_b = make_emu_cl_ops(&mut obj as *mut FakeComObject as *mut c_void);
            assert_eq!(
                ops_b.execute_indirect.map(|f| f as usize),
                Some(orig_b as usize),
                "cache must not return stale original A after reuse/invalidation"
            );

            // A different vtable pointer on the same CL address must also miss
            // the previous cache entry even without explicit invalidation.
            let vt2 = make_vtable();
            vt2[slots::CL_EXECUTE_INDIRECT] =
                fake_orig_exec_indirect_a as *const () as *mut c_void;
            obj.vtbl = vt2.as_ptr() as *const c_void;
            T_CL_EXECUTE_INDIRECT.hook_slot(
                &mut obj as *mut FakeComObject as *mut c_void,
                slots::CL_EXECUTE_INDIRECT,
                hk_cl_execute_indirect as *const () as *mut c_void,
            );
            let ops_vt2 = make_emu_cl_ops(&mut obj as *mut FakeComObject as *mut c_void);
            assert_eq!(
                ops_vt2.execute_indirect.map(|f| f as usize),
                Some(orig_a as usize),
                "cache key must include the current vtable pointer"
            );
        }
        invalidate_cl_ops(cl_addr);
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

    // -----------------------------------------------------------------------
    // Hotfix v0.10.7 (Issue #1): host root/state isolation hook tests
    // -----------------------------------------------------------------------
    static HOST_TEST_PSO_CALLS: AtomicUsize = AtomicUsize::new(0);
    static HOST_TEST_PSO_LAST: AtomicUsize = AtomicUsize::new(0);
    static HOST_TEST_CMP_RS_CALLS: AtomicUsize = AtomicUsize::new(0);
    static HOST_TEST_CMP_RS_LAST: AtomicUsize = AtomicUsize::new(0);
    static HOST_TEST_GFX_RS_CALLS: AtomicUsize = AtomicUsize::new(0);
    static HOST_TEST_GFX_RS_LAST: AtomicUsize = AtomicUsize::new(0);
    static HOST_TEST_IB_CALLS: AtomicUsize = AtomicUsize::new(0);
    static HOST_TEST_IB_LAST: AtomicUsize = AtomicUsize::new(0);
    static HOST_TEST_TOPO_CALLS: AtomicUsize = AtomicUsize::new(0);
    static HOST_TEST_TOPO_LAST: AtomicUsize = AtomicUsize::new(0);
    static HOST_TEST_ROOT_FWD_CALLS: AtomicUsize = AtomicUsize::new(0);
    static HOST_TEST_ROOT_FWD_LAST_SLOT: AtomicUsize = AtomicUsize::new(0);
    static HOST_TEST_ROOT_FWD_LAST_IDX: AtomicUsize = AtomicUsize::new(0);
    static HOST_TEST_DESC_HEAPS_CALLS: AtomicUsize = AtomicUsize::new(0);
    static HOST_TEST_DISPATCH_CALLS: AtomicUsize = AtomicUsize::new(0);
    static HOST_TEST_DRAW_IDX_CALLS: AtomicUsize = AtomicUsize::new(0);
    static HOST_TEST_BUNDLE_CALLS: AtomicUsize = AtomicUsize::new(0);
    static HOST_TEST_BUNDLE_PSO_CALLS_AT_CALL: AtomicUsize = AtomicUsize::new(0);
    static HOST_TEST_BRP_CALLS: AtomicUsize = AtomicUsize::new(0);
    static HOST_TEST_BRP_PSO_CALLS_AT_CALL: AtomicUsize = AtomicUsize::new(0);
    static HOST_TEST_OM_RT_CALLS: AtomicUsize = AtomicUsize::new(0);
    static HOST_TEST_CLEAR_RTV_CALLS: AtomicUsize = AtomicUsize::new(0);
    static HOST_TEST_CLEAR_DSV_CALLS: AtomicUsize = AtomicUsize::new(0);
    static HOST_TEST_VIEWPORTS_CALLS: AtomicUsize = AtomicUsize::new(0);
    static HOST_TEST_ROOT_FWD_NUM: AtomicUsize = AtomicUsize::new(0);
    static HOST_TEST_ROOT_FWD_OFF: AtomicUsize = AtomicUsize::new(0);
    static HOST_TEST_ROOT_FWD_VALS: [AtomicUsize; 4] = [
        AtomicUsize::new(0),
        AtomicUsize::new(0),
        AtomicUsize::new(0),
        AtomicUsize::new(0),
    ];

    unsafe extern "system" fn fake_host_set_pso(
        _this: *mut ID3D12GraphicsCommandList,
        pso: *mut c_void,
    ) {
        HOST_TEST_PSO_CALLS.fetch_add(1, Ordering::Relaxed);
        HOST_TEST_PSO_LAST.store(pso as usize, Ordering::Relaxed);
    }

    unsafe extern "system" fn fake_host_set_cmp_rs(
        _this: *mut ID3D12GraphicsCommandList,
        rs: *mut c_void,
    ) {
        HOST_TEST_CMP_RS_CALLS.fetch_add(1, Ordering::Relaxed);
        HOST_TEST_CMP_RS_LAST.store(rs as usize, Ordering::Relaxed);
    }

    unsafe extern "system" fn fake_host_set_gfx_rs(
        _this: *mut ID3D12GraphicsCommandList,
        rs: *mut c_void,
    ) {
        HOST_TEST_GFX_RS_CALLS.fetch_add(1, Ordering::Relaxed);
        HOST_TEST_GFX_RS_LAST.store(rs as usize, Ordering::Relaxed);
    }

    unsafe extern "system" fn fake_host_set_ib(
        _this: *mut ID3D12GraphicsCommandList,
        view: *const D3D12IndexBufferView,
    ) {
        HOST_TEST_IB_CALLS.fetch_add(1, Ordering::Relaxed);
        let va = if view.is_null() {
            0
        } else {
            // SAFETY: Caller passes null or a valid `D3D12IndexBufferView*`.
            unsafe { (*view).buffer_location as usize }
        };
        HOST_TEST_IB_LAST.store(va, Ordering::Relaxed);
    }

    unsafe extern "system" fn fake_host_set_topo(
        _this: *mut ID3D12GraphicsCommandList,
        topo: D3D12PrimitiveTopology,
    ) {
        HOST_TEST_TOPO_CALLS.fetch_add(1, Ordering::Relaxed);
        HOST_TEST_TOPO_LAST.store(topo as usize, Ordering::Relaxed);
    }

    macro_rules! fake_root_fwd {
        ($name:ident, $slot:expr, ($($arg:ident : $ty:ty),*)) => {
            unsafe extern "system" fn $name(
                _this: *mut ID3D12GraphicsCommandList,
                idx: u32,
                $($arg: $ty),*
            ) {
                HOST_TEST_ROOT_FWD_CALLS.fetch_add(1, Ordering::Relaxed);
                HOST_TEST_ROOT_FWD_LAST_SLOT.store($slot, Ordering::Relaxed);
                HOST_TEST_ROOT_FWD_LAST_IDX.store(idx as usize, Ordering::Relaxed);
                $(let _ = $arg;)*
            }
        };
    }

    fake_root_fwd!(fake_root_fwd_0, 0, (h: D3D12GpuDescriptorHandle));
    fake_root_fwd!(fake_root_fwd_1, 1, (h: D3D12GpuDescriptorHandle));
    fake_root_fwd!(fake_root_fwd_2, 2, (src: u32, off: u32));
    fake_root_fwd!(fake_root_fwd_3, 3, (src: u32, off: u32));

    fn record_root_constants_fwd(slot: usize, idx: u32, num: u32, src: *const c_void, off: u32) {
        HOST_TEST_ROOT_FWD_CALLS.fetch_add(1, Ordering::Relaxed);
        HOST_TEST_ROOT_FWD_LAST_SLOT.store(slot, Ordering::Relaxed);
        HOST_TEST_ROOT_FWD_LAST_IDX.store(idx as usize, Ordering::Relaxed);
        HOST_TEST_ROOT_FWD_NUM.store(num as usize, Ordering::Relaxed);
        HOST_TEST_ROOT_FWD_OFF.store(off as usize, Ordering::Relaxed);
        for slot_cell in &HOST_TEST_ROOT_FWD_VALS {
            slot_cell.store(0, Ordering::Relaxed);
        }
        if !src.is_null() && num > 0 {
            // SAFETY: Caller passes `num` readable u32 values via `pSrcData`.
            let vals = unsafe { core::slice::from_raw_parts(src as *const u32, num as usize) };
            for (i, v) in vals.iter().take(4).enumerate() {
                HOST_TEST_ROOT_FWD_VALS[i].store(*v as usize, Ordering::Relaxed);
            }
        }
    }

    unsafe extern "system" fn fake_root_fwd_4(
        _this: *mut ID3D12GraphicsCommandList,
        idx: u32,
        num: u32,
        src: *const c_void,
        off: u32,
    ) {
        record_root_constants_fwd(4, idx, num, src, off);
    }

    unsafe extern "system" fn fake_root_fwd_5(
        _this: *mut ID3D12GraphicsCommandList,
        idx: u32,
        num: u32,
        src: *const c_void,
        off: u32,
    ) {
        record_root_constants_fwd(5, idx, num, src, off);
    }

    fake_root_fwd!(fake_root_fwd_6, 6, (va: D3D12GpuVirtualAddress));
    fake_root_fwd!(fake_root_fwd_7, 7, (va: D3D12GpuVirtualAddress));
    fake_root_fwd!(fake_root_fwd_8, 8, (va: D3D12GpuVirtualAddress));
    fake_root_fwd!(fake_root_fwd_9, 9, (va: D3D12GpuVirtualAddress));
    fake_root_fwd!(fake_root_fwd_10, 10, (va: D3D12GpuVirtualAddress));
    fake_root_fwd!(fake_root_fwd_11, 11, (va: D3D12GpuVirtualAddress));

    unsafe extern "system" fn fake_host_desc_heaps(
        _this: *mut ID3D12GraphicsCommandList,
        _num: u32,
        _heaps: *const *mut c_void,
    ) {
        HOST_TEST_DESC_HEAPS_CALLS.fetch_add(1, Ordering::Relaxed);
    }

    unsafe extern "system" fn fake_host_dispatch(
        _this: *mut ID3D12GraphicsCommandList,
        _x: u32,
        _y: u32,
        _z: u32,
    ) {
        HOST_TEST_DISPATCH_CALLS.fetch_add(1, Ordering::Relaxed);
    }

    unsafe extern "system" fn fake_host_draw_indexed(
        _this: *mut ID3D12GraphicsCommandList,
        _indices: u32,
        _insts: u32,
        _start_idx: u32,
        _base_v: i32,
        _start_inst: u32,
    ) {
        HOST_TEST_DRAW_IDX_CALLS.fetch_add(1, Ordering::Relaxed);
    }

    unsafe extern "system" fn fake_host_execute_bundle(
        _this: *mut ID3D12GraphicsCommandList,
        _bundle: *mut c_void,
    ) {
        HOST_TEST_BUNDLE_CALLS.fetch_add(1, Ordering::Relaxed);
        HOST_TEST_BUNDLE_PSO_CALLS_AT_CALL
            .store(HOST_TEST_PSO_CALLS.load(Ordering::Relaxed), Ordering::Relaxed);
    }

    unsafe extern "system" fn fake_host_begin_render_pass(
        _this: *mut ID3D12GraphicsCommandList4,
        _num_rt: u32,
        _rts: *const c_void,
        _ds: *const c_void,
        _flags: u32,
    ) {
        HOST_TEST_BRP_CALLS.fetch_add(1, Ordering::Relaxed);
        HOST_TEST_BRP_PSO_CALLS_AT_CALL
            .store(HOST_TEST_PSO_CALLS.load(Ordering::Relaxed), Ordering::Relaxed);
    }

    unsafe extern "system" fn fake_host_om_set_render_targets(
        _this: *mut ID3D12GraphicsCommandList,
        _num_rtvs: u32,
        _rtvs: *const D3D12CpuDescriptorHandle,
        _single_range: i32,
        _dsv: *const D3D12CpuDescriptorHandle,
    ) {
        HOST_TEST_OM_RT_CALLS.fetch_add(1, Ordering::Relaxed);
    }

    unsafe extern "system" fn fake_host_clear_rtv(
        _this: *mut ID3D12GraphicsCommandList,
        _rtv: D3D12CpuDescriptorHandle,
        _color: *const f32,
        _num_rects: u32,
        _rects: *const D3D12Rect,
    ) {
        HOST_TEST_CLEAR_RTV_CALLS.fetch_add(1, Ordering::Relaxed);
    }

    unsafe extern "system" fn fake_host_clear_dsv(
        _this: *mut ID3D12GraphicsCommandList,
        _dsv: D3D12CpuDescriptorHandle,
        _flags: u32,
        _depth: f32,
        _stencil: u8,
        _num_rects: u32,
        _rects: *const D3D12Rect,
    ) {
        HOST_TEST_CLEAR_DSV_CALLS.fetch_add(1, Ordering::Relaxed);
    }

    unsafe extern "system" fn fake_host_set_viewports(
        _this: *mut ID3D12GraphicsCommandList,
        _num: u32,
        _vps: *const c_void,
    ) {
        HOST_TEST_VIEWPORTS_CALLS.fetch_add(1, Ordering::Relaxed);
    }

    const HOST_TEST_PSO: usize = 0x1000;
    const HOST_TEST_CMP_RS: usize = 0x2000;
    const HOST_TEST_GFX_RS: usize = 0x3000;
    const HOST_TEST_IB_VA: usize = 0x5000;
    const HOST_TEST_TOPO: D3D12PrimitiveTopology = 4;

    /// Cleans per-test emulation state on drop so `ANY_EMU_ACTIVE` never leaks.
    struct EmuStateGuard {
        cl: usize,
    }

    impl Drop for EmuStateGuard {
        fn drop(&mut self) {
            if let Some(arc) = mh_emu::track::find_cl_state(self.cl) {
                if let Ok(mut s) = arc.lock() {
                    s.emu_dirty_reset();
                }
            }
            mh_emu::track::on_cmd_destroyed(self.cl);
            invalidate_cl_ops(self.cl);
        }
    }

    /// Builds a fake hooked command list whose originals record host state calls.
    fn make_host_isolation_cl() -> (
        Box<FakeComObject>,
        &'static mut [*mut c_void; 81],
        EmuStateGuard,
    ) {
        let vt = make_vtable();
        vt[slots::CL_SET_PIPELINE_STATE] = fake_host_set_pso as *const () as *mut c_void;
        vt[slots::CL_SET_COMPUTE_ROOT_SIGNATURE] = fake_host_set_cmp_rs as *const () as *mut c_void;
        vt[slots::CL_SET_GRAPHICS_ROOT_SIGNATURE] =
            fake_host_set_gfx_rs as *const () as *mut c_void;
        vt[slots::CL_IA_SET_INDEX_BUFFER] = fake_host_set_ib as *const () as *mut c_void;
        vt[slots::CL_IA_SET_PRIMITIVE_TOPOLOGY] = fake_host_set_topo as *const () as *mut c_void;
        vt[slots::CL_SET_DESCRIPTOR_HEAPS] = fake_host_desc_heaps as *const () as *mut c_void;
        vt[slots::CL_DISPATCH] = fake_host_dispatch as *const () as *mut c_void;
        vt[slots::CL_DRAW_INDEXED_INSTANCED] = fake_host_draw_indexed as *const () as *mut c_void;
        vt[slots::CL_EXECUTE_BUNDLE] = fake_host_execute_bundle as *const () as *mut c_void;
        vt[slots::CL_BEGIN_RENDER_PASS] = fake_host_begin_render_pass as *const () as *mut c_void;
        vt[slots::CL_OM_SET_RENDER_TARGETS] =
            fake_host_om_set_render_targets as *const () as *mut c_void;
        vt[slots::CL_CLEAR_RENDER_TARGET_VIEW] = fake_host_clear_rtv as *const () as *mut c_void;
        vt[slots::CL_CLEAR_DEPTH_STENCIL_VIEW] = fake_host_clear_dsv as *const () as *mut c_void;
        vt[slots::CL_RS_SET_VIEWPORTS] = fake_host_set_viewports as *const () as *mut c_void;
        vt[slots::CL_CLOSE] = fake_orig_close as *const () as *mut c_void;
        let root_originals: [*const (); 12] = [
            fake_root_fwd_0 as *const (),
            fake_root_fwd_1 as *const (),
            fake_root_fwd_2 as *const (),
            fake_root_fwd_3 as *const (),
            fake_root_fwd_4 as *const (),
            fake_root_fwd_5 as *const (),
            fake_root_fwd_6 as *const (),
            fake_root_fwd_7 as *const (),
            fake_root_fwd_8 as *const (),
            fake_root_fwd_9 as *const (),
            fake_root_fwd_10 as *const (),
            fake_root_fwd_11 as *const (),
        ];
        for (i, f) in root_originals.iter().enumerate() {
            vt[slots::CL_SET_COMPUTE_ROOT_DESCRIPTOR_TABLE + i] = *f as *mut c_void;
        }
        let mut obj = Box::new(fake_cl(
            vt.as_ptr() as *const c_void,
            CAP_GRAPHICS | CAP_LIST4 | CAP_LIST6 | CAP_LIST7,
        ));
        let cl = &mut *obj as *mut FakeComObject as usize;
        // SAFETY: Fake list with a live 81-slot heap vtable and fake QueryInterface/Release.
        unsafe { hook_command_list(&mut *obj as *mut FakeComObject as *mut c_void) };
        HOST_TEST_PSO_CALLS.store(0, Ordering::Relaxed);
        HOST_TEST_PSO_LAST.store(0, Ordering::Relaxed);
        HOST_TEST_CMP_RS_CALLS.store(0, Ordering::Relaxed);
        HOST_TEST_CMP_RS_LAST.store(0, Ordering::Relaxed);
        HOST_TEST_GFX_RS_CALLS.store(0, Ordering::Relaxed);
        HOST_TEST_GFX_RS_LAST.store(0, Ordering::Relaxed);
        HOST_TEST_IB_CALLS.store(0, Ordering::Relaxed);
        HOST_TEST_IB_LAST.store(0, Ordering::Relaxed);
        HOST_TEST_TOPO_CALLS.store(0, Ordering::Relaxed);
        HOST_TEST_TOPO_LAST.store(0, Ordering::Relaxed);
        HOST_TEST_ROOT_FWD_CALLS.store(0, Ordering::Relaxed);
        HOST_TEST_ROOT_FWD_LAST_SLOT.store(0, Ordering::Relaxed);
        HOST_TEST_ROOT_FWD_LAST_IDX.store(0, Ordering::Relaxed);
        HOST_TEST_DESC_HEAPS_CALLS.store(0, Ordering::Relaxed);
        HOST_TEST_DISPATCH_CALLS.store(0, Ordering::Relaxed);
        HOST_TEST_DRAW_IDX_CALLS.store(0, Ordering::Relaxed);
        HOST_TEST_BUNDLE_CALLS.store(0, Ordering::Relaxed);
        HOST_TEST_BUNDLE_PSO_CALLS_AT_CALL.store(0, Ordering::Relaxed);
        HOST_TEST_BRP_CALLS.store(0, Ordering::Relaxed);
        HOST_TEST_BRP_PSO_CALLS_AT_CALL.store(0, Ordering::Relaxed);
        HOST_TEST_OM_RT_CALLS.store(0, Ordering::Relaxed);
        HOST_TEST_CLEAR_RTV_CALLS.store(0, Ordering::Relaxed);
        HOST_TEST_CLEAR_DSV_CALLS.store(0, Ordering::Relaxed);
        HOST_TEST_VIEWPORTS_CALLS.store(0, Ordering::Relaxed);
        HOST_TEST_ROOT_FWD_NUM.store(0, Ordering::Relaxed);
        HOST_TEST_ROOT_FWD_OFF.store(0, Ordering::Relaxed);
        for slot_cell in &HOST_TEST_ROOT_FWD_VALS {
            slot_cell.store(0, Ordering::Relaxed);
        }
        FAKE_CLOSE_CALLS.store(0, Ordering::Relaxed);
        (obj, vt, EmuStateGuard { cl })
    }

    /// Creates tracked CL state with host bindings and optionally marks both
    /// emulation stages dirty/active (mirrors a compactor/emulated dispatch).
    fn seed_host_state(cl: usize, dirty_active: bool) {
        mh_emu::track::on_cmd_reset(cl, 0);
        let arc = mh_emu::track::get_cl_state(cl).expect("cl state");
        let mut s = arc.lock().unwrap();
        s.pso = HOST_TEST_PSO;
        s.gfx.rs = HOST_TEST_GFX_RS;
        s.cmp.rs = HOST_TEST_CMP_RS;
        s.topo = HOST_TEST_TOPO;
        s.has_ib = true;
        s.ib = D3D12IndexBufferView {
            buffer_location: HOST_TEST_IB_VA as u64,
            size_in_bytes: 60,
            format: 0,
        };
        if dirty_active {
            // `mh-emu` owns explicit per-stage dirty flags; activating
            // emulation alone no longer marks stages dirty.
            s.compute_state_dirty = true;
            s.graphics_state_dirty = true;
            mh_emu::track::set_emu_active(&mut s, true);
        }
    }

    fn re_dirty_both(cl: usize) {
        let arc = mh_emu::track::get_cl_state(cl).expect("cl state");
        let mut s = arc.lock().unwrap();
        s.compute_state_dirty = true;
        s.graphics_state_dirty = true;
        if !s.emu_active {
            mh_emu::track::set_emu_active(&mut s, true);
        }
    }

    #[test]
    fn root_setter_hooks_restore_host_state_before_tracking_and_forwarding() {
        let _serial = lock_tests();
        reset_all_hook_tables_for_tests();
        let (mut obj, _vt, _guard) = make_host_isolation_cl();
        let cl = &mut *obj as *mut FakeComObject as usize;
        seed_host_state(cl, true);
        let cl_ptr = &mut *obj as *mut FakeComObject as *mut ID3D12GraphicsCommandList;

        // With `cl_emu_active == true`, root setters are deferred: only tracking
        // runs, with no restore and no forward to the driver. Dirty flags remain
        // set until a non-dispatch host command restores the host state.
        // SAFETY: Fake hooked command list; descriptor handle is a plain value.
        unsafe { hk_c_set_table(cl_ptr, 3, D3D12GpuDescriptorHandle { ptr: 0xAAAA }) };
        assert_eq!(HOST_TEST_PSO_CALLS.load(Ordering::Relaxed), 0);
        assert_eq!(HOST_TEST_CMP_RS_CALLS.load(Ordering::Relaxed), 0);
        assert_eq!(HOST_TEST_GFX_RS_CALLS.load(Ordering::Relaxed), 0);
        assert_eq!(HOST_TEST_IB_CALLS.load(Ordering::Relaxed), 0);
        assert_eq!(HOST_TEST_TOPO_CALLS.load(Ordering::Relaxed), 0);
        assert_eq!(HOST_TEST_ROOT_FWD_CALLS.load(Ordering::Relaxed), 0);
        {
            let arc = mh_emu::track::get_cl_state(cl).expect("cl state");
            let s = arc.lock().unwrap();
            assert_eq!(s.cmp.rs, HOST_TEST_CMP_RS);
            assert_eq!(s.cmp.args[3], mh_emu::track::RootArg::Table(0xAAAA));
            assert!(s.compute_state_dirty);
            assert!(s.graphics_state_dirty);
            assert!(s.emu_active);
        }

        // SAFETY: Fake hooked command list; descriptor handle is a plain value.
        unsafe { hk_g_set_table(cl_ptr, 2, D3D12GpuDescriptorHandle { ptr: 0xBBBB }) };
        assert_eq!(HOST_TEST_PSO_CALLS.load(Ordering::Relaxed), 0);
        assert_eq!(HOST_TEST_CMP_RS_CALLS.load(Ordering::Relaxed), 0);
        assert_eq!(HOST_TEST_GFX_RS_CALLS.load(Ordering::Relaxed), 0);
        assert_eq!(HOST_TEST_IB_CALLS.load(Ordering::Relaxed), 0);
        assert_eq!(HOST_TEST_TOPO_CALLS.load(Ordering::Relaxed), 0);
        assert_eq!(HOST_TEST_ROOT_FWD_CALLS.load(Ordering::Relaxed), 0);
        {
            let arc = mh_emu::track::get_cl_state(cl).expect("cl state");
            let s = arc.lock().unwrap();
            assert_eq!(s.gfx.rs, HOST_TEST_GFX_RS);
            assert_eq!(s.gfx.args[2], mh_emu::track::RootArg::Table(0xBBBB));
            assert_eq!(s.cmp.rs, HOST_TEST_CMP_RS);
            assert_eq!(s.cmp.args[3], mh_emu::track::RootArg::Table(0xAAAA));
            assert!(s.compute_state_dirty);
            assert!(s.graphics_state_dirty);
            assert!(s.emu_active);
        }

        // A subsequent non-dispatch host command (Close) restores both stages
        // and replays the updated root arguments before forwarding Close.
        // SAFETY: Fake hooked command list; Close forwards to `fake_orig_close`.
        let hr = unsafe { hk_cl_close(cl_ptr) };
        assert_eq!(hr, 0);
        assert_eq!(FAKE_CLOSE_CALLS.load(Ordering::Relaxed), 1);
        assert_eq!(HOST_TEST_PSO_CALLS.load(Ordering::Relaxed), 2);
        assert_eq!(HOST_TEST_PSO_LAST.load(Ordering::Relaxed), HOST_TEST_PSO);
        assert_eq!(HOST_TEST_CMP_RS_CALLS.load(Ordering::Relaxed), 1);
        assert_eq!(HOST_TEST_CMP_RS_LAST.load(Ordering::Relaxed), HOST_TEST_CMP_RS);
        assert_eq!(HOST_TEST_GFX_RS_CALLS.load(Ordering::Relaxed), 1);
        assert_eq!(HOST_TEST_GFX_RS_LAST.load(Ordering::Relaxed), HOST_TEST_GFX_RS);
        assert_eq!(HOST_TEST_IB_CALLS.load(Ordering::Relaxed), 1);
        assert_eq!(HOST_TEST_IB_LAST.load(Ordering::Relaxed), HOST_TEST_IB_VA);
        assert_eq!(HOST_TEST_TOPO_CALLS.load(Ordering::Relaxed), 1);
        assert_eq!(HOST_TEST_TOPO_LAST.load(Ordering::Relaxed), HOST_TEST_TOPO as usize);
        // One replay per stage: compute table idx 3 then graphics table idx 2.
        assert_eq!(HOST_TEST_ROOT_FWD_CALLS.load(Ordering::Relaxed), 2);
        assert_eq!(HOST_TEST_ROOT_FWD_LAST_SLOT.load(Ordering::Relaxed), 1);
        assert_eq!(HOST_TEST_ROOT_FWD_LAST_IDX.load(Ordering::Relaxed), 2);
        {
            let arc = mh_emu::track::get_cl_state(cl).expect("cl state");
            let s = arc.lock().unwrap();
            assert_eq!(s.pso, 0);
            assert_eq!(s.gfx.rs, 0);
            assert_eq!(s.cmp.rs, 0);
            assert!(!s.compute_state_dirty);
            assert!(!s.graphics_state_dirty);
            assert!(!s.emu_active);
        }
    }

    #[test]
    fn all_root_setters_restore_matching_stage_and_track_value() {
        let _serial = lock_tests();
        reset_all_hook_tables_for_tests();
        let (mut obj, _vt, _guard) = make_host_isolation_cl();
        let cl = &mut *obj as *mut FakeComObject as usize;
        seed_host_state(cl, true);
        let cl_ptr = &mut *obj as *mut FakeComObject as *mut ID3D12GraphicsCommandList;

        let consts = [0x1111u32, 0x2222u32];
        for (step, graphics) in [false, true].into_iter().enumerate() {
            let ps_index = 10 + step;
            re_dirty_both(cl);
            let pso_before = HOST_TEST_PSO_CALLS.load(Ordering::Relaxed);
            let cmp_before = HOST_TEST_CMP_RS_CALLS.load(Ordering::Relaxed);
            let gfx_before = HOST_TEST_GFX_RS_CALLS.load(Ordering::Relaxed);
            let ib_before = HOST_TEST_IB_CALLS.load(Ordering::Relaxed);
            let topo_before = HOST_TEST_TOPO_CALLS.load(Ordering::Relaxed);
            let fwd_before = HOST_TEST_ROOT_FWD_CALLS.load(Ordering::Relaxed);

            // SAFETY: Fake hooked command list; args are plain values/stack pointers.
            unsafe {
                if graphics {
                    hk_g_set_table(
                        cl_ptr,
                        ps_index as u32,
                        D3D12GpuDescriptorHandle { ptr: 0x11 },
                    );
                } else {
                    hk_c_set_table(
                        cl_ptr,
                        ps_index as u32,
                        D3D12GpuDescriptorHandle { ptr: 0x11 },
                    );
                }
            }
            assert_eq!(HOST_TEST_PSO_CALLS.load(Ordering::Relaxed), pso_before);
            assert_eq!(HOST_TEST_CMP_RS_CALLS.load(Ordering::Relaxed), cmp_before);
            assert_eq!(HOST_TEST_GFX_RS_CALLS.load(Ordering::Relaxed), gfx_before);
            assert_eq!(HOST_TEST_IB_CALLS.load(Ordering::Relaxed), ib_before);
            assert_eq!(HOST_TEST_TOPO_CALLS.load(Ordering::Relaxed), topo_before);
            assert_eq!(HOST_TEST_ROOT_FWD_CALLS.load(Ordering::Relaxed), fwd_before);
            let arc = mh_emu::track::get_cl_state(cl).expect("cl state");
            let s = arc.lock().unwrap();
            let bs = if graphics { &s.gfx } else { &s.cmp };
            assert_eq!(bs.args[ps_index], mh_emu::track::RootArg::Table(0x11));
            assert!(s.compute_state_dirty);
            assert!(s.graphics_state_dirty);
            assert!(s.emu_active);
        }

        // Exercise every remaining setter kind (c1/cn/cbv/srv/uav) for both stages.
        let run = |graphics: bool,
                   call: &dyn Fn(*mut ID3D12GraphicsCommandList),
                   expect_slot: usize,
                   idx: u32,
                   cl: usize| {
            re_dirty_both(cl);
            let pso_before = HOST_TEST_PSO_CALLS.load(Ordering::Relaxed);
            let cmp_before = HOST_TEST_CMP_RS_CALLS.load(Ordering::Relaxed);
            let gfx_before = HOST_TEST_GFX_RS_CALLS.load(Ordering::Relaxed);
            let ib_before = HOST_TEST_IB_CALLS.load(Ordering::Relaxed);
            let topo_before = HOST_TEST_TOPO_CALLS.load(Ordering::Relaxed);
            let fwd_before = HOST_TEST_ROOT_FWD_CALLS.load(Ordering::Relaxed);
            call(cl_ptr);
            assert_eq!(HOST_TEST_PSO_CALLS.load(Ordering::Relaxed), pso_before);
            assert_eq!(HOST_TEST_CMP_RS_CALLS.load(Ordering::Relaxed), cmp_before);
            assert_eq!(HOST_TEST_GFX_RS_CALLS.load(Ordering::Relaxed), gfx_before);
            assert_eq!(HOST_TEST_IB_CALLS.load(Ordering::Relaxed), ib_before);
            assert_eq!(HOST_TEST_TOPO_CALLS.load(Ordering::Relaxed), topo_before);
            assert_eq!(HOST_TEST_ROOT_FWD_CALLS.load(Ordering::Relaxed), fwd_before);
            let arc = mh_emu::track::get_cl_state(cl).expect("cl state");
            let s = arc.lock().unwrap();
            let bs = if graphics { &s.gfx } else { &s.cmp };
            let arg = bs.args[idx as usize].clone();
            match expect_slot {
                2 | 3 => assert_eq!(arg, mh_emu::track::RootArg::Consts(vec![0x55])),
                4 | 5 => assert_eq!(
                    arg,
                    mh_emu::track::RootArg::Consts(vec![consts[0], consts[1]])
                ),
                6 | 7 => assert_eq!(arg, mh_emu::track::RootArg::Cbv(0x77)),
                8 | 9 => assert_eq!(arg, mh_emu::track::RootArg::Srv(0x88)),
                10 | 11 => assert_eq!(arg, mh_emu::track::RootArg::Uav(0x99)),
                _ => unreachable!(),
            }
            assert!(s.compute_state_dirty);
            assert!(s.graphics_state_dirty);
            assert!(s.emu_active);
        };

        // SAFETY: Fake hooked command list; `consts` is a valid stack slice.
        unsafe {
            run(
                false,
                &|p| hk_c_set_c1(p, 20, 0x55, 0),
                2,
                20,
                cl,
            );
            run(
                true,
                &|p| hk_g_set_c1(p, 21, 0x55, 0),
                3,
                21,
                cl,
            );
            run(
                false,
                &|p| hk_c_set_cn(p, 22, 2, consts.as_ptr() as *const c_void, 0),
                4,
                22,
                cl,
            );
            run(
                true,
                &|p| hk_g_set_cn(p, 23, 2, consts.as_ptr() as *const c_void, 0),
                5,
                23,
                cl,
            );
            run(false, &|p| hk_c_set_cbv(p, 24, 0x77), 6, 24, cl);
            run(true, &|p| hk_g_set_cbv(p, 25, 0x77), 7, 25, cl);
            run(false, &|p| hk_c_set_srv(p, 26, 0x88), 8, 26, cl);
            run(true, &|p| hk_g_set_srv(p, 27, 0x88), 9, 27, cl);
            run(false, &|p| hk_c_set_uav(p, 28, 0x99), 10, 28, cl);
            run(true, &|p| hk_g_set_uav(p, 29, 0x99), 11, 29, cl);
        }
    }

    #[test]
    fn root_setter_hooks_when_cl_not_emu_active_restore_before_tracking_and_forwarding() {
        let _serial = lock_tests();
        reset_all_hook_tables_for_tests();
        let (mut obj, _vt, _guard) = make_host_isolation_cl();
        let cl = &mut *obj as *mut FakeComObject as usize;
        seed_host_state(cl, false);
        let cl_ptr = &mut *obj as *mut FakeComObject as *mut ID3D12GraphicsCommandList;

        // Pre-existing tracked host bindings (clean flags: this CL is not
        // emu-active under the `mh-emu` per-stage flags).
        mh_emu::track::on_cmd_root_va(cl, false, 0, 1, 0xCAFE);
        mh_emu::track::on_cmd_root_table(cl, true, 0, 0xBEEF);
        // Keep the global `any_emu_active()` gate satisfied from a peer CL so
        // the non-deferred path actually enters `restore_host_state_if_emu_active`
        // (where both per-stage restores early-out as clean/no-op).
        let peer = cl.wrapping_add(0x10000);
        let peer_arc = mh_emu::track::get_cl_state(peer).expect("peer cl state");
        {
            let mut ps = peer_arc.lock().unwrap();
            mh_emu::track::set_emu_active(&mut ps, true);
        }
        assert!(!mh_emu::cl_emu_active(cl_ptr as *mut c_void));
        assert_eq!(
            mh_emu::cl_stage_emu_flags(cl_ptr as *mut c_void),
            (false, false)
        );

        // SAFETY: Fake hooked command list; CBV virtual address is a plain value.
        unsafe { hk_c_set_cbv(cl_ptr, 2, 0x1234) };
        assert_eq!(HOST_TEST_PSO_CALLS.load(Ordering::Relaxed), 0);
        assert_eq!(HOST_TEST_CMP_RS_CALLS.load(Ordering::Relaxed), 0);
        assert_eq!(HOST_TEST_GFX_RS_CALLS.load(Ordering::Relaxed), 0);
        assert_eq!(HOST_TEST_IB_CALLS.load(Ordering::Relaxed), 0);
        assert_eq!(HOST_TEST_TOPO_CALLS.load(Ordering::Relaxed), 0);
        // Forward of the new CBV (root 2) only; restore was a clean no-op.
        assert_eq!(HOST_TEST_ROOT_FWD_CALLS.load(Ordering::Relaxed), 1);
        assert_eq!(HOST_TEST_ROOT_FWD_LAST_SLOT.load(Ordering::Relaxed), 6);
        assert_eq!(HOST_TEST_ROOT_FWD_LAST_IDX.load(Ordering::Relaxed), 2);
        {
            let arc = mh_emu::track::get_cl_state(cl).expect("cl state");
            let s = arc.lock().unwrap();
            assert_eq!(s.cmp.rs, HOST_TEST_CMP_RS);
            assert_eq!(s.cmp.args[1], mh_emu::track::RootArg::Cbv(0xCAFE));
            assert_eq!(s.cmp.args[2], mh_emu::track::RootArg::Cbv(0x1234));
            assert!(!s.compute_state_dirty);
            assert!(!s.graphics_state_dirty);
            assert!(!s.emu_active);
        }

        // SAFETY: Fake hooked command list; CBV virtual address is a plain value.
        unsafe { hk_g_set_cbv(cl_ptr, 3, 0x5678) };
        assert_eq!(HOST_TEST_PSO_CALLS.load(Ordering::Relaxed), 0);
        assert_eq!(HOST_TEST_GFX_RS_CALLS.load(Ordering::Relaxed), 0);
        assert_eq!(HOST_TEST_IB_CALLS.load(Ordering::Relaxed), 0);
        assert_eq!(HOST_TEST_TOPO_CALLS.load(Ordering::Relaxed), 0);
        // Forward of the new CBV (root 3) only; restore was a clean no-op.
        assert_eq!(HOST_TEST_ROOT_FWD_CALLS.load(Ordering::Relaxed), 2);
        assert_eq!(HOST_TEST_ROOT_FWD_LAST_SLOT.load(Ordering::Relaxed), 7);
        assert_eq!(HOST_TEST_ROOT_FWD_LAST_IDX.load(Ordering::Relaxed), 3);
        {
            let arc = mh_emu::track::get_cl_state(cl).expect("cl state");
            let s = arc.lock().unwrap();
            assert_eq!(s.gfx.rs, HOST_TEST_GFX_RS);
            assert_eq!(s.gfx.args[0], mh_emu::track::RootArg::Table(0xBEEF));
            assert_eq!(s.gfx.args[3], mh_emu::track::RootArg::Cbv(0x5678));
            assert!(!s.compute_state_dirty);
            assert!(!s.graphics_state_dirty);
            assert!(!s.emu_active);
        }

        {
            let mut ps = peer_arc.lock().unwrap();
            ps.emu_dirty_reset();
        }
        mh_emu::track::on_cmd_destroyed(peer);
        assert!(!mh_emu::track::any_emu_active());

        // A clean non-emulated CL follows the same normal path but restore is a
        // no-op; tracking and forwarding still happen.
        seed_host_state(cl, false);
        let pso_before = HOST_TEST_PSO_CALLS.load(Ordering::Relaxed);
        let cmp_rs_before = HOST_TEST_CMP_RS_CALLS.load(Ordering::Relaxed);
        let gfx_rs_before = HOST_TEST_GFX_RS_CALLS.load(Ordering::Relaxed);
        let ib_before = HOST_TEST_IB_CALLS.load(Ordering::Relaxed);
        let topo_before = HOST_TEST_TOPO_CALLS.load(Ordering::Relaxed);
        HOST_TEST_ROOT_FWD_CALLS.store(0, Ordering::Relaxed);
        HOST_TEST_ROOT_FWD_LAST_SLOT.store(0, Ordering::Relaxed);
        HOST_TEST_ROOT_FWD_LAST_IDX.store(0, Ordering::Relaxed);
        // SAFETY: Fake hooked command list; CBV virtual address is a plain value.
        unsafe { hk_c_set_cbv(cl_ptr, 4, 0x9ABC) };
        assert_eq!(HOST_TEST_PSO_CALLS.load(Ordering::Relaxed), pso_before);
        assert_eq!(HOST_TEST_CMP_RS_CALLS.load(Ordering::Relaxed), cmp_rs_before);
        assert_eq!(HOST_TEST_GFX_RS_CALLS.load(Ordering::Relaxed), gfx_rs_before);
        assert_eq!(HOST_TEST_IB_CALLS.load(Ordering::Relaxed), ib_before);
        assert_eq!(HOST_TEST_TOPO_CALLS.load(Ordering::Relaxed), topo_before);
        assert_eq!(HOST_TEST_ROOT_FWD_CALLS.load(Ordering::Relaxed), 1);
        assert_eq!(HOST_TEST_ROOT_FWD_LAST_SLOT.load(Ordering::Relaxed), 6);
        assert_eq!(HOST_TEST_ROOT_FWD_LAST_IDX.load(Ordering::Relaxed), 4);
        {
            let arc = mh_emu::track::get_cl_state(cl).expect("cl state");
            let s = arc.lock().unwrap();
            assert_eq!(s.cmp.args[4], mh_emu::track::RootArg::Cbv(0x9ABC));
            assert!(!s.compute_state_dirty);
            assert!(!s.graphics_state_dirty);
            assert!(!s.emu_active);
        }
    }

    #[test]
    fn root_signature_hooks_prepare_before_tracking_and_forwarding() {
        let _serial = lock_tests();
        reset_all_hook_tables_for_tests();
        let (mut obj, _vt, _guard) = make_host_isolation_cl();
        let cl = &mut *obj as *mut FakeComObject as usize;
        seed_host_state(cl, true);
        let cl_ptr = &mut *obj as *mut FakeComObject as *mut ID3D12GraphicsCommandList;

        const NEW_CMP_RS: usize = 0x2100;
        const NEW_GFX_RS: usize = 0x3100;

        // SAFETY: Fake hooked command list; RS values are opaque non-null tokens.
        unsafe { hk_cl_set_compute_rs(cl_ptr, NEW_CMP_RS as *mut c_void) };
        assert_eq!(HOST_TEST_PSO_CALLS.load(Ordering::Relaxed), 1);
        assert_eq!(HOST_TEST_PSO_LAST.load(Ordering::Relaxed), HOST_TEST_PSO);
        assert_eq!(HOST_TEST_CMP_RS_CALLS.load(Ordering::Relaxed), 1);
        assert_eq!(HOST_TEST_CMP_RS_LAST.load(Ordering::Relaxed), NEW_CMP_RS);
        {
            let arc = mh_emu::track::get_cl_state(cl).expect("cl state");
            let s = arc.lock().unwrap();
            assert_eq!(s.cmp.rs, NEW_CMP_RS);
            assert!(s.cmp.args.is_empty());
            assert!(!s.compute_state_dirty);
            assert!(s.graphics_state_dirty);
            assert!(s.emu_active);
        }

        // SAFETY: Fake hooked command list; RS values are opaque non-null tokens.
        unsafe { hk_cl_set_graphics_rs(cl_ptr, NEW_GFX_RS as *mut c_void) };
        assert_eq!(HOST_TEST_PSO_CALLS.load(Ordering::Relaxed), 2);
        assert_eq!(HOST_TEST_GFX_RS_CALLS.load(Ordering::Relaxed), 1);
        assert_eq!(HOST_TEST_GFX_RS_LAST.load(Ordering::Relaxed), NEW_GFX_RS);
        assert_eq!(HOST_TEST_IB_CALLS.load(Ordering::Relaxed), 1);
        assert_eq!(HOST_TEST_IB_LAST.load(Ordering::Relaxed), HOST_TEST_IB_VA);
        assert_eq!(HOST_TEST_TOPO_CALLS.load(Ordering::Relaxed), 1);
        assert_eq!(HOST_TEST_TOPO_LAST.load(Ordering::Relaxed), HOST_TEST_TOPO as usize);
        {
            let arc = mh_emu::track::get_cl_state(cl).expect("cl state");
            let s = arc.lock().unwrap();
            assert_eq!(s.gfx.rs, NEW_GFX_RS);
            assert!(s.gfx.args.is_empty());
            assert_eq!(s.cmp.rs, NEW_CMP_RS);
            assert!(!s.compute_state_dirty);
            assert!(!s.graphics_state_dirty);
            assert!(!s.emu_active);
        }
    }

    #[test]
    fn descriptor_heaps_and_close_restore_both_stages() {
        let _serial = lock_tests();
        reset_all_hook_tables_for_tests();
        let (mut obj, _vt, _guard) = make_host_isolation_cl();
        let cl = &mut *obj as *mut FakeComObject as usize;
        seed_host_state(cl, true);
        let cl_ptr = &mut *obj as *mut FakeComObject as *mut ID3D12GraphicsCommandList;

        // SAFETY: Fake hooked command list; empty heap array is valid for the fake original.
        unsafe { hk_cl_set_descriptor_heaps(cl_ptr, 0, ptr::null()) };
        assert_eq!(HOST_TEST_CMP_RS_CALLS.load(Ordering::Relaxed), 1);
        assert_eq!(HOST_TEST_PSO_CALLS.load(Ordering::Relaxed), 2);
        assert_eq!(HOST_TEST_GFX_RS_CALLS.load(Ordering::Relaxed), 1);
        assert_eq!(HOST_TEST_IB_CALLS.load(Ordering::Relaxed), 1);
        assert_eq!(HOST_TEST_TOPO_CALLS.load(Ordering::Relaxed), 1);
        assert_eq!(HOST_TEST_DESC_HEAPS_CALLS.load(Ordering::Relaxed), 1);
        {
            let arc = mh_emu::track::get_cl_state(cl).expect("cl state");
            let s = arc.lock().unwrap();
            assert!(!s.compute_state_dirty);
            assert!(!s.graphics_state_dirty);
            assert!(!s.emu_active);
        }

        re_dirty_both(cl);
        // SAFETY: Fake hooked command list; Close forwards to fake_orig_close.
        let hr = unsafe { hk_cl_close(cl_ptr) };
        assert_eq!(hr, 0);
        assert_eq!(FAKE_CLOSE_CALLS.load(Ordering::Relaxed), 1);
        assert_eq!(HOST_TEST_CMP_RS_CALLS.load(Ordering::Relaxed), 2);
        assert_eq!(HOST_TEST_GFX_RS_CALLS.load(Ordering::Relaxed), 2);
        assert_eq!(HOST_TEST_IB_CALLS.load(Ordering::Relaxed), 2);
        assert_eq!(HOST_TEST_TOPO_CALLS.load(Ordering::Relaxed), 2);
        {
            let arc = mh_emu::track::get_cl_state(cl).expect("cl state");
            let s = arc.lock().unwrap();
            // `on_cmd_close` resets tracked state after the restore + Close.
            assert_eq!(s.pso, 0);
            assert_eq!(s.gfx.rs, 0);
            assert_eq!(s.cmp.rs, 0);
            assert!(!s.emu_active);
        }
    }

    #[test]
    fn topology_index_buffer_dispatch_and_draw_indexed_restore_host_state() {
        let _serial = lock_tests();
        reset_all_hook_tables_for_tests();
        let (mut obj, _vt, _guard) = make_host_isolation_cl();
        let cl = &mut *obj as *mut FakeComObject as usize;
        seed_host_state(cl, true);
        let cl_ptr = &mut *obj as *mut FakeComObject as *mut ID3D12GraphicsCommandList;

        const NEW_TOPO: D3D12PrimitiveTopology = 5;
        // SAFETY: Fake hooked command list; topology is a plain integer.
        unsafe { hk_cl_ia_set_primitive_topology(cl_ptr, NEW_TOPO) };
        assert_eq!(HOST_TEST_TOPO_CALLS.load(Ordering::Relaxed), 2);
        assert_eq!(HOST_TEST_TOPO_LAST.load(Ordering::Relaxed), NEW_TOPO as usize);
        {
            let arc = mh_emu::track::get_cl_state(cl).expect("cl state");
            let s = arc.lock().unwrap();
            assert_eq!(s.topo, NEW_TOPO);
            assert!(!s.graphics_state_dirty);
            // Graphics-only restore leaves the compute stage untouched/active.
            assert!(s.compute_state_dirty);
            assert!(s.emu_active);
        }

        let new_ib = D3D12IndexBufferView {
            buffer_location: 0x6000,
            size_in_bytes: 36,
            format: 0,
        };
        re_dirty_both(cl);
        // SAFETY: Fake hooked command list; `new_ib` is a valid stack struct.
        unsafe { hk_cl_ia_set_index_buffer(cl_ptr, &new_ib) };
        assert_eq!(HOST_TEST_IB_LAST.load(Ordering::Relaxed), 0x6000);
        {
            let arc = mh_emu::track::get_cl_state(cl).expect("cl state");
            let s = arc.lock().unwrap();
            assert!(s.has_ib);
            assert_eq!(s.ib.buffer_location, 0x6000);
            assert_eq!(s.ib.size_in_bytes, 36);
            assert!(!s.graphics_state_dirty);
            assert!(s.compute_state_dirty);
            assert!(s.emu_active);
        }

        re_dirty_both(cl);
        // A deferred root setter while emulation is active only updates tracked
        // state; the following Dispatch restores the host and replays the
        // updated root binding.
        assert_eq!(HOST_TEST_ROOT_FWD_CALLS.load(Ordering::Relaxed), 0);
        // SAFETY: Fake hooked command list; CBV virtual address is a plain value.
        unsafe { hk_g_set_cbv(cl_ptr, 30, 0x2222) };
        assert_eq!(HOST_TEST_ROOT_FWD_CALLS.load(Ordering::Relaxed), 0);
        {
            let arc = mh_emu::track::get_cl_state(cl).expect("cl state");
            let s = arc.lock().unwrap();
            assert_eq!(s.gfx.args[30], mh_emu::track::RootArg::Cbv(0x2222));
            assert!(s.graphics_state_dirty);
            assert!(s.compute_state_dirty);
            assert!(s.emu_active);
        }
        // SAFETY: Fake hooked command list; dispatch args are plain integers.
        unsafe { hk_cl_dispatch(cl_ptr, 1, 2, 3) };
        assert_eq!(HOST_TEST_DISPATCH_CALLS.load(Ordering::Relaxed), 1);
        // topology restore + index-buffer restore + dispatch flush each bind the host PSO.
        assert_eq!(HOST_TEST_PSO_CALLS.load(Ordering::Relaxed), 3);
        assert_eq!(HOST_TEST_ROOT_FWD_CALLS.load(Ordering::Relaxed), 1);
        assert_eq!(HOST_TEST_ROOT_FWD_LAST_SLOT.load(Ordering::Relaxed), 7);
        assert_eq!(HOST_TEST_ROOT_FWD_LAST_IDX.load(Ordering::Relaxed), 30);
        {
            let arc = mh_emu::track::get_cl_state(cl).expect("cl state");
            let s = arc.lock().unwrap();
            assert!(!s.compute_state_dirty);
            assert!(!s.graphics_state_dirty);
            assert!(!s.emu_active);
        }

        re_dirty_both(cl);
        // SAFETY: Fake hooked command list; draw args are plain integers.
        unsafe { hk_cl_draw_indexed_instanced(cl_ptr, 3, 1, 0, 0, 0) };
        assert_eq!(HOST_TEST_DRAW_IDX_CALLS.load(Ordering::Relaxed), 1);
        {
            let arc = mh_emu::track::get_cl_state(cl).expect("cl state");
            let s = arc.lock().unwrap();
            assert!(!s.compute_state_dirty);
            assert!(!s.graphics_state_dirty);
            assert!(!s.emu_active);
        }
    }

    // -----------------------------------------------------------------------
    // Hotfix v0.10.9: per-stage deferral + lock-free ops cache + bench
    // -----------------------------------------------------------------------

    /// Marks only the requested emulation stage(s) dirty while keeping
    /// `emu_active == true` (and the global active counter balanced).
    fn seed_only_stage_dirty(cl: usize, graphics: bool, compute: bool) {
        let arc = mh_emu::track::get_cl_state(cl).expect("cl state");
        let mut s = arc.lock().unwrap();
        if !s.emu_active {
            mh_emu::track::set_emu_active(&mut s, true);
        }
        s.graphics_state_dirty = graphics;
        s.compute_state_dirty = compute;
    }

    fn reset_host_test_counters() {
        HOST_TEST_PSO_CALLS.store(0, Ordering::Relaxed);
        HOST_TEST_CMP_RS_CALLS.store(0, Ordering::Relaxed);
        HOST_TEST_GFX_RS_CALLS.store(0, Ordering::Relaxed);
        HOST_TEST_IB_CALLS.store(0, Ordering::Relaxed);
        HOST_TEST_TOPO_CALLS.store(0, Ordering::Relaxed);
        HOST_TEST_ROOT_FWD_CALLS.store(0, Ordering::Relaxed);
        HOST_TEST_ROOT_FWD_LAST_SLOT.store(0, Ordering::Relaxed);
        HOST_TEST_ROOT_FWD_LAST_IDX.store(0, Ordering::Relaxed);
        HOST_TEST_DESC_HEAPS_CALLS.store(0, Ordering::Relaxed);
        HOST_TEST_DISPATCH_CALLS.store(0, Ordering::Relaxed);
        HOST_TEST_DRAW_IDX_CALLS.store(0, Ordering::Relaxed);
        HOST_TEST_BUNDLE_CALLS.store(0, Ordering::Relaxed);
        HOST_TEST_BUNDLE_PSO_CALLS_AT_CALL.store(0, Ordering::Relaxed);
        HOST_TEST_BRP_CALLS.store(0, Ordering::Relaxed);
        HOST_TEST_BRP_PSO_CALLS_AT_CALL.store(0, Ordering::Relaxed);
        HOST_TEST_OM_RT_CALLS.store(0, Ordering::Relaxed);
        HOST_TEST_CLEAR_RTV_CALLS.store(0, Ordering::Relaxed);
        HOST_TEST_CLEAR_DSV_CALLS.store(0, Ordering::Relaxed);
        HOST_TEST_VIEWPORTS_CALLS.store(0, Ordering::Relaxed);
        HOST_TEST_ROOT_FWD_NUM.store(0, Ordering::Relaxed);
        HOST_TEST_ROOT_FWD_OFF.store(0, Ordering::Relaxed);
        for slot_cell in &HOST_TEST_ROOT_FWD_VALS {
            slot_cell.store(0, Ordering::Relaxed);
        }
    }

    fn assert_zero_host_driver_calls() {
        assert_eq!(HOST_TEST_PSO_CALLS.load(Ordering::Relaxed), 0, "PSO");
        assert_eq!(HOST_TEST_CMP_RS_CALLS.load(Ordering::Relaxed), 0, "CMP_RS");
        assert_eq!(HOST_TEST_GFX_RS_CALLS.load(Ordering::Relaxed), 0, "GFX_RS");
        assert_eq!(HOST_TEST_IB_CALLS.load(Ordering::Relaxed), 0, "IB");
        assert_eq!(HOST_TEST_TOPO_CALLS.load(Ordering::Relaxed), 0, "TOPO");
        assert_eq!(
            HOST_TEST_ROOT_FWD_CALLS.load(Ordering::Relaxed),
            0,
            "ROOT_FWD"
        );
    }

    fn ops_snapshot(o: &EmuClOps) -> Vec<Option<usize>> {
        vec![
            o.resource_barrier.map(|f| f as usize),
            o.set_pipeline_state.map(|f| f as usize),
            o.set_compute_rs.map(|f| f as usize),
            o.set_graphics_rs.map(|f| f as usize),
            o.set_compute_table.map(|f| f as usize),
            o.set_graphics_table.map(|f| f as usize),
            o.set_compute_consts.map(|f| f as usize),
            o.set_graphics_consts.map(|f| f as usize),
            o.set_compute_cbv.map(|f| f as usize),
            o.set_graphics_cbv.map(|f| f as usize),
            o.set_compute_srv.map(|f| f as usize),
            o.set_graphics_srv.map(|f| f as usize),
            o.set_compute_uav.map(|f| f as usize),
            o.set_graphics_uav.map(|f| f as usize),
            o.ia_set_index_buffer.map(|f| f as usize),
            o.ia_set_primitive_topology.map(|f| f as usize),
            o.dispatch.map(|f| f as usize),
            o.draw_indexed_instanced.map(|f| f as usize),
            o.draw_instanced.map(|f| f as usize),
            o.execute_indirect.map(|f| f as usize),
            o.copy_buffer_region.map(|f| f as usize),
            o.end_query.map(|f| f as usize),
            o.resolve_query_data.map(|f| f as usize),
            o.create_buffer.map(|f| f as usize),
            o.create_command_signature.map(|f| f as usize),
            o.create_compute_pso.map(|f| f as usize),
            o.create_gfx_pso.map(|f| f as usize),
            o.create_root_signature.map(|f| f as usize),
        ]
    }

    #[test]
    fn graphics_root_setters_deferred_when_only_graphics_active() {
        let _serial = lock_tests();
        reset_all_hook_tables_for_tests();
        let (mut obj, _vt, _guard) = make_host_isolation_cl();
        let cl = &mut *obj as *mut FakeComObject as usize;
        seed_host_state(cl, false);
        seed_only_stage_dirty(cl, true, false);
        reset_host_test_counters();
        let cl_void = &mut *obj as *mut FakeComObject as *mut c_void;
        assert_eq!(mh_emu::cl_stage_emu_flags(cl_void), (true, false));
        assert!(mh_emu::cl_emu_graphics_active(cl_void));
        assert!(!mh_emu::cl_emu_compute_active(cl_void));
        let cl_ptr = &mut *obj as *mut FakeComObject as *mut ID3D12GraphicsCommandList;

        let consts = [0x1111u32, 0x2222u32];
        // SAFETY: Fake hooked command list; args are plain values/stack pointers.
        unsafe {
            hk_g_set_table(cl_ptr, 3, D3D12GpuDescriptorHandle { ptr: 0xAAAA });
            hk_g_set_c1(cl_ptr, 4, 0x11, 0);
            hk_g_set_cn(cl_ptr, 5, 2, consts.as_ptr() as *const c_void, 0);
            hk_g_set_cbv(cl_ptr, 6, 0x2000);
            hk_g_set_srv(cl_ptr, 7, 0x3000);
            hk_g_set_uav(cl_ptr, 8, 0x4000);
        }
        assert_zero_host_driver_calls();
        {
            let arc = mh_emu::track::get_cl_state(cl).expect("cl state");
            let s = arc.lock().unwrap();
            assert_eq!(s.gfx.args[3], mh_emu::track::RootArg::Table(0xAAAA));
            assert_eq!(s.gfx.args[4], mh_emu::track::RootArg::Consts(vec![0x11]));
            assert_eq!(
                s.gfx.args[5],
                mh_emu::track::RootArg::Consts(vec![0x1111, 0x2222])
            );
            assert_eq!(s.gfx.args[6], mh_emu::track::RootArg::Cbv(0x2000));
            assert_eq!(s.gfx.args[7], mh_emu::track::RootArg::Srv(0x3000));
            assert_eq!(s.gfx.args[8], mh_emu::track::RootArg::Uav(0x4000));
            assert!(s.graphics_state_dirty);
            assert!(!s.compute_state_dirty);
            assert!(s.emu_active);
        }

        // Symmetric: only compute active -> graphics setter must forward to the
        // driver and must not restore (graphics was already clean).
        seed_host_state(cl, false);
        seed_only_stage_dirty(cl, false, true);
        reset_host_test_counters();
        // SAFETY: Fake hooked command list; `cl_void` is a live fake COM pointer.
        assert_eq!(
            mh_emu::cl_stage_emu_flags(&mut *obj as *mut FakeComObject as *mut c_void),
            (false, true)
        );
        // SAFETY: Fake hooked command list; descriptor handle is a plain value.
        unsafe { hk_g_set_table(cl_ptr, 2, D3D12GpuDescriptorHandle { ptr: 0x7777 }) };
        assert_eq!(HOST_TEST_ROOT_FWD_CALLS.load(Ordering::Relaxed), 1);
        assert_eq!(HOST_TEST_ROOT_FWD_LAST_SLOT.load(Ordering::Relaxed), 1);
        assert_eq!(HOST_TEST_ROOT_FWD_LAST_IDX.load(Ordering::Relaxed), 2);
        assert_eq!(HOST_TEST_PSO_CALLS.load(Ordering::Relaxed), 0);
        assert_eq!(HOST_TEST_GFX_RS_CALLS.load(Ordering::Relaxed), 0);
        assert_eq!(HOST_TEST_CMP_RS_CALLS.load(Ordering::Relaxed), 0);
        assert_eq!(HOST_TEST_IB_CALLS.load(Ordering::Relaxed), 0);
        assert_eq!(HOST_TEST_TOPO_CALLS.load(Ordering::Relaxed), 0);
        {
            let arc = mh_emu::track::get_cl_state(cl).expect("cl state");
            let s = arc.lock().unwrap();
            assert_eq!(s.gfx.args[2], mh_emu::track::RootArg::Table(0x7777));
            assert!(!s.graphics_state_dirty);
            assert!(s.compute_state_dirty);
            assert!(s.emu_active);
        }
    }

    #[test]
    fn compute_root_setter_forwards_without_defer_or_compute_restore_when_only_graphics_active() {
        let _serial = lock_tests();
        reset_all_hook_tables_for_tests();
        let (mut obj, _vt, _guard) = make_host_isolation_cl();
        let cl = &mut *obj as *mut FakeComObject as usize;
        seed_host_state(cl, false);
        seed_only_stage_dirty(cl, true, false);
        reset_host_test_counters();
        let cl_ptr = &mut *obj as *mut FakeComObject as *mut ID3D12GraphicsCommandList;

        // SAFETY: Fake hooked command list; descriptor handle is a plain value.
        unsafe { hk_c_set_table(cl_ptr, 7, D3D12GpuDescriptorHandle { ptr: 0x5151 }) };
        assert_eq!(
            HOST_TEST_ROOT_FWD_CALLS.load(Ordering::Relaxed),
            1,
            "compute setter must forward when only graphics is active"
        );
        assert_eq!(HOST_TEST_ROOT_FWD_LAST_SLOT.load(Ordering::Relaxed), 0);
        assert_eq!(HOST_TEST_ROOT_FWD_LAST_IDX.load(Ordering::Relaxed), 7);
        // No compute restore (compute was clean) and no graphics restore.
        assert_eq!(HOST_TEST_PSO_CALLS.load(Ordering::Relaxed), 0);
        assert_eq!(HOST_TEST_CMP_RS_CALLS.load(Ordering::Relaxed), 0);
        assert_eq!(HOST_TEST_GFX_RS_CALLS.load(Ordering::Relaxed), 0);
        assert_eq!(HOST_TEST_IB_CALLS.load(Ordering::Relaxed), 0);
        assert_eq!(HOST_TEST_TOPO_CALLS.load(Ordering::Relaxed), 0);
        {
            let arc = mh_emu::track::get_cl_state(cl).expect("cl state");
            let s = arc.lock().unwrap();
            assert_eq!(s.cmp.args[7], mh_emu::track::RootArg::Table(0x5151));
            assert!(s.graphics_state_dirty);
            assert!(!s.compute_state_dirty);
            assert!(s.emu_active);
        }
    }

    #[test]
    fn root_signature_hooks_only_prepare_dirty_matching_stage() {
        let _serial = lock_tests();
        reset_all_hook_tables_for_tests();
        let (mut obj, _vt, _guard) = make_host_isolation_cl();
        let cl = &mut *obj as *mut FakeComObject as usize;
        let cl_ptr = &mut *obj as *mut FakeComObject as *mut ID3D12GraphicsCommandList;

        const NEW_GFX_RS: usize = 0x3100;
        const NEW_CMP_RS: usize = 0x2100;

        // Only compute dirty: graphics RS hook must not prepare/restore graphics.
        seed_host_state(cl, false);
        seed_only_stage_dirty(cl, false, true);
        reset_host_test_counters();
        // SAFETY: Fake hooked command list; RS token is an opaque non-null value.
        unsafe { hk_cl_set_graphics_rs(cl_ptr, NEW_GFX_RS as *mut c_void) };
        assert_eq!(HOST_TEST_GFX_RS_CALLS.load(Ordering::Relaxed), 1);
        assert_eq!(HOST_TEST_GFX_RS_LAST.load(Ordering::Relaxed), NEW_GFX_RS);
        assert_eq!(HOST_TEST_PSO_CALLS.load(Ordering::Relaxed), 0);
        assert_eq!(HOST_TEST_CMP_RS_CALLS.load(Ordering::Relaxed), 0);
        assert_eq!(HOST_TEST_IB_CALLS.load(Ordering::Relaxed), 0);
        assert_eq!(HOST_TEST_TOPO_CALLS.load(Ordering::Relaxed), 0);
        {
            let arc = mh_emu::track::get_cl_state(cl).expect("cl state");
            let s = arc.lock().unwrap();
            assert_eq!(s.gfx.rs, NEW_GFX_RS);
            assert!(!s.graphics_state_dirty);
            assert!(s.compute_state_dirty);
            assert!(s.emu_active);
        }

        // Only graphics dirty: compute RS hook must not prepare/restore compute.
        seed_host_state(cl, false);
        seed_only_stage_dirty(cl, true, false);
        reset_host_test_counters();
        // SAFETY: Fake hooked command list; RS token is an opaque non-null value.
        unsafe { hk_cl_set_compute_rs(cl_ptr, NEW_CMP_RS as *mut c_void) };
        assert_eq!(HOST_TEST_CMP_RS_CALLS.load(Ordering::Relaxed), 1);
        assert_eq!(HOST_TEST_CMP_RS_LAST.load(Ordering::Relaxed), NEW_CMP_RS);
        assert_eq!(HOST_TEST_PSO_CALLS.load(Ordering::Relaxed), 0);
        assert_eq!(HOST_TEST_GFX_RS_CALLS.load(Ordering::Relaxed), 0);
        assert_eq!(HOST_TEST_IB_CALLS.load(Ordering::Relaxed), 0);
        assert_eq!(HOST_TEST_TOPO_CALLS.load(Ordering::Relaxed), 0);
        {
            let arc = mh_emu::track::get_cl_state(cl).expect("cl state");
            let s = arc.lock().unwrap();
            assert_eq!(s.cmp.rs, NEW_CMP_RS);
            assert!(!s.compute_state_dirty);
            assert!(s.graphics_state_dirty);
            assert!(s.emu_active);
        }
    }

    #[test]
    fn ops_cache_epoch_invalidation_and_multithread_hits() {
        let _serial = lock_tests();
        reset_all_hook_tables_for_tests();
        type FnExecInd = unsafe extern "system" fn(
            *mut ID3D12GraphicsCommandList,
            *mut c_void,
            u32,
            *mut c_void,
            u64,
            *mut c_void,
            u64,
        );
        let orig_a: FnExecInd = fake_orig_exec_indirect_a;
        let orig_b: FnExecInd = fake_orig_exec_indirect_b;
        let vt = make_vtable();
        vt[slots::CL_EXECUTE_INDIRECT] = fake_orig_exec_indirect_a as *const () as *mut c_void;
        let mut obj = fake_cl(
            vt.as_ptr() as *const c_void,
            CAP_GRAPHICS | CAP_LIST4 | CAP_LIST6 | CAP_LIST7,
        );
        let cl_addr = &mut obj as *mut FakeComObject as usize;
        let cl_ptr = &mut obj as *mut FakeComObject as *mut c_void;
        // SAFETY: Fake CL with a valid 81-slot heap vtable; slot 59 has an original.
        unsafe {
            T_CL_EXECUTE_INDIRECT.hook_slot(
                cl_ptr,
                slots::CL_EXECUTE_INDIRECT,
                hk_cl_execute_indirect as *const () as *mut c_void,
            );
        }
        // SAFETY: `cl_ptr` is a live fake hooked command list.
        let ops_a = unsafe { make_emu_cl_ops(cl_ptr) };
        let expected_a = ops_snapshot(&ops_a);
        assert_eq!(ops_a.execute_indirect.map(|f| f as usize), Some(orig_a as usize));

        // Warm TLS + shared cache, then hammer it from 4 threads: every thread
        // must observe the exact same pointers without recomputing originals.
        let expected_a_threads = expected_a.clone();
        let handles: Vec<_> = (0..4)
            .map(|_| {
                let expected = expected_a_threads.clone();
                std::thread::spawn(move || {
                    let cl_ptr = cl_addr as *mut c_void;
                    for _ in 0..256 {
                        // SAFETY: `obj` stays alive until all threads join.
                        let ops = unsafe { make_emu_cl_ops(cl_ptr) };
                        assert_eq!(ops_snapshot(&ops), expected);
                    }
                })
            })
            .collect();
        for h in handles {
            h.join().expect("ops cache worker panicked");
        }

        // Simulate D3D12Core rewriting the same-vtable slot / Reset: bump epoch
        // via invalidate_cl_ops and verify no stale original is ever returned.
        // SAFETY: Same fake object; new original is a valid matching function.
        unsafe {
            vt[slots::CL_EXECUTE_INDIRECT] =
                fake_orig_exec_indirect_b as *const () as *mut c_void;
            T_CL_EXECUTE_INDIRECT.hook_slot(
                cl_ptr,
                slots::CL_EXECUTE_INDIRECT,
                hk_cl_execute_indirect as *const () as *mut c_void,
            );
        }
        let epoch_before = CL_OPS_EPOCH.load(Ordering::Acquire);
        invalidate_cl_ops(cl_addr);
        assert_eq!(CL_OPS_EPOCH.load(Ordering::Acquire), epoch_before + 1);

        // SAFETY: `cl_ptr` is a live fake hooked command list.
        let ops_b = unsafe { make_emu_cl_ops(cl_ptr) };
        let expected_b = ops_snapshot(&ops_b);
        assert_eq!(ops_b.execute_indirect.map(|f| f as usize), Some(orig_b as usize));
        assert_ne!(expected_a, expected_b);
        let expected_b_threads = expected_b.clone();
        let handles: Vec<_> = (0..4)
            .map(|_| {
                let expected = expected_b_threads.clone();
                std::thread::spawn(move || {
                    let cl_ptr = cl_addr as *mut c_void;
                    for _ in 0..128 {
                        // SAFETY: `obj` stays alive until all threads join.
                        let ops = unsafe { make_emu_cl_ops(cl_ptr) };
                        assert_eq!(ops_snapshot(&ops), expected);
                    }
                })
            })
            .collect();
        for h in handles {
            h.join().expect("ops cache worker panicked");
        }

        // Vtable pointer swap without explicit invalidation also misses the TLS
        // entry (key includes current vtable word) and resolves the new original.
        let vt2 = make_vtable();
        vt2[slots::CL_EXECUTE_INDIRECT] = fake_orig_exec_indirect_a as *const () as *mut c_void;
        obj.vtbl = vt2.as_ptr() as *const c_void;
        assert_eq!(obj.vtbl, vt2.as_ptr() as *const c_void);
        // SAFETY: Fake object now points at `vt2`, which has the original in slot 59.
        unsafe {
            T_CL_EXECUTE_INDIRECT.hook_slot(
                cl_ptr,
                slots::CL_EXECUTE_INDIRECT,
                hk_cl_execute_indirect as *const () as *mut c_void,
            );
            let ops = make_emu_cl_ops(cl_ptr);
            assert_eq!(ops.execute_indirect.map(|f| f as usize), Some(orig_a as usize));
        }
        invalidate_cl_ops(cl_addr);
    }

    #[test]
    fn virtual_query_not_in_command_list_hot_paths() {
        let src = include_str!("hooks.rs");
        let prod = src.split_once("mod tests").expect("tests module").0;
        let (install, hooks_part) = prod
            .split_once("// CommandList hooks")
            .expect("command-list hook marker");
        assert!(
            install.contains("VirtualQuery"),
            "VirtualQuery must exist in install-time vtable probing"
        );
        assert!(
            !hooks_part.contains("VirtualQuery"),
            "VirtualQuery must not be reachable from command-list hooks/hot paths"
        );
        assert!(
            !hooks_part.contains("readable_prefix_slots"),
            "readable_prefix_slots is install-only and must not be called from hooks"
        );
    }

    #[test]
    fn bench_dispatch_mesh_graphics_roots_4_threads() {
        let _serial = lock_tests();
        reset_all_hook_tables_for_tests();
        let mut items = Vec::new();
        for _ in 0..4 {
            let (obj, vt, guard) = make_host_isolation_cl();
            let cl = &*obj as *const FakeComObject as usize;
            seed_host_state(cl, false);
            seed_only_stage_dirty(cl, true, false);
            items.push((obj, vt, guard, cl));
        }
        reset_host_test_counters();

        const ITERS: u32 = 5_000;
        let start = std::time::Instant::now();
        let handles: Vec<_> = items
            .iter()
            .map(|(_, _, _, cl_addr)| {
                let cl_addr = *cl_addr;
                std::thread::spawn(move || {
                    let cl_gfx = cl_addr as *mut c_void as *mut ID3D12GraphicsCommandList;
                    let cl_mesh = cl_addr as *mut c_void as *mut ID3D12GraphicsCommandList6;
                    for i in 0..ITERS {
                        // SAFETY: Fake hooked CL stays alive until all workers join;
                        // HandleDispatchMesh returns false (non-emu PSO), no GPU needed.
                        unsafe {
                            hk_cl_dispatch_mesh(cl_mesh, 1, 1, 1);
                            hk_g_set_table(
                                cl_gfx,
                                0,
                                D3D12GpuDescriptorHandle {
                                    ptr: u64::from(i) + 1,
                                },
                            );
                            hk_g_set_cbv(cl_gfx, 1, u64::from(i) + 1);
                        }
                    }
                })
            })
            .collect();
        for h in handles {
            h.join().expect("bench worker panicked");
        }
        let elapsed = start.elapsed();
        let draws = u64::from(ITERS) * 4;
        let us_per_draw = elapsed.as_secs_f64() * 1e6 / draws as f64;
        println!(
            "bench_v0_10_9: {draws} interleaved DispatchMesh+SetGraphicsRoot* in {:?} = {:.2} us/draw",
            elapsed, us_per_draw
        );
        assert!(
            elapsed.as_secs_f64() < 5.0,
            "benchmark must stay deterministic/fast (<5s), took {:?}",
            elapsed
        );
        assert_zero_host_driver_calls();
        // Drop guards after joining threads.
        drop(items);
    }

    // -----------------------------------------------------------------------
    // Hotfix v0.10.10: deferred root constants, host command restore, bundle /
    // render-pass isolation, ExecuteIndirect panic safety and def stability
    // -----------------------------------------------------------------------

    #[test]
    fn graphics_root_constants_offsets_merge_and_restore() {
        let _serial = lock_tests();
        reset_all_hook_tables_for_tests();
        let (mut obj, _vt, _guard) = make_host_isolation_cl();
        let cl = &mut *obj as *mut FakeComObject as usize;
        seed_host_state(cl, false);
        seed_only_stage_dirty(cl, true, false);
        reset_host_test_counters();
        let cl_ptr = &mut *obj as *mut FakeComObject as *mut ID3D12GraphicsCommandList;

        let part = [0x1111u32, 0x2222u32];
        let one = [0xBBBBu32];
        // SAFETY: Fake hooked command list; values are stack arrays and indices plain.
        unsafe {
            hk_g_set_cn(cl_ptr, 2, 2, part.as_ptr() as *const c_void, 2);
            hk_g_set_c1(cl_ptr, 2, 0xAAAA, 0);
            hk_g_set_cn(cl_ptr, 2, 1, one.as_ptr() as *const c_void, 1);
        }
        // Active graphics stage defers everything: no driver call while recording.
        assert_zero_host_driver_calls();
        {
            let arc = mh_emu::track::get_cl_state(cl).expect("cl state");
            let s = arc.lock().unwrap();
            assert_eq!(
                s.gfx.args[2],
                mh_emu::track::RootArg::Consts(vec![0xAAAA, 0xBBBB, 0x1111, 0x2222])
            );
            assert!(s.graphics_state_dirty);
            assert!(!s.compute_state_dirty);
            assert!(s.emu_active);
        }

        // Close flushes/restores host graphics state before forwarding: the
        // merged constants must be replayed as one call at offset 0.
        // SAFETY: Fake hooked command list; Close forwards to `fake_orig_close`.
        let hr = unsafe { hk_cl_close(cl_ptr) };
        assert_eq!(hr, 0);
        assert_eq!(HOST_TEST_ROOT_FWD_CALLS.load(Ordering::Relaxed), 1);
        assert_eq!(HOST_TEST_ROOT_FWD_LAST_SLOT.load(Ordering::Relaxed), 5);
        assert_eq!(HOST_TEST_ROOT_FWD_LAST_IDX.load(Ordering::Relaxed), 2);
        assert_eq!(HOST_TEST_ROOT_FWD_NUM.load(Ordering::Relaxed), 4);
        assert_eq!(HOST_TEST_ROOT_FWD_OFF.load(Ordering::Relaxed), 0);
        assert_eq!(
            HOST_TEST_ROOT_FWD_VALS
                .iter()
                .map(|v| v.load(Ordering::Relaxed) as u32)
                .collect::<Vec<_>>(),
            vec![0xAAAA, 0xBBBB, 0x1111, 0x2222]
        );
        assert_eq!(HOST_TEST_PSO_CALLS.load(Ordering::Relaxed), 1);
        assert_eq!(HOST_TEST_CMP_RS_CALLS.load(Ordering::Relaxed), 0);
        assert_eq!(HOST_TEST_GFX_RS_CALLS.load(Ordering::Relaxed), 1);
        assert_eq!(HOST_TEST_IB_CALLS.load(Ordering::Relaxed), 1);
        assert_eq!(HOST_TEST_TOPO_CALLS.load(Ordering::Relaxed), 1);
    }

    #[test]
    fn compute_root_constants_offsets_merge_and_restore_on_dispatch() {
        let _serial = lock_tests();
        reset_all_hook_tables_for_tests();
        let (mut obj, _vt, _guard) = make_host_isolation_cl();
        let cl = &mut *obj as *mut FakeComObject as usize;
        seed_host_state(cl, false);
        seed_only_stage_dirty(cl, false, true);
        reset_host_test_counters();
        let cl_ptr = &mut *obj as *mut FakeComObject as *mut ID3D12GraphicsCommandList;

        let tail = [0xDEADu32, 0xBEEFu32];
        // SAFETY: Fake hooked command list; values are stack arrays and indices plain.
        unsafe {
            hk_c_set_c1(cl_ptr, 7, 0xCAFE, 0);
            hk_c_set_cn(cl_ptr, 7, 2, tail.as_ptr() as *const c_void, 2);
        }
        assert_zero_host_driver_calls();
        {
            let arc = mh_emu::track::get_cl_state(cl).expect("cl state");
            let s = arc.lock().unwrap();
            assert_eq!(
                s.cmp.args[7],
                mh_emu::track::RootArg::Consts(vec![0xCAFE, 0, 0xDEAD, 0xBEEF])
            );
            assert!(!s.graphics_state_dirty);
            assert!(s.compute_state_dirty);
        }

        // SAFETY: Fake hooked command list; dispatch args are plain integers.
        unsafe { hk_cl_dispatch(cl_ptr, 1, 1, 1) };
        assert_eq!(HOST_TEST_DISPATCH_CALLS.load(Ordering::Relaxed), 1);
        assert_eq!(HOST_TEST_ROOT_FWD_CALLS.load(Ordering::Relaxed), 1);
        assert_eq!(HOST_TEST_ROOT_FWD_LAST_SLOT.load(Ordering::Relaxed), 4);
        assert_eq!(HOST_TEST_ROOT_FWD_LAST_IDX.load(Ordering::Relaxed), 7);
        assert_eq!(HOST_TEST_ROOT_FWD_NUM.load(Ordering::Relaxed), 4);
        assert_eq!(HOST_TEST_ROOT_FWD_OFF.load(Ordering::Relaxed), 0);
        assert_eq!(
            HOST_TEST_ROOT_FWD_VALS
                .iter()
                .map(|v| v.load(Ordering::Relaxed) as u32)
                .collect::<Vec<_>>(),
            vec![0xCAFE, 0, 0xDEAD, 0xBEEF]
        );
        assert_eq!(HOST_TEST_PSO_CALLS.load(Ordering::Relaxed), 1);
        assert_eq!(HOST_TEST_CMP_RS_CALLS.load(Ordering::Relaxed), 1);
        assert_eq!(HOST_TEST_GFX_RS_CALLS.load(Ordering::Relaxed), 1);
        assert_eq!(HOST_TEST_IB_CALLS.load(Ordering::Relaxed), 1);
        assert_eq!(HOST_TEST_TOPO_CALLS.load(Ordering::Relaxed), 1);
        {
            let arc = mh_emu::track::get_cl_state(cl).expect("cl state");
            let s = arc.lock().unwrap();
            assert!(!s.compute_state_dirty);
            assert!(!s.graphics_state_dirty);
            assert!(!s.emu_active);
        }
    }

    #[test]
    fn set_pipeline_state_host_restores_dirty_stages_before_forward() {
        let _serial = lock_tests();
        reset_all_hook_tables_for_tests();
        let (mut obj, _vt, _guard) = make_host_isolation_cl();
        let cl = &mut *obj as *mut FakeComObject as usize;
        let cl_ptr = &mut *obj as *mut FakeComObject as *mut ID3D12GraphicsCommandList;

        // Both stages dirty: compute restore + graphics restore + forward new PSO.
        seed_host_state(cl, true);
        reset_host_test_counters();
        const NEW_HOST_PSO: usize = 0x4444;
        // SAFETY: Fake hooked command list; opaque non-emu PSO token.
        unsafe { hk_cl_set_pipeline_state(cl_ptr, NEW_HOST_PSO as *mut c_void) };
        assert_eq!(HOST_TEST_PSO_CALLS.load(Ordering::Relaxed), 3);
        assert_eq!(HOST_TEST_PSO_LAST.load(Ordering::Relaxed), NEW_HOST_PSO);
        assert_eq!(HOST_TEST_CMP_RS_CALLS.load(Ordering::Relaxed), 1);
        assert_eq!(HOST_TEST_GFX_RS_CALLS.load(Ordering::Relaxed), 1);
        assert_eq!(HOST_TEST_IB_CALLS.load(Ordering::Relaxed), 1);
        assert_eq!(HOST_TEST_TOPO_CALLS.load(Ordering::Relaxed), 1);
        {
            let arc = mh_emu::track::get_cl_state(cl).expect("cl state");
            let s = arc.lock().unwrap();
            assert_eq!(s.pso, NEW_HOST_PSO);
            assert!(!s.compute_state_dirty);
            assert!(!s.graphics_state_dirty);
            assert!(!s.emu_active);
        }

        // Only graphics dirty: compute restore must be skipped.
        seed_host_state(cl, false);
        seed_only_stage_dirty(cl, true, false);
        reset_host_test_counters();
        const NEW_HOST_PSO2: usize = 0x5555;
        // SAFETY: Fake hooked command list; opaque non-emu PSO token.
        unsafe { hk_cl_set_pipeline_state(cl_ptr, NEW_HOST_PSO2 as *mut c_void) };
        assert_eq!(HOST_TEST_PSO_CALLS.load(Ordering::Relaxed), 2);
        assert_eq!(HOST_TEST_PSO_LAST.load(Ordering::Relaxed), NEW_HOST_PSO2);
        assert_eq!(HOST_TEST_CMP_RS_CALLS.load(Ordering::Relaxed), 0);
        assert_eq!(HOST_TEST_GFX_RS_CALLS.load(Ordering::Relaxed), 1);
        assert_eq!(HOST_TEST_IB_CALLS.load(Ordering::Relaxed), 1);
        assert_eq!(HOST_TEST_TOPO_CALLS.load(Ordering::Relaxed), 1);
        {
            let arc = mh_emu::track::get_cl_state(cl).expect("cl state");
            let s = arc.lock().unwrap();
            assert_eq!(s.pso, NEW_HOST_PSO2);
            assert!(!s.compute_state_dirty);
            assert!(!s.graphics_state_dirty);
            assert!(!s.emu_active);
        }
    }

    #[test]
    fn execute_bundle_restores_host_state_before_forwarding() {
        let _serial = lock_tests();
        reset_all_hook_tables_for_tests();
        let (mut obj, _vt, _guard) = make_host_isolation_cl();
        let cl = &mut *obj as *mut FakeComObject as usize;
        let cl_ptr = &mut *obj as *mut FakeComObject as *mut ID3D12GraphicsCommandList;

        seed_host_state(cl, true);
        reset_host_test_counters();
        // SAFETY: Fake hooked command list; bundle pointer is an opaque non-emu token.
        unsafe { hk_cl_execute_bundle(cl_ptr, 0x7000usize as *mut c_void) };
        assert_eq!(HOST_TEST_BUNDLE_CALLS.load(Ordering::Relaxed), 1);
        // Both stages restored before the bundle executes.
        assert_eq!(HOST_TEST_BUNDLE_PSO_CALLS_AT_CALL.load(Ordering::Relaxed), 2);
        assert_eq!(HOST_TEST_PSO_CALLS.load(Ordering::Relaxed), 2);
        assert_eq!(HOST_TEST_CMP_RS_CALLS.load(Ordering::Relaxed), 1);
        assert_eq!(HOST_TEST_GFX_RS_CALLS.load(Ordering::Relaxed), 1);
        assert_eq!(HOST_TEST_IB_CALLS.load(Ordering::Relaxed), 1);
        assert_eq!(HOST_TEST_TOPO_CALLS.load(Ordering::Relaxed), 1);
        {
            let arc = mh_emu::track::get_cl_state(cl).expect("cl state");
            let s = arc.lock().unwrap();
            assert!(!s.compute_state_dirty);
            assert!(!s.graphics_state_dirty);
            assert!(!s.emu_active);
        }

        // Null bundle is dropped without restoring or forwarding.
        seed_host_state(cl, true);
        reset_host_test_counters();
        // SAFETY: Null bundle is handled fail-safe by the hook.
        unsafe { hk_cl_execute_bundle(cl_ptr, ptr::null_mut()) };
        assert_eq!(HOST_TEST_BUNDLE_CALLS.load(Ordering::Relaxed), 0);
        assert_zero_host_driver_calls();
        {
            let arc = mh_emu::track::get_cl_state(cl).expect("cl state");
            let s = arc.lock().unwrap();
            assert!(s.compute_state_dirty);
            assert!(s.graphics_state_dirty);
            assert!(s.emu_active);
        }
    }

    #[test]
    fn begin_render_pass_restores_graphics_before_forwarding() {
        let _serial = lock_tests();
        reset_all_hook_tables_for_tests();
        let (mut obj, _vt, _guard) = make_host_isolation_cl();
        let cl = &mut *obj as *mut FakeComObject as usize;
        seed_host_state(cl, true);
        reset_host_test_counters();

        // SAFETY: Fake hooked list4; zero render targets and null descriptors are valid args.
        unsafe {
            hk_cl_begin_render_pass(
                &mut *obj as *mut FakeComObject as *mut ID3D12GraphicsCommandList4,
                0,
                ptr::null(),
                ptr::null(),
                0,
            );
        }
        assert_eq!(HOST_TEST_BRP_CALLS.load(Ordering::Relaxed), 1);
        assert_eq!(HOST_TEST_BRP_PSO_CALLS_AT_CALL.load(Ordering::Relaxed), 1);
        assert_eq!(HOST_TEST_PSO_CALLS.load(Ordering::Relaxed), 1);
        assert_eq!(HOST_TEST_CMP_RS_CALLS.load(Ordering::Relaxed), 0);
        assert_eq!(HOST_TEST_GFX_RS_CALLS.load(Ordering::Relaxed), 1);
        assert_eq!(HOST_TEST_IB_CALLS.load(Ordering::Relaxed), 1);
        assert_eq!(HOST_TEST_TOPO_CALLS.load(Ordering::Relaxed), 1);
        {
            let arc = mh_emu::track::get_cl_state(cl).expect("cl state");
            let s = arc.lock().unwrap();
            assert!(!s.graphics_state_dirty);
            assert!(s.compute_state_dirty);
            assert!(s.emu_active);
        }
    }

    #[test]
    fn non_state_commands_preserve_deferred_emulation_state() {
        let _serial = lock_tests();
        reset_all_hook_tables_for_tests();
        let (mut obj, _vt, _guard) = make_host_isolation_cl();
        let cl = &mut *obj as *mut FakeComObject as usize;
        seed_host_state(cl, true);
        reset_host_test_counters();
        let cl_ptr = &mut *obj as *mut FakeComObject as *mut ID3D12GraphicsCommandList;

        let empty_rtv = D3D12CpuDescriptorHandle { ptr: 0 };
        // SAFETY: Fake hooked command list; explicit-handle commands do not
        // consume root/pipeline state and use valid zero/null arguments.
        unsafe {
            hk_cl_om_set_render_targets(cl_ptr, 0, ptr::null(), 0, ptr::null());
            hk_cl_clear_rtv(cl_ptr, empty_rtv, ptr::null(), 0, ptr::null());
            hk_cl_clear_dsv(cl_ptr, empty_rtv, 0, 0.0, 0, 0, ptr::null());
            hk_cl_rs_set_viewports(cl_ptr, 0, ptr::null());
        }
        assert_eq!(HOST_TEST_OM_RT_CALLS.load(Ordering::Relaxed), 1);
        assert_eq!(HOST_TEST_CLEAR_RTV_CALLS.load(Ordering::Relaxed), 1);
        assert_eq!(HOST_TEST_CLEAR_DSV_CALLS.load(Ordering::Relaxed), 1);
        assert_eq!(HOST_TEST_VIEWPORTS_CALLS.load(Ordering::Relaxed), 1);
        // No root/pipeline state was touched, so deferral state stays intact.
        assert_zero_host_driver_calls();
        {
            let arc = mh_emu::track::get_cl_state(cl).expect("cl state");
            let s = arc.lock().unwrap();
            assert!(s.compute_state_dirty);
            assert!(s.graphics_state_dirty);
            assert!(s.emu_active);
        }
    }

    #[test]
    fn execute_command_lists_trampoline_invokes_original_once() {
        let _serial = lock_tests();
        reset_all_hook_tables_for_tests();
        static QUEUE_EXEC_CALLS: AtomicUsize = AtomicUsize::new(0);
        unsafe extern "system" fn fake_orig_queue_exec(
            _q: *mut ID3D12CommandQueue,
            _num: u32,
            _lists: *const *mut ID3D12CommandList,
        ) {
            QUEUE_EXEC_CALLS.fetch_add(1, Ordering::Relaxed);
        }
        QUEUE_EXEC_CALLS.store(0, Ordering::Relaxed);
        let vt: &'static mut [*mut c_void; 32] =
            Box::leak(Box::new([fake_unused_slot as *const () as *mut c_void; 32]));
        vt[slots::QUEUE_EXECUTE_COMMAND_LISTS] =
            fake_orig_queue_exec as *const () as *mut c_void;
        let mut q = fake_cl(vt.as_ptr() as *const c_void, 0);
        // SAFETY: Fake queue with slot 10 populated; hooking reads/writes that slot.
        unsafe {
            T_Q_EXECUTE_COMMAND_LISTS.hook_slot(
                &mut q as *mut FakeComObject as *mut c_void,
                slots::QUEUE_EXECUTE_COMMAND_LISTS,
                hk_q_execute_command_lists as *const () as *mut c_void,
            );
        }
        // SAFETY: Empty submission (num=0) forwards once without touching lists.
        unsafe {
            hk_q_execute_command_lists(
                &mut q as *mut FakeComObject as *mut ID3D12CommandQueue,
                0,
                ptr::null(),
            );
        }
        assert_eq!(QUEUE_EXEC_CALLS.load(Ordering::Relaxed), 1);
    }

    #[test]
    fn d3d12_def_has_exact_70_exports() {
        let def = include_str!("../d3d12.def");
        let mut in_exports = false;
        let mut exports = Vec::new();
        for raw in def.lines() {
            let line = raw.trim();
            if line.is_empty() || line.starts_with(';') {
                continue;
            }
            if line.eq_ignore_ascii_case("EXPORTS") {
                in_exports = true;
                continue;
            }
            if in_exports {
                exports.push(line);
            }
        }
        assert_eq!(exports.len(), 70, "d3d12.def must keep exactly 70 exports");
        // Every export maps to an explicit ordinal `@N` and none are duplicated.
        let mut ordinals = std::collections::HashSet::new();
        for line in &exports {
            let at = line
                .rfind('@')
                .unwrap_or_else(|| panic!("export without ordinal: {line}"));
            let ordinal = line[at + 1..]
                .split_whitespace()
                .next()
                .and_then(|s| s.parse::<u32>().ok())
                .unwrap_or_else(|| panic!("bad ordinal in export: {line}"));
            assert!(ordinals.insert(ordinal), "duplicate ordinal @{ordinal}");
        }
        assert_eq!(ordinals.len(), 70);
    }
}
