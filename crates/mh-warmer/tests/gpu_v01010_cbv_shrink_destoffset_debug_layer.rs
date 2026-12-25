//! Real-GPU Debug Layer regression test for hotfix v0.10.10 (4):
//! CBV-shrink root signature with two shrunk `32BIT_CONSTANTS` parameters
//! (`gfx_cbv_shrink == [(0,8),(1,8)]`), partial/multiple `DestOffset` updates,
//! identical RootArgs across restore/upload cycles (cached immutable upload
//! slot reuse + delta-binding VA invalidation), and exact pixels with Debug
//! Layer 0 errors / 0 warnings.

mod gpu_v0108_common;
mod gpu_v01010_common;

use core::ffi::c_void;
use std::sync::Mutex;

use mh_d3d12_raw::types::D3D12_ROOT_SIGNATURE_FLAG_ALLOW_INPUT_ASSEMBLER_INPUT_LAYOUT;
use mh_d3d12_raw::vtables::{ID3D12CommandList, ID3D12GraphicsCommandList};

use gpu_v01010_common as c;
use gpu_v0108_common as g;
use g::D3D12_RESOURCE_STATE_RENDER_TARGET;

static GPU_SERIAL: Mutex<()> = Mutex::new(());

#[test]
fn gpu_v01010_cbv_shrink_multi_param_destoffset_debug_layer() {
    let _serial = GPU_SERIAL.lock().unwrap_or_else(|p| p.into_inner());
    let Some(env) = g::setup_env("v01010_cbv_shrink", "off", false) else {
        return;
    };
    mh_emu::set_topo_cache_enabled_override(Some(false));
    mh_emu::set_barrier_fusion_override(Some(false));
    let cops = g::cl_ops();

    let params = c::shrink_params();
    let blob = g::build_rs_blob(
        &env.d3d,
        &params,
        D3D12_ROOT_SIGNATURE_FLAG_ALLOW_INPUT_ASSEMBLER_INPUT_LAYOUT,
    );
    let canonical = mh_emu::canonicalize_root_signature(&blob).unwrap_or_else(|| blob.clone());
    let rw = mh_emu::build_root_signature_variants(&canonical, false)
        .expect("64-DW root signature must build variants");
    assert_eq!(
        rw.gfx_cbv_shrink,
        vec![(0, 8), (1, 8)],
        "both 8-DWORD constants must be shrunk to root CBVs"
    );
    assert!(!rw.off_is_cbv, "expected full aux mode after shrinking");
    let host_rs = g::register_host_rs(&env.dev, &blob);
    let ms_dxil = env
        .dxc
        .compile_hlsl(c::MS_SHRINK, "ms_6_5", "main")
        .expect("compile shrink MS");
    let ps_dxil = env
        .dxc
        .compile_hlsl(c::PS_SHRINK, "ps_6_5", "main")
        .expect("compile shrink PS");
    let mesh_pso = g::create_mesh_pso(&env.dev2, &host_rs, &ms_dxil, &ps_dxil);

    let rt = g::create_texture2d_rt(&env.dev);
    let rb = g::create_buffer(
        &env.dev,
        4 * g::READBACK_BYTES,
        mh_d3d12_raw::types::D3D12_HEAP_TYPE_READBACK,
        mh_d3d12_raw::types::D3D12_RESOURCE_FLAG_NONE,
        mh_d3d12_raw::types::D3D12_RESOURCE_STATE_COPY_DEST,
    );
    let (rtv_heap, rtv) = g::create_rtv_heap(&env.dev);
    g::create_rtv(&env.dev, &rt, rtv);
    let _ = &rtv_heap;

    let (alloc, cl0, fence) = g::create_cmd_objects(&env.dev);
    let cl6 = cl0.as_ptr();
    let gcl = cl6 as *mut ID3D12GraphicsCommandList;
    let cl_addr = cl6 as usize;
    mh_emu::track::on_cmd_reset(cl_addr, 0);
    g::setup_graphics_rs_and_pso(gcl, cl_addr, &host_rs, mesh_pso);
    c::clear_rt_and_viewport(gcl, rtv);

    let draw_and_copy = |slot: usize| {
        // SAFETY: CL live; dispatch/copy/transition use tracked host state.
        assert!(unsafe { mh_emu::handle_dispatch_mesh(cl6, 1, 1, 1, &cops) });
        // SAFETY: CL live; copy slot.
        unsafe {
            g::record_rt_copy_to_readback_at(
                gcl,
                &rt,
                &rb,
                (slot as u64) * g::READBACK_BYTES,
            );
        }
        c::rt_transition(
            gcl,
            &rt,
            c::COPY_SOURCE_STATE,
            D3D12_RESOURCE_STATE_RENDER_TARGET,
        );
    };

    // Draw 1: partial offsets in BOTH shrunk params (offset 0 then offset 5).
    mh_emu::track::on_cmd_root_const1(cl_addr, true, 0, 120, 0);
    mh_emu::track::on_cmd_root_const1(cl_addr, true, 0, 30, 5);
    mh_emu::track::on_cmd_root_const1(cl_addr, true, 1, 90, 0);
    draw_and_copy(0);

    // Draw 2: update only partial offset 5 of both params (accumulates).
    mh_emu::track::on_cmd_root_const1(cl_addr, true, 0, 70, 5);
    mh_emu::track::on_cmd_root_const1(cl_addr, true, 1, 60, 5);
    draw_and_copy(1);

    // Draw 3: same RootArgs, but partial restore invalidates delta caches and
    // forces re-binding from cached immutable shrink upload slots.
    // SAFETY: CL live, cops wrappers live.
    unsafe { mh_emu::restore_host_graphics_state_if_dirty(gcl, &cops) };
    let slots_before = mh_emu::debug_upload_slots(cl6 as *mut c_void).len();
    draw_and_copy(2);
    let slots_after = mh_emu::debug_upload_slots(cl6 as *mut c_void).len();
    assert_eq!(
        slots_after - slots_before,
        1,
        "identical shrink payloads must reuse cached upload slots (+1 chunk slot only)"
    );

    // Draw 4: change only offset 0 of param0 (new upload value / VA).
    mh_emu::track::on_cmd_root_const1(cl_addr, true, 0, 200, 0);
    draw_and_copy(3);

    // SAFETY: CL live; close/submit.
    let hr = unsafe { ((*(*gcl).vtbl).close)(gcl) };
    assert_eq!(hr, 0, "CL Close hr=0x{:08x}", hr as u32);
    let lists = [cl6 as *mut ID3D12CommandList];
    g::submit_lists(&env.queue, &lists);
    g::signal_and_wait(&env.queue, &fence, 1);
    g::assert_debug_clean(&env.debug, "v01010_cbv_shrink");

    let exp = [[120, 30, 90], [120, 70, 150], [120, 70, 150], [200, 70, 150]];
    for (i, e) in exp.iter().enumerate() {
        let px = g::readback_pixel_at(&rb, (i as u64) * g::READBACK_BYTES);
        c::assert_pixel_rgb(px, *e, &format!("cbv shrink draw {i}"));
    }
    mh_emu::on_cl_reset(cl6 as *mut c_void);
    mh_emu::track::on_cmd_destroyed(cl_addr);
    drop(alloc);
    drop(cl0);
    drop(fence);
    mh_emu::set_barrier_fusion_override(None);
    eprintln!(
        "gpu_v01010_cbv_shrink_multi_param_destoffset ok shrinks={:?} infoqueue_errors=0 warnings=0",
        rw.gfx_cbv_shrink
    );
    env.teardown();
}
