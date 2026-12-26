//! Real-GPU Debug Layer regression test for hotfix v0.10.10 (3):
//! 40 consecutive submissions with `TOPO_CACHE=auto` under the compact 12-slot
//! FAST scratch pool (48 MiB data arena) and in-flight pacing. Each list
//! records a dynamic-MS draw (generic FAST scratch owner) + a static
//! TopologyCache-eligible draw with distinct grid/color, submits immediately
//! so completed owners drain/reuse slots, and verifies deterministic pixels,
//! `GetDeviceRemovedReason() == S_OK` and Debug Layer 0 errors / 0 warnings.

mod gpu_v0108_common;
mod gpu_v01010_common;

use core::ffi::c_void;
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

#[test]
fn gpu_v01010_40_submissions_in_flight_stress_debug_layer() {
    let _serial = GPU_SERIAL.lock().unwrap_or_else(|p| p.into_inner());
    let Some(env) = g::setup_env("v01010_stress40", "auto", true) else {
        return;
    };
    let cops = g::cl_ops();

    let params = c::one_const_params();
    let blob = g::build_rs_blob(
        &env.d3d,
        &params,
        D3D12_ROOT_SIGNATURE_FLAG_ALLOW_INPUT_ASSEMBLER_INPUT_LAYOUT,
    );
    let host_rs = g::register_host_rs(&env.dev, &blob);
    let ms_dyn = env
        .dxc
        .compile_hlsl(c::MS_DYN_COLOR, "ms_6_5", "main")
        .expect("compile dynamic MS");
    let ms_static = env
        .dxc
        .compile_hlsl(c::MS_STATIC_ELIGIBLE, "ms_6_5", "main")
        .expect("compile static MS");
    let ps_color = env
        .dxc
        .compile_hlsl(c::PS_COLOR_FROM_P0, "ps_6_5", "main")
        .expect("compile PS");
    let ps_nrm = env
        .dxc
        .compile_hlsl(c::PS_COLOR_FROM_NRM, "ps_6_5", "main")
        .expect("compile PS nrm");
    let pso_dyn = g::create_mesh_pso(&env.dev2, &host_rs, &ms_dyn, &ps_nrm);
    let pso_static = g::create_mesh_pso(&env.dev2, &host_rs, &ms_static, &ps_color);

    const N: usize = 40;
    let rt = g::create_texture2d_rt(&env.dev);
    let rb = g::create_buffer(
        &env.dev,
        (N as u64) * g::READBACK_BYTES,
        mh_d3d12_raw::types::D3D12_HEAP_TYPE_READBACK,
        mh_d3d12_raw::types::D3D12_RESOURCE_FLAG_NONE,
        mh_d3d12_raw::types::D3D12_RESOURCE_STATE_COPY_DEST,
    );
    let (rtv_heap, rtv) = g::create_rtv_heap(&env.dev);
    g::create_rtv(&env.dev, &rt, rtv);
    let _ = &rtv_heap;

    let fence = {
        let (_a, _c, f) = g::create_cmd_objects(&env.dev);
        f
    };
    let mut allocs: Vec<ComPtr<ID3D12CommandAllocator>> = Vec::new();
    let mut cls: Vec<ComPtr<ID3D12GraphicsCommandList6>> = Vec::new();
    let mut addrs: Vec<usize> = Vec::new();
    let mut expected: Vec<[u32; 3]> = Vec::new();
    for i in 0..N {
        let alloc = g::create_allocator(&env.dev);
        let cl = g::create_cl6(&env.dev, &alloc);
        let gcl = cl.as_ptr() as *mut ID3D12GraphicsCommandList;
        let cl6 = cl.as_ptr();
        let addr = cl6 as usize;
        mh_emu::track::on_cmd_reset(addr, 0);
        g::setup_graphics_rs_and_pso(gcl, addr, &host_rs, pso_dyn);
        c::clear_rt_and_viewport(gcl, rtv);
        let r = 30 + (i as u32 * 5) % 200;
        let gr = 200 - (i as u32 * 3) % 140;
        expected.push([r, gr, 77]);

        // Dynamic MS (p0.xy counts, p0.zw color) -> generic FAST scratch owner.
        mh_emu::track::on_cmd_root_const_n(addr, true, 0, &[126, 64, r, gr], 0);
        // SAFETY: CL6 + cops wrappers live.
        assert!(
            unsafe { mh_emu::handle_dispatch_mesh(cl6, 1, 1, 1, &cops) },
            "stress CL {i}: dynamic DispatchMesh must be emulated"
        );
        // Flush pending fusion before switching PSO/topo dispatch.
        // SAFETY: CL live, cops wrappers live.
        unsafe { mh_emu::flush_emu_state_if_active(gcl, &cops) };

        // Static eligible MS -> TopologyCache path with per-CL grid `x=1+i`.
        mh_emu::track::on_cmd_set_pso(addr, pso_static as usize);
        // SAFETY: forward PSO switch like proxy hook.
        unsafe { ((*(*gcl).vtbl).set_pipeline_state)(gcl, pso_static) };
        mh_emu::track::on_cmd_root_const_n(addr, true, 0, &[r, gr, 0, 0], 0);
        // SAFETY: CL6 + cops wrappers live.
        assert!(
            unsafe { mh_emu::handle_dispatch_mesh(cl6, 1 + i as u32, 1, 1, &cops) },
            "stress CL {i}: static DispatchMesh must be emulated"
        );
        // SAFETY: CL live; flush + copy + transition.
        unsafe {
            mh_emu::flush_emu_state_if_active(gcl, &cops);
            g::record_rt_copy_to_readback_at(gcl, &rt, &rb, (i as u64) * g::READBACK_BYTES);
        }
        c::rt_transition(
            gcl,
            &rt,
            c::COPY_SOURCE_STATE,
            D3D12_RESOURCE_STATE_RENDER_TARGET,
        );
        // SAFETY: CL live; close.
        let hr = unsafe { ((*(*gcl).vtbl).close)(gcl) };
        assert_eq!(hr, 0, "stress CL {i} Close hr=0x{:08x}", hr as u32);
        // Submit immediately so completed submissions drain/submission pacing
        // recycles the compact 12-slot FAST pool instead of accumulating 40
        // simultaneously unsubmitted scratch windows.
        let lists = [cl6 as *mut ID3D12CommandList];
        g::submit_lists(&env.queue, &lists);
        cls.push(cl);
        allocs.push(alloc);
        addrs.push(addr);
    }

    let ranges = mh_emu::debug_scratch_ranges(env.dev.as_ptr() as *mut c_void);
    let mut owners: Vec<u64> = ranges.iter().map(|r| r.cl_id).collect();
    owners.sort_unstable();
    owners.dedup();
    let fast_slots = mh_emu::debug_scratch_fast_slot_count(env.dev.as_ptr() as *mut c_void) as usize;
    assert!(
        owners.len() <= fast_slots.max(12),
        "scratch owners must stay within compact slot capacity ({fast_slots}), got {}",
        owners.len()
    );

    g::signal_and_wait(&env.queue, &fence, 1);
    let removed = g::device_removed_reason(&env.dev);
    assert_eq!(
        removed, 0,
        "GetDeviceRemovedReason must be S_OK after 40 in-flight submissions, got 0x{:08x}",
        removed as u32
    );
    g::assert_debug_clean(&env.debug, "v01010_stress40");
    for (i, &exp) in expected.iter().enumerate() {
        let px = g::readback_pixel_at(&rb, (i as u64) * g::READBACK_BYTES);
        c::assert_pixel_rgb(px, exp, &format!("stress submission {i}"));
    }
    for (i, cl) in cls.iter().enumerate() {
        mh_emu::on_cl_reset(cl.as_ptr() as *mut c_void);
        mh_emu::track::on_cmd_destroyed(addrs[i]);
    }
    drop(fence);
    drop(allocs);
    drop(cls);
    mh_emu::set_barrier_fusion_override(None);
    eprintln!(
        "gpu_v01010_40_submissions_in_flight_stress ok submissions={N} device_removed=0 infoqueue_errors=0 warnings=0"
    );
    env.teardown();
}
