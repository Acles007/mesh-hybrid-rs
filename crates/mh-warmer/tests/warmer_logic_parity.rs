//! Unit parity tests mirroring `refs/mesh-hybrid-cpp/tests/cpp/test_warmer_logic.cpp`.

use std::fs;
use std::path::PathBuf;
use std::time::{SystemTime, UNIX_EPOCH};

use mh_abi::crc32_ieee;
use mh_d3d12_raw::types::{
    D3D12RootConstants, D3D12RootParameter1, D3D12RootParameter1Union,
    D3D12_ROOT_PARAMETER_TYPE_32BIT_CONSTANTS, D3D12_ROOT_SIGNATURE_FLAG_ALLOW_STREAM_OUTPUT,
    D3D12_SHADER_VISIBILITY_ALL,
};
use mh_abi::registry::CONVERT_ABI_CURRENT;
use mh_dxil::meta::{
    compute_bundle_crc, MetaFile, VariantMeta, K_DRAW_ARGS_OFFSET, K_META_HEADER_SIZE,
    K_META_MAGIC, K_META_VERSION, K_SCRATCH_CAP, K_TRASH_OFFSET, VARIANT_FLAG_AVAILABLE,
    VARIANT_FLAG_INDEX_ONLY, VARIANT_FLAG_INDEX_R16, VARIANT_FLAG_NAN_SANITIZED,
    VARIANT_FLAG_PACKED_ATTR,
};
use mh_warmer::bundle::{bundle_dir, load_bundle};
use mh_warmer::logic::{
    build_cache_root_candidates, build_failure_json, build_registry_candidates,
    build_registry_failure_json, build_report_json, build_sidecar_dir_candidates,
    clamp_thread_count, discover_bundles, discover_cache_root, discover_registry_path,
    failure_file_name, format_hex16, format_hex32, hash_hex64, is_graphics_stage,
    parse_cli, parse_layout_hash_dir_name, plan_all_jobs, plan_bundle_jobs,
    priority_class_value, priority_name, registry_failure_file_name, run_jobs_parallel,
    stage_name, stage_variant, usage_text, BundleSummary, CliResult, FailureRecord,
    JobOutcome, JobStage, PlannedJob, Priority, ReportFailedEntry, ReportJobEntry,
    SidecarDirKind, WarmerReport, HR_FAIL, HR_FILE_NOT_FOUND,
};

fn svec(xs: &[&str]) -> Vec<String> {
    xs.iter().map(|s| (*s).to_string()).collect()
}

fn temp_dir(tag: &str) -> PathBuf {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let p = std::env::temp_dir().join(format!(
        "mh_warmer_test_{tag}_{}_{}",
        std::process::id(),
        nanos
    ));
    let _ = fs::remove_dir_all(&p);
    fs::create_dir_all(&p).unwrap();
    p
}

#[test]
fn cli_parsing_defaults_aliases_and_errors() {
    let (cr, o, err) = parse_cli(&[]);
    assert_eq!(cr, CliResult::Ok, "{err}");
    assert_eq!(o.threads, 0);
    assert_eq!(o.priority, Priority::Below);
    assert_eq!(o.commit_timeout_ms, 30_000);
    assert!(!o.dry_run && !o.quiet && !o.prepare && !o.staged && !o.emit_sample_rs);

    let (cr, o, err) = parse_cli(&svec(&[
        "--registry", "reg.bin",
        "--cache", "cache/translated",
        "--log-dir", "logs",
        "--failed-dir", "logs/failed",
        "--report", "r.json",
        "--jobs", "7",
        "--priority", "idle",
        "--target-exe", "Game.exe",
        "--shaders-dir", "sh",
        "--rs-dir", "rs",
        "--ps-dir", "ps",
        "--pso-cache", "cache\\pso_cache.bin",
        "--pipeline-lib", "cache\\pipeline_lib.bin",
        "--commit-timeout-ms", "1234",
        "--dry-run", "--quiet", "--staged", "--keep-stage", "--prepare",
    ]));
    assert_eq!(cr, CliResult::Ok, "{err}");
    assert_eq!(o.registry, "reg.bin");
    assert_eq!(o.cache_root, "cache/translated");
    assert_eq!(o.log_dir, "logs");
    assert_eq!(o.failed_dir, "logs/failed");
    assert_eq!(o.report, "r.json");
    assert_eq!(o.threads, 7);
    assert_eq!(o.priority, Priority::Idle);
    assert_eq!(o.exe_name, "Game.exe");
    assert_eq!(o.shaders_dir, "sh");
    assert_eq!(o.rs_dir, "rs");
    assert_eq!(o.ps_dir, "ps");
    assert_eq!(o.pso_cache, "cache\\pso_cache.bin");
    assert_eq!(o.pipeline_lib, "cache\\pipeline_lib.bin");
    assert_eq!(o.commit_timeout_ms, 1234);
    assert!(o.dry_run && o.quiet && o.staged && o.keep_stage && o.prepare);

    let (cr, o, _) = parse_cli(&svec(&["-j", "3", "--emit-sample-rs", "out", "--priority", "normal"]));
    assert_eq!(cr, CliResult::Ok);
    assert_eq!(o.threads, 3);
    assert!(o.emit_sample_rs && o.emit_sample_rs_dir == "out");
    assert_eq!(o.priority, Priority::Normal);

    let (cr, o, _) = parse_cli(&svec(&["--help"]));
    assert_eq!(cr, CliResult::Help);
    assert!(o.help);
    assert!(usage_text().contains("--pso-cache"));
    assert!(usage_text().contains("--pipeline-lib"));
    assert!(usage_text().contains("--target-exe"));
    assert!(usage_text().contains("--jobs"));

    for bad in [
        &["--nope"][..],
        &["--threads"][..],
        &["--threads", "abc"][..],
        &["--threads", "0"][..],
        &["--jobs", "0"][..],
        &["--priority", "high"][..],
        &["--commit-timeout-ms", "-5"][..],
        &["--registry"][..],
        &["--registry", ""][..],
        &["--pso-cache"][..],
        &["--sdk-version", "xyz"][..],
    ] {
        let (cr, _, err) = parse_cli(&svec(bad));
        assert_eq!(cr, CliResult::Error, "expected error for {bad:?}");
        assert!(!err.is_empty());
    }

    assert_eq!(clamp_thread_count(0, 0), 1);
    assert_eq!(clamp_thread_count(0, 16), 16);
    assert_eq!(clamp_thread_count(0, 128), 32);
    assert_eq!(clamp_thread_count(5, 16), 5);
    assert_eq!(clamp_thread_count(100, 16), 32);
    assert_eq!(clamp_thread_count(-3, 8), 8);

    assert_eq!(priority_class_value(Priority::Idle), 0x40);
    assert_eq!(priority_class_value(Priority::Below), 0x4000);
    assert_eq!(priority_class_value(Priority::Normal), 0x20);
    assert_eq!(priority_name(Priority::Idle), "idle");
    assert_eq!(priority_name(Priority::Below), "below");
    assert_eq!(priority_name(Priority::Normal), "normal");
}

#[test]
fn format_and_failure_helpers() {
    assert_eq!(format_hex16(0x0123_4567_89ab_cdef), "0123456789abcdef");
    assert_eq!(format_hex16(0), "0000000000000000");
    assert_eq!(format_hex32(0xdead_beef), "deadbeef");
    assert_eq!(hash_hex64(0xabc), "0x0000000000000abc");
    assert_eq!(
        failure_file_name(42, 0x1122_3344_5566_7788),
        "42_1122334455667788.json"
    );
    assert_eq!(failure_file_name(0, 0), "unknown_0000000000000000.json");
    assert_eq!(
        parse_layout_hash_dir_name("0123456789ABCDEF"),
        Some(0x0123_4567_89ab_cdef)
    );
    assert_eq!(parse_layout_hash_dir_name("0123456789abcde"), None);
    assert_eq!(parse_layout_hash_dir_name("0123456789abcdeg"), None);
    assert_eq!(parse_layout_hash_dir_name("0000000000000000"), Some(0));
}

#[test]
fn discovery_and_5_stage_planning() {
    let tmp = temp_dir("discovery");
    let v11 = mh_abi::dxil_cache_dir(&tmp);
    fs::create_dir_all(v11.join("0000000000000002")).unwrap();
    fs::create_dir_all(v11.join("0000000000000001")).unwrap();
    fs::create_dir_all(v11.join("not_a_hash")).unwrap();
    fs::create_dir_all(v11.join("0000000000000003")).unwrap();
    fs::write(v11.join("archivo.txt"), b"x").unwrap();

    let found = discover_bundles(&tmp.to_string_lossy());
    assert_eq!(found.len(), 4);
    assert_eq!(found[0].dir_name, "0000000000000001");
    assert_eq!(found[1].dir_name, "0000000000000002");
    assert!(found.iter().any(|d| d.dir_name == "not_a_hash" && !d.name_valid));
    assert!(discover_bundles(&tmp.join("missing").to_string_lossy()).is_empty());
    let _ = fs::remove_dir_all(&tmp);

    // Invalid bundle yields no jobs.
    let inv = BundleSummary {
        valid: false,
        fast_available: true,
        fast_cs_size: 10,
        ..BundleSummary::default()
    };
    assert!(plan_bundle_jobs(&inv, 0).is_empty());

    // Complete bundle with AS yields 5 jobs in deterministic order.
    let full = BundleSummary {
        valid: true,
        layout_hash: 0xabc,
        mesh_group_id: 77,
        ms_hash: 1,
        ps_hash: 2,
        as_hash: 4,
        root_sig_hash: 3,
        fast_available: true,
        fast_cs_size: 100,
        fast_vs_size: 200,
        fallback_available: true,
        fallback_cs_size: 300,
        fallback_vs_size: 400,
        as_cs_size: 50,
        ..BundleSummary::default()
    };
    let jobs = plan_bundle_jobs(&full, 5);
    assert_eq!(jobs.len(), 5);
    assert_eq!(jobs[0].stage, JobStage::CsFast);
    assert_eq!(stage_name(jobs[0].stage), "cs_fast");
    assert_eq!(stage_variant(jobs[0].stage), "fast");
    assert_eq!(jobs[1].stage, JobStage::CsFallback);
    assert_eq!(stage_name(jobs[1].stage), "cs_fallback");
    assert_eq!(stage_variant(jobs[1].stage), "fallback");
    assert_eq!(jobs[2].stage, JobStage::AsCs);
    assert_eq!(stage_name(jobs[2].stage), "as_cs");
    assert!(!is_graphics_stage(jobs[2].stage));
    assert_eq!(jobs[3].stage, JobStage::VsFast);
    assert!(is_graphics_stage(jobs[3].stage));
    assert_eq!(jobs[4].stage, JobStage::VsFallback);
    assert!(is_graphics_stage(jobs[4].stage));
    assert_eq!(jobs[0].bundle_index, 5);
    assert_eq!(jobs[0].layout_hash, 0xabc);

    // PlanAllJobs aggregates only valid bundles.
    let bs = [
        BundleSummary::default(),
        BundleSummary {
            valid: true,
            fast_available: true,
            fast_cs_size: 1,
            fast_vs_size: 1,
            ..BundleSummary::default()
        },
        BundleSummary {
            valid: true,
            fallback_available: true,
            fallback_cs_size: 1,
            fallback_vs_size: 1,
            ..BundleSummary::default()
        },
    ];
    let all = plan_all_jobs(&bs);
    assert_eq!(all.len(), 4);
    assert_eq!(all[0].bundle_index, 1);
    assert_eq!(all[2].bundle_index, 2);
}

#[test]
fn tier0_stage_metadata_and_planning() {
    assert_eq!(stage_name(JobStage::VsTier0), "vs_tier0");
    assert_eq!(stage_variant(JobStage::VsTier0), "tier0");
    assert!(is_graphics_stage(JobStage::VsTier0));

    let b = BundleSummary {
        valid: true,
        layout_hash: 0xabc,
        fast_available: true,
        fast_cs_size: 100,
        fast_vs_size: 200,
        fallback_available: true,
        fallback_cs_size: 300,
        fallback_vs_size: 400,
        tier0_vs_size: 50,
        ..BundleSummary::default()
    };
    let jobs = plan_bundle_jobs(&b, 1);
    assert_eq!(jobs.len(), 5);
    let tier0 = jobs
        .iter()
        .find(|j| j.stage == JobStage::VsTier0)
        .expect("tier0 job must be planned");
    assert_eq!(tier0.stage_name(), "vs_tier0");
    assert_eq!(tier0.variant_name(), "tier0");
    assert_eq!(tier0.bundle_index, 1);
    assert_eq!(jobs.last().unwrap().stage, JobStage::VsTier0);
}

#[test]
fn rayon_scheduler_is_deterministic_and_catches_panics() {
    let jobs: Vec<PlannedJob> = (0u64..8)
        .map(|i| PlannedJob {
            bundle_index: i as usize,
            layout_hash: 100 + i,
            mesh_group_id: 0,
            ms_hash: 0,
            ps_hash: 0,
            as_hash: 0,
            root_sig_hash: 0,
            stage: match i % 5 {
                0 => JobStage::CsFast,
                1 => JobStage::CsFallback,
                2 => JobStage::VsFast,
                3 => JobStage::VsFallback,
                _ => JobStage::AsCs,
            },
        })
        .collect();

    let mock = |j: &PlannedJob| {
        let idx = j.layout_hash - 100;
        if idx == 3 {
            JobOutcome {
                ok: false,
                hresult: 0x8007_0057u32 as i32,
                reason: "mock_failed".to_string(),
                ..JobOutcome::default()
            }
        } else {
            JobOutcome {
                ok: true,
                hresult: 0,
                reason: "ok".to_string(),
                ps_source: if idx & 1 != 0 { "sidecar" } else { "none" }.to_string(),
                root_sig_source: "sidecar".to_string(),
                minimal_retry: false,
                time_ms: 0,
            }
        }
    };

    let (r1, _) = run_jobs_parallel(&jobs, 1, mock);
    let (r4, _) = run_jobs_parallel(&jobs, 4, mock);
    assert_eq!(r1.len(), 8);
    assert_eq!(r4.len(), 8);
    for i in 0..8 {
        assert_eq!(r1[i].ok, i != 3);
        assert_eq!(r4[i].ok, i != 3);
        assert_eq!(r1[i].hresult, r4[i].hresult);
        assert_eq!(r1[i].reason, r4[i].reason);
        assert_eq!(r1[i].ps_source, r4[i].ps_source);
        assert_eq!(r1[i].root_sig_source, r4[i].root_sig_source);
    }

    let (rp, _) = run_jobs_parallel(&jobs, 4, |_| -> JobOutcome {
        panic!("boom");
    });
    assert_eq!(rp.len(), 8);
    for o in rp {
        assert!(!o.ok && o.hresult == HR_FAIL && o.reason == "exception");
    }

    let (empty, ms) = run_jobs_parallel(&[], 4, mock);
    assert!(empty.is_empty() && ms == 0);
}

#[test]
fn registry_cache_and_sidecar_discovery() {
    let root = temp_dir("autodisc");
    let exe_dir = root.join("build").join("bin").join("Release");
    let log_dir = root.join("some_logs");
    let reg_path = root.join("build").join("warm_sample").join("reg").join("mesh_registry.bin");
    fs::create_dir_all(&exe_dir).unwrap();
    fs::create_dir_all(reg_path.parent().unwrap()).unwrap();
    fs::write(&reg_path, b"MREG").unwrap();

    let reg_cands = build_registry_candidates(
        &log_dir.to_string_lossy(),
        &exe_dir.to_string_lossy(),
        &root.to_string_lossy(),
    );
    assert!(reg_cands.len() >= 7);
    let (found, exists) = discover_registry_path(&reg_cands);
    assert!(exists);
    assert!(found.eq_ignore_ascii_case(&reg_path.to_string_lossy()));

    let cache_exe = exe_dir.join("cache").join("translated");
    fs::create_dir_all(mh_abi::dxil_cache_dir(&cache_exe).join("0000000000000001")).unwrap();
    let cache_cands = build_cache_root_candidates(&exe_dir.to_string_lossy(), &root.to_string_lossy());
    let (chosen, has_bundles) = discover_cache_root(&cache_cands);
    assert!(has_bundles);
    assert!(chosen.eq_ignore_ascii_case(&cache_exe.to_string_lossy()));

    let rs_cands = build_sidecar_dir_candidates(
        SidecarDirKind::RootSignature,
        &["C:\\custom\\rs".to_string()],
        &reg_path.to_string_lossy(),
        &cache_exe.to_string_lossy(),
        &log_dir.to_string_lossy(),
        &exe_dir.to_string_lossy(),
        &root.to_string_lossy(),
    );
    assert_eq!(rs_cands[0], "C:\\custom\\rs");

    let fname = registry_failure_file_name("C:\\repo\\logs\\mesh_registry.bin", "registry_missing");
    assert!(fname.starts_with("unknown_registry_") && fname.ends_with(".json"));
    assert_eq!(fname.len(), 17 + 16 + 5);
    let rfj = build_registry_failure_json(
        HR_FILE_NOT_FOUND,
        "registry_missing",
        &["C:\\repo\\logs\\mesh_registry.bin".to_string()],
        "C:\\repo\\logs\\mesh_registry.bin",
    );
    assert!(rfj.contains("\"hresult\":\"0x80070002\""));
    assert!(rfj.contains("\"stage\":\"registry\""));
    assert!(rfj.contains("\"layout_hash\":null"));

    let _ = fs::remove_dir_all(&root);
}

#[test]
fn failure_and_report_json_sorted_and_escaped() {
    let fr = FailureRecord {
        layout_hash: 0x0011_2233_4455_6677,
        root_sig_hash: 0x8899_aabb_ccdd_eeff,
        flags: 0x4000,
        mesh_group_id: 1234,
        ms_hash: 0x0102_0304_0506_0708,
        ps_hash: 0x1112_1314_1516_1718,
        as_hash: 0,
        reason: "create_failed \"quoted\"\\line\nnext".to_string(),
        source: "mesh_warmer".to_string(),
        stage: "cs_fast".to_string(),
        variant: "fast".to_string(),
        ps_source: "none".to_string(),
        root_sig_source: "sidecar".to_string(),
        hresult: 0x887A_0005u32 as i32,
    };
    let fj = build_failure_json(&fr);
    assert!(fj.contains("\"hresult\":\"0x887a0005\""));
    assert!(fj.contains("\"hr\":\"0x887a0005\""));
    assert!(fj.contains("\\\"quoted\\\"\\\\line\\nnext"));

    let r = WarmerReport {
        timestamp_utc: "2026-12-20T00:00:00Z".to_string(),
        exe_name: "Game \"X\"\\y\n.exe".to_string(),
        adapter: "MockGPU\t1".to_string(),
        pso_cache_path: "C:\\repo\\cache\\pso_cache.bin".to_string(),
        pso_cache_written: true,
        pso_cache_entries: 5,
        pipeline_lib_path: "C:\\repo\\cache\\pipeline_lib.bin".to_string(),
        pipeline_lib_written: true,
        pipeline_lib_entries: 5,
        pipeline_lib_bytes: 1234,
        failed: vec![ReportFailedEntry {
            mesh_group_id: 99,
            stage: "vs_fallback".to_string(),
            reason: "state \"bad\"".to_string(),
            file: "99_0000000000000001.json".to_string(),
            ..ReportFailedEntry::default()
        }],
        jobs: vec![ReportJobEntry {
            layout_hash: 0xabc,
            mesh_group_id: 99,
            hresult: HR_FAIL,
            time_ms: 7,
            stage: "vs_fallback".to_string(),
            variant: "fallback".to_string(),
            state: "failed".to_string(),
            reason: "state \"bad\"".to_string(),
            minimal_retry: true,
            ..ReportJobEntry::default()
        }],
        ..WarmerReport::default()
    };
    let rj = build_report_json(&r);
    assert!(rj.starts_with("{\"adapter\":"));
    assert!(rj.contains("\"exe_name\":\"Game \\\"X\\\"\\\\y\\n.exe\""));
    assert!(rj.contains("\"adapter\":\"MockGPU\\t1\""));
    assert!(rj.contains("\"pipeline_lib_written\":true"));
    assert!(rj.contains("\"pso_cache_written\":true"));
    let p_commit = rj.find("\"commit_status\"").unwrap();
    let p_dry = rj.find("\"dry_run\"").unwrap();
    let p_exe = rj.find("\"exe_name\"").unwrap();
    let p_fail = rj.find("\"failed\":").unwrap();
    let p_jobs = rj.find("\"jobs\":").unwrap();
    let p_pl = rj.find("\"pipeline_lib_bytes\"").unwrap();
    let p_pc = rj.find("\"pso_cache_entries\"").unwrap();
    let p_threads = rj.find("\"threads\"").unwrap();
    let p_ts = rj.find("\"timestamp_utc\"").unwrap();
    assert!(
        p_commit < p_dry
            && p_dry < p_exe
            && p_exe < p_fail
            && p_fail < p_jobs
            && p_jobs < p_pl
            && p_pl < p_pc
            && p_pc < p_threads
            && p_threads < p_ts
    );
}

#[test]
fn load_bundle_valid_and_rejects_corruption() {
    let root = temp_dir("bundle");
    let layout_hash = 0x1122_3344_5566_7788u64;
    let dir = bundle_dir(&root, layout_hash);
    fs::create_dir_all(&dir).unwrap();

    let fcs = b"FAKE_FAST_CS";
    let fvs = b"FAKE_FAST_VS";
    let bcs = b"FAKE_FB_CS";
    let bvs = b"FAKE_FB_VS";

    // FAST R16 compacted/direct: max_verts=64, max_prims=126, idx_bytes=126*3*2=756,
    // max_groups=1024 (65536/64), idx_region=(1024*756+255)&!255=774144.
    let fast = VariantMeta {
        max_verts: 64,
        max_prims: 126,
        vertex_bytes: 0,
        max_groups: 1024,
        idx_region: (1024 * 756 + 255) & !255,
        draw_args_offset: K_DRAW_ARGS_OFFSET,
        trash_offset: K_TRASH_OFFSET,
        numthreads_x: 128,
        numthreads_y: 1,
        numthreads_z: 1,
        index_size: 2,
        flags: VARIANT_FLAG_AVAILABLE | VARIANT_FLAG_INDEX_ONLY | VARIANT_FLAG_INDEX_R16,
        cs_size: fcs.len() as u32,
        vs_size: fvs.len() as u32,
        cs_crc32: crc32_ieee(fcs),
        vs_crc32: crc32_ieee(fvs),
        reserved: [0, 0],
    };
    let vtx_bytes = 32u32;
    let ib = 126u32 * 12;
    let vb = 64u32 * vtx_bytes;
    let mut g = K_SCRATCH_CAP / (ib + vb);
    let mut reg = (g * ib + 255) & !255;
    while g > 0 && reg + g * vb > K_SCRATCH_CAP {
        g -= 1;
        reg = (g * ib + 255) & !255;
    }
    let fallback = VariantMeta {
        max_verts: 64,
        max_prims: 126,
        vertex_bytes: vtx_bytes,
        max_groups: g,
        idx_region: reg,
        draw_args_offset: K_DRAW_ARGS_OFFSET,
        trash_offset: K_TRASH_OFFSET,
        numthreads_x: 128,
        numthreads_y: 1,
        numthreads_z: 1,
        index_size: 4,
        flags: VARIANT_FLAG_AVAILABLE
            | VARIANT_FLAG_NAN_SANITIZED
            | VARIANT_FLAG_PACKED_ATTR,
        cs_size: bcs.len() as u32,
        vs_size: bvs.len() as u32,
        cs_crc32: crc32_ieee(bcs),
        vs_crc32: crc32_ieee(bvs),
        reserved: [0, 0],
    };
    let mut meta = MetaFile {
        magic: K_META_MAGIC,
        version: K_META_VERSION,
        header_size: K_META_HEADER_SIZE as u16,
        convert_abi: CONVERT_ABI_CURRENT,
        reserved0: 0,
        layout_hash,
        mesh_group_id: 7,
        dxil_ms_hash: 0xAA,
        dxil_ps_hash: 0,
        dxil_as_hash: 0,
        root_sig_hash: 0xBB,
        fast,
        fallback,
        bundle_crc32: 0,
        reserved: [0, 0, 0],
    };
    meta.bundle_crc32 = compute_bundle_crc(&meta, fcs, fvs, bcs, bvs, None);

    fs::write(dir.join("meta.bin"), meta.to_le_bytes()).unwrap();
    fs::write(dir.join("fast_cs.dxil"), fcs).unwrap();
    fs::write(dir.join("fast_vs.dxil"), fvs).unwrap();
    fs::write(dir.join("fallback_cs.dxil"), bcs).unwrap();
    fs::write(dir.join("fallback_vs.dxil"), bvs).unwrap();
    fs::write(
        dir.join("bundle.crc32"),
        format!("{:08x}\n", meta.bundle_crc32),
    )
    .unwrap();

    let loaded = load_bundle(&root, layout_hash).expect("valid bundle should load");
    assert_eq!(loaded.meta.layout_hash, layout_hash);
    assert_eq!(loaded.fast_cs, fcs);
    assert_eq!(loaded.fallback_vs, bvs);

    // Corrupt artifact CRC -> must reject.
    fs::write(dir.join("fast_cs.dxil"), b"FAKE_FAST_CX").unwrap();
    assert!(load_bundle(&root, layout_hash).is_err());

    let _ = fs::remove_dir_all(&root);
}

#[test]
fn parity_compatibility_contract() {
    use mh_warmer::bundle::parity_compatible;
    // Packed effective meta requires packed request; non-packed effective meta
    // (LINE / no compressible attributes) is valid for both requests.
    assert!(parity_compatible(true, true));
    assert!(parity_compatible(true, false));
    assert!(!parity_compatible(false, true));
    assert!(parity_compatible(false, false));
}

#[test]
fn bundle_loader_accepts_legacy_nonpacked_in_packed_dir_and_rejects_packed_in_np() {
    use mh_warmer::bundle::{
        bundle_dir_with_parity, load_bundle_from_dir, load_bundle_with_parity,
    };
    let write_bundle = |dir: &PathBuf, layout: u64, packed: bool, cs: &[u8], vs: &[u8]| {
        fs::create_dir_all(dir).unwrap();
        let max_verts = 64u32;
        let max_prims = 16u32;
        let vertex_bytes = 32u32;
        let cap = u64::from(K_SCRATCH_CAP);
        let ib = u64::from(max_prims) * 12;
        let vb = u64::from(max_verts) * u64::from(vertex_bytes);
        let mut g = cap / (ib + vb);
        let mut reg = (g * ib + 255) & !255;
        while g > 0 && reg + g * vb > cap {
            g -= 1;
            reg = (g * ib + 255) & !255;
        }
        let mut flags = VARIANT_FLAG_AVAILABLE | VARIANT_FLAG_NAN_SANITIZED;
        if packed {
            flags |= VARIANT_FLAG_PACKED_ATTR;
        }
        let mut meta = MetaFile {
            magic: K_META_MAGIC,
            version: K_META_VERSION,
            header_size: K_META_HEADER_SIZE as u16,
            convert_abi: CONVERT_ABI_CURRENT,
            reserved0: 0,
            layout_hash: layout,
            mesh_group_id: 1,
            dxil_ms_hash: 0xAA,
            dxil_ps_hash: 0,
            dxil_as_hash: 0,
            root_sig_hash: 0xBB,
            fast: VariantMeta::default(),
            fallback: VariantMeta {
                max_verts,
                max_prims,
                vertex_bytes,
                max_groups: g as u32,
                idx_region: reg as u32,
                draw_args_offset: K_DRAW_ARGS_OFFSET,
                trash_offset: K_TRASH_OFFSET,
                numthreads_x: 32,
                numthreads_y: 1,
                numthreads_z: 1,
                index_size: 4,
                flags,
                cs_size: cs.len() as u32,
                vs_size: vs.len() as u32,
                cs_crc32: crc32_ieee(cs),
                vs_crc32: crc32_ieee(vs),
                reserved: [0; 2],
            },
            bundle_crc32: 0,
            reserved: [0, 0, 0],
        };
        meta.bundle_crc32 = compute_bundle_crc(&meta, &[], &[], cs, vs, None);
        fs::write(dir.join("fallback_cs.dxil"), cs).unwrap();
        fs::write(dir.join("fallback_vs.dxil"), vs).unwrap();
        fs::write(dir.join("meta.bin"), meta.to_le_bytes()).unwrap();
        fs::write(
            dir.join("bundle.crc32"),
            format!("{:08x}\n", meta.bundle_crc32),
        )
        .unwrap();
    };

    let root = temp_dir("legacy_nonpacked");
    let legacy_layout = 0x0102_0304_0506_0708u64;
    let packed_dir = bundle_dir_with_parity(&root, legacy_layout, true);
    write_bundle(&packed_dir, legacy_layout, false, b"LEG_CS", b"LEG_VS");
    // Legacy `<layout16>` non-packed: valid when packaging is requested, but
    // not the canonical dir for request=false.
    assert!(load_bundle_with_parity(&root, legacy_layout, true).is_ok());
    assert!(load_bundle_with_parity(&root, legacy_layout, false).is_err());
    assert!(load_bundle_from_dir(&packed_dir, legacy_layout, Some(true)).is_ok());

    // Canonical `_np` remains valid for both requests.
    let canonical_layout = 0x1112_1314_1516_1718u64;
    let np_dir = bundle_dir_with_parity(&root, canonical_layout, false);
    write_bundle(&np_dir, canonical_layout, false, b"NP_CS", b"NP_VS");
    assert!(load_bundle_with_parity(&root, canonical_layout, true).is_ok());
    assert!(load_bundle_with_parity(&root, canonical_layout, false).is_ok());
    assert!(load_bundle_from_dir(&np_dir, canonical_layout, Some(false)).is_ok());

    // Packed meta in canonical `<layout16>`: accepted only with request=true.
    let packed_layout = 0x2122_2324_2526_2728u64;
    let packed_canon_dir = bundle_dir_with_parity(&root, packed_layout, true);
    write_bundle(&packed_canon_dir, packed_layout, true, b"PK_CS", b"PK_VS");
    assert!(load_bundle_with_parity(&root, packed_layout, true).is_ok());
    assert!(load_bundle_with_parity(&root, packed_layout, false).is_err());

    // Packed meta placed in `_np` is incoherent and rejected by dir validation.
    let bad_layout = 0x3132_3334_3536_3738u64;
    let bad_np_dir = bundle_dir_with_parity(&root, bad_layout, false);
    write_bundle(&bad_np_dir, bad_layout, true, b"BAD_CS", b"BAD_VS");
    assert!(load_bundle_from_dir(&bad_np_dir, bad_layout, Some(false)).is_err());
    assert!(load_bundle_with_parity(&root, bad_layout, false).is_err());

    // Corrupted artifact CRC still fails closed.
    fs::write(packed_canon_dir.join("fallback_vs.dxil"), b"PK_VX").unwrap();
    assert!(load_bundle_with_parity(&root, packed_layout, true).is_err());
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn discover_bundles_accepts_parity_suffixed_dirs() {
    use mh_warmer::logic::parse_bundle_dir_name;
    assert_eq!(
        parse_bundle_dir_name("0123456789abcdef"),
        Some((0x0123_4567_89ab_cdef, true))
    );
    assert_eq!(
        parse_bundle_dir_name("0123456789abcdef_np"),
        Some((0x0123_4567_89ab_cdef, false))
    );
    assert_eq!(parse_bundle_dir_name("0123456789abcde_np"), None);
    assert_eq!(parse_bundle_dir_name("0123456789abcdeg_np"), None);

    let root = temp_dir("parity_dirs");
    let v11 = mh_abi::dxil_cache_dir(&root);
    fs::create_dir_all(v11.join("0000000000000011")).unwrap();
    fs::create_dir_all(v11.join("0000000000000011_np")).unwrap();
    fs::create_dir_all(v11.join("0000000000000022_np")).unwrap();
    let found = discover_bundles(&root.to_string_lossy());
    assert_eq!(found.len(), 3);
    assert_eq!(found[0].dir_name, "0000000000000011");
    assert!(found[0].name_valid && found[0].packed_attr);
    assert_eq!(found[0].layout_hash, 0x11);
    assert_eq!(found[1].dir_name, "0000000000000011_np");
    assert!(found[1].name_valid && !found[1].packed_attr);
    assert_eq!(found[1].layout_hash, 0x11);
    assert_eq!(found[2].dir_name, "0000000000000022_np");
    assert!(found[2].name_valid && !found[2].packed_attr);
    assert_eq!(found[2].layout_hash, 0x22);

    // A non-packed-only cache root is still discovered.
    let root_np = temp_dir("parity_dirs_np");
    let v11_np = mh_abi::dxil_cache_dir(&root_np);
    fs::create_dir_all(v11_np.join("0000000000000033_np")).unwrap();
    let cands = vec![root_np.to_string_lossy().into_owned()];
    let (picked, has) = discover_cache_root(&cands);
    assert!(has);
    assert_eq!(picked, cands[0]);
    let _ = fs::remove_dir_all(&root);
    let _ = fs::remove_dir_all(&root_np);
}

#[test]
fn rs_flag_normalization_and_sample_rs_and_gfx_state_sanitize() {
    // Pure `gfx_state` FLAGS sanitization does not need D3D12 or a GPU.
    let mut gfx_state = mh_warmer::d3d12::build_default_gfx_state_bytes();
    gfx_state.extend_from_slice(&20u32.to_le_bytes()); // FLAGS subobject type
    gfx_state.extend_from_slice(&0xDEADu32.to_le_bytes()); // unknown bits + bit0
    let sanitized =
        mh_warmer::d3d12::sanitize_gfx_state_flags_bytes(&gfx_state).expect("sanitize flags");
    assert_eq!(sanitized.len(), gfx_state.len());
    let tail = &sanitized[sanitized.len() - 8..];
    assert_eq!(u32::from_le_bytes([tail[0], tail[1], tail[2], tail[3]]), 20);
    assert_eq!(
        u32::from_le_bytes([tail[4], tail[5], tail[6], tail[7]]),
        0xDEADu32 & 0x3
    );
    // Unchanged bytes when no FLAGS subobject exists.
    let no_flags = mh_warmer::d3d12::build_default_gfx_state_bytes();
    assert_eq!(
        mh_warmer::d3d12::sanitize_gfx_state_flags_bytes(&no_flags).expect("sanitize no flags"),
        no_flags
    );

    let Ok(d3d) = mh_d3d12_raw::RealD3D12::load(core::ptr::null_mut()) else {
        eprintln!("skipping rs flag normalization test: System32\\d3d12.dll unavailable");
        return;
    };
    let params = [D3D12RootParameter1 {
        parameter_type: D3D12_ROOT_PARAMETER_TYPE_32BIT_CONSTANTS,
        data: D3D12RootParameter1Union {
            constants: D3D12RootConstants {
                shader_register: 1,
                register_space: 0,
                num_32bit_values: 4,
            },
        },
        shader_visibility: D3D12_SHADER_VISIBILITY_ALL,
    }];
    // Old C++/v0.10.5 gfx sidecar flags: all DENY_* + ALLOW_STREAM_OUTPUT.
    let orig_flags = 0x33Eu32 | D3D12_ROOT_SIGNATURE_FLAG_ALLOW_STREAM_OUTPUT;
    let blob = mh_warmer::d3d12::serialize_rs(&d3d, &params, orig_flags)
        .expect("serialize old-style gfx RS sidecar");
    let normalized = mh_warmer::d3d12::normalize_gfx_root_signature_blob(&d3d, &blob)
        .expect("normalize gfx flags");
    let expected = mh_warmer::d3d12::gfx_root_signature_flags(orig_flags);
    assert_eq!(expected, 0x41, "ALLOW_IA(0x1) | ALLOW_STREAM_OUTPUT(0x40)");
    let got = mh_warmer::d3d12::root_signature_flags_from_blob(&d3d, &normalized)
        .expect("read normalized flags");
    assert_eq!(got, expected);
    assert_eq!(got & 0x33E, 0, "all DENY_* flags cleared");
    // Idempotent.
    let normalized2 = mh_warmer::d3d12::normalize_gfx_root_signature_blob(&d3d, &normalized)
        .expect("normalize idempotent");
    assert_eq!(
        mh_warmer::d3d12::root_signature_flags_from_blob(&d3d, &normalized2).unwrap(),
        expected
    );
    // Generic rewrite with identity leaves flags untouched (compute parity).
    let kept = mh_warmer::d3d12::rewrite_root_signature_flags(&d3d, &blob, |f| f)
        .expect("rewrite identity");
    assert_eq!(
        mh_warmer::d3d12::root_signature_flags_from_blob(&d3d, &kept).unwrap(),
        orig_flags
    );

    // emit_sample_root_signatures uses new GFX flags, compute keeps heap/0.
    let root = temp_dir("sample_rs");
    mh_warmer::d3d12::emit_sample_root_signatures(&root).expect("emit sample rs");
    let rs_dir = root.join("rs");
    let mut seen_orig = false;
    let mut seen_gfx = false;
    let mut seen_comp = false;
    for ent in fs::read_dir(&rs_dir).unwrap() {
        let p = ent.unwrap().path();
        let name = p.file_name().unwrap().to_string_lossy().to_string();
        let bytes = fs::read(&p).unwrap();
        let flags = mh_warmer::d3d12::root_signature_flags_from_blob(&d3d, &bytes)
            .unwrap_or_else(|e| panic!("flags {name}: {e}"));
        if name.ends_with(".orig.bin") {
            assert_eq!(flags, 0, "orig flags unchanged");
            seen_orig = true;
        } else if name.ends_with(".gfx.bin") {
            assert_eq!(flags, 0x1, "sample gfx flags must be ALLOW_IA only");
            seen_gfx = true;
        } else if name.ends_with(".compute.bin") {
            assert_eq!(flags, 0, "sample compute flags unchanged (heap/0)");
            seen_comp = true;
        }
    }
    assert!(seen_orig && seen_gfx && seen_comp);
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn warmer_and_runtime_share_dxil_codegen_cache_subdir() {
    use mh_warmer::bundle::bundle_dir_with_parity;
    let root = temp_dir("shared_dxil_rev");
    let layout = 0x0123_4567_89ab_cdefu64;
    assert_eq!(mh_abi::dxil_cache_dir_name(), mh_abi::DXIL_CODEGEN_REV);
    assert_eq!(mh_abi::dxil_cache_dir_name(), "v11_cg12");
    assert_eq!(CONVERT_ABI_CURRENT, 11, "binary ABI stays 11");
    let base = mh_abi::dxil_cache_dir(&root);
    assert_eq!(base.file_name().unwrap(), mh_abi::dxil_cache_dir_name());
    let packed = base.join(format!("{layout:016x}"));
    let np = base.join(format!("{layout:016x}_np"));
    assert_eq!(bundle_dir_with_parity(&root, layout, true), packed);
    assert_eq!(bundle_dir_with_parity(&root, layout, false), np);
    assert_eq!(mh_warmer::bundle::bundle_dir(&root, layout), packed);
    assert_eq!(mh_emu::cache::bundle_dir_for_parity(&root, layout, true), packed);
    assert_eq!(mh_emu::cache::bundle_dir_for_parity(&root, layout, false), np);
    assert_ne!(packed, np);
    let _ = fs::remove_dir_all(&root);
}
