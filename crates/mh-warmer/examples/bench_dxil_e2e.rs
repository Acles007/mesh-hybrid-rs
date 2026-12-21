//! Micro-benchmark for DXIL translation: pure `mh-dxil` vs end-to-end (`mh-dxil` + in-process COM DXC).
//!
//! Usage:
//!   bench_dxil_e2e --ms <ms.dxil> --ps <ps.dxil> [--iters 30] [--e2e-iters 5]

use std::fs;
use std::hint::black_box;
use std::path::PathBuf;
use std::process::ExitCode;
use std::time::Instant;

use mh_d3d12_raw::DxcSession;
use mh_dxil::convert_ms::{
    convert_ms_from_dxbc, convert_ms_to_vs_from_dxbc, gen_vs, ConvertMsOptions,
};
use mh_dxil::ir::{disassemble_dxbc_to_ll, parse_ps_inputs};

#[derive(Default)]
struct Args {
    ms: Option<PathBuf>,
    ps: Option<PathBuf>,
    iters: usize,
    e2e_iters: usize,
}

fn parse_args() -> Result<Args, String> {
    let mut args = Args {
        ms: None,
        ps: None,
        iters: 30,
        e2e_iters: 5,
    };
    let raw: Vec<String> = std::env::args().skip(1).collect();
    let mut i = 0;
    while i < raw.len() {
        match raw[i].as_str() {
            "--ms" => {
                i += 1;
                args.ms = Some(PathBuf::from(
                    raw.get(i).ok_or_else(|| "missing value for --ms".to_string())?,
                ));
            }
            "--ps" => {
                i += 1;
                args.ps = Some(PathBuf::from(
                    raw.get(i).ok_or_else(|| "missing value for --ps".to_string())?,
                ));
            }
            "--iters" => {
                i += 1;
                args.iters = raw
                    .get(i)
                    .ok_or_else(|| "missing value for --iters".to_string())?
                    .parse::<usize>()
                    .map_err(|e| format!("invalid --iters: {e}"))?;
            }
            "--e2e-iters" => {
                i += 1;
                args.e2e_iters = raw
                    .get(i)
                    .ok_or_else(|| "missing value for --e2e-iters".to_string())?
                    .parse::<usize>()
                    .map_err(|e| format!("invalid --e2e-iters: {e}"))?;
            }
            other => return Err(format!("unknown argument: {other}")),
        }
        i += 1;
    }
    if args.ms.is_none() || args.ps.is_none() {
        return Err("usage: bench_dxil_e2e --ms <ms.dxil> --ps <ps.dxil> [--iters N] [--e2e-iters M]".to_string());
    }
    if args.iters == 0 || args.e2e_iters == 0 {
        return Err("--iters and --e2e-iters must be >= 1".to_string());
    }
    Ok(args)
}

struct Stats {
    n: usize,
    median_us: f64,
    mean_us: f64,
    min_us: f64,
    max_us: f64,
}

fn compute_stats(samples_us: &[f64]) -> Stats {
    let mut sorted = samples_us.to_vec();
    sorted.sort_by(|a, b| a.total_cmp(b));
    let n = sorted.len();
    let median_us = if n % 2 == 1 {
        sorted[n / 2]
    } else {
        (sorted[n / 2 - 1] + sorted[n / 2]) * 0.5
    };
    let sum: f64 = sorted.iter().copied().sum();
    let mean_us = sum / (n as f64);
    let min_us = sorted[0];
    let max_us = sorted[n - 1];
    Stats {
        n,
        median_us,
        mean_us,
        min_us,
        max_us,
    }
}

fn stats_json(s: &Stats) -> String {
    format!(
        "{{\"n\":{},\"median_ms\":{:.4},\"mean_ms\":{:.4},\"min_ms\":{:.4},\"max_ms\":{:.4},\
          \"median_us\":{:.2},\"mean_us\":{:.2},\"min_us\":{:.2},\"max_us\":{:.2}}}",
        s.n,
        s.median_us / 1000.0,
        s.mean_us / 1000.0,
        s.min_us / 1000.0,
        s.max_us / 1000.0,
        s.median_us,
        s.mean_us,
        s.min_us,
        s.max_us,
    )
}

fn json_escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 2);
    out.push('"');
    for ch in s.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

fn run() -> Result<(), String> {
    let args = parse_args()?;
    let ms_path = args.ms.unwrap();
    let ps_path = args.ps.unwrap();
    let ms_bytes = fs::read(&ms_path).map_err(|e| format!("read ms {}: {e}", ms_path.display()))?;
    let ps_bytes = fs::read(&ps_path).map_err(|e| format!("read ps {}: {e}", ps_path.display()))?;

    let dxc = DxcSession::discover().map_err(|e| format!("DxcSession::discover: {e}"))?;

    // Warmup pure Rust rewrite (3 iterations).
    let d = |e: mh_dxil::DxilError| e.to_string();
    for _ in 0..3 {
        let ps_ll = disassemble_dxbc_to_ll(&ps_bytes).map_err(d)?;
        let ps_inputs = parse_ps_inputs(&ps_ll).map_err(d)?;
        let fast = convert_ms_from_dxbc(
            &ms_bytes,
            Some(&ps_bytes),
            &ConvertMsOptions::fast_r16_direct(false),
        )
        .map_err(d)?;
        let fast_vs = convert_ms_to_vs_from_dxbc(&ms_bytes, false).map_err(d)?;
        let fb = convert_ms_from_dxbc(
            &ms_bytes,
            Some(&ps_bytes),
            &ConvertMsOptions::fallback(false, 0),
        )
        .map_err(d)?;
        let fb_vs = gen_vs(&fb.meta, &fb.outputs, Some(&ps_inputs)).map_err(d)?;
        black_box((fast, fast_vs, fb, fb_vs));
    }

    // 1. Pure Rust rewrite (`mh-dxil` only, no DXC).
    let mut pure_fast_us = Vec::with_capacity(args.iters);
    let mut pure_all_us = Vec::with_capacity(args.iters);
    for _ in 0..args.iters {
        let t0 = Instant::now();
        let fast = convert_ms_from_dxbc(
            &ms_bytes,
            Some(&ps_bytes),
            &ConvertMsOptions::fast_r16_direct(false),
        )
        .map_err(d)?;
        let fast_vs = convert_ms_to_vs_from_dxbc(&ms_bytes, false).map_err(d)?;
        let t_fast = t0.elapsed();
        black_box((&fast, &fast_vs));

        let ps_ll = disassemble_dxbc_to_ll(&ps_bytes).map_err(d)?;
        let ps_inputs = parse_ps_inputs(&ps_ll).map_err(d)?;
        let fb = convert_ms_from_dxbc(
            &ms_bytes,
            Some(&ps_bytes),
            &ConvertMsOptions::fallback(false, 0),
        )
        .map_err(d)?;
        let fb_vs = gen_vs(&fb.meta, &fb.outputs, Some(&ps_inputs)).map_err(d)?;
        let t_all = t0.elapsed();
        black_box((&fb, &fb_vs));

        pure_fast_us.push(t_fast.as_secs_f64() * 1_000_000.0);
        pure_all_us.push(t_all.as_secs_f64() * 1_000_000.0);
    }

    // Warmup E2E (`mh-dxil` + in-process COM DXC assemble/validate/compile).
    {
        let ps_ll = disassemble_dxbc_to_ll(&ps_bytes).map_err(d)?;
        let ps_inputs = parse_ps_inputs(&ps_ll).map_err(d)?;
        let fast = convert_ms_from_dxbc(
            &ms_bytes,
            Some(&ps_bytes),
            &ConvertMsOptions::fast_r16_direct(false),
        )
        .map_err(d)?;
        let fast_cs = dxc.assemble_and_validate(&fast.ll)?;
        let fast_vs_ir = convert_ms_to_vs_from_dxbc(&ms_bytes, false).map_err(d)?;
        let fast_vs = dxc.assemble_and_validate(&fast_vs_ir.ll)?;
        let fb = convert_ms_from_dxbc(
            &ms_bytes,
            Some(&ps_bytes),
            &ConvertMsOptions::fallback(false, 0),
        )
        .map_err(d)?;
        let fb_cs = dxc.assemble_and_validate(&fb.ll)?;
        let fb_vs_hlsl = gen_vs(&fb.meta, &fb.outputs, Some(&ps_inputs)).map_err(d)?;
        let fb_vs = dxc.compile_hlsl(&fb_vs_hlsl, "vs_6_5", "main")?;
        black_box((fast_cs, fast_vs, fb_cs, fb_vs));
    }

    // 2. End-to-end Rust pipeline.
    let mut e2e_fast_us = Vec::with_capacity(args.e2e_iters);
    let mut e2e_all_us = Vec::with_capacity(args.e2e_iters);
    let mut fast_cs_bytes = 0usize;
    let mut fast_vs_bytes = 0usize;
    let mut fb_cs_bytes = 0usize;
    let mut fb_vs_bytes = 0usize;

    for _ in 0..args.e2e_iters {
        let t0 = Instant::now();
        let fast = convert_ms_from_dxbc(
            &ms_bytes,
            Some(&ps_bytes),
            &ConvertMsOptions::fast_r16_direct(false),
        )
        .map_err(d)?;
        let fast_cs = dxc.assemble_and_validate(&fast.ll)?;
        let fast_vs_ir = convert_ms_to_vs_from_dxbc(&ms_bytes, false).map_err(d)?;
        let fast_vs = dxc.assemble_and_validate(&fast_vs_ir.ll)?;
        let t_fast = t0.elapsed();

        let ps_ll = disassemble_dxbc_to_ll(&ps_bytes).map_err(d)?;
        let ps_inputs = parse_ps_inputs(&ps_ll).map_err(d)?;
        let fb = convert_ms_from_dxbc(
            &ms_bytes,
            Some(&ps_bytes),
            &ConvertMsOptions::fallback(false, 0),
        )
        .map_err(d)?;
        let fb_cs = dxc.assemble_and_validate(&fb.ll)?;
        let fb_vs_hlsl = gen_vs(&fb.meta, &fb.outputs, Some(&ps_inputs)).map_err(d)?;
        let fb_vs = dxc.compile_hlsl(&fb_vs_hlsl, "vs_6_5", "main")?;
        let t_all = t0.elapsed();

        fast_cs_bytes = fast_cs.len();
        fast_vs_bytes = fast_vs.len();
        fb_cs_bytes = fb_cs.len();
        fb_vs_bytes = fb_vs.len();
        black_box((&fast_cs, &fast_vs, &fb_cs, &fb_vs));

        e2e_fast_us.push(t_fast.as_secs_f64() * 1_000_000.0);
        e2e_all_us.push(t_all.as_secs_f64() * 1_000_000.0);
    }

    let s_pure_fast = compute_stats(&pure_fast_us);
    let s_pure_all = compute_stats(&pure_all_us);
    let s_e2e_fast = compute_stats(&e2e_fast_us);
    let s_e2e_all = compute_stats(&e2e_all_us);

    println!(
        "{{\"dxc_dir\":{},\"ms_bytes\":{},\"ps_bytes\":{},\"iters\":{},\"e2e_iters\":{},\
          \"pure_fast_only\":{},\"pure_all_abi11\":{},\"e2e_fast_pair\":{},\"e2e_all_abi11\":{},\
          \"output_bytes\":{{\"fast_cs\":{},\"fast_vs\":{},\"fallback_cs\":{},\"fallback_vs\":{}}}}}",
        json_escape(&dxc.dir.to_string_lossy()),
        ms_bytes.len(),
        ps_bytes.len(),
        args.iters,
        args.e2e_iters,
        stats_json(&s_pure_fast),
        stats_json(&s_pure_all),
        stats_json(&s_e2e_fast),
        stats_json(&s_e2e_all),
        fast_cs_bytes,
        fast_vs_bytes,
        fb_cs_bytes,
        fb_vs_bytes,
    );
    Ok(())
}

fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("bench_dxil_e2e error: {e}");
            ExitCode::FAILURE
        }
    }
}
