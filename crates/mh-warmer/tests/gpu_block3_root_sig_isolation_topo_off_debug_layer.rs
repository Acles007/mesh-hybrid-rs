#![allow(dead_code)]

//! Real-GPU Debug Layer regression test for hotfix v0.10.7 (Bloque 3, Test 2
//! TOPO off variant): runs the big 61-DWORD host root signature flow with
//! `MESH_HYBRID_TOPO_CACHE=0`, so `DispatchMesh` takes the generic FAST path
//! with the trimmed `emu_cs_rs`/`emu_gfx_rs` variants and the host
//! `SetComputeRoot*`/`SetGraphicsRoot*` indices 4/5/7 must never touch the
//! trimmed tables after `restore_host_*_state_if_dirty`.
//!
//! Separate integration-test binary because `topo_cache_enabled()` caches the
//! environment variable in a process-wide `OnceLock`.

mod gpu_block3_common;

use core::ptr;
use std::fs;
use std::path::PathBuf;
use std::time::{SystemTime, UNIX_EPOCH};

use mh_d3d12_raw::{DxcSession, RealD3D12};
use mh_warmer::d3d12::{create_hidden_device, DebugState};
use mh_warmer::logic::WarmerOptions;

use gpu_block3_common::{create_queue, run_scenario, setup_common_env, ScenarioKind};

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
fn gpu_block3_root_sig_isolation_topo_off_debug_layer() {
    let Ok(dxc) = DxcSession::discover() else {
        eprintln!("skipping gpu_block3 topo_off test: dxcompiler.dll unavailable");
        return;
    };
    let Ok(d3d) = RealD3D12::load(ptr::null_mut()) else {
        eprintln!("skipping gpu_block3 topo_off test: d3d12.dll unavailable");
        return;
    };
    let root = temp_dir("off");
    let log_dir = root.join("logs");
    let cache_root = root.join("cache").join("translated");
    setup_common_env(&cache_root, &log_dir, "off");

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
            eprintln!("skipping gpu_block3 topo_off test: debug device unavailable: {e}");
            let _ = fs::remove_dir_all(&root);
            return;
        }
    };
    if !debug.has_info_queue() {
        eprintln!(
            "skipping gpu_block3 topo_off test: Debug Layer/InfoQueue unavailable ({})",
            debug.status()
        );
        let _ = fs::remove_dir_all(&root);
        return;
    }
    // SAFETY: `dev` is a live ID3D12Device.
    unsafe { mh_emu::on_device_created(dev.as_ptr()) };
    let queue = create_queue(&dev);

    // Test 2 (TOPO off): generic FAST path with trimmed emu variants.
    run_scenario(
        &d3d,
        &dxc,
        &dev,
        &queue,
        &debug,
        &log_dir,
        ScenarioKind::BigTrimmed,
        false,
        false,
    );

    eprintln!("gpu_block3_root_sig_isolation_topo_off ok: infoqueue_errors=0 warnings=0");
    drop(queue);
    drop(dev);
    let _ = fs::remove_dir_all(&root);
}
