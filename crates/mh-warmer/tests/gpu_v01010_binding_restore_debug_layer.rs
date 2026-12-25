//! Real-GPU Debug Layer regression test for hotfix v0.10.10 (1):
//! partial `restore_host_graphics_state_if_dirty` /
//! `prepare_new_graphics_root_signature` transitions while `emu_active` stays
//! true (compute still dirty) must invalidate every graphics binding cache
//! (PSO/RS/IB/topology/scratch/args). Interleaves host `IASetIndexBuffer` +
//! point topology + `SetGraphicsRootSignature` between emulated `DispatchMesh`
//! draws and verifies exact pixels with Debug Layer 0 errors / 0 warnings.

mod gpu_v0108_common;
mod gpu_v01010_common;

use core::ffi::c_void;
use std::sync::Mutex;

use mh_d3d12_raw::types::{
    D3D12IndexBufferView, D3D12_ROOT_SIGNATURE_FLAG_ALLOW_INPUT_ASSEMBLER_INPUT_LAYOUT,
};
use mh_d3d12_raw::vtables::{ID3D12CommandList, ID3D12GraphicsCommandList};

use gpu_v01010_common as c;
use gpu_v0108_common as g;
use g::D3D12_RESOURCE_STATE_RENDER_TARGET;

static GPU_SERIAL: Mutex<()> = Mutex::new(());

#[test]
fn gpu_v01010_partial_restore_invalidates_binding_caches_debug_layer() {
    let _serial = GPU_SERIAL.lock().unwrap_or_else(|p| p.into_inner());
    let Some(env) = g::setup_env("v01010_restore_bind", "off", false) else {
        return;
    };
    mh_emu::set_topo_cache_enabled_override(Some(false));
    mh_emu::set_barrier_fusion_override(Some(false));
    let cops = g::cl_ops();

    let params = c::one_const_params();
    let blob = g::build_rs_blob(
        &env.d3d,
        &params,
        D3D12_ROOT_SIGNATURE_FLAG_ALLOW_INPUT_ASSEMBLER_INPUT_LAYOUT,
    );
    let host_rs = g::register_host_rs(&env.dev, &blob);
    let ms_dxil = env
        .dxc
        .compile_hlsl(c::MS_DYN_COLOR, "ms_6_5", "main")
        .expect("compile dynamic MS");
    let ps_dxil = env
        .dxc
        .compile_hlsl(c::PS_COLOR_FROM_NRM, "ps_6_5", "main")
        .expect("compile PS");
    let mesh_pso = g::create_mesh_pso(&env.dev2, &host_rs, &ms_dxil, &ps_dxil);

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
    let dummy_ib = c::create_upload_u32s(&env.dev, &[0, 1, 2, 3]);

    let (alloc, cl0, fence) = g::create_cmd_objects(&env.dev);
    let cl6 = cl0.as_ptr();
    let gcl = cl6 as *mut ID3D12GraphicsCommandList;
    let cl_addr = cl6 as usize;
    mh_emu::track::on_cmd_reset(cl_addr, 0);
    g::setup_graphics_rs_and_pso(gcl, cl_addr, &host_rs, mesh_pso);
    mh_emu::track::on_cmd_topology(cl_addr, 4);
    mh_emu::track::on_cmd_index_buffer(cl_addr, None);
    c::clear_rt_and_viewport(gcl, rtv);

    let colors: [[u32; 2]; 3] = [[40, 120], [200, 60], [90, 220]];
    // Draw 1: dynamic DispatchMesh with color1 (p0 = [126,64,r,g]).
    mh_emu::track::on_cmd_root_const_n(
        cl_addr,
        true,
        0,
        &[126, 64, colors[0][0], colors[0][1]],
        0,
    );
    // SAFETY: CL6 + cops wrappers live.
    assert!(unsafe { mh_emu::handle_dispatch_mesh(cl6, 1, 1, 1, &cops) });
    // SAFETY: CL live, RT RENDER_TARGET -> COPY_SOURCE -> readback.
    unsafe {
        g::record_rt_copy_to_readback_at(gcl, &rt, &rb, 0);
    }
    c::rt_transition(
        gcl,
        &rt,
        c::COPY_SOURCE_STATE,
        D3D12_RESOURCE_STATE_RENDER_TARGET,
    );

    // Host operation A triggers partial `restore_host_graphics_state_if_dirty`:
    // compute stays dirty so `emu_active` must remain true, yet every graphics
    // cache must be invalidated.
    // SAFETY: CL live, cops wrappers live.
    unsafe { mh_emu::restore_host_graphics_state_if_dirty(gcl, &cops) };
    let ib_view = D3D12IndexBufferView {
        buffer_location: g::get_va(&dummy_ib),
        size_in_bytes: 12,
        format: mh_d3d12_raw::types::DXGI_FORMAT_R16_UINT,
    };
    // SAFETY: CL live; host state forwarded + tracked like proxy hook.
    unsafe {
        ((*(*gcl).vtbl).ia_set_index_buffer)(gcl, &ib_view);
        mh_emu::track::on_cmd_index_buffer(cl_addr, Some(ib_view));
        ((*(*gcl).vtbl).ia_set_primitive_topology)(gcl, c::POINTLIST);
        mh_emu::track::on_cmd_topology(cl_addr, c::POINTLIST);
    }
    // Draw 2: same PSO, new color2; must overwrite host IB/topology/PSO state.
    mh_emu::track::on_cmd_root_const_n(
        cl_addr,
        true,
        0,
        &[126, 64, colors[1][0], colors[1][1]],
        0,
    );
    // SAFETY: CL6 + cops wrappers live.
    assert!(unsafe { mh_emu::handle_dispatch_mesh(cl6, 1, 1, 1, &cops) });
    // SAFETY: CL live; copy draw 2.
    unsafe {
        g::record_rt_copy_to_readback_at(gcl, &rt, &rb, g::READBACK_BYTES);
    }
    c::rt_transition(
        gcl,
        &rt,
        c::COPY_SOURCE_STATE,
        D3D12_RESOURCE_STATE_RENDER_TARGET,
    );

    // Host operation B triggers `prepare_new_graphics_root_signature` then
    // forwards a new host SetGraphicsRootSignature + root constants color3.
    // SAFETY: CL live, cops wrappers live.
    unsafe { mh_emu::prepare_new_graphics_root_signature(gcl, &cops) };
    let host_rs_ptr = host_rs.as_ptr() as usize;
    mh_emu::track::on_cmd_set_root_signature(cl_addr, true, host_rs_ptr);
    // SAFETY: CL live; forward host SetGraphicsRootSignature.
    unsafe { ((*(*gcl).vtbl).set_graphics_root_signature)(gcl, host_rs_ptr as *mut c_void) };
    mh_emu::track::on_cmd_root_const_n(
        cl_addr,
        true,
        0,
        &[126, 64, colors[2][0], colors[2][1]],
        0,
    );
    // SAFETY: CL6 + cops wrappers live.
    assert!(unsafe { mh_emu::handle_dispatch_mesh(cl6, 1, 1, 1, &cops) });
    // SAFETY: CL live; copy draw 3.
    unsafe {
        g::record_rt_copy_to_readback_at(gcl, &rt, &rb, 2 * g::READBACK_BYTES);
    }
    c::rt_transition(
        gcl,
        &rt,
        c::COPY_SOURCE_STATE,
        D3D12_RESOURCE_STATE_RENDER_TARGET,
    );

    // SAFETY: CL live; close and submit.
    let hr = unsafe { ((*(*gcl).vtbl).close)(gcl) };
    assert_eq!(hr, 0, "CL Close hr=0x{:08x}", hr as u32);
    let lists = [cl6 as *mut ID3D12CommandList];
    g::submit_lists(&env.queue, &lists);
    g::signal_and_wait(&env.queue, &fence, 1);
    g::assert_debug_clean(&env.debug, "v01010_restore_bind");

    for (i, col) in colors.iter().enumerate() {
        let px = g::readback_pixel_at(&rb, (i as u64) * g::READBACK_BYTES);
        c::assert_pixel_rgb(px, [col[0], col[1], 77], &format!("restore draw {i}"));
    }
    mh_emu::on_cl_reset(cl6 as *mut c_void);
    mh_emu::track::on_cmd_destroyed(cl_addr);
    drop(alloc);
    drop(cl0);
    drop(fence);
    mh_emu::set_barrier_fusion_override(None);
    eprintln!(
        "gpu_v01010_partial_restore_invalidates_binding_caches ok infoqueue_errors=0 warnings=0"
    );
    env.teardown();
}
