//! Offline parallel PSO warmer CLI (`mesh_warmer.exe`).

use std::fs;
use std::path::Path;
use std::process::ExitCode;
use std::time::Instant;

use mh_abi::pipeline_lib::default_pipeline_lib_path;
use mh_abi::pso_cache::default_pso_cache_path;
use mh_abi::registry::{MregFlags, RegistryTable, CONVERT_ABI_CURRENT};
use mh_abi::sha256_u64;
use mh_dxil::meta::{tier0_vs_meta, VARIANT_FLAG_AVAILABLE};
use mh_warmer::agility::{configure_agility_sdk_exports, get_agility_sdk_status};
use mh_warmer::bundle::{load_bundle_from_dir, read_meta_raw, LoadedBundle};
use mh_warmer::d3d12::{
    emit_sample_root_signatures, run_d3d12_debug_smoke, run_d3d12_warm,
};
use mh_warmer::logic::{
    build_cache_root_candidates, build_failure_json, build_registry_candidates,
    build_registry_failure_json, build_report_json, build_sidecar_dir_candidates,
    clamp_thread_count, discover_bundles, discover_cache_root, discover_registry_path,
    failure_file_name, file_name_of_path, is_graphics_stage, join_path, parse_cli, plan_all_jobs,
    priority_class_value, priority_name, registry_failure_file_name,
    should_enable_d3d12_debug, stage_name, stage_variant, usage_text, utc_timestamp_iso8601,
    BundleSummary, CliResult, FailureRecord, JobOutcome, JobStage, Priority, ReportFailedEntry,
    ReportJobEntry, SidecarDirKind, WarmerOptions, WarmerReport, HR_FAIL, HR_FILE_NOT_FOUND,
};
use mh_warmer::staging::{resolve_default_exe_dir, run_staged_child, same_exe_name};
use rayon::prelude::*;
use std::io::Write as _;
use windows_sys::Win32::Foundation::GetLastError;
use windows_sys::Win32::System::Threading::{GetCurrentProcess, SetPriorityClass};

fn env_var(name: &str) -> String {
    std::env::var(name).unwrap_or_default()
}

fn env_flag(name: &str) -> bool {
    std::env::var(name)
        .map(|v| !v.is_empty() && v != "0")
        .unwrap_or(false)
}

fn write_file_bytes(path: &Path, data: &[u8]) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        if !parent.as_os_str().is_empty() {
            fs::create_dir_all(parent).map_err(|e| e.to_string())?;
        }
    }
    fs::write(path, data).map_err(|e| e.to_string())
}

fn find_sidecar_by_hash(dirs: &[String], hash64: u64, suffix: &str) -> Option<Vec<u8>> {
    if hash64 == 0 {
        return None;
    }
    for dir in dirs {
        let Ok(rd) = fs::read_dir(dir) else {
            continue;
        };
        let mut files: Vec<_> = rd
            .flatten()
            .filter_map(|e| {
                let ft = e.file_type().ok()?;
                if !ft.is_file() {
                    return None;
                }
                let lower = e.file_name().to_string_lossy().to_ascii_lowercase();
                lower.ends_with(suffix).then_some(e.path())
            })
            .collect();
        files.sort();
        for f in files {
            if let Ok(bytes) = fs::read(&f) {
                if !bytes.is_empty() && sha256_u64(&bytes) == hash64 {
                    return Some(bytes);
                }
            }
        }
    }
    None
}

fn write_failure_record(
    failed_dir: &str,
    shader_dirs: &[String],
    ps_dirs: &[String],
    rec: &FailureRecord,
    stage_bytecode: Option<&[u8]>,
    is_gfx: bool,
) {
    let fname = failure_file_name(rec.mesh_group_id, rec.ms_hash);
    let path = Path::new(failed_dir).join(&fname);
    let json = build_failure_json(rec);
    let _ = write_file_bytes(&path, json.as_bytes());
    if env_flag("MESH_HYBRID_DUMP") {
        let stem = path.with_extension("");
        if let Some(b) = find_sidecar_by_hash(shader_dirs, rec.ms_hash, ".ms.dxil") {
            let _ = write_file_bytes(&stem.with_extension("ms.dxil"), &b);
        }
        if let Some(b) = find_sidecar_by_hash(ps_dirs, rec.ps_hash, ".ps.dxil") {
            let _ = write_file_bytes(&stem.with_extension("ps.dxil"), &b);
        }
        if let Some(b) = find_sidecar_by_hash(shader_dirs, rec.as_hash, ".as.dxil") {
            let _ = write_file_bytes(&stem.with_extension("as.dxil"), &b);
        }
        if let Some(bc) = stage_bytecode {
            if !bc.is_empty() {
                let ext = if is_gfx { "vs.dxil" } else { "cs.dxil" };
                let _ = write_file_bytes(&stem.with_extension(ext), bc);
            }
        }
    }
}

fn apply_process_priority(p: Priority, report: &mut WarmerReport, quiet: bool) {
    let cls = priority_class_value(p);
    // SAFETY: `GetCurrentProcess()` returns the pseudo-handle for this process; `cls` is a valid Win32 priority class.
    let ok = unsafe { SetPriorityClass(GetCurrentProcess(), cls) };
    if ok != 0 {
        report.priority_applied = true;
        report.priority_error.clear();
    } else {
        // SAFETY: `GetLastError` reads thread-local last Win32 error code.
        let e = unsafe { GetLastError() };
        report.priority_applied = false;
        report.priority_error = format!("SetPriorityClass failed (error {e})");
        if !quiet {
            eprintln!("mesh_warmer: {}", report.priority_error);
        }
    }
}

fn base_flags_for_job(table: &RegistryTable, job: &mh_warmer::logic::PlannedJob, a: &LoadedBundle) -> u32 {
    let r = table.resolve(job.layout_hash);
    if r.found {
        if let Some(e) = r.entry {
            return e.classify.flags;
        }
    }
    match job.stage {
        JobStage::CsFast | JobStage::VsFast | JobStage::VsTier0 => a.meta.fast.flags,
        _ => a.meta.fallback.flags,
    }
}

fn print_summary(r: &WarmerReport, report_path: &str, quiet: bool) {
    if quiet {
        return;
    }
    println!(
        "mesh_warmer: exe={} registry={} loaded={}",
        r.exe_name,
        r.registry,
        u8::from(r.registry_loaded)
    );
    println!(
        "bundles: total={} valid={} invalid={}",
        r.bundles_total, r.bundles_valid, r.bundles_invalid
    );
    println!(
        "psos: total={} compiled={} failed={} time_ms={} threads={}",
        r.psos_total, r.psos_compiled, r.psos_failed, r.total_time_ms, r.threads
    );
    println!(
        "device: adapter={} commit={}",
        r.adapter, r.commit_status
    );
    println!(
        "pso_cache: path={} entries={} written={}",
        r.pso_cache_path,
        r.pso_cache_entries,
        u8::from(r.pso_cache_written)
    );
    if !r.pso_cache_error.is_empty() {
        println!("pso_cache_error: {}", r.pso_cache_error);
    }
    if r.pipeline_lib_written || !r.pipeline_lib_error.is_empty() {
        println!(
            "pipeline_lib: path={} entries={} bytes={} written={}",
            r.pipeline_lib_path,
            r.pipeline_lib_entries,
            r.pipeline_lib_bytes,
            u8::from(r.pipeline_lib_written)
        );
        if !r.pipeline_lib_error.is_empty() {
            println!("pipeline_lib_error: {}", r.pipeline_lib_error);
        }
    }
    if !r.priority_error.is_empty() {
        println!(
            "priority: {} applied={} error={}",
            r.priority,
            u8::from(r.priority_applied),
            r.priority_error
        );
    }
    if !r.warning.is_empty() {
        println!("warning: {}", r.warning);
    }
    if !r.fatal_error.is_empty() {
        if r.fatal_hresult.is_empty() {
            println!("fatal: {}", r.fatal_error);
        } else {
            println!("fatal: {} ({})", r.fatal_error, r.fatal_hresult);
        }
    }
    println!("report: {report_path}");
}

fn finish_report(t_start: Instant, report_path: &str, report: &mut WarmerReport, quiet: bool, code: i32) -> i32 {
    report.total_time_ms = t_start.elapsed().as_millis() as u64;
    let json = build_report_json(report);
    if let Err(e) = write_file_bytes(Path::new(report_path), json.as_bytes()) {
        eprintln!("mesh_warmer: could not write report {report_path}: {e}");
        return if code == 0 { 1 } else { code };
    }
    print_summary(report, report_path, quiet);
    code
}

fn run_warm(raw_args: &[String], opts: &WarmerOptions) -> i32 {
    let t_start = Instant::now();
    let exe_path = std::env::current_exe().unwrap_or_default();
    let exe_dir = exe_path.parent().unwrap_or_else(|| Path::new(""));
    let exe_name = exe_path
        .file_name()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_else(|| "mesh_warmer.exe".to_string());

    if opts.emit_sample_rs {
        match emit_sample_root_signatures(Path::new(&opts.emit_sample_rs_dir)) {
            Ok(json) => {
                print!("{json}");
                return 0;
            }
            Err(e) => {
                eprintln!("mesh_warmer: --emit-sample-rs failed: {e}");
                return 1;
            }
        }
    }

    // SCSKiller-style process-identity staging with anti-recursion guard.
    if !opts.staged && !opts.exe_name.is_empty() && !same_exe_name(&exe_name, &opts.exe_name) {
        return run_staged_child(&exe_path, exe_dir, opts, raw_args);
    }

    let default_exe_dir_pb = resolve_default_exe_dir(exe_dir, opts.staged);
    let default_exe_dir = default_exe_dir_pb.to_string_lossy().into_owned();
    let cwd = std::env::current_dir()
        .map(|p| p.to_string_lossy().into_owned())
        .unwrap_or_default();

    let env_log_dir = env_var("MESH_HYBRID_LOG_DIR");
    let log_dir = if !opts.log_dir.is_empty() {
        opts.log_dir.clone()
    } else if !env_log_dir.is_empty() {
        env_log_dir
    } else {
        join_path(&default_exe_dir, "logs")
    };
    let _ = fs::create_dir_all(&log_dir);

    let env_registry = env_var("MESH_HYBRID_REGISTRY");
    let (registry_path, registry_candidates) = if !opts.registry.is_empty() {
        (opts.registry.clone(), vec![opts.registry.clone()])
    } else if !env_registry.is_empty() {
        (env_registry.clone(), vec![env_registry])
    } else {
        let cands = build_registry_candidates(&log_dir, &default_exe_dir, &cwd);
        let (found, _) = discover_registry_path(&cands);
        (found, cands)
    };

    let env_cache = env_var("MESH_HYBRID_CACHE_DIR");
    let cache_root = if !opts.cache_root.is_empty() {
        opts.cache_root.clone()
    } else if !env_cache.is_empty() {
        env_cache
    } else {
        let cands = build_cache_root_candidates(&default_exe_dir, &cwd);
        let (found, has_bundles) = discover_cache_root(&cands, CONVERT_ABI_CURRENT);
        if !has_bundles && !opts.quiet {
            eprintln!("mesh_warmer: warning: no_bundles (default cache_root {found})");
        }
        found
    };

    let pso_cache_path = if !opts.pso_cache.is_empty() {
        opts.pso_cache.clone()
    } else {
        let env_pc = env_var("MESH_HYBRID_PSO_CACHE");
        if !env_pc.is_empty() {
            env_pc
        } else {
            default_pso_cache_path(&cache_root)
        }
    };
    let pipeline_lib_path = if !opts.pipeline_lib.is_empty() {
        opts.pipeline_lib.clone()
    } else {
        default_pipeline_lib_path(Path::new(&cache_root))
            .to_string_lossy()
            .into_owned()
    };

    let failed_dir = if !opts.failed_dir.is_empty() {
        opts.failed_dir.clone()
    } else {
        join_path(&log_dir, "failed")
    };
    let report_path = if !opts.report.is_empty() {
        opts.report.clone()
    } else {
        join_path(&log_dir, "warmer_report.json")
    };

    let hw = std::thread::available_parallelism()
        .map(|n| n.get())
        .unwrap_or(1);
    let threads = clamp_thread_count(opts.threads, hw);

    let explicit_rs = if opts.rs_dir.is_empty() {
        Vec::new()
    } else {
        vec![opts.rs_dir.clone()]
    };
    let rs_dirs = build_sidecar_dir_candidates(
        SidecarDirKind::RootSignature,
        &explicit_rs,
        &registry_path,
        &cache_root,
        &log_dir,
        &default_exe_dir,
        &cwd,
    );
    let explicit_sh = if opts.shaders_dir.is_empty() {
        Vec::new()
    } else {
        vec![opts.shaders_dir.clone()]
    };
    let shader_dirs = build_sidecar_dir_candidates(
        SidecarDirKind::Shaders,
        &explicit_sh,
        &registry_path,
        &cache_root,
        &log_dir,
        &default_exe_dir,
        &cwd,
    );
    let mut explicit_ps = Vec::new();
    if !opts.ps_dir.is_empty() {
        explicit_ps.push(opts.ps_dir.clone());
    }
    if !opts.shaders_dir.is_empty() {
        explicit_ps.push(opts.shaders_dir.clone());
    }
    let ps_dirs = build_sidecar_dir_candidates(
        SidecarDirKind::Shaders,
        &explicit_ps,
        &registry_path,
        &cache_root,
        &log_dir,
        &default_exe_dir,
        &cwd,
    );

    let mut report = WarmerReport {
        timestamp_utc: utc_timestamp_iso8601(),
        exe_name,
        registry: registry_path.clone(),
        registry_candidates: registry_candidates.clone(),
        rs_dirs,
        ps_dirs: ps_dirs.clone(),
        cache_root: cache_root.clone(),
        failed_dir: failed_dir.clone(),
        pso_cache_path: pso_cache_path.clone(),
        pipeline_lib_path,
        priority: priority_name(opts.priority).to_string(),
        dry_run: opts.dry_run,
        d3d12_debug: opts.d3d12_debug,
        d3d12_sdk_status: get_agility_sdk_status().status,
        threads: threads as u32,
        commit_status: "not_run".to_string(),
        adapter: "unknown".to_string(),
        ..WarmerReport::default()
    };

    apply_process_priority(opts.priority, &mut report, opts.quiet);

    let registry_exists = Path::new(&registry_path).is_file();
    let table = match if registry_path.is_empty() {
        Err(mh_abi::registry::RegistryError("empty registry path".to_string()))
    } else {
        RegistryTable::from_file(Path::new(&registry_path))
    } {
        Ok(t) => {
            report.registry_loaded = true;
            t
        }
        Err(e) => {
            let reason = if registry_exists {
                "registry_invalid"
            } else {
                "registry_missing"
            };
            let fatal_hr = if registry_exists {
                HR_FAIL
            } else {
                HR_FILE_NOT_FOUND
            };
            report.fatal_error = if registry_exists {
                format!("{reason}: {e}")
            } else {
                reason.to_string()
            };
            report.fatal_hresult = format!("0x{:08x}", fatal_hr as u32);
            let art_name = registry_failure_file_name(&registry_path, reason);
            let art_path = Path::new(&failed_dir).join(&art_name);
            let art_json = build_registry_failure_json(
                fatal_hr,
                reason,
                &registry_candidates,
                &registry_path,
            );
            let _ = write_file_bytes(&art_path, art_json.as_bytes());
            report.failed.push(ReportFailedEntry {
                hresult: fatal_hr,
                stage: "registry".to_string(),
                reason: reason.to_string(),
                file: art_path.to_string_lossy().into_owned(),
                ..ReportFailedEntry::default()
            });
            if !opts.quiet {
                eprintln!(
                    "mesh_warmer: registry {} ({registry_path}): {e}",
                    if registry_exists { "invalid" } else { "missing" }
                );
            }
            return finish_report(t_start, &report_path, &mut report, opts.quiet, 1);
        }
    };

    if opts.prepare {
        let po = mh_warmer::prepare::run_prepare(
            Path::new(&log_dir),
            Path::new(&cache_root),
            Path::new(&failed_dir),
            &shader_dirs,
            &table,
        );
        report.prepare_converted = po.converted;
        report.prepare_failed = po.failed;
        report.psos_total = po.converted + po.failed;
        report.psos_compiled = po.converted;
        report.psos_failed = po.failed;
        report.failed.extend(po.failed_entries);
        if po.fatal {
            report.fatal_error = po.fatal_error;
            report.fatal_hresult = format!("0x{:08x}", po.fatal_hresult as u32);
            if !opts.quiet {
                eprintln!("mesh_warmer: prepare failed: {}", report.fatal_error);
            }
            return finish_report(t_start, &report_path, &mut report, opts.quiet, po.exit_code);
        }
        if po.converted == 0 && po.failed == 0 {
            report.warning = "no_bundles".to_string();
        }
        if !opts.quiet {
            println!(
                "mesh_warmer: prepare log_dir={log_dir} cache_root={cache_root} converted={} failed={}",
                po.converted, po.failed
            );
        }
        return finish_report(t_start, &report_path, &mut report, opts.quiet, po.exit_code);
    }

    // Discover & load translated bundles in parallel with `rayon`, preserving deterministic order.
    let discovered = discover_bundles(&cache_root, CONVERT_ABI_CURRENT);
    report.bundles_total = discovered.len() as u32;
    let load_pool = rayon::ThreadPoolBuilder::new().num_threads(threads).build();
    let load_one = |d: &mh_warmer::logic::DiscoveredBundle| -> (BundleSummary, LoadedBundle) {
        let mut s = BundleSummary {
            dir_name: d.dir_name.clone(),
            layout_hash: d.layout_hash,
            ..BundleSummary::default()
        };
        if !d.name_valid {
            s.invalid_reason = "bundle_invalid".to_string();
            if let Some(raw) = read_meta_raw(&d.dir_path) {
                s.mesh_group_id = raw.mesh_group_id;
                s.ms_hash = raw.dxil_ms_hash;
                s.ps_hash = raw.dxil_ps_hash;
                s.as_hash = raw.dxil_as_hash;
                s.root_sig_hash = raw.root_sig_hash;
                s.flags = raw.fast.flags | raw.fallback.flags;
            }
            return (s, LoadedBundle::default());
        }
        if !d.dir_path.join("meta.bin").exists() {
            s.invalid_reason = "bundle_missing".to_string();
            return (s, LoadedBundle::default());
        }
        // Validate using directory parity compatibility (`<layout16>` accepts
        // packed or legacy non-packed meta; `_np` requires non-packed meta) so
        // LINE/no-compressible bundles are not marked `bundle_invalid`.
        match load_bundle_from_dir(&d.dir_path, d.layout_hash, Some(d.packed_attr)) {
            Ok(bundle) => {
                let m = &bundle.meta;
                s.valid = true;
                s.layout_hash = m.layout_hash;
                s.mesh_group_id = m.mesh_group_id;
                s.ms_hash = m.dxil_ms_hash;
                s.ps_hash = m.dxil_ps_hash;
                s.as_hash = m.dxil_as_hash;
                s.root_sig_hash = m.root_sig_hash;
                s.fast_available = (m.fast.flags & VARIANT_FLAG_AVAILABLE) != 0;
                s.fallback_available = (m.fallback.flags & VARIANT_FLAG_AVAILABLE) != 0;
                s.fast_cs_size = m.fast.cs_size;
                s.fast_vs_size = m.fast.vs_size;
                s.fallback_cs_size = m.fallback.cs_size;
                s.fallback_vs_size = m.fallback.vs_size;
                s.as_cs_size = bundle.as_cs.len() as u32;
                s.tier0_vs_size = tier0_vs_meta(m).map(|(sz, _)| sz).unwrap_or(0);
                (s, bundle)
            }
            Err(_) => {
                s.invalid_reason = "bundle_invalid".to_string();
                if let Some(raw) = read_meta_raw(&d.dir_path) {
                    s.mesh_group_id = raw.mesh_group_id;
                    s.ms_hash = raw.dxil_ms_hash;
                    s.ps_hash = raw.dxil_ps_hash;
                    s.as_hash = raw.dxil_as_hash;
                    s.root_sig_hash = raw.root_sig_hash;
                    s.flags = raw.fast.flags | raw.fallback.flags;
                }
                (s, LoadedBundle::default())
            }
        }
    };
    let loaded_pairs: Vec<(BundleSummary, LoadedBundle)> = match load_pool {
        Ok(pool) => pool.install(|| discovered.par_iter().map(load_one).collect()),
        Err(_) => discovered.iter().map(load_one).collect(),
    };

    let mut summaries = Vec::with_capacity(loaded_pairs.len());
    let mut artifacts = Vec::with_capacity(loaded_pairs.len());
    for (s, a) in loaded_pairs {
        if s.valid {
            report.bundles_valid += 1;
        } else {
            report.bundles_invalid += 1;
            let rec = FailureRecord {
                layout_hash: s.layout_hash,
                root_sig_hash: s.root_sig_hash,
                flags: s.flags,
                mesh_group_id: s.mesh_group_id,
                ms_hash: s.ms_hash,
                ps_hash: s.ps_hash,
                as_hash: s.as_hash,
                reason: s.invalid_reason.clone(),
                stage: "bundle".to_string(),
                ..FailureRecord::default()
            };
            if !opts.dry_run {
                write_failure_record(&failed_dir, &shader_dirs, &ps_dirs, &rec, None, false);
            }
            let fname = failure_file_name(rec.mesh_group_id, rec.ms_hash);
            report.failed.push(ReportFailedEntry {
                mesh_group_id: rec.mesh_group_id,
                layout_hash: rec.layout_hash,
                root_sig_hash: rec.root_sig_hash,
                ms_hash: rec.ms_hash,
                ps_hash: rec.ps_hash,
                as_hash: rec.as_hash,
                flags: rec.flags,
                hresult: rec.hresult,
                stage: "bundle".to_string(),
                reason: rec.reason,
                file: join_path(&failed_dir, &fname),
                ..ReportFailedEntry::default()
            });
        }
        summaries.push(s);
        artifacts.push(a);
    }

    let jobs = plan_all_jobs(&summaries);
    report.psos_total = jobs.len() as u32;
    if jobs.is_empty() {
        report.warning = "no_bundles".to_string();
    }

    if opts.dry_run {
        for j in &jobs {
            report.jobs.push(ReportJobEntry {
                layout_hash: j.layout_hash,
                mesh_group_id: j.mesh_group_id,
                stage: stage_name(j.stage).to_string(),
                variant: stage_variant(j.stage).to_string(),
                state: "planned".to_string(),
                root_sig_source: "unknown".to_string(),
                ..ReportJobEntry::default()
            });
        }
        report.commit_status = "not_run".to_string();
        report.adapter = "none".to_string();
        return finish_report(t_start, &report_path, &mut report, opts.quiet, 0);
    }

    if !jobs.is_empty() {
        let mut warm_opts = opts.clone();
        warm_opts.pso_cache = pso_cache_path;
        let wr = run_d3d12_warm(
            &warm_opts,
            &registry_path,
            &log_dir,
            &cache_root,
            &default_exe_dir,
            &cwd,
            &jobs,
            &artifacts,
            threads,
        );
        report.adapter = wr.adapter;
        report.d3d12_core_path = wr.d3d12_core_path;
        report.d3d12_core_version = wr.d3d12_core_version;
        report.d3d12_debug = wr.d3d12_debug || opts.d3d12_debug;
        report.d3d12_debug_layer = wr.d3d12_debug_layer;
        report.d3d12_debug_status = wr.d3d12_debug_status;
        report.d3d12_debug_messages = wr.d3d12_debug_messages;
        report.d3d12_infoqueue_errors = wr.d3d12_infoqueue_errors;
        report.d3d12_infoqueue_warnings = wr.d3d12_infoqueue_warnings;
        report.d3d12_infoqueue_messages = wr.d3d12_infoqueue_messages;
        if !wr.d3d12_sdk_status.is_empty() {
            report.d3d12_sdk_status = wr.d3d12_sdk_status;
        }
        report.commit_status = wr.commit_status;
        if !wr.pso_cache_path.is_empty() {
            report.pso_cache_path = wr.pso_cache_path;
        }
        report.pso_cache_written = wr.pso_cache_written;
        report.pso_cache_entries = wr.pso_cache_entries;
        report.pso_cache_error = wr.pso_cache_error;
        if !wr.pipeline_lib_path.is_empty() {
            report.pipeline_lib_path = wr.pipeline_lib_path;
        }
        report.pipeline_lib_written = wr.pipeline_lib_written;
        report.pipeline_lib_entries = wr.pipeline_lib_entries;
        report.pipeline_lib_bytes = wr.pipeline_lib_bytes;
        report.pipeline_lib_error = wr.pipeline_lib_error;
        if wr.fatal {
            report.fatal_error = wr.fatal_error;
            if !opts.quiet {
                eprintln!("mesh_warmer: fatal: {}", report.fatal_error);
            }
            return finish_report(t_start, &report_path, &mut report, opts.quiet, 1);
        }

        if wr.pipeline_lib_written && wr.identity_ok && !report.pipeline_lib_path.is_empty() {
            match mh_warmer::d3d12::write_meta_index_for_warm(
                Path::new(&report.pipeline_lib_path),
                wr.adapter_luid,
                wr.driver_version,
                &table,
                &artifacts,
                &shader_dirs,
                &ps_dirs,
            ) {
                Ok((p, entries, blobs, bytes)) => {
                    if !opts.quiet {
                        println!(
                            "meta_index: path={} entries={entries} blobs={blobs} bytes={bytes} written=1",
                            p.display()
                        );
                    }
                }
                Err(e) => {
                    if !opts.quiet {
                        eprintln!("mesh_warmer: meta_index skipped: {e}");
                    }
                }
            }
        }

        for (i, j) in jobs.iter().enumerate() {
            let o = wr.outcomes.get(i).cloned().unwrap_or_else(|| JobOutcome {
                ok: false,
                hresult: HR_FAIL,
                reason: "missing_outcome".to_string(),
                ..JobOutcome::default()
            });
            report.jobs.push(ReportJobEntry {
                layout_hash: j.layout_hash,
                mesh_group_id: j.mesh_group_id,
                hresult: if o.ok { 0 } else { o.hresult },
                time_ms: o.time_ms,
                stage: stage_name(j.stage).to_string(),
                variant: stage_variant(j.stage).to_string(),
                state: if o.ok { "ok" } else { "failed" }.to_string(),
                reason: o.reason.clone(),
                ps_source: o.ps_source.clone(),
                root_sig_source: o.root_sig_source.clone(),
                minimal_retry: o.minimal_retry,
            });
            if o.ok {
                report.psos_compiled += 1;
                continue;
            }
            report.psos_failed += 1;
            let a = &artifacts[j.bundle_index];
            let rec = FailureRecord {
                layout_hash: j.layout_hash,
                root_sig_hash: j.root_sig_hash,
                flags: base_flags_for_job(&table, j, a) | MregFlags::PSO_CREATE_FAILED,
                mesh_group_id: j.mesh_group_id,
                ms_hash: j.ms_hash,
                ps_hash: j.ps_hash,
                as_hash: j.as_hash,
                reason: if o.reason.is_empty() {
                    "pso_create_failed".to_string()
                } else {
                    o.reason
                },
                source: "mesh_warmer".to_string(),
                stage: stage_name(j.stage).to_string(),
                variant: stage_variant(j.stage).to_string(),
                ps_source: o.ps_source,
                root_sig_source: o.root_sig_source,
                hresult: o.hresult,
            };
            let bc: &[u8] = match j.stage {
                JobStage::CsFast => &a.fast_cs,
                JobStage::CsFallback => &a.fallback_cs,
                JobStage::VsFast => &a.fast_vs,
                JobStage::VsFallback => &a.fallback_vs,
                JobStage::AsCs => &a.as_cs,
                JobStage::VsTier0 => &a.tier0_vs,
            };
            write_failure_record(
                &failed_dir,
                &shader_dirs,
                &ps_dirs,
                &rec,
                Some(bc),
                is_graphics_stage(j.stage),
            );
            let fname = failure_file_name(rec.mesh_group_id, rec.ms_hash);
            report.failed.push(ReportFailedEntry {
                mesh_group_id: rec.mesh_group_id,
                layout_hash: rec.layout_hash,
                root_sig_hash: rec.root_sig_hash,
                ms_hash: rec.ms_hash,
                ps_hash: rec.ps_hash,
                as_hash: rec.as_hash,
                flags: rec.flags,
                hresult: rec.hresult,
                stage: rec.stage,
                variant: rec.variant,
                ps_source: rec.ps_source,
                root_sig_source: rec.root_sig_source,
                reason: rec.reason,
                source: rec.source,
                file: join_path(&failed_dir, &fname),
            });
        }
    } else {
        report.commit_status = "not_run".to_string();
        report.adapter = "none".to_string();
    }

    report.failed.sort_by(|a, b| {
        a.file
            .cmp(&b.file)
            .then_with(|| a.stage.cmp(&b.stage))
            .then_with(|| a.variant.cmp(&b.variant))
            .then_with(|| a.reason.cmp(&b.reason))
            .then_with(|| (a.hresult as u32).cmp(&(b.hresult as u32)))
    });

    let code = if report.psos_failed > 0 { 3 } else { 0 };
    finish_report(t_start, &report_path, &mut report, opts.quiet, code)
}

fn run_debug_smoke(opts: &WarmerOptions, exe_path: &Path, exe_dir: &Path) -> i32 {
    let t_start = Instant::now();
    let exe_name = exe_path
        .file_name()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_default();
    let mut report = WarmerReport {
        timestamp_utc: utc_timestamp_iso8601(),
        exe_name: if exe_name.is_empty() {
            file_name_of_path(&exe_path.to_string_lossy())
        } else {
            exe_name
        },
        priority: priority_name(opts.priority).to_string(),
        dry_run: false,
        threads: 1,
        d3d12_debug: opts.d3d12_debug,
        ..WarmerReport::default()
    };

    let sr = run_d3d12_debug_smoke(opts, &exe_dir.to_string_lossy());
    report.adapter = if sr.adapter.is_empty() {
        "none".to_string()
    } else {
        sr.adapter.clone()
    };
    report.d3d12_core_path = sr.core_path.clone();
    report.d3d12_core_version = sr.core_version.clone();
    report.d3d12_debug = opts.d3d12_debug;
    report.d3d12_debug_layer = sr.debug_layer_available;
    report.d3d12_debug_status = sr.debug_status.clone();
    report.d3d12_debug_messages = sr.debug_messages.clone();
    report.d3d12_infoqueue_errors = sr.info_queue_errors;
    report.d3d12_infoqueue_warnings = sr.info_queue_warnings;
    report.d3d12_infoqueue_messages = sr.info_queue_messages;
    report.d3d12_sdk_status = sr.sdk_status.clone();

    if sr.skipped {
        report.warning = format!("d3d12_debug_smoke_skipped: {}", sr.skip_reason);
    } else {
        report.psos_total = 1;
        if !sr.ok {
            report.psos_failed = 1;
            report.fatal_error = if sr.error.is_empty() {
                "d3d12_debug_smoke_failed".to_string()
            } else {
                sr.error.clone()
            };
        } else {
            report.psos_compiled = 1;
        }
    }
    report.total_time_ms = t_start.elapsed().as_millis() as u64;

    let json = build_report_json(&report);
    let mut stdout = std::io::stdout();
    let _ = stdout.write_all(json.as_bytes());
    let _ = stdout.flush();
    if !opts.report.is_empty() {
        let _ = write_file_bytes(Path::new(&opts.report), json.as_bytes());
    }
    if !opts.quiet && !sr.skipped {
        if sr.ok {
            eprintln!(
                "mesh_warmer: d3d12-debug-smoke OK (infoqueue_errors={} warnings={})",
                sr.info_queue_errors, sr.info_queue_warnings
            );
        } else {
            eprintln!(
                "mesh_warmer: d3d12-debug-smoke FAILED: {}",
                report.fatal_error
            );
        }
    }
    if sr.skipped || sr.ok {
        0
    } else {
        1
    }
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args_os()
        .skip(1)
        .map(|a| a.to_string_lossy().into_owned())
        .collect();
    let (cr, opts, err) = parse_cli(&args);
    match cr {
        CliResult::Help => {
            print!("{}", usage_text());
            ExitCode::SUCCESS
        }
        CliResult::Error => {
            eprintln!("mesh_warmer: {err}\n{}", usage_text());
            ExitCode::from(2)
        }
        CliResult::Ok => {
            let mut opts = opts;
            let debug_env = std::env::var_os("MESH_HYBRID_WARMER_DEBUG")
                .and_then(|v| v.into_string().ok());
            opts.d3d12_debug =
                should_enable_d3d12_debug(opts.d3d12_debug, debug_env.as_deref());
            // The internal smoke mode exercises the Debug Layer path: force the
            // opt-in so `--d3d12-debug-smoke` alone produces `d3d12_debug=true`.
            if opts.d3d12_debug_smoke {
                opts.d3d12_debug = true;
            }
            let exe_path = std::env::current_exe().unwrap_or_default();
            let exe_dir = exe_path
                .parent()
                .map(Path::to_path_buf)
                .unwrap_or_default();
            // Configure `D3D12SDKVersion`/`D3D12SDKPath` before any d3d12.dll load.
            configure_agility_sdk_exports(&opts, &exe_dir);
            let code = if opts.d3d12_debug_smoke {
                run_debug_smoke(&opts, &exe_path, &exe_dir)
            } else {
                run_warm(&args, &opts)
            };
            ExitCode::from(code.clamp(0, 255) as u8)
        }
    }
}
