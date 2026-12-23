//! Real-GPU Debug Layer regression tests for hotfix v0.10.7 (Bloque 3):
//! root signature state isolation between emulation (`compactor_rs` /
//! trimmed `emu_cs_rs`/`emu_gfx_rs`) and host `SetComputeRoot*`/
//! `SetGraphicsRoot*` calls on indices 4/5/7 without a preceding
//! `Set*RootSignature`.
//!
//! Scenario 1 (Test 1): 8 root params mixing Descriptor Tables, CBVs and
//! 32-bit Root Constants with PIXEL/VERTEX visibility; mesh shader with
//! `need_compact=true` runs the 3-pass compactor under TopologyCache auto.
//! After `DispatchMesh`, the host calls `SetComputeRoot*(4/5/7)` and
//! `SetGraphicsRoot*(4/5/7)` (with the hook restore functions) plus
//! `Dispatch`, `DrawInstanced` and `ExecuteIndirect(DRAW)`.
//!
//! Scenario 2 (Test 2): host root signature of 61 DWORDs (in the 56-64 range)
//! whose trimmed compute variant has only 3 user params (+4 aux = 7 total), so
//! host index 7 would overrun the trimmed table without restoration. Runs with
//! TopologyCache auto (direct FAST into persistent IB, no compactor).

mod gpu_block3_common;

use core::ptr;
use std::fs;
use std::path::PathBuf;
use std::sync::Mutex;
use std::time::{SystemTime, UNIX_EPOCH};

use mh_d3d12_raw::{DxcSession, RealD3D12};
use mh_warmer::d3d12::{create_hidden_device, DebugState};
use mh_warmer::logic::WarmerOptions;

use gpu_block3_common::{
    create_queue, run_scenario, setup_common_env, ScenarioKind,
};

/// Serializes GPU tests in this binary (global `mh-emu` paths/env are process-wide).
static GPU_SERIAL: Mutex<()> = Mutex::new(());

fn temp_dir(tag: &str) -> PathBuf {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let p = std::env::temp_dir().join(format!(
        "mh_warmer_block3_rs_{tag}_{}_{}",
        std::process::id(),
        nanos
    ));
    let _ = fs::remove_dir_all(&p);
    fs::create_dir_all(&p).expect("create temp dir");
    p
}

#[test]
fn gpu_block3_root_sig_isolation_topo_auto_debug_layer() {
    let _serial = GPU_SERIAL.lock().unwrap_or_else(|p| p.into_inner());
    let Ok(dxc) = DxcSession::discover() else {
        eprintln!("skipping gpu_block3 test: dxcompiler.dll unavailable");
        return;
    };
    let Ok(d3d) = RealD3D12::load(ptr::null_mut()) else {
        eprintln!("skipping gpu_block3 test: d3d12.dll unavailable");
        return;
    };
    let root = temp_dir("auto");
    let log_dir = root.join("logs");
    let cache_root = root.join("cache").join("translated");
    setup_common_env(&cache_root, &log_dir, "auto");

    mh_emu::set_root_sig_api(
        d3d.serialize_versioned_root_signature,
        d3d.create_versioned_rs_deserializer,
    );
    mh_emu::init(log_dir.clone(), log_dir.clone(), log_dir.clone());

    let debug_opts = WarmerOptions {
        d3d12_debug: true,
        ..Default::default()
    };
    let debug = DebugState::new(true);
    let dev = match create_hidden_device(&d3d, &debug_opts, &debug) {
        Ok(d) => d,
        Err(e) => {
            eprintln!("skipping gpu_block3 test: debug device unavailable: {e}");
            let _ = fs::remove_dir_all(&root);
            return;
        }
    };
    if !debug.has_info_queue() {
        eprintln!(
            "skipping gpu_block3 test: Debug Layer/InfoQueue unavailable ({})",
            debug.status()
        );
        let _ = fs::remove_dir_all(&root);
        return;
    }
    // SAFETY: `dev` is a live ID3D12Device.
    unsafe { mh_emu::on_device_created(dev.as_ptr()) };
    assert_eq!(debug.counters().0, 0);
    let queue = create_queue(&dev);

    // Test 1: small RS + compactor_rs (TopologyCache auto, need_compact=true).
    run_scenario(
        &d3d,
        &dxc,
        &dev,
        &queue,
        &debug,
        &log_dir,
        ScenarioKind::SmallCompactor,
        true,
        true,
    );

    // Test 2 (auto): 61-DWORD host RS, trimmed emu_cs_rs/emu_gfx_rs variants.
    run_scenario(
        &d3d,
        &dxc,
        &dev,
        &queue,
        &debug,
        &log_dir,
        ScenarioKind::BigTrimmed,
        true,
        false,
    );

    eprintln!(
        "gpu_block3_root_sig_isolation_topo_auto ok: infoqueue_errors=0 warnings=0"
    );
    drop(queue);
    drop(dev);
    let _ = fs::remove_dir_all(&root);
}
