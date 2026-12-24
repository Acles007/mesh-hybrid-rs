//! Real-GPU Debug Layer regression test for hotfix v0.10.8 (Bloque 2):
//! multi-block upload ring with >4096 upload-slot reservations across async
//! command lists/frames in flight, followed by slot reuse after the fence
//! completes. Verifies no draw is silently dropped (pixel-shader atomic draw
//! counter equals the exact expected count) and the readback output is
//! deterministic.
//!
//! TopologyCache off / Barrier Fusion on so every `DispatchMesh` goes through
//! the generic path that reserves an upload-ring slot.

mod gpu_v0108_common;

use core::ffi::c_void;
use core::ptr;
use std::sync::Mutex;

use mh_d3d12_raw::types::{
    D3D12RootConstants, D3D12RootDescriptor1, D3D12RootParameter1, D3D12RootParameter1Union,
    D3D12ResourceBarrier, D3D12ResourceBarrierUnion, D3D12ResourceTransitionBarrier,
    D3D12_RESOURCE_BARRIER_ALL_SUBRESOURCES, D3D12_RESOURCE_BARRIER_FLAG_NONE,
    D3D12_RESOURCE_BARRIER_TYPE_TRANSITION, D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS,
    D3D12_RESOURCE_FLAG_NONE, D3D12_RESOURCE_STATE_COPY_DEST, D3D12_RESOURCE_STATE_COPY_SOURCE,
    D3D12_RESOURCE_STATE_GENERIC_READ, D3D12_RESOURCE_STATE_UNORDERED_ACCESS,
    D3D12_ROOT_DESCRIPTOR_FLAG_DATA_VOLATILE, D3D12_ROOT_PARAMETER_TYPE_32BIT_CONSTANTS,
    D3D12_ROOT_PARAMETER_TYPE_UAV,
    D3D12_ROOT_SIGNATURE_FLAG_ALLOW_INPUT_ASSEMBLER_INPUT_LAYOUT, D3D12_SHADER_VISIBILITY_ALL,
    D3D12_SHADER_VISIBILITY_PIXEL,
};

use gpu_v0108_common as g;

static GPU_SERIAL: Mutex<()> = Mutex::new(());

/// 128-thread mesh shader (same shape validated by the FAST/FAST_R16
/// conversion path) emitting two full-screen triangles and 124 degenerate
/// triangles so `max_prims=128` is retained while the PS runs exactly once per
/// pixel per draw.
const MS_FULLSCREEN_2: &str = r#"
struct VSOut { float4 pos : SV_Position; float3 nrm : NORMAL; };
[numthreads(128, 1, 1)]
[outputtopology("triangle")]
void main(uint gtid : SV_GroupThreadID, uint gid : SV_GroupID,
          out vertices VSOut verts[64], out indices uint3 tris[128])
{
    SetMeshOutputCounts(64, 126);
    if (gtid < 64) {
        uint k = gtid & 3u;
        float2 p = float2((k << 1) & 2u, k & 2u);
        VSOut v;
        v.pos = float4(p * float2(2.0, -2.0) + float2(-1.0, 1.0), 0.0, 1.0);
        v.nrm = float3(0.0, 0.0, 1.0);
        verts[gtid] = v;
    }
    if (gtid < 126) {
        if (gtid == 0u) {
            tris[gtid] = uint3(0, 1, 2);
        } else if (gtid == 1u) {
            tris[gtid] = uint3(2, 1, 3);
        } else {
            tris[gtid] = uint3(0, 0, 0);
        }
    }
}
"#;

const PS_COUNTER: &str = r#"
cbuffer C0 : register(b0) { uint4 c0; };
RWByteAddressBuffer g_cnt : register(u0);
struct PSIn { float4 pos : SV_Position; float3 nrm : NORMAL; };
float4 main(PSIn i) : SV_Target {
    // Off-diagonal pixel (7, 0) center (7.5, 0.5): covered exactly once per draw.
    if (i.pos.x > 7.0 && i.pos.y < 1.0) {
        uint old;
        g_cnt.InterlockedAdd(0, 1, old);
    }
    return float4(c0.x / 255.0, c0.y / 255.0, c0.z / 255.0, 1.0);
}
"#;

fn root_sig_params() -> Vec<D3D12RootParameter1> {
    vec![
        D3D12RootParameter1 {
            parameter_type: D3D12_ROOT_PARAMETER_TYPE_32BIT_CONSTANTS,
            data: D3D12RootParameter1Union {
                constants: D3D12RootConstants {
                    shader_register: 0,
                    register_space: 0,
                    num_32bit_values: 4,
                },
            },
            shader_visibility: D3D12_SHADER_VISIBILITY_ALL,
        },
        D3D12RootParameter1 {
            parameter_type: D3D12_ROOT_PARAMETER_TYPE_UAV,
            data: D3D12RootParameter1Union {
                descriptor: D3D12RootDescriptor1 {
                    shader_register: 0,
                    register_space: 0,
                    flags: D3D12_ROOT_DESCRIPTOR_FLAG_DATA_VOLATILE,
                },
            },
            shader_visibility: D3D12_SHADER_VISIBILITY_PIXEL,
        },
    ]
}

const DRAWS_PER_CL: usize = 1400;
const FIRST_BATCH_CLS: usize = 3;
const SECOND_BATCH_CLS: usize = 2;
const EXPECTED_DRAWS: u32 =
    ((FIRST_BATCH_CLS + SECOND_BATCH_CLS) * DRAWS_PER_CL) as u32;

#[test]
fn gpu_v0108_upload_ring_multiblock_async_debug_layer() {
    let _serial = GPU_SERIAL.lock().unwrap_or_else(|p| p.into_inner());
    let Some(env) = g::setup_env("upload_ring", "off", true) else {
        return;
    };
    let cops = g::cl_ops();

    let params = root_sig_params();
    let blob = g::build_rs_blob(
        &env.d3d,
        &params,
        D3D12_ROOT_SIGNATURE_FLAG_ALLOW_INPUT_ASSEMBLER_INPUT_LAYOUT,
    );
    let host_rs = g::register_host_rs(&env.dev, &blob);

    let ms_dxil = env
        .dxc
        .compile_hlsl(MS_FULLSCREEN_2, "ms_6_5", "main")
        .expect("compile MS");
    let ps_dxil = env
        .dxc
        .compile_hlsl(PS_COUNTER, "ps_6_5", "main")
        .expect("compile PS");
    let mesh_pso = g::create_mesh_pso(&env.dev2, &host_rs, &ms_dxil, &ps_dxil);

    let rt = g::create_texture2d_rt(&env.dev);
    let rb_rt = g::create_buffer(
        &env.dev,
        g::READBACK_BYTES,
        mh_d3d12_raw::types::D3D12_HEAP_TYPE_READBACK,
        D3D12_RESOURCE_FLAG_NONE,
        D3D12_RESOURCE_STATE_COPY_DEST,
    );
    let (rtv_heap, rtv_cpu) = g::create_rtv_heap(&env.dev);
    g::create_rtv(&env.dev, &rt, rtv_cpu);
    let _ = &rtv_heap;

    // Counter buffer (DEFAULT UAV) initialized to 0 via CopyBufferRegion.
    let counter = g::create_buffer(
        &env.dev,
        256,
        mh_d3d12_raw::types::D3D12_HEAP_TYPE_DEFAULT,
        D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS,
        D3D12_RESOURCE_STATE_COPY_DEST,
    );
    let counter_va = g::get_va(&counter);
    assert_ne!(counter_va, 0);
    let zero_upload = g::create_buffer(
        &env.dev,
        256,
        mh_d3d12_raw::types::D3D12_HEAP_TYPE_UPLOAD,
        D3D12_RESOURCE_FLAG_NONE,
        D3D12_RESOURCE_STATE_GENERIC_READ,
    );
    let zero_ptr = g::map_upload(&zero_upload);
    // SAFETY: zero_upload maps 256 writable bytes.
    unsafe { ptr::write_bytes(zero_ptr, 0, 256) };
    let counter_rb = g::create_u32_readback(&env.dev);
    let fence = {
        let (_a, _c, f) = g::create_cmd_objects(&env.dev);
        f
    };

    let mut allocs = Vec::new();
    let mut cls = Vec::new();
    for _ in 0..FIRST_BATCH_CLS {
        let a = g::create_allocator(&env.dev);
        let c = g::create_cl6(&env.dev, &a);
        allocs.push(a);
        cls.push(c);
    }

    let submit_batch = |batch_cls: usize,
                        first_batch: bool,
                        fence_value: u64,
                        allocs: &mut Vec<mh_d3d12_raw::ComPtr<mh_d3d12_raw::vtables::ID3D12CommandAllocator>>,
                        cls: &mut Vec<mh_d3d12_raw::ComPtr<mh_d3d12_raw::vtables::ID3D12GraphicsCommandList6>>| {
        let mut lists: Vec<*mut mh_d3d12_raw::vtables::ID3D12CommandList> = Vec::new();
        for i in 0..batch_cls {
            let alloc = &allocs[i];
            let cl = &cls[i];
            if fence_value > 1 {
                let aptr = alloc.as_ptr();
                // SAFETY: previous batch completed (fenced); allocator idle.
                let ar = unsafe { ((*(*aptr).vtbl).reset)(aptr) };
                assert_eq!(ar, 0, "Allocator Reset hr=0x{:08x}", ar as u32);
                let cl_ptr = cl.as_ptr() as *mut mh_d3d12_raw::vtables::ID3D12GraphicsCommandList;
                // SAFETY: allocator reset; CL closed.
                let cr = unsafe {
                    ((*(*cl_ptr).vtbl).reset)(cl_ptr, aptr as *mut c_void, ptr::null_mut())
                };
                assert_eq!(cr, 0, "CL Reset hr=0x{:08x}", cr as u32);
            }
            let cl6 = cl.as_ptr();
            let gcl = cl6 as *mut mh_d3d12_raw::vtables::ID3D12GraphicsCommandList;
            let cl_addr = cl6 as usize;
            mh_emu::track::on_cmd_reset(cl_addr, 0);
            mh_emu::on_cl_reset(cl6 as *mut c_void);
            mh_emu::track::on_cmd_reset(cl_addr, 0);
            g::setup_graphics_rs_and_pso(gcl, cl_addr, &host_rs, mesh_pso);
            // SAFETY: CL + RTV handle live (RTV heaps are not bound via SetDescriptorHeaps).
            unsafe {
                g::cl_om_set_render_targets(gcl, rtv_cpu);
                g::cl_clear_rtv(gcl, rtv_cpu, [0.0, 0.0, 0.0, 0.0]);
                g::cl_set_viewport_scissor(gcl);
            }
            if first_batch && i == 0 {
                // Initialize the counter and transition it to UNORDERED_ACCESS.
                // SAFETY: CL live; resources valid.
                unsafe {
                    g::wrap_copy_buffer_region(
                        gcl,
                        counter.as_ptr() as *mut c_void,
                        0,
                        zero_upload.as_ptr() as *mut c_void,
                        0,
                        4,
                    );
                    let tb = D3D12ResourceBarrier {
                        typ: D3D12_RESOURCE_BARRIER_TYPE_TRANSITION,
                        flags: D3D12_RESOURCE_BARRIER_FLAG_NONE,
                        data: D3D12ResourceBarrierUnion {
                            transition: D3D12ResourceTransitionBarrier {
                                p_resource: counter.as_ptr() as *mut c_void,
                                subresource: D3D12_RESOURCE_BARRIER_ALL_SUBRESOURCES,
                                state_before: D3D12_RESOURCE_STATE_COPY_DEST,
                                state_after: D3D12_RESOURCE_STATE_UNORDERED_ACCESS,
                            },
                        },
                    };
                    g::wrap_resource_barrier(gcl, 1, &tb);
                }
            }
            // Bind root constants (color) and root UAV (counter) once per CL.
            // SAFETY: CL live; counter_va is valid.
            unsafe {
                g::set_gfx_consts(gcl, cl_addr, 0, &[200, 100, 50, 0], 0);
                g::set_gfx_uav(gcl, cl_addr, 1, counter_va);
            }
            for d in 0..DRAWS_PER_CL {
                // SAFETY: CL6 live; cops are real wrappers.
                let drawn = unsafe { mh_emu::handle_dispatch_mesh(cl6, 1, 1, 1, &cops) };
                assert!(
                    drawn,
                    "batch fence={fence_value} cl={i} draw={d}: DispatchMesh must be emulated (no upload-ring slot drop)"
                );
            }
            // SAFETY: CL live; flush pending fusion batch and restore state.
            unsafe { mh_emu::flush_emu_state_if_active(gcl, &cops) };
            // SAFETY: CL live and recording.
            let close_hr = unsafe { ((*(*gcl).vtbl).close)(gcl) };
            assert_eq!(close_hr, 0, "CL Close hr=0x{:08x}", close_hr as u32);
            lists.push(cl6 as *mut mh_d3d12_raw::vtables::ID3D12CommandList);
        }
        g::submit_lists(&env.queue, &lists);
    };

    // Batch 1: 3 CLs recorded before any submission -> 4200 upload slots in
    // flight (> 4096 = one block) while the GPU is idle/behind.
    submit_batch(
        FIRST_BATCH_CLS,
        true,
        1,
        &mut allocs,
        &mut cls,
    );
    g::signal_and_wait(&env.queue, &fence, 1);
    g::assert_debug_clean(&env.debug, "upload_ring_batch1");

    // Batch 2: reuse freed slots after the first batch completed.
    submit_batch(
        SECOND_BATCH_CLS,
        false,
        2,
        &mut allocs,
        &mut cls,
    );
    g::signal_and_wait(&env.queue, &fence, 2);
    g::assert_debug_clean(&env.debug, "upload_ring_batch2");

    // Readback CL: counter UAV -> copy source, RT -> readback.
    {
        let alloc = &allocs[0];
        let cl = &cls[0];
        let aptr = alloc.as_ptr();
        // SAFETY: batch 2 completed (fenced); allocator idle.
        let ar = unsafe { ((*(*aptr).vtbl).reset)(aptr) };
        assert_eq!(ar, 0, "Allocator Reset hr=0x{:08x}", ar as u32);
        let cl_ptr = cl.as_ptr() as *mut mh_d3d12_raw::vtables::ID3D12GraphicsCommandList;
        // SAFETY: allocator reset; CL closed.
        let cr =
            unsafe { ((*(*cl_ptr).vtbl).reset)(cl_ptr, aptr as *mut c_void, ptr::null_mut()) };
        assert_eq!(cr, 0, "CL Reset hr=0x{:08x}", cr as u32);
        mh_emu::track::on_cmd_reset(cl_ptr as usize, 0);
        // SAFETY: CL live; resources valid.
        unsafe {
            let tb_cnt = D3D12ResourceBarrier {
                typ: D3D12_RESOURCE_BARRIER_TYPE_TRANSITION,
                flags: D3D12_RESOURCE_BARRIER_FLAG_NONE,
                data: D3D12ResourceBarrierUnion {
                    transition: D3D12ResourceTransitionBarrier {
                        p_resource: counter.as_ptr() as *mut c_void,
                        subresource: D3D12_RESOURCE_BARRIER_ALL_SUBRESOURCES,
                        state_before: D3D12_RESOURCE_STATE_UNORDERED_ACCESS,
                        state_after: D3D12_RESOURCE_STATE_COPY_SOURCE,
                    },
                },
            };
            g::wrap_resource_barrier(cl_ptr, 1, &tb_cnt);
            g::wrap_copy_buffer_region(
                cl_ptr,
                counter_rb.as_ptr() as *mut c_void,
                0,
                counter.as_ptr() as *mut c_void,
                0,
                4,
            );
            g::record_rt_copy_to_readback(cl_ptr, &rt, &rb_rt);
            let close_hr = ((*(*cl_ptr).vtbl).close)(cl_ptr);
            assert_eq!(close_hr, 0, "CL Close hr=0x{:08x}", close_hr as u32);
        }
        let lists = [cl.as_ptr() as *mut mh_d3d12_raw::vtables::ID3D12CommandList];
        g::submit_lists(&env.queue, &lists);
        g::signal_and_wait(&env.queue, &fence, 3);
    }

    let count = g::read_u32_readback(&counter_rb);
    let pixel = g::readback_pixel(&rb_rt);
    assert_eq!(
        count, EXPECTED_DRAWS,
        "exactly one counter increment per DispatchMesh (draws lost: {}) pixel=0x{pixel:08x}",
        EXPECTED_DRAWS.saturating_sub(count)
    );
    let got = [pixel & 0xFF, (pixel >> 8) & 0xFF, (pixel >> 16) & 0xFF];
    let exp = [200u32, 100, 50];
    for c in 0..3 {
        assert!(
            got[c].abs_diff(exp[c]) <= 1,
            "pixel channel {c} got={} expected={} pixel=0x{pixel:08x}",
            got[c],
            exp[c]
        );
    }
    g::assert_debug_clean(&env.debug, "upload_ring_readback");
    eprintln!(
        "gpu_v0108_upload_ring_multiblock_async ok: draws={count}/{} pixel=0x{pixel:08x} infoqueue_errors=0 warnings=0",
        EXPECTED_DRAWS
    );
    env.teardown();
}
