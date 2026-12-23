# Benchmark Hito 5B — `mesh-hybrid-rs` `v0.9.0`

> Datos en bruto saneados: [`docs/benchmark_hito5b_results.json`](benchmark_hito5b_results.json)
> (`schema=mesh-hybrid-rs-bench-v0900`, `milestone="Hito 5B"`, `version="0.9.0"`, sin rutas locales ni hostname).
> Script reproducible: [`scripts/run_hito3_benchmark.ps1`](../scripts/run_hito3_benchmark.ps1).
> Ejecución: `2026-12-21T08:29:34Z`. Host: Windows 10 (`10.0.19044`), **16 CPUs lógicos**,
> GPU **AMD Radeon (TM) Graphics** (`MeshShaderTier=0` real, `HighestShaderModel=0x67`),
> Agility SDK `1.618.3.0.20251110.1`. `MESH_HYBRID_CAPTURE=0` en las mediciones; paridad de píxeles 100 %
> (`max_channel_delta=1`, `big_pixels_gt2=0`).

## Binarios auditados

| Artefacto | Tamaño | Exports | Imports prohibidos | SHA-256 |
|---|---:|---:|---:|---|
| `d3d12.dll` (Rust `v0.9.0`) | **1 167 872 B** (+3.2 % vs C++ `1 131 520 B`) | **70** | **0** | `cd8c5dc9aa535041c515c3e53abf7d109ee57549f993a36c17171a88190658b4` |
| `mesh_warmer.exe` (Rust `v0.9.0`) | **1 349 120 B** | — | **0** | `7644297325d177dd42eefd9132bfccd85893f1c768374c96fd45423368d7dfd3` |

- `d3d12.dll`: **70 exports exactos** (69 con nombre + `@99 [NONAME]`), 0 imports de `d3d12.dll`, `dxgi.dll` ni `dxcompiler.dll`.
- Verificación: `cargo check --workspace --all-targets` OK, `cargo test --workspace` **100/100**, `cargo clippy --workspace --all-targets -- -D warnings` **0 warnings**.

## Análisis técnico

### Bloque 0 — stride dinámico de `FALLBACK` y Tier-1 packed-vertex (FP16)

- `mh-emu`: stride dinámico `align256(max(used_idx_bytes, used_vtx_bytes))` en `handle_dispatch_mesh`, con verificación de disjunción de slots y propagación de `max_verts`/`vertex_bytes` por `VariantInfo`, `DeferredFallback` y `MetaIndexEntry`.
- `mh-dxil`: empaquetado opcional de atributos interpolados `float32` a `f16` en el scratch de `FALLBACK` (`plan_layout_packed`, `legacyF32ToF16` + `rawBufferStore.i16`, lectura `f16tof32` en el VS), con fallback automático por atributo; `SV_Position` y atributos no compresibles permanecen en `float32`. Flag `VARIANT_FLAG_PACKED_ATTR` (`0x200`) en el bundle y `FALLBACK_PACKED_ATTR` en `meta_index.bin`.
- Override `MESH_HYBRID_PACKED_ATTR=auto|off` (`auto` por defecto). En el shader del benchmark el stride baja de 24 B a 20 B (`fb_flags=0x205`); en los samples oficiales baja de 48 a 36 B (`MeshletRender`, `MeshletInstancing`, `MeshletCull`) y de 64 a 44 B (`DynamicLOD`).
- El CRC del bundle cambia (`compute_bundle_crc_ex` incluye `PACKED_ATTR` y `tier0_vs`); el script de benchmark usa los 16 bundles Hito 5B regenerados y `registry_hito5b.bin` (80 PSOs) separados de los 16 bundles C++ legacy (64 PSOs).

### Tier-0 Direct Pull-VS (`MESH_HYBRID_TIER0=auto|off|force`)

- `mh-dxil::pull_vs` (`#![forbid(unsafe_code)]`): analiza elegibilidad sobre el IR real y traduce `ms` a un `vs` "pull" de doble pasada con slicing estático, poda de CFG, `vt` vía phi SSA, bloque `invalid` con `SV_Position=NaN` y reconstrucción de group id por root constants (`space999 b0[6]`). Validado con `IDxcValidator` (`MeshletRender`, `MeshletInstancing`, `ms_game`).
- `mh-abi` / `mh-dxil` / `mh-emu` / `mh-warmer`: `PsoStage::GfxTier0=5`, contrato `MetaFile.reserved[0..1]` para no-AS, `TIER0_AVAILABLE` en `meta_index.bin`, etapa `VsTier0` en el warmer. Un `DrawInstanced(max_prims*3, total_groups)` sustituye a `DispatchMesh` sin compute, scratch ni barreras.
- **Política**: `auto` (por defecto) prefiere **FAST**; `force` activa Tier-0 cuando el artefacto está disponible; `off` lo desactiva. El camino `ExecuteIndirect(DISPATCH_MESH)` no usa Tier-0 (sigue en FAST/FALLBACK). La decisión se basa en los resultados medidos abajo: Tier-0 gana en CPU y casi empata en `Standard`, pero es ~2× más lento que FAST en `Large`.
- Warmer Rust: **16/16 bundles válidos**, **80/80 PSOs** (`cs_fast`, `cs_fallback`, `vs_fast`, `vs_fallback`, `vs_tier0`), `meta_index.bin` 16 entradas / 3 blobs, 148 ms. Warmer C++ legacy: 64/64 PSOs, 198 ms.
- Corrección real en `mh-dxil/src/ir.rs` descubierta con los 16 PSOs: los parámetros fijos de `CALL` en bitcode LLVM 3.7 usan IDs relativos "bare" (`getValue`), no pares tipo/valor; los varargs mantienen el par. `resolve_rel_val` usa resta envolvente de 32 bits. Sin esta corrección 15/16 shaders fallaban en `ps_disasm_failed`.

## Resultados (`MESH_HYBRID_CAPTURE=0`, 100 % paridad de píxeles)

### `Standard` — 9×9 (`N=1000`, `warmup=200`, `repeats=5`, hash `0xc8ac65937b9d7649`)

| Config | GPU µs | CPU µs | Δ GPU vs `meshemu_vs` | Δ GPU vs `cpp_fast` |
|---|---:|---:|---:|---:|
| `meshemu_vs` | 13.92 | 1.43 | 0.00 % | −4.42 % |
| `meshemu_fallback` | 14.14 | 1.44 | +1.58 % | −2.90 % |
| `cpp_fallback` | 14.91 | 1.66 | +7.15 % | +2.42 % |
| `cpp_fast` | 14.56 | 1.69 | +4.62 % | 0.00 % |
| `rs_fallback` (packed FP16) | 16.85 | 0.50 | +21.07 % | +15.72 % |
| `rs_fallback_unpacked` (`PACKED_ATTR=off`) | 18.13 | 0.52 | +30.31 % | +24.55 % |
| **`rs_fast`** (`TIER0=auto` → FAST) | **12.49** | **0.49** | **−10.23 %** | **−14.20 %** |
| `rs_tier0` (`TIER0=force`) | 12.81 | **0.26** | −7.92 % | −11.99 % |

### `Large` — 27×30 (`N=1000`, `warmup=200`, `repeats=5`, hash `0x46d12c32f7bd7fad`)

| Config | GPU µs | CPU µs | Δ GPU vs `meshemu_vs` | Δ GPU vs `cpp_fast` |
|---|---:|---:|---:|---:|
| `meshemu_vs` | 70.56 | 1.48 | 0.00 % | +28.60 % |
| `meshemu_fallback` | 136.53 | 1.43 | +93.49 % | +148.82 % |
| `cpp_fallback` | 136.82 | 1.66 | +93.90 % | +149.35 % |
| `cpp_fast` | 54.87 | 1.68 | −22.24 % | 0.00 % |
| `rs_fallback` (packed FP16) | 131.65 | 0.51 | +86.58 % | +139.93 % |
| `rs_fallback_unpacked` (`PACKED_ATTR=off`) | 142.10 | 0.53 | +101.38 % | +158.97 % |
| **`rs_fast`** (`TIER0=auto` → FAST) | **59.20** | 0.52 | **−16.10 %** | **+7.88 %** |
| `rs_tier0` (`TIER0=force`) | 123.00 | **0.26** | +74.32 % | +124.16 % |

### `Indirect` / `IndirectLarge` — `ExecuteIndirect(DISPATCH_MESH)` (`N=1000`, `warmup=200`, `repeats=5`)

| Modo | Config | GPU µs | CPU µs | Δ GPU vs `cpp_fast` |
|---|---|---:|---:|---:|
| `Indirect` (9×9) | `cpp_fallback` | 15.68 | 1.88 | −0.56 % |
| | `cpp_fast` | 15.77 | 1.88 | 0.00 % |
| | `rs_fallback` | 13.79 | 1.87 | −12.59 % |
| | **`rs_fast`** | **13.98** | **1.86** | **−11.39 %** |
| `IndirectLarge` (27×30) | `cpp_fallback` | 136.05 | 1.89 | +143.92 % |
| | `cpp_fast` | 55.78 | 1.89 | 0.00 % |
| | `rs_fallback` | 123.38 | 1.86 | +121.20 % |
| | **`rs_fast`** | **56.11** | **1.84** | **+0.60 %** |

### `MultiDispatch` — 9×9, `N=32` (`warmup=32`, `repeats=5`, hash `0xc8ac65937b9d7649`)

| Config | GPU µs | CPU µs | Δ GPU vs `meshemu_vs` | Δ GPU vs `cpp_fast` |
|---|---:|---:|---:|---:|
| `meshemu_vs` | 13.42 | 1.55 | 0.00 % | −1.99 % |
| `cpp_fast` | 13.69 | 1.64 | +2.03 % | 0.00 % |
| `rs_fast_nofusion` (`BARRIER_FUSION=off`) | 13.27 | 1.29 | −1.13 % | −3.09 % |
| **`rs_fast`** (`BARRIER_FUSION=auto`) | **11.73** | **0.32** | **−12.61 %** | **−14.35 %** |

Sonda de fusión: `fused=32`, `max_fused_batch=32`. Frente a `rs_fast_nofusion`, la fusión reduce GPU un 11.6 % y CPU un 75.6 %.

### `AsMs` — 9×9, cull ≈49 % (`N=500`, `warmup=100`, `repeats=3`, hash `0x02441de45ad058c5`, cobertura 25 976/51 044)

| Config | GPU µs | CPU µs | Δ GPU vs `cpp_asms` |
|---|---:|---:|---:|
| `cpp_asms` | 12.44 | 3.37 | 0.00 % |
| **`rs_asms`** | **11.02** | **3.25** | **−11.42 %** |

### `ColdStart` (1 PSO) y `ColdStartHeavy` (16 PSOs)

| Suite | Config | `pso_med` (ms) | `rep1` (ms) | Δ vs `meshemu_cold` | Δ vs `cpp_prewarmed` |
|---|---|---:|---:|---:|---:|
| `ColdStart` | `meshemu_cold` | 0.968 | 3.823 | 0.00 % | −20.70 % |
| | `cpp_cold` | 1.258 | 4.342 | +29.96 % | +3.06 % |
| | `cpp_prewarmed` | 1.221 | 4.661 | +26.10 % | 0.00 % |
| | `rs_cold` | 1.212 | 4.060 | +25.18 % | −0.73 % |
| | **`rs_prewarmed`** | **0.477** | **0.597** | **−50.74 %** | **−60.94 %** |
| `ColdStartHeavy` | `meshemu_cold` | 9.623 | 45.744 | 0.00 % | −28.71 % |
| | `cpp_cold` | 13.729 | 74.951 | +42.67 % | +1.71 % |
| | `cpp_prewarmed` | 13.498 | 61.854 | +40.27 % | 0.00 % |
| | `rs_cold` | 12.998 | 60.442 | +35.08 % | −3.70 % |
| | **`rs_prewarmed`** | **3.230** | **3.230** | **−66.43 %** | **−76.07 %** |

Sondas `rs_prewarmed`: `ColdStart` `meta_hits=1/1`, `dxil_parses=0`, `lib_hits=2/2`, `rejected=0`, `ignored=0`; `ColdStartHeavy` `meta_hits=16/16`, `dxil_parses=0`, `lib_hits=32/32`, `rejected=0`, `ignored=0`.

## Hallazgos honestos

- **`rs_fast` es el camino por defecto correcto**: 12.49 µs en `Standard` (−10.23 % vs MeshEmu, −14.20 % vs C++) y 59.20 µs en `Large` (−16.10 % vs MeshEmu, +7.88 % vs C++), con CPU ~0.49–0.52 µs (≈3× menos que C++/MeshEmu).
- **Tier-0 (`force`) no supera a FAST**: en `Standard` casi empata (12.81 vs 12.49 µs) y tiene el menor CPU (0.26 µs), pero en `Large` es 123.00 µs (2.08× FAST). Causa: `DrawInstanced` no indexado evalúa `max_prims*3` esquinas por grupo, sin reutilización de vértices del draw indexado de FAST, y Pass A se repite por esquina. Por eso `auto` deja Tier-0 como opt-in (`force`); la paridad de píxeles es exacta en ambos modos.
- **Tier-1 packed FP16 mejora `FALLBACK` de forma medible pero no alcanza a FAST**: en la misma sesión, packed vs unpacked reduce `Standard` 16.85 vs 18.13 µs (−7.1 %) y `Large` 131.65 vs 142.10 µs (−7.4 %). En `Standard` también mejora frente al `rs_fallback` de Hito 5A (18.32 → 16.85 µs, −8.0 %, otra sesión); en `Large` el `FALLBACK` sigue ~2.2× por encima de FAST y no se reclama mejora frente a Hito 5A (126.37 µs en otra sesión). El coste dominante sigue siendo el scratch/L2 del camino CS+VS.
- **`ExecuteIndirect` no usa Tier-0**: `rs_fast` queda 13.98 µs en `Indirect` (−11.39 % vs `cpp_fast`) y 56.11 µs en `IndirectLarge` (+0.60 %); la CPU (~1.85 µs) la domina el propio `ExecuteIndirect`.
- **Barrier Fusion sigue aportando**: `MultiDispatch` `rs_fast` 11.73 µs / 0.32 µs CPU, con `fused=32` y `max_fused_batch=32`.
- **ColdStart prewarmed**: `rs_prewarmed` es 2.6× más rápido que `cpp_prewarmed` en `ColdStart` y 4.2× en `ColdStartHeavy`, con `dxil_parses=0`. En valor absoluto, esta ejecución es más lenta que la de Hito 5A (0.477 vs 0.238 ms; 3.230 vs 2.098 ms) porque el `meta_index.bin`/`pipeline_lib.bin` Hito 5B incluye 16 entradas / 3 blobs y 80 PSOs (5 etapas) frente a 2 blobs / 64 PSOs; aun así la ventaja relativa frente a C++ se mantiene.
- **Samples oficiales `D3D12MeshShaders` (4/4 con el binario final `cd8c5d…`, `build/verify_hito5b/samples_v090`)**:
  - `MeshletRender`: `FAST=466`, `exit=0`, `skip=0`, `psoFail=0`, `errs=0`, `failedFiles=0`.
  - `MeshletInstancing`: `FAST=467`, mismos ceros.
  - `MeshletCull`: `FALLBACK=1371` (AS+LINE), mismos ceros.
  - `DynamicLOD`: `FALLBACK=462` (AS+MS), mismos ceros.
  - Sonda con `MESH_HYBRID_TIER0=force` (`samples_v090_t0`): `MeshletRender` `TIER0=466` y `MeshletInstancing` `TIER0=467`, todos los contadores de error a 0.

## Reproducibilidad

```powershell
powershell -NoProfile -ExecutionPolicy Bypass -File scripts\run_hito3_benchmark.ps1 -OutDir build\bench_hito5b
```

El script requiere los 16 bundles Hito 5B y el registry parcheado y el checkout C++ hermano para los binarios de referencia; no modifica `refs/`.

Resolución automática de insumos Rust Hito 5B (sin parches manuales): si no se pasan `-RustBundlesSrc/-RustRegistrySrc/-RustSidecarRsSrc/-RustSidecarShSrc/-RustGfxStateSrc`, el script busca en `build\prep_hito5b\` y, si no existe en un clon limpio, reutiliza los insumos de cualquier `build\bench_*\work\warm_inputs_rs\` (p. ej. una ejecución previa del propio benchmark). Si no encuentra candidatos, falla con un mensaje explícito indicando los parámetros exactos a pasar y la receta de warmup+prepare (`docs\BENCHMARK_HITO5B.md`, `mesh_warmer.exe --prepare`). En `Indirect`/`IndirectLarge` cada repetición se valida contra la referencia CPU (`big_pixels_gt2 == 0`) y contra el hash directo de la misma sesión/GPU (warmups directos Rust) y, cuando `Standard`/`Large` corren en la misma invocación, contra el hash Rust directo local de esa suite.
