//! Real-GPU Debug Layer regression test for issue #3 (AW2 large root
//! signatures): a 22-parameter root signature with flags=0x10
//! (`DENY_GEOMETRY_SHADER_ROOT_ACCESS`) and a large `32BIT_CONSTANTS` b0
//! parameter that overflows both variants' 64-DWORD budget. The GFX and
//! compute variants must shrink that parameter to a root CBV
//! (`gfx_cbv_shrink == compute_cbv_shrink == [(0, 22)]`), the MS must read the
//! compacted cbuffer through the uploaded CBV, and both `DispatchMesh` (fused
//! pending path) and `ExecuteIndirect(DISPATCH_MESH)` must render exact pixels
//! with Debug Layer 0 errors / 0 warnings.

mod gpu_v01010_common;
mod gpu_v0108_common;

use core::ffi::c_void;
use core::ptr;
use std::sync::Mutex;

use mh_d3d12_raw::types::{
    D3D12RootDescriptor1, D3D12RootParameter1, D3D12RootParameter1Union,
    D3D12_ROOT_DESCRIPTOR_FLAG_NONE, D3D12_ROOT_PARAMETER_TYPE_SRV,
    D3D12_ROOT_SIGNATURE_FLAG_DENY_GEOMETRY_SHADER_ROOT_ACCESS, D3D12_SHADER_VISIBILITY_ALL,
    D3D12_SHADER_VISIBILITY_MESH, D3D12_SHADER_VISIBILITY_PIXEL,
};
use mh_d3d12_raw::vtables::{ID3D12CommandList, ID3D12GraphicsCommandList};

use gpu_v01010_common as c;
use gpu_v0108_common as g;
use g::D3D12_RESOURCE_STATE_RENDER_TARGET;

static GPU_SERIAL: Mutex<()> = Mutex::new(());

const MS_BIG_ROOT: &str = r#"
cbuffer Root : register(b0) {
    uint4 c0; uint4 c1; uint4 c2; uint4 c3; uint4 c4; uint2 c5;
};
struct VSOut { float4 pos : SV_Position; float3 nrm : NORMAL; };
[numthreads(128, 1, 1)]
[outputtopology("triangle")]
void main(uint gtid : SV_GroupThreadID, uint gid : SV_GroupID,
          out vertices VSOut verts[64], out indices uint3 tris[128])
{
    SetMeshOutputCounts(64, 126);
    if (gtid < 64) {
        uint k = gtid & 3u;
        float x = ((k & 1u) == 0u) ? -1.0 : 1.0;
        float y = ((k & 2u) == 0u) ?  1.0 : -1.0;
        VSOut v;
        v.pos = float4(x, y, 0.0, 1.0);
        // Read first and last dwords of the shrunk 22-DWORD cbuffer payload.
        v.nrm = float3((c0.x & 255u) / 255.0, (c5.y & 255u) / 255.0, 0.0);
        verts[gtid] = v;
    }
    if (gtid < 126) {
        tris[gtid] = ((gtid & 1u) == 0u) ? uint3(0, 1, 2) : uint3(2, 1, 3);
    }
}
"#;

fn srv_param(reg: u32, vis: u32) -> D3D12RootParameter1 {
    D3D12RootParameter1 {
        parameter_type: D3D12_ROOT_PARAMETER_TYPE_SRV,
        data: D3D12RootParameter1Union {
            descriptor: D3D12RootDescriptor1 {
                shader_register: reg,
                register_space: 0,
                flags: D3D12_ROOT_DESCRIPTOR_FLAG_NONE,
            },
        },
        shader_visibility: vis,
    }
}

fn large_rs_params() -> Vec<D3D12RootParameter1> {
    let mut v = Vec::with_capacity(22);
    // Large ALL b0 (22 DWORDs) forces compute/gfx compaction; total original
    // cost = 22 + 10*2 (MESH SRVs) + 10*2 (ALL SRVs) + 2 (PIXEL SRV) = 64 DW.
    v.push(c::const_param(0, 22, D3D12_SHADER_VISIBILITY_ALL));
    for r in 1..=10u32 {
        v.push(srv_param(r, D3D12_SHADER_VISIBILITY_MESH));
    }
    for r in 11..=20u32 {
        v.push(srv_param(r, D3D12_SHADER_VISIBILITY_ALL));
    }
    v.push(srv_param(21, D3D12_SHADER_VISIBILITY_PIXEL));
    assert_eq!(v.len(), 22);
    v
}

#[test]
fn gpu_v01017_large_rs_22_params_debug_layer() {
    let _serial = GPU_SERIAL.lock().unwrap_or_else(|p| p.into_inner());
    let Some(env) = g::setup_env("v01017_large_rs", "off", true) else {
        return;
    };
    std::env::set_var("MESH_HYBRID_PACKED_ATTR", "off");
    std::env::set_var("MESH_HYBRID_AUTO_FAST", "1");
    mh_emu::set_topo_cache_enabled_override(Some(false));
    mh_emu::set_barrier_fusion_override(Some(true));
    mh_emu::debug_reset_scratch_stats();

    let params = large_rs_params();
    let flags = D3D12_ROOT_SIGNATURE_FLAG_DENY_GEOMETRY_SHADER_ROOT_ACCESS;
    let blob = g::build_rs_blob(&env.d3d, &params, flags);
    let canonical = mh_emu::canonicalize_root_signature(&blob).unwrap_or_else(|| blob.clone());
    let rw = mh_emu::build_root_signature_variants_diag(&canonical, false)
        .expect("22-param flags=0x10 root signature must build variants");
    assert_eq!(rw.orig_flags, flags);
    assert_eq!(
        rw.compute_cbv_shrink,
        vec![(0, 22)],
        "compute variant must compact the 22-DW ALL constant"
    );
    assert_eq!(
        rw.gfx_cbv_shrink,
        vec![(0, 22)],
        "gfx variant must compact the 22-DW ALL constant"
    );
    assert!(!rw.off_is_cbv, "both shrunk variants fit full aux mode");
    assert_ne!(
        rw.gfx_flags & mh_d3d12_raw::types::D3D12_ROOT_SIGNATURE_FLAG_ALLOW_INPUT_ASSEMBLER_INPUT_LAYOUT,
        0
    );
    assert_eq!(
        rw.gfx_flags & 0x1e,
        0,
        "all DENY bits must be cleared from gfx flags"
    );
    let host_blob = mh_emu::build_host_root_signature_blob(&canonical)
        .expect("host-safe root signature blob");
    let host_rs = mh_warmer::d3d12::create_root_signature(&env.dev, &host_blob)
        .expect("CreateRootSignature host");
    let host_ptr = host_rs.as_ptr() as usize;
    let gfx_aux = mh_warmer::d3d12::create_root_signature(&env.dev, &rw.gfx_blob)
        .expect("CreateRootSignature gfx aux");
    let compute_aux = mh_warmer::d3d12::create_root_signature(&env.dev, &rw.compute_blob)
        .expect("CreateRootSignature compute aux");
    // SAFETY: host_rs live; aux refs transferred once; blob/rw outlive call.
    unsafe {
        mh_emu::register_root_signature_ext(
            host_ptr as *mut mh_d3d12_raw::vtables::ID3D12RootSignature,
            0,
            &canonical,
            &rw,
            gfx_aux.into_raw(),
            compute_aux.into_raw(),
        );
    }

    let ms_dxil = env
        .dxc
        .compile_hlsl(MS_BIG_ROOT, "ms_6_5", "main")
        .expect("compile large-root MS");
    let ps_dxil = env
        .dxc
        .compile_hlsl(c::PS_COLOR_FROM_NRM, "ps_6_5", "main")
        .expect("compile color PS");
    let mesh_pso = g::create_mesh_pso(&env.dev2, &host_rs, &ms_dxil, &ps_dxil);

    let rt = g::create_texture2d_rt(&env.dev);
    let rb = g::create_buffer(
        &env.dev,
        2 * g::READBACK_BYTES,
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
    let cl_addr = cl6 as usize;
    mh_emu::track::on_cmd_reset(cl_addr, 0);
    g::setup_graphics_rs_and_pso(gcl, cl_addr, &host_rs, mesh_pso);
    c::clear_rt_and_viewport(gcl, rtv);

    // Draw 1 (DispatchMesh, fused pending path): c0.x=120, c5.y=30.
    let mut b0 = [0u32; 22];
    b0[0] = 120;
    b0[21] = 30;
    // SAFETY: CL live; root constants match the 22-DW host root signature.
    unsafe { g::set_gfx_consts(gcl, cl_addr, 0, &b0, 0) };
    // SAFETY: CL6 + cops wrappers live.
    let (drawn, reason) =
        unsafe { mh_emu::handle_dispatch_mesh_reason(cl6, 1, 1, 1, &cops) };
    assert!(drawn, "DispatchMesh must be emulated (reason={reason})");
    assert_eq!(reason, "none");
    // SAFETY: CL live; flush fused pending batch before the readback copy.
    unsafe { mh_emu::flush_pending_dispatches(gcl, &cops) };
    // SAFETY: CL live; RT is in RENDER_TARGET state.
    unsafe { g::record_rt_copy_to_readback_at(gcl, &rt, &rb, 0) };
    c::rt_transition(
        gcl,
        &rt,
        c::COPY_SOURCE_STATE,
        D3D12_RESOURCE_STATE_RENDER_TARGET,
    );
    // Restore the host root signature/bindings before mutating game constants.
    // SAFETY: CL live; restores tracked host state.
    unsafe { mh_emu::flush_emu_state_if_active(gcl, &cops) };

    // Draw 2 (ExecuteIndirect DISPATCH_MESH, immediate path): c0.x=200, c5.y=60.
    b0[0] = 200;
    b0[21] = 60;
    // SAFETY: CL live; host root signature restored above.
    unsafe { g::set_gfx_consts(gcl, cl_addr, 0, &b0, 0) };
    let sig = c::create_command_signature_dispatch_mesh(&env.dev);
    let args = c::create_upload_u32s(&env.dev, &[1, 1, 1]);
    let skip_before = mh_emu::debug_indirect_skip_count();
    // SAFETY: CL, signature, args buffer, and cops wrappers live/valid.
    let emulated = unsafe {
        mh_emu::handle_execute_indirect_mesh(
            gcl,
            sig,
            1,
            args.as_ptr(),
            0,
            ptr::null_mut(),
            0,
            &cops,
        )
    };
    assert!(emulated, "ExecuteIndirect(DISPATCH_MESH) must be emulated");
    assert_eq!(
        mh_emu::debug_indirect_skip_count(),
        skip_before,
        "ExecuteIndirect must not skip"
    );
    assert_eq!(mh_emu::debug_scratch_clamped(), 0);
    // SAFETY: CL live; restore host state and copy the second snapshot.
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

    // SAFETY: CL live; close and submit.
    let hr = unsafe { ((*(*gcl).vtbl).close)(gcl) };
    assert_eq!(hr, 0, "CL Close hr=0x{:08x}", hr as u32);
    let lists = [cl6 as *mut ID3D12CommandList];
    g::submit_lists(&env.queue, &lists);
    g::signal_and_wait(&env.queue, &fence, 1);
    assert_eq!(g::device_removed_reason(&env.dev), 0, "device removed");
    g::assert_debug_clean(&env.debug, "v01017_large_rs_22_params");

    let expected = [[120u32, 30u32, 77u32], [200u32, 60u32, 77u32]];
    for (slot, exp) in expected.iter().enumerate() {
        let base = (slot as u64) * g::READBACK_BYTES;
        for y in 0..8u64 {
            for x in 0..8u64 {
                let off = base + y * u64::from(g::READBACK_ROW_PITCH) + x * 4;
                let px = g::readback_pixel_at(&rb, off);
                c::assert_pixel_rgb(px, *exp, &format!("slot{slot} ({x},{y})"));
            }
        }
    }

    mh_emu::on_cl_reset(cl6 as *mut c_void);
    mh_emu::track::on_cmd_destroyed(cl_addr);
    drop(args);
    let _ = sig;
    drop(alloc);
    drop(cl);
    drop(fence);
    drop(rb);
    drop(rt);
    mh_emu::set_barrier_fusion_override(None);
    mh_emu::set_topo_cache_enabled_override(None);
    mh_emu::debug_reset_scratch_stats();
    eprintln!(
        "gpu_v01017_large_rs_22_params ok params=22 flags=0x{:x} gfx_shrink={:?} compute_shrink={:?} pixels=2x64 skip=0 clamped=0 infoqueue_errors=0 warnings=0",
        rw.orig_flags, rw.gfx_cbv_shrink, rw.compute_cbv_shrink
    );
    env.teardown();
}
