//! Real-GPU Debug Layer regression test for hotfix v0.10.9 (Bloque 2):
//! two different command lists recorded concurrently on two threads (40+
//! interleaved DispatchMesh + SetGraphicsRoot* each, distinct colors/RTs),
//! submitted in normal and reversed order across two frames. Verifies:
//! - Debug Layer 0 errors / 0 warnings,
//! - zero overlap of scratch ranges and upload-ring slots between the two CLs
//!   (via `mh_emu::debug_scratch_ranges` / `debug_upload_slots`),
//! - deterministic per-CL pixels without black/foreign triangles.

mod gpu_v0108_common;

use core::ffi::c_void;
use std::sync::{Arc, Barrier, Mutex};

use mh_d3d12_raw::types::{
    D3D12ResourceBarrier, D3D12ResourceBarrierUnion, D3D12ResourceTransitionBarrier,
    D3D12RootConstants, D3D12RootParameter1, D3D12RootParameter1Union,
    D3D12_RESOURCE_BARRIER_ALL_SUBRESOURCES, D3D12_RESOURCE_BARRIER_FLAG_NONE,
    D3D12_RESOURCE_BARRIER_TYPE_TRANSITION, D3D12_RESOURCE_FLAG_NONE,
    D3D12_RESOURCE_STATE_COPY_DEST, D3D12_RESOURCE_STATE_COPY_SOURCE,
    D3D12_ROOT_PARAMETER_TYPE_32BIT_CONSTANTS,
    D3D12_ROOT_SIGNATURE_FLAG_ALLOW_INPUT_ASSEMBLER_INPUT_LAYOUT, D3D12_SHADER_VISIBILITY_ALL,
};
use mh_d3d12_raw::vtables::{
    ID3D12CommandAllocator, ID3D12GraphicsCommandList, ID3D12GraphicsCommandList6,
};
use mh_d3d12_raw::ComPtr;

use gpu_v0108_common as g;
use g::D3D12_RESOURCE_STATE_RENDER_TARGET;

static GPU_SERIAL: Mutex<()> = Mutex::new(());

const MS_PARALLEL: &str = r#"
cbuffer Params : register(b0) { uint4 p0; };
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
        v.nrm = float3((p0.x & 255u) / 255.0, (p0.y & 255u) / 255.0, 0.0);
        verts[gtid] = v;
    }
    if (gtid < 126) {
        tris[gtid] = ((gtid & 1u) == 0u) ? uint3(0, 1, 2) : uint3(2, 1, 3);
    }
}
"#;

const PS_PARALLEL: &str = r#"
struct PSIn { float4 pos : SV_Position; float3 nrm : NORMAL; };
float4 main(PSIn i) : SV_Target {
    return float4(i.nrm.x, i.nrm.y, 77.0 / 255.0, 1.0);
}
"#;

const DRAWS_PER_CL: usize = 44;

fn root_sig_params() -> Vec<D3D12RootParameter1> {
    vec![D3D12RootParameter1 {
        parameter_type: D3D12_ROOT_PARAMETER_TYPE_32BIT_CONSTANTS,
        data: D3D12RootParameter1Union {
            constants: D3D12RootConstants {
                shader_register: 0,
                register_space: 0,
                num_32bit_values: 4,
            },
        },
        shader_visibility: D3D12_SHADER_VISIBILITY_ALL,
    }]
}

fn rt_transition(
    cl: *mut ID3D12GraphicsCommandList,
    rt: &ComPtr<mh_d3d12_raw::vtables::ID3D12Resource>,
    before: u32,
    after: u32,
) {
    let tb = D3D12ResourceBarrier {
        typ: D3D12_RESOURCE_BARRIER_TYPE_TRANSITION,
        flags: D3D12_RESOURCE_BARRIER_FLAG_NONE,
        data: D3D12ResourceBarrierUnion {
            transition: D3D12ResourceTransitionBarrier {
                p_resource: rt.as_ptr() as *mut c_void,
                subresource: D3D12_RESOURCE_BARRIER_ALL_SUBRESOURCES,
                state_before: before,
                state_after: after,
            },
        },
    };
    // SAFETY: `cl` and `rt` are live; states follow the test's explicit chain.
    unsafe { g::wrap_resource_barrier(cl, 1, &tb) };
}

fn assert_disjoint_diag(
    dev: *mut c_void,
    cl0: *mut c_void,
    cl1: *mut c_void,
    label: &str,
) {
    let ranges = mh_emu::debug_scratch_ranges(dev);
    let mut cl_ids: Vec<u64> = ranges.iter().map(|r| r.cl_id).collect();
    cl_ids.sort_unstable();
    cl_ids.dedup();
    assert_eq!(
        cl_ids.len(),
        2,
        "{label}: expected scratch owners for exactly 2 CLs, got {cl_ids:?} ranges={ranges:#?}"
    );
    for (i, a) in ranges.iter().enumerate() {
        for b in ranges.iter().skip(i + 1) {
            if a.cl_id == b.cl_id {
                continue;
            }
            let overlap = a.lo < b.hi && b.lo < a.hi;
            assert!(
                !overlap,
                "{label}: scratch ranges overlap between CLs: a={a:?} b={b:?}"
            );
        }
    }
    let slots0 = mh_emu::debug_upload_slots(cl0);
    let slots1 = mh_emu::debug_upload_slots(cl1);
    assert!(
        !slots0.is_empty() && !slots1.is_empty(),
        "{label}: expected upload slot reservations for both CLs"
    );
    for a in &slots0 {
        for b in &slots1 {
            assert_ne!(
                a.0, b.0,
                "{label}: upload ring slot {} shared between CLs",
                a.0
            );
        }
    }
}

#[test]
fn gpu_v0109_parallel_cl_scratch_and_upload_isolation_debug_layer() {
    let _serial = GPU_SERIAL.lock().unwrap_or_else(|p| p.into_inner());
    let Some(env) = g::setup_env("v0109_parallel_cl", "off", true) else {
        return;
    };
    mh_emu::set_topo_cache_enabled_override(Some(false));
    mh_emu::set_barrier_fusion_override(Some(true));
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
        .compile_hlsl(MS_PARALLEL, "ms_6_5", "main")
        .expect("compile parallel MS");
    let ps_dxil = env
        .dxc
        .compile_hlsl(PS_PARALLEL, "ps_6_5", "main")
        .expect("compile parallel PS");
    let mesh_pso = g::create_mesh_pso(&env.dev2, &host_rs, &ms_dxil, &ps_dxil);

    let rt0 = g::create_texture2d_rt(&env.dev);
    let rt1 = g::create_texture2d_rt(&env.dev);
    let (rtv_heap0, rtv0) = g::create_rtv_heap(&env.dev);
    let (rtv_heap1, rtv1) = g::create_rtv_heap(&env.dev);
    g::create_rtv(&env.dev, &rt0, rtv0);
    g::create_rtv(&env.dev, &rt1, rtv1);
    let _ = (&rtv_heap0, &rtv_heap1);
    // Readback: slot 0 for CL0 RT, slot 1 for CL1 RT.
    let rb = g::create_buffer(
        &env.dev,
        2 * g::READBACK_BYTES,
        mh_d3d12_raw::types::D3D12_HEAP_TYPE_READBACK,
        D3D12_RESOURCE_FLAG_NONE,
        D3D12_RESOURCE_STATE_COPY_DEST,
    );

    let alloc0 = g::create_allocator(&env.dev);
    let alloc1 = g::create_allocator(&env.dev);
    let cl0 = g::create_cl6(&env.dev, &alloc0);
    let cl1 = g::create_cl6(&env.dev, &alloc1);
    let mut fence = {
        let (_a, _c, f) = g::create_cmd_objects(&env.dev);
        f
    };
    let colors: [(u32, u32); 2] = [(200, 40), (40, 200)];
    let rts: [&ComPtr<mh_d3d12_raw::vtables::ID3D12Resource>; 2] = [&rt0, &rt1];
    let rtvs = [rtv0, rtv1];

    let record_pair = |frame: u64,
                       alloc0: &ComPtr<ID3D12CommandAllocator>,
                       alloc1: &ComPtr<ID3D12CommandAllocator>,
                       cl0: &ComPtr<ID3D12GraphicsCommandList6>,
                       cl1: &ComPtr<ID3D12GraphicsCommandList6>| {
        let barrier = Arc::new(Barrier::new(2));
        let mut handles = Vec::new();
        for (idx, (alloc, cl)) in [(alloc0, cl0), (alloc1, cl1)].into_iter().enumerate() {
            let barrier = Arc::clone(&barrier);
            let host_rs = host_rs.as_ptr() as usize;
            let cl_ptr_u = cl.as_ptr() as usize;
            let cl_addr = cl_ptr_u;
            let alloc_ptr_u = alloc.as_ptr() as usize;
            let mesh_pso_u = mesh_pso as usize;
            handles.push(std::thread::spawn(move || {
                let alloc_ptr = alloc_ptr_u as *mut ID3D12CommandAllocator;
                let cl_ptr = cl_ptr_u as *mut ID3D12GraphicsCommandList6;
                let mesh_pso = mesh_pso_u as *mut c_void;
                if frame > 0 {
                    // SAFETY: previous submission completed (external fence).
                    let ar = unsafe { ((*(*alloc_ptr).vtbl).reset)(alloc_ptr) };
                    assert_eq!(ar, 0, "Allocator Reset hr=0x{:08x}", ar as u32);
                    let gcl = cl_ptr as *mut ID3D12GraphicsCommandList;
                    // SAFETY: allocator reset; CL closed.
                    let cr = unsafe {
                        ((*(*gcl).vtbl).reset)(gcl, alloc_ptr as *mut c_void, std::ptr::null_mut())
                    };
                    assert_eq!(cr, 0, "CL Reset hr=0x{:08x}", cr as u32);
                }
                mh_emu::track::on_cmd_reset(cl_addr, 0);
                mh_emu::on_cl_reset(cl_ptr as *mut c_void);
                mh_emu::track::on_cmd_reset(cl_addr, 0);
                let gcl = cl_ptr as *mut ID3D12GraphicsCommandList;
                mh_emu::track::on_cmd_set_root_signature(cl_addr, true, host_rs);
                // SAFETY: CL live; bind host RS + mesh PSO.
                unsafe {
                    ((*(*gcl).vtbl).set_graphics_root_signature)(
                        gcl,
                        host_rs as *mut c_void,
                    );
                    mh_emu::track::on_cmd_set_pso(cl_addr, mesh_pso as usize);
                    ((*(*gcl).vtbl).set_pipeline_state)(gcl, mesh_pso);
                    g::cl_om_set_render_targets(gcl, rtvs[idx]);
                    g::cl_clear_rtv(gcl, rtvs[idx], [0.0, 0.0, 0.0, 0.0]);
                    g::cl_set_viewport_scissor(gcl);
                }
                let (r, gr) = colors[idx];
                for d in 0..DRAWS_PER_CL {
                    // Interleave the two recording threads draw by draw.
                    barrier.wait();
                    // SAFETY: CL live; root constants updated per draw.
                    unsafe {
                        g::set_gfx_consts(
                            gcl,
                            cl_addr,
                            0,
                            &[r, gr, (d & 0xff) as u32, 0],
                            0,
                        );
                    }
                    // SAFETY: CL6 live; cops are real vtable wrappers.
                    let drawn =
                        unsafe { mh_emu::handle_dispatch_mesh(cl_ptr, 1, 1, 1, &cops) };
                    assert!(
                        drawn,
                        "frame {frame} cl {idx} draw {d}: DispatchMesh must be emulated"
                    );
                    barrier.wait();
                }
            }));
        }
        for h in handles {
            h.join().unwrap();
        }
        // Flush both CLs' pending fusion batches and record readbacks into
        // their own readback slot.
        let flush_cl = |cl: &ComPtr<ID3D12GraphicsCommandList6>, idx: usize| {
            let gcl = cl.as_ptr() as *mut ID3D12GraphicsCommandList;
            // SAFETY: CL live.
            unsafe {
                mh_emu::flush_emu_state_if_active(gcl, &cops);
                g::record_rt_copy_to_readback_at(
                    gcl,
                    rts[idx],
                    &rb,
                    (idx as u64) * g::READBACK_BYTES,
                );
                rt_transition(
                    gcl,
                    rts[idx],
                    D3D12_RESOURCE_STATE_COPY_SOURCE,
                    D3D12_RESOURCE_STATE_RENDER_TARGET,
                );
                let hr = ((*(*gcl).vtbl).close)(gcl);
                assert_eq!(hr, 0, "CL Close hr=0x{:08x}", hr as u32);
            }
        };
        flush_cl(cl0, 0);
        flush_cl(cl1, 1);
    };

    for frame in 0..2u64 {
        record_pair(frame, &alloc0, &alloc1, &cl0, &cl1);
        // SAFETY: both CLs live and closed after recording.
        assert_disjoint_diag(
            env.dev.as_ptr() as *mut c_void,
            cl0.as_ptr() as *mut c_void,
            cl1.as_ptr() as *mut c_void,
            &format!("parallel_frame{frame}"),
        );
        let p0 = cl0.as_ptr() as *mut mh_d3d12_raw::vtables::ID3D12CommandList;
        let p1 = cl1.as_ptr() as *mut mh_d3d12_raw::vtables::ID3D12CommandList;
        let lists = if frame == 0 { [p0, p1] } else { [p1, p0] };
        g::submit_lists(&env.queue, &lists);
        g::signal_and_wait(&env.queue, &fence, frame + 1);
        g::assert_debug_clean(&env.debug, &format!("parallel_frame{frame}"));
        for (idx, &(r, gr)) in colors.iter().enumerate() {
            let px = g::readback_pixel_at(&rb, (idx as u64) * g::READBACK_BYTES);
            let got = [px & 0xFF, (px >> 8) & 0xFF, (px >> 16) & 0xFF];
            let exp = [r, gr, 77];
            for c in 0..3 {
                assert!(
                    got[c].abs_diff(exp[c]) <= 1,
                    "frame {frame} cl {idx}: pixel channel {c} got={} expected={} px=0x{px:08x}",
                    got[c],
                    exp[c]
                );
            }
        }
    }
    // Cleanup CL state/owners.
    mh_emu::on_cl_reset(cl0.as_ptr() as *mut c_void);
    mh_emu::on_cl_reset(cl1.as_ptr() as *mut c_void);
    mh_emu::track::on_cmd_destroyed(cl0.as_ptr() as usize);
    mh_emu::track::on_cmd_destroyed(cl1.as_ptr() as usize);
    let _ = &mut fence;
    mh_emu::set_barrier_fusion_override(None);
    eprintln!(
        "gpu_v0109_parallel_cl_scratch_and_upload_isolation ok: cl_draws={}x2 frames=2 order=normal+reversed infoqueue_errors=0 warnings=0",
        DRAWS_PER_CL
    );
    env.teardown();
}
