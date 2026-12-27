//! Real-GPU Debug Layer regression test for hotfix v0.10.14 (Block 2):
//! `TOPO=auto` parity and fast paths on a jason-house-style load.
//!
//! Simulates the measured load shape: many PSOs sharing a few `ms_hash64`
//! values, indirect-dispatch majority (`ExecuteIndirect(DISPATCH_MESH)`),
//! enhanced-barrier CLs (fail-safe skip), and direct table/CBV-dependent
//! dispatches whose table handles / resource generations change every draw
//! (`hits == 0`, misses). Verifies:
//! - `auto` and `off` render identical pixels for every captured draw;
//! - `debug_topo_analysis_calls()` is bounded by unique shaders (not PSOs);
//! - table-only direct load causes zero invalidation queue pushes and leaves
//!   `ACTIVE_TOPO_DIRECT_ENTRIES == 0`;
//! - fast bypass counters (`debug_topo_dynamic_skips()` and
//!   `debug_topo_cl_bypass_skips()`) advance;
//! - `direct` repeated static mesh keeps Tier-0 Indexed hits, without COM
//!   fence queries once `pending_release` is empty;
//! - indirect skip count delta 0, `scratch_clamped == 0`, Debug Layer 0/0;
//! - CPU micro-benchmark of repeated static draws auto vs off stays in a
//!   generous anti-flaky margin (documented numbers printed).

mod gpu_v01010_common;
mod gpu_v0108_common;

use core::ffi::c_void;
use core::ptr;
use std::sync::Mutex;
use std::time::Instant;

use mh_d3d12_raw::guids::IID_ID3D12_DESCRIPTOR_HEAP;
use mh_d3d12_raw::types::{
    D3D12CpuDescriptorHandle, D3D12DescriptorHeapDesc, D3D12DescriptorRange1,
    D3D12GpuDescriptorHandle, D3D12RootDescriptorTable1, D3D12RootParameter1,
    D3D12RootParameter1Union, D3D12_DESCRIPTOR_HEAP_FLAG_SHADER_VISIBLE,
    D3D12_DESCRIPTOR_HEAP_TYPE_CBV_SRV_UAV, D3D12_HEAP_TYPE_UPLOAD, D3D12_RESOURCE_FLAG_NONE,
    D3D12_RESOURCE_STATE_GENERIC_READ, D3D12_ROOT_PARAMETER_TYPE_DESCRIPTOR_TABLE,
    D3D12_ROOT_SIGNATURE_FLAG_ALLOW_INPUT_ASSEMBLER_INPUT_LAYOUT, D3D12_SHADER_VISIBILITY_ALL,
};
use mh_d3d12_raw::vtables::{
    ID3D12CommandAllocator, ID3D12CommandList, ID3D12DescriptorHeap, ID3D12Device,
    ID3D12GraphicsCommandList, ID3D12GraphicsCommandList6, ID3D12Resource,
    ID3D12RootSignature, OpaqueSlot,
};
use mh_d3d12_raw::ComPtr;

use gpu_v01010_common as c;
use gpu_v0108_common as g;
use g::D3D12_RESOURCE_STATE_RENDER_TARGET;

static GPU_SERIAL: Mutex<()> = Mutex::new(());

/// Table/CBV-dependent MS variant A: static output bounds (4 verts / 2 prims)
/// with topology fed by cbuffer `p0.x` and color by `p0.z/p0.w`. Bound through
/// a descriptor table CBV so `resolve_topo_deps` sets `has_table_dep = true`.
const MS_TABLE_A: &str = r#"
cbuffer Params : register(b0) { uint4 p0; };
struct VSOut { float4 pos : SV_Position; float3 nrm : NORMAL; };
[numthreads(128, 1, 1)]
[outputtopology("triangle")]
void main(uint gtid : SV_GroupThreadID, uint gid : SV_GroupID,
          out vertices VSOut verts[4], out indices uint3 tris[2])
{
    SetMeshOutputCounts(4, 2);
    if (gtid < 4) {
        uint k = gtid & 3u;
        float x = ((k & 1u) == 0u) ? -1.0 : 1.0;
        float y = ((k & 2u) == 0u) ?  1.0 : -1.0;
        VSOut v;
        v.pos = float4(x, y, 0.0, 1.0);
        v.nrm = float3((p0.z & 255u) / 255.0, (p0.w & 255u) / 255.0, 0.0);
        verts[gtid] = v;
    }
    if (gtid < 2) {
        uint swap = p0.x & 1u;
        uint t = gtid ^ swap;
        tris[gtid] = ((t & 1u) == 0u) ? uint3(0, 1, 2) : uint3(2, 1, 3);
    }
}
"#;

/// Table/CBV-dependent MS variant B (distinct ms_hash from A): same geometry
/// and color contract, topology index depends on `p0.x ^ p0.y`.
const MS_TABLE_B: &str = r#"
cbuffer Params : register(b0) { uint4 p0; };
struct VSOut { float4 pos : SV_Position; float3 nrm : NORMAL; };
[numthreads(128, 1, 1)]
[outputtopology("triangle")]
void main(uint gtid : SV_GroupThreadID, uint gid : SV_GroupID,
          out vertices VSOut verts[4], out indices uint3 tris[2])
{
    SetMeshOutputCounts(4, 2);
    if (gtid < 4) {
        uint k = gtid & 3u;
        float x = ((k & 1u) == 0u) ? -1.0 : 1.0;
        float y = ((k & 2u) == 0u) ?  1.0 : -1.0;
        VSOut v;
        v.pos = float4(x, y, 0.0, 1.0);
        v.nrm = float3((p0.z & 255u) / 255.0, (p0.w & 255u) / 255.0, 0.0);
        verts[gtid] = v;
    }
    if (gtid < 2) {
        uint swap = (p0.x ^ p0.y) & 1u;
        uint t = gtid ^ swap;
        tris[gtid] = ((t & 1u) == 0u) ? uint3(0, 1, 2) : uint3(2, 1, 3);
    }
}
"#;

/// Table/CBV-dependent MS variant C: distinct ms_hash used to build a per-CL
/// miss streak across multiple PSO keys without tripping the per-PSO detector.
const MS_TABLE_C: &str = r#"
cbuffer Params : register(b0) { uint4 p0; };
struct VSOut { float4 pos : SV_Position; float3 nrm : NORMAL; };
[numthreads(128, 1, 1)]
[outputtopology("triangle")]
void main(uint gtid : SV_GroupThreadID, uint gid : SV_GroupID,
          out vertices VSOut verts[4], out indices uint3 tris[2])
{
    SetMeshOutputCounts(4, 2);
    if (gtid < 4) {
        uint k = gtid & 3u;
        float x = ((k & 1u) == 0u) ? -1.0 : 1.0;
        float y = ((k & 2u) == 0u) ?  1.0 : -1.0;
        VSOut v;
        v.pos = float4(x, y, 0.0, 1.0);
        v.nrm = float3((p0.z & 255u) / 255.0, (p0.w & 255u) / 255.0, 0.0);
        verts[gtid] = v;
    }
    if (gtid < 2) {
        uint swap = (p0.x + p0.y) & 1u;
        uint t = gtid ^ swap;
        tris[gtid] = ((t & 1u) == 0u) ? uint3(0, 1, 2) : uint3(2, 1, 3);
    }
}
"#;

/// Table/CBV-dependent MS variant D (distinct ms_hash from A/B/C).
const MS_TABLE_D: &str = r#"
cbuffer Params : register(b0) { uint4 p0; };
struct VSOut { float4 pos : SV_Position; float3 nrm : NORMAL; };
[numthreads(128, 1, 1)]
[outputtopology("triangle")]
void main(uint gtid : SV_GroupThreadID, uint gid : SV_GroupID,
          out vertices VSOut verts[4], out indices uint3 tris[2])
{
    SetMeshOutputCounts(4, 2);
    if (gtid < 4) {
        uint k = gtid & 3u;
        float x = ((k & 1u) == 0u) ? -1.0 : 1.0;
        float y = ((k & 2u) == 0u) ?  1.0 : -1.0;
        VSOut v;
        v.pos = float4(x, y, 0.0, 1.0);
        v.nrm = float3((p0.z & 255u) / 255.0, (p0.w & 255u) / 255.0, 0.0);
        verts[gtid] = v;
    }
    if (gtid < 2) {
        uint swap = (p0.x ^ (p0.y >> 1)) & 1u;
        uint t = gtid ^ swap;
        tris[gtid] = ((t & 1u) == 0u) ? uint3(0, 1, 2) : uint3(2, 1, 3);
    }
}
"#;

/// Indirect-command MS (same shape as the passing v0.10.11 indirect tests):
/// p0 = [prims, verts, r, g], compacted FAST variant. With p0=[2,4,150,60]
/// it paints the top-left 2x2 pixels with color RGB 150/60/77.
const MS_INDIRECT: &str = r#"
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

/// Static direct Tier-0 Indexed MS with exact output bounds (126 prims max =
/// constant prim count -> `no_degenerates`, no compactor needed).
const MS_STATIC_DIRECT: &str = r#"
struct VSOut { float4 pos : SV_Position; float3 nrm : NORMAL; };
[numthreads(128, 1, 1)]
[outputtopology("triangle")]
void main(uint gtid : SV_GroupThreadID, uint gid : SV_GroupID,
          out vertices VSOut verts[64], out indices uint3 tris[126])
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

#[repr(C)]
struct CbvDesc {
    buffer_location: u64,
    size_in_bytes: u32,
}

fn table_cbv_param() -> D3D12RootParameter1 {
    static DT_RANGE: D3D12DescriptorRange1 = D3D12DescriptorRange1 {
        range_type: mh_d3d12_raw::types::D3D12_DESCRIPTOR_RANGE_TYPE_CBV,
        num_descriptors: 1,
        base_shader_register: 0,
        register_space: 0,
        flags: 0,
        offset_in_descriptors_from_table_start: 0,
    };
    D3D12RootParameter1 {
        parameter_type: D3D12_ROOT_PARAMETER_TYPE_DESCRIPTOR_TABLE,
        data: D3D12RootParameter1Union {
            descriptor_table: D3D12RootDescriptorTable1 {
                num_descriptor_ranges: 1,
                p_descriptor_ranges: &DT_RANGE as *const D3D12DescriptorRange1 as *const c_void,
            },
        },
        shader_visibility: D3D12_SHADER_VISIBILITY_ALL,
    }
}

struct TableBinding {
    heap: ComPtr<ID3D12DescriptorHeap>,
    gpu_start: D3D12GpuDescriptorHandle,
    gpu_inc: u32,
    _upload: ComPtr<ID3D12Resource>,
}

fn create_cbv_heap(
    dev: &ComPtr<ID3D12Device>,
    count: u32,
) -> ComPtr<ID3D12DescriptorHeap> {
    let hd = D3D12DescriptorHeapDesc {
        typ: D3D12_DESCRIPTOR_HEAP_TYPE_CBV_SRV_UAV,
        num_descriptors: count,
        flags: D3D12_DESCRIPTOR_HEAP_FLAG_SHADER_VISIBLE,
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
    assert!(hr >= 0 && !raw.is_null(), "CreateDescriptorHeap(CBV) hr=0x{:08x}", hr as u32);
    // SAFETY: create succeeded.
    unsafe { ComPtr::from_raw(raw as *mut ID3D12DescriptorHeap) }.unwrap()
}

fn create_cbv(
    dev: &ComPtr<ID3D12Device>,
    upload: &ComPtr<ID3D12Resource>,
    cpu: D3D12CpuDescriptorHandle,
) {
    let desc = CbvDesc {
        buffer_location: g::get_va(upload),
        size_in_bytes: 256,
    };
    // SAFETY: `dev` is a live ID3D12Device with valid vtable.
    let slot: OpaqueSlot = unsafe { (*(*dev.as_ptr()).vtbl).create_constant_buffer_view };
    // SAFETY: slot 17 is CreateConstantBufferView(ID3D12Resource desc*, D3D12_CPU_DESCRIPTOR_HANDLE).
    let f: unsafe extern "system" fn(
        *mut ID3D12Device,
        *const CbvDesc,
        D3D12CpuDescriptorHandle,
    ) = unsafe { core::mem::transmute(slot) };
    // SAFETY: `dev`, `upload`, and `desc` are valid and live.
    unsafe { f(dev.as_ptr(), &desc, cpu) };
}

fn setup_table_binding(
    env: &g::GpuEnv,
    desc_count: u32,
) -> TableBinding {
    // Upload CBV payload: p0 = [1, 0, 100, 21] (swap=1, color RGB 100/21/...).
    let upload = g::create_buffer(
        &env.dev,
        256,
        D3D12_HEAP_TYPE_UPLOAD,
        D3D12_RESOURCE_FLAG_NONE,
        D3D12_RESOURCE_STATE_GENERIC_READ,
    );
    let p = g::map_upload(&upload) as *mut u32;
    // SAFETY: mapped upload buffer has 256 bytes.
    unsafe {
        for i in 0..64 {
            *p.add(i) = 0;
        }
        *p.add(0) = 1;
        *p.add(1) = 0;
        *p.add(2) = 100;
        *p.add(3) = 21;
    }

    let heap = create_cbv_heap(&env.dev, desc_count);
    let mut cpu_start = D3D12CpuDescriptorHandle::default();
    let mut gpu_start = D3D12GpuDescriptorHandle::default();
    // SAFETY: heap live; out structs writable.
    unsafe {
        ((*(*heap.as_ptr()).vtbl).get_cpu_descriptor_handle_for_heap_start)(
            heap.as_ptr(),
            &mut cpu_start,
        );
        ((*(*heap.as_ptr()).vtbl).get_gpu_descriptor_handle_for_heap_start)(
            heap.as_ptr(),
            &mut gpu_start,
        );
    }
    // SAFETY: dev live; heap type valid.
    let gpu_inc = unsafe {
        ((*(*env.dev.as_ptr()).vtbl).get_descriptor_handle_increment_size)(
            env.dev.as_ptr(),
            D3D12_DESCRIPTOR_HEAP_TYPE_CBV_SRV_UAV,
        )
    };
    for i in 0..desc_count {
        let cpu = D3D12CpuDescriptorHandle {
            ptr: cpu_start.ptr + (i * gpu_inc) as usize,
        };
        create_cbv(&env.dev, &upload, cpu);
    }
    TableBinding {
        heap,
        gpu_start,
        gpu_inc,
        _upload: upload,
    }
}

struct ClRec {
    alloc: ComPtr<ID3D12CommandAllocator>,
    cl: ComPtr<ID3D12GraphicsCommandList6>,
    addr: usize,
}

fn make_cl(
    env: &g::GpuEnv,
    host_rs: &ComPtr<ID3D12RootSignature>,
    pso: *mut c_void,
) -> ClRec {
    let (alloc, cl, _fence) = g::create_cmd_objects(&env.dev);
    let addr = cl.as_ptr() as usize;
    mh_emu::track::on_cmd_reset(addr, 0);
    let gcl = cl.as_ptr() as *mut ID3D12GraphicsCommandList;
    g::setup_graphics_rs_and_pso(gcl, addr, host_rs, pso);
    ClRec { alloc, cl, addr }
}

fn make_table_cl(
    env: &g::GpuEnv,
    host_rs: &ComPtr<ID3D12RootSignature>,
    pso: *mut c_void,
    heap: &ComPtr<ID3D12DescriptorHeap>,
) -> ClRec {
    let (alloc, cl, _fence) = g::create_cmd_objects(&env.dev);
    let addr = cl.as_ptr() as usize;
    mh_emu::track::on_cmd_reset(addr, 0);
    let gcl = cl.as_ptr() as *mut ID3D12GraphicsCommandList;
    // Descriptor heap must be bound before the root signature/root table.
    // SAFETY: `gcl` and `heap` are live.
    unsafe { g::cl_set_descriptor_heaps(gcl, heap) };
    g::setup_graphics_rs_and_pso(gcl, addr, host_rs, pso);
    ClRec { alloc, cl, addr }
}

fn set_table_handle(cl: &ClRec, handle: D3D12GpuDescriptorHandle) {
    let gcl = cl.cl.as_ptr() as *mut ID3D12GraphicsCommandList;
    // SAFETY: `cl` is live and the shader-visible heap is bound.
    unsafe {
        ((*(*gcl).vtbl).set_graphics_root_descriptor_table)(gcl, 0, handle);
    }
    mh_emu::track::on_cmd_root_table(cl.addr, true, 0, handle.ptr);
}

fn table_handle(tb: &TableBinding, idx: u32) -> D3D12GpuDescriptorHandle {
    D3D12GpuDescriptorHandle {
        ptr: tb.gpu_start.ptr + u64::from(tb.gpu_inc) * u64::from(idx),
    }
}

fn set_pso_and_track(cl: &ClRec, pso: *mut c_void) {
    let gcl = cl.cl.as_ptr() as *mut ID3D12GraphicsCommandList;
    // SAFETY: `cl` live; pso is a valid emulated handle.
    unsafe {
        ((*(*gcl).vtbl).set_pipeline_state)(gcl, pso);
    }
    mh_emu::track::on_cmd_set_pso(cl.addr, pso as usize);
}

fn capture_slot(
    gcl: *mut ID3D12GraphicsCommandList,
    rt: &ComPtr<ID3D12Resource>,
    rb: &ComPtr<ID3D12Resource>,
    slot: usize,
    cops: &mh_emu::EmuClOps,
) {
    // SAFETY: `gcl` live; flush pending + copy RT to this draw's readback slot.
    unsafe {
        mh_emu::flush_emu_state_if_active(gcl, cops);
        g::record_rt_copy_to_readback_at(gcl, rt, rb, (slot as u64) * g::READBACK_BYTES);
    }
    c::rt_transition(
        gcl,
        rt,
        c::COPY_SOURCE_STATE,
        D3D12_RESOURCE_STATE_RENDER_TARGET,
    );
}

fn check_slot_pixel_at(
    rb: &ComPtr<ID3D12Resource>,
    slot: usize,
    dx: u64,
    dy: u64,
    exp: [u32; 3],
    label: &str,
) {
    let off = (slot as u64) * g::READBACK_BYTES;
    let px = g::readback_pixel_at(
        rb,
        off + dy * u64::from(g::READBACK_ROW_PITCH) + dx * 4,
    );
    c::assert_pixel_rgb(px, exp, label);
}

fn check_slot_pixel(rb: &ComPtr<ID3D12Resource>, slot: usize, exp: [u32; 3], label: &str) {
    check_slot_pixel_at(rb, slot, 4, 4, exp, label);
}

fn submit_cls(env: &g::GpuEnv, cls: &mut Vec<ClRec>, fence_val: u64) {
    for rec in cls.iter() {
        let gcl = rec.cl.as_ptr() as *mut ID3D12GraphicsCommandList;
        // SAFETY: CL live; close before submit.
        let hr = unsafe { ((*(*gcl).vtbl).close)(gcl) };
        assert_eq!(hr, 0, "CL Close hr=0x{:08x}", hr as u32);
    }
    let lists: Vec<*mut ID3D12CommandList> = cls
        .iter()
        .map(|r| r.cl.as_ptr() as *mut ID3D12CommandList)
        .collect();
    g::submit_lists(&env.queue, &lists);
    let (_a, _c, fence) = g::create_cmd_objects(&env.dev);
    g::signal_and_wait(&env.queue, &fence, fence_val);
    assert_eq!(
        g::device_removed_reason(&env.dev),
        0,
        "device removed after submit"
    );
    for rec in cls.drain(..) {
        mh_emu::on_cl_reset(rec.cl.as_ptr() as *mut c_void);
        mh_emu::track::on_cmd_destroyed(rec.addr);
        drop(rec.alloc);
        drop(rec.cl);
    }
}

/// Mixed jason-like phase: 4 indirect CLs (3 commands each = 12 indirect
/// commands, the majority), 2 enhanced-barrier CLs, table-dependent msA
/// same-signature thrash (4 draws), msB varying table handles (5 draws) and
/// a per-CL bypass CL alternating distinct PSO keys C/D (5 draws).
/// Table-only direct load -> zero direct entries and zero queue pushes.
#[allow(clippy::too_many_arguments)]
fn run_mixed_phase(
    env: &g::GpuEnv,
    root_simple: &ComPtr<ID3D12RootSignature>,
    root_table: &ComPtr<ID3D12RootSignature>,
    tb: &TableBinding,
    sig: *mut c_void,
    pso_indirect: *mut c_void,
    pso_enh: *mut c_void,
    pso_table_a: *mut c_void,
    pso_table_b: *mut c_void,
    pso_table_c: *mut c_void,
    pso_table_d: *mut c_void,
    label: &str,
) -> Vec<u32> {
    let cops = g::cl_ops();
    let rt = g::create_texture2d_rt(&env.dev);
    let (rtv_heap, rtv) = g::create_rtv_heap(&env.dev);
    g::create_rtv(&env.dev, &rt, rtv);
    let _ = &rtv_heap;

    const SLOTS_MIXED: usize = 4 + 2 + 4 + 5 + 5;
    let rb = g::create_buffer(
        &env.dev,
        (SLOTS_MIXED as u64) * g::READBACK_BYTES,
        mh_d3d12_raw::types::D3D12_HEAP_TYPE_READBACK,
        D3D12_RESOURCE_FLAG_NONE,
        mh_d3d12_raw::types::D3D12_RESOURCE_STATE_COPY_DEST,
    );
    let mut cls: Vec<ClRec> = Vec::new();
    let mut slot = 0usize;

    // 1) Indirect majority: 4 CLs x 3 DISPATCH_MESH commands = 12 commands.
    let recs: [u32; 12] = [
        1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1,
    ];
    let args = c::create_upload_u32s(&env.dev, &recs);
    for cl_i in 0..4usize {
        let rec = make_cl(env, root_simple, pso_indirect);
        let gcl = rec.cl.as_ptr() as *mut ID3D12GraphicsCommandList;
        c::clear_rt_and_viewport(gcl, rtv);
        // SAFETY: CL + root constants layout valid.
        unsafe { g::set_gfx_consts(gcl, rec.addr, 0, &[2, 4, 150, 60], 0) };
        // SAFETY: CL/args/sig live; cops wrappers valid.
        let emulated = unsafe {
            mh_emu::handle_execute_indirect_mesh(
                gcl,
                sig,
                3,
                args.as_ptr(),
                0,
                ptr::null_mut(),
                0,
                &cops,
            )
        };
        assert!(emulated, "{label}: indirect CL {cl_i} must be emulated");
        capture_slot(gcl, &rt, &rb, slot, &cops);
        slot += 1;
        cls.push(rec);
    }

    // 2) Enhanced-barrier CLs: TopologyCache fail-safe skip -> dynamic FAST.
    for eb_i in 0..2usize {
        let rec = make_cl(env, root_simple, pso_enh);
        mh_emu::track::on_cl_enhanced_barrier(rec.addr);
        let gcl = rec.cl.as_ptr() as *mut ID3D12GraphicsCommandList;
        c::clear_rt_and_viewport(gcl, rtv);
        // SAFETY: CL + root constants layout valid.
        unsafe { g::set_gfx_consts(gcl, rec.addr, 0, &[64, 126, 100, 21], 0) };
        let cl6 = rec.cl.as_ptr();
        // SAFETY: CL6 + cops wrappers live.
        let (drawn, reason) = unsafe { mh_emu::handle_dispatch_mesh_reason(cl6, 1, 1, 1, &cops) };
        assert!(drawn && reason == "none", "{label}: enhanced draw {eb_i} reason={reason}");
        capture_slot(gcl, &rt, &rb, slot, &cops);
        slot += 1;
        cls.push(rec);
    }

    // 3) Table-dependent msA: same table handle + descriptor mutation each
    // draw -> 2 same-signature misses then PSO dynamic cooldown skips.
    {
        let rec = make_table_cl(env, root_table, pso_table_a, &tb.heap);
        let h = table_handle(tb, 0);
        let gcl = rec.cl.as_ptr() as *mut ID3D12GraphicsCommandList;
        let cl6 = rec.cl.as_ptr();
        for i in 0..4usize {
            mh_emu::notify_descriptor_mutated();
            c::clear_rt_and_viewport(gcl, rtv);
            // Re-bind same handle so tracked BindState stays current.
            set_table_handle(&rec, h);
            // SAFETY: CL6 live, table heap bound, CBV uploaded.
            let (drawn, reason) =
                unsafe { mh_emu::handle_dispatch_mesh_reason(cl6, 1, 1, 1, &cops) };
            assert!(
                drawn && reason == "none",
                "{label}: tableA draw {i} failed reason={reason}"
            );
            capture_slot(gcl, &rt, &rb, slot, &cops);
            slot += 1;
        }
        cls.push(rec);
    }

    // 4) Table-dependent msB: changing table handle + resource mutations ->
    // 4 varying misses, then per-CL miss bypass skips the 5th dispatch.
    {
        let rec = make_table_cl(env, root_table, pso_table_b, &tb.heap);
        let gcl = rec.cl.as_ptr() as *mut ID3D12GraphicsCommandList;
        let cl6 = rec.cl.as_ptr();
        for i in 0..5usize {
            if (i & 1) == 0 {
                mh_emu::notify_resource_mutated(0);
            } else {
                // Untracked non-zero resource pointer must also avoid the
                // invalidation queue when only table-dependent entries exist.
                mh_emu::notify_resource_mutated(0x1234_5678usize);
            }
            let h = table_handle(tb, (i as u32) % 8);
            set_table_handle(&rec, h);
            c::clear_rt_and_viewport(gcl, rtv);
            // SAFETY: CL6 live, table heap bound, CBV uploaded.
            let (drawn, reason) =
                unsafe { mh_emu::handle_dispatch_mesh_reason(cl6, 1, 1, 1, &cops) };
            assert!(
                drawn && reason == "none",
                "{label}: tableB draw {i} failed reason={reason}"
            );
            capture_slot(gcl, &rt, &rb, slot, &cops);
            slot += 1;
        }
        cls.push(rec);
    }

    // 5) Per-CL miss bypass without per-PSO cooldown: alternate two distinct
    // PSO keys (C/D) so each sees only 2 varying misses while the CL reaches
    // 4 consecutive misses; the 5th dispatch skips via the per-CL bypass.
    {
        let rec = make_table_cl(env, root_table, pso_table_c, &tb.heap);
        let gcl = rec.cl.as_ptr() as *mut ID3D12GraphicsCommandList;
        let cl6 = rec.cl.as_ptr();
        for i in 0..5usize {
            if (i & 1) == 0 {
                mh_emu::notify_descriptor_mutated();
            } else {
                mh_emu::notify_resource_mutated(0);
            }
            let (pso, h_idx) = if (i & 1) == 0 {
                (pso_table_c, i as u32)
            } else {
                (pso_table_d, (i + 1) as u32)
            };
            set_pso_and_track(&rec, pso);
            set_table_handle(&rec, table_handle(tb, h_idx % 8));
            c::clear_rt_and_viewport(gcl, rtv);
            // SAFETY: CL6 live, table heap bound, CBV uploaded.
            let (drawn, reason) =
                unsafe { mh_emu::handle_dispatch_mesh_reason(cl6, 1, 1, 1, &cops) };
            assert!(
                drawn && reason == "none",
                "{label}: table bypass draw {i} failed reason={reason}"
            );
            capture_slot(gcl, &rt, &rb, slot, &cops);
            slot += 1;
        }
        cls.push(rec);
    }

    assert_eq!(slot, SLOTS_MIXED);
    submit_cls(env, &mut cls, 1);
    drop(args);

    // Validate every captured draw after the GPU completed the submission.
    for s in 0..4 {
        check_slot_pixel_at(&rb, s, 0, 0, [150, 60, 77], &format!("{label}: indirect {s}"));
    }
    for s in 4..6 {
        check_slot_pixel(&rb, s, [0, 0, 77], &format!("{label}: enhanced {}", s - 4));
    }
    for s in 6..10 {
        check_slot_pixel(&rb, s, [100, 21, 77], &format!("{label}: tableA {}", s - 6));
    }
    for s in 10..15 {
        check_slot_pixel(&rb, s, [100, 21, 77], &format!("{label}: tableB {}", s - 10));
    }
    for s in 15..20 {
        check_slot_pixel(&rb, s, [100, 21, 77], &format!("{label}: table bypass {}", s - 15));
    }

    let mut pixels = Vec::with_capacity(SLOTS_MIXED);
    for s in 0..SLOTS_MIXED {
        pixels.push(g::readback_pixel_at(
            &rb,
            (s as u64) * g::READBACK_BYTES + 4 * u64::from(g::READBACK_ROW_PITCH) + 4 * 4,
        ));
    }
    pixels
}

/// Static direct Tier-0 Indexed draws: `pso_first` repeated 8 times + other
/// PSOs once each (sharing the same ms_hash) to verify analysis cache reuse.
fn run_static_hit_phase(
    env: &g::GpuEnv,
    root_simple: &ComPtr<ID3D12RootSignature>,
    pso_first: *mut c_void,
    other_psos: &[*mut c_void],
    label: &str,
) -> (Vec<u32>, u64, u64) {
    let cops = g::cl_ops();
    let rt = g::create_texture2d_rt(&env.dev);
    let (rtv_heap, rtv) = g::create_rtv_heap(&env.dev);
    g::create_rtv(&env.dev, &rt, rtv);
    let _ = &rtv_heap;
    const STATIC_HITS: usize = 8;
    let total_slots = STATIC_HITS + other_psos.len();
    let rb = g::create_buffer(
        &env.dev,
        (total_slots as u64) * g::READBACK_BYTES,
        mh_d3d12_raw::types::D3D12_HEAP_TYPE_READBACK,
        D3D12_RESOURCE_FLAG_NONE,
        mh_d3d12_raw::types::D3D12_RESOURCE_STATE_COPY_DEST,
    );
    let dev_ptr = env.dev.as_ptr() as *mut c_void;
    let hits_before = mh_emu::debug_topo_cache_stats(dev_ptr).0;
    let fence_before = mh_emu::debug_topo_fence_queries(dev_ptr);

    let rec = make_cl(env, root_simple, pso_first);
    let gcl = rec.cl.as_ptr() as *mut ID3D12GraphicsCommandList;
    let cl6 = rec.cl.as_ptr();
    let mut cls = vec![rec];
    let mut slot = 0usize;
    for i in 0..STATIC_HITS {
        c::clear_rt_and_viewport(gcl, rtv);
        // SAFETY: CL + constants valid.
        unsafe { g::set_gfx_consts(gcl, cls[0].addr, 0, &[64, 126, 100, 21], 0) };
        // SAFETY: CL6 live and the static PSO + root constants are bound.
        let (drawn, reason) = unsafe { mh_emu::handle_dispatch_mesh_reason(cl6, 1, 1, 1, &cops) };
        assert!(
            drawn && reason == "none",
            "{label}: static hit draw {i} failed reason={reason}"
        );
        capture_slot(gcl, &rt, &rb, slot, &cops);
        slot += 1;
    }
    let hits_after_first = mh_emu::debug_topo_cache_stats(dev_ptr).0;
    let fence_after_first = mh_emu::debug_topo_fence_queries(dev_ptr);

    // Dispatch the remaining PSOs sharing the same ms_hash: each EmuPso
    // resolves topo_deps from the global analysis cache (0 new analyses).
    for (k, &pso) in other_psos.iter().enumerate() {
        set_pso_and_track(&cls[0], pso);
        c::clear_rt_and_viewport(gcl, rtv);
        // SAFETY: CL6 live, shared-PSO switched via set_pso_and_track, consts bound.
        let (drawn, reason) = unsafe { mh_emu::handle_dispatch_mesh_reason(cl6, 1, 1, 1, &cops) };
        assert!(
            drawn && reason == "none",
            "{label}: static shared-PSO draw {k} failed reason={reason}"
        );
        capture_slot(gcl, &rt, &rb, slot, &cops);
        slot += 1;
    }
    assert_eq!(slot, total_slots);
    submit_cls(env, &mut cls, 1);
    for s in 0..total_slots {
        check_slot_pixel(&rb, s, [0, 0, 77], &format!("{label}: static {s}"));
    }

    let mut pixels = Vec::with_capacity(total_slots);
    for s in 0..total_slots {
        pixels.push(g::readback_pixel_at(
            &rb,
            (s as u64) * g::READBACK_BYTES + 4 * u64::from(g::READBACK_ROW_PITCH) + 4 * 4,
        ));
    }
    let hits_delta = hits_after_first.saturating_sub(hits_before);
    let fence_delta = fence_after_first.saturating_sub(fence_before);
    (pixels, hits_delta, fence_delta)
}

/// CPU recording micro-benchmark: `n` repeated direct static draws on a fresh
/// CL (PSO/RS/consts already bound once). `auto` hits TopologyCache; `off`
/// takes generic FAST. Returns elapsed microseconds for the `n` dispatches.
fn bench_dispatch_loop(
    env: &g::GpuEnv,
    root_simple: &ComPtr<ID3D12RootSignature>,
    pso: *mut c_void,
    n: usize,
    label: &str,
) -> f64 {
    let cops = g::cl_ops();
    let mut cls = vec![make_cl(env, root_simple, pso)];
    let rec = &cls[0];
    let gcl = rec.cl.as_ptr() as *mut ID3D12GraphicsCommandList;
    let cl6 = rec.cl.as_ptr();
    // SAFETY: CL + constants valid.
    unsafe { g::set_gfx_consts(gcl, rec.addr, 0, &[64, 126, 100, 21], 0) };
    // Untimed warmup dispatch (binds/delta state on the CL).
    // SAFETY: CL live, consts bound, `cops` wrappers live.
    let (drawn, reason) = unsafe { mh_emu::handle_dispatch_mesh_reason(cl6, 1, 1, 1, &cops) };
    assert!(drawn && reason == "none", "{label}: warmup failed reason={reason}");
    let t0 = Instant::now();
    for i in 0..n {
        // SAFETY: CL live, consts bound, `cops` wrappers live.
        let (drawn, reason) = unsafe { mh_emu::handle_dispatch_mesh_reason(cl6, 1, 1, 1, &cops) };
        assert!(drawn && reason == "none", "{label}: draw {i} failed reason={reason}");
    }
    let us = t0.elapsed().as_secs_f64() * 1e6;
    submit_cls(env, &mut cls, 1);
    us
}

#[test]
fn gpu_v01014_topo_auto_jason_parity_debug_layer() {
    let _serial = GPU_SERIAL.lock().unwrap_or_else(|p| p.into_inner());
    let Some(env) = g::setup_env("v01014_topo_jason", "auto", false) else {
        return;
    };
    mh_emu::set_barrier_fusion_override(Some(false));
    mh_emu::set_topo_cache_enabled_override(Some(true));
    mh_emu::debug_reset_topo_dynamic_stats();
    mh_emu::debug_reset_scratch_stats();
    mh_emu::debug_reset_topo_analysis_stats();
    let skip_before = mh_emu::debug_indirect_skip_count();

    let simple_params = c::one_const_params();
    let simple_blob = g::build_rs_blob(
        &env.d3d,
        &simple_params,
        D3D12_ROOT_SIGNATURE_FLAG_ALLOW_INPUT_ASSEMBLER_INPUT_LAYOUT,
    );
    let root_simple = g::register_host_rs(&env.dev, &simple_blob);

    let table_params = vec![table_cbv_param()];
    let table_blob = g::build_rs_blob(
        &env.d3d,
        &table_params,
        D3D12_ROOT_SIGNATURE_FLAG_ALLOW_INPUT_ASSEMBLER_INPUT_LAYOUT,
    );
    let root_table = g::register_host_rs(&env.dev, &table_blob);

    let ps_dxil = env
        .dxc
        .compile_hlsl(c::PS_COLOR_FROM_NRM, "ps_6_5", "main")
        .expect("compile PS");
    let ms_table_a = env
        .dxc
        .compile_hlsl(MS_TABLE_A, "ms_6_5", "main")
        .expect("compile MS_TABLE_A");
    let ms_table_b = env
        .dxc
        .compile_hlsl(MS_TABLE_B, "ms_6_5", "main")
        .expect("compile MS_TABLE_B");
    let ms_table_c = env
        .dxc
        .compile_hlsl(MS_TABLE_C, "ms_6_5", "main")
        .expect("compile MS_TABLE_C");
    let ms_table_d = env
        .dxc
        .compile_hlsl(MS_TABLE_D, "ms_6_5", "main")
        .expect("compile MS_TABLE_D");
    let ms_static = env
        .dxc
        .compile_hlsl(MS_STATIC_DIRECT, "ms_6_5", "main")
        .expect("compile MS_STATIC_DIRECT");
    let ms_indirect = env
        .dxc
        .compile_hlsl(MS_INDIRECT, "ms_6_5", "main")
        .expect("compile MS_INDIRECT");

    // Many PSOs sharing only 6 unique ms_hash values
    // (4+4+4+4 table + 8 static + 4 indirect = 28 PSOs).
    // Indirect ExecuteIndirect exercises the compacted FAST variant; direct
    // TopologyCache/Tier-0 routes require the R16 direct variant (`!compacted`).
    let mut table_a_psos: Vec<*mut c_void> = Vec::new();
    let mut table_b_psos: Vec<*mut c_void> = Vec::new();
    let mut table_c_psos: Vec<*mut c_void> = Vec::new();
    let mut table_d_psos: Vec<*mut c_void> = Vec::new();
    let mut static_psos: Vec<*mut c_void> = Vec::new();
    let mut indirect_psos: Vec<*mut c_void> = Vec::new();
    std::env::set_var("MESH_HYBRID_FAST_R16_MODE", "compacted");
    for _ in 0..4 {
        indirect_psos.push(g::create_mesh_pso(&env.dev2, &root_simple, &ms_indirect, &ps_dxil));
    }
    std::env::set_var("MESH_HYBRID_FAST_R16_MODE", "direct");
    for _ in 0..4 {
        table_a_psos.push(g::create_mesh_pso(&env.dev2, &root_table, &ms_table_a, &ps_dxil));
    }
    for _ in 0..4 {
        table_b_psos.push(g::create_mesh_pso(&env.dev2, &root_table, &ms_table_b, &ps_dxil));
    }
    for _ in 0..4 {
        table_c_psos.push(g::create_mesh_pso(&env.dev2, &root_table, &ms_table_c, &ps_dxil));
    }
    for _ in 0..4 {
        table_d_psos.push(g::create_mesh_pso(&env.dev2, &root_table, &ms_table_d, &ps_dxil));
    }
    for _ in 0..8 {
        static_psos.push(g::create_mesh_pso(&env.dev2, &root_simple, &ms_static, &ps_dxil));
    }
    let total_psos = table_a_psos.len()
        + table_b_psos.len()
        + table_c_psos.len()
        + table_d_psos.len()
        + static_psos.len()
        + indirect_psos.len();
    assert_eq!(total_psos, 28);

    let tb = setup_table_binding(&env, 8);
    let sig = c::create_command_signature_dispatch_mesh(&env.dev);
    let pso_indirect = indirect_psos[0];
    let pso_enh = static_psos[1];

    let dev_ptr = env.dev.as_ptr() as *mut c_void;
    let hits0 = mh_emu::debug_topo_cache_stats(dev_ptr).0;
    let misses0 = mh_emu::debug_topo_cache_stats(dev_ptr).1;
    let plans0 = mh_emu::debug_topo_plan_stats(dev_ptr).0;
    let analysis0 = mh_emu::debug_topo_analysis_calls();
    let queue0 = mh_emu::debug_topo_inv_queue_pushes();
    let dyn_skips0 = mh_emu::debug_topo_dynamic_skips();
    let cl_skips0 = mh_emu::debug_topo_cl_bypass_skips();

    // (A) auto mixed jason-like load (table-only direct entries).
    let auto_mixed = run_mixed_phase(
        &env,
        &root_simple,
        &root_table,
        &tb,
        sig,
        pso_indirect,
        pso_enh,
        table_a_psos[0],
        table_b_psos[0],
        table_c_psos[0],
        table_d_psos[0],
        "auto-mixed",
    );
    let hits1 = mh_emu::debug_topo_cache_stats(dev_ptr).0;
    let misses1 = mh_emu::debug_topo_cache_stats(dev_ptr).1;
    let plans1 = mh_emu::debug_topo_plan_stats(dev_ptr).0;
    let analysis1 = mh_emu::debug_topo_analysis_calls();
    let queue1 = mh_emu::debug_topo_inv_queue_pushes();
    let dyn_skips1 = mh_emu::debug_topo_dynamic_skips();
    let cl_skips1 = mh_emu::debug_topo_cl_bypass_skips();

    assert_eq!(
        hits1, hits0,
        "table-dependent mixed load must not hit TopologyCache"
    );
    assert_eq!(
        misses1 - misses0,
        10,
        "indirect/enhanced-barrier dispatches must not enter TopologyCache; \
         only the 10 table-dependent misses are expected"
    );
    assert_eq!(
        plans1 - plans0,
        10,
        "plan_topo_miss must run once per table-dependent miss (no indirect/enhanced work)"
    );
    let mixed_analysis = analysis1.saturating_sub(analysis0);
    assert!(
        mixed_analysis <= 4,
        "analysis calls must be cached by unique ms_hash, not per PSO (delta={mixed_analysis})"
    );
    assert!(
        mixed_analysis <= mh_emu::TOPO_LOW_HIT_ANALYSIS_BUDGET,
        "analysis calls must stay within the low-hit budget (delta={mixed_analysis})"
    );
    assert!(
        mixed_analysis < total_psos as u64,
        "analysis calls ({mixed_analysis}) must be far below PSO count ({total_psos})"
    );
    assert_eq!(
        queue1, queue0,
        "table-dependent load without direct entries must not push invalidation queue work"
    );
    assert_eq!(
        mh_emu::debug_topo_active_direct_entries(),
        0,
        "table-only entries must not increment ACTIVE_TOPO_DIRECT_ENTRIES"
    );
    assert!(
        dyn_skips1.saturating_sub(dyn_skips0) > 0,
        "same-signature table thrash must trigger dynamic detector skips"
    );
    assert!(
        cl_skips1.saturating_sub(cl_skips0) > 0,
        "varying table load must trigger per-CL miss bypass"
    );
    assert_eq!(
        mh_emu::debug_indirect_skip_count(),
        skip_before,
        "indirect ExecuteIndirect commands must never skip"
    );
    assert_eq!(mh_emu::debug_scratch_clamped(), 0, "no scratch_clamped expected");

    // (B) off phase: identical pixels and zero TopologyCache activity.
    mh_emu::set_topo_cache_enabled_override(Some(false));
    let hits2 = mh_emu::debug_topo_cache_stats(dev_ptr).0;
    let misses2 = mh_emu::debug_topo_cache_stats(dev_ptr).1;
    let plans2 = mh_emu::debug_topo_plan_stats(dev_ptr).0;
    let analysis2 = mh_emu::debug_topo_analysis_calls();
    let queue2 = mh_emu::debug_topo_inv_queue_pushes();
    let dyn_skips2 = mh_emu::debug_topo_dynamic_skips();
    let cl_skips2 = mh_emu::debug_topo_cl_bypass_skips();
    let off_mixed = run_mixed_phase(
        &env,
        &root_simple,
        &root_table,
        &tb,
        sig,
        pso_indirect,
        pso_enh,
        table_a_psos[0],
        table_b_psos[0],
        table_c_psos[0],
        table_d_psos[0],
        "off-mixed",
    );
    let hits3 = mh_emu::debug_topo_cache_stats(dev_ptr).0;
    let misses3 = mh_emu::debug_topo_cache_stats(dev_ptr).1;
    let plans3 = mh_emu::debug_topo_plan_stats(dev_ptr).0;
    assert_eq!(
        auto_mixed, off_mixed,
        "TOPO=auto and TOPO=off pixels must match on the mixed jason-like load"
    );
    assert_eq!(
        (
            hits3,
            misses3,
            plans3,
            mh_emu::debug_topo_analysis_calls(),
            mh_emu::debug_topo_inv_queue_pushes(),
            mh_emu::debug_topo_dynamic_skips(),
            mh_emu::debug_topo_cl_bypass_skips(),
        ),
        (hits2, misses2, plans2, analysis2, queue2, dyn_skips2, cl_skips2),
        "TOPO=off must not touch TopologyCache/analysis/detector counters"
    );
    assert_eq!(mh_emu::debug_indirect_skip_count(), skip_before);
    assert_eq!(mh_emu::debug_scratch_clamped(), 0);

    // (C) auto static direct Tier-0 Indexed hits + analysis cache reuse.
    mh_emu::set_topo_cache_enabled_override(Some(true));
    let hits4 = mh_emu::debug_topo_cache_stats(dev_ptr).0;
    let analysis3 = mh_emu::debug_topo_analysis_calls();
    // Warmup: first static dispatch misses (and drains pending table retires).
    let warmup_rec = make_cl(&env, &root_simple, static_psos[0]);
    let warmup_gcl = warmup_rec.cl.as_ptr() as *mut ID3D12GraphicsCommandList;
    let cops = g::cl_ops();
    let rt_warm = g::create_texture2d_rt(&env.dev);
    let (rtv_heap_w, rtv_w) = g::create_rtv_heap(&env.dev);
    g::create_rtv(&env.dev, &rt_warm, rtv_w);
    let _ = &rtv_heap_w;
    c::clear_rt_and_viewport(warmup_gcl, rtv_w);
    // SAFETY: CL + constants valid.
    unsafe { g::set_gfx_consts(warmup_gcl, warmup_rec.addr, 0, &[64, 126, 100, 21], 0) };
    {
        let cl6 = warmup_rec.cl.as_ptr();
        // SAFETY: CL6 live, consts bound, `cops` wrappers live.
        let (drawn, reason) =
            unsafe { mh_emu::handle_dispatch_mesh_reason(cl6, 1, 1, 1, &cops) };
        assert!(drawn && reason == "none", "auto static warmup failed reason={reason}");
    }
    let mut warm_list = vec![warmup_rec];
    submit_cls(&env, &mut warm_list, 1);
    assert!(
        mh_emu::debug_topo_cache_stats(dev_ptr).1 > misses3,
        "warmup static dispatch must miss once"
    );
    // Ensure pending table retires were drained during warmup so the pure hit
    // phase has pending_release_len == 0 (no COM fence query expected).
    let analysis_warm = mh_emu::debug_topo_analysis_calls();
    assert_eq!(
        analysis_warm,
        analysis3 + 1,
        "only the unique static ms_hash analysis may run (analysis_delta={})",
        analysis_warm - analysis3
    );

    let hits5 = mh_emu::debug_topo_cache_stats(dev_ptr).0;
    let (_auto_static, hits_hit_phase, fence_delta) = run_static_hit_phase(
        &env,
        &root_simple,
        static_psos[0],
        &static_psos[1..],
        "auto-static",
    );
    let hits6 = mh_emu::debug_topo_cache_stats(dev_ptr).0;
    assert!(
        hits6 > hits5,
        "static direct repeated draws must hit Tier-0 Indexed (delta={})",
        hits6 - hits5
    );
    assert!(
        hits_hit_phase > 0,
        "repeated static PSO dispatches must hit TopologyCache"
    );
    assert_eq!(
        fence_delta, 0,
        "pure hit phase with empty pending_release must not query the topo fence COM"
    );
    let analysis_static = mh_emu::debug_topo_analysis_calls();
    assert_eq!(
        analysis_static,
        analysis_warm,
        "shared ms_hash PSOs must reuse cached analysis (no new DXIL parse)"
    );
    assert!(hits4 <= hits5);

    // (D) off static pixels parity.
    mh_emu::set_topo_cache_enabled_override(Some(false));
    let (off_static, _h, _f) = run_static_hit_phase(
        &env,
        &root_simple,
        static_psos[0],
        &static_psos[1..],
        "off-static",
    );
    assert_eq!(
        _auto_static, off_static,
        "auto/off static direct pixels must match"
    );

    // (E) CPU micro-benchmark auto vs off (repeated static direct draws).
    mh_emu::set_topo_cache_enabled_override(Some(true));
    const BENCH_N: usize = 128;
    // Re-warm one entry after off phase used its own CLs.
    let mut warm2 = vec![make_cl(&env, &root_simple, static_psos[0])];
    {
        let gcl = warm2[0].cl.as_ptr() as *mut ID3D12GraphicsCommandList;
        let rec_addr = warm2[0].addr;
        // SAFETY: CL + constants valid.
        unsafe { g::set_gfx_consts(gcl, rec_addr, 0, &[64, 126, 100, 21], 0) };
        let cl6 = warm2[0].cl.as_ptr();
        // SAFETY: CL6 live, consts bound, `cops` wrappers live.
        let (drawn, reason) =
            unsafe { mh_emu::handle_dispatch_mesh_reason(cl6, 1, 1, 1, &cops) };
        assert!(drawn && reason == "none", "bench warmup failed reason={reason}");
    }
    submit_cls(&env, &mut warm2, 1);
    let auto_us = bench_dispatch_loop(&env, &root_simple, static_psos[0], BENCH_N, "bench-auto");
    mh_emu::set_topo_cache_enabled_override(Some(false));
    let off_us = bench_dispatch_loop(&env, &root_simple, static_psos[0], BENCH_N, "bench-off");
    mh_emu::set_topo_cache_enabled_override(Some(true));
    let auto_per = auto_us / BENCH_N as f64;
    let off_per = off_us / BENCH_N as f64;
    // Generous anti-flaky margin: auto hits must not cost more than 2.5x off
    // + 2 ms total for the whole loop.
    assert!(
        auto_us <= off_us * 2.5 + 2_000.0,
        "auto repeated draws slowed vs off: auto={auto_us:.1}us off={off_us:.1}us"
    );

    assert_eq!(mh_emu::debug_indirect_skip_count(), skip_before);
    assert_eq!(mh_emu::debug_scratch_clamped(), 0);
    assert_eq!(g::device_removed_reason(&env.dev), 0);
    g::assert_debug_clean(&env.debug, "v01014_topo_auto_jason_parity");

    eprintln!(
        "gpu_v01014_topo_auto_jason_parity ok pso_count={total_psos} mixed_misses={} analysis_total={} dyn_skips={} cl_skips={} queue_pushes=0 static_hits={} bench_auto={auto_per:.3}us/draw bench_off={off_per:.3}us/draw infoqueue_errors=0 warnings=0",
        misses3.saturating_sub(misses0),
        analysis_static,
        dyn_skips1.saturating_sub(dyn_skips0),
        cl_skips1.saturating_sub(cl_skips0),
        hits6.saturating_sub(hits5),
    );

    std::env::remove_var("MESH_HYBRID_FAST_R16_MODE");
    mh_emu::set_topo_cache_enabled_override(None);
    mh_emu::set_barrier_fusion_override(None);
    mh_emu::debug_reset_topo_dynamic_stats();
    mh_emu::debug_reset_scratch_stats();
    mh_emu::debug_reset_topo_analysis_stats();
    env.teardown();
}
