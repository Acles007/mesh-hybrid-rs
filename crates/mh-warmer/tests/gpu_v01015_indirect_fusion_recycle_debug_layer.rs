//! Real-GPU Debug Layer regression test for hotfix v0.10.15:
//! `ExecuteIndirect(MESH)` multi-command + inline prefix root constants +
//! `pCountBuffer` GPU-side count + repeated CL/items forcing scratch slot
//! reuse, with `BARRIER_FUSION` ON and OFF.
//!
//! Covers a real FAST (compacted) MS (non-blocked), a prefix-argument MS
//! (FAST compacted safely degrades to FALLBACK per command), and a
//! wave-blocked MS (FALLBACK only). Pixel results must be identical between
//! fusion ON/OFF, with zero indirect skips, zero `scratch_clamped`, and Debug
//! Layer 0 errors / 0 warnings.

mod gpu_v01010_common;
mod gpu_v01011_common;
mod gpu_v0108_common;

use core::ffi::c_void;
use core::ptr;
use std::sync::Mutex;

use mh_d3d12_raw::types::D3D12_ROOT_SIGNATURE_FLAG_ALLOW_INPUT_ASSEMBLER_INPUT_LAYOUT;
use mh_d3d12_raw::vtables::{ID3D12CommandList, ID3D12GraphicsCommandList, ID3D12RootSignature};
use mh_d3d12_raw::ComPtr;

use gpu_v01010_common as c;
use gpu_v01011_common as c11;
use gpu_v0108_common as g;
use g::D3D12_RESOURCE_STATE_RENDER_TARGET;

static GPU_SERIAL: Mutex<()> = Mutex::new(());

/// FAST-blocked (wave op) full-quad MS using `p0.z/w` color; geometry winding
/// matches `CullMode=BACK` + `FrontCounterClockwise=0` (clockwise in NDC).
const MS_WAVE_FULLQUAD: &str = r#"
cbuffer Params : register(b0) { uint4 p0; };
struct VSOut { float4 pos : SV_Position; float3 nrm : NORMAL; };
[numthreads(128, 1, 1)]
[outputtopology("triangle")]
void main(uint gtid : SV_GroupThreadID, uint gid : SV_GroupID,
          out vertices VSOut verts[64], out indices uint3 tris[128])
{
    uint lane = WaveReadLaneFirst(gtid);
    SetMeshOutputCounts(4, 2);
    if (gtid < 4u) {
        uint i = gtid & 3u;
        float x = ((i & 1u) == 0u) ? -1.0 : 1.0;
        float y = ((i & 2u) == 0u) ?  1.0 : -1.0;
        VSOut v;
        v.pos = float4(x, y, 0.5, 1.0);
        v.nrm = float3(((p0.z + lane) & 255u) / 255.0, (p0.w & 255u) / 255.0, 0.0);
        verts[gtid] = v;
    }
    if (gtid < 2u) {
        tris[gtid] = ((gtid & 1u) == 0u) ? uint3(0, 1, 2) : uint3(2, 1, 3);
    }
}
"#;

const PS_COLOR_NRM: &str = r#"
struct PSIn { float4 pos : SV_Position; float3 nrm : NORMAL; };
float4 main(PSIn i) : SV_Target {
    return float4(i.nrm.r, i.nrm.g, 77.0 / 255.0, 1.0);
}
"#;

#[allow(clippy::too_many_arguments)]
fn run_case(
    env: &g::GpuEnv,
    host_rs: &ComPtr<ID3D12RootSignature>,
    pso: *mut c_void,
    sig: *mut c_void,
    args: &ComPtr<mh_d3d12_raw::vtables::ID3D12Resource>,
    args_offset: u64,
    count_buf: Option<&ComPtr<mh_d3d12_raw::vtables::ID3D12Resource>>,
    count_offset: u64,
    max_count: u32,
    consts: &[u32],
    cl_iters: u32,
    calls_per_cl: u32,
    label: &str,
) -> Vec<u32> {
    let cops = g::cl_ops();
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

    let mut out = Vec::with_capacity((cl_iters as usize) * 64);
    for cl_iter in 0..cl_iters {
        let (alloc, cl, fence) = g::create_cmd_objects(&env.dev);
        let cl6 = cl.as_ptr();
        let gcl = cl6 as *mut ID3D12GraphicsCommandList;
        let addr = cl6 as usize;
        mh_emu::track::on_cmd_reset(addr, 0);
        g::setup_graphics_rs_and_pso(gcl, addr, host_rs, pso);
        c::clear_rt_and_viewport(gcl, rtv);
        // SAFETY: CL live; root constant layout matches the PSO.
        unsafe { g::set_gfx_consts(gcl, addr, 0, consts, 0) };

        for call in 0..calls_per_cl {
            let skip_before = mh_emu::debug_indirect_skip_count();
            // SAFETY: CL, signature, args/count buffers, and cops wrappers live.
            let emulated = unsafe {
                mh_emu::handle_execute_indirect_mesh(
                    gcl,
                    sig,
                    max_count,
                    args.as_ptr(),
                    args_offset,
                    count_buf.map_or(ptr::null_mut(), |b| b.as_ptr()),
                    count_offset,
                    &cops,
                )
            };
            assert!(
                emulated,
                "{label}: cl{cl_iter} call{call} ExecuteIndirect must be emulated"
            );
            assert_eq!(
                mh_emu::debug_indirect_skip_count(),
                skip_before,
                "{label}: cl{cl_iter} call{call} indirect skip delta must be 0"
            );
        }
        assert_eq!(
            mh_emu::debug_scratch_clamped(),
            0,
            "{label}: cl{cl_iter} scratch_clamped"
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
        assert_eq!(hr, 0, "{label}: cl{cl_iter} Close hr=0x{:08x}", hr as u32);
        let lists = [cl6 as *mut ID3D12CommandList];
        g::submit_lists(&env.queue, &lists);
        g::signal_and_wait(&env.queue, &fence, 1);
        assert_eq!(
            g::device_removed_reason(&env.dev),
            0,
            "{label}: cl{cl_iter} device removed"
        );
        for y in 0..8u64 {
            for x in 0..8u64 {
                let off = y * u64::from(g::READBACK_ROW_PITCH) + x * 4;
                out.push(g::readback_pixel_at(&rb, off));
            }
        }
        mh_emu::on_cl_reset(cl6 as *mut c_void);
        mh_emu::track::on_cmd_destroyed(addr);
        drop(alloc);
        drop(cl);
        drop(fence);
    }
    drop(rb);
    drop(rt);
    out
}

fn assert_snapshot_all(
    pixels: &[u32],
    snapshots: usize,
    exp: [u32; 3],
    label: &str,
) {
    assert_eq!(pixels.len(), snapshots * 64, "{label}: snapshot count");
    for snap in 0..snapshots {
        for i in 0..64usize {
            let px = pixels[snap * 64 + i];
            c::assert_pixel_rgb(px, exp, &format!("{label} snap{snap} px{i}"));
        }
    }
}

fn assert_snapshot_prefix(
    pixels: &[u32],
    snapshots: usize,
    label: &str,
) {
    assert_eq!(pixels.len(), snapshots * 64, "{label}: snapshot count");
    for snap in 0..snapshots {
        for y in 0..8usize {
            for x in 0..8usize {
                let idx = snap * 64 + y * 8 + x;
                let px = pixels[idx];
                let in_tl = x < 2 && y < 2;
                let in_br = x >= 6 && y >= 6;
                if in_tl {
                    c::assert_pixel_rgb(
                        px,
                        [200, 40, 77],
                        &format!("{label} snap{snap} cmd1 TL ({x},{y})"),
                    );
                } else if in_br {
                    c::assert_pixel_rgb(
                        px,
                        [100, 21, 77],
                        &format!("{label} snap{snap} cmd0 BR ({x},{y})"),
                    );
                } else {
                    assert_eq!(
                        px, 0,
                        "{label} snap{snap}: spurious pixel ({x},{y}) px=0x{px:08x}"
                    );
                }
            }
        }
    }
}

#[test]
fn gpu_v01015_indirect_fusion_recycle_debug_layer() {
    let _serial = GPU_SERIAL.lock().unwrap_or_else(|p| p.into_inner());
    let Some(env) = g::setup_env("v01015_indirect_fusion", "off", false) else {
        return;
    };
    std::env::set_var("MESH_HYBRID_PACKED_ATTR", "off");
    std::env::set_var("MESH_HYBRID_AUTO_FAST", "1");
    std::env::set_var("MESH_HYBRID_NO_PSO_CACHE", "1");
    std::env::set_var("MESH_HYBRID_FAST_R16_MODE", "compacted");
    mh_emu::set_topo_cache_enabled_override(Some(false));
    mh_emu::debug_reset_scratch_stats();

    let params = c::one_const_params();
    let blob = g::build_rs_blob(
        &env.d3d,
        &params,
        D3D12_ROOT_SIGNATURE_FLAG_ALLOW_INPUT_ASSEMBLER_INPUT_LAYOUT,
    );
    let host_rs = g::register_host_rs(&env.dev, &blob);

    let ps_dxil = env
        .dxc
        .compile_hlsl(PS_COLOR_NRM, "ps_6_5", "main")
        .expect("compile PS");
    let ms_dyn = env
        .dxc
        .compile_hlsl(c::MS_DYN_COLOR, "ms_6_5", "main")
        .expect("compile dynamic MS");
    let ms_prefix = env
        .dxc
        .compile_hlsl(c11::MS_PREFIX_CMD, "ms_6_5", "main")
        .expect("compile prefix MS");
    let ms_wave = env
        .dxc
        .compile_hlsl(MS_WAVE_FULLQUAD, "ms_6_5", "main")
        .expect("compile wave MS");

    // FAST eligible.
    let pso_dyn = g::create_mesh_pso(&env.dev2, &host_rs, &ms_dyn, &ps_dxil);
    // Prefix signature consumes root constants; FAST compacted prefix path
    // degrades to FALLBACK per command.
    let pso_prefix = g::create_mesh_pso(&env.dev2, &host_rs, &ms_prefix, &ps_dxil);
    // Wave-blocked -> FALLBACK only (validates the v0.10.15 FAST gate end-to-end).
    let pso_wave = g::create_mesh_pso(&env.dev2, &host_rs, &ms_wave, &ps_dxil);

    // Case A: multi-command no-prefix + pCountBuffer GPU-side count.
    let sig_fast = c11::create_mesh_signature_stride(&env.dev, ptr::null_mut(), 16);
    let args_fast = c::create_upload_u32s(
        &env.dev,
        &[2, 1, 1, 0xDEAD_BEEF, 2, 1, 1, 0xCAFE_BABE],
    );
    let count_fast = c::create_upload_u32s(&env.dev, &[2]);

    // Case B: multi-command with inline prefix root constants (stride 32).
    let sig_prefix =
        c11::create_prefix_mesh_signature(&env.dev, host_rs.as_ptr() as *mut c_void);
    let args_prefix = c::create_upload_u32s(
        &env.dev,
        &[
            2, 4, 100, 21, 2, 1, 1, 0xDEAD_BEEF, //
            2, 4, 200, 40, 2, 1, 1, 0xCAFE_BABE,
        ],
    );

    // Case C: wave-blocked MS FALLBACK via no-prefix multi-command.
    let sig_wave = c11::create_mesh_signature_stride(&env.dev, ptr::null_mut(), 12);
    let args_wave = c::create_upload_u32s(&env.dev, &[1, 1, 1, 1, 1, 1]);

    // 17 calls x max_count=2 = 34 items per CL (> fusion batch cap 32) to
    // exercise mid-recording flushes; two sequential CLs force slot reuse.
    let fast_pixels_on = {
        let mut runs = Vec::new();
        for (fusion, tag) in [(true, "fusion-on"), (false, "fusion-off")] {
            mh_emu::set_barrier_fusion_override(Some(fusion));
            mh_emu::debug_reset_scratch_stats();
            let skip_before = mh_emu::debug_indirect_skip_count();

            let fast_px = run_case(
                &env,
                &host_rs,
                pso_dyn,
                sig_fast,
                &args_fast,
                0,
                Some(&count_fast),
                0,
                2,
                &[2, 4, 180, 70],
                2,
                17,
                &format!("{tag}/fast"),
            );
            assert_snapshot_all(&fast_px, 2, [180, 70, 77], &format!("{tag}/fast"));

            let prefix_px = run_case(
                &env,
                &host_rs,
                pso_prefix,
                sig_prefix,
                &args_prefix,
                0,
                None,
                0,
                2,
                &[0, 0, 1, 1],
                2,
                4,
                &format!("{tag}/prefix"),
            );
            assert_snapshot_prefix(&prefix_px, 2, &format!("{tag}/prefix"));

            let wave_px = run_case(
                &env,
                &host_rs,
                pso_wave,
                sig_wave,
                &args_wave,
                0,
                None,
                0,
                2,
                &[4, 4, 180, 70],
                1,
                4,
                &format!("{tag}/wave-fallback"),
            );
            assert_snapshot_all(&wave_px, 1, [180, 70, 77], &format!("{tag}/wave-fallback"));

            assert_eq!(
                mh_emu::debug_indirect_skip_count(),
                skip_before,
                "{tag}: indirect skip delta must be 0"
            );
            assert_eq!(mh_emu::debug_scratch_clamped(), 0, "{tag}: scratch_clamped");
            runs.push((fast_px, prefix_px, wave_px));
        }
        runs
    };

    assert_eq!(
        fast_pixels_on[0].0, fast_pixels_on[1].0,
        "FAST indirect pixels must match between fusion ON/OFF"
    );
    assert_eq!(
        fast_pixels_on[0].1, fast_pixels_on[1].1,
        "prefix indirect pixels must match between fusion ON/OFF"
    );
    assert_eq!(
        fast_pixels_on[0].2, fast_pixels_on[1].2,
        "wave-fallback indirect pixels must match between fusion ON/OFF"
    );

    assert_eq!(mh_emu::debug_scratch_clamped(), 0, "global scratch_clamped");
    g::assert_debug_clean(&env.debug, "v01015_indirect_fusion_recycle");

    drop(args_wave);
    drop(args_prefix);
    drop(count_fast);
    drop(args_fast);
    mh_emu::set_barrier_fusion_override(None);
    mh_emu::set_topo_cache_enabled_override(None);
    mh_emu::debug_reset_scratch_stats();
    std::env::remove_var("MESH_HYBRID_FAST_R16_MODE");
    eprintln!(
        "gpu_v01015_indirect_fusion_recycle ok fusion_on_off=pixel_equal max_count=2 count_buf=1 prefix=1 wave_fallback=1 skip=0 clamped=0 infoqueue_errors=0 warnings=0"
    );
    env.teardown();
}
