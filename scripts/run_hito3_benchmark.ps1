#requires -Version 5.1
<#
run_hito3_benchmark.ps1 — Reproducible end-to-end benchmark for mesh-hybrid-rs (Hito 3 / Hito 4 / Hito 5A / Hito 5B / Hito 6 v0.10.13).

Compares Rust (d3d12.dll + mesh_warmer.exe) vs C++ local vs MeshEmu 0.3.1-beta across 8 modes
on the real host GPU without modifying refs/ or -CppRepoRoot:
  1. Standard       (9x9,  direct DispatchMesh, N=1000, Warmup=200, Repeats=5)
  2. Large          (27x30, direct DispatchMesh, N=1000, Warmup=200, Repeats=5)
  3. Indirect       (9x9,  ExecuteIndirect(DISPATCH_MESH), N=1000, Warmup=200, Repeats=5)
  4. IndirectLarge  (27x30, ExecuteIndirect(DISPATCH_MESH), N=1000, Warmup=200, Repeats=5)
  5. AsMs           (9x9,  AS cull ~49% + MS, N=500, Warmup=100, Repeats=3)
  6. ColdStart      (9x9,  PsoCount=1,  fresh processes, Repeats=5)
  7. ColdStartHeavy (9x9,  PsoCount=16, fresh processes, Repeats=3)

All measurement repetitions run with MESH_HYBRID_CAPTURE unset (OFF).
Variant/emulation evidence is verified during a separate warmup pass with MESH_HYBRID_CAPTURE=1.

Outputs under <OutDir> (default build\bench_hito3, gitignored):
  - results.json
  - results_sanitized.json (no hostname or local paths)
  - summary.txt
  - logs\
#>
[CmdletBinding()]
param(
    [string]$CppRepoRoot = 'C:\Users\acles007\Documents\edgar\mesh-hybrid',
    [int]$Frames = 1000,
    [int]$Warmup = 200,
    [int]$Repeats = 5,
    [int]$HeavyRepeats = 3,
    [int]$AsFrames = 500,
    [int]$AsWarmup = 100,
    [int]$MultiFrames = 32,
    [int]$MultiWarmup = 32,
    [string[]]$Suites = @('All'),
    [string]$OutDir = 'build\bench_hito3',
    [string]$RustBundlesSrc = '',
    [string]$RustRegistrySrc = '',
    [string]$RustSidecarRsSrc = '',
    [string]$RustSidecarShSrc = '',
    [string]$RustGfxStateSrc = ''
)

$ErrorActionPreference = 'Stop'
$DxilCodegenRev = 'v11_cg12'
$SuiteList = @($Suites | ForEach-Object { $_ -split ',' } | ForEach-Object { $_.Trim() } | Where-Object { $_ })
if ($SuiteList.Count -eq 0) { $SuiteList = @('All') }
function Test-SuiteWanted {
    param([string]$Name)
    return ($SuiteList -contains 'All') -or ($SuiteList -contains $Name)
}
$RepoRoot = (Resolve-Path (Join-Path $PSScriptRoot '..')).Path
$BenchRoot = if ([System.IO.Path]::IsPathRooted($OutDir)) { $OutDir } else { Join-Path $RepoRoot $OutDir }
$WorkDir = Join-Path $BenchRoot 'work'
$LogsDir = Join-Path $BenchRoot 'logs'
$RefDir = Join-Path $BenchRoot 'ref'
$RunsDir = Join-Path $BenchRoot 'runs'

# Synchronizes the offline Rust registry artifact CRCs with the regenerated
# bundles under <BundlesDir>/<layout_hash>[_np]/bundle.crc32. Recomputes each
# entry CRC (entry_crc32 field zeroed) and the global header CRC (bytes 44..48
# zeroed) exactly like mh_abi::registry, writing a new registry file.
function Sync-RustRegistryArtifactCrcs {
    param([string]$RegistryPath, [string]$BundlesDir, [string]$OutPath)
    $py = @"
import os, struct, sys, zlib
reg_in, bundles_dir, reg_out = sys.argv[1], sys.argv[2], sys.argv[3]
data = bytearray(open(reg_in, "rb").read())
entry_count = struct.unpack_from("<I", data, 12)[0]
entry_size = struct.unpack_from("<I", data, 16)[0]
entries_off = struct.unpack_from("<I", data, 20)[0]
if entry_size != 184:
    raise SystemExit("unexpected registry entry_size %d" % entry_size)
updated = 0
for i in range(entry_count):
    off = entries_off + i * 184
    layout_hash = struct.unpack_from("<Q", data, off + 8)[0]
    crc = None
    for suffix in ("", "_np"):
        crc_path = os.path.join(bundles_dir, "%016x%s" % (layout_hash, suffix), "bundle.crc32")
        if os.path.isfile(crc_path):
            txt = open(crc_path, "r", encoding="utf-8", errors="replace").read().strip()
            if len(txt) >= 8:
                try:
                    crc = int(txt[:8], 16) & 0xFFFFFFFF
                except ValueError:
                    crc = None
            break
    if crc is None:
        continue
    cur = struct.unpack_from("<I", data, off + 180)[0]
    if cur != crc:
        struct.pack_into("<I", data, off + 180, crc)
        updated += 1
    entry = bytearray(data[off:off + 184])
    entry[128:132] = b"\x00\x00\x00\x00"
    struct.pack_into("<I", data, off + 128, zlib.crc32(bytes(entry)) & 0xFFFFFFFF)
tmp = bytearray(data)
tmp[44:48] = b"\x00\x00\x00\x00"
struct.pack_into("<I", data, 44, zlib.crc32(bytes(tmp)) & 0xFFFFFFFF)
open(reg_out, "wb").write(bytes(data))
print(updated)
"@
    $scriptPath = Join-Path $WorkDir 'sync_rust_registry.py'
    [System.IO.File]::WriteAllText($scriptPath, $py, (New-Object System.Text.UTF8Encoding($false)))
    $out = & python.exe -I $scriptPath $RegistryPath $BundlesDir $OutPath
    if ($LASTEXITCODE -ne 0) { throw "Sync-RustRegistryArtifactCrcs failed for $RegistryPath" }
    return [int]($out | Select-Object -Last 1)
}

function Resolve-RustPrepInputs {
    param(
        [string]$BundlesSrc,
        [string]$RegistrySrc,
        [string]$SidecarRsSrc,
        [string]$SidecarShSrc,
        [string]$GfxStateSrc,
        [string]$ExcludeReportsRoot
    )
    foreach ($pair in @(
        @('RustBundlesSrc', $BundlesSrc), @('RustRegistrySrc', $RegistrySrc),
        @('RustSidecarRsSrc', $SidecarRsSrc), @('RustSidecarShSrc', $SidecarShSrc),
        @('RustGfxStateSrc', $GfxStateSrc)
    )) {
        if ($pair[1] -and -not (Test-Path $pair[1])) {
            throw ("Rust Hito 5B input explicito no encontrado ({0}): {1}" -f $pair[0], $pair[1])
        }
    }

    $excludeFull = ''
    if ($ExcludeReportsRoot) {
        try { $excludeFull = [System.IO.Path]::GetFullPath($ExcludeReportsRoot) } catch { $excludeFull = '' }
    }
    $rootCandidates = New-Object System.Collections.Generic.List[string]
    $defaultPrep = Join-Path $RepoRoot 'build\prep_hito5b'
    if (Test-Path $defaultPrep) { $rootCandidates.Add($defaultPrep) }
    $buildDir = Join-Path $RepoRoot 'build'
    if (Test-Path $buildDir) {
        $benchParents = Get-ChildItem -Path $buildDir -Directory -Filter 'bench_*' -ErrorAction SilentlyContinue |
            Sort-Object LastWriteTime -Descending
        foreach ($bp in $benchParents) {
            $cand = Join-Path $bp.FullName 'work\warm_inputs_rs'
            if (-not (Test-Path (Join-Path $cand "cache\translated\$DxilCodegenRev"))) { continue }
            if ($excludeFull) {
                try {
                    $candFull = [System.IO.Path]::GetFullPath($cand)
                    if ($candFull.StartsWith($excludeFull, [System.StringComparison]::OrdinalIgnoreCase)) { continue }
                } catch { }
            }
            $rootCandidates.Add($cand)
        }
    }

    $resolvedBundles = ''
    $resolvedRegistry = ''
    $resolvedSidecarRs = ''
    $resolvedSidecarSh = ''
    $resolvedGfxState = ''
    $chosen = ''
    foreach ($root in @($rootCandidates | Select-Object -Unique)) {
        $b = ''
        foreach ($cand in @((Join-Path $root "cache2\$DxilCodegenRev"), (Join-Path $root "cache\translated\$DxilCodegenRev"))) {
            if (Test-Path $cand) { $b = $cand; break }
        }
        if (-not $b) { continue }
        $hasBundle = @(Get-ChildItem $b -Directory -ErrorAction SilentlyContinue |
            Where-Object { Test-Path (Join-Path $_.FullName 'meta.bin') })
        if ($hasBundle.Count -lt 1) { continue }
        $r = ''
        foreach ($cand in @((Join-Path $root 'registry_hito5b.bin'), (Join-Path $root 'logs\mesh_registry.bin'))) {
            if (Test-Path $cand) { $r = $cand; break }
        }
        if (-not $r) { continue }
        $sr = ''
        foreach ($cand in @((Join-Path $root 'logs\warmup\rs'), (Join-Path $root 'rs'))) {
            if (Test-Path $cand) { $sr = $cand; break }
        }
        $ss = ''
        foreach ($cand in @((Join-Path $root 'logs\warmup\shaders'), (Join-Path $root 'shaders'))) {
            if (Test-Path $cand) { $ss = $cand; break }
        }
        if (-not $sr -or -not $ss) { continue }
        $gs = ''
        foreach ($cand in @(
            (Join-Path $root "capture_cache\$DxilCodegenRev\983fa4a8d7cae8a3\gfx_state.bin"),
            (Join-Path $root 'capture_cache\v11\983fa4a8d7cae8a3\gfx_state.bin'),
            (Join-Path $b '983fa4a8d7cae8a3\gfx_state.bin')
        )) {
            if (Test-Path $cand) { $gs = $cand; break }
        }
        if (-not $gs) {
            $g = @(Get-ChildItem -Path $b -Recurse -Filter 'gfx_state.bin' -File -ErrorAction SilentlyContinue | Select-Object -First 1)
            if ($g.Count -gt 0) { $gs = $g[0].FullName }
        }
        $chosen = $root
        $resolvedBundles = $b
        $resolvedRegistry = $r
        $resolvedSidecarRs = $sr
        $resolvedSidecarSh = $ss
        $resolvedGfxState = $gs
        break
    }

    if ($BundlesSrc) { $resolvedBundles = $BundlesSrc }
    if ($RegistrySrc) { $resolvedRegistry = $RegistrySrc }
    if ($SidecarRsSrc) { $resolvedSidecarRs = $SidecarRsSrc }
    if ($SidecarShSrc) { $resolvedSidecarSh = $SidecarShSrc }
    if ($GfxStateSrc) { $resolvedGfxState = $GfxStateSrc }

    $missing = New-Object System.Collections.Generic.List[string]
    if (-not $resolvedBundles) { $missing.Add('-RustBundlesSrc (cache2\$DxilCodegenRev o cache\translated\$DxilCodegenRev con meta.bin)') }
    if (-not $resolvedRegistry) { $missing.Add('-RustRegistrySrc (registry_hito5b.bin o logs\mesh_registry.bin)') }
    if (-not $resolvedSidecarRs) { $missing.Add('-RustSidecarRsSrc (logs\warmup\rs o rs)') }
    if (-not $resolvedSidecarSh) { $missing.Add('-RustSidecarShSrc (logs\warmup\shaders o shaders)') }
    if (-not $resolvedGfxState) { $missing.Add('-RustGfxStateSrc (gfx_state.bin de 983fa4a8d7cae8a3)') }
    if ($missing.Count -gt 0) {
        throw ("No se pudieron resolver los insumos Rust Hito 5B (build\prep_hito5b o build\bench_*\work\warm_inputs_rs). Faltan: {0}. Pasa explicitamente -RustBundlesSrc/-RustRegistrySrc/-RustSidecarRsSrc/-RustSidecarShSrc/-RustGfxStateSrc o genera build\prep_hito5b con el warmup+prepare documentado en docs\BENCHMARK_HITO5B.md." -f ($missing -join ', '))
    }
    if ($chosen) { Write-Host ("      Rust inputs source: {0}" -f $chosen) }
    return [ordered]@{
        bundles = $resolvedBundles
        registry = $resolvedRegistry
        sidecar_rs = $resolvedSidecarRs
        sidecar_sh = $resolvedSidecarSh
        gfx_state = $resolvedGfxState
    }
}

$rustInputs = Resolve-RustPrepInputs -BundlesSrc $RustBundlesSrc -RegistrySrc $RustRegistrySrc -SidecarRsSrc $RustSidecarRsSrc -SidecarShSrc $RustSidecarShSrc -GfxStateSrc $RustGfxStateSrc -ExcludeReportsRoot $BenchRoot
$RustBundlesSrc = $rustInputs.bundles
$RustRegistrySrc = $rustInputs.registry
$RustSidecarRsSrc = $rustInputs.sidecar_rs
$RustSidecarShSrc = $rustInputs.sidecar_sh
$RustGfxStateSrc = $rustInputs.gfx_state

function Assert-True {
    param([bool]$Condition, [string]$Message)
    if (-not $Condition) { throw $Message }
}

function Write-Utf8File {
    param([string]$Path, [string]$Text)
    $dir = Split-Path -Parent $Path
    if ($dir -and -not (Test-Path $dir)) { New-Item -ItemType Directory -Force -Path $dir | Out-Null }
    [System.IO.File]::WriteAllText($Path, $Text, (New-Object System.Text.UTF8Encoding($false)))
}

function Get-Sha256Hex {
    param([string]$Path)
    $sha = [System.Security.Cryptography.SHA256]::Create()
    try {
        $bytes = [System.IO.File]::ReadAllBytes($Path)
        return (($sha.ComputeHash($bytes) | ForEach-Object { $_.ToString('x2') }) -join '')
    } finally { $sha.Dispose() }
}

function Get-Stats {
    param([double[]]$Values)
    $arr = @($Values | ForEach-Object { [double]$_ })
    Assert-True ($arr.Count -gt 0) 'Get-Stats: empty list'
    $sorted = @($arr | Sort-Object)
    $n = $sorted.Count
    if ($n % 2 -eq 1) {
        $median = [double]$sorted[[int](($n - 1) / 2)]
    } else {
        $median = ([double]$sorted[$n / 2 - 1] + [double]$sorted[$n / 2]) / 2.0
    }
    $m = $arr | Measure-Object -Average -Minimum -Maximum
    $mean = [double]$m.Average
    $std = 0.0
    if ($n -gt 1) {
        $sum = 0.0
        foreach ($x in $arr) { $sum += ($x - $mean) * ($x - $mean) }
        $std = [Math]::Sqrt($sum / ($n - 1))
    }
    return [ordered]@{
        n = $n
        median = [Math]::Round($median, 4)
        mean = [Math]::Round($mean, 4)
        std = [Math]::Round($std, 4)
        min = [Math]::Round([double]$m.Minimum, 4)
        max = [Math]::Round([double]$m.Maximum, 4)
    }
}

function Invoke-ProcTimed {
    param(
        [Parameter(Mandatory = $true)][string]$FileName,
        [string]$ArgLine = '',
        [string]$WorkingDirectory = $RepoRoot,
        [hashtable]$EnvVars = @{},
        [string]$LogPath = '',
        [int]$TimeoutMs = 300000
    )
    $psi = New-Object System.Diagnostics.ProcessStartInfo
    $psi.FileName = $FileName
    $psi.Arguments = $ArgLine
    $psi.WorkingDirectory = $WorkingDirectory
    $psi.UseShellExecute = $false
    $psi.CreateNoWindow = $true
    $psi.RedirectStandardOutput = $true
    $psi.RedirectStandardError = $true
    if ($EnvVars) {
        foreach ($k in @($EnvVars.Keys)) {
            if ($null -eq $EnvVars[$k]) {
                try { $psi.EnvironmentVariables.Remove([string]$k) } catch { }
            } else {
                $psi.EnvironmentVariables[[string]$k] = [string]$EnvVars[$k]
            }
        }
    }
    $p = New-Object System.Diagnostics.Process
    $p.StartInfo = $psi
    $sw = [System.Diagnostics.Stopwatch]::StartNew()
    if (-not $p.Start()) { throw "failed to start: $FileName $ArgLine" }
    $outTask = $p.StandardOutput.ReadToEndAsync()
    $errTask = $p.StandardError.ReadToEndAsync()
    if (-not $p.WaitForExit($TimeoutMs)) {
        try { $p.Kill() } catch { }
        throw "timeout ($TimeoutMs ms): $FileName $ArgLine"
    }
    $sw.Stop()
    $stdout = $outTask.Result
    $stderr = $errTask.Result
    $code = $p.ExitCode
    $p.Dispose()
    if ($LogPath) {
        $text = "COMMAND: $FileName $ArgLine`r`nCWD: $WorkingDirectory`r`nEXIT: $code`r`nWALL_MS: $([Math]::Round($sw.Elapsed.TotalMilliseconds, 3))`r`n--- STDOUT ---`r`n$stdout`r`n--- STDERR ---`r`n$stderr`r`n"
        Write-Utf8File -Path $LogPath -Text $text
    }
    return [pscustomobject]@{
        ExitCode = $code
        StdOut = $stdout
        StdErr = $stderr
        WallMs = $sw.Elapsed.TotalMilliseconds
    }
}

function Invoke-ProcTimedOrThrow {
    param(
        [string]$FileName,
        [string]$ArgLine = '',
        [string]$WorkingDirectory = $RepoRoot,
        [hashtable]$EnvVars = @{},
        [string]$LogPath = '',
        [int]$TimeoutMs = 300000
    )
    $r = Invoke-ProcTimed -FileName $FileName -ArgLine $ArgLine -WorkingDirectory $WorkingDirectory -EnvVars $EnvVars -LogPath $LogPath -TimeoutMs $TimeoutMs
    if ($r.ExitCode -ne 0) {
        $tail = ($r.StdErr + "`n" + $r.StdOut)
        if ($tail.Length -gt 1500) { $tail = $tail.Substring($tail.Length - 1500) }
        throw ("command failed (exit {0}): {1} {2}`n{3}`nlog: {4}" -f $r.ExitCode, $FileName, $ArgLine, $tail, $LogPath)
    }
    return $r
}

function Get-JsonFromLine {
    param([string]$Text, [string]$What = 'output')
    if (-not $Text) { throw "empty $What for JSON parsing" }
    $lines = @($Text -split "`r?`n" | Where-Object { $_.Trim().Length -gt 0 })
    for ($i = $lines.Count - 1; $i -ge 0; --$i) {
        $ln = $lines[$i].Trim()
        if ($ln.StartsWith('{') -and $ln.EndsWith('}')) {
            try { return $ln | ConvertFrom-Json } catch { }
        }
    }
    throw "no JSON line found in $What"
}

function Find-Dumpbin {
    $vswhere = "${env:ProgramFiles(x86)}\Microsoft Visual Studio\Installer\vswhere.exe"
    if (Test-Path $vswhere) {
        $inst = & $vswhere -latest -products * -requires Microsoft.VisualStudio.Component.VC.Tools.x86.x64 -property installationPath
        if ($inst) {
            $hit = Get-ChildItem -Path (Join-Path $inst 'VC\Tools\MSVC') -Recurse -Filter 'dumpbin.exe' -ErrorAction SilentlyContinue |
                Where-Object { $_.FullName -match 'Hostx64\\x64\\dumpbin\.exe$' } |
                Select-Object -First 1 -ExpandProperty FullName
            if ($hit) { return $hit }
        }
    }
    return $null
}

function Get-DllImports {
    param([string]$DumpbinPath, [string]$BinaryPath)
    if (-not $DumpbinPath -or -not (Test-Path $BinaryPath)) { return @() }
    $out = & $DumpbinPath /imports $BinaryPath 2>$null
    $dlls = New-Object System.Collections.Generic.List[string]
    foreach ($ln in $out) {
        if ($ln -match '^\s+([A-Za-z0-9._-]+\.dll)\s*$') {
            $dlls.Add($Matches[1])
        }
    }
    return @($dlls | Select-Object -Unique)
}

function Get-DllExportCount {
    param([string]$DumpbinPath, [string]$BinaryPath)
    if (-not $DumpbinPath -or -not (Test-Path $BinaryPath)) { return 0 }
    $out = & $DumpbinPath /exports $BinaryPath 2>$null
    $cnt = 0
    foreach ($ln in $out) {
        if ($ln -match '^\s+\d+\s+[0-9A-F]+\s+[0-9A-F]+\s+' -or $ln -match '^\s+\d+\s+[0-9A-F]+\s+\[NONAME\]') {
            $cnt++
        }
    }
    return $cnt
}

function Get-CaptureSummary {
    param([string]$Path)
    $res = [ordered]@{
        exists = (Test-Path $Path)
        variant_fast_count = 0
        variant_fallback_count = 0
        variant_tier0_count = 0
        tier0_dispatches = 0
        indirect_fast_count = 0
        emulated_dispatches = 0
        skipped_dispatches = 0
        pso_ok = 0
        pso_failed = 0
        error_events = 0
        loaded_pso_cache = $false
        loaded_pipeline_lib = $false
        loaded_meta_index = $false
        meta_index_hits = 0
        dxil_parse_count = 0
        fused_dispatches = 0
        max_fused_batch = 0
        topo_cache_hits = 0
        topo_cache_misses = 0
        hit_count = 0
        hit_pso_cache = 0
        hit_pipeline_lib = 0
        rejected_count = 0
        ignored_count = 0
    }
    if (-not $res.exists) { return $res }
    foreach ($ln in @(Get-Content -Path $Path -ErrorAction SilentlyContinue)) {
        if (-not $ln -or $ln.Trim().Length -eq 0) { continue }
        $ev = $null
        try { $ev = $ln | ConvertFrom-Json } catch { continue }
        $t = [string]$ev.type
        if ($t -eq 'log') {
            if ([string]$ev.level -eq 'error') { $res.error_events++ }
            $msg = [string]$ev.msg
            if ($msg -match 'variant=FAST') {
                $res.variant_fast_count++
                if ($msg -match 'indirect=1' -or $msg -match 'ExecuteIndirect\(DISPATCH_MESH\) emulado') {
                    $res.indirect_fast_count++
                }
            } elseif ($msg -match 'variant=FALLBACK') {
                $res.variant_fallback_count++
            } elseif ($msg -match 'variant=TIER0') {
                $res.variant_tier0_count++
                if ($msg -match 'tier0=1') { $res.tier0_dispatches++ }
            }
            if ($msg -match 'emu: pso_cache cargado') { $res.loaded_pso_cache = $true }
            if ($msg -match 'emu: pipeline_lib cargado') { $res.loaded_pipeline_lib = $true }
            if ($msg -match 'emu: meta_index cargado') { $res.loaded_meta_index = $true }
            if ($msg -match 'emu: meta_index hit') { $res.meta_index_hits++ }
            if ($msg -match 'ConvertMeshShader ok=') { $res.dxil_parse_count++ }
            if ($msg -match 'topo_cache=hit') { $res.topo_cache_hits++ }
            if ($msg -match 'topo_cache=miss') { $res.topo_cache_misses++ }
            if ($msg -match 'fused=1') { $res.fused_dispatches++ }
            if ($msg -match 'emu: barrier_fusion flush batch=(\d+)') {
                $bsz = [int]$Matches[1]
                if ($bsz -gt $res.max_fused_batch) { $res.max_fused_batch = $bsz }
            }
            if ($msg -match 'emu: pso_cache hit') { $res.hit_count++; $res.hit_pso_cache++ }
            if ($msg -match 'emu: pipeline_lib hit') { $res.hit_count++; $res.hit_pipeline_lib++ }
            if ($msg -match 'emu: pso_cache rechazado') { $res.rejected_count++ }
            if ($msg -match 'emu: pso_cache ignorado') { $res.ignored_count++ }
        } elseif ($t -eq 'dispatch_mesh') {
            if ($ev.PSObject.Properties.Name -contains 'emulated') {
                if ($ev.emulated -eq $true) { $res.emulated_dispatches++ } else { $res.skipped_dispatches++ }
            }
        } elseif ($t -eq 'execute_indirect_mesh') {
            $res.emulated_dispatches++
        } elseif ($t -eq 'pso') {
            if ($ev.PSObject.Properties.Name -contains 'ok') {
                if ($ev.ok -eq $true) { $res.pso_ok++ } else { $res.pso_failed++ }
            } else {
                $res.pso_ok++
            }
        } elseif ($t -eq 'pso_failed') {
            $res.pso_failed++
        }
    }
    return $res
}

function Copy-FilePreserveTimestamp {
    param([string]$Src, [string]$Dst)
    $dstDir = Split-Path -Parent $Dst
    if ($dstDir -and -not (Test-Path $dstDir)) { New-Item -ItemType Directory -Force -Path $dstDir | Out-Null }
    Copy-Item -LiteralPath $Src -Destination $Dst -Force
    $si = Get-Item -LiteralPath $Src
    $di = Get-Item -LiteralPath $Dst
    $di.LastWriteTimeUtc = $si.LastWriteTimeUtc
}

function Sanitize-Text {
    param([string]$Text)
    $s = $Text
    $escapeList = @(
        $BenchRoot,
        $RepoRoot,
        $CppRepoRoot,
        $env:USERPROFILE,
        $env:COMPUTERNAME
    ) | Where-Object { $_ -and $_.Length -ge 3 } | Sort-Object Length -Descending -Unique
    foreach ($tok in $escapeList) {
        $replacement = if ($tok -eq $env:COMPUTERNAME) { '<host>' } else { '<path>' }
        $s = $s.Replace($tok, $replacement)
        $s = $s.Replace($tok.Replace('\', '\\'), $replacement)
        $s = $s.Replace($tok.Replace('\', '/'), $replacement)
    }
    return $s
}

function Merge-Env {
    param([hashtable]$Base, [hashtable]$Overrides)
    $out = @{}
    foreach ($k in $Base.Keys) { $out[$k] = $Base[$k] }
    foreach ($k in $Overrides.Keys) { $out[$k] = $Overrides[$k] }
    return $out
}

# ---------------------------------------------------------------------------
# 1) Validate inputs and prepare clean workspace
# ---------------------------------------------------------------------------
Write-Host "[1/8] Validando artefactos y preparando $OutDir ..."
$RsProxyDll = Join-Path $RepoRoot 'target\release\d3d12.dll'
$RsWarmerExe = Join-Path $RepoRoot 'target\release\mesh_warmer.exe'
$CppBench = Join-Path $CppRepoRoot 'build\bench'
$CppProxyDll = Join-Path $CppRepoRoot 'build\bin\Release\d3d12.dll'
$CppWarmerExe = Join-Path $CppRepoRoot 'build\bin\Release\mesh_warmer.exe'
$CppDxcDir = Join-Path $CppRepoRoot 'build\bin\Release'
$MeshEmuProxyDll = Join-Path $CppBench 'work\meshemu_src\proxy\d3d12.dll'
$MeshEmuConvSrc = Join-Path $CppBench 'work\meshemu_src\converter'
function Resolve-FirstExisting {
    param([string[]]$Candidates)
    foreach ($c in $Candidates) {
        if ($c -and (Test-Path $c)) { return $c }
    }
    return $Candidates[0]
}

$MeshEmuDumpSrc = Join-Path $CppBench 'runs\meshemu_cold\meshemu\dump'
$MeshEmuCacheSrc = Resolve-FirstExisting @(
    (Join-Path $CppBench 'runs\meshemu_cold\meshemu\cache'),
    (Join-Path $RepoRoot 'build\bench_hito6\runs\Standard\meshemu_vs\meshemu\cache')
)
$HarnessExe = Join-Path $CppBench 'work\bin\bench_harness.exe'
$ShadersSrc = if (Test-Path (Join-Path $CppBench 'work\shaders\ps_simple_1.dxil')) {
    Join-Path $CppBench 'work\shaders'
} else {
    Resolve-FirstExisting @(
        (Join-Path $RepoRoot 'build\bench_hito6\runs\Standard\meshemu_vs'),
        (Join-Path $CppBench 'work\shaders')
    )
}
$AgilityCoreSrc = Resolve-FirstExisting @(
    (Join-Path $CppBench 'runs\mh_prewarmed\D3D12\D3D12Core.dll'),
    (Join-Path $RepoRoot 'build\bench_hito6\runs\Standard\meshemu_vs\D3D12\D3D12Core.dll')
)
$BundlesSrc = Resolve-FirstExisting @(
    (Join-Path $CppBench 'runs\mh_prewarmed\cache\translated\v11'),
    (Join-Path $RepoRoot 'build\bench_hito6\work\warm_inputs_cpp\cache\translated\v11')
)
$RegistrySrc = Resolve-FirstExisting @(
    (Join-Path $CppBench 'runs\mh_prewarmed\logs\mesh_registry.bin'),
    (Join-Path $RepoRoot 'build\bench_hito6\work\warm_inputs_cpp\logs\mesh_registry.bin')
)
$SidecarRsSrc = Resolve-FirstExisting @(
    (Join-Path $CppBench 'runs\mh_prep\logs\warmup_fast\rs'),
    (Join-Path $RepoRoot 'build\bench_hito6\work\warm_inputs_cpp\rs')
)
$SidecarShSrc = Resolve-FirstExisting @(
    (Join-Path $CppBench 'runs\mh_prep\logs\warmup_fast\shaders'),
    (Join-Path $RepoRoot 'build\bench_hito6\work\warm_inputs_cpp\shaders')
)
$RefScript = Join-Path $CppRepoRoot 'scripts\bench_reference.py'

$hasPrebuiltMeFb = (Test-Path (Join-Path $RepoRoot 'build\bench_v080\work\meshemu_fb_cache')) -or (Test-Path (Join-Path $CppBench 'work\meshemu_fb_cache'))
$requiredInputs = @(
    $RsProxyDll, $RsWarmerExe, $CppProxyDll, $CppWarmerExe, $CppDxcDir,
    $MeshEmuProxyDll, $MeshEmuConvSrc, $MeshEmuCacheSrc,
    $HarnessExe, $ShadersSrc, $AgilityCoreSrc, $BundlesSrc, $RegistrySrc,
    $SidecarRsSrc, $SidecarShSrc, $RefScript,
    $RustBundlesSrc, $RustRegistrySrc, $RustSidecarRsSrc, $RustSidecarShSrc,
    $RustGfxStateSrc
)
if (-not $hasPrebuiltMeFb) { $requiredInputs += $MeshEmuDumpSrc }
foreach ($p in $requiredInputs) {
    Assert-True (Test-Path $p) "Required input not found: $p"
}

if (Test-Path $BenchRoot) { Remove-Item -Recurse -Force $BenchRoot }
foreach ($d in @($BenchRoot, $WorkDir, $LogsDir, $RefDir, $RunsDir)) {
    New-Item -ItemType Directory -Force -Path $d | Out-Null
}
$rustRegistrySynced = Join-Path $WorkDir 'mesh_registry_rs_synced.bin'
$crcUpdates = Sync-RustRegistryArtifactCrcs -RegistryPath $RustRegistrySrc -BundlesDir $RustBundlesSrc -OutPath $rustRegistrySynced
if ($crcUpdates -gt 0) {
    Write-Host ("      Rust registry artifact_crc32 sincronizado con bundles {0} ({1} entradas)" -f $DxilCodegenRev, $crcUpdates)
}
$RustRegistrySrc = $rustRegistrySynced

$dumpbin = Find-Dumpbin
$binInfo = [ordered]@{
    rust_d3d12_dll = [ordered]@{
        bytes = (Get-Item $RsProxyDll).Length
        sha256 = Get-Sha256Hex $RsProxyDll
        imports = @(Get-DllImports -DumpbinPath $dumpbin -BinaryPath $RsProxyDll)
        export_count = Get-DllExportCount -DumpbinPath $dumpbin -BinaryPath $RsProxyDll
    }
    cpp_d3d12_dll = [ordered]@{
        bytes = (Get-Item $CppProxyDll).Length
        sha256 = Get-Sha256Hex $CppProxyDll
        imports = @(Get-DllImports -DumpbinPath $dumpbin -BinaryPath $CppProxyDll)
        export_count = Get-DllExportCount -DumpbinPath $dumpbin -BinaryPath $CppProxyDll
    }
    meshemu_d3d12_dll = [ordered]@{
        bytes = (Get-Item $MeshEmuProxyDll).Length
        sha256 = Get-Sha256Hex $MeshEmuProxyDll
    }
    rust_mesh_warmer = [ordered]@{
        bytes = (Get-Item $RsWarmerExe).Length
        sha256 = Get-Sha256Hex $RsWarmerExe
        imports = @(Get-DllImports -DumpbinPath $dumpbin -BinaryPath $RsWarmerExe)
    }
    cpp_mesh_warmer = [ordered]@{
        bytes = (Get-Item $CppWarmerExe).Length
        sha256 = Get-Sha256Hex $CppWarmerExe
        imports = @(Get-DllImports -DumpbinPath $dumpbin -BinaryPath $CppWarmerExe)
    }
}

$agilityVer = (Get-Item $AgilityCoreSrc).VersionInfo.FileVersion
$dxcExe = Join-Path $MeshEmuConvSrc 'dxc.exe'
$dxcVerRes = Invoke-ProcTimed -FileName $dxcExe -ArgLine '--version' -WorkingDirectory $RepoRoot
$dxcVersion = (($dxcVerRes.StdOut + ' ' + $dxcVerRes.StdErr) -split "`r?`n" | Where-Object { $_.Trim().Length -gt 0 } | Select-Object -First 1)
if (-not $dxcVersion) { $dxcVersion = 'unknown' }

Write-Host ("      Rust d3d12.dll: {0} B | exports={1} | sha256={2}" -f $binInfo.rust_d3d12_dll.bytes, $binInfo.rust_d3d12_dll.export_count, $binInfo.rust_d3d12_dll.sha256.Substring(0, 16))
Write-Host ("      C++  d3d12.dll: {0} B | exports={1} | sha256={2}" -f $binInfo.cpp_d3d12_dll.bytes, $binInfo.cpp_d3d12_dll.export_count, $binInfo.cpp_d3d12_dll.sha256.Substring(0, 16))
Write-Host ("      MeshEmu dll:    {0} B | sha256={1}" -f $binInfo.meshemu_d3d12_dll.bytes, $binInfo.meshemu_d3d12_dll.sha256.Substring(0, 16))

# GPU caps + CPU deterministic references (9x9 and 27x30)
$capsDir = Join-Path $WorkDir 'caps'
New-Item -ItemType Directory -Force -Path (Join-Path $capsDir 'D3D12') | Out-Null
Copy-Item $HarnessExe $capsDir -Force
Copy-FilePreserveTimestamp -Src $AgilityCoreSrc -Dst (Join-Path $capsDir 'D3D12\D3D12Core.dll')
$sysD3d = Join-Path $env:WINDIR 'System32\d3d12.dll'
$gpuCapsRes = Invoke-ProcTimedOrThrow -FileName (Join-Path $capsDir 'bench_harness.exe') -ArgLine ('"{0}" gpu caps 0 "{1}"' -f $sysD3d, (Join-Path $capsDir 'dummy.rgba')) -WorkingDirectory $capsDir -EnvVars @{ HARNESS_MS_GAME = '1'; HARNESS_GRID_X = '9'; HARNESS_GRID_Y = '9' } -LogPath (Join-Path $LogsDir 'caps_gpu.log')
$gpuCaps = Get-JsonFromLine -Text $gpuCapsRes.StdOut -What 'gpu caps'
Write-Host ("      GPU: {0} | real MeshShaderTier={1} | HighestSM={2}" -f $gpuCaps.adapter_name, $gpuCaps.MeshShaderTier, $gpuCaps.HighestShaderModel)

$cpuRef9 = Join-Path $RefDir 'cpu_ref_9x9.rgba'
$cpuRef27 = Join-Path $RefDir 'cpu_ref_27x30.rgba'
$r9 = Invoke-ProcTimedOrThrow -FileName 'python.exe' -ArgLine ('"{0}" --out "{1}" --grid-x 9 --grid-y 9' -f $RefScript, $cpuRef9) -WorkingDirectory $RepoRoot -LogPath (Join-Path $LogsDir 'cpu_ref_9x9.log')
$cpuRef9Json = Get-JsonFromLine -Text $r9.StdOut -What 'cpu_ref_9x9'
$r27 = Invoke-ProcTimedOrThrow -FileName 'python.exe' -ArgLine ('"{0}" --out "{1}" --grid-x 27 --grid-y 30' -f $RefScript, $cpuRef27) -WorkingDirectory $RepoRoot -LogPath (Join-Path $LogsDir 'cpu_ref_27x30.log')
$cpuRef27Json = Get-JsonFromLine -Text $r27.StdOut -What 'cpu_ref_27x30'

# Compile AS+MS cull shaders identically to refs/mesh-hybrid-cpp/scripts/run_benchmark.ps1
$workShaders = Join-Path $WorkDir 'shaders'
New-Item -ItemType Directory -Force -Path $workShaders | Out-Null
$asHlsl = @'
struct Payload { uint meshletIds[32]; };
groupshared Payload s_Payload;
[numthreads(32, 1, 1)]
void main(uint gtid : SV_GroupThreadID, uint3 gid : SV_GroupID)
{
    bool visible = (((gid.x + gid.y) & 1) == 0) && (gtid == 0);
    uint count = WaveActiveCountBits(visible);
    if (visible) {
        s_Payload.meshletIds[0] = (gid.y << 16) | gid.x;
    }
    DispatchMesh(count, 1, 1, s_Payload);
}
'@
$msCullHlsl = @'
struct Payload { uint meshletIds[32]; };
struct VOut { float4 pos : SV_Position; float2 uv : TEXCOORD0; float3 unused : TEXCOORD1; };
cbuffer CB : register(b0) { float4 xform; uint groupsX; };
[outputtopology("triangle")]
[numthreads(128, 1, 1)]
void main(uint gtid : SV_GroupThreadID, uint3 gid : SV_GroupID, in payload Payload payload,
          out vertices VOut verts[64], out indices uint3 tris[98])
{
    uint packed = payload.meshletIds[0];
    uint gx = packed & 0xFFFFu;
    uint gy = (packed >> 16) & 0xFFFFu;
    uint numTris = (gx & 1) ? 90 : 98;
    SetMeshOutputCounts(64, numTris);
    if (gtid < 64) {
        float2 p = float2(gx * 7 + (gtid % 8), gy * 7 + (gtid / 8));
        verts[gtid].pos = float4(p * xform.xy + xform.zw, 0.5, 1);
        verts[gtid].uv = p / 64.0;
        verts[gtid].unused = float3(p, gx);
    }
    if (gtid < numTris) {
        uint q = gtid / 2, x = q % 7, y = q / 7, v = y * 8 + x;
        tris[gtid] = (gtid & 1) ? uint3(v + 1, v + 9, v + 8) : uint3(v, v + 1, v + 8);
    }
}
'@
Write-Utf8File -Path (Join-Path $workShaders 'as_cull.hlsl') -Text $asHlsl
Write-Utf8File -Path (Join-Path $workShaders 'ms_cull.hlsl') -Text $msCullHlsl
[void](Invoke-ProcTimedOrThrow -FileName $dxcExe -ArgLine '-nologo -T as_6_5 -E main as_cull.hlsl -Fo as_cull.dxil' -WorkingDirectory $workShaders -LogPath (Join-Path $LogsDir 'compile_as_cull.log'))
[void](Invoke-ProcTimedOrThrow -FileName $dxcExe -ArgLine '-nologo -T ms_6_5 -E main ms_cull.hlsl -Fo ms_cull.dxil' -WorkingDirectory $workShaders -LogPath (Join-Path $LogsDir 'compile_ms_cull.log'))

# Build/reuse MeshEmu fallback cache (1 pair: ms_game + ps_simple with MESHEMU_NO_VS_MODE=1)
$meFbCache = Join-Path $WorkDir 'meshemu_fb_cache'
New-Item -ItemType Directory -Force -Path $meFbCache | Out-Null
if ((Test-SuiteWanted 'Standard') -or (Test-SuiteWanted 'Large')) {
    $prebuiltFb = $null
    foreach ($cand in @(
        (Join-Path $RepoRoot 'build\bench_v080\work\meshemu_fb_cache'),
        (Join-Path $CppBench 'work\meshemu_fb_cache')
    )) {
        if ((Test-Path $cand) -and @(Get-ChildItem -Path $cand -Filter '*.cs10.dxil' -File -ErrorAction SilentlyContinue).Count -ge 1) {
            $prebuiltFb = $cand
            break
        }
    }
    if ($prebuiltFb) {
        Copy-Item -Recurse -Force (Join-Path $prebuiltFb '*') $meFbCache
        Write-Host "      Reusing prebuilt MeshEmu fallback cache: $prebuiltFb"
    } else {
        $meConvWork = Join-Path $WorkDir 'meshemu_conv'
        Copy-Item -Recurse -Force $MeshEmuConvSrc $meConvWork
        $meFbDump = Join-Path $WorkDir 'meshemu_fb_dump'
        New-Item -ItemType Directory -Force -Path $meFbDump | Out-Null
        $msPrefix = 'df9663dd09a141052f22c4b034907f05'
        $psPrefix = '4a933e50e155a45e1bbd2e20fe2b534b'
        Copy-Item (Join-Path $MeshEmuDumpSrc "$msPrefix.ms.dxil") $meFbDump -Force
        Copy-Item (Join-Path $MeshEmuDumpSrc "$psPrefix.ps.dxil") $meFbDump -Force
        Copy-Item (Join-Path $MeshEmuDumpSrc "${msPrefix}_${psPrefix}.pair") $meFbDump -Force
        $meConvRes = Invoke-ProcTimedOrThrow -FileName 'python.exe' -ArgLine ('-I "{0}" "{1}" "{2}"' -f (Join-Path $meConvWork 'convert.py'), $meFbDump, $meFbCache) -WorkingDirectory $WorkDir -EnvVars @{ MESHEMU_NO_VS_MODE = '1' } -LogPath (Join-Path $LogsDir 'meshemu_fb_convert.log')
        Assert-True (($meConvRes.StdOut + $meConvRes.StdErr) -match '1 converted, 0 failed') 'meshemu_fallback convert.py failed'
    }
}

# Generate fresh pso_cache.bin + pipeline_lib.bin using Rust and C++ warmers.
# Rust Hito 5B: 16 bundles x 5 stages (cs_fast, cs_fallback, vs_fast, vs_fallback, vs_tier0) = 80 PSOs.
# C++ legacy:   16 bundles x 4 stages (no vs_tier0) = 64 PSOs.
$warmInputsRs = Join-Path $WorkDir 'warm_inputs_rs'
$warmInputsCpp = Join-Path $WorkDir 'warm_inputs_cpp'
foreach ($wdInput in @($warmInputsRs, $warmInputsCpp)) {
    $subRev = if ($wdInput -eq $warmInputsRs) { $DxilCodegenRev } else { 'v11' }
    New-Item -ItemType Directory -Force -Path (Join-Path $wdInput "cache\translated\$subRev"), (Join-Path $wdInput 'logs'), (Join-Path $wdInput 'rs'), (Join-Path $wdInput 'shaders') | Out-Null
}
Copy-Item -Recurse -Force (Join-Path $RustBundlesSrc '*') (Join-Path $warmInputsRs "cache\translated\$DxilCodegenRev")
Copy-Item -Force $RustRegistrySrc (Join-Path $warmInputsRs 'logs\mesh_registry.bin')
Copy-Item -Force (Join-Path $RustSidecarRsSrc '*') (Join-Path $warmInputsRs 'rs')
Copy-Item -Force (Join-Path $RustSidecarShSrc '*') (Join-Path $warmInputsRs 'shaders')
foreach ($bd in @(Get-ChildItem (Join-Path $warmInputsRs "cache\translated\$DxilCodegenRev") -Directory)) {
    if (-not (Test-Path (Join-Path $bd.FullName 'gfx_state.bin'))) {
        Copy-Item -Force $RustGfxStateSrc (Join-Path $bd.FullName 'gfx_state.bin')
    }
}
Copy-Item -Recurse -Force (Join-Path $BundlesSrc '*') (Join-Path $warmInputsCpp 'cache\translated\v11')
Copy-Item -Force $RegistrySrc (Join-Path $warmInputsCpp 'logs\mesh_registry.bin')
Copy-Item -Force (Join-Path $SidecarRsSrc '*') (Join-Path $warmInputsCpp 'rs')
Copy-Item -Force (Join-Path $SidecarShSrc '*') (Join-Path $warmInputsCpp 'shaders')

$cacheRsDir = Join-Path $WorkDir 'cache_rs'
$cacheCppDir = Join-Path $WorkDir 'cache_cpp'
foreach ($pair in @(
    @{ Name = 'rs';  Exe = $RsWarmerExe;  Out = $cacheRsDir;  Inputs = $warmInputsRs;  ExpectedPsos = 80; SidecarRs = $RustSidecarRsSrc;  SidecarSh = $RustSidecarShSrc },
    @{ Name = 'cpp'; Exe = $CppWarmerExe; Out = $cacheCppDir; Inputs = $warmInputsCpp; ExpectedPsos = 80; SidecarRs = $SidecarRsSrc;      SidecarSh = $SidecarShSrc }
)) {
    $wd = Join-Path $WorkDir ("warmer_" + $pair.Name)
    New-Item -ItemType Directory -Force -Path (Join-Path $wd 'D3D12'), $pair.Out, (Join-Path $pair.Out 'logs') | Out-Null
    Copy-FilePreserveTimestamp -Src $AgilityCoreSrc -Dst (Join-Path $wd 'D3D12\D3D12Core.dll')
    Copy-Item (Join-Path $CppDxcDir 'dxcompiler.dll') $wd -Force
    Copy-Item (Join-Path $CppDxcDir 'dxil.dll') $wd -Force
    Copy-Item $pair.Exe (Join-Path $wd 'mesh_warmer.exe') -Force
    $repPath = Join-Path $pair.Out 'warmer_report.json'
    $pcPath = Join-Path $pair.Out 'pso_cache.bin'
    $plPath = Join-Path $pair.Out 'pipeline_lib.bin'
    $args = '--registry "{0}" --cache-root "{1}" --log-dir "{2}" --report "{3}" --pso-cache "{4}" --pipeline-lib "{5}" --exe-name bench_harness.exe --rs-dir "{6}" --shaders-dir "{7}" --sdk-version 618 --sdk-path .\D3D12\' -f (Join-Path $pair.Inputs 'logs\mesh_registry.bin'), (Join-Path $pair.Inputs 'cache\translated'), (Join-Path $pair.Out 'logs'), $repPath, $pcPath, $plPath, $pair.SidecarRs, $pair.SidecarSh
    [void](Invoke-ProcTimedOrThrow -FileName (Join-Path $wd 'mesh_warmer.exe') -ArgLine $args -WorkingDirectory $wd -EnvVars @{ MESH_HYBRID_PSO_CACHE = $null } -LogPath (Join-Path $LogsDir ("warmer_" + $pair.Name + '.log')))
    $wr = Get-Content -Raw -Path $repPath | ConvertFrom-Json
    Assert-True ([int]$wr.psos_compiled -eq [int]$pair.ExpectedPsos -and [int]$wr.psos_failed -eq 0) ("warmer " + $pair.Name + " failed PSOs: compiled=" + $wr.psos_compiled + " failed=" + $wr.psos_failed + " expected=" + $pair.ExpectedPsos)
    Assert-True ([string]$wr.commit_status -eq 'ok') ("warmer " + $pair.Name + " commit not ok")
    Assert-True ([bool]$wr.pso_cache_written -and [bool]$wr.pipeline_lib_written) ("warmer " + $pair.Name + " missing cache output")
    if ($pair.Name -eq 'rs') {
        Assert-True ([int]$wr.bundles_valid -eq 16 -and [int]$wr.bundles_invalid -eq 0) ("warmer rs invalid bundles: " + $wr.bundles_invalid)
    }
    Write-Host ("      Warmer {0,-3}: {1}/{1} PSOs | pso_cache={2} B | pipeline_lib={3} B | time={4} ms" -f $pair.Name, [int]$wr.psos_compiled, (Get-Item $pcPath).Length, (Get-Item $plPath).Length, $wr.total_time_ms)
}

function New-RunDir {
    param([string]$SubPath, [string]$DllSrc, [string]$Kind, [string]$CacheMode, [string]$PsoCacheSrc = '', [string]$PipeLibSrc = '')
    $dir = Join-Path $RunsDir $SubPath
    if (Test-Path $dir) { Remove-Item -Recurse -Force $dir }
    New-Item -ItemType Directory -Force -Path (Join-Path $dir 'D3D12') | Out-Null
    Copy-FilePreserveTimestamp -Src $AgilityCoreSrc -Dst (Join-Path $dir 'D3D12\D3D12Core.dll')
    Copy-Item $HarnessExe $dir -Force
    Copy-Item $DllSrc (Join-Path $dir 'd3d12.dll') -Force
    Get-ChildItem $ShadersSrc -Filter '*.dxil' -File | ForEach-Object { Copy-Item $_.FullName $dir -Force }
    Copy-Item (Join-Path $workShaders 'as_cull.dxil') $dir -Force
    Copy-Item (Join-Path $workShaders 'ms_cull.dxil') $dir -Force
    if ($Kind -eq 'meshemu') {
        $meCacheDst = Join-Path $dir 'meshemu\cache'
        New-Item -ItemType Directory -Force -Path $meCacheDst | Out-Null
        if ($CacheMode -eq 'fallback') {
            Copy-Item -Recurse -Force (Join-Path $meFbCache '*') $meCacheDst
        } else {
            Copy-Item -Recurse -Force (Join-Path $MeshEmuCacheSrc '*') $meCacheDst
        }
    } else {
        Copy-Item (Join-Path $CppDxcDir 'dxcompiler.dll') $dir -Force
        Copy-Item (Join-Path $CppDxcDir 'dxil.dll') $dir -Force
        $subRev = if ($Kind -eq 'rust') { $DxilCodegenRev } else { 'v11' }
        New-Item -ItemType Directory -Force -Path (Join-Path $dir "cache\translated\$subRev"), (Join-Path $dir 'logs') | Out-Null
        if ($CacheMode -eq 'fast' -or $CacheMode -eq 'cold') {
            $bSrc = if ($Kind -eq 'rust') { $RustBundlesSrc } else { $BundlesSrc }
            $rSrc = if ($Kind -eq 'rust') { $RustRegistrySrc } else { $RegistrySrc }
            Copy-Item -Recurse -Force (Join-Path $bSrc '*') (Join-Path $dir "cache\translated\$subRev")
            Copy-Item -Force $rSrc (Join-Path $dir 'logs\mesh_registry.bin')
            if ($Kind -eq 'rust') {
                foreach ($bd in @(Get-ChildItem (Join-Path $dir "cache\translated\$subRev") -Directory)) {
                    if (-not (Test-Path (Join-Path $bd.FullName 'gfx_state.bin'))) {
                        Copy-Item -Force $RustGfxStateSrc (Join-Path $bd.FullName 'gfx_state.bin')
                    }
                }
            }
        }
        if ($PsoCacheSrc) { Copy-Item -Force $PsoCacheSrc (Join-Path $dir 'cache\pso_cache.bin') }
        if ($PipeLibSrc) {
            Copy-Item -Force $PipeLibSrc (Join-Path $dir 'cache\pipeline_lib.bin')
            $siblingMeta = Join-Path (Split-Path -Parent $PipeLibSrc) 'meta_index.bin'
            if (Test-Path $siblingMeta) {
                Copy-Item -Force $siblingMeta (Join-Path $dir 'cache\meta_index.bin')
            }
        }
    }
    return $dir
}

function Run-ThroughputMode {
    param(
        [string]$ModeName,
        [int]$GridX,
        [int]$GridY,
        [bool]$IsIndirect,
        [int]$NumFrames,
        [int]$NumWarmup,
        [int]$NumRepeats,
        [string]$RefRgba,
        [int]$RefCovered,
        [array]$ConfigSpecs,
        [int]$WarmupFrames = 1,
        [bool]$RequireFusion = $false
    )
    Write-Host ("      Mode {0}: {1}x{2} indirect={3} N={4} warmup={5} repeats={6} ..." -f $ModeName, $GridX, $GridY, $IsIndirect, $NumFrames, $NumWarmup, $NumRepeats)
    $baseEnv = @{
        HARNESS_MS_GAME = '1'
        HARNESS_WARMUP = [string]$NumWarmup
        HARNESS_GRID_X = [string]$GridX
        HARNESS_GRID_Y = [string]$GridY
        HARNESS_DISPATCH_MODE = $(if ($IsIndirect) { 'indirect' } else { $null })
        HARNESS_INDIRECT_MAX_COUNT = $(if ($IsIndirect) { '1' } else { $null })
        HARNESS_PSO_COUNT = $(if ($IsIndirect) { '1' } else { $null })
        HARNESS_AS_SHADER = $null
        HARNESS_MS_SHADER = $null
        MESH_HYBRID_CAPTURE = $null
        MESH_HYBRID_DUMP = $null
        MESH_HYBRID_AUTO_FAST = $null
        MESH_HYBRID_NO_PSO_CACHE = $null
        MESH_HYBRID_BARRIER_FUSION = $null
        MESH_HYBRID_TIER0 = $null
        MESH_HYBRID_PACKED_ATTR = $null
        MESH_HYBRID_TOPO_CACHE = $null
        MESHEMU_NO_VS_MODE = $null
    }

    $states = @{}
    foreach ($sp in $ConfigSpecs) {
        $dir = New-RunDir -SubPath ("$ModeName\" + $sp.Name) -DllSrc $sp.Dll -Kind $sp.Kind -CacheMode $sp.CacheMode
        $wEnv = Merge-Env $baseEnv @{}
        if ($sp.ContainsKey('Env') -and $sp.Env) {
            $wEnv = Merge-Env $wEnv $sp.Env
        }
        if ($sp.Kind -eq 'meshemu') {
            if ($sp.CacheMode -eq 'fallback') { $wEnv['MESHEMU_NO_VS_MODE'] = '1' }
        } else {
            $wLogDir = Join-Path $dir 'logs\warmup'
            New-Item -ItemType Directory -Force -Path $wLogDir | Out-Null
            $wEnv['MESH_HYBRID_CACHE_DIR'] = Join-Path $dir 'cache\translated'
            $wEnv['MESH_HYBRID_LOG_DIR'] = $wLogDir
            $wEnv['MESH_HYBRID_CAPTURE'] = '1'
            if ($sp.CacheMode -eq 'fast') {
                $wEnv['MESH_HYBRID_REGISTRY'] = Join-Path $dir 'logs\mesh_registry.bin'
                $wEnv['MESH_HYBRID_AUTO_FAST'] = $null
            } else {
                $wEnv['MESH_HYBRID_REGISTRY'] = $null
                $wEnv['MESH_HYBRID_AUTO_FAST'] = '0'
            }
        }
        $wEnv['HARNESS_WARMUP'] = '0'
        $wOut = Join-Path $dir 'warmup.rgba'
        $wRes = Invoke-ProcTimedOrThrow -FileName (Join-Path $dir 'bench_harness.exe') -ArgLine ('"{0}" gpu direct {1} "{2}"' -f (Join-Path $dir 'd3d12.dll'), $WarmupFrames, $wOut) -WorkingDirectory $dir -EnvVars $wEnv -LogPath (Join-Path $LogsDir ("${ModeName}_" + $sp.Name + '_warmup.log'))
        $wj = Get-JsonFromLine -Text $wRes.StdOut -What "$ModeName $($sp.Name) warmup"
        Assert-True ([int]$wj.covered_pixels -eq $RefCovered) "$ModeName $($sp.Name) warmup covered=$($wj.covered_pixels) != $RefCovered"
        $wCap = $null
        if ($sp.Kind -ne 'meshemu') {
            $wLogDir = Join-Path $dir 'logs\warmup'
            $failed = @(Get-ChildItem (Join-Path $wLogDir 'failed') -File -ErrorAction SilentlyContinue)
            Assert-True ($failed.Count -eq 0) "$ModeName $($sp.Name) warmup has failed files"
            $wCap = Get-CaptureSummary -Path (Join-Path $wLogDir 'capture.jsonl')
            Assert-True ($wCap.exists) "$ModeName $($sp.Name) warmup missing capture.jsonl"
            Assert-True ($wCap.pso_failed -eq 0) "$ModeName $($sp.Name) warmup pso_failed=$($wCap.pso_failed)"
            Assert-True ($wCap.skipped_dispatches -eq 0) "$ModeName $($sp.Name) warmup skipped_dispatches=$($wCap.skipped_dispatches)"
            if ($sp.CacheMode -eq 'fast') {
                $tier0Force = ($sp.ContainsKey('Env') -and $sp.Env -and $sp.Env.ContainsKey('MESH_HYBRID_TIER0') -and $sp.Env['MESH_HYBRID_TIER0'] -eq 'force')
                if ($tier0Force) {
                    Assert-True ($wCap.variant_tier0_count -ge 1) "$ModeName $($sp.Name) warmup missing variant=TIER0"
                    Assert-True ($wCap.tier0_dispatches -ge 1) "$ModeName $($sp.Name) warmup missing tier0=1"
                    Assert-True ($wCap.variant_fast_count -eq 0) "$ModeName $($sp.Name) warmup unexpected variant=FAST under TIER0 force"
                } else {
                    Assert-True ($wCap.variant_fast_count -ge 1) "$ModeName $($sp.Name) warmup missing variant=FAST"
                }
                # Hito 6: verify that each row exercises the path it claims.
                if ($sp.ContainsKey('Env') -and $sp.Env -and $sp.Env.ContainsKey('MESH_HYBRID_TOPO_CACHE')) {
                    $topoTouches = $wCap.topo_cache_hits + $wCap.topo_cache_misses
                    if ($sp.Env['MESH_HYBRID_TOPO_CACHE'] -eq 'auto') {
                        Assert-True ($topoTouches -ge 1) "$ModeName $($sp.Name) warmup expected topo_cache hit/miss events (Tier-0 Indexed), got 0"
                    } else {
                        Assert-True ($topoTouches -eq 0) "$ModeName $($sp.Name) warmup expected topo_cache=off (Dynamic) but saw $topoTouches topo events"
                    }
                }
            } else {
                Assert-True ($wCap.variant_fallback_count -ge 1) "$ModeName $($sp.Name) warmup missing variant=FALLBACK"
            }
            if ($RequireFusion -and $sp.Name -eq 'rs_dynamic') {
                Assert-True ($wCap.fused_dispatches -ge 1) "$ModeName $($sp.Name) warmup expected fused_dispatches >= 1, got $($wCap.fused_dispatches)"
                Assert-True ($wCap.max_fused_batch -ge $WarmupFrames) "$ModeName $($sp.Name) warmup expected max_fused_batch >= $WarmupFrames, got $($wCap.max_fused_batch)"
                Write-Host ("        [probe] {0} {1}: fused={2} max_fused_batch={3}" -f $ModeName, $sp.Name, $wCap.fused_dispatches, $wCap.max_fused_batch)
            }
        }
        $states[$sp.Name] = [pscustomobject]@{
            Spec = $sp
            Dir = $dir
            WarmCap = $wCap
            GpuUs = New-Object System.Collections.Generic.List[double]
            CpuUs = New-Object System.Collections.Generic.List[double]
            WallMs = New-Object System.Collections.Generic.List[double]
            Hashes = New-Object System.Collections.Generic.List[string]
            MaxDelta = 0
            MaxBig = 0
        }
    }

    $directReferenceHash = ''
    if ($IsIndirect) {
        $refHashes = New-Object System.Collections.Generic.List[string]
        $refAdapters = New-Object System.Collections.Generic.List[string]
        foreach ($spRef in $ConfigSpecs) {
            if ($spRef.Kind -ne 'rust') { continue }
            $dirRef = $states[$spRef.Name].Dir
            $refLogDir = Join-Path $dirRef 'logs\direct_ref'
            New-Item -ItemType Directory -Force -Path $refLogDir | Out-Null
            $refEnv = Merge-Env $baseEnv @{}
            if ($spRef.ContainsKey('Env') -and $spRef.Env) {
                $refEnv = Merge-Env $refEnv $spRef.Env
            }
            $refEnv['HARNESS_DISPATCH_MODE'] = $null
            $refEnv['HARNESS_INDIRECT_MAX_COUNT'] = $null
            $refEnv['HARNESS_PSO_COUNT'] = $null
            $refEnv['HARNESS_WARMUP'] = '0'
            $refEnv['MESH_HYBRID_CAPTURE'] = $null
            $refEnv['MESH_HYBRID_DUMP'] = $null
            $refEnv['MESH_HYBRID_CACHE_DIR'] = Join-Path $dirRef 'cache\translated'
            $refEnv['MESH_HYBRID_LOG_DIR'] = $refLogDir
            if ($spRef.CacheMode -eq 'fast') {
                $refEnv['MESH_HYBRID_REGISTRY'] = Join-Path $dirRef 'logs\mesh_registry.bin'
                $refEnv['MESH_HYBRID_AUTO_FAST'] = $null
            } else {
                $refEnv['MESH_HYBRID_REGISTRY'] = $null
                $refEnv['MESH_HYBRID_AUTO_FAST'] = '0'
            }
            $refOut = Join-Path $dirRef ("direct_ref_" + $spRef.Name + ".rgba")
            $refRes = Invoke-ProcTimedOrThrow -FileName (Join-Path $dirRef 'bench_harness.exe') -ArgLine ('"{0}" gpu direct 1 "{1}"' -f (Join-Path $dirRef 'd3d12.dll'), $refOut) -WorkingDirectory $dirRef -EnvVars $refEnv -LogPath (Join-Path $LogsDir ("${ModeName}_" + $spRef.Name + '_direct_ref.log'))
            $rj = Get-JsonFromLine -Text $refRes.StdOut -What "$ModeName $($spRef.Name) direct_ref"
            Assert-True ([string]$rj.mode -eq 'direct') "$ModeName $($spRef.Name) direct_ref mode=$($rj.mode) != direct"
            Assert-True ([string]$rj.dispatch_mode -ne 'indirect') "$ModeName $($spRef.Name) direct_ref dispatch_mode inesperado: $($rj.dispatch_mode)"
            Assert-True ([int]$rj.grid_x -eq $GridX -and [int]$rj.grid_y -eq $GridY) "$ModeName $($spRef.Name) direct_ref grid=$($rj.grid_x)x$($rj.grid_y) != ${GridX}x${GridY}"
            $rh = [string]$rj.pixel_hash
            Assert-True ($rh -match '^0x[0-9a-fA-F]{16}$') "$ModeName $($spRef.Name) direct_ref pixel_hash invalido: '$rh'"
            $refHashes.Add($rh)
            $refAdapters.Add([string]$rj.adapter_name)
        }
        Assert-True ($refHashes.Count -ge 1) "${ModeName}: sin warmups directos Rust para direct_reference_hash"
        $refUniq = @($refHashes | Select-Object -Unique)
        Assert-True ($refUniq.Count -eq 1) ("${ModeName}: warmups directos Rust no coinciden: {0}" -f (@($refHashes) -join ', '))
        $refAdapterUniq = @($refAdapters | Select-Object -Unique | Where-Object { $_ })
        Assert-True ($refAdapterUniq.Count -le 1) ("${ModeName}: warmups directos en GPUs distintas: {0}" -f (@($refAdapters) -join ', '))
        $directReferenceHash = [string]$refUniq[0]
        Write-Host ("        [direct_ref] {0}: hash={1} (warmups directos misma sesion/GPU)" -f $ModeName, $directReferenceHash)
    }

    for ($rep = 1; $rep -le $NumRepeats; $rep++) {
        $order = @($ConfigSpecs)
        if (($rep % 2) -eq 0) { [array]::Reverse($order) }
        foreach ($sp in $order) {
            $st = $states[$sp.Name]
            $dir = $st.Dir
            $rEnv = Merge-Env $baseEnv @{}
            if ($sp.ContainsKey('Env') -and $sp.Env) {
                $rEnv = Merge-Env $rEnv $sp.Env
            }
            if ($sp.Kind -eq 'meshemu') {
                if ($sp.CacheMode -eq 'fallback') { $rEnv['MESHEMU_NO_VS_MODE'] = '1' }
            } else {
                $rLogDir = Join-Path $dir ("logs\rep$rep")
                New-Item -ItemType Directory -Force -Path $rLogDir | Out-Null
                $rEnv['MESH_HYBRID_CACHE_DIR'] = Join-Path $dir 'cache\translated'
                $rEnv['MESH_HYBRID_LOG_DIR'] = $rLogDir
                $rEnv['MESH_HYBRID_CAPTURE'] = $null
                if ($sp.CacheMode -eq 'fast') {
                    $rEnv['MESH_HYBRID_REGISTRY'] = Join-Path $dir 'logs\mesh_registry.bin'
                    $rEnv['MESH_HYBRID_AUTO_FAST'] = $null
                } else {
                    $rEnv['MESH_HYBRID_REGISTRY'] = $null
                    $rEnv['MESH_HYBRID_AUTO_FAST'] = '0'
                }
            }
            $outRgba = Join-Path $dir "rep$rep.rgba"
            $res = Invoke-ProcTimedOrThrow -FileName (Join-Path $dir 'bench_harness.exe') -ArgLine ('"{0}" gpu direct {1} "{2}"' -f (Join-Path $dir 'd3d12.dll'), $NumFrames, $outRgba) -WorkingDirectory $dir -EnvVars $rEnv -LogPath (Join-Path $LogsDir ("${ModeName}_" + $sp.Name + "_rep$rep.log")) -TimeoutMs 600000
            $hj = Get-JsonFromLine -Text $res.StdOut -What "$ModeName $($sp.Name) rep$rep"
            Assert-True ([int]$hj.dispatches -eq $NumFrames) "$ModeName $($sp.Name) rep$rep dispatches=$($hj.dispatches) != $NumFrames"
            Assert-True ([int]$hj.covered_pixels -eq $RefCovered) "$ModeName $($sp.Name) rep$rep covered=$($hj.covered_pixels) != $RefCovered"
            if ($IsIndirect) {
                Assert-True ([string]$hj.dispatch_mode -eq 'indirect') "$ModeName $($sp.Name) rep$rep dispatch_mode=$($hj.dispatch_mode) != indirect"
                Assert-True ($directReferenceHash -match '^0x[0-9a-fA-F]{16}$') "${ModeName}: direct_reference_hash invalido antes de comparar"
                Assert-True ([string]$hj.pixel_hash -eq $directReferenceHash) ("$ModeName $($sp.Name) rep$rep pixel_hash=$($hj.pixel_hash) != direct_reference_hash=$directReferenceHash")
            }
            $cmpRes = Invoke-ProcTimedOrThrow -FileName 'python.exe' -ArgLine ('"{0}" --compare "{1}" "{2}"' -f $RefScript, $RefRgba, $outRgba) -WorkingDirectory $RepoRoot -LogPath (Join-Path $LogsDir ("${ModeName}_" + $sp.Name + "_rep$rep.cmp.log"))
            $cmp = Get-JsonFromLine -Text $cmpRes.StdOut -What "$ModeName $($sp.Name) rep$rep compare"
            Assert-True ([bool]$cmp.pass -and [int]$cmp.big_pixels_gt2 -eq 0) "$ModeName $($sp.Name) rep$rep pixel compare FAIL (big=$($cmp.big_pixels_gt2))"
            if ($sp.Kind -ne 'meshemu') {
                $failed = @(Get-ChildItem (Join-Path $dir ("logs\rep$rep\failed")) -File -ErrorAction SilentlyContinue)
                Assert-True ($failed.Count -eq 0) "$ModeName $($sp.Name) rep$rep has failed files"
            }
            $st.GpuUs.Add([double]$hj.gpu_us_per_dispatch)
            $st.CpuUs.Add([double]$hj.cpu_us_per_dispatch)
            $st.WallMs.Add([double]$hj.wall_ms_total)
            $st.Hashes.Add([string]$hj.pixel_hash)
            if ([int]$cmp.max_channel_delta -gt $st.MaxDelta) { $st.MaxDelta = [int]$cmp.max_channel_delta }
            if ([int]$cmp.big_pixels_gt2 -gt $st.MaxBig) { $st.MaxBig = [int]$cmp.big_pixels_gt2 }
        }
    }

    $configsOut = [ordered]@{}
    $baseMe = if ($states.ContainsKey('meshemu_vs')) { (Get-Stats ([double[]]$states['meshemu_vs'].GpuUs.ToArray())).median } else { 0.0 }
    $baseCppFast = if ($states.ContainsKey('cpp_fast')) { (Get-Stats ([double[]]$states['cpp_fast'].GpuUs.ToArray())).median } else { 0.0 }
    $baseRsFb = if ($states.ContainsKey('rs_fallback')) { (Get-Stats ([double[]]$states['rs_fallback'].GpuUs.ToArray())).median } else { 0.0 }

    foreach ($sp in $ConfigSpecs) {
        $st = $states[$sp.Name]
        $gSt = Get-Stats ([double[]]$st.GpuUs.ToArray())
        $cSt = Get-Stats ([double[]]$st.CpuUs.ToArray())
        $wSt = Get-Stats ([double[]]$st.WallMs.ToArray())
        $dMe = if ($baseMe -gt 0) { [Math]::Round(($gSt.median - $baseMe) / $baseMe * 100.0, 2) } else { $null }
        $dCpp = if ($baseCppFast -gt 0) { [Math]::Round(($gSt.median - $baseCppFast) / $baseCppFast * 100.0, 2) } else { $null }
        $dRsFb = if ($baseRsFb -gt 0) { [Math]::Round(($gSt.median - $baseRsFb) / $baseRsFb * 100.0, 2) } else { $null }
        $pixelObj = [ordered]@{
            pass_all = $true
            max_channel_delta = $st.MaxDelta
            big_pixels_gt2_max = $st.MaxBig
            hashes = @($st.Hashes | Select-Object -Unique)
        }
        if ($IsIndirect) {
            $pixelObj['direct_reference_hash'] = $directReferenceHash
            $pixelObj['direct_reference_match'] = $true
            $pixelObj['cpu_reference_compare'] = 'big_pixels_gt2 == 0 per rep'
        }
        $configsOut[$sp.Name] = [ordered]@{
            label = $sp.Label
            gpu_us_per_dispatch = $gSt
            cpu_us_per_dispatch = $cSt
            wall_ms_total = $wSt
            delta_vs_meshemu_vs_pct = $dMe
            delta_vs_cpp_fast_pct = $dCpp
            delta_vs_rs_fallback_pct = $dRsFb
            pixel_match = $pixelObj
            warmup_capture = $st.WarmCap
        }
        Write-Host ("        {0,-17} gpu={1,7:F2} us  cpu={2,5:F2} us  dvsCppFast={3}  hashes={4}" -f $sp.Name, $gSt.median, $cSt.median, $(if ($null -ne $dCpp) { ('{0:+0.00;-0.00;0.00}%' -f $dCpp) } else { 'n/a' }), ($st.Hashes | Select-Object -Unique) -join ',')
    }

    $modeOut = [ordered]@{
        grid = "${GridX}x${GridY}"
        indirect = $IsIndirect
        frames = $NumFrames
        warmup = $NumWarmup
        repeats = $NumRepeats
        configs = $configsOut
    }
    if ($IsIndirect) {
        $modeOut['reference'] = [ordered]@{
            direct_reference_hash = $directReferenceHash
            direct_reference_source = 'warmup_direct_same_session_gpu'
            cpu_reference_compare = 'big_pixels_gt2 == 0 per rep'
        }
    }
    return $modeOut
}

function Get-DirectReferenceHashFromModeResult {
    param($ModeResult, [string]$Label)
    if ($null -eq $ModeResult) { return '' }
    $hs = New-Object System.Collections.Generic.List[string]
    foreach ($cn in @($ModeResult.configs.Keys)) {
        if ($cn -notmatch '^rs_') { continue }
        $ch = @($ModeResult.configs[$cn].pixel_match.hashes)
        Assert-True ($ch.Count -eq 1) "$Label $cn hashes no unicos: $($ch -join ',')"
        Assert-True ([string]$ch[0] -match '^0x[0-9a-fA-F]{16}$') "$Label $cn hash invalido: $($ch[0])"
        $hs.Add([string]$ch[0])
    }
    Assert-True ($hs.Count -ge 1) "$Label sin configs Rust para hash directo"
    $uniq = @($hs | Select-Object -Unique)
    Assert-True ($uniq.Count -eq 1) "$Label hashes Rust directos no coinciden: $(@($hs) -join ', ')"
    return [string]$uniq[0]
}

$directSpecs = @(
    @{ Name = 'meshemu_vs';            Label = 'MeshEmu 0.3.1-beta VS-mode';                    Dll = $MeshEmuProxyDll; Kind = 'meshemu'; CacheMode = 'vs' },
    @{ Name = 'meshemu_fallback';      Label = 'MeshEmu 0.3.1-beta FALLBACK';                   Dll = $MeshEmuProxyDll; Kind = 'meshemu'; CacheMode = 'fallback' },
    @{ Name = 'cpp_fallback';          Label = 'mesh-hybrid C++ (build local, Hito 8B) FALLBACK';               Dll = $CppProxyDll;     Kind = 'cpp';     CacheMode = 'fallback' },
    @{ Name = 'cpp_fast';              Label = 'mesh-hybrid C++ (build local, Hito 8B) FAST_R16';               Dll = $CppProxyDll;     Kind = 'cpp';     CacheMode = 'fast' },
    @{ Name = 'rs_fallback';           Label = 'mesh-hybrid-rs Rust FALLBACK (packed FP16)';   Dll = $RsProxyDll;      Kind = 'rust';    CacheMode = 'fallback'; Env = @{ MESH_HYBRID_PACKED_ATTR = 'auto' } },
    @{ Name = 'rs_tier0_indexed';      Label = 'mesh-hybrid-rs Rust Tier-0 Indexed (topo_cache=auto)'; Dll = $RsProxyDll; Kind = 'rust';    CacheMode = 'fast';     Env = @{ MESH_HYBRID_TIER0 = 'auto'; MESH_HYBRID_TOPO_CACHE = 'auto' } },
    @{ Name = 'rs_dynamic';            Label = 'mesh-hybrid-rs Rust Dynamic (topo_cache=off)';         Dll = $RsProxyDll; Kind = 'rust';    CacheMode = 'fast';     Env = @{ MESH_HYBRID_TIER0 = 'auto'; MESH_HYBRID_TOPO_CACHE = 'off' } }
)
$indirectSpecs = @(
    @{ Name = 'cpp_fallback'; Label = 'mesh-hybrid C++ (build local, Hito 8B) Indirect FALLBACK'; Dll = $CppProxyDll; Kind = 'cpp';  CacheMode = 'fallback' },
    @{ Name = 'cpp_fast';     Label = 'mesh-hybrid C++ (build local, Hito 8B) Indirect FAST_R16'; Dll = $CppProxyDll; Kind = 'cpp';  CacheMode = 'fast' },
    @{ Name = 'rs_fallback';  Label = 'mesh-hybrid-rs Rust Indirect FALLBACK (packed FP16)'; Dll = $RsProxyDll; Kind = 'rust'; CacheMode = 'fallback'; Env = @{ MESH_HYBRID_PACKED_ATTR = 'auto' } },
    @{ Name = 'rs_fast';      Label = 'mesh-hybrid-rs Rust Indirect FAST_R16';    Dll = $RsProxyDll;  Kind = 'rust'; CacheMode = 'fast' }
)
$multiSpecs = @(
    @{ Name = 'meshemu_vs';       Label = 'MeshEmu 0.3.1-beta VS-mode';                 Dll = $MeshEmuProxyDll; Kind = 'meshemu'; CacheMode = 'vs' },
    @{ Name = 'cpp_fast';         Label = 'mesh-hybrid C++ (build local, Hito 8B) FAST_R16';            Dll = $CppProxyDll;     Kind = 'cpp';     CacheMode = 'fast' },
    @{ Name = 'rs_tier0_indexed'; Label = 'mesh-hybrid-rs Rust Tier-0 Indexed (topo_cache=auto)'; Dll = $RsProxyDll; Kind = 'rust'; CacheMode = 'fast'; Env = @{ MESH_HYBRID_BARRIER_FUSION = 'auto'; MESH_HYBRID_TOPO_CACHE = 'auto' } },
    @{ Name = 'rs_dynamic';       Label = 'mesh-hybrid-rs Rust Dynamic (topo_cache=off, fusion=auto)'; Dll = $RsProxyDll; Kind = 'rust'; CacheMode = 'fast'; Env = @{ MESH_HYBRID_BARRIER_FUSION = 'auto'; MESH_HYBRID_TOPO_CACHE = 'off' } }
)

$resStandard = $null
$stdLocalDirectHash = ''
if (Test-SuiteWanted 'Standard') {
    Write-Host '[2/8] Standard (9x9, direct) ...'
    $resStandard = Run-ThroughputMode -ModeName 'Standard' -GridX 9 -GridY 9 -IsIndirect $false -NumFrames $Frames -NumWarmup $Warmup -NumRepeats $Repeats -RefRgba $cpuRef9 -RefCovered ([int]$cpuRef9Json.covered_pixels) -ConfigSpecs $directSpecs
    $stdLocalDirectHash = Get-DirectReferenceHashFromModeResult -ModeResult $resStandard -Label 'Standard'
}

$resLarge = $null
$lgLocalDirectHash = ''
if (Test-SuiteWanted 'Large') {
    Write-Host '[3/8] Large (27x30, direct) ...'
    $resLarge = Run-ThroughputMode -ModeName 'Large' -GridX 27 -GridY 30 -IsIndirect $false -NumFrames $Frames -NumWarmup $Warmup -NumRepeats $Repeats -RefRgba $cpuRef27 -RefCovered ([int]$cpuRef27Json.covered_pixels) -ConfigSpecs $directSpecs
    $lgLocalDirectHash = Get-DirectReferenceHashFromModeResult -ModeResult $resLarge -Label 'Large'
}

$resIndirect = $null
if (Test-SuiteWanted 'Indirect') {
    Write-Host '[4/8] Indirect (9x9, ExecuteIndirect DISPATCH_MESH) ...'
    $resIndirect = Run-ThroughputMode -ModeName 'Indirect' -GridX 9 -GridY 9 -IsIndirect $true -NumFrames $Frames -NumWarmup $Warmup -NumRepeats $Repeats -RefRgba $cpuRef9 -RefCovered ([int]$cpuRef9Json.covered_pixels) -ConfigSpecs $indirectSpecs
    if ($stdLocalDirectHash) {
        Assert-True ($resIndirect.reference.direct_reference_hash -eq $stdLocalDirectHash) ("Indirect direct_reference_hash={0} != Standard local hash={1}" -f $resIndirect.reference.direct_reference_hash, $stdLocalDirectHash)
        $resIndirect.reference['local_direct_reference_hash'] = $stdLocalDirectHash
        $resIndirect.reference['local_direct_reference_source'] = 'Standard_rs_direct_same_run'
        $resIndirect.reference['local_direct_reference_match'] = $true
    }
}

$resIndirectLarge = $null
if (Test-SuiteWanted 'IndirectLarge') {
    Write-Host '[5/8] IndirectLarge (27x30, ExecuteIndirect DISPATCH_MESH) ...'
    $resIndirectLarge = Run-ThroughputMode -ModeName 'IndirectLarge' -GridX 27 -GridY 30 -IsIndirect $true -NumFrames $Frames -NumWarmup $Warmup -NumRepeats $Repeats -RefRgba $cpuRef27 -RefCovered ([int]$cpuRef27Json.covered_pixels) -ConfigSpecs $indirectSpecs
    if ($lgLocalDirectHash) {
        Assert-True ($resIndirectLarge.reference.direct_reference_hash -eq $lgLocalDirectHash) ("IndirectLarge direct_reference_hash={0} != Large local hash={1}" -f $resIndirectLarge.reference.direct_reference_hash, $lgLocalDirectHash)
        $resIndirectLarge.reference['local_direct_reference_hash'] = $lgLocalDirectHash
        $resIndirectLarge.reference['local_direct_reference_source'] = 'Large_rs_direct_same_run'
        $resIndirectLarge.reference['local_direct_reference_match'] = $true
    }
}

$resMultiDispatch = $null
if (Test-SuiteWanted 'MultiDispatch') {
    Write-Host ("[5b/8] MultiDispatch (9x9, direct, N={0} fused dispatches) ..." -f $MultiFrames)
    $resMultiDispatch = Run-ThroughputMode -ModeName 'MultiDispatch' -GridX 9 -GridY 9 -IsIndirect $false -NumFrames $MultiFrames -NumWarmup $MultiWarmup -NumRepeats $Repeats -RefRgba $cpuRef9 -RefCovered ([int]$cpuRef9Json.covered_pixels) -ConfigSpecs $multiSpecs -WarmupFrames $MultiFrames -RequireFusion $true
}

# ---------------------------------------------------------------------------
# 6) AsMs (9x9, ~49% AS cull): cpp_asms vs rs_asms
# ---------------------------------------------------------------------------
$resAsMs = $null
if (Test-SuiteWanted 'AsMs') {
Write-Host '[6/8] AsMs (9x9, Amplification Shader cull ~49%) ...'
$asSpecs = @(
    @{ Name = 'cpp_asms'; Label = 'mesh-hybrid C++ (build local, Hito 8B) AS+MS'; Dll = $CppProxyDll; Kind = 'cpp' },
    @{ Name = 'rs_asms';  Label = 'mesh-hybrid-rs Rust AS+MS';    Dll = $RsProxyDll;  Kind = 'rust' }
)
$asStates = @{}
$asBaseEnv = @{
    HARNESS_MS_GAME = '1'
    HARNESS_GRID_X = '9'
    HARNESS_GRID_Y = '9'
    HARNESS_AS_SHADER = 'as_cull.dxil'
    HARNESS_MS_SHADER = 'ms_cull.dxil'
    HARNESS_WARMUP = [string]$AsWarmup
    MESH_HYBRID_AUTO_FAST = '0'
    MESH_HYBRID_REGISTRY = $null
    MESH_HYBRID_CAPTURE = $null
    MESH_HYBRID_DUMP = $null
    MESH_HYBRID_TIER0 = $null
    MESH_HYBRID_PACKED_ATTR = $null
}
foreach ($sp in $asSpecs) {
    $dir = New-RunDir -SubPath ("AsMs\" + $sp.Name) -DllSrc $sp.Dll -Kind $sp.Kind -CacheMode 'fallback'
    $wLog = Join-Path $dir 'logs\warmup'
    New-Item -ItemType Directory -Force -Path $wLog | Out-Null
    $wEnv = Merge-Env $asBaseEnv @{ HARNESS_WARMUP = '0'; MESH_HYBRID_CACHE_DIR = (Join-Path $dir 'cache\translated'); MESH_HYBRID_LOG_DIR = $wLog; MESH_HYBRID_CAPTURE = '1' }
    $wr = Invoke-ProcTimedOrThrow -FileName (Join-Path $dir 'bench_harness.exe') -ArgLine ('"{0}" gpu direct 1 "{1}"' -f (Join-Path $dir 'd3d12.dll'), (Join-Path $dir 'warmup.rgba')) -WorkingDirectory $dir -EnvVars $wEnv -LogPath (Join-Path $LogsDir ("AsMs_" + $sp.Name + '_warmup.log'))
    $wj = Get-JsonFromLine -Text $wr.StdOut -What "AsMs $($sp.Name) warmup"
    $failed = @(Get-ChildItem (Join-Path $wLog 'failed') -File -ErrorAction SilentlyContinue)
    Assert-True ($failed.Count -eq 0) "AsMs $($sp.Name) warmup has failed files"
    $asStates[$sp.Name] = [pscustomobject]@{
        Spec = $sp
        Dir = $dir
        GpuUs = New-Object System.Collections.Generic.List[double]
        CpuUs = New-Object System.Collections.Generic.List[double]
        Hashes = New-Object System.Collections.Generic.List[string]
        Covered = [int]$wj.covered_pixels
    }
}
$refAsHash = $null
$refAsCovered = 0
for ($rep = 1; $rep -le $HeavyRepeats; $rep++) {
    $order = @($asSpecs)
    if (($rep % 2) -eq 0) { [array]::Reverse($order) }
    foreach ($sp in $order) {
        $st = $asStates[$sp.Name]
        $dir = $st.Dir
        $rLog = Join-Path $dir "logs\rep$rep"
        New-Item -ItemType Directory -Force -Path $rLog | Out-Null
        $rEnv = Merge-Env $asBaseEnv @{ MESH_HYBRID_CACHE_DIR = (Join-Path $dir 'cache\translated'); MESH_HYBRID_LOG_DIR = $rLog; MESH_HYBRID_CAPTURE = $null }
        $rr = Invoke-ProcTimedOrThrow -FileName (Join-Path $dir 'bench_harness.exe') -ArgLine ('"{0}" gpu direct {1} "{2}"' -f (Join-Path $dir 'd3d12.dll'), $AsFrames, (Join-Path $dir "rep$rep.rgba")) -WorkingDirectory $dir -EnvVars $rEnv -LogPath (Join-Path $LogsDir ("AsMs_" + $sp.Name + "_rep$rep.log")) -TimeoutMs 600000
        $hj = Get-JsonFromLine -Text $rr.StdOut -What "AsMs $($sp.Name) rep$rep"
        $failed = @(Get-ChildItem (Join-Path $rLog 'failed') -File -ErrorAction SilentlyContinue)
        Assert-True ($failed.Count -eq 0) "AsMs $($sp.Name) rep$rep has failed files"
        $cov = [int]$hj.covered_pixels
        Assert-True ($cov -gt 0 -and $cov -lt [int]$cpuRef9Json.covered_pixels) "AsMs $($sp.Name) invalid cull coverage=$cov"
        if ($null -eq $refAsHash) { $refAsHash = [string]$hj.pixel_hash; $refAsCovered = $cov }
        Assert-True ([string]$hj.pixel_hash -eq $refAsHash) "AsMs $($sp.Name) rep$rep hash mismatch: $($hj.pixel_hash) != $refAsHash"
        $st.GpuUs.Add([double]$hj.gpu_us_per_dispatch)
        $st.CpuUs.Add([double]$hj.cpu_us_per_dispatch)
        $st.Hashes.Add([string]$hj.pixel_hash)
        $st.Covered = $cov
    }
}
$asConfigsOut = [ordered]@{}
$baseAsCpp = (Get-Stats ([double[]]$asStates['cpp_asms'].GpuUs.ToArray())).median
foreach ($sp in $asSpecs) {
    $st = $asStates[$sp.Name]
    $gSt = Get-Stats ([double[]]$st.GpuUs.ToArray())
    $cSt = Get-Stats ([double[]]$st.CpuUs.ToArray())
    $dCpp = [Math]::Round(($gSt.median - $baseAsCpp) / $baseAsCpp * 100.0, 2)
    $asConfigsOut[$sp.Name] = [ordered]@{
        label = $sp.Label
        gpu_us_per_dispatch = $gSt
        cpu_us_per_dispatch = $cSt
        delta_vs_cpp_asms_pct = $dCpp
        covered_pixels = $st.Covered
        full_uncull_pixels = [int]$cpuRef9Json.covered_pixels
        cull_pct = [Math]::Round(100.0 * (1.0 - ($st.Covered / [double]$cpuRef9Json.covered_pixels)), 2)
        pixel_hash = $refAsHash
    }
    Write-Host ("        {0,-17} gpu={1,7:F2} us  cpu={2,5:F2} us  cov={3}/{4}  hash={5}" -f $sp.Name, $gSt.median, $cSt.median, $st.Covered, [int]$cpuRef9Json.covered_pixels, $refAsHash)
}
$resAsMs = [ordered]@{
    grid = '9x9'
    frames = $AsFrames
    warmup = $AsWarmup
    repeats = $HeavyRepeats
    configs = $asConfigsOut
}
} # end AsMs

# ---------------------------------------------------------------------------
# 7) ColdStart (PsoCount=1) & ColdStartHeavy (PsoCount=16)
# ---------------------------------------------------------------------------
function Run-ColdSuite {
    param([string]$SuiteName, [int]$PsoCount, [int]$NumRepeats)
    Write-Host ("      Suite {0}: PsoCount={1}, Repeats={2} procesos frescos ..." -f $SuiteName, $PsoCount, $NumRepeats)
    $specs = @(
        @{ Name = 'meshemu_cold';  Label = 'MeshEmu 0.3.1-beta VS-mode';              Dll = $MeshEmuProxyDll; Kind = 'meshemu'; UseCache = $false; Pc = ''; Pl = '' },
        @{ Name = 'cpp_cold';      Label = 'mesh-hybrid C++ (build local, Hito 8B) (sin cache)';      Dll = $CppProxyDll;     Kind = 'cpp';     UseCache = $false; Pc = ''; Pl = '' },
        @{ Name = 'cpp_prewarmed'; Label = 'mesh-hybrid C++ (build local, Hito 8B) (cache C++)';      Dll = $CppProxyDll;     Kind = 'cpp';     UseCache = $true;  Pc = (Join-Path $cacheCppDir 'pso_cache.bin'); Pl = (Join-Path $cacheCppDir 'pipeline_lib.bin') },
        @{ Name = 'rs_cold';       Label = 'mesh-hybrid-rs Rust (sin cache)';         Dll = $RsProxyDll;      Kind = 'rust';    UseCache = $false; Pc = ''; Pl = '' },
        @{ Name = 'rs_prewarmed';  Label = 'mesh-hybrid-rs Rust (100% Rust stack)';   Dll = $RsProxyDll;      Kind = 'rust';    UseCache = $true;  Pc = (Join-Path $cacheRsDir 'pso_cache.bin');  Pl = (Join-Path $cacheRsDir 'pipeline_lib.bin') }
    )
    $store = @{}
    foreach ($sp in $specs) {
        $dir = New-RunDir -SubPath "$SuiteName\$($sp.Name)" -DllSrc $sp.Dll -Kind $sp.Kind -CacheMode 'cold' -PsoCacheSrc $sp.Pc -PipeLibSrc $sp.Pl
        $store[$sp.Name] = [pscustomobject]@{
            Spec = $sp
            Dir = $dir
            PsoMs = New-Object System.Collections.Generic.List[double]
            PerPsoMs = New-Object System.Collections.Generic.List[double]
            FrameMs = New-Object System.Collections.Generic.List[double]
            GpuMs = New-Object System.Collections.Generic.List[double]
            RecMs = New-Object System.Collections.Generic.List[double]
            Rep1 = 0.0
            Hits = 0
            Rej = 0
            Ign = 0
            Hashes = New-Object System.Collections.Generic.List[string]
            MaxDelta = 0
            MaxBig = 0
        }
    }
    for ($rep = 1; $rep -le $NumRepeats; $rep++) {
        $order = @($specs)
        if (($rep % 2) -eq 0) { [array]::Reverse($order) }
        foreach ($sp in $order) {
            $st = $store[$sp.Name]
            $dir = $st.Dir
            $outRgba = Join-Path $dir "rep$rep.rgba"
            $envMap = @{
                HARNESS_MS_GAME = '1'
                HARNESS_WARMUP = '0'
                HARNESS_GRID_X = '9'
                HARNESS_GRID_Y = '9'
                HARNESS_PSO_COUNT = [string]$PsoCount
                MESH_HYBRID_CAPTURE = $null
                MESH_HYBRID_DUMP = $null
                MESH_HYBRID_AUTO_FAST = $null
                MESH_HYBRID_TIER0 = $null
                MESH_HYBRID_PACKED_ATTR = $null
                MESHEMU_NO_VS_MODE = $null
            }
            $repLogDir = $null
            if ($sp.Kind -ne 'meshemu') {
                $repLogDir = Join-Path $dir "logs\rep$rep"
                New-Item -ItemType Directory -Force -Path $repLogDir | Out-Null
                $envMap['MESH_HYBRID_CACHE_DIR'] = Join-Path $dir 'cache\translated'
                $envMap['MESH_HYBRID_LOG_DIR'] = $repLogDir
                $envMap['MESH_HYBRID_REGISTRY'] = Join-Path $dir 'logs\mesh_registry.bin'
                if ($sp.UseCache) {
                    $envMap['MESH_HYBRID_NO_PSO_CACHE'] = $null
                    $envMap['MESH_HYBRID_PSO_CACHE'] = Join-Path $dir 'cache\pso_cache.bin'
                    $envMap['MESH_HYBRID_PIPELINE_LIB'] = Join-Path $dir 'cache\pipeline_lib.bin'
                } else {
                    $envMap['MESH_HYBRID_NO_PSO_CACHE'] = '1'
                    $envMap['MESH_HYBRID_PSO_CACHE'] = $null
                    $envMap['MESH_HYBRID_PIPELINE_LIB'] = $null
                }
            }
            $rr = Invoke-ProcTimedOrThrow -FileName (Join-Path $dir 'bench_harness.exe') -ArgLine ('"{0}" gpu cold 1 "{1}"' -f (Join-Path $dir 'd3d12.dll'), $outRgba) -WorkingDirectory $dir -EnvVars $envMap -LogPath (Join-Path $LogsDir ("${SuiteName}_" + $sp.Name + "_rep$rep.log"))
            $hj = Get-JsonFromLine -Text $rr.StdOut -What "$SuiteName $($sp.Name) rep$rep"
            Assert-True ([int]$hj.pso_count -eq $PsoCount) "$SuiteName $($sp.Name) rep$rep pso_count=$($hj.pso_count)"
            Assert-True ([int]$hj.covered_pixels -eq 51044) "$SuiteName $($sp.Name) rep$rep covered=$($hj.covered_pixels)"
            $cmpRes = Invoke-ProcTimedOrThrow -FileName 'python.exe' -ArgLine ('"{0}" --compare "{1}" "{2}"' -f $RefScript, $cpuRef9, $outRgba) -WorkingDirectory $RepoRoot -LogPath (Join-Path $LogsDir ("${SuiteName}_" + $sp.Name + "_rep$rep.cmp.log"))
            $cmp = Get-JsonFromLine -Text $cmpRes.StdOut -What "$SuiteName $($sp.Name) rep$rep cmp"
            Assert-True ([bool]$cmp.pass -and [int]$cmp.big_pixels_gt2 -eq 0) "$SuiteName $($sp.Name) rep$rep pixel FAIL"
            if ($sp.Kind -ne 'meshemu') {
                $failed = @(Get-ChildItem (Join-Path $repLogDir 'failed') -File -ErrorAction SilentlyContinue)
                Assert-True ($failed.Count -eq 0) "$SuiteName $($sp.Name) rep$rep has failed files"
                if ($sp.Kind -eq 'cpp' -and $sp.UseCache) {
                    $ci = Get-CaptureSummary -Path (Join-Path $repLogDir 'capture.jsonl')
                    Assert-True ($ci.loaded_pipeline_lib -or $ci.loaded_pso_cache) "$SuiteName cpp_prewarmed rep$rep did not load cache"
                    Assert-True ($ci.hit_count -ge ($PsoCount * 2)) "$SuiteName cpp_prewarmed rep$rep hits=$($ci.hit_count)"
                    Assert-True ($ci.rejected_count -eq 0 -and $ci.ignored_count -eq 0) "$SuiteName cpp_prewarmed rep$rep rej/ign != 0"
                    $st.Hits += $ci.hit_count
                    $st.Rej += $ci.rejected_count
                    $st.Ign += $ci.ignored_count
                }
            }
            $st.PsoMs.Add([double]$hj.pso_create_ms)
            $st.PerPsoMs.Add([double]$hj.pso_create_ms_per_pso)
            $st.FrameMs.Add([double]$hj.first_frame_ms)
            $st.GpuMs.Add([double]$hj.first_dispatch_gpu_ms)
            $st.RecMs.Add([double]$hj.record_ms)
            if ($rep -eq 1) { $st.Rep1 = [double]$hj.pso_create_ms }
            $st.Hashes.Add([string]$hj.pixel_hash)
            if ([int]$cmp.max_channel_delta -gt $st.MaxDelta) { $st.MaxDelta = [int]$cmp.max_channel_delta }
            if ([int]$cmp.big_pixels_gt2 -gt $st.MaxBig) { $st.MaxBig = [int]$cmp.big_pixels_gt2 }
        }
    }
    # Dedicated 1-process telemetry probe for rs_prewarmed (timed repetitions above keep MESH_HYBRID_CAPTURE unset).
    $rsPreSt = $store['rs_prewarmed']
    $probeDir = $rsPreSt.Dir
    $probeLogDir = Join-Path $probeDir 'logs\probe_cache'
    if (Test-Path $probeLogDir) { Remove-Item -Recurse -Force $probeLogDir }
    New-Item -ItemType Directory -Force -Path $probeLogDir | Out-Null
    $probeRgba = Join-Path $probeDir 'probe_cache.rgba'
    $probeEnv = @{
        HARNESS_MS_GAME = '1'
        HARNESS_WARMUP = '0'
        HARNESS_GRID_X = '9'
        HARNESS_GRID_Y = '9'
        HARNESS_PSO_COUNT = [string]$PsoCount
        MESH_HYBRID_CAPTURE = '1'
        MESH_HYBRID_DUMP = $null
        MESH_HYBRID_AUTO_FAST = $null
        MESH_HYBRID_TIER0 = $null
        MESH_HYBRID_PACKED_ATTR = $null
        MESHEMU_NO_VS_MODE = $null
        MESH_HYBRID_CACHE_DIR = Join-Path $probeDir 'cache\translated'
        MESH_HYBRID_LOG_DIR = $probeLogDir
        MESH_HYBRID_REGISTRY = Join-Path $probeDir 'logs\mesh_registry.bin'
        MESH_HYBRID_NO_PSO_CACHE = $null
        MESH_HYBRID_PSO_CACHE = Join-Path $probeDir 'cache\pso_cache.bin'
        MESH_HYBRID_PIPELINE_LIB = Join-Path $probeDir 'cache\pipeline_lib.bin'
    }
    $probeRes = Invoke-ProcTimedOrThrow -FileName (Join-Path $probeDir 'bench_harness.exe') -ArgLine ('"{0}" gpu cold 1 "{1}"' -f (Join-Path $probeDir 'd3d12.dll'), $probeRgba) -WorkingDirectory $probeDir -EnvVars $probeEnv -LogPath (Join-Path $LogsDir "${SuiteName}_rs_prewarmed_probe.log")
    $probeHj = Get-JsonFromLine -Text $probeRes.StdOut -What "$SuiteName rs_prewarmed probe"
    Assert-True ([int]$probeHj.pso_count -eq $PsoCount) "$SuiteName rs_prewarmed probe pso_count=$($probeHj.pso_count)"
    Assert-True ([int]$probeHj.covered_pixels -eq 51044) "$SuiteName rs_prewarmed probe covered=$($probeHj.covered_pixels)"
    $probeFailed = @(Get-ChildItem (Join-Path $probeLogDir 'failed') -File -ErrorAction SilentlyContinue)
    Assert-True ($probeFailed.Count -eq 0) "$SuiteName rs_prewarmed probe has failed files"
    $probeCap = Get-CaptureSummary -Path (Join-Path $probeLogDir 'capture.jsonl')
    Assert-True ($probeCap.loaded_pipeline_lib -or $probeCap.loaded_pso_cache) "$SuiteName rs_prewarmed probe did not load pipeline_lib or pso_cache"
    Assert-True ($probeCap.loaded_meta_index) "$SuiteName rs_prewarmed probe did not load meta_index.bin"
    Assert-True ($probeCap.meta_index_hits -ge $PsoCount) "$SuiteName rs_prewarmed probe meta_index_hits=$($probeCap.meta_index_hits) < $PsoCount"
    Assert-True ($probeCap.dxil_parse_count -eq 0) "$SuiteName rs_prewarmed probe dxil_parse_count=$($probeCap.dxil_parse_count) != 0"
    Assert-True ($probeCap.hit_count -ge ($PsoCount * 2)) "$SuiteName rs_prewarmed probe hits=$($probeCap.hit_count) < $($PsoCount * 2)"
    Assert-True ($probeCap.rejected_count -eq 0 -and $probeCap.ignored_count -eq 0) "$SuiteName rs_prewarmed probe rej=$($probeCap.rejected_count) ign=$($probeCap.ignored_count)"
    Write-Host ("        [probe] rs_prewarmed: loaded_meta={0} meta_hits={1} dxil_parses={2} loaded_lib={3} lib_hits={4} pc_hits={5} rej={6} ign={7}" -f $probeCap.loaded_meta_index, $probeCap.meta_index_hits, $probeCap.dxil_parse_count, $probeCap.loaded_pipeline_lib, $probeCap.hit_pipeline_lib, $probeCap.hit_pso_cache, $probeCap.rejected_count, $probeCap.ignored_count)

    $configsOut = [ordered]@{}
    $baseMe = (Get-Stats ([double[]]$store['meshemu_cold'].PsoMs.ToArray())).median
    $baseCppPre = (Get-Stats ([double[]]$store['cpp_prewarmed'].PsoMs.ToArray())).median
    $baseRsCold = (Get-Stats ([double[]]$store['rs_cold'].PsoMs.ToArray())).median
    foreach ($sp in $specs) {
        $st = $store[$sp.Name]
        $pSt = Get-Stats ([double[]]$st.PsoMs.ToArray())
        $cacheObj = [ordered]@{ total_hits = $st.Hits; total_rejected = $st.Rej; total_ignored = $st.Ign }
        if ($sp.Name -eq 'rs_prewarmed') {
            $cacheObj['probe_loaded_meta_index'] = $probeCap.loaded_meta_index
            $cacheObj['probe_meta_index_hits'] = $probeCap.meta_index_hits
            $cacheObj['probe_dxil_parses'] = $probeCap.dxil_parse_count
            $cacheObj['probe_loaded_pipeline_lib'] = $probeCap.loaded_pipeline_lib
            $cacheObj['probe_loaded_pso_cache'] = $probeCap.loaded_pso_cache
            $cacheObj['probe_hits'] = $probeCap.hit_count
            $cacheObj['probe_pipeline_lib_hits'] = $probeCap.hit_pipeline_lib
            $cacheObj['probe_pso_cache_hits'] = $probeCap.hit_pso_cache
            $cacheObj['probe_rejected'] = $probeCap.rejected_count
            $cacheObj['probe_ignored'] = $probeCap.ignored_count
        }
        $pixelObj = [ordered]@{
            pass_all = $true
            max_channel_delta = $st.MaxDelta
            big_pixels_gt2_max = $st.MaxBig
            hashes = @($st.Hashes | Select-Object -Unique)
        }
        if ($IsIndirect) {
            $pixelObj['direct_reference_hash'] = $directReferenceHash
            $pixelObj['direct_reference_match'] = $true
            $pixelObj['cpu_reference_compare'] = 'big_pixels_gt2 == 0 per rep'
        }
        $configsOut[$sp.Name] = [ordered]@{
            label = $sp.Label
            pso_create_ms = $pSt
            pso_create_ms_per_pso = Get-Stats ([double[]]$st.PerPsoMs.ToArray())
            rep1_pso_create_ms = [Math]::Round($st.Rep1, 4)
            first_frame_ms = Get-Stats ([double[]]$st.FrameMs.ToArray())
            first_dispatch_gpu_ms = Get-Stats ([double[]]$st.GpuMs.ToArray())
            record_ms = Get-Stats ([double[]]$st.RecMs.ToArray())
            delta_vs_meshemu_cold_pct = [Math]::Round(($pSt.median - $baseMe) / $baseMe * 100.0, 2)
            delta_vs_cpp_prewarmed_pct = [Math]::Round(($pSt.median - $baseCppPre) / $baseCppPre * 100.0, 2)
            delta_vs_rs_cold_pct = [Math]::Round(($pSt.median - $baseRsCold) / $baseRsCold * 100.0, 2)
            cache = $cacheObj
            pixel_match = [ordered]@{ pass_all = $true; max_channel_delta = $st.MaxDelta; big_pixels_gt2_max = $st.MaxBig; hashes = @($st.Hashes | Select-Object -Unique) }
        }
        Write-Host ("        {0,-17} pso_med={1,7:F3} ms (per={2,6:F3}) rep1={3,7:F3} ms gpu={4,6:F3} ms" -f $sp.Name, $pSt.median, (Get-Stats ([double[]]$st.PerPsoMs.ToArray())).median, $st.Rep1, (Get-Stats ([double[]]$st.GpuMs.ToArray())).median)
    }
    return [ordered]@{ pso_count = $PsoCount; repeats = $NumRepeats; configs = $configsOut }
}

$resCold1 = $null
$resCold16 = $null
if ((Test-SuiteWanted 'ColdStart') -or (Test-SuiteWanted 'ColdStartHeavy')) {
    Write-Host '[7/8] ColdStart (PsoCount=1) & ColdStartHeavy (PsoCount=16) ...'
    if (Test-SuiteWanted 'ColdStart') { $resCold1 = Run-ColdSuite -SuiteName 'ColdStart' -PsoCount 1 -NumRepeats $Repeats }
    if (Test-SuiteWanted 'ColdStartHeavy') { $resCold16 = Run-ColdSuite -SuiteName 'ColdStartHeavy' -PsoCount 16 -NumRepeats $HeavyRepeats }
}

# ---------------------------------------------------------------------------
# 8) Write results.json, results_sanitized.json, and summary.txt
# ---------------------------------------------------------------------------
Write-Host '[8/8] Escribiendo results.json, results_sanitized.json y summary.txt ...'
$modesOut = [ordered]@{}
if ($null -ne $resStandard)      { $modesOut['Standard'] = $resStandard }
if ($null -ne $resLarge)         { $modesOut['Large'] = $resLarge }
if ($null -ne $resIndirect)      { $modesOut['Indirect'] = $resIndirect }
if ($null -ne $resIndirectLarge) { $modesOut['IndirectLarge'] = $resIndirectLarge }
if ($null -ne $resMultiDispatch) { $modesOut['MultiDispatch'] = $resMultiDispatch }
if ($null -ne $resAsMs)          { $modesOut['AsMs'] = $resAsMs }
if ($null -ne $resCold1)         { $modesOut['ColdStart'] = $resCold1 }
if ($null -ne $resCold16)        { $modesOut['ColdStartHeavy'] = $resCold16 }
$results = [ordered]@{
    schema = 'mesh-hybrid-rs-bench-v01013'
    milestone = 'Hito 6.13'
    version = '0.10.13'
    generated_at_utc = (Get-Date).ToUniversalTime().ToString('yyyy-MM-ddTHH:mm:ssZ')
    sanitized = $false
    host = [ordered]@{
        os = [System.Environment]::OSVersion.VersionString
        gpu = $gpuCaps.adapter_name
        mesh_shader_tier_real = [int]$gpuCaps.MeshShaderTier
        highest_shader_model = [string]$gpuCaps.HighestShaderModel
        logical_cpus = [Environment]::ProcessorCount
        agility_d3d12core = $agilityVer
        dxc_version = $dxcVersion
    }
    binaries = $binInfo
    modes = $modesOut
}

$rawPath = Join-Path $BenchRoot 'results.json'
$sanPath = Join-Path $BenchRoot 'results_sanitized.json'
$sumPath = Join-Path $BenchRoot 'summary.txt'

$rawJson = $results | ConvertTo-Json -Depth 20
Write-Utf8File -Path $rawPath -Text $rawJson

$sanObj = $rawJson | ConvertFrom-Json
$sanObj.sanitized = $true
$sanJson = Sanitize-Text -Text ($sanObj | ConvertTo-Json -Depth 20)
Write-Utf8File -Path $sanPath -Text $sanJson

$lines = New-Object System.Collections.Generic.List[string]
$lines.Add('=== mesh-hybrid-rs v0.10.13 (Hito 6.13) Benchmark Summary ===')
$lines.Add(("UTC: {0} | GPU: {1} (MeshShaderTier={2}, SM={3}) | CPUs: {4} | Agility: {5}" -f $results.generated_at_utc, $gpuCaps.adapter_name, $gpuCaps.MeshShaderTier, $gpuCaps.HighestShaderModel, [Environment]::ProcessorCount, $agilityVer))
$lines.Add(("d3d12.dll: Rust={0} B (exports={1}) | C++={2} B (exports={3}) | MeshEmu={4} B" -f $binInfo.rust_d3d12_dll.bytes, $binInfo.rust_d3d12_dll.export_count, $binInfo.cpp_d3d12_dll.bytes, $binInfo.cpp_d3d12_dll.export_count, $binInfo.meshemu_d3d12_dll.bytes))
$lines.Add(("Rust d3d12.dll imports: {0}" -f ($binInfo.rust_d3d12_dll.imports -join ', ')))
$lines.Add('')
foreach ($m in @(@('Standard', $resStandard), @('Large', $resLarge), @('Indirect', $resIndirect), @('IndirectLarge', $resIndirectLarge), @('MultiDispatch', $resMultiDispatch))) {
    $mn = $m[0]; $mo = $m[1]
    if ($null -eq $mo) { continue }
    $lines.Add(("--- {0} ({1}, indirect={2}, N={3}, warmup={4}, repeats={5}) ---" -f $mn, $mo.grid, $mo.indirect, $mo.frames, $mo.warmup, $mo.repeats))
    foreach ($cn in $mo.configs.Keys) {
        $c = $mo.configs[$cn]
        $dMeTxt = if ($null -ne $c.delta_vs_meshemu_vs_pct) { '{0:+0.00;-0.00;0.00}%' -f $c.delta_vs_meshemu_vs_pct } else { 'n/a' }
        $dCppTxt = if ($null -ne $c.delta_vs_cpp_fast_pct) { '{0:+0.00;-0.00;0.00}%' -f $c.delta_vs_cpp_fast_pct } else { 'n/a' }
        $lines.Add(("  {0,-17} gpu={1,7:F2} us (min={2,6:F2}, max={3,6:F2}) | cpu={4,5:F2} us | dvsMeVS={5,8} | dvsCppFast={6,8}" -f $cn, $c.gpu_us_per_dispatch.median, $c.gpu_us_per_dispatch.min, $c.gpu_us_per_dispatch.max, $c.cpu_us_per_dispatch.median, $dMeTxt, $dCppTxt))
    }
    $lines.Add('')
}
if ($null -ne $resAsMs) {
    $lines.Add(("--- AsMs (9x9, cull={0}%, N={1}, warmup={2}, repeats={3}, hash={4}) ---" -f $resAsMs.configs['rs_asms'].cull_pct, $resAsMs.frames, $resAsMs.warmup, $resAsMs.repeats, $resAsMs.configs['rs_asms'].pixel_hash))
    foreach ($cn in $resAsMs.configs.Keys) {
        $c = $resAsMs.configs[$cn]
        $lines.Add(("  {0,-17} gpu={1,7:F2} us (min={2,6:F2}, max={3,6:F2}) | cpu={4,5:F2} us | dvsCppAsMs={5:+0.00;-0.00;0.00}%" -f $cn, $c.gpu_us_per_dispatch.median, $c.gpu_us_per_dispatch.min, $c.gpu_us_per_dispatch.max, $c.cpu_us_per_dispatch.median, $c.delta_vs_cpp_asms_pct))
    }
    $lines.Add('')
}
foreach ($m in @(@('ColdStart', $resCold1), @('ColdStartHeavy', $resCold16))) {
    $mn = $m[0]; $mo = $m[1]
    if ($null -eq $mo) { continue }
    $lines.Add(("--- {0} (PsoCount={1}, repeats={2}) ---" -f $mn, $mo.pso_count, $mo.repeats))
    foreach ($cn in $mo.configs.Keys) {
        $c = $mo.configs[$cn]
        $lines.Add(("  {0,-17} pso_med={1,7:F3} ms (per={2,6:F3}) | rep1={3,7:F3} ms | gpu={4,6:F3} ms | dvsMe={5:+0.00;-0.00;0.00}% | dvsCppPre={6:+0.00;-0.00;0.00}% | dvsRsCold={7:+0.00;-0.00;0.00}%" -f $cn, $c.pso_create_ms.median, $c.pso_create_ms_per_pso.median, $c.rep1_pso_create_ms, $c.first_dispatch_gpu_ms.median, $c.delta_vs_meshemu_cold_pct, $c.delta_vs_cpp_prewarmed_pct, $c.delta_vs_rs_cold_pct))
    }
    $lines.Add('')
}
Write-Utf8File -Path $sumPath -Text (($lines -join "`r`n") + "`r`n")
foreach ($ln in $lines) { Write-Host $ln }
Write-Host "Results: $rawPath"
Write-Host "Sanitized: $sanPath"
