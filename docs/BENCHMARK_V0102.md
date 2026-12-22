# Benchmark `v0.10.2` — `mesh-hybrid-rs` (Hito 6.2, hotfix compatibilidad real)

> Datos en bruto saneados: [`docs/benchmark_v0102_results.json`](benchmark_v0102_results.json)
> (`schema=mesh-hybrid-rs-bench-v0102`, `milestone="Hito 6.2"`, `version="0.10.2"`, sin rutas locales ni hostname).
> Script reproducible: [`scripts/run_hito3_benchmark.ps1`](../scripts/run_hito3_benchmark.ps1).
> Ejecución: `2026-12-22T16:26:35Z`. Host: Windows 10 (`10.0.19044`), **16 CPUs lógicos**,
> GPU **AMD Radeon (TM) Graphics** (`MeshShaderTier=0` real, `HighestShaderModel=0x67`),
> Agility SDK `1.618.3.0.20251110.1`. `MESH_HYBRID_CAPTURE=0` en repeticiones cronometradas; paridad de píxeles **100 %** (`big_pixels_gt2 = 0`).

## Binarios auditados

| Artefacto | Tamaño | Exports | Imports prohibidos | SHA-256 |
|---|---:|---:|---:|---|
| `d3d12.dll` (Rust `v0.10.2`, LTO fat) | **1 301 504 B** (−12.7 % vs C++ local) | **70** (69 + `@99 NONAME`) | **0** | `df0e02a386739927679f384a9e91b64367283c056560677fc68d7ae4f6e25e65` |
| `d3d12.dll` (C++ local actual) | 1 490 944 B | **70** | — | `eb21e1c8764c3f4ae93f577d4eb577c0314ff38114bdeee63ec54af1793a3a46` |
| `d3d12.dll` (`MeshEmu 0.3.1-beta`) | 576 000 B | — | — | `ec4f59967bb0219f889a3abfae73934902b0cac15fd89adf2e015ecd7512b413` |
| `mesh_warmer.exe` (Rust `v0.10.2`, LTO fat) | **1 373 696 B** | — | **0** | `9d88617c3bd446acafba824cc7f27d69593051b5250dc3cc4d97544264cff37e` |
| `mesh_warmer.exe` (C++ local actual) | 1 144 320 B | — | — | `f709c7461ab01a24ceb11fc692d4ae650c1af3e176d4014a160a269825953a85` |

> Ambos warmers compilaron **80/80 PSOs** con cachés de igual tamaño: `pso_cache.bin` v2 **`80 704 B`** y `pipeline_lib.bin` MHPL v1 **`15 020 B`** (Rust: `225 ms`, C++: `238 ms`).

## Análisis técnico de `v0.10.2` (3 bloques)

### Bloque 1 — Crash `0xC0000005` en `nvwgf2umx.dll` (handles PSO reales)
- `CreatePipelineState` devuelve por defecto un `ID3D12PipelineState*` **real del driver** (`fast.gfx → fast.cs → fallback.gfx → fallback.cs → as_cs → tier0.gfx`, o dummy Compute PSO real en colisión/ausencia), con `AddRef` y registro en `pso_map`.
- Fallback real `null_vs` desde el stream original cuando no hay handle emulado, `compute_rs` o RIID soportado.
- `EmuStandInPso` sintético pasa a ser estrictamente opt-in (`MESH_HYBRID_SYNTHETIC_STANDIN=1`, desactivado por defecto).
- `ID3D12Device4::CreateCommandList1` verificado en el slot **51** (`offset_of!`), hookeando todos los tipos de command list y protegiendo `SetPipelineState`/`Reset`/`ClearState`/`ExecuteBundle`/`StorePipeline` contra stand-ins.

### Bloque 2 — Autodetección DXC (`crates/mh-d3d12-raw/src/dxc.rs`)
- `DxcSession::discover()` ordena la búsqueda: `MESH_HYBRID_DXC_DIR` → carpeta de `d3d12.dll` → carpeta del `.exe` host → `LoadLibraryW("dxcompiler.dll")` (con `dxil.dll` hermano) → `refs/…/third_party/dxc` + Windows Kits. Incluye tests de orden y deduplicación.

### Bloque 3 — Root Signatures 53–64 DWORDs (`crates/mh-emu/src/root_sig.rs`)
- **Regla de oro:** `CreateRootSignature` nunca falla la RS del juego; si el driver rechaza el blob original (p. ej. visibilidad `MESH` sin mesh shaders), reintenta con una RS host saneada (`MESH → VERTEX`, `AMP → HULL`, flags `DENY_VERTEX/HULL` limpiados) conservando hashes/bytes originales.
- Variantes auxiliares con visibilidad recortada (`CS`: `ALL/MESH/AMP → ALL`; `GFX`: `ALL/PIXEL` + `MESH/AMP` remapeados si caben) y mapas `old → new` separados (`gfx_param_map` / `compute_param_map`).
- Modo compacto de 8 DWORDs (`b0` como root CBV, upload ring 256 B/slot con dims + off) cuando el modo full (12 DWORDs) no cabe; si no cabe ni compacto, devuelve `None` degradando limpiamente.
- Tests sintéticos 53/56/62/64 DWORDs con samplers y mezcla de visibilidades + degradación limpia en 64 DWORDs todo `ALL`.

## Resultados del benchmark de 8 modos (`MESH_HYBRID_CAPTURE=0`, 100 % paridad píxeles)

### 1. `Standard` — 9×9 directo (`N=1000`, `warmup=200`, `repeats=5`, hash `0xc8ac65937b9d7649`)

| Config | GPU µs (min..max) | CPU µs | Δ GPU vs `MeshEmu` VS | Δ GPU vs C++ `FAST` |
|---|---:|---:|---:|---:|
| `MeshEmu 0.3.1-beta` VS-mode | 13.95 (13.67..15.59) | 1.48 | 0.00 % | +13.21 % |
| `MeshEmu 0.3.1-beta` FALLBACK | 14.38 (13.45..14.54) | 1.46 | +3.07 % | +16.68 % |
| `C++ local` `FAST` | 12.33 (12.04..13.03) | 0.29 | −11.66 % | 0.00 % |
| `C++ local` `FALLBACK` | 17.80 (16.76..86.29) | 0.88 | +27.55 % | +44.40 % |
| `Rust FALLBACK` (packed FP16) | 17.20 (16.57..17.84) | 0.54 | +23.24 % | +39.52 % |
| **`Rust Tier-0 Indexed (auto)`** | **10.63 (10.51..11.15)** | **0.38** | **−23.83 %** | **−13.77 %** |
| **`Rust Dynamic (topo_cache=off)`** | **13.51 (11.81..14.09)** | **0.55** | **−3.16 %** | +9.63 % |

### 2. `Large` — 27×30 directo (`N=1000`, `warmup=200`, `repeats=5`, hash `0x46d12c32f7bd7fad`)

| Config | GPU µs (min..max) | CPU µs | Δ GPU vs `MeshEmu` VS | Δ GPU vs C++ `FAST` |
|---|---:|---:|---:|---:|
| `MeshEmu 0.3.1-beta` VS-mode | 70.76 (69.12..71.71) | 1.47 | 0.00 % | +49.97 % |
| `MeshEmu 0.3.1-beta` FALLBACK | 134.52 (132.57..137.65) | 1.47 | +90.11 % | +185.11 % |
| `C++ local` `FAST` | 47.18 (45.00..48.17) | 0.29 | −33.32 % | 0.00 % |
| `C++ local` `FALLBACK` | 123.70 (121.16..126.37) | 0.84 | +74.81 % | +162.17 % |
| `Rust FALLBACK` (packed FP16) | 124.15 (121.81..133.00) | 0.53 | +75.46 % | +163.14 % |
| **`Rust Tier-0 Indexed (auto)`** | **48.82 (45.35..56.67)** | **0.40** | **−31.00 %** | +3.47 % |
| **`Rust Dynamic (topo_cache=off)`** | **59.21 (57.21..70.71)** | **0.81** | **−16.32 %** | +25.49 % |

### 3. `MultiDispatch` — 9×9 directo (`N=32`, `warmup=32`, `repeats=5`, hash `0xc8ac65937b9d7649`)

| Config | GPU µs (min..max) | CPU µs | Δ GPU vs `MeshEmu` VS | Δ GPU vs C++ `FAST` | Telemetría warmup |
|---|---:|---:|---:|---:|---|
| `MeshEmu 0.3.1-beta` VS-mode | 13.59 (13.42..26.26) | 1.49 | 0.00 % | +28.95 % | — |
| `C++ local` `FAST` | 10.54 (10.41..15.28) | 0.28 | −22.45 % | 0.00 % | — |
| **`Rust Tier-0 Indexed (auto)`** | **10.41 (10.41..13.44)** | **0.39** | **−23.42 %** | **−1.25 %** | `topo_cache=hit 31, miss 1` |
| **`Rust Dynamic (topo_cache=off, fusion=auto)`** | **11.66 (11.62..11.70)** | **0.35** | **−14.24 %** | +10.59 % | `fused=32, max_batch=32` |

### 4. `Indirect`, `IndirectLarge` y `AsMs`

| Modo | Config | GPU µs (min..max) | CPU µs | Δ GPU vs C++ |
|---|---|---:|---:|---:|
| `Indirect` (9×9) | `C++ local` `FAST` | 14.67 (14.47..16.04) | 1.92 | 0.00 % |
| `Indirect` (9×9) | **`Rust rs_fast`** | **13.52 (13.48..15.12)** | **1.90** | **−7.81 %** |
| `Indirect` (9×9) | `Rust rs_fallback` | 14.00 (13.81..14.44) | 1.86 | −4.60 % |
| `IndirectLarge` (27×30) | `C++ local` `FAST` | 56.31 (55.29..62.12) | 1.92 | 0.00 % |
| `IndirectLarge` (27×30) | **`Rust rs_fast`** | **56.41 (54.67..58.69)** | **1.92** | +0.18 % |
| `IndirectLarge` (27×30) | `Rust rs_fallback` | 121.26 (119.74..125.73) | 1.87 | +115.34 % |
| `AsMs` (cull 49.11 %, hash `0x02441de45ad058c5`) | `C++ local` `AS+MS` | 12.45 (11.95..12.80) | 3.58 | 0.00 % |
| `AsMs` (cull 49.11 %, hash `0x02441de45ad058c5`) | **`Rust rs_asms`** | **10.78 (10.56..11.80)** | **3.06** | **−13.41 %** |

### 5. `ColdStart` (1 PSO) y `ColdStartHeavy` (16 PSOs)

| Suite | Config | `pso_med` (ms) | `rep1` (ms) | Δ vs `MeshEmu` cold | Δ vs C++ prewarmed | Sonda `rs_prewarmed` |
|---|---|---:|---:|---:|---:|---|
| `ColdStart` | `MeshEmu 0.3.1-beta` | 0.914 | 4.002 | 0.00 % | +83.05 % | — |
| | `C++ local` prewarmed | 0.499 | 0.654 | −45.37 % | 0.00 % | — |
| | `Rust rs_cold` | 1.119 | 4.634 | +22.53 % | +124.28 % | — |
| | **`Rust rs_prewarmed`** | **0.497** | **0.645** | **−45.60 %** | **−0.42 %** | `meta_hits=1/1, dxil_parses=0, lib_hits=2/2, rej=0` |
| `ColdStartHeavy` | `MeshEmu 0.3.1-beta` | 9.516 | 60.673 | 0.00 % | +183.00 % | — |
| | `C++ local` prewarmed | 3.363 | 3.363 | −64.66 % | 0.00 % | — |
| | `Rust rs_cold` | 13.370 | 64.513 | +40.50 % | +297.61 % | — |
| | **`Rust rs_prewarmed`** | **3.119** | **3.119** | **−67.22 %** | **−7.24 %** | `meta_hits=16/16, dxil_parses=0, lib_hits=32/32, rej=0` |

## Muestras oficiales `D3D12MeshShaders` (4/4 OK, `exit=0`, `skipped=0`, `failed_files=0`, `psoFailed=0`)

- `MeshletRender`: `FAST=1401` (`467` dispatches, `pso=1`)
- `MeshletInstancing`: `FAST=468` (`pso=1`)
- `MeshletCull`: `FALLBACK=1377` (`pso=4`)
- `DynamicLOD`: `FALLBACK=465` (`pso=1`)

## Nota de entorno
- El build C++ local comparado (`1 490 944 B`, SHA-256 `eb21e1c8764c3f4a...`) es más reciente que Hito 8B y ya incluye su propia ruta rápida de `Tier-0 Indexed`. Rust `v0.10.2` sigue superándolo en `Standard` (−13.77 %), `MultiDispatch` (−1.25 %), `Indirect` (−7.81 %), `AsMs` (−13.41 %), `ColdStart` (−0.42 %) y `ColdStartHeavy` (−7.24 %).
- `scripts/run_hito3_benchmark.ps1` añadió fallback automático (`Resolve-FirstExisting`) hacia `build\bench_hito6` / `build\bench_v080` cuando los subdirectorios temporales `runs\` del repo C++ no existen.
