//! Real-GPU Debug Layer regression test for hotfix v0.10.14 (Block 1):
//! jason-house scratch exhaustion pattern (`scratch_alloc_failed`).
//!
//! Reproduces the GTX 1060 capture pattern: many live concurrent command lists
//! (24 here) each recording repeated fusion batches with varied run lengths
//! (1..3 compact slots, bytes ~1.5..151 KB) across several mesh PSOs/geometries.
//! With the old exact-length slot-run reuse, each CL accumulated dozens of
//! duplicate slot runs and exhausted the 749-slot 96 MiB bitmap; the fixed
//! flexible reuse/growth keeps only a handful of runs per CL.
//!
//! Verifies direct `DispatchMesh` (including a 2-item fused batch) and
//! `ExecuteIndirect(DISPATCH_MESH)` are emulated (`reason == "none"`), zero
//! indirect skips, zero `scratch_clamped`, exact pixels and Debug Layer 0/0.

mod gpu_v01010_common;
mod gpu_v0108_common;

use core::ffi::c_void;
use core::ptr;
use std::sync::Mutex;

use mh_d3d12_raw::types::D3D12_ROOT_SIGNATURE_FLAG_ALLOW_INPUT_ASSEMBLER_INPUT_LAYOUT;
use mh_d3d12_raw::vtables::{
    ID3D12CommandAllocator, ID3D12CommandList, ID3D12GraphicsCommandList,
    ID3D12GraphicsCommandList6,
};
use mh_d3d12_raw::ComPtr;

use gpu_v01010_common as c;
use gpu_v0108_common as g;
use g::D3D12_RESOURCE_STATE_RENDER_TARGET;

static GPU_SERIAL: Mutex<()> = Mutex::new(());

const HOLDER_CLS: usize = 24;

/// Same 4-corner full-quad dynamic mesh output with declared output arrays
/// sized to produce different geometry footprints (`max_prims` = tris array).
fn ms_dyn_color_shader(max_verts: u32, max_tris: u32) -> String {
    format!(
        r#"
cbuffer Params : register(b0) {{ uint4 p0; }};
struct VSOut {{ float4 pos : SV_Position; float3 nrm : NORMAL; }};
[numthreads(128, 1, 1)]
[outputtopology("triangle")]
void main(uint gtid : SV_GroupThreadID, uint gid : SV_GroupID,
          out vertices VSOut verts[{max_verts}], out indices uint3 tris[{max_tris}])
{{
    uint prims = p0.x;
    uint verts_n = p0.y;
    SetMeshOutputCounts(verts_n, prims);
    if (gtid < {max_verts} && gtid < verts_n) {{
        uint k = gtid & 3u;
        float x = ((k & 1u) == 0u) ? -1.0 : 1.0;
        float y = ((k & 2u) == 0u) ?  1.0 : -1.0;
        VSOut v;
        v.pos = float4(x, y, 0.0, 1.0);
        v.nrm = float3((p0.z & 255u) / 255.0, (p0.w & 255u) / 255.0, 0.0);
        verts[gtid] = v;
    }}
    if (gtid < {max_tris} && gtid < prims) {{
        tris[gtid] = ((gtid & 1u) == 0u) ? uint3(0, 1, 2) : uint3(2, 1, 3);
    }}
}}
"#
    )
}

struct TestPso {
    pso: *mut c_void,
    /// Valid dispatch group counts (x, y=z=1) yielding run lengths 1/2/3 with
    /// index footprints in the jason-house byte range (~1.3..151 KB).
    xs_by_run: [Vec<u32>; 3],
}

fn align_up_256(v: u64) -> u64 {
    v.saturating_add(255) & !255
}

fn build_xs_by_run(max_prims: u32, index_size: u32) -> [Vec<u32>; 3] {
    let per_group = u64::from(max_prims)
        .saturating_mul(3)
        .saturating_mul(u64::from(index_size));
    let stride = mh_emu::logic::SCRATCH_FAST_SLOT_STRIDE;
    let mut out: [Vec<u32>; 3] = [Vec::new(), Vec::new(), Vec::new()];
    if per_group == 0 {
        return out;
    }
    for x in 1u32..=512 {
        let raw = u64::from(x).saturating_mul(per_group);
        let used = align_up_256(raw);
        if !(1280..=151_296).contains(&used) {
            continue;
        }
        let run = mh_emu::logic::scratch_slot_run_len(used);
        if !(1..=3).contains(&run) {
            continue;
        }
        let lower = if run == 1 {
            1280u64
        } else {
            u64::from(run - 1) * stride + 1
        };
        if used <= u64::from(run) * stride && used >= lower {
            out[(run - 1) as usize].push(x);
        }
    }
    for (idx, xs) in out.iter().enumerate() {
        assert!(
            !xs.is_empty(),
            "no dispatch x for run {} (max_prims={max_prims}, index_size={index_size})",
            idx + 1
        );
    }
    out
}

fn pick_x(pso: &TestPso, run: u32, seed: usize) -> u32 {
    let xs = &pso.xs_by_run[(run - 1) as usize];
    xs[seed % xs.len()]
}

/// The jason-house adversarial batch pattern (12 batches x 4 items) that used
/// to make the exact-length same-CL allocator accumulate ~49 slots/CL while
/// flexible best-fit reuse keeps the CL at ~12 slots (4 owned runs).
const RUN_BATCHES: [[u32; 4]; 12] = [
    [3, 3, 3, 3],
    [3, 3, 2, 2],
    [2, 3, 2, 2],
    [1, 3, 1, 3],
    [3, 1, 1, 1],
    [1, 1, 1, 3],
    [2, 1, 2, 3],
    [1, 2, 2, 2],
    [3, 1, 1, 3],
    [1, 1, 1, 1],
    [3, 3, 2, 1],
    [3, 2, 2, 2],
];

#[test]
fn gpu_v01014_scratch_jason_pattern_debug_layer() {
    let _serial = GPU_SERIAL.lock().unwrap_or_else(|p| p.into_inner());
    let Some(env) = g::setup_env("v01014_scratch_jason", "off", true) else {
        return;
    };
    mh_emu::set_scratch_pool_mb_override(Some(96));
    mh_emu::set_topo_cache_enabled_override(Some(false));
    mh_emu::set_barrier_fusion_override(Some(true));
    mh_emu::debug_reset_scratch_stats();
    let skip_before = mh_emu::debug_indirect_skip_count();

    let cops = g::cl_ops();
    let params = c::one_const_params();
    let blob = g::build_rs_blob(
        &env.d3d,
        &params,
        D3D12_ROOT_SIGNATURE_FLAG_ALLOW_INPUT_ASSEMBLER_INPUT_LAYOUT,
    );
    let host_rs = g::register_host_rs(&env.dev, &blob);
    let ps_dxil = env
        .dxc
        .compile_hlsl(c::PS_COLOR_FROM_NRM, "ps_6_5", "main")
        .expect("compile PS");

    // Multiple mesh PSOs with varied declared output geometry footprints.
    let mut psos: Vec<TestPso> = Vec::new();
    for max_tris in [64u32, 128, 256] {
        let hlsl = ms_dyn_color_shader(4, max_tris);
        let ms_dxil = env
            .dxc
            .compile_hlsl(&hlsl, "ms_6_5", "main")
            .expect("compile dynamic MS variant");
        let conv = mh_dxil::convert_ms::convert_ms_from_dxbc(
            &ms_dxil,
            Some(&ps_dxil),
            &mh_dxil::convert_ms::ConvertMsOptions::fast_r16_direct(true),
        )
        .expect("FAST conversion of dynamic MS variant");
        let max_prims = conv.meta.max_prims as u32;
        let index_size = conv.meta.index_size as u32;
        assert!(max_prims > 0 && matches!(index_size, 2 | 4));
        let pso = g::create_mesh_pso(&env.dev2, &host_rs, &ms_dxil, &ps_dxil);
        let xs_by_run = build_xs_by_run(max_prims, index_size);
        psos.push(TestPso { pso, xs_by_run });
    }

    let rt = g::create_texture2d_rt(&env.dev);
    let rb = g::create_buffer(
        &env.dev,
        3 * g::READBACK_BYTES,
        mh_d3d12_raw::types::D3D12_HEAP_TYPE_READBACK,
        mh_d3d12_raw::types::D3D12_RESOURCE_FLAG_NONE,
        mh_d3d12_raw::types::D3D12_RESOURCE_STATE_COPY_DEST,
    );
    let (rtv_heap, rtv) = g::create_rtv_heap(&env.dev);
    g::create_rtv(&env.dev, &rt, rtv);
    let _ = &rtv_heap;

    let dev_ptr = env.dev.as_ptr() as *mut c_void;

    // 24 live concurrent CLs reproducing the jason-house run-length pattern.
    // Their runs stay owned (closed, unsubmitted) for the whole test.
    let mut holders: Vec<(
        ComPtr<ID3D12CommandAllocator>,
        ComPtr<ID3D12GraphicsCommandList6>,
        usize,
    )> = Vec::new();
    for h in 0..HOLDER_CLS {
        let pso = &psos[h % psos.len()];
        let alloc = g::create_allocator(&env.dev);
        let cl = g::create_cl6(&env.dev, &alloc);
        let gcl = cl.as_ptr() as *mut ID3D12GraphicsCommandList;
        let addr = cl.as_ptr() as usize;
        mh_emu::track::on_cmd_reset(addr, 0);
        g::setup_graphics_rs_and_pso(gcl, addr, &host_rs, pso.pso);
        c::clear_rt_and_viewport(gcl, rtv);
        for (b, batch) in RUN_BATCHES.iter().enumerate() {
            for (i, &run) in batch.iter().enumerate() {
                let x = pick_x(pso, run, h * 13 + b * 5 + i);
                let r = ((h * 17 + b * 7 + i * 3) % 200 + 20) as u32;
                let gr = ((h * 11 + b * 13 + i * 5) % 200 + 20) as u32;
                // SAFETY: holder CL is live; root constants tracked for addr.
                unsafe { g::set_gfx_consts(gcl, addr, 0, &[2, 4, r, gr], 0) };
                // SAFETY: CL6 + cops wrappers live; pso geometry matches x.
                let (emulated, reason) = unsafe {
                    mh_emu::handle_dispatch_mesh_reason(cl.as_ptr(), x, 1, 1, &cops)
                };
                assert!(
                    emulated,
                    "holder {h} batch {b} item {i} run {run} x={x}: DispatchMesh must be emulated (reason={reason})"
                );
                assert_eq!(reason, "none", "holder {h} batch {b} item {i}");
            }
            // Flush the fusion batch between patterns so the CL reuses its
            // owned runs across batches (the path that used to leak runs).
            // SAFETY: CL live; device locks acquired inside helper.
            unsafe { mh_emu::flush_pending_dispatches(gcl, &cops) };
        }
        // SAFETY: CL live; flush + restore host state before Close.
        unsafe { mh_emu::flush_emu_state_if_active(gcl, &cops) };
        // Close without submitting so all owners remain active/unsubmitted.
        // SAFETY: CL live; all bound state is valid.
        let hr = unsafe { ((*(*gcl).vtbl).close)(gcl) };
        assert_eq!(hr, 0, "holder {h} Close hr=0x{:08x}", hr as u32);
        holders.push((alloc, cl, addr));
    }

    let fast_slots = mh_emu::debug_scratch_fast_slot_count(dev_ptr);
    assert_eq!(fast_slots, 749, "96 MiB pool must expose 749 compact slots");
    let ranges = mh_emu::debug_scratch_ranges(dev_ptr);
    let mut owner_ids: Vec<u64> = ranges.iter().map(|r| r.cl_id).collect();
    owner_ids.sort_unstable();
    owner_ids.dedup();
    assert_eq!(
        owner_ids.len(),
        HOLDER_CLS,
        "expected {HOLDER_CLS} distinct live scratch owners, got {owner_ids:?}"
    );
    assert_eq!(
        mh_emu::debug_scratch_clamped(),
        0,
        "no scratch_clamped expected while recording holders"
    );

    // Fresh CL: direct draw, fused direct batch, then ExecuteIndirect.
    let sig_ptr = c::create_command_signature_dispatch_mesh(&env.dev);
    let args = c::create_upload_u32s(&env.dev, &[2, 1, 1, 0]);
    let alloc = g::create_allocator(&env.dev);
    let cl = g::create_cl6(&env.dev, &alloc);
    let cl6 = cl.as_ptr();
    let gcl = cl6 as *mut ID3D12GraphicsCommandList;
    let addr = cl6 as usize;
    mh_emu::track::on_cmd_reset(addr, 0);
    let final_pso = &psos[0];
    g::setup_graphics_rs_and_pso(gcl, addr, &host_rs, final_pso.pso);
    c::clear_rt_and_viewport(gcl, rtv);

    // 1) Single direct DispatchMesh -> readback slot 0 (color 200,60).
    // SAFETY: CL live; root constants tracked.
    unsafe { g::set_gfx_consts(gcl, addr, 0, &[2, 4, 200, 60], 0) };
    // SAFETY: CL6 + cops wrappers live.
    let (direct_ok, direct_reason) =
        unsafe { mh_emu::handle_dispatch_mesh_reason(cl6, 1, 1, 1, &cops) };
    assert!(
        direct_ok,
        "direct DispatchMesh must be emulated (reason={direct_reason})"
    );
    assert_eq!(direct_reason, "none");
    // SAFETY: CL live; flush + copy RT to readback slot 0 + transition back.
    unsafe {
        mh_emu::flush_emu_state_if_active(gcl, &cops);
        g::record_rt_copy_to_readback_at(gcl, &rt, &rb, 0);
    }
    c::rt_transition(
        gcl,
        &rt,
        c::COPY_SOURCE_STATE,
        D3D12_RESOURCE_STATE_RENDER_TARGET,
    );

    // 2) Two direct DispatchMesh calls fused into one barrier batch (different
    // colors/geometries): last item wins -> readback slot 1 (color 120,30).
    // SAFETY: CL live; RT back in RENDER_TARGET.
    unsafe {
        g::cl_clear_rtv(gcl, rtv, [0.0, 0.0, 0.0, 0.0]);
        g::set_gfx_consts(gcl, addr, 0, &[2, 4, 40, 220], 0);
    }
    let fused_x_a = pick_x(final_pso, 2, 1);
    // SAFETY: CL6 + cops wrappers live.
    let (fused_a_ok, fused_a_reason) =
        unsafe { mh_emu::handle_dispatch_mesh_reason(cl6, fused_x_a, 1, 1, &cops) };
    assert!(
        fused_a_ok,
        "first fused direct DispatchMesh must be emulated (reason={fused_a_reason})"
    );
    assert_eq!(fused_a_reason, "none");
    // SAFETY: CL live; root constants tracked.
    unsafe { g::set_gfx_consts(gcl, addr, 0, &[2, 4, 120, 30], 0) };
    let fused_x_b = pick_x(final_pso, 3, 2);
    // SAFETY: CL6 + cops wrappers live.
    let (fused_b_ok, fused_b_reason) =
        unsafe { mh_emu::handle_dispatch_mesh_reason(cl6, fused_x_b, 1, 1, &cops) };
    assert!(
        fused_b_ok,
        "second fused direct DispatchMesh must be emulated (reason={fused_b_reason})"
    );
    assert_eq!(fused_b_reason, "none");
    // SAFETY: CL live; flush fused batch + copy RT to readback slot 1 + transition back.
    unsafe {
        mh_emu::flush_emu_state_if_active(gcl, &cops);
        g::record_rt_copy_to_readback_at(gcl, &rt, &rb, g::READBACK_BYTES);
    }
    c::rt_transition(
        gcl,
        &rt,
        c::COPY_SOURCE_STATE,
        D3D12_RESOURCE_STATE_RENDER_TARGET,
    );

    // 3) ExecuteIndirect(DISPATCH_MESH) -> readback slot 2 (color 90,210).
    // SAFETY: CL and RTV live; RT is in RENDER_TARGET state.
    unsafe {
        g::cl_clear_rtv(gcl, rtv, [0.0, 0.0, 0.0, 0.0]);
        g::set_gfx_consts(gcl, addr, 0, &[2, 4, 90, 210], 0);
    }
    // SAFETY: CL, signature, args buffer, and cops all live/valid.
    let (outcome, indirect_reason) = unsafe {
        mh_emu::try_handle_execute_indirect_mesh_reason(
            gcl,
            sig_ptr,
            1,
            args.as_ptr(),
            0,
            ptr::null_mut(),
            0,
            || cops,
        )
    };
    assert_eq!(
        outcome,
        mh_emu::ExecuteIndirectOutcome::Emulated,
        "ExecuteIndirect(DISPATCH_MESH) must be emulated (reason={indirect_reason})"
    );
    assert_eq!(indirect_reason, "none");
    assert_eq!(
        mh_emu::debug_indirect_skip_count(),
        skip_before,
        "indirect skip count delta must be 0"
    );
    assert_eq!(mh_emu::debug_scratch_clamped(), 0, "no scratch_clamped expected");
    // SAFETY: CL live; flush + copy indirect RT to readback slot 2.
    unsafe {
        mh_emu::flush_emu_state_if_active(gcl, &cops);
        g::record_rt_copy_to_readback_at(gcl, &rt, &rb, 2 * g::READBACK_BYTES);
    }
    c::rt_transition(
        gcl,
        &rt,
        c::COPY_SOURCE_STATE,
        D3D12_RESOURCE_STATE_RENDER_TARGET,
    );
    // SAFETY: CL live; close.
    let hr = unsafe { ((*(*gcl).vtbl).close)(gcl) };
    assert_eq!(hr, 0, "final CL Close hr=0x{:08x}", hr as u32);

    let lists = [cl6 as *mut ID3D12CommandList];
    g::submit_lists(&env.queue, &lists);
    let ext_fence = {
        let (_a, _c, f) = g::create_cmd_objects(&env.dev);
        f
    };
    g::signal_and_wait(&env.queue, &ext_fence, 1);
    assert_eq!(g::device_removed_reason(&env.dev), 0, "device removed");
    g::assert_debug_clean(&env.debug, "v01014_scratch_jason_pattern");

    // Slot 0 = direct [200,60,77]; slot 1 = fused last [120,30,77];
    // slot 2 = ExecuteIndirect [90,210,77].
    for y in 0..8u64 {
        for x in 0..8u64 {
            let off0 = y * u64::from(g::READBACK_ROW_PITCH) + x * 4;
            let px0 = g::readback_pixel_at(&rb, off0);
            c::assert_pixel_rgb(px0, [200, 60, 77], &format!("direct slot0 ({x},{y})"));
            let px1 = g::readback_pixel_at(&rb, g::READBACK_BYTES + off0);
            c::assert_pixel_rgb(px1, [120, 30, 77], &format!("fused slot1 ({x},{y})"));
            let px2 = g::readback_pixel_at(&rb, 2 * g::READBACK_BYTES + off0);
            c::assert_pixel_rgb(px2, [90, 210, 77], &format!("indirect slot2 ({x},{y})"));
        }
    }

    mh_emu::on_cl_reset(cl6 as *mut c_void);
    mh_emu::track::on_cmd_destroyed(addr);
    for (_, hcl, haddr) in &holders {
        mh_emu::on_cl_reset(hcl.as_ptr() as *mut c_void);
        mh_emu::track::on_cmd_destroyed(*haddr);
    }
    drop(alloc);
    drop(cl);
    drop(ext_fence);
    drop(args);
    drop(holders);
    drop(rb);
    drop(rt);
    mh_emu::set_barrier_fusion_override(None);
    mh_emu::set_topo_cache_enabled_override(None);
    mh_emu::set_scratch_pool_mb_override(None);
    mh_emu::debug_reset_scratch_stats();
    eprintln!(
        "gpu_v01014_scratch_jason_pattern ok holders={HOLDER_CLS} fast_slots={fast_slots} psos={} indirect_skip=0 clamped=0 infoqueue_errors=0 warnings=0",
        psos.len()
    );
    env.teardown();
}
