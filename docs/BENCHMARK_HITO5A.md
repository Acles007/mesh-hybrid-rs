# Benchmark Hito 5A — `mesh-hybrid-rs` `v0.9.0-alpha.0`

> Datos en bruto saneados: [`docs/benchmark_hito5a_results.json`](benchmark_hito5a_results.json)
> (`schema=mesh-hybrid-rs-bench-v090a0`, `milestone="Hito 5A"`, `version="0.9.0-alpha.0"`, sin rutas locales ni hostname).
> Script reproducible: [`scripts/run_hito3_benchmark.ps1`](../scripts/run_hito3_benchmark.ps1).
> Ejecución: `2026-12-21T05:40:26Z`. Host: Windows 10 (`10.0.19044`), **16 CPUs lógicos**,
> GPU **AMD Radeon (TM) Graphics** (`MeshShaderTier=0` real, `HighestShaderModel=0x67`),
> Agility SDK `1.618.3.0.20251110.1`. `MESH_HYBRID_CAPTURE=0` en las mediciones; paridad de píxeles 100 %.

## Binarios auditados

| Artefacto | Tamaño | Exports | Imports prohibidos | SHA-256 |
|---|---:|---:|---:|---|
| `d3d12.dll` (Rust `v0.9.0-alpha.0`) | **1 011 200 B** (−10.6 % vs C++ `1 131 520 B`) | **70** | **0** | `33f2b3688d0ac03d1fd1a12fc243f047f181eb98a4e23a910c0b5ffc7cec83d5` |
| `mesh_warmer.exe` (Rust) | **1 196 032 B** | — | **0** | `8926edca2084d4f42f10c444ec13febbb096dfede1f1884e8bf3982526bf95cc` |

## Análisis técnico

### Fase 1 — *Zero-Parse* O(1) en `CreatePipelineState` (`MHMI` v1 + `EmuStandInPso`)

- **`meta_index.bin` (`MHMI` v1)** en `crates/mh-abi/src/meta_index.rs` (`#![forbid(unsafe_code)]`): cabecera 64 B, entradas de 192 B, pool de blobs deduplicado, CRC-32 de cabecera y payload, ligado a `adapter_luid`/`driver_version`/`convert_abi`. Lo genera `mesh_warmer.exe` junto a `pipeline_lib.bin` (`12 796 B` para 16 entradas / 2 blobs únicos). Lookup por `compute_stream_fast_hash` (`crates/mh-abi/src/hash.rs`) con verificación de longitudes y hashes por componente.
- **`EmuStandInPso`** (`crates/mh-emu/src/standin.rs`): wrapper COM con conteo de referencias que **no llama al driver** por PSO (antes ~80–200 µs), con `GetCachedBlob` perezoso y caché `cs_pso_cache` en RAM; se des-registra en el `Release` final.
- **Perfil de `CreatePipelineState`** (`MESH_HYBRID_PROFILE_PSO=1`, antes → después):
  - `ColdStart` (1 PSO) `rep1`: `3136 µs` → **`276 µs`** (`205 µs` en caliente; `bundle_io=0`, `standin=0`, `dxil_meta=0`, `hash=1`, `pipe_lib=192`).
  - `ColdStartHeavy` (16 PSOs): `44.011 ms` → **`2.308 ms`** (`0.138 ms/PSO`; PSOs 2..15 = `90–124 µs`).

### Fase 2 — *Barrier Fusion* + anillo de scratch multi-slot (`MESH_HYBRID_BARRIER_FUSION=auto|off`)

- Anillo de scratch multi-slot (`32 → 16 → 8 → 1`) en `crates/mh-emu/src/logic.rs`/`engine.rs`/`track.rs`: empaquetado contiguo de 256 B para `FAST` (residente en L2) y *stride* de `2 MiB` con verificación de solapes (`ranges_overlap`) para `FALLBACK`.
- Cola diferida por `ClState` (`CS_1..CS_N → 1 barrera → VS_1..VS_N`); `plan_cs_emission_order` agrupa de forma estable por `(mesh_group_id | layout_hash, cs_pso)` y mantiene orden estricto si hay UAV del juego; `VS` siempre en orden de envío.
- **17 hooks nuevos de command list** (`vtables.rs` + `hooks.rs`) con *flush* seguro antes de comandos incompatibles (`Close`, `ClearState`, `Copy*`, `Resolve*`, `RS/OM`, `ResourceBarrier`, `ExecuteBundle`, `SetDescriptorHeaps`, queries, render pass, `ExecuteIndirect`).

## Resultados (`MESH_HYBRID_CAPTURE=0`, 100 % paridad de píxeles)

### `Standard` — 9×9 (`N=1000`, hash `0xc8ac65937b9d7649`)

| Config | GPU µs | CPU µs | Δ GPU vs `meshemu_vs` | Δ GPU vs `cpp_fast` |
|---|---:|---:|---:|---:|
| `meshemu_vs` | 13.91 | 1.44 | 0.00 % | −6.30 % |
| `cpp_fast` | 14.84 | 1.67 | +6.73 % | 0.00 % |
| `rs_fallback` | 18.32 | 0.51 | +31.76 % | +23.46 % |
| **`rs_fast`** | **12.50** | **0.49** | **−10.09 %** | **−15.75 %** |

### `Large` — 27×30 (`N=1000`, hash `0x46d12c32f7bd7fad`)

| Config | GPU µs | CPU µs | Δ GPU vs `meshemu_vs` | Δ GPU vs `cpp_fast` |
|---|---:|---:|---:|---:|
| `meshemu_vs` | 69.12 | 1.44 | 0.00 % | +24.85 % |
| `cpp_fast` | 55.36 | 1.66 | −19.90 % | 0.00 % |
| `rs_fallback` | 126.37 | 0.50 | +82.84 % | +128.27 % |
| **`rs_fast`** | **57.35** | **0.49** | **−17.02 %** | **+3.60 %** |

### `MultiDispatch` — 9×9, `N=32` (sonda `fused=32`, `max_fused_batch=32`)

| Config | GPU µs | CPU µs | Δ GPU vs `meshemu_vs` | Δ GPU vs `cpp_fast` |
|---|---:|---:|---:|---:|
| `meshemu_vs` | 13.42 | 1.45 | 0.00 % | −2.64 % |
| `cpp_fast` | 13.78 | 1.74 | +2.71 % | 0.00 % |
| `rs_fast_nofusion` | 13.27 | 1.33 | −1.13 % | −3.74 % |
| **`rs_fast`** (fusión) | **11.64** | **0.33** | **−13.25 %** | **−15.53 %** |

CPU de `rs_fast`: **−77.24 %** vs `meshemu_vs`, **−81.03 %** vs `cpp_fast`, **−75.19 %** vs `rs_fast_nofusion`.

### `ColdStart` (1 PSO) y `ColdStartHeavy` (16 PSOs)

| Suite | Config | `pso_med` (ms) | `rep1` (ms) | Δ vs `meshemu_cold` | Δ vs `cpp_prewarmed` |
|---|---|---:|---:|---:|---:|
| `ColdStart` | `meshemu_cold` | 0.979 | 3.881 | 0.00 % | −21.58 % |
| | `cpp_prewarmed` | 1.249 | 4.398 | +27.52 % | 0.00 % |
| | `rs_cold` | 0.921 | 3.423 | −5.96 % | −26.26 % |
| | **`rs_prewarmed`** | **0.238** | **0.353** | **−75.75 %** | **−80.98 %** |
| `ColdStartHeavy` | `meshemu_cold` | 9.595 | 47.947 | 0.00 % | −29.40 % |
| | `cpp_prewarmed` | 13.589 | 64.761 | +41.64 % | 0.00 % |
| | `rs_cold` | 22.816 | 47.812 | +137.80 % | +67.89 % |
| | **`rs_prewarmed`** | **2.098** | **2.098** | **−78.14 %** | **−84.56 %** |

Sonda `rs_prewarmed`: `ColdStart` `meta_hits=1/1`, `dxil_parses=0`, `lib_hits=2/2`; `ColdStartHeavy` `meta_hits=16/16`, `dxil_parses=0`, `lib_hits=32/32`; `rejected=0`, `ignored=0`.

## Hallazgos honestos

- `rs_fallback` (`18.32 µs` en `Standard`, `126.37 µs` en `Large`) es más lento que `FAST`: el *stride* de `2 MiB` presiona L2. Se aborda en Hito 5B.
- En `Large`, `rs_fast` queda `+3.60 %` por encima de `cpp_fast` en GPU (aunque con ~70 % menos CPU).
- `rs_cold` en `ColdStartHeavy` (22.816 ms) es lento sin caché; con caché preparada (`rs_prewarmed`) es ~10× más rápido.
- Se reutilizó `build/bench_v080/work/meshemu_fb_cache` por un falso positivo de Defender (`WinError 225`) en `dxasm.exe`; no afecta a Rust ni a C++.

## Muestras oficiales `D3D12MeshShaders` (4/4, `exit=0`, `psoFail=0`, `skipped=0`, `failedFiles=0`)

`MeshletRender` (`emuDisp=411`, `fused=411`, `maxBatch=3`), `MeshletInstancing` (`411`/`411`/`1`), `MeshletCull` (`1206`/`402`/`1`), `DynamicLOD` (`406`, AS+MS).

## Siguiente paso (Hito 5B)

Optimización GPU de shaders CS/VS y empaquetado L2/stride de `FALLBACK`.
