#requires -Version 5.1
<#
run_hito2_benchmark.ps1 — Reproducible Hito 2 benchmark for mesh-hybrid-rs.

Compares three pillars on the real host GPU without modifying refs/ or -CppRepoRoot:
  Pilar A: DXIL translation (mh-dxil Rust pure + in-process COM DXC E2E vs MeshEmu convert.py + dxasm.exe)
  Pilar B: Offline parallel PSO warmer (Rust mesh_warmer.exe + rayon vs C++ v0.8.0 mesh_warmer.exe)
           over 16 ABI 11 bundles = 64 PSOs at threads = 1, 4, auto (with --exe-name staging & Agility 1.618.3)
  Pilar C: Real GPU ColdStart (PsoCount=1, Repeats=5) and ColdStartHeavy (PsoCount=16, HeavyRepeats=3)
           comparing meshemu_cold vs mh_cold vs mh_prewarmed_cpp vs mh_prewarmed_rs
           (validating 0 rejected/ignored blobs and exact pixel parity against CPU reference).

Outputs under <OutDir> (default build\bench_hito2, gitignored):
  - results.json
  - results_sanitized.json (no hostname or local user paths)
  - summary.txt
  - logs\
#>
[CmdletBinding()]
param(
    [string]$CppRepoRoot = 'C:\Users\acles007\Documents\edgar\mesh-hybrid',
    [int]$Repeats = 5,
    [int]$HeavyRepeats = 3,
    [string]$OutDir = 'build\bench_hito2'
)

$ErrorActionPreference = 'Stop'
$RepoRoot = (Resolve-Path (Join-Path $PSScriptRoot '..')).Path
$BenchRoot = if ([System.IO.Path]::IsPathRooted($OutDir)) { $OutDir } else { Join-Path $RepoRoot $OutDir }
$WorkDir = Join-Path $BenchRoot 'work'
$LogsDir = Join-Path $BenchRoot 'logs'
$WarmerBenchDir = Join-Path $BenchRoot 'warmer_bench'
$RunsDir = Join-Path $BenchRoot 'runs'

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

function Get-PsoCacheLogInfo {
    param([string]$Path)
    $res = [ordered]@{
        exists = (Test-Path $Path)
        loaded = $false
        loaded_pso_cache = $false
        loaded_pipeline_lib = $false
        hit_count = 0
        hit_pso_cache = 0
        hit_pipeline_lib = 0
        rejected_count = 0
        ignored_count = 0
        error_count = 0
        sample_lines = @()
    }
    if (-not $res.exists) { return $res }
    $sample = New-Object System.Collections.Generic.List[string]
    foreach ($ln in @(Get-Content -Path $Path -ErrorAction SilentlyContinue)) {
        if (-not $ln -or $ln.Trim().Length -eq 0) { continue }
        $ev = $null
        try { $ev = $ln | ConvertFrom-Json } catch { continue }
        if ($ev.type -ne 'log') { continue }
        $msg = [string]$ev.msg
        if ($msg -match '(?i)(pso[_-]?cache|pipeline_lib)') {
            if ($sample.Count -lt 12) { $sample.Add($msg) }
            if ($msg -match 'emu: pso_cache cargado') { $res.loaded = $true; $res.loaded_pso_cache = $true }
            if ($msg -match 'emu: pipeline_lib cargado') { $res.loaded = $true; $res.loaded_pipeline_lib = $true }
            if ($msg -match 'emu: pso_cache hit') { $res.hit_count++; $res.hit_pso_cache++ }
            if ($msg -match 'emu: pipeline_lib hit') { $res.hit_count++; $res.hit_pipeline_lib++ }
            if ($msg -match 'emu: pso_cache rechazado') { $res.rejected_count++ }
            if ($msg -match 'emu: pso_cache ignorado') { $res.ignored_count++ }
            if ([string]$ev.level -eq 'error') { $res.error_count++ }
        }
    }
    $res.sample_lines = @($sample)
    return $res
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

function Copy-FilePreserveTimestamp {
    param([string]$Src, [string]$Dst)
    $dstDir = Split-Path -Parent $Dst
    if ($dstDir -and -not (Test-Path $dstDir)) { New-Item -ItemType Directory -Force -Path $dstDir | Out-Null }
    Copy-Item -LiteralPath $Src -Destination $Dst -Force
    $si = Get-Item -LiteralPath $Src
    $di = Get-Item -LiteralPath $Dst
    $di.LastWriteTimeUtc = $si.LastWriteTimeUtc
}

# ---------------------------------------------------------------------------
# 0) Validate inputs and prepare clean output folder
# ---------------------------------------------------------------------------
Write-Host '[1/5] Validando artefactos de entrada y preparando build\bench_hito2 ...'
$RustWarmerExe = Join-Path $RepoRoot 'target\release\mesh_warmer.exe'
$RustDxilBenchExe = Join-Path $RepoRoot 'target\release\examples\bench_dxil_e2e.exe'
$CppBench = Join-Path $CppRepoRoot 'build\bench'
$CppWarmerExe = Join-Path $CppRepoRoot 'build\bin\Release\mesh_warmer.exe'
$CppProxyDll = Join-Path $CppRepoRoot 'build\bin\Release\d3d12.dll'
$CppDxcDir = Join-Path $CppRepoRoot 'build\bin\Release'
$MeshEmuProxyDll = Join-Path $CppBench 'work\meshemu_src\proxy\d3d12.dll'
$MeshEmuConvSrc = Join-Path $CppBench 'work\meshemu_src\converter'
$MeshEmuDumpSrc = Join-Path $CppBench 'runs\meshemu_cold\meshemu\dump'
$MeshEmuCacheSrc = Join-Path $CppBench 'runs\meshemu_cold\meshemu\cache'
$HarnessExe = Join-Path $CppBench 'work\bin\bench_harness.exe'
$ShadersSrc = Join-Path $CppBench 'work\shaders'
$AgilityCoreSrc = Join-Path $CppBench 'runs\mh_prewarmed\D3D12\D3D12Core.dll'
$BundlesSrc = Join-Path $CppBench 'runs\mh_prewarmed\cache\translated\v11'
$RegistrySrc = Join-Path $CppBench 'runs\mh_prewarmed\logs\mesh_registry.bin'
$SidecarRsSrc = Join-Path $CppBench 'runs\mh_prep\logs\warmup_fast\rs'
$SidecarShSrc = Join-Path $CppBench 'runs\mh_prep\logs\warmup_fast\shaders'
$RefScript = Join-Path $CppRepoRoot 'scripts\bench_reference.py'
$CpuRefRgba = Join-Path $CppBench 'ref\cpu_reference.rgba'

foreach ($p in @(
    $RustWarmerExe, $RustDxilBenchExe, $CppWarmerExe, $CppProxyDll,
    $MeshEmuProxyDll, $MeshEmuConvSrc, $MeshEmuDumpSrc, $MeshEmuCacheSrc,
    $HarnessExe, $ShadersSrc, $AgilityCoreSrc, $BundlesSrc, $RegistrySrc,
    $SidecarRsSrc, $SidecarShSrc, $RefScript, $CpuRefRgba
)) {
    Assert-True (Test-Path $p) "Required input not found: $p"
}

if (Test-Path $BenchRoot) { Remove-Item -Recurse -Force $BenchRoot }
foreach ($d in @($BenchRoot, $WorkDir, $LogsDir, $WarmerBenchDir, $RunsDir)) {
    New-Item -ItemType Directory -Force -Path $d | Out-Null
}

$dumpbin = Find-Dumpbin
$rustWarmerBytes = (Get-Item $RustWarmerExe).Length
$cppWarmerBytes = (Get-Item $CppWarmerExe).Length
$rustWarmerSha = Get-Sha256Hex $RustWarmerExe
$cppWarmerSha = Get-Sha256Hex $CppWarmerExe
$cppProxySha = Get-Sha256Hex $CppProxyDll
$meshemuProxySha = Get-Sha256Hex $MeshEmuProxyDll
$rustWarmerImports = @(Get-DllImports -DumpbinPath $dumpbin -BinaryPath $RustWarmerExe)
$cppWarmerImports = @(Get-DllImports -DumpbinPath $dumpbin -BinaryPath $CppWarmerExe)
$agilityVer = (Get-Item $AgilityCoreSrc).VersionInfo.FileVersion
$dxcVerRes = Invoke-ProcTimed -FileName (Join-Path $MeshEmuConvSrc 'dxc.exe') -ArgLine '--version' -WorkingDirectory $RepoRoot
$dxcVersion = (($dxcVerRes.StdOut + ' ' + $dxcVerRes.StdErr) -split "`r?`n" | Where-Object { $_.Trim().Length -gt 0 } | Select-Object -First 1)
if (-not $dxcVersion) { $dxcVersion = 'unknown' }

Write-Host ("      Rust mesh_warmer.exe: {0} B | sha256={1}" -f $rustWarmerBytes, $rustWarmerSha.Substring(0, 16))
Write-Host ("      C++  mesh_warmer.exe: {0} B | sha256={1}" -f $cppWarmerBytes, $cppWarmerSha.Substring(0, 16))

# Read GPU caps via harness (System32 d3d12.dll, no proxy)
$capsDir = Join-Path $WorkDir 'caps'
New-Item -ItemType Directory -Force -Path (Join-Path $capsDir 'D3D12') | Out-Null
Copy-Item $HarnessExe $capsDir -Force
Copy-FilePreserveTimestamp -Src $AgilityCoreSrc -Dst (Join-Path $capsDir 'D3D12\D3D12Core.dll')
$sysD3d = Join-Path $env:WINDIR 'System32\d3d12.dll'
$gpuCapsRes = Invoke-ProcTimedOrThrow -FileName (Join-Path $capsDir 'bench_harness.exe') -ArgLine ('"{0}" gpu caps 0 "{1}"' -f $sysD3d, (Join-Path $capsDir 'dummy.rgba')) -WorkingDirectory $capsDir -EnvVars @{ HARNESS_MS_GAME = '1'; HARNESS_GRID_X = '9'; HARNESS_GRID_Y = '9' } -LogPath (Join-Path $LogsDir 'caps_gpu.log')
$gpuCaps = Get-JsonFromLine -Text $gpuCapsRes.StdOut -What 'gpu caps'
Write-Host ("      GPU: {0} | real MeshShaderTier={1}" -f $gpuCaps.adapter_name, $gpuCaps.MeshShaderTier)

# ---------------------------------------------------------------------------
# Pilar A — DXIL translation (mh-dxil Rust vs MeshEmu convert.py + dxasm.exe)
# ---------------------------------------------------------------------------
Write-Host '[2/5] Pilar A: Traduccion DXIL (mh-dxil Rust vs MeshEmu convert.py + dxasm.exe) ...'
$msGame = Join-Path $ShadersSrc 'ms_game.dxil'
$psSimple = Join-Path $ShadersSrc 'ps_simple.dxil'
$dxilBenchRes = Invoke-ProcTimedOrThrow -FileName $RustDxilBenchExe -ArgLine ('--ms "{0}" --ps "{1}" --iters 30 --e2e-iters 5' -f $msGame, $psSimple) -WorkingDirectory $RepoRoot -LogPath (Join-Path $LogsDir 'pilar_a_rust_dxil.log')
$rustDxilJson = Get-JsonFromLine -Text $dxilBenchRes.StdOut -What 'bench_dxil_e2e'

# Copy MeshEmu converter into work folder (never touch CppRepoRoot).
$meConvWork = Join-Path $WorkDir 'meshemu_conv'
Copy-Item -Recurse -Force $MeshEmuConvSrc $meConvWork
$convPy = Join-Path $meConvWork 'convert.py'

# Build clean 1-pair and 16-pair dumps (without pre-generated .ll files).
$dump1 = Join-Path $WorkDir 'meshemu_dump_1pair'
$dump16 = Join-Path $WorkDir 'meshemu_dump_16pair'
New-Item -ItemType Directory -Force -Path $dump1, $dump16 | Out-Null
Get-ChildItem $MeshEmuDumpSrc -File | Where-Object { $_.Extension -in @('.dxil', '.pair') } | ForEach-Object {
    Copy-Item $_.FullName (Join-Path $dump16 $_.Name) -Force
}
$msHashPrefix = 'df9663dd09a141052f22c4b034907f05'
$psHashPrefix = '4a933e50e155a45e1bbd2e20fe2b534b'
Copy-Item (Join-Path $MeshEmuDumpSrc "$msHashPrefix.ms.dxil") $dump1 -Force
Copy-Item (Join-Path $MeshEmuDumpSrc "$psHashPrefix.ps.dxil") $dump1 -Force
Copy-Item (Join-Path $MeshEmuDumpSrc "${msHashPrefix}_${psHashPrefix}.pair") $dump1 -Force

$me1Samples = New-Object System.Collections.Generic.List[double]
for ($i = 1; $i -le $Repeats; $i++) {
    $outCache = Join-Path $WorkDir "meshemu_cache_1p_r$i"
    if (Test-Path $outCache) { Remove-Item -Recurse -Force $outCache }
    # Remove any .ll created inside dump1 so each rep measures cold convert.py
    Get-ChildItem $dump1 -Filter '*.ll' -File -ErrorAction SilentlyContinue | Remove-Item -Force
    $r = Invoke-ProcTimedOrThrow -FileName 'python.exe' -ArgLine ('-I "{0}" "{1}" "{2}"' -f $convPy, $dump1, $outCache) -WorkingDirectory $WorkDir -EnvVars @{ MESHEMU_NO_VS_MODE = $null } -LogPath (Join-Path $LogsDir "pilar_a_meshemu_1p_r$i.log")
    Assert-True (($r.StdOut + $r.StdErr) -match '1 converted, 0 failed') "MeshEmu convert.py 1-pair rep $i did not report 1 converted, 0 failed"
    $me1Samples.Add($r.WallMs)
}
$me1Stats = Get-Stats ([double[]]$me1Samples.ToArray())

$me16Samples = New-Object System.Collections.Generic.List[double]
for ($i = 1; $i -le 3; $i++) {
    $outCache = Join-Path $WorkDir "meshemu_cache_16p_r$i"
    if (Test-Path $outCache) { Remove-Item -Recurse -Force $outCache }
    Get-ChildItem $dump16 -Filter '*.ll' -File -ErrorAction SilentlyContinue | Remove-Item -Force
    $r = Invoke-ProcTimedOrThrow -FileName 'python.exe' -ArgLine ('-I "{0}" "{1}" "{2}"' -f $convPy, $dump16, $outCache) -WorkingDirectory $WorkDir -EnvVars @{ MESHEMU_NO_VS_MODE = $null } -LogPath (Join-Path $LogsDir "pilar_a_meshemu_16p_r$i.log")
    Assert-True (($r.StdOut + $r.StdErr) -match '16 converted, 0 failed') "MeshEmu convert.py 16-pair rep $i did not report 16 converted, 0 failed"
    $me16Samples.Add($r.WallMs)
}
$me16Stats = Get-Stats ([double[]]$me16Samples.ToArray())

$speedupPureVsMe1 = [Math]::Round($me1Stats.median / [double]$rustDxilJson.pure_fast_only.median_ms, 1)
$speedupE2eFastVsMe1 = [Math]::Round($me1Stats.median / [double]$rustDxilJson.e2e_fast_pair.median_ms, 2)
$speedupE2eAllVsMe1 = [Math]::Round($me1Stats.median / [double]$rustDxilJson.e2e_all_abi11.median_ms, 2)

Write-Host ("      Rust pure (fast pair): {0:F3} ms | Rust E2E (fast pair): {1:F2} ms | Rust E2E (full ABI11): {2:F2} ms" -f [double]$rustDxilJson.pure_fast_only.median_ms, [double]$rustDxilJson.e2e_fast_pair.median_ms, [double]$rustDxilJson.e2e_all_abi11.median_ms)
Write-Host ("      MeshEmu convert.py (1 pair): {0:F2} ms ({1}x pure / {2}x E2E fast) | (16 pairs): {3:F2} ms" -f $me1Stats.median, $speedupPureVsMe1, $speedupE2eFastVsMe1, $me16Stats.median)

# ---------------------------------------------------------------------------
# Pilar B — Offline parallel PSO warmer (Rust rayon vs C++ std::thread, 64 PSOs)
# ---------------------------------------------------------------------------
Write-Host '[3/5] Pilar B: Warmer offline paralelo (Rust rayon vs C++ v0.8.0, 16 bundles = 64 PSOs) ...'
$warmerRsDir = Join-Path $WorkDir 'warmer_rs'
$warmerCppDir = Join-Path $WorkDir 'warmer_cpp'
foreach ($wd in @($warmerRsDir, $warmerCppDir)) {
    New-Item -ItemType Directory -Force -Path (Join-Path $wd 'D3D12') | Out-Null
    Copy-FilePreserveTimestamp -Src $AgilityCoreSrc -Dst (Join-Path $wd 'D3D12\D3D12Core.dll')
    Copy-Item (Join-Path $CppDxcDir 'dxcompiler.dll') $wd -Force
    Copy-Item (Join-Path $CppDxcDir 'dxil.dll') $wd -Force
}
Copy-Item $RustWarmerExe (Join-Path $warmerRsDir 'mesh_warmer.exe') -Force
Copy-Item $CppWarmerExe (Join-Path $warmerCppDir 'mesh_warmer.exe') -Force

$sharedCache = Join-Path $WarmerBenchDir 'cache\translated'
$sharedReg = Join-Path $WarmerBenchDir 'logs\mesh_registry.bin'
$sharedRs = Join-Path $WarmerBenchDir 'sidecars\rs'
$sharedSh = Join-Path $WarmerBenchDir 'sidecars\shaders'
New-Item -ItemType Directory -Force -Path (Join-Path $sharedCache 'v11'), (Join-Path $WarmerBenchDir 'logs'), $sharedRs, $sharedSh | Out-Null
Copy-Item -Recurse -Force (Join-Path $BundlesSrc '*') (Join-Path $sharedCache 'v11')
Copy-Item -Force $RegistrySrc $sharedReg
Copy-Item -Force (Join-Path $SidecarRsSrc '*') $sharedRs
Copy-Item -Force (Join-Path $SidecarShSrc '*') $sharedSh

$threadConfigs = @(
    @{ Name = 't1'; Arg = '--threads 1'; Label = '1 thread' },
    @{ Name = 't4'; Arg = '--threads 4'; Label = '4 threads' },
    @{ Name = 'auto'; Arg = ''; Label = 'auto (16 threads)' }
)

$warmerResults = [ordered]@{}
$canonicalRsPsoCache = $null
$canonicalRsPipeLib = $null
$canonicalCppPsoCache = $null
$canonicalCppPipeLib = $null

foreach ($tc in $threadConfigs) {
    $rsWall = New-Object System.Collections.Generic.List[double]
    $rsReportMs = New-Object System.Collections.Generic.List[double]
    $cppWall = New-Object System.Collections.Generic.List[double]
    $cppReportMs = New-Object System.Collections.Generic.List[double]
    $rsPsoBytes = 0
    $rsLibBytes = 0
    $cppPsoBytes = 0
    $cppLibBytes = 0
    $rsThreadsReported = 0
    $cppThreadsReported = 0

    for ($rep = 1; $rep -le $Repeats; $rep++) {
        $order = @('rs', 'cpp')
        if (($rep % 2) -eq 0) { $order = @('cpp', 'rs') }
        foreach ($impl in $order) {
            $exe = if ($impl -eq 'rs') { Join-Path $warmerRsDir 'mesh_warmer.exe' } else { Join-Path $warmerCppDir 'mesh_warmer.exe' }
            $wd = if ($impl -eq 'rs') { $warmerRsDir } else { $warmerCppDir }
            $outDirRun = Join-Path $WarmerBenchDir ("out\{0}_{1}_r{2}" -f $tc.Name, $impl, $rep)
            New-Item -ItemType Directory -Force -Path (Join-Path $outDirRun 'warmer_logs') | Out-Null
            $repPath = Join-Path $outDirRun 'warmer_report.json'
            $pcPath = Join-Path $outDirRun 'pso_cache.bin'
            $plPath = Join-Path $outDirRun 'pipeline_lib.bin'
            $argLine = ('--registry "{0}" --cache-root "{1}" --log-dir "{2}" --report "{3}" --pso-cache "{4}" --pipeline-lib "{5}" --exe-name bench_harness.exe --rs-dir "{6}" --shaders-dir "{7}" --sdk-version 618 --sdk-path .\D3D12\ {8}' -f $sharedReg, $sharedCache, (Join-Path $outDirRun 'warmer_logs'), $repPath, $pcPath, $plPath, $sharedRs, $sharedSh, $tc.Arg).Trim()
            $r = Invoke-ProcTimedOrThrow -FileName $exe -ArgLine $argLine -WorkingDirectory $wd -EnvVars @{ MESH_HYBRID_PSO_CACHE = $null } -LogPath (Join-Path $LogsDir ("pilar_b_{0}_{1}_r{2}.log" -f $tc.Name, $impl, $rep))
            Assert-True (Test-Path $repPath) "missing warmer report: $repPath"
            $wr = Get-Content -Raw -Path $repPath | ConvertFrom-Json
            Assert-True ([int]$wr.psos_compiled -eq 64) "$impl $($tc.Name) rep$rep psos_compiled=$($wr.psos_compiled) != 64"
            Assert-True ([int]$wr.psos_failed -eq 0) "$impl $($tc.Name) rep$rep psos_failed=$($wr.psos_failed)"
            Assert-True ([string]$wr.commit_status -eq 'ok') "$impl $($tc.Name) rep$rep commit_status=$($wr.commit_status)"
            Assert-True ([bool]$wr.pso_cache_written -and [int]$wr.pso_cache_entries -eq 64) "$impl $($tc.Name) rep$rep pso_cache invalid"
            Assert-True ([bool]$wr.pipeline_lib_written -and [int]$wr.pipeline_lib_entries -eq 64) "$impl $($tc.Name) rep$rep pipeline_lib invalid"

            $pcBytes = (Get-Item $pcPath).Length
            $plBytes = (Get-Item $plPath).Length
            if ($impl -eq 'rs') {
                $rsWall.Add($r.WallMs)
                $rsReportMs.Add([double]$wr.total_time_ms)
                $rsPsoBytes = $pcBytes
                $rsLibBytes = $plBytes
                $rsThreadsReported = [int]$wr.threads
                if ($tc.Name -eq 'auto') { $canonicalRsPsoCache = $pcPath; $canonicalRsPipeLib = $plPath }
            } else {
                $cppWall.Add($r.WallMs)
                $cppReportMs.Add([double]$wr.total_time_ms)
                $cppPsoBytes = $pcBytes
                $cppLibBytes = $plBytes
                $cppThreadsReported = [int]$wr.threads
                if ($tc.Name -eq 'auto') { $canonicalCppPsoCache = $pcPath; $canonicalCppPipeLib = $plPath }
            }
        }
    }

    $rsWallSt = Get-Stats ([double[]]$rsWall.ToArray())
    $rsRepSt = Get-Stats ([double[]]$rsReportMs.ToArray())
    $cppWallSt = Get-Stats ([double[]]$cppWall.ToArray())
    $cppRepSt = Get-Stats ([double[]]$cppReportMs.ToArray())
    $deltaWallPct = [Math]::Round(($rsWallSt.median - $cppWallSt.median) / $cppWallSt.median * 100.0, 2)
    $deltaRepPct = [Math]::Round(($rsRepSt.median - $cppRepSt.median) / $cppRepSt.median * 100.0, 2)

    $warmerResults[$tc.Name] = [ordered]@{
        label = $tc.Label
        psos_total = 64
        bundles_total = 16
        rust = [ordered]@{
            threads = $rsThreadsReported
            wall_ms = $rsWallSt
            report_total_time_ms = $rsRepSt
            pso_cache_bytes = $rsPsoBytes
            pipeline_lib_bytes = $rsLibBytes
        }
        cpp = [ordered]@{
            threads = $cppThreadsReported
            wall_ms = $cppWallSt
            report_total_time_ms = $cppRepSt
            pso_cache_bytes = $cppPsoBytes
            pipeline_lib_bytes = $cppLibBytes
        }
        delta_wall_pct = $deltaWallPct
        delta_report_pct = $deltaRepPct
    }
    Write-Host ("      [{0}] Rust: wall={1:F1} ms (rep={2:F0} ms) | C++: wall={3:F1} ms (rep={4:F0} ms) | delta_wall={5:+0.00;-0.00;0.00}%" -f $tc.Label, $rsWallSt.median, $rsRepSt.median, $cppWallSt.median, $cppRepSt.median, $deltaWallPct)
}

Assert-True ($null -ne $canonicalRsPsoCache -and $null -ne $canonicalRsPipeLib) 'missing canonical Rust cache outputs'
Assert-True ($null -ne $canonicalCppPsoCache -and $null -ne $canonicalCppPipeLib) 'missing canonical C++ cache outputs'

# ---------------------------------------------------------------------------
# Pilar C — Real GPU ColdStart (PsoCount=1) & ColdStartHeavy (PsoCount=16)
# ---------------------------------------------------------------------------
Write-Host '[4/5] Pilar C: GPU ColdStart (PsoCount=1 y PsoCount=16) ...'

function Setup-MhRunDir {
    param([string]$Name, [string]$PsoCacheSrc, [string]$PipeLibSrc)
    $dir = Join-Path $RunsDir $Name
    New-Item -ItemType Directory -Force -Path (Join-Path $dir 'D3D12'), (Join-Path $dir 'cache\translated\v11'), (Join-Path $dir 'logs') | Out-Null
    Copy-FilePreserveTimestamp -Src $AgilityCoreSrc -Dst (Join-Path $dir 'D3D12\D3D12Core.dll')
    Copy-Item $HarnessExe $dir -Force
    Copy-Item $CppProxyDll (Join-Path $dir 'd3d12.dll') -Force
    Copy-Item (Join-Path $CppDxcDir 'dxcompiler.dll') $dir -Force
    Copy-Item (Join-Path $CppDxcDir 'dxil.dll') $dir -Force
    Get-ChildItem $ShadersSrc -Filter '*.dxil' -File | ForEach-Object { Copy-Item $_.FullName $dir -Force }
    Copy-Item -Recurse -Force (Join-Path $BundlesSrc '*') (Join-Path $dir 'cache\translated\v11')
    Copy-Item -Force $RegistrySrc (Join-Path $dir 'logs\mesh_registry.bin')
    if ($PsoCacheSrc) { Copy-Item -Force $PsoCacheSrc (Join-Path $dir 'cache\pso_cache.bin') }
    if ($PipeLibSrc) { Copy-Item -Force $PipeLibSrc (Join-Path $dir 'cache\pipeline_lib.bin') }
    return $dir
}

function Setup-MeshEmuRunDir {
    param([string]$Name)
    $dir = Join-Path $RunsDir $Name
    New-Item -ItemType Directory -Force -Path (Join-Path $dir 'D3D12'), (Join-Path $dir 'meshemu\cache') | Out-Null
    Copy-FilePreserveTimestamp -Src $AgilityCoreSrc -Dst (Join-Path $dir 'D3D12\D3D12Core.dll')
    Copy-Item $HarnessExe $dir -Force
    Copy-Item $MeshEmuProxyDll (Join-Path $dir 'd3d12.dll') -Force
    Get-ChildItem $ShadersSrc -Filter '*.dxil' -File | ForEach-Object { Copy-Item $_.FullName $dir -Force }
    Copy-Item -Recurse -Force (Join-Path $MeshEmuCacheSrc '*') (Join-Path $dir 'meshemu\cache')
    return $dir
}

$meColdDir = Setup-MeshEmuRunDir -Name 'meshemu_cold'
$mhColdDir = Setup-MhRunDir -Name 'mh_cold' -PsoCacheSrc $null -PipeLibSrc $null
$mhPreCppDir = Setup-MhRunDir -Name 'mh_prewarmed_cpp' -PsoCacheSrc $canonicalCppPsoCache -PipeLibSrc $canonicalCppPipeLib
$mhPreRsDir = Setup-MhRunDir -Name 'mh_prewarmed_rs' -PsoCacheSrc $canonicalRsPsoCache -PipeLibSrc $canonicalRsPipeLib

$coldDefs = @(
    @{ Name = 'meshemu_cold'; Label = 'MeshEmu 0.3.1-beta VS-mode (sin cache PSO)'; Kind = 'meshemu'; Dir = $meColdDir; UseCache = $false },
    @{ Name = 'mh_cold'; Label = 'mesh-hybrid C++ v0.8.0 (sin cache PSO)'; Kind = 'mh'; Dir = $mhColdDir; UseCache = $false },
    @{ Name = 'mh_prewarmed_cpp'; Label = 'mesh-hybrid + cache de mesh_warmer C++ v0.8.0'; Kind = 'mh'; Dir = $mhPreCppDir; UseCache = $true },
    @{ Name = 'mh_prewarmed_rs'; Label = 'mesh-hybrid + cache de mesh_warmer Rust Hito 2'; Kind = 'mh'; Dir = $mhPreRsDir; UseCache = $true }
)

function Run-ColdSuite {
    param([string]$SuiteName, [int]$PsoCount, [int]$NumRepeats)
    Write-Host ("      Suite {0}: PsoCount={1}, Repeats={2} procesos frescos (intercalados) ..." -f $SuiteName, $PsoCount, $NumRepeats)
    $store = @{}
    foreach ($cd in $coldDefs) {
        $store[$cd.Name] = [pscustomobject]@{
            Def = $cd
            PsoMs = New-Object System.Collections.Generic.List[double]
            PerPsoMs = New-Object System.Collections.Generic.List[double]
            FrameMs = New-Object System.Collections.Generic.List[double]
            GpuMs = New-Object System.Collections.Generic.List[double]
            RecMs = New-Object System.Collections.Generic.List[double]
            Rep1PsoMs = 0.0
            TotalHits = 0
            TotalHitsPso = 0
            TotalHitsLib = 0
            TotalRejected = 0
            TotalIgnored = 0
            PixelHashes = New-Object System.Collections.Generic.List[string]
            PassAll = $true
            MaxDelta = 0
            MaxBig = 0
        }
    }

    for ($rep = 1; $rep -le $NumRepeats; $rep++) {
        $order = @($coldDefs)
        if (($rep % 2) -eq 0) { [array]::Reverse($order) }
        foreach ($cd in $order) {
            $name = $cd.Name
            $dir = $cd.Dir
            $dll = Join-Path $dir 'd3d12.dll'
            $outRgba = Join-Path $dir ("{0}_rep{1}.rgba" -f $SuiteName, $rep)
            $logPath = Join-Path $LogsDir ("pilar_c_{0}_{1}_rep{2}.harness.log" -f $SuiteName, $name, $rep)
            $envMap = @{
                HARNESS_MS_GAME = '1'
                HARNESS_WARMUP = '0'
                HARNESS_GRID_X = '9'
                HARNESS_GRID_Y = '9'
                HARNESS_PSO_COUNT = [string]$PsoCount
                MESH_HYBRID_CAPTURE = $null
                MESH_HYBRID_DUMP = $null
                MESH_HYBRID_AUTO_FAST = $null
                MESHEMU_NO_VS_MODE = $null
            }
            if ($cd.Kind -eq 'mh') {
                $repLogDir = Join-Path $dir ("logs\{0}_rep{1}" -f $SuiteName, $rep)
                if (Test-Path $repLogDir) { Remove-Item -Recurse -Force $repLogDir }
                New-Item -ItemType Directory -Force -Path $repLogDir | Out-Null
                $envMap['MESH_HYBRID_CACHE_DIR'] = Join-Path $dir 'cache\translated'
                $envMap['MESH_HYBRID_LOG_DIR'] = $repLogDir
                $envMap['MESH_HYBRID_REGISTRY'] = Join-Path $dir 'logs\mesh_registry.bin'
                if ($cd.UseCache) {
                    $envMap['MESH_HYBRID_PSO_CACHE'] = Join-Path $dir 'cache\pso_cache.bin'
                    $envMap['MESH_HYBRID_PIPELINE_LIB'] = Join-Path $dir 'cache\pipeline_lib.bin'
                } else {
                    $envMap['MESH_HYBRID_PSO_CACHE'] = $null
                    $envMap['MESH_HYBRID_PIPELINE_LIB'] = $null
                }
            }
            $r = Invoke-ProcTimedOrThrow -FileName (Join-Path $dir 'bench_harness.exe') -ArgLine ('"{0}" gpu cold 1 "{1}"' -f $dll, $outRgba) -WorkingDirectory $dir -EnvVars $envMap -LogPath $logPath
            $hj = Get-JsonFromLine -Text $r.StdOut -What "$SuiteName $name rep$rep"
            Assert-True ([string]$hj.mode -eq 'cold') "$SuiteName $name rep$rep wrong mode"
            Assert-True ([int]$hj.pso_count -eq $PsoCount) "$SuiteName $name rep$rep pso_count=$($hj.pso_count)"
            Assert-True ([int]$hj.covered_pixels -eq 51044) "$SuiteName $name rep$rep covered=$($hj.covered_pixels) != 51044"

            # Pixel comparison against deterministic CPU reference
            $cmpLog = Join-Path $LogsDir ("pilar_c_{0}_{1}_rep{2}.compare.log" -f $SuiteName, $name, $rep)
            $cmpRes = Invoke-ProcTimedOrThrow -FileName 'python.exe' -ArgLine ('"{0}" --compare "{1}" "{2}"' -f $RefScript, $CpuRefRgba, $outRgba) -WorkingDirectory $RepoRoot -LogPath $cmpLog
            $cmp = Get-JsonFromLine -Text $cmpRes.StdOut -What "$SuiteName $name rep$rep compare"
            Assert-True ([bool]$cmp.pass) "$SuiteName $name rep$rep pixel compare FAIL"
            Assert-True ([int]$cmp.big_pixels_gt2 -eq 0) "$SuiteName $name rep$rep big_pixels_gt2=$($cmp.big_pixels_gt2)"

            $st = $store[$name]
            $st.PsoMs.Add([double]$hj.pso_create_ms)
            $st.PerPsoMs.Add([double]$hj.pso_create_ms_per_pso)
            $st.FrameMs.Add([double]$hj.first_frame_ms)
            $st.GpuMs.Add([double]$hj.first_dispatch_gpu_ms)
            $st.RecMs.Add([double]$hj.record_ms)
            if ($rep -eq 1) { $st.Rep1PsoMs = [double]$hj.pso_create_ms }
            $st.PixelHashes.Add([string]$hj.pixel_hash)
            if ([int]$cmp.max_channel_delta -gt $st.MaxDelta) { $st.MaxDelta = [int]$cmp.max_channel_delta }
            if ([int]$cmp.big_pixels_gt2 -gt $st.MaxBig) { $st.MaxBig = [int]$cmp.big_pixels_gt2 }

            if ($cd.Kind -eq 'mh') {
                $failedFiles = @(Get-ChildItem (Join-Path $repLogDir 'failed') -File -ErrorAction SilentlyContinue)
                Assert-True ($failedFiles.Count -eq 0) "$SuiteName $name rep$rep has failed files"
                if ($cd.UseCache) {
                    $ci = Get-PsoCacheLogInfo -Path (Join-Path $repLogDir 'capture.jsonl')
                    Assert-True ($ci.loaded) "$SuiteName $name rep$rep did not load pso_cache/pipeline_lib"
                    Assert-True ($ci.hit_count -ge ($PsoCount * 2)) "$SuiteName $name rep$rep hits=$($ci.hit_count) < $($PsoCount * 2)"
                    Assert-True ($ci.rejected_count -eq 0) "$SuiteName $name rep$rep rejected_count=$($ci.rejected_count)"
                    Assert-True ($ci.ignored_count -eq 0) "$SuiteName $name rep$rep ignored_count=$($ci.ignored_count)"
                    $st.TotalHits += $ci.hit_count
                    $st.TotalHitsPso += $ci.hit_pso_cache
                    $st.TotalHitsLib += $ci.hit_pipeline_lib
                    $st.TotalRejected += $ci.rejected_count
                    $st.TotalIgnored += $ci.ignored_count
                }
            }
            Write-Host ("        rep{0} {1,-17} pso={2,7:F3} ms (per={3,6:F3}) gpu={4,6:F3} ms hash={5}" -f $rep, $name, [double]$hj.pso_create_ms, [double]$hj.pso_create_ms_per_pso, [double]$hj.first_dispatch_gpu_ms, [string]$hj.pixel_hash)
        }
    }

    $configsOut = [ordered]@{}
    $baseMe = (Get-Stats ([double[]]$store['meshemu_cold'].PsoMs.ToArray())).median
    $baseCold = (Get-Stats ([double[]]$store['mh_cold'].PsoMs.ToArray())).median
    foreach ($cd in $coldDefs) {
        $st = $store[$cd.Name]
        $psoSt = Get-Stats ([double[]]$st.PsoMs.ToArray())
        $perSt = Get-Stats ([double[]]$st.PerPsoMs.ToArray())
        $frmSt = Get-Stats ([double[]]$st.FrameMs.ToArray())
        $gpuSt = Get-Stats ([double[]]$st.GpuMs.ToArray())
        $recSt = Get-Stats ([double[]]$st.RecMs.ToArray())
        $configsOut[$cd.Name] = [ordered]@{
            label = $cd.Label
            pso_count = $PsoCount
            pso_create_ms = $psoSt
            pso_create_ms_per_pso = $perSt
            rep1_pso_create_ms = [Math]::Round($st.Rep1PsoMs, 4)
            first_frame_ms = $frmSt
            first_dispatch_gpu_ms = $gpuSt
            record_ms = $recSt
            delta_vs_meshemu_cold_pct = [Math]::Round(($psoSt.median - $baseMe) / $baseMe * 100.0, 2)
            delta_vs_mh_cold_pct = [Math]::Round(($psoSt.median - $baseCold) / $baseCold * 100.0, 2)
            cache = [ordered]@{
                total_hits = $st.TotalHits
                hits_pso_cache = $st.TotalHitsPso
                hits_pipeline_lib = $st.TotalHitsLib
                total_rejected = $st.TotalRejected
                total_ignored = $st.TotalIgnored
            }
            pixel_match = [ordered]@{
                pass_all = $st.PassAll
                max_channel_delta = $st.MaxDelta
                big_pixels_gt2_max = $st.MaxBig
                hashes = @($st.PixelHashes | Select-Object -Unique)
            }
        }
    }
    return [ordered]@{
        pso_count = $PsoCount
        repeats = $NumRepeats
        configs = $configsOut
    }
}

$cold1 = Run-ColdSuite -SuiteName 'ColdStart' -PsoCount 1 -NumRepeats $Repeats
$cold16 = Run-ColdSuite -SuiteName 'ColdStartHeavy' -PsoCount 16 -NumRepeats $HeavyRepeats

# ---------------------------------------------------------------------------
# 5) Write results.json, results_sanitized.json, and summary.txt
# ---------------------------------------------------------------------------
Write-Host '[5/5] Escribiendo results.json, results_sanitized.json y summary.txt ...'
$results = [ordered]@{
    schema = 'mesh-hybrid-rs-bench-hito2-v1'
    milestone = 'Hito 2'
    version = '0.8.0-alpha.1'
    generated_at_utc = (Get-Date).ToUniversalTime().ToString('yyyy-MM-ddTHH:mm:ssZ')
    sanitized = $false
    host = [ordered]@{
        os = [System.Environment]::OSVersion.VersionString
        gpu = $gpuCaps.adapter_name
        mesh_shader_tier_real = [int]$gpuCaps.MeshShaderTier
        logical_cpus = [Environment]::ProcessorCount
        agility_d3d12core = $agilityVer
        dxc_version = $dxcVersion
    }
    binaries = [ordered]@{
        rust_mesh_warmer = [ordered]@{
            bytes = $rustWarmerBytes
            sha256 = $rustWarmerSha
            imports = $rustWarmerImports
        }
        cpp_mesh_warmer = [ordered]@{
            bytes = $cppWarmerBytes
            sha256 = $cppWarmerSha
            imports = $cppWarmerImports
        }
        cpp_d3d12_proxy_sha256 = $cppProxySha
        meshemu_proxy_sha256 = $meshemuProxySha
    }
    pilar_a_dxil = [ordered]@{
        rust_bench_dxil_e2e = $rustDxilJson
        meshemu_convert_py_1pair_ms = $me1Stats
        meshemu_convert_py_16pair_ms = $me16Stats
        speedup_pure_fast_vs_meshemu_1pair = $speedupPureVsMe1
        speedup_e2e_fast_vs_meshemu_1pair = $speedupE2eFastVsMe1
        speedup_e2e_all_abi11_vs_meshemu_1pair = $speedupE2eAllVsMe1
    }
    pilar_b_warmer_64psos = $warmerResults
    pilar_c_gpu_coldstart = [ordered]@{
        ColdStart = $cold1
        ColdStartHeavy = $cold16
    }
}

$rawJsonPath = Join-Path $BenchRoot 'results.json'
$sanJsonPath = Join-Path $BenchRoot 'results_sanitized.json'
$summaryPath = Join-Path $BenchRoot 'summary.txt'

$rawJsonText = $results | ConvertTo-Json -Depth 20
Write-Utf8File -Path $rawJsonPath -Text $rawJsonText

$sanitizedObj = $rawJsonText | ConvertFrom-Json
$sanitizedObj.sanitized = $true
$sanJsonText = Sanitize-Text -Text ($sanitizedObj | ConvertTo-Json -Depth 20)
Write-Utf8File -Path $sanJsonPath -Text $sanJsonText

$lines = New-Object System.Collections.Generic.List[string]
$lines.Add('=== mesh-hybrid-rs Hito 2 Benchmark Summary ===')
$lines.Add(("UTC: {0} | GPU: {1} (MeshShaderTier={2}) | CPUs: {3} | Agility: {4}" -f $results.generated_at_utc, $gpuCaps.adapter_name, $gpuCaps.MeshShaderTier, [Environment]::ProcessorCount, $agilityVer))
$lines.Add(("Binaries: Rust mesh_warmer.exe = {0} B | C++ mesh_warmer.exe = {1} B ({2:+0.0;-0.0;0.0}%)" -f $rustWarmerBytes, $cppWarmerBytes, [Math]::Round(($rustWarmerBytes - $cppWarmerBytes) / $cppWarmerBytes * 100.0, 1)))
$lines.Add(("Rust imports: {0}" -f ($rustWarmerImports -join ', ')))
$lines.Add(("C++  imports: {0}" -f ($cppWarmerImports -join ', ')))
$lines.Add('')
$lines.Add('--- Pilar A: DXIL Translation (ms_game.dxil + ps_simple.dxil) ---')
$lines.Add(("  Rust mh-dxil pure (fast pair):    {0,8:F3} ms (min={1:F3}, max={2:F3})" -f [double]$rustDxilJson.pure_fast_only.median_ms, [double]$rustDxilJson.pure_fast_only.min_ms, [double]$rustDxilJson.pure_fast_only.max_ms))
$lines.Add(("  Rust mh-dxil pure (full ABI 11):  {0,8:F3} ms (min={1:F3}, max={2:F3})" -f [double]$rustDxilJson.pure_all_abi11.median_ms, [double]$rustDxilJson.pure_all_abi11.min_ms, [double]$rustDxilJson.pure_all_abi11.max_ms))
$lines.Add(("  Rust E2E + COM DXC (fast pair):   {0,8:F2} ms (min={1:F2}, max={2:F2})" -f [double]$rustDxilJson.e2e_fast_pair.median_ms, [double]$rustDxilJson.e2e_fast_pair.min_ms, [double]$rustDxilJson.e2e_fast_pair.max_ms))
$lines.Add(("  Rust E2E + COM DXC (full ABI 11): {0,8:F2} ms (min={1:F2}, max={2:F2})" -f [double]$rustDxilJson.e2e_all_abi11.median_ms, [double]$rustDxilJson.e2e_all_abi11.min_ms, [double]$rustDxilJson.e2e_all_abi11.max_ms))
$lines.Add(("  MeshEmu convert.py (1 pair):      {0,8:F2} ms ({1}x vs pure, {2}x vs E2E fast, {3}x vs E2E ABI11)" -f $me1Stats.median, $speedupPureVsMe1, $speedupE2eFastVsMe1, $speedupE2eAllVsMe1))
$lines.Add(("  MeshEmu convert.py (16 pairs):    {0,8:F2} ms (min={1:F2}, max={2:F2})" -f $me16Stats.median, $me16Stats.min, $me16Stats.max))
$lines.Add('')
$lines.Add('--- Pilar B: Offline Warmer (16 bundles = 64 PSOs, --exe-name staging, Agility 1.618.3) ---')
foreach ($k in $warmerResults.Keys) {
    $w = $warmerResults[$k]
    $lines.Add(("  {0,-18} Rust wall={1,7:F1} ms (rep={2,4:F0}) | C++ wall={3,7:F1} ms (rep={4,4:F0}) | delta_wall={5:+0.00;-0.00;0.00}% | pso_cache={6}/{7} B | pipe_lib={8}/{9} B" -f $w.label, $w.rust.wall_ms.median, $w.rust.report_total_time_ms.median, $w.cpp.wall_ms.median, $w.cpp.report_total_time_ms.median, $w.delta_wall_pct, $w.rust.pso_cache_bytes, $w.cpp.pso_cache_bytes, $w.rust.pipeline_lib_bytes, $w.cpp.pipeline_lib_bytes))
}
$lines.Add('')
$lines.Add('--- Pilar C: Real GPU ColdStart (PsoCount=1) & ColdStartHeavy (PsoCount=16) ---')
foreach ($suite in @(@('ColdStart', $cold1), @('ColdStartHeavy', $cold16))) {
    $sname = $suite[0]; $sobj = $suite[1]
    $lines.Add(("  [{0} | PsoCount={1} | Repeats={2}]" -f $sname, $sobj.pso_count, $sobj.repeats))
    foreach ($cname in @('meshemu_cold', 'mh_cold', 'mh_prewarmed_cpp', 'mh_prewarmed_rs')) {
        $c = $sobj.configs[$cname]
        $lines.Add(("    {0,-17} pso_med={1,7:F3} ms (per={2,6:F3}) rep1={3,7:F3} ms gpu={4,6:F3} ms | hits={5} rej={6} ign={7} | dvsMe={8:+0.00;-0.00;0.00}% dvsCold={9:+0.00;-0.00;0.00}%" -f $cname, $c.pso_create_ms.median, $c.pso_create_ms_per_pso.median, $c.rep1_pso_create_ms, $c.first_dispatch_gpu_ms.median, $c.cache.total_hits, $c.cache.total_rejected, $c.cache.total_ignored, $c.delta_vs_meshemu_cold_pct, $c.delta_vs_mh_cold_pct))
    }
}
Write-Utf8File -Path $summaryPath -Text (($lines -join "`r`n") + "`r`n")
foreach ($ln in $lines) { Write-Host $ln }
Write-Host "Results: $rawJsonPath"
Write-Host "Sanitized: $sanJsonPath"
