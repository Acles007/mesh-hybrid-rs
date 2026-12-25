//! Real-GPU Debug Layer test for hotfix v0.10.12: real MS whose
//! `storeVertexOutput` lives inside a multi-iteration loop with
//! `vi = tid + k * 32` (`vi != tid`): 32 threads x 2 iterations = 64 vertices.
//! Verifies exact rendered pixels and Debug Layer 0/0.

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

/// Multi-iteration store loop: 32 threads write two vertices each at
/// `vi = gtid + k*32`. Only vertices 0..3 form the full-screen quad; k=1 stores
/// vertices 32..63 off-screen with a red poison color so a bug that wrote
/// `verts[tid]` instead of `verts[vi]` would overwrite corners 0..3.
pub const MS_STORE_LOOP: &str = r#"
cbuffer Params : register(b0) { uint4 p0; };
struct VSOut { float4 pos : SV_Position; float3 nrm : NORMAL; };
[numthreads(32, 1, 1)]
[outputtopology("triangle")]
void main(uint gtid : SV_GroupThreadID, uint gid : SV_GroupID,
          out vertices VSOut verts[64], out indices uint3 tris[2])
{
    SetMeshOutputCounts(64, 2);
    uint iters = p0.x;
    for (uint k = 0u; k < iters; ++k) {
        uint vi = gtid + k * 32u;
        VSOut v;
        if (vi < 4u) {
            float x = ((vi & 1u) == 0u) ? -1.0 : 1.0;
            float y = ((vi & 2u) == 0u) ?  1.0 : -1.0;
            v.pos = float4(x, y, 0.0, 1.0);
            v.nrm = float3((p0.z & 255u) / 255.0, (p0.w & 255u) / 255.0, 77.0 / 255.0);
        } else {
            v.pos = float4(2.0, 2.0, 0.0, 1.0);
            v.nrm = float3(1.0, 0.0, 0.0);
        }
        verts[vi] = v;
    }
    if (gtid < 2u) {
        tris[gtid] = (gtid == 0u) ? uint3(0, 1, 2) : uint3(2, 1, 3);
    }
}
"#;

#[test]
fn gpu_v01012_store_loop_debug_layer() {
    let _serial = GPU_SERIAL.lock().unwrap_or_else(|p| p.into_inner());
    std::env::set_var("MESH_HYBRID_PACKED_ATTR", "off");
    let Some(env) = g::setup_env("v01012_store_loop", "off", false) else {
        return;
    };
    std::env::set_var("MESH_HYBRID_PACKED_ATTR", "off");
    std::env::set_var("MESH_HYBRID_AUTO_FAST", "0");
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
        .compile_hlsl(MS_STORE_LOOP, "ms_6_5", "main")
        .expect("compile store-loop MS");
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
    // p0.x = loop iterations (2), p0.z/w = color (210, 90).
    // SAFETY: CL live; root constant layout matches the PSO.
    unsafe { g::set_gfx_consts(gcl, addr, 0, &[2, 0, 210, 90], 0) };

    // SAFETY: CL6 + cops wrappers live and valid.
    let drawn = unsafe { mh_emu::handle_dispatch_mesh(cl6, 1, 1, 1, &cops) };
    assert!(drawn, "store-loop DispatchMesh must be emulated");
    assert_eq!(mh_emu::debug_scratch_clamped(), 0);

    // SAFETY: CL live; flush pending and copy RT to readback.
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
    assert_eq!(hr, 0, "store-loop Close hr=0x{:08x}", hr as u32);

    let lists = [cl6 as *mut ID3D12CommandList];
    g::submit_lists(&env.queue, &lists);
    g::signal_and_wait(&env.queue, &fence, 1);
    assert_eq!(g::device_removed_reason(&env.dev), 0, "device removed");

    for y in 0..8u64 {
        for x in 0..8u64 {
            let off = y * u64::from(g::READBACK_ROW_PITCH) + x * 4;
            let px = g::readback_pixel_at(&rb, off);
            c::assert_pixel_rgb(px, [210, 90, 77], &format!("store-loop pixel ({x},{y})"));
        }
    }
    g::assert_debug_clean(&env.debug, "v01012_store_loop");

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
        "gpu_v01012_store_loop ok pixels=exact clamped=0 infoqueue_errors=0 warnings=0"
    );
    env.teardown();
}
