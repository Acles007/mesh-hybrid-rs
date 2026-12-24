//! Real-GPU Debug Layer regression test for hotfix v0.10.8 (Bloque 2/3):
//! heterogeneous `DispatchMesh` batches with per-draw root constants (offset
//! setters) and distinct CBVs, volume > 2 MiB forcing a Barrier-Fusion L2
//! flush mid-lot, validating no cross-draw corruption and deterministic pixels
//! across two consecutive frames.
//!
//! TopologyCache is disabled (`MESH_HYBRID_TOPO_CACHE=off`) so `DispatchMesh`
//! goes through the generic FAST + Barrier Fusion path (the one that batches
//! and flushes by the 2 MiB scratch L2 budget).

mod gpu_v0108_common;

use core::ffi::c_void;
use core::ptr;
use std::sync::Mutex;

use mh_d3d12_raw::types::{
    D3D12RootConstants, D3D12RootDescriptor1, D3D12RootParameter1, D3D12RootParameter1Union,
    D3D12ResourceBarrier, D3D12ResourceBarrierUnion, D3D12ResourceTransitionBarrier,
    D3D12_RESOURCE_BARRIER_ALL_SUBRESOURCES, D3D12_RESOURCE_BARRIER_FLAG_NONE,
    D3D12_RESOURCE_BARRIER_TYPE_TRANSITION, D3D12_RESOURCE_FLAG_NONE,
    D3D12_RESOURCE_STATE_COPY_DEST, D3D12_RESOURCE_STATE_COPY_SOURCE,
    D3D12_RESOURCE_STATE_GENERIC_READ, D3D12_ROOT_DESCRIPTOR_FLAG_NONE,
    D3D12_ROOT_PARAMETER_TYPE_32BIT_CONSTANTS, D3D12_ROOT_PARAMETER_TYPE_CBV,
    D3D12_ROOT_SIGNATURE_FLAG_ALLOW_INPUT_ASSEMBLER_INPUT_LAYOUT, D3D12_SHADER_VISIBILITY_ALL,
    D3D12_SHADER_VISIBILITY_PIXEL,
};

use gpu_v0108_common as g;
use g::D3D12_RESOURCE_STATE_RENDER_TARGET;

static GPU_SERIAL: Mutex<()> = Mutex::new(());

const MS_FULLSCREEN_126: &str = r#"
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
        uint pair = gtid & 1u;
        tris[gtid] = (pair == 0u) ? uint3(0, 1, 2) : uint3(2, 1, 3);
    }
}
"#;

const PS_ROOT_CONSTS_CBV: &str = r#"
cbuffer C0 : register(b0) { uint4 c0; };
cbuffer C1 : register(b1) { uint4 c1; };
cbuffer C2 : register(b2) { uint4 c2; };
struct PSIn { float4 pos : SV_Position; float3 nrm : NORMAL; };
float4 main(PSIn i) : SV_Target {
    return float4(c0.x / 255.0, c1.x / 255.0, c2.x / 255.0, 1.0);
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
            parameter_type: D3D12_ROOT_PARAMETER_TYPE_CBV,
            data: D3D12RootParameter1Union {
                descriptor: D3D12RootDescriptor1 {
                    shader_register: 1,
                    register_space: 0,
                    flags: D3D12_ROOT_DESCRIPTOR_FLAG_NONE,
                },
            },
            shader_visibility: D3D12_SHADER_VISIBILITY_PIXEL,
        },
        D3D12RootParameter1 {
            parameter_type: D3D12_ROOT_PARAMETER_TYPE_32BIT_CONSTANTS,
            data: D3D12RootParameter1Union {
                constants: D3D12RootConstants {
                    shader_register: 2,
                    register_space: 0,
                    num_32bit_values: 4,
                },
            },
            shader_visibility: D3D12_SHADER_VISIBILITY_PIXEL,
        },
    ]
}

const NUM_DRAWS: usize = 40;

fn expected_color(k: usize) -> (u8, u8, u8) {
    let r = ((k * 37 + 11) & 0xFF) as u8;
    let g = ((k * 53 + 7) & 0xFF) as u8;
    let b = ((k * 97 + 3) & 0xFF) as u8;
    (r, g, b)
}

#[test]
fn gpu_v0108_fusion_root_args_flush_determinism_debug_layer() {
    let _serial = GPU_SERIAL.lock().unwrap_or_else(|p| p.into_inner());
    let Some(env) = g::setup_env("fusion_args", "off", true) else {
        return;
    };
    let cops = g::cl_ops();

    // --- Root signature + mesh PSO ----------------------------------------
    let params = root_sig_params();
    let blob = g::build_rs_blob(
        &env.d3d,
        &params,
        D3D12_ROOT_SIGNATURE_FLAG_ALLOW_INPUT_ASSEMBLER_INPUT_LAYOUT,
    );
    let host_rs = g::register_host_rs(&env.dev, &blob);

    let ms_dxil = env
        .dxc
        .compile_hlsl(MS_FULLSCREEN_126, "ms_6_5", "main")
        .expect("compile MS");
    let ps_dxil = env
        .dxc
        .compile_hlsl(PS_ROOT_CONSTS_CBV, "ps_6_5", "main")
        .expect("compile PS");
    let mesh_pso = g::create_mesh_pso(&env.dev2, &host_rs, &ms_dxil, &ps_dxil);

    // --- Resources ---------------------------------------------------------
    let rt = g::create_texture2d_rt(&env.dev);
    let rb = g::create_buffer(
        &env.dev,
        g::READBACK_BYTES,
        mh_d3d12_raw::types::D3D12_HEAP_TYPE_READBACK,
        D3D12_RESOURCE_FLAG_NONE,
        D3D12_RESOURCE_STATE_COPY_DEST,
    );
    let (_rtv_heap, rtv_cpu) = g::create_rtv_heap(&env.dev);
    g::create_rtv(&env.dev, &rt, rtv_cpu);
    let _ = &_rtv_heap;

    // Upload CBV slots: one 256-byte slot per draw with distinct c1.x.
    let cbv_res = g::create_buffer(
        &env.dev,
        (NUM_DRAWS as u64) * 256,
        mh_d3d12_raw::types::D3D12_HEAP_TYPE_UPLOAD,
        D3D12_RESOURCE_FLAG_NONE,
        D3D12_RESOURCE_STATE_GENERIC_READ,
    );
    let cbv_va = g::get_va(&cbv_res);
    assert_ne!(cbv_va, 0);
    let cbv_ptr = g::map_upload(&cbv_res);
    for k in 0..NUM_DRAWS {
        let (_r, gr, _b) = expected_color(k);
        // SAFETY: `cbv_res` maps NUM_DRAWS * 256 bytes; write uint4 c1 at slot k.
        unsafe {
            let base = cbv_ptr.add(k * 256) as *mut u32;
            *base = u32::from(gr);
            *base.add(1) = 0;
            *base.add(2) = 0;
            *base.add(3) = 0;
        }
    }

    let (_alloc0, cl0, fence) = g::create_cmd_objects(&env.dev);
    let cl: *mut mh_d3d12_raw::vtables::ID3D12GraphicsCommandList6 = cl0.as_ptr();
    let gcl = cl as *mut mh_d3d12_raw::vtables::ID3D12GraphicsCommandList;
    let cl_addr = cl as usize;

    let mut frame_hash: [u64; 2] = [0; 2];
    for (frame, hash_slot) in frame_hash.iter_mut().enumerate() {
        if frame > 0 {
            // Reuse allocator/CL after fence completion.
            let aptr = _alloc0.as_ptr();
            // SAFETY: previous submission completed (fenced); allocator/CL idle.
            let ar = unsafe { ((*(*aptr).vtbl).reset)(aptr) };
            assert_eq!(ar, 0, "Allocator Reset hr=0x{:08x}", ar as u32);
            // SAFETY: allocator reset; CL is closed.
            let cr = unsafe { ((*(*gcl).vtbl).reset)(gcl, aptr as *mut c_void, ptr::null_mut()) };
            assert_eq!(cr, 0, "CL Reset hr=0x{:08x}", cr as u32);
            mh_emu::track::on_cmd_reset(cl_addr, 0);
            mh_emu::on_cl_reset(cl as *mut c_void);
        }
        mh_emu::track::on_cmd_reset(cl_addr, 0);
        g::setup_graphics_rs_and_pso(gcl, cl_addr, &host_rs, mesh_pso);
        if frame > 0 {
            // RT was left in COPY_SOURCE by frame 0's readback copy.
            let tb = D3D12ResourceBarrier {
                typ: D3D12_RESOURCE_BARRIER_TYPE_TRANSITION,
                flags: D3D12_RESOURCE_BARRIER_FLAG_NONE,
                data: D3D12ResourceBarrierUnion {
                    transition: D3D12ResourceTransitionBarrier {
                        p_resource: rt.as_ptr() as *mut c_void,
                        subresource: D3D12_RESOURCE_BARRIER_ALL_SUBRESOURCES,
                        state_before: D3D12_RESOURCE_STATE_COPY_SOURCE,
                        state_after: D3D12_RESOURCE_STATE_RENDER_TARGET,
                    },
                },
            };
            // SAFETY: CL live; RT transitioned back to RENDER_TARGET.
            unsafe { g::wrap_resource_barrier(gcl, 1, &tb) };
        }
        // SAFETY: CL + RTV handle live (RTV heaps are not bound via SetDescriptorHeaps).
        unsafe {
            g::cl_om_set_render_targets(gcl, rtv_cpu);
            g::cl_clear_rtv(gcl, rtv_cpu, [0.0, 0.0, 0.0, 0.0]);
            g::cl_set_viewport_scissor(gcl);
        }

        for k in 0..NUM_DRAWS {
            let (r, _gr, b) = expected_color(k);
            // Root constants param 0: r at offset 0, trailing dwords at 1..3.
            // SAFETY: CL live; values tracked for fusion snapshots.
            unsafe {
                g::set_gfx_const1(gcl, cl_addr, 0, u32::from(r), 0);
                g::set_gfx_consts(gcl, cl_addr, 0, &[0, 0, 0], 1);
                // Root constants param 2: b at offset 0 and sentinel at offset 1.
                g::set_gfx_consts(gcl, cl_addr, 2, &[u32::from(b)], 0);
                g::set_gfx_const1(gcl, cl_addr, 2, 0x5A, 1);
                // Distinct CBV param 1 slot per draw.
                g::set_gfx_cbv(gcl, cl_addr, 1, cbv_va + (k as u64) * 256);
            }
            // SAFETY: CL6 live, cops are real vtable wrappers.
            let drawn = unsafe { mh_emu::handle_dispatch_mesh(cl, 9, 9, 1, &cops) };
            assert!(drawn, "frame {frame} draw {k}: DispatchMesh must be emulated");
        }
        // Flush pending fusion batch and restore host state before closing.
        // SAFETY: CL live, cops are real vtable wrappers.
        unsafe { mh_emu::flush_emu_state_if_active(gcl, &cops) };
        // SAFETY: CL live; RT in RENDER_TARGET, readback in COPY_DEST.
        unsafe { g::record_rt_copy_to_readback(gcl, &rt, &rb) };
        // SAFETY: CL live and recording.
        let close_hr = unsafe { ((*(*gcl).vtbl).close)(gcl) };
        if close_hr != 0 {
            let msgs = env.debug.capture_debug_messages(Some("fusion_args_close"), false);
            panic!(
                "CL Close hr=0x{:08x} msgs={msgs:#?}",
                close_hr as u32
            );
        }

        let lists = [cl as *mut mh_d3d12_raw::vtables::ID3D12CommandList];
        g::submit_lists(&env.queue, &lists);
        g::signal_and_wait(&env.queue, &fence, (frame + 1) as u64);

        let pixel = g::readback_pixel(&rb);
        let (r, gr, b) = expected_color(NUM_DRAWS - 1);
        let got = [pixel & 0xFF, (pixel >> 8) & 0xFF, (pixel >> 16) & 0xFF];
        let exp = [u32::from(r), u32::from(gr), u32::from(b)];
        for c in 0..3 {
            assert!(
                got[c].abs_diff(exp[c]) <= 1,
                "frame {frame}: pixel channel {c} got={} expected={} pixel=0x{pixel:08x}",
                got[c],
                exp[c]
            );
        }
        *hash_slot = g::readback_hash(&rb);
        g::assert_debug_clean(&env.debug, &format!("fusion_args_frame{frame}"));
    }
    assert_eq!(
        frame_hash[0], frame_hash[1],
        "two consecutive frames must produce identical readback hash"
    );
    eprintln!(
        "gpu_v0108_fusion_root_args_flush_determinism ok: hash=0x{:016x} infoqueue_errors=0 warnings=0",
        frame_hash[0]
    );
    let _ = g::log_dir_of(&env);
    env.teardown();
}
