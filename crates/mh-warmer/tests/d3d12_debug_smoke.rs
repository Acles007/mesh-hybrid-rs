//! Integration test for `mesh_warmer.exe --d3d12-debug-smoke` (hotfix v0.10.4,
//! Issue #2 part 1): runs the real binary against the inbox D3D12 runtime +
//! System32 Debug Layer, requiring 0 InfoQueue errors for a trivial compute PSO.

use std::collections::BTreeMap;
use std::fs;
use std::path::PathBuf;
use std::process::Command;
use std::time::{SystemTime, UNIX_EPOCH};

fn parse_json_string(b: &[u8], i: &mut usize) -> String {
    assert_eq!(b[*i], b'"');
    *i += 1;
    let mut out: Vec<u8> = Vec::new();
    while *i < b.len() {
        let c = b[*i];
        if c == b'"' {
            *i += 1;
            return String::from_utf8_lossy(&out).into_owned();
        }
        if c == b'\\' && *i + 1 < b.len() {
            *i += 1;
            let esc = b[*i];
            match esc {
                b'"' => out.push(b'"'),
                b'\\' => out.push(b'\\'),
                b'/' => out.push(b'/'),
                b'b' => out.push(0x08),
                b'f' => out.push(0x0c),
                b'n' => out.push(b'\n'),
                b'r' => out.push(b'\r'),
                b't' => out.push(b'\t'),
                b'u' => {
                    if *i + 4 < b.len() {
                        if let Ok(hex) = std::str::from_utf8(&b[*i + 1..*i + 5]) {
                            if let Ok(cp) = u32::from_str_radix(hex, 16) {
                                if let Some(ch) = char::from_u32(cp) {
                                    let mut buf = [0u8; 4];
                                    out.extend_from_slice(ch.encode_utf8(&mut buf).as_bytes());
                                }
                            }
                        }
                        *i += 4;
                    }
                }
                other => out.push(other),
            }
            *i += 1;
        } else {
            out.push(c);
            *i += 1;
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn skip_ws(b: &[u8], i: &mut usize) {
    while *i < b.len() && b[*i].is_ascii_whitespace() {
        *i += 1;
    }
}

/// Skips a JSON value starting at `*i`, leaving `*i` at the separator or `}`.
fn skip_value(b: &[u8], i: &mut usize) {
    skip_ws(b, i);
    let mut depth = 0usize;
    let mut in_str = false;
    let mut esc = false;
    while *i < b.len() {
        let c = b[*i];
        if in_str {
            if esc {
                esc = false;
            } else if c == b'\\' {
                esc = true;
            } else if c == b'"' {
                in_str = false;
            }
            *i += 1;
            continue;
        }
        match c {
            b'"' => {
                in_str = true;
                *i += 1;
            }
            b'[' | b'{' => {
                depth += 1;
                *i += 1;
            }
            b']' | b'}' => {
                if depth == 0 {
                    return;
                }
                depth -= 1;
                *i += 1;
                if depth == 0 {
                    return;
                }
            }
            b',' if depth == 0 => return,
            _ => *i += 1,
        }
    }
}

fn parse_top_level(json: &str) -> BTreeMap<String, String> {
    let b = json.as_bytes();
    let mut i = 0usize;
    let mut map = BTreeMap::new();
    skip_ws(b, &mut i);
    assert_eq!(b.get(i), Some(&b'{'), "report must be a JSON object");
    i += 1;
    loop {
        skip_ws(b, &mut i);
        if i >= b.len() {
            break;
        }
        match b[i] {
            b'}' => break,
            b',' => {
                i += 1;
                continue;
            }
            b'"' => {}
            other => panic!("unexpected byte {other} at {i} in JSON report"),
        }
        let key = parse_json_string(b, &mut i);
        skip_ws(b, &mut i);
        assert_eq!(b.get(i), Some(&b':'), "missing ':' after key {key}");
        i += 1;
        skip_ws(b, &mut i);
        let value = if b.get(i) == Some(&b'"') {
            parse_json_string(b, &mut i)
        } else {
            let start = i;
            skip_value(b, &mut i);
            json[start..i].trim().to_string()
        };
        map.insert(key, value);
    }
    map
}

fn temp_dir(tag: &str) -> PathBuf {
    let nonce = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let p = std::env::temp_dir().join(format!(
        "mh_warmer_d3d12_debug_smoke_{tag}_{}_{nonce}",
        std::process::id()
    ));
    let _ = fs::remove_dir_all(&p);
    fs::create_dir_all(&p).expect("create temp dir");
    p
}

#[test]
fn d3d12_debug_smoke_inbox_zero_infoqueue_errors() {
    let dir = temp_dir("inbox");
    let report_path = dir.join("warmer_report.json");
    let exe = env!("CARGO_BIN_EXE_mesh_warmer");
    let output = Command::new(exe)
        .arg("--d3d12-debug-smoke")
        .arg("--quiet")
        .arg("--report")
        .arg(&report_path)
        .current_dir(&dir)
        .output()
        .expect("spawn mesh_warmer.exe --d3d12-debug-smoke");
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    let report_text = fs::read_to_string(&report_path).unwrap_or_else(|e| {
        panic!(
            "report not written ({e}); exit={:?}\nstdout:\n{stdout}\nstderr:\n{stderr}",
            output.status.code()
        )
    });
    assert!(
        output.status.success(),
        "d3d12-debug-smoke exit={:?}\nstdout:\n{stdout}\nstderr:\n{stderr}\nreport:\n{report_text}",
        output.status.code()
    );

    let fields = parse_top_level(&report_text);
    if let Some(warning) = fields.get("warning") {
        assert!(
            !warning.starts_with("d3d12_debug_smoke_skipped"),
            "debug smoke was skipped: {warning}\nreport:\n{report_text}"
        );
    }
    let get = |k: &str| fields.get(k).map(String::as_str).unwrap_or("<missing>");
    assert_eq!(
        get("d3d12_debug"),
        "true",
        "d3d12_debug must be true\nreport:\n{report_text}"
    );
    assert_eq!(
        get("d3d12_debug_layer"),
        "true",
        "debug layer must be active (status={})\nreport:\n{report_text}",
        get("d3d12_debug_status")
    );
    assert_eq!(
        get("d3d12_infoqueue_errors"),
        "0",
        "InfoQueue must report 0 errors (status={}, messages={})\nreport:\n{report_text}",
        get("d3d12_debug_status"),
        get("d3d12_debug_messages")
    );
    assert_eq!(
        get("psos_compiled"),
        "1",
        "smoke must compile exactly 1 PSO (fatal={})\nreport:\n{report_text}",
        get("fatal_error")
    );
    assert_eq!(
        get("psos_failed"),
        "0",
        "smoke must not fail PSOs (fatal={})\nreport:\n{report_text}",
        get("fatal_error")
    );

    let _ = fs::remove_dir_all(&dir);
}
