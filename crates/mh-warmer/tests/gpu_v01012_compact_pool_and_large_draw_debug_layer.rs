//! Real-GPU Debug Layer test for hotfix v0.10.12 (slot geometry updated
//! v0.10.13): compact scratch pool selection/metrics and a single DispatchMesh
//! item larger than 4 MiB routed to a multi-slot fallback run without
//! truncation.
//!
//! Verifies `debug_scratch_total_bytes <= 128 MiB`, `debug_scratch_fast_slot_count
//! <= 765` (749 at 96 MiB / 765 at >=128 MiB), `debug_scratch_clamped == 0`,
//! exact pixels and Debug Layer 0/0.

mod gpu_v01010_common;
mod gpu_v0108_common;

use core::ffi::c_void;
use std::sync::Mutex;

use mh_d3d12_raw::types::D3D12_ROOT_SIGNATURE_FLAG_ALLOW_INPUT_ASSEMBLER_INPUT_LAYOUT;
use mh_d3d12_raw::vtables::{ID3D12CommandList, ID3D12GraphicsCommandList};

use gpu_v01010_common as c;
use gpu_v0108_common as g;
use g::D3D12_RESOURCE_STATE_RENDER_TARGET;

static GPU_SERIAL: Mutex<()> = Mutex::new(());

/// Same 4-corner full-quad mesh output, but declared output arrays are
/// `verts[4]` / `tris[256]` so the FAST variant max_groups (~3264) with
/// `max_prims = 256` produces a per-item index footprint > 4 MiB at
/// `DispatchMesh(3264, 1, 1)` (forces the fallback/large-base path).
pub const MS_LARGE_ITEM: &str = r#"
cbuffer Params : register(b0) { uint4 p0; };
struct VSOut { float4 pos : SV_Position; float3 nrm : NORMAL; };
[numthreads(128, 1, 1)]
[outputtopology("triangle")]
void main(uint gtid : SV_GroupThreadID, uint gid : SV_GroupID,
          out vertices VSOut verts[4], out indices uint3 tris[256])
{
    SetMeshOutputCounts(4, 2);
    if (gtid < 4) {
        uint k = gtid & 3u;
        float x = ((k & 1u) == 0u) ? -1.0 : 1.0;
        float y = ((k & 2u) == 0u) ?  1.0 : -1.0;
        VSOut v;
        v.pos = float4(x, y, 0.0, 1.0);
        v.nrm = float3((p0.z & 255u) / 255.0, (p0.w & 255u) / 255.0, 77.0 / 255.0);
        verts[gtid] = v;
    }
    if (gtid < 2) {
        tris[gtid] = ((gtid & 1u) == 0u) ? uint3(0, 1, 2) : uint3(2, 1, 3);
    }
}
"#;

#[test]
fn gpu_v01012_compact_pool_and_large_draw_debug_layer() {
    let _serial = GPU_SERIAL.lock().unwrap_or_else(|p| p.into_inner());
    let Some(env) = g::setup_env("v01012_compact_pool", "off", false) else {
        return;
    };
    mh_emu::set_topo_cache_enabled_override(Some(false));
    mh_emu::set_barrier_fusion_override(Some(false));
    mh_emu::debug_reset_scratch_stats();

    let params = c::one_const_params();
    let blob = g::build_rs_blob(
        &env.d3d,
        &params,
        D3D12_ROOT_SIGNATURE_FLAG_ALLOW_INPUT_ASSEMBLER_INPUT_LAYOUT,
    );
    let host_rs = g::register_host_rs(&env.dev, &blob);
    let ms_dxil = env
        .dxc
        .compile_hlsl(MS_LARGE_ITEM, "ms_6_5", "main")
        .expect("compile large-item MS");
    let ps_dxil = env
        .dxc
        .compile_hlsl(c::PS_COLOR_FROM_NRM, "ps_6_5", "main")
        .expect("compile PS");
    let mesh_pso = g::create_mesh_pso(&env.dev2, &host_rs, &ms_dxil, &ps_dxil);

    let rt = g::create_texture2d_rt(&env.dev);
    let rb = g::create_buffer(
        &env.dev,
        g::READBACK_BYTES,
        mh_d3d12_raw::types::D3D12_HEAP_TYPE_READBACK,
        mh_d3d12_raw::types::D3D12_RESOURCE_FLAG_NONE,
        mh_d3d12_raw::types::D3D12_RESOURCE_STATE_COPY_DEST,
    );
    let (rtv_heap, rtv) = g::create_rtv_heap(&env.dev);
    g::create_rtv(&env.dev, &rt, rtv);
    let _ = &rtv_heap;

    let cops = g::cl_ops();
    let (alloc, cl, fence) = g::create_cmd_objects(&env.dev);
    let cl6 = cl.as_ptr();
    let gcl = cl6 as *mut ID3D12GraphicsCommandList;
    let addr = cl6 as usize;
    mh_emu::track::on_cmd_reset(addr, 0);
    g::setup_graphics_rs_and_pso(gcl, addr, &host_rs, mesh_pso);
    c::clear_rt_and_viewport(gcl, rtv);
    // p0 = [prims, verts, color_r, color_g] (color uses z/w = 200/60).
    // SAFETY: CL live; root constant bindings tracked with matching addr.
    unsafe { g::set_gfx_consts(gcl, addr, 0, &[2, 4, 200, 60], 0) };

    // 3264 groups is the FAST max_groups cap; with max_prims 256 the item
    // index footprint is 3264 * 256 * 3 * 2 = 5,013,504 B > 4 MiB.
    // SAFETY: CL6 + cops wrappers live and valid.
    let drawn = unsafe { mh_emu::handle_dispatch_mesh(cl6, 3264, 1, 1, &cops) };
    assert!(drawn, "large DispatchMesh must be emulated (never silently dropped)");

    let dev_ptr = env.dev.as_ptr() as *mut c_void;
    let total_bytes = mh_emu::debug_scratch_total_bytes(dev_ptr);
    let fast_slots = mh_emu::debug_scratch_fast_slot_count(dev_ptr);
    assert!(
        total_bytes <= 128 * 1024 * 1024,
        "scratch pool must stay <= 128 MiB, got {total_bytes}"
    );
    assert!(
        total_bytes >= u64::from(mh_dxil::meta::K_SCRATCH_TOTAL),
        "scratch pool must be >= K_SCRATCH_TOTAL, got {total_bytes}"
    );
    let expected_slots = mh_emu::logic::scratch_pool_fast_slot_count(total_bytes);
    assert_eq!(
        fast_slots, expected_slots,
        "FAST slot count must match compact stride formula for pool {total_bytes}"
    );
    assert!(
        (366..=765).contains(&fast_slots),
        "FAST slots must be in [366, 765] (749 at 96 MiB, 765 at >=128 MiB), got {fast_slots}"
    );
    let fusion_cap = mh_emu::debug_scratch_fusion_batch_cap(dev_ptr);
    assert_eq!(
        fusion_cap, 32,
        "fusion batch cap must stay 32 independent of compact slot count"
    );
    assert_eq!(mh_emu::debug_scratch_clamped(), 0, "no scratch_clamped expected");
    let ranges = mh_emu::debug_scratch_ranges(dev_ptr);
    assert!(
        ranges.iter().any(|r| r.kind == 1),
        "large >4 MiB item must use a fallback/large owner, got {ranges:#?}"
    );

    // SAFETY: CL live; flush + copy RT to readback.
    unsafe {
        mh_emu::flush_emu_state_if_active(gcl, &cops);
        g::record_rt_copy_to_readback(gcl, &rt, &rb);
    }
    c::rt_transition(
        gcl,
        &rt,
        c::COPY_SOURCE_STATE,
        D3D12_RESOURCE_STATE_RENDER_TARGET,
    );
    // SAFETY: CL live; close.
    let hr = unsafe { ((*(*gcl).vtbl).close)(gcl) };
    assert_eq!(hr, 0, "large Close hr=0x{:08x}", hr as u32);

    let lists = [cl6 as *mut ID3D12CommandList];
    g::submit_lists(&env.queue, &lists);
    g::signal_and_wait(&env.queue, &fence, 1);
    assert_eq!(g::device_removed_reason(&env.dev), 0, "device removed");

    for y in 0..8u64 {
        for x in 0..8u64 {
            let off = y * u64::from(g::READBACK_ROW_PITCH) + x * 4;
            let px = g::readback_pixel_at(&rb, off);
            c::assert_pixel_rgb(px, [200, 60, 77], &format!("large draw ({x},{y})"));
        }
    }
    g::assert_debug_clean(&env.debug, "v01012_compact_pool");

    mh_emu::on_cl_reset(cl6 as *mut c_void);
    mh_emu::track::on_cmd_destroyed(addr);
    drop(alloc);
    drop(cl);
    drop(fence);
    drop(rb);
    drop(rt);
    mh_emu::set_barrier_fusion_override(None);
    mh_emu::debug_reset_scratch_stats();
    eprintln!(
        "gpu_v01012_compact_pool ok total_bytes={} fast_slots={} fusion_cap={} clamped=0 infoqueue_errors=0 warnings=0",
        total_bytes, fast_slots, fusion_cap
    );
    env.teardown();
}
