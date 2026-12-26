# Benchmark `v0.10.13` — `mesh-hybrid-rs` (Hito 6.13, hotfix `emulated=false`, allocator scratch por slots y `TopologyCache`/`TOPO=auto`)

> Datos en bruto saneados: [`docs/benchmark_v01013_results.json`](benchmark_v01013_results.json)
> (`schema=mesh-hybrid-rs-bench-v01013`, `milestone="Hito 6.13"`, `version="0.10.13"`, sin rutas locales ni hostname).
> Script reproducible: [`scripts/run_hito3_benchmark.ps1`](../scripts/run_hito3_benchmark.ps1).
> Ejecución seleccionada: `2026-12-26T16:39:07Z` (`build/bench_v01013_full8/`, la de menor desviación agregada frente a las medianas/ratios de las 8 corridas). Host: Windows 10 (`10.0.19044`), **16 CPUs lógicos**,
> GPU **AMD Radeon (TM) Graphics** (`MeshShaderTier=0` real, `HighestShaderModel=0x67`),
> Agility SDK `1.618.3.0.20251110.1`, DXC `1.9.2602.17`. `MESH_HYBRID_CAPTURE=0` en repeticiones cronometradas; paridad de píxeles **100 %** (`big_pixels_gt2 = 0` en `warmup_capture`).
> Los hashes de píxeles de `Indirect`/`IndirectLarge` se validan en cada ejecución contra la referencia CPU y contra el hash directo de la misma sesión/GPU (`reference.direct_reference_*` / `local_direct_reference_*`), sin hashes hardcodeados por GPU.

## Binarios auditados

| Artefacto | Tamaño | Exports | Imports prohibidos | SHA-256 |
|---|---:|---:|---:|---|
| `d3d12.dll` (Rust `v0.10.13`, LTO fat) | **1 532 416 B** | **70** (69 nombres + `@99 NONAME`) | **0** | `06c26a49cdae5e63fbf8881f40db4d86f76e6dd0c33e283cdbf363da334fad31` |
| `d3d12.dll` (C++ local fijado en `build\verify_v0105\cpp_shim`) | 1 739 264 B | **70** | — | `62ad21788d1d7107ab0b6a73f89d28647ca36c35edf43a79a48be55797bdbbd3` |
| `d3d12.dll` (`MeshEmu 0.3.1-beta`) | 576 000 B | — | — | `aba03e1c57dacc202285bd037e899e8c68d903ecedfce8e2a29d69ae686b81c4` |
| `mesh_warmer.exe` (Rust `v0.10.13`, LTO fat) | **1 465 344 B** | `D3D12SDKPath` + `D3D12SDKVersion` | **0** | `77042daf9587c6301209c067d269ab128cfdf86e426874ad32bb714a66aa5724` |
| `mesh_warmer.exe` (C++ local fijado) | 1 230 336 B | — | — | `778073fade0400637e75f750b02cb7da295e9cfb2e4b4ebe8650a2e4f5c3acc8` |

> Insumos C++ fijados con `-CppRepoRoot build\verify_v0105\cpp_shim`: `d3d12.dll` `62ad2178...` (1 739 264 B, 70 exports) y `mesh_warmer.exe` `778073fa...` (1 230 336 B). Las cifras C++ corresponden a esos binarios exactos.
> `DXIL_CODEGEN_REV` se conserva en `v11_cg12` (codegen DXIL sin cambios; `mh-abi`/`mh-dxil` no se modificaron en `v0.10.13`).

## Análisis técnico de `v0.10.13` (3 bloques)

### Bloque 1 — `emulated=false` (37–45 %), motivos explícitos y cobertura de PSO Mesh Shader
- **Evidencia forense:** capturas de GTX 1060 (`capture_scratch96.jsonl` y `capture_scratch192.jsonl`) con `12 370`/`12 619` eventos `dispatch_mesh` y `37.0 %`/`44.8 %` de `emulated=false` (`3 654`/`4 449` indirectos + `927`/`1 203` directos), todos con `x/y/z != 0` y `17 301/17 301` PSOs `ok=true`. Solo se registraban `64`/`65` avisos `scratch sin hueco` por el tope de logging (`n < 64`).
- **Causa raíz:** el layout compacto de `v0.10.12` reservaba el arena de datos `[0, 48 MiB)` con **12 ventanas FAST fijas de 4 MiB** completas; con >12 CLs activos (en juego ~19–22) la ventana 13+ no encontraba hueco y `find_free_scratch_base` tampoco podía colocar fallback. Subir `MESH_HYBRID_SCRATCH_MB` de 96 a 192 MiB no ayudaba (el arena sigue limitado a 48 MiB; el pool de 96 MiB ya ofrece ~749 posiciones útiles). Los draws omitidos explicaban los bloques negros y la translucidez parcial.
- **Fix de motivos:** `capture_dispatch_mesh_reason(...)` en `cache.rs` (campo `"skip_reason"` JSON escapado, `"none"` si `emulated=true`), `handle_dispatch_mesh_reason(...) -> (bool, &'static str)` y `try_handle_execute_indirect_mesh_reason(...) -> (ExecuteIndirectOutcome, &'static str)` en `engine.rs` con motivo estático en cada salida (`pso_not_registered`, `zero_dispatch_dims`, `pso_rejected_or_rs_mismatch`, `scratch_alloc_failed`, `upload_ring_full`, `as_owner_busy`, `cbv_shrink_failed`, motivo de cada `indirect_skip`, `panic`, etc.). Los wrappers antiguos conservan firma para tests.
- **Hooks (`mh-proxy/src/hooks.rs`):** `hk_cl_dispatch_mesh` y `hk_cl_execute_indirect` emiten `capture_dispatch_mesh_reason`; un panic se registra como `"panic"`/`"default_failed"` y nunca cae al driver nativo para firmas mesh.
- **Auditoría PSO Mesh Shader:** `ID3D12Device2::CreatePipelineState` y `ID3D12PipelineLibrary1::LoadPipeline` interceptan streams con subobjeto `MS` y registran el stand-in real/dummy/fallback; las rutas legacy `CreateGraphicsPipelineState`/`LoadGraphicsPipeline` no admiten subobjetos MS/AS y siguen passthrough. Corregido un leak de referencia de `GetDevice` en `LoadPipeline` si el emulador entra en panic.

### Bloque 2 — Allocator compacto por slots y erradicación de `scratch sin hueco`
- **Nuevo allocator (`mh-emu/src/logic.rs`, `engine.rs`):** se sustituyen las 12 ventanas fijas de 4 MiB por **runs contiguos en un bitmap** de slots compactos de `SCRATCH_FAST_SLOT_STRIDE = K_DRAW_ARGS_REGION_BYTES + 256 = 65 792 B` (64 KiB de draw-args + 256 B que separan trash del siguiente extra). `SCRATCH_FAST_MAX_SLOTS = 765` (arena 48 MiB); capacidad efectiva por pool: **749 slots a 96 MiB**, **765 a >=128 MiB**, **366 a 72 MiB**. Se conservan el pool por defecto **96/128 MiB**, `MESH_HYBRID_SCRATCH_MB`, `K_SCRATCH_CAP=48 MiB`, `K_SCRATCH_TOTAL` y `SCRATCH_FUSION_BATCH_CAP=32`.
- **Asignación FAST:** cada item index-only reserva `ceil(max(used_idx_bytes,256)/stride)` slots contiguos desde el bitmap (1 slot típico, >1 para draws grandes); `ScratchOwner` guarda `slot_start`/`slot_len` y rangos live/trash con `SmallRangeList` inline (sin heap por draw). Bits liberados en `drain_scratch_owners`, `release_scratch_owners_unsubmitted`, cleanup y reset. Reutilización same-CL entre batches mediante lista por CL + cursor (`track.rs`: `emu_scratch_slot_runs`, `emu_scratch_slot_runs_gen`, `emu_scratch_slot_reuse_cursor`), validando que el bit sigue libre; sin escaneo O(N) de owners y sin conflictos O(batch) en el hot path. AS mantiene exclusividad `base 0` y el fallback legacy conserva su allocator general.
- **Resultado:** `indirect_skip == 0` y `scratch_clamped == 0` bajo saturación de 32 CLs vivos a 96 MiB; `gpu_v01013_scratch_slot_runs_debug_layer` y las suites GPU previas (`v0108`..`v01012`) pasan con píxeles exactos y Debug Layer `0/0`. El hot path O(1) se conserva: `rs_dynamic` CPU final **0.27–0.48 µs/draw** (un primer corte con un bucle O(N²) de reutilización marcaba 1.67–2.02 µs/draw y se eliminó en la segunda pasada).

### Bloque 3 — `TopologyCache` (`hit 0 / miss 38`) y `TOPO=auto` sin penalización
- **Diagnóstico:** las `38`/`30` entradas `topo_cache=miss` se agrupan en ráfagas con formas `x` repetidas y 0 hits, coherente con invalidación/evicción de entradas dependientes de descriptor table/recursos entre frames; además `16` avisos `TopologyCache omitido (enhanced_barriers)` confirman que los CLs con Enhanced Barriers desactivan TopoCache por fail-safe. El sobrecoste de `TOPO=auto` venía de: (a) `is_upload_heap_va` con Mutex global + escaneo lineal de hasta 16 384 buffers por CBV y dispatch; (b) hooks de invalidación/mutación con trabajo/locks aunque no hubiera entradas activas; (c) reconstrucción/compactación repetida en miss thrash sin promoción útil; (d) compilación DXC síncrona de los 3 shaders del compactador en el primer miss.
- **Fix (`topo_cache.rs`, `engine.rs`):** índice `BTreeMap` de rangos de VA (consulta O(log n) de `is_upload_heap_va`); contador global `ACTIVE_TOPO_ENTRIES` con fast-path sin locks ni bumps en `notify_resource_mutated`/`notify_descriptor_mutated`/`unregister_tracked_buffer` cuando no hay entradas activas; detector adaptativo de thrash (`TOPO_DYNAMIC_SAME_MISS_THRESHOLD = 2` misses consecutivos con la misma firma activan cooldown de 64 dispatches con re-probe; `sync_global_invalidations` retira entradas pero conserva el detector); blobs HLSL del compactador compilados una vez por proceso (`OnceLock`); diagnósticos `stale_table_misses`/`last_lookup_invalidated_table` y campos `has_table_dep=... stale_invalidation=...` en el log de miss.

## Verificación de `v0.10.13`

- `cargo check --workspace --all-targets`: EXIT=0, 0 warnings.
- `cargo test --workspace`: **347 passed / 0 failed / 0 ignored** (49 bloques), incluidos `gpu_v01013_scratch_slot_runs_debug_layer` y `gpu_v01013_topo_auto_no_hitches_debug_layer` Debug Layer `0/0`, `mh-emu` 125 unitarios y todas las suites GPU previas.
- `cargo clippy --workspace --all-targets -- -D warnings`: 0 warnings. `cargo build --release -p mh-warmer -p mh-proxy`: OK.
- `dumpbin /exports` y `/imports`: `d3d12.dll` **70 exports exactos** (69 nombres + `@99 NONAME`), `mesh_warmer.exe` `D3D12SDKPath`+`D3D12SDKVersion`, **0 imports prohibidos** en ambos.
- `#![forbid(unsafe_code)]` intacto en `mh-abi`/`mh-dxil`; todo `unsafe` nuevo/alterado con `// SAFETY:`; `git status -s refs/` vacío.
- Auditoría final `verifier`: **APTO CON OBSERVACIONES** (0 bloqueantes; informe `build/audit_v01013/audit_report.txt`).

## Resultados del benchmark de 8 modos (`MESH_HYBRID_CAPTURE=0`, 100 % paridad píxeles)

### 1. `Standard` — 9×9 directo (`N=1000`, `warmup=200`, `repeats=5`, hash `0xc8ac65937b9d7649`)

| Config | GPU µs (min..max) | CPU µs | Δ GPU vs `MeshEmu` VS | Δ GPU vs C++ `FAST` |
|---|---:|---:|---:|---:|
| `MeshEmu 0.3.1-beta` VS-mode | 14.08 (13.75..18.97) | 1.42 | 0.00 % | +10.53 % |
| `MeshEmu 0.3.1-beta` FALLBACK | 15.17 (13.40..16.02) | 1.44 | +7.75 % | +19.09 % |
| `C++ local` `FAST` | 12.74 (11.13..59.05) | 0.59 | −9.52 % | 0.00 % |
| `C++ local` `FALLBACK` | 18.56 (16.94..19.51) | 1.32 | +31.82 % | +45.70 % |
| `Rust FALLBACK` (packed FP16) | 19.99 (18.20..44.43) | 0.65 | +41.98 % | +56.93 % |
| **`Rust Tier-0 Indexed (auto)`** | **12.69 (10.83..17.28)** | **0.40** | **−9.85 %** | **−0.36 %** |
| **`Rust Dynamic (topo_cache=off)`** | **12.61 (12.50..38.06)** | **0.48** | **−10.43 %** | **−1.00 %** |

### 2. `Large` — 27×30 directo (`N=1000`, `warmup=200`, `repeats=5`, hash `0x46d12c32f7bd7fad`)

| Config | GPU µs (min..max) | CPU µs | Δ GPU vs `MeshEmu` VS | Δ GPU vs C++ `FAST` |
|---|---:|---:|---:|---:|
| `MeshEmu 0.3.1-beta` VS-mode | 73.26 (72.45..73.93) | 1.43 | 0.00 % | +49.27 % |
| `MeshEmu 0.3.1-beta` FALLBACK | 138.23 (137.33..140.69) | 1.44 | +88.69 % | +181.65 % |
| `C++ local` `FAST` | 49.08 (48.71..50.75) | 0.57 | −33.01 % | 0.00 % |
| `C++ local` `FALLBACK` | 125.70 (123.35..125.99) | 1.24 | +71.58 % | +156.11 % |
| `Rust FALLBACK` (packed FP16) | 126.03 (122.21..126.24) | 0.76 | +72.04 % | +156.79 % |
| **`Rust Tier-0 Indexed (auto)`** | **49.46 (47.49..50.96)** | **0.41** | **−32.48 %** | **+0.78 %** |
| **`Rust Dynamic (topo_cache=off)`** | **61.49 (60.92..79.15)** | **0.48** | **−16.07 %** | **+25.28 %** |

### 3. `MultiDispatch` — 9×9 directo (`N=32`, `warmup=32`, `repeats=5`, hash `0xc8ac65937b9d7649`)

| Config | GPU µs (min..max) | CPU µs | Δ GPU vs `MeshEmu` VS | Δ GPU vs C++ `FAST` | Telemetría warmup |
|---|---:|---:|---:|---:|---|
| `MeshEmu 0.3.1-beta` VS-mode | 13.41 (13.40..19.42) | 1.68 | 0.00 % | +28.01 % | — |
| `C++ local` `FAST` | 10.47 (10.41..11.30) | 0.61 | −21.88 % | 0.00 % | `topo_cache=hit 31, miss 1` |
| **`Rust Tier-0 Indexed (auto)`** | **10.41 (10.41..10.41)** | **0.45** | **−22.37 %** | **−0.62 %** | `topo_cache=hit 31, miss 1`, `skipped=0` |
| **`Rust Dynamic (topo_cache=off, fusion=auto)`** | **11.85 (11.82..15.68)** | **0.27** | **−11.64 %** | **+13.12 %** | `fused=32, max_fused_batch=32` |

### 4. `Indirect`, `IndirectLarge` y `AsMs`

| Modo | Config | GPU µs (min..max) | CPU µs | Δ GPU vs C++ | Validación de paridad |
|---|---|---|---:|---:|---|
| `Indirect` (9×9, hash `0xc8ac65937b9d7649`) | `C++ local` `FAST` | 13.86 (13.82..15.38) | 2.94 | 0.00 % | CPU `big_pixels_gt2 == 0`; directo `true` |
| `Indirect` (9×9) | `C++ local` `FALLBACK` | 15.03 (13.94..17.62) | 2.91 | +8.45 % | CPU `big_pixels_gt2 == 0`; directo `true` |
| `Indirect` (9×9) | **`Rust rs_fast`** | **14.09 (13.56..15.37)** | **1.81** | **+1.68 %** | CPU `big_pixels_gt2 == 0`; directo `true` |
| `Indirect` (9×9) | `Rust rs_fallback` | 14.02 (13.72..15.50) | 1.85 | +1.16 % | CPU `big_pixels_gt2 == 0`; directo `true` |
| `IndirectLarge` (27×30, hash `0x46d12c32f7bd7fad`) | `C++ local` `FAST` | 55.50 (52.92..57.13) | 2.88 | 0.00 % | CPU `big_pixels_gt2 == 0`; directo `true` |
| `IndirectLarge` (27×30) | `C++ local` `FALLBACK` | 127.29 (126.47..127.83) | 2.82 | +129.37 % | CPU `big_pixels_gt2 == 0`; directo `true` |
| `IndirectLarge` (27×30) | **`Rust rs_fast`** | **62.01 (61.60..62.38)** | **1.83** | **+11.73 %** | CPU `big_pixels_gt2 == 0`; directo `true` |
| `IndirectLarge` (27×30) | `Rust rs_fallback` | 126.16 (125.03..127.23) | 1.92 | +127.33 % | CPU `big_pixels_gt2 == 0`; directo `true` |
| `AsMs` (cull 49.11 %, hash `0x02441de45ad058c5`) | `C++ local` `AS+MS` | 10.66 (10.66..10.72) | 3.78 | 0.00 % | 25 976 / 51 044 píxeles cubiertos |
| `AsMs` (cull 49.11 %, hash `0x02441de45ad058c5`) | **`Rust rs_asms`** | **10.97 (10.81..11.77)** | **3.01** | **+2.97 %** | 25 976 / 51 044 píxeles cubiertos |

Referencias directas de sesión (`results.json` / `results_sanitized.json`):
- `Indirect`: `reference.direct_reference_hash=0xc8ac65937b9d7649`, `direct_reference_source=warmup_direct_same_session_gpu`, `local_direct_reference_source=Standard_rs_direct_same_run`, `local_direct_reference_match=true`.
- `IndirectLarge`: `reference.direct_reference_hash=0x46d12c32f7bd7fad`, `direct_reference_source=warmup_direct_same_session_gpu`, `local_direct_reference_source=Large_rs_direct_same_run`, `local_direct_reference_match=true`.

### 5. `ColdStart` (1 PSO) y `ColdStartHeavy` (16 PSOs)

| Suite | Config | `pso_med` (ms) | `rep1` (ms) | `per_pso` (ms) | Δ vs `MeshEmu` cold | Δ vs C++ prewarmed | Sonda `rs_prewarmed` |
|---|---|---:|---:|---:|---:|---:|---|
| `ColdStart` | `MeshEmu 0.3.1-beta` | 1.020 | 3.720 | 1.020 | 0.00 % | +89.13 % | — |
| | `C++ local` prewarmed | 0.539 | 0.711 | 0.539 | −47.13 % | 0.00 % | `total_hits=10`, `rejected=0` |
| | `C++ local` cold | 1.115 | 4.292 | 1.115 | +9.36 % | +106.84 % | — |
| | `Rust rs_cold` | 1.445 | 3.982 | 1.445 | +41.70 % | +168.00 % | — |
| | **`Rust rs_prewarmed`** | **0.591** | **0.773** | **0.591** | **−42.06 %** | **+9.59 %** | `meta_hits=1/1, dxil_parses=0, lib_hits=2/2, pso_cache_hits=0, rej=0, ign=0` |
| `ColdStartHeavy` | `MeshEmu 0.3.1-beta` | 9.881 | 45.315 | 0.618 | 0.00 % | +146.79 % | — |
| | `C++ local` prewarmed | 4.004 | 4.004 | 0.250 | −59.48 % | 0.00 % | `total_hits=96`, `rejected=0` |
| | `C++ local` cold | 13.918 | 70.562 | 0.870 | +40.85 % | +247.60 % | — |
| | `Rust rs_cold` | 14.549 | 65.382 | 0.909 | +47.24 % | +263.37 % | — |
| | **`Rust rs_prewarmed`** | **3.442** | **3.450** | **0.215** | **−65.16 %** | **−14.03 %** | `meta_hits=16/16, dxil_parses=0, lib_hits=32/32, pso_cache_hits=0, rej=0, ign=0` |

> Nota de varianza: se ejecutaron **ocho corridas completas limpias** de 8 modos (`build/bench_v01013_full{1,2,3,4,5,6,7,8}/`, todas con 0 ficheros en `failed/`, 100 % de paridad de píxeles, `sanitized=true` y `local_direct_reference_match=true`); se seleccionó la corrida `2026-12-26T16:39:07Z` (`build/bench_v01013_full8/`), la de menor desviación agregada frente a las medianas/ratios de las 8 corridas. En las ocho corridas: `Standard` `rs_tier0_indexed` osciló 10.71–13.07 µs (mediana 11.77; `cpp_fast` 10.86–14.41, mediana 12.06; `rs_dynamic` 12.16–14.01, mediana 12.86), `Large` `rs_tier0_indexed` 48.81–51.33 (mediana 49.63; `cpp_fast` 49.08–52.09, mediana 49.97; `rs_dynamic` 61.38–64.27, mediana 63.27), `Indirect` `rs_fast` 13.95–15.53 (mediana 14.65; `cpp_fast` 13.86–15.78, mediana 15.23), `IndirectLarge` `rs_fast` 60.84–66.78 (mediana 61.96; `cpp_fast` 54.53–58.36, mediana 55.37), `MultiDispatch` `rs_tier0_indexed` 10.41–12.23 (mediana 10.54; `cpp_fast` 10.41–11.18, mediana 10.49; `rs_dynamic` 11.82–16.25, mediana 12.03), `AsMs` `rs_asms` 10.69–14.51 (mediana 11.54; `cpp_asms` 10.66–11.26, mediana 10.92), `ColdStart` `rs_prewarmed` 0.524–0.617 ms (mediana 0.556; `cpp_prewarmed` 0.531–0.613, mediana 0.545) y `ColdStartHeavy` `rs_prewarmed` 3.130–3.548 ms (mediana 3.264; `cpp_prewarmed` 3.421–4.004, mediana 3.611). El host AMD integrada compartido cambió de carga entre sesiones (en `v0.10.12` los mismos modos rondaban 17–18 µs en `Standard`), por lo que las comparaciones porcentuales se hacen dentro de la misma corrida y no deben cruzarse entre sesiones. En las 8 corridas los probes de `rs_prewarmed` confirman ruta cacheada pura: `meta_hits=1/1` y `16/16`, `dxil_parses=0`, `lib_hits=2/2` y `32/32`, `pso_cache_hits=0`, `rejected=0`, `ignored=0`.

> Nota de CPU (`rs_dynamic`): el allocator por slots/bitmap mantiene el coste O(1) en **0.45–0.50 µs/draw** en `Standard` (mediana 0.476; `v0.10.12` 0.51), **0.45–0.54 µs** en `Large` (mediana 0.476; antes 0.98) y **0.27–0.29 µs** en `MultiDispatch` (mediana 0.273; antes 0.30). `rs_tier0_indexed` se mantiene en ~0.38–0.45 µs. En GPU, dentro de la corrida seleccionada, `rs_tier0_indexed` queda prácticamente empatado con `cpp_fast` en `Standard` (razón 0.996), `Large` (1.008), `MultiDispatch` (0.994) e `Indirect` (`rs_fast` 1.017), ~12 % por encima en `IndirectLarge` (razón 1.117) y ~3 % en `AsMs` (1.030); `ColdStart` queda ~+10 % (razón 1.096) y `ColdStartHeavy` ~−14 % (razón 0.860). Las medianas de ratios de las 8 corridas son: `Standard` tier0 0.979 / dynamic 1.041, `Large` 0.985 / 1.255, `MultiDispatch` 0.997 / 1.149, `Indirect` 0.992, `IndirectLarge` 1.119, `AsMs` 1.051, `ColdStart` 1.023, `ColdStartHeavy` 0.901. El host AMD integrada no es representativo de la GTX 1060 objetivo.

## Muestras oficiales `D3D12MeshShaders` (4/4 OK, `exit=0`, `skipped=0`, `failed_files=0`, `psoFailed=0`, `err=0`, `warn=0`)

- `MeshletRender`: `dispatch=578`, `FAST=1734`
- `MeshletInstancing`: `dispatch=579`, `FAST=579`
- `MeshletCull`: `dispatch=1710`, `FALLBACK=1710`
- `DynamicLOD`: `dispatch=575`, `FALLBACK=575`

(Conteos de la re-verificación fresca `build/verify_v01013_final2/samples/samples_summary.txt`; varían ligeramente con la ventana de captura de ~10 s, igual que en `build/verify_v01013_final/samples` con 576/579/1710/577, siempre con `skipped=0` y `failed_files=0`.)

## Reproducción

```powershell
cargo build --release -p mh-warmer -p mh-proxy
powershell -NoProfile -ExecutionPolicy Bypass -File scripts\run_hito3_benchmark.ps1 `
  -CppRepoRoot build\verify_v0105\cpp_shim -OutDir build\bench_v01013_full8
```

(`-CppRepoRoot` debe apuntar al checkout C++ con binarios y caché coherentes con los insumos del harness; en esta sesión el binario C++ medido fue `62ad2178...`, 1 739 264 B, exports=70, y su warmer `778073fa...`, 1 230 336 B. Los bundles Rust deben estar bajo `v11_cg12`; el harness sincroniza `artifact_crc32` del registro offline con los CRC regenerados.)
