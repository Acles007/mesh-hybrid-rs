//! Real-GPU Debug Layer regression test for hotfix v0.10.16:
//! FALLBACK VS/PS signature linkage.
//!
//! DXC packs the VS emitted by `gen_vs` into registers that can differ from
//! the PS input signature (ISG1): e.g. a scalar `TEXCOORD9` lands in `r4.w`
//! whereas the PS expects it in `r6.w`. Before the fix, `handle_create_mesh_
//! pipeline_state` failed `GfxFallback` creation with E_INVALIDARG (Debug
//! Layer id=660 "input signature mismatch"). The converter now realigns the
//! VS output signature metadata (`mh_dxil::align_vs_output_signature`) and
//! reassembles before persisting/using the fallback VS.
//!
//! The test forces a valid "in-order" PS input metadata layout (TEXCOORD4 r5,
//! TEXCOORD3 r6.xyz, TEXCOORD9 r6.w, TEXCOORD7 r7, TEXCOORD1 r4.xyz) that DXC
//! does not produce for the VS output, creates the mesh PSO and renders a quad
//! whose RGB comes from the sensitive attributes (TEXCOORD4.x, TEXCOORD9,
//! TEXCOORD7.y). Asserts: PSO creation OK + 0 Debug Layer errors/warnings,
//! exact pixels, emulated=true reason="none", scratch_clamped=0 and 0/0 at the
//! end.

mod gpu_v01010_common;
mod gpu_v0108_common;

use core::ffi::c_void;
use std::collections::HashMap;
use std::sync::Mutex;

use mh_d3d12_raw::types::D3D12_ROOT_SIGNATURE_FLAG_ALLOW_INPUT_ASSEMBLER_INPUT_LAYOUT;
use mh_d3d12_raw::vtables::{ID3D12CommandList, ID3D12GraphicsCommandList};

use gpu_v01010_common as c;
use gpu_v0108_common as g;
use g::D3D12_RESOURCE_STATE_RENDER_TARGET;

static GPU_SERIAL: Mutex<()> = Mutex::new(());

const MS_WAVE_FULLQUAD: &str = r#"
struct VSOut {
    float4 pos : SV_Position;
    float4 c0 : COLOR0;
    float4 c1 : COLOR1;
    float4 t0 : TEXCOORD0;
    float3 t1 : TEXCOORD1;
    float4 t4 : TEXCOORD4;
    float3 t3 : TEXCOORD3;
    float  t9 : TEXCOORD9;
    float2 t7 : TEXCOORD7;
    float4 t10 : TEXCOORD10;
};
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
        v.c0 = float4(11.0 / 255.0, 0.0, 0.0, 0.0);
        v.c1 = float4(22.0 / 255.0, 0.0, 0.0, 0.0);
        v.t0 = float4(33.0 / 255.0, 0.0, 0.0, 0.0);
        v.t1 = float3(44.0 / 255.0, 0.0, 0.0);
        v.t4 = float4(55.0 / 255.0, 0.0, 0.0, 0.0);
        v.t3 = float3(66.0 / 255.0, 0.0, 0.0);
        v.t9 = (77.0 + float(lane)) / 255.0;
        v.t7 = float2(88.0 / 255.0, 99.0 / 255.0);
        v.t10 = float4(111.0 / 255.0, 0.0, 0.0, 0.0);
        verts[gtid] = v;
    }
    if (gtid < 2u) {
        tris[gtid] = ((gtid & 1u) == 0u) ? uint3(0, 1, 2) : uint3(2, 1, 3);
    }
}
"#;

const PS_LINKAGE: &str = r#"
struct PSIn {
    float4 pos : SV_Position;
    float4 c0 : COLOR0;
    float4 c1 : COLOR1;
    float4 t0 : TEXCOORD0;
    float3 t1 : TEXCOORD1;
    float4 t4 : TEXCOORD4;
    float3 t3 : TEXCOORD3;
    float  t9 : TEXCOORD9;
    float2 t7 : TEXCOORD7;
    float4 t10 : TEXCOORD10;
};
float4 main(PSIn i) : SV_Target {
    return float4(i.t4.x, i.t9, i.t7.y, 1.0);
}
"#;

/// Rewrites the `start_row`/`start_col` (fields 8/9) of the PS input signature
/// element matching `(name, sem_idx)` in the disassembled LL text.
fn force_ps_input_reg(
    ll: &str,
    name: &str,
    sem_idx: i64,
    start_row: i64,
    start_col: i64,
) -> String {
    let mut sem_vals: HashMap<i64, i64> = HashMap::new();
    for ln in ll.lines() {
        let Some((id, body)) = ln.strip_prefix('!').and_then(|r| r.split_once(" = ")) else {
            continue;
        };
        let Ok(id) = id.trim().parse::<i64>() else {
            continue;
        };
        let Some(inner) = body
            .trim()
            .strip_prefix("!{")
            .and_then(|x| x.strip_suffix('}'))
        else {
            continue;
        };
        let items: Vec<&str> = inner.split(',').map(|x| x.trim()).collect();
        if items.len() == 1 {
            if let Some(v) = items[0].strip_prefix("i32 ") {
                if let Ok(v) = v.trim().parse::<i64>() {
                    sem_vals.insert(id, v);
                }
            }
        }
    }
    let mut replaced_count = 0usize;
    let mut lines_out: Vec<String> = Vec::new();
    for ln in ll.split('\n') {
        let (content, has_cr) = match ln.strip_suffix('\r') {
            Some(c) => (c, true),
            None => (ln, false),
        };
        let mut new_line = content.to_string();
        if let Some(after_bang) = content.strip_prefix('!') {
            if let Some((idpart, body)) = after_bang.split_once(" = ") {
                if let Some(inner) = body
                    .trim()
                    .strip_prefix("!{")
                    .and_then(|x| x.strip_suffix('}'))
                {
                    let mut items: Vec<String> =
                        inner.split(',').map(|x| x.trim().to_string()).collect();
                    if items.len() >= 10 && items[1] == format!("!\"{name}\"") {
                        let sem_match = items[4]
                            .strip_prefix('!')
                            .and_then(|r| r.parse::<i64>().ok())
                            .and_then(|r| sem_vals.get(&r).copied())
                            == Some(sem_idx);
                        if sem_match {
                            items[8] = format!("i32 {start_row}");
                            items[9] = format!("i8 {start_col}");
                            new_line = format!("!{} = !{{{}}}", idpart, items.join(", "));
                            replaced_count += 1;
                        }
                    }
                }
            }
        }
        if has_cr {
            new_line.push('\r');
        }
        lines_out.push(new_line);
    }
    assert_eq!(
        replaced_count, 1,
        "expected exactly one PS signature element for {name}{sem_idx}"
    );
    lines_out.join("\n")
}

#[test]
fn gpu_v01016_fallback_pso_linkage_debug_layer() {
    let _serial = GPU_SERIAL.lock().unwrap_or_else(|p| p.into_inner());
    let Some(env) = g::setup_env("v01016_fb_pso_link", "off", false) else {
        return;
    };
    std::env::set_var("MESH_HYBRID_PACKED_ATTR", "off");
    std::env::set_var("MESH_HYBRID_AUTO_FAST", "1");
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
        .compile_hlsl(MS_WAVE_FULLQUAD, "ms_6_5", "main")
        .expect("compile wave-blocked MS");

    // Verify the MS really is on the FALLBACK-only path.
    let ms_ll = mh_dxil::ir::disassemble_dxbc_to_ll(&ms_dxil).expect("disassemble MS");
    match mh_dxil::vs_mode_blocker(&ms_ll) {
        Ok(Some(reason)) => assert!(
            reason.contains("wave") || reason.contains("barrier"),
            "unexpected blocker reason: {reason}"
        ),
        other => panic!("expected wave blocker, got {other:?}"),
    }

    let ps_raw = env
        .dxc
        .compile_hlsl(PS_LINKAGE, "ps_6_5", "main")
        .expect("compile PS");
    let ps_ll = mh_dxil::ir::disassemble_dxbc_to_ll(&ps_raw).expect("disassemble PS");
    // Force the in-order layout DXC does not emit for the generated VS:
    // TEXCOORD1 r4.xyz, TEXCOORD4 r5, TEXCOORD3 r6.xyz, TEXCOORD9 r6.w,
    // TEXCOORD7 r7.xy (no overlaps).
    let ps_ll = force_ps_input_reg(&ps_ll, "TEXCOORD", 9, 6, 3);
    let ps_dxil = env
        .dxc
        .assemble_and_validate(&ps_ll)
        .expect("reassemble rewritten PS");
    let ps_check_ll = mh_dxil::ir::disassemble_dxbc_to_ll(&ps_dxil).expect("disasm rewritten PS");
    let psi = mh_dxil::ir::parse_ps_inputs(&ps_check_ll).expect("parse rewritten PS inputs");
    let t9 = psi
        .iter()
        .find(|e| e.name.eq_ignore_ascii_case("TEXCOORD") && e.sem_idx == [9])
        .expect("TEXCOORD9 input present");
    assert_eq!(
        (t9.start_row, t9.start_col),
        (6, 3),
        "rewritten PS TEXCOORD9 must live at r6.w"
    );
    for (name, sem, sr, sc, cols) in [
        ("TEXCOORD", 1, 4, 0, 3),
        ("TEXCOORD", 4, 5, 0, 4),
        ("TEXCOORD", 3, 6, 0, 3),
        ("TEXCOORD", 7, 7, 0, 2),
    ] {
        let e = psi
            .iter()
            .find(|e| e.name.eq_ignore_ascii_case(name) && e.sem_idx == [sem])
            .unwrap_or_else(|| panic!("{name}{sem} input present"));
        assert_eq!(
            (e.start_row, e.start_col, e.cols),
            (sr, sc, cols),
            "{name}{sem} register layout"
        );
    }

    // Create the mesh PSO and verify Debug Layer is clean around creation
    // (no id=660 linkage failure on the eagerly created GfxFallback PSO).
    let (e0, w0, _) = env.debug.counters();
    let mesh_pso = g::create_mesh_pso(&env.dev2, &host_rs, &ms_dxil, &ps_dxil);
    let create_msgs =
        env.debug
            .capture_debug_messages(Some("v01016_fb_pso_link/create"), true);
    let (e1, w1, _) = env.debug.counters();
    assert!(
        create_msgs.is_empty(),
        "PSO creation emitted Debug Layer messages: {create_msgs:#?}"
    );
    assert_eq!(
        (e1 - e0, w1 - w0),
        (0, 0),
        "PSO creation Debug Layer errors/warnings must be 0/0"
    );
    assert!(
        !create_msgs.iter().any(|m| m.contains("660")),
        "unexpected linkage id=660: {create_msgs:#?}"
    );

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
    // SAFETY: CL live; root constants match the PSO root signature.
    unsafe { g::set_gfx_consts(gcl, addr, 0, &[0, 0, 0, 0], 0) };

    // SAFETY: CL6 + cops wrappers live.
    let (emulated, reason) = unsafe { mh_emu::handle_dispatch_mesh_reason(cl6, 1, 1, 1, &cops) };
    assert!(
        emulated,
        "wave-blocked FALLBACK mesh must be emulated (reason={reason})"
    );
    assert_eq!(reason, "none", "emulated reason must be none");
    assert_eq!(
        mh_emu::debug_scratch_clamped(),
        0,
        "no scratch_clamped expected"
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
    assert_eq!(hr, 0, "v01016 fb linkage Close hr=0x{:08x}", hr as u32);
    let lists = [cl6 as *mut ID3D12CommandList];
    g::submit_lists(&env.queue, &lists);
    g::signal_and_wait(&env.queue, &fence, 1);
    assert_eq!(g::device_removed_reason(&env.dev), 0, "device removed");

    for y in 0..8u64 {
        for x in 0..8u64 {
            // Full-screen quad (depth disabled) must cover every pixel with
            // values from TEXCOORD4.x / TEXCOORD9 / TEXCOORD7.y.
            let off = y * u64::from(g::READBACK_ROW_PITCH) + x * 4;
            let px = g::readback_pixel_at(&rb, off);
            c::assert_pixel_rgb(
                px,
                [55, 77, 99],
                &format!("v01016 fallback linkage pixel ({x},{y})"),
            );
        }
    }
    g::assert_debug_clean(&env.debug, "v01016_fallback_pso_linkage");

    mh_emu::on_cl_reset(cl6 as *mut c_void);
    mh_emu::track::on_cmd_destroyed(addr);
    drop(alloc);
    drop(cl);
    drop(fence);
    drop(rb);
    drop(rt);
    mh_emu::set_barrier_fusion_override(None);
    mh_emu::set_topo_cache_enabled_override(None);
    mh_emu::debug_reset_scratch_stats();
    eprintln!(
        "gpu_v01016_fallback_pso_linkage ok pixels=[55,77,99] emulated=1 reason=none pso_create_msgs=0 clamped=0 infoqueue_errors=0 warnings=0"
    );
    env.teardown();
}
