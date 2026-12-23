# Benchmark `v0.10.5` — `mesh-hybrid-rs` (Hito 6.5, hotfix blob `CreatePipelineLibrary` / Debug Layer)

> Datos en bruto saneados: [`docs/benchmark_v0105_results.json`](benchmark_v0105_results.json)
> (`schema=mesh-hybrid-rs-bench-v0105`, `milestone="Hito 6.5"`, `version="0.10.5"`, sin rutas locales ni hostname).
> Script reproducible: [`scripts/run_hito3_benchmark.ps1`](../scripts/run_hito3_benchmark.ps1).
> Ejecución: `2026-12-23T04:44:51Z`. Host: Windows 10 (`10.0.19044`), **16 CPUs lógicos**,
> GPU **AMD Radeon (TM) Graphics** (`MeshShaderTier=0` real, `HighestShaderModel=0x67`),
> Agility SDK `1.618.3.0.20251110.1`, DXC `1.9.2602.17`. `MESH_HYBRID_CAPTURE=0` en repeticiones cronometradas; paridad de píxeles **100 %** (`big_pixels_gt2 = 0`).
> Los hashes de píxeles de `Indirect`/`IndirectLarge` se validan en cada ejecución contra la referencia CPU y contra el hash directo de la misma sesión/GPU (`reference.direct_reference_*`), sin hashes hardcodeados por GPU.

## Binarios auditados

| Artefacto | Tamaño | Exports | Imports prohibidos | SHA-256 |
|---|---:|---:|---:|---|
| `d3d12.dll` (Rust `v0.10.5`, LTO fat) | **1 307 648 B** (−16.3 % vs C++ local) | **70** (69 + `@99 NONAME`) | **0** | `96fe0c9f218878c6ed898bde47d7f90dd19e3a53a85b60de457d2d2377f896a6` |
| `d3d12.dll` (C++ local actual) | 1 562 112 B | **70** | — | `e4ceb232316623bacc25a4d145c1517cc6e252d76aaacb838846bf3a4106320e` |
| `d3d12.dll` (`MeshEmu 0.3.1-beta`) | 576 000 B | — | — | `2337c9365323bc5675a3d24d25d8dcc0faad347a4f395b63c6b0f3c964e69b6b` |
| `mesh_warmer.exe` (Rust `v0.10.5`, LTO fat) | **1 409 536 B** | `D3D12SDKPath` + `D3D12SDKVersion` | **0** | `d0feb30911ccde5154aaa06576db88ee6aad9c03f39495af89213aef7c8a60af` |
| `mesh_warmer.exe` (C++ local actual) | 1 197 568 B | — | — | `4be701c92e204e5b3e5b563e4391a92fd0d54a9af33a2c2bfeed35da1888ecb8` |

## Análisis técnico de `v0.10.5` (2 bloques)

### Bloque 1 — Issue #2: vida útil del blob de `CreatePipelineLibrary`
- `PsoCacheDeviceState` retiene el blob MHPL v1 en `pipe_lib_blob: Box<[u8]>` (dirección heap estable, nunca reasignada) durante toda la vida de `ID3D12PipelineLibrary1`; `Drop` explícito libera la librería COM (`Release`) antes que el blob.
- En fallo de creación se limpia el blob, se libera cualquier puntero devuelto y se registra `driver_pso_failure` con `stage`/`source`/HRESULT simbólico/`GetDeviceRemovedReason` (slot 37). Ante `DEVICE_REMOVED` se corta la ruta afectada sin reintentos en bucle; errores recuperables (`E_INVALIDARG`, mismatch de identidad) degradan limpiamente a `pso_cache.bin` v2.
- Diagnósticos y parada temprana equivalentes en `create_cs_pso`, `create_gfx_pso`, dummy compute, stream fallback y ruta Zero-Parse (`cs_fast`/`gfx_fast`/`gfx_tier0`).
- Tests unitarios: dirección/contenido estables del `Box<[u8]>` al mover el estado, `Release()` exactamente una vez con COM falso y tablas HRESULT/removed reason.

### Bloque 2 — Higiene D3D12 Debug Layer
- Sin llamadas runtime a `GetGPUDescriptorHandleForHeapStart` en `mh-emu`/`mh-proxy` (solo definición de vtable/test ABI).
- `rawIb` de `TopologyCache` se crea en `COMMON` y transiciona con `ResourceBarrier` a `UNORDERED_ACCESS` en el miss (elimina warning 1328).
- Test GPU real `gpu_coldstart_debug_layer`: warmer CLI `--prepare` + warm para generar `pipeline_lib.bin` + `meta_index.bin` + `pso_cache.bin`; device fresco con `ID3D12Debug` + `ID3D12InfoQueue`; ColdStart Zero-Parse + `DispatchMesh` real (TopologyCache miss) con `infoqueue_errors=0`, `warnings=0`.

## Resultados del benchmark de 8 modos (`MESH_HYBRID_CAPTURE=0`, 100 % paridad píxeles)

### 1. `Standard` — 9×9 directo (`N=1000`, `warmup=200`, `repeats=5`, hash `0xc8ac65937b9d7649`)

| Config | GPU µs (min..max) | CPU µs | Δ GPU vs `MeshEmu` VS | Δ GPU vs C++ `FAST` |
|---|---:|---:|---:|---:|
| `MeshEmu 0.3.1-beta` VS-mode | 14.23 (13.81..14.75) | 1.47 | 0.00 % | +12.95 % |
| `MeshEmu 0.3.1-beta` FALLBACK | 14.33 (13.68..14.97) | 1.50 | +0.75 % | +13.80 % |
| `C++ local` `FAST` | 12.59 (12.17..13.62) | 0.31 | −11.46 % | 0.00 % |
| `C++ local` `FALLBACK` | 18.60 (18.08..19.75) | 0.93 | +30.72 % | +47.65 % |
| `Rust FALLBACK` (packed FP16) | 18.12 (17.44..18.37) | 0.55 | +27.39 % | +43.88 % |
| **`Rust Tier-0 Indexed (auto)`** | **10.56 (10.45..11.78)** | **0.41** | **−25.75 %** | **−16.14 %** |
| **`Rust Dynamic (topo_cache=off)`** | **12.87 (12.05..13.36)** | **0.54** | **−9.53 %** | **+2.19 %** |

### 2. `Large` — 27×30 directo (`N=1000`, `warmup=200`, `repeats=5`, hash `0x46d12c32f7bd7fad`)

| Config | GPU µs (min..max) | CPU µs | Δ GPU vs `MeshEmu` VS | Δ GPU vs C++ `FAST` |
|---|---:|---:|---:|---:|
| `MeshEmu 0.3.1-beta` VS-mode | 73.21 (71.44..90.80) | 1.46 | 0.00 % | +51.53 % |
| `MeshEmu 0.3.1-beta` FALLBACK | 156.08 (148.25..161.52) | 1.45 | +113.20 % | +223.07 % |
| `C++ local` `FAST` | 48.31 (47.74..51.67) | 0.31 | −34.01 % | 0.00 % |
| `C++ local` `FALLBACK` | 193.82 (155.36..211.23) | 1.21 | +164.76 % | +301.20 % |
| `Rust FALLBACK` (packed FP16) | 200.28 (174.94..207.36) | 0.56 | +173.58 % | +314.57 % |
| **`Rust Tier-0 Indexed (auto)`** | **47.22 (46.86..47.60)** | **0.40** | **−35.50 %** | **−2.26 %** |
| **`Rust Dynamic (topo_cache=off)`** | **65.28 (61.72..67.53)** | **0.81** | **−10.83 %** | **+35.13 %** |

### 3. `MultiDispatch` — 9×9 directo (`N=32`, `warmup=32`, `repeats=5`, hash `0xc8ac65937b9d7649`)

| Config | GPU µs (min..max) | CPU µs | Δ GPU vs `MeshEmu` VS | Δ GPU vs C++ `FAST` | Telemetría warmup |
|---|---:|---:|---:|---:|---|
| `MeshEmu 0.3.1-beta` VS-mode | 134.25 (134.23..160.39) | 1.47 | 0.00 % | +28.99 % | — |
| `C++ local` `FAST` | 104.08 (104.08..104.10) | 0.32 | −22.47 % | 0.00 % | `topo_cache=hit 31, miss 1` |
| **`Rust Tier-0 Indexed (auto)`** | **104.09 (104.08..104.27)** | **0.42** | **−22.47 %** | **0.00 %** | `topo_cache=hit 31, miss 1` |
| **`Rust Dynamic (topo_cache=off, fusion=auto)`** | **112.02 (111.79..136.04)** | **0.34** | **−16.56 %** | **+7.62 %** | `fused=32, max_batch=32` |

### 4. `Indirect`, `IndirectLarge` y `AsMs`

| Modo | Config | GPU µs (min..max) | CPU µs | Δ GPU vs C++ | Validación de paridad |
|---|---|---|---:|---:|---|
| `Indirect` (9×9, hash `0xc8ac65937b9d7649`) | `C++ local` `FAST` | 22.35 (20.85..33.09) | 2.00 | 0.00 % | CPU `big_pixels_gt2 == 0`; directo `true` |
| `Indirect` (9×9) | `Rust rs_fallback` | 21.32 (19.40..23.40) | 1.88 | −4.63 % | CPU `big_pixels_gt2 == 0`; directo `true` |
| `Indirect` (9×9) | **`Rust rs_fast`** | **20.56 (18.59..22.82)** | **1.98** | **−8.04 %** | CPU `big_pixels_gt2 == 0`; directo `true` |
| `IndirectLarge` (27×30, hash `0x46d12c32f7bd7fad`) | `C++ local` `FAST` | 57.58 (56.64..58.54) | 1.97 | 0.00 % | CPU `big_pixels_gt2 == 0`; directo `true` |
| `IndirectLarge` (27×30) | `Rust rs_fallback` | 142.79 (136.71..154.82) | 1.87 | +147.99 % | CPU `big_pixels_gt2 == 0`; directo `true` |
| `IndirectLarge` (27×30) | **`Rust rs_fast`** | **57.66 (57.59..58.63)** | **1.95** | **+0.14 %** | CPU `big_pixels_gt2 == 0`; directo `true` |
| `AsMs` (cull 49.11 %, hash `0x02441de45ad058c5`) | `C++ local` `AS+MS` | 60.62 (53.43..79.58) | 3.86 | 0.00 % | 25 976 / 51 044 píxeles cubiertos |
| `AsMs` (cull 49.11 %, hash `0x02441de45ad058c5`) | **`Rust rs_asms`** | **61.43 (58.35..65.44)** | **3.30** | **+1.35 %** | 25 976 / 51 044 píxeles cubiertos |

Referencias directas de sesión (`results.json`):
- `Indirect`: `direct_reference_hash=0xc8ac65937b9d7649`, `direct_reference_source=warmup_direct_same_session_gpu`, `local_direct_reference_source=Standard_rs_direct_same_run`, `local_direct_reference_match=true`.
- `IndirectLarge`: `direct_reference_hash=0x46d12c32f7bd7fad`, `direct_reference_source=warmup_direct_same_session_gpu`, `local_direct_reference_source=Large_rs_direct_same_run`, `local_direct_reference_match=true`.

### 5. `ColdStart` (1 PSO) y `ColdStartHeavy` (16 PSOs)

| Suite | Config | `pso_med` (ms) | `rep1` (ms) | Δ vs `MeshEmu` cold | Δ vs C++ prewarmed | Sonda `rs_prewarmed` |
|---|---|---:|---:|---:|---:|---|
| `ColdStart` | `MeshEmu 0.3.1-beta` | 1.991 | 3.698 | 0.00 % | +68.19 % | — |
| | `C++ local` prewarmed | 1.184 | 0.704 | −40.54 % | 0.00 % | — |
| | `C++ local` cold | 1.099 | 4.852 | −44.81 % | −7.17 % | — |
| | `Rust rs_cold` | 2.227 | 5.160 | +11.82 % | +88.07 % | — |
| | **`Rust rs_prewarmed`** | **0.668** | **0.668** | **−66.45 %** | **−43.56 %** | `meta_hits=1/1, dxil_parses=0, lib_hits=2/2, rej=0` |
| `ColdStartHeavy` | `MeshEmu 0.3.1-beta` | 16.507 | 45.580 | 0.00 % | +65.45 % | — |
| | `C++ local` prewarmed | 9.977 | 11.317 | −39.56 % | 0.00 % | — |
| | `C++ local` cold | 13.830 | 79.046 | −16.22 % | +38.62 % | — |
| | `Rust rs_cold` | 20.989 | 76.508 | +27.16 % | +110.38 % | — |
| | **`Rust rs_prewarmed`** | **7.546** | **3.316** | **−54.28 %** | **−24.36 %** | `meta_hits=16/16, dxil_parses=0, lib_hits=32/32, rej=0` |

> Nota de varianza: en este host compartido (`ColdStart`/`ColdStartHeavy` con procesos nuevos) los valores absolutos y medianas fluctúan entre ejecuciones. Esta es la ejecución completa de 8 modos seleccionada (repeticiones por defecto: 5 en modos cálidos, 3 en `ColdStartHeavy`); en `ColdStartHeavy` la media de `rs_prewarmed` es **7.127 ms** (min **3.316 ms**) frente a `C++ local` prewarmed media **9.501 ms** (min **7.210 ms**). Los probes de `rs_prewarmed` confirman la ruta cacheada pura: `meta_hits=1/1` y `16/16`, `dxil_parses=0`, `lib_hits=2/2` y `32/32`, `pso_cache_hits=0`, `rejected=0`, `ignored=0`.

> Nota de insumos C++: en este host la caché del checkout hermano `..\mesh-hybrid\build\bench\runs\mh_prewarmed` se había regenerado con hashes de layout distintos, lo que provocaba que `cpp_prewarmed` convirtiera en vivo y emitiera JSON de fallo recuperable. Para que la comparación fuera consistente se ejecutó con `-CppRepoRoot build\verify_v0105\cpp_shim` (copia local fijada con el mismo binario C++ `e4ceb232...` y la caché de layouts Hito 5B coincidente); con ella `cpp_prewarmed` obtiene `total_hits=10` (ColdStart) y `96` (ColdStartHeavy), `rejected=0`, y ningún fichero `failed/`.

## Muestras oficiales `D3D12MeshShaders` (4/4 OK, `exit=0`, `skipped=0`, `failed_files=0`)

- `MeshletRender`: `FAST=1740`
- `MeshletInstancing`: `FAST=580`
- `MeshletCull`: `FALLBACK=1716`
- `DynamicLOD`: `FALLBACK=579`

## Reproducción

```powershell
cargo build --release -p mh-warmer -p mh-proxy
powershell -NoProfile -ExecutionPolicy Bypass -File scripts\run_hito3_benchmark.ps1 `
  -CppRepoRoot build\verify_v0105\cpp_shim -OutDir build\bench_v0105
```

(`-CppRepoRoot` debe apuntar al checkout C++ con binarios y caché Hito 5B coherentes con los insumos del harness; sin el parámetro se usa el checkout hermano `..\mesh-hybrid`.)
