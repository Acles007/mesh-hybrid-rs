# Benchmark `v0.10.14` — `mesh-hybrid-rs` (Hito 6.14, hotfix `scratch_alloc_failed` / `TOPO=auto` / fix CPU `FALLBACK`)

> Datos en bruto saneados: [`docs/benchmark_v01014_results.json`](benchmark_v01014_results.json)
> (`schema=mesh-hybrid-rs-bench-v01014`, `milestone="Hito 6.14"`, `version="0.10.14"`, sin rutas locales ni hostname).
> Script reproducible: [`scripts/run_hito3_benchmark.ps1`](../scripts/run_hito3_benchmark.ps1).
> Ejecución seleccionada: `2026-12-27T23:18:10Z` (`build/bench_v01014_full8/`, la de menor desviación agregada frente a las medianas/ratios de las 8 corridas). Host: `Microsoft Windows NT 10.0.19044.0`, **16 CPUs lógicos**,
> GPU **AMD Radeon (TM) Graphics** (`MeshShaderTier=0` real, `HighestShaderModel=0x67`),
> Agility SDK `1.618.3.0.20251110.1`, DXC `1.9.2602.17`. `MESH_HYBRID_CAPTURE=0` en repeticiones cronometradas; paridad de píxeles **100 %** (`big_pixels_gt2 = 0` en `warmup_capture`).
> Los hashes de píxeles de `Indirect`/`IndirectLarge` se validan en cada ejecución contra la referencia CPU y contra el hash directo de la misma sesión/GPU (`reference.direct_reference_*` / `local_direct_reference_*`), sin hashes hardcodeados por GPU.

## Binarios auditados

| Artefacto | Tamaño | Exports | Imports prohibidos | SHA-256 |
|---|---:|---:|---:|---|
| `d3d12.dll` (Rust `v0.10.14`, LTO fat) | **1 546 752 B** | **70** (69 nombres + `@99 NONAME`) | **0** | `4739079f38514b795b58ea56dcf82661db25cb7cce11c0a84f78cc589f8367ad` |
| `d3d12.dll` (C++ local fijado en `build\verify_v0105\cpp_shim`) | 1 739 264 B | **70** | — | `62ad21788d1d7107ab0b6a73f89d28647ca36c35edf43a79a48be55797bdbbd3` |
| `d3d12.dll` (`MeshEmu 0.3.1-beta`) | 576 000 B | — | — | `aba03e1c57dacc202285bd037e899e8c68d903ecedfce8e2a29d69ae686b81c4` |
| `mesh_warmer.exe` (Rust `v0.10.14`, LTO fat) | **1 465 344 B** | `D3D12SDKPath` + `D3D12SDKVersion` | **0** | `dabff48a30abf5ac2491345738699d5337035900c1aec98f4a21c8859f616d53` |
| `mesh_warmer.exe` (C++ local fijado) | 1 230 336 B | — | — | `778073fade0400637e75f750b02cb7da295e9cfb2e4b4ebe8650a2e4f5c3acc8` |

> Insumos C++ fijados con `-CppRepoRoot build\verify_v0105\cpp_shim`: `d3d12.dll` `62ad2178...` (1 739 264 B, 70 exports) y `mesh_warmer.exe` `778073fa...` (1 230 336 B). Las cifras C++ corresponden a esos binarios exactos.
> `DXIL_CODEGEN_REV` se conserva en `v11_cg12` (codegen DXIL sin cambios; `mh-abi`/`mh-dxil` no se modificaron en `v0.10.14`).

## Análisis técnico de `v0.10.14` (4 bloques)

### Bloque 1 — `scratch_alloc_failed`: `706 -> 0` y auditoría de parches negros
- **Evidencia:** GTX 1060 `jason-house` `TOPO=auto`: `706 / 600 733` (`0.1176 %`) `dispatch_mesh` con `emulated=false`, todos `skip_reason="scratch_alloc_failed"` (`426` indirectos + `280` directos) en una única ventana (`dispatch 8 800..10 348`, `flush 361..497` de `31 592`); `0` fuera de ella y `17 482/17 482` PSOs `ok=true`. Vega 8: `148 / 1 628 635` (`0.009 %`, `141` indirectos + `7` directos) al final del capture, `0` `driver_pso_failure`.
- **Causa raíz:** el allocator de slots de v0.10.13 reutilizaba un run same-CL sólo con `len == run` exacto; con >20 CLs y decenas de longitudes se agotaban los `749` slots de 96 MiB; sin hueco fallaba al instante si los bloqueadores eran owners `unsubmitted` (`fence==0`), y un draw legítimo con `run > slot_count` devolvía `Infeasible`.
- **Fix (`logic.rs`, `engine.rs`, `cache.rs`, `lib.rs`):** reuse same-CL flexible first-fit `len >= run` O(1) desde cursor; crecimiento in-place si `[start+len, start+run)` está libre; drenaje/reclaim y espera acotada (4 ms con yield 200 µs sólo con owners `unsubmitted`); `alloc_dedicated_index_only_base` para draws `run > slot_count` (`K_SCRATCH_CAP=48 MiB`); diagnóstico thread-local `ScratchAllocDiag { needed_bytes, free_slots, max_run }` emitido sólo en `scratch_alloc_failed` (JSON intacto en éxito y otros motivos).
- **Tests:** unitarios de reuse/grow/fragmentación/draw grande/diagnóstico/JSON y GPU Debug Layer `gpu_v01014_scratch_jason_pattern_debug_layer` (24 CLs vivos, runs 1..3, 12 batches × 4 items, directo+indirecto+fusión: `emulated=true`, `skip_reason="none"`, `indirect_skip=0`, `scratch_clamped=0`, Debug Layer `0/0`).

### Bloque 2 — Paridad `TOPO=auto` en `jason-house` (`-32.5 %` eliminado)
- **Diagnóstico:** `TOPO=auto` daba `7.017 FPS` (`P50=141.42 ms`) vs `10.394 FPS` (`P50=98.02 ms`) en `off` (`+43.4 ms/frame`, ~14.9 s en 323 frames) con `hit=0 / miss=69`. Causa principal: `analyze_static_topology_eligibility_from_dxbc` se ejecutaba una vez por objeto `EmuPso` (17 482 PSOs, sólo `914` `ms_hash` únicos) guardando una copia de bytes por PSO (~`0.8 ms` cada uno ≈ 14 s). Costes secundarios: `notify_resource_mutated` tomaba el mutex global aunque todas las entradas fueran `has_table_dep=true`; `refresh_topo_retire` consultaba `GetCompletedValue` sin `pending_release`; `mh-proxy` llamaba hooks TOPO sin comprobar `topo_cache_enabled()`.
- **Fix (`topo_cache.rs`, `engine.rs`, `track.rs`, `lib.rs`, `mh-proxy/src/hooks.rs`):** pool global de bytes MS y caché global de `StaticTopologyInfo` por `ms_hash64` (un único análisis DXIL por shader; `EmuPso` sin copia `Vec<u8>`); bypass adaptativo low-hit (`TOPO_LOW_HIT_ANALYSIS_BUDGET=64`, probe cada `1024`) y por CL (`TOPO_CL_MISS_BYPASS_THRESHOLD=4`) antes de análisis/build key/plan; detector por PSO con retiro de entradas activas; contadores `ACTIVE_TOPO_ENTRIES`/`ACTIVE_TOPO_DIRECT_ENTRIES` con hooks de mutación atómicos sin locks para entradas table-dependent; `refresh_topo_retire` sin COM con cola vacía; protocolo publish-before-insert + recheck con rollback (cierre de ventana O2); gating TOPO en `mh-proxy`.
- **Tests:** unitarios de contadores, snapshot obsoleto, rollback, low-hit budget/probe/reset, caché por `ms_hash`, cooldown con retiro y bypass por CL, y GPU Debug Layer `gpu_v01014_topo_auto_jason_parity_debug_layer` (28 PSOs sobre 6 `ms_hash`, 12 indirectos, CLs enhanced-barrier, variantes table/CBV: `analysis_total=5`, `static_hits=15`, `queue_pushes=0`, `direct_entries=0`, `fence_delta=0`, píxeles auto/off idénticos, Debug Layer `0/0`).

### Bloque 3 — Anexo Vega 8 / transparencias
- **Host VODKA/AMD:** `5` pipelines en cuarentena (`warm-bad.txt`/`compiler_guard`), `skip-glass` con `6` glass prepasses omitidos, `2` compute shaders no traducidos, `3` firmas `indirect execution: dropped` (media `5.30/frame` en gameplay), `6` shaders RT descartados, `0` drops `without a host pipeline` en la última sesión.
- **`mesh-hybrid-rs`:** `148` draws `scratch_alloc_failed` corregidos en Bloque 1, `0` `driver_pso_failure`, `0` `emulated=false` por otra causa; sin pérdida de blend/alpha-to-coverage/cutout/PS (`BLEND`/`DEPTH_STENCIL`/`RASTERIZER`/`RT_FORMATS`/`SAMPLE_*` copiados byte a byte, PS original conservado). Hardening latente de `mh-dxil` documentado sin tocar `v11_cg12`.

### Bloque 4 — Regresión CPU del path `FALLBACK` detectada por el benchmark y corregida
- **Detección:** el primer build de `v0.10.14` degradó `Large rs_fallback` de **0.73–0.79 µs/draw** (`v0.10.13`) a **184.4–185.7 µs/draw** (constante en 3 quick + 8 corridas completas; GPU y píxeles correctos). Causa: la nueva espera acotada `unsubmitted` (4 ms con `sleep(200 µs)`) en `alloc_cl_scratch_item` se ejecutaba cuando el batch pendiente de la propia CL agotaba bases FALLBACK (`Occupied`), impidiendo el flujo rápido `None -> flush_pending_dispatches_locked -> reintento con base cacheada` de v0.10.13.
- **Fix:** helper `unsubmitted_wait_applicable(pending_allocs_len, min_inflight)`; con `pending_allocs` no vacío se devuelve `None` inmediatamente (sin sleep ni diagnóstico); la espera de 4 ms queda sólo con `pending_allocs` vacío (bloqueo por owners `unsubmitted` de otras CL). Test unitario `unsubmitted_wait_skips_when_pending_allocs_present`.
- **Resultado:** `Large rs_fallback` CPU **0.795 µs/draw** (`build/bench_v01014_fix_large`, min 0.753 / max 0.802), misma paridad exacta; el binario final es el publicado (`d3d12.dll` SHA-256 `4739079f...`).

## Verificación de `v0.10.14`

- `cargo check --workspace --all-targets`: EXIT=0, 0 warnings.
- `cargo test --workspace`: **364 passed / 0 failed / 0 ignored** (`cargo_test.log` en `build/audit_v01014_final/`), incluidos `gpu_v01014_scratch_jason_pattern_debug_layer` y `gpu_v01014_topo_auto_jason_parity_debug_layer` Debug Layer `0/0`, `mh-emu` 140 unitarios y `mh-proxy` 47.
- `cargo clippy --workspace --all-targets -- -D warnings`: 0 warnings. `cargo build --release -p mh-warmer -p mh-proxy`: OK.
- `dumpbin /exports` y `/imports`: `d3d12.dll` **70 exports exactos** (69 nombres + `@99 NONAME`), `mesh_warmer.exe` `D3D12SDKPath`+`D3D12SDKVersion`, **0 imports prohibidos** en ambos.
- `#![forbid(unsafe_code)]` intacto en `mh-abi`/`mh-dxil`; todo `unsafe` nuevo/alterado con `// SAFETY:`; `git status -s refs/` vacío; formatos `ABI 11`/`MHMI v1`/`MHPL v1`/`pso_cache v2`/`meta.bin` 208 B intactos.
- Auditoría final `verifier`: **APTO CON OBSERVACIONES** (0 bloqueantes; `build/audit_v01014_final/audit_report.txt`).

## Resultados del benchmark de 8 modos (`MESH_HYBRID_CAPTURE=0`, 100 % paridad píxeles)

### 1. `Standard` — 9×9 directo (`N=1000`, `warmup=200`, `repeats=5`, hash `0xc8ac65937b9d7649`)

| Config | GPU µs (min..max) | CPU µs | Δ GPU vs `MeshEmu` VS | Δ GPU vs C++ `FAST` |
|---|---:|---:|---:|---:|
| `MeshEmu 0.3.1-beta VS-mode` | 21.38 (16.34..21.70) | 1.50 | 0.00 % | +21.22 % |
| `MeshEmu 0.3.1-beta FALLBACK` | 20.57 (19.61..27.50) | 1.53 | -3.78 % | +16.64 % |
| `mesh-hybrid C++ (build local, Hito 8B) FAST_R16` | 17.63 (13.83..19.25) | 0.61 | -17.50 % | 0.00 % |
| `mesh-hybrid C++ (build local, Hito 8B) FALLBACK` | 22.31 (21.00..22.85) | 1.28 | +4.35 % | +26.50 % |
| `mesh-hybrid-rs Rust FALLBACK (packed FP16)` | 22.42 (22.22..22.83) | 0.67 | +4.88 % | +27.13 % |
| **`mesh-hybrid-rs Rust Tier-0 Indexed (topo_cache=auto)`** | 18.46 (17.21..19.21) | 0.39 | -13.64 % | +4.68 % |
| **`mesh-hybrid-rs Rust Dynamic (topo_cache=off)`** | 19.50 (15.39..23.16) | 0.53 | -8.79 % | +10.57 % |

### 2. `Large` — 27×30 directo (`N=1000`, `warmup=200`, `repeats=5`, hash `0x46d12c32f7bd7fad`)

| Config | GPU µs (min..max) | CPU µs | Δ GPU vs `MeshEmu` VS | Δ GPU vs C++ `FAST` |
|---|---:|---:|---:|---:|
| `MeshEmu 0.3.1-beta VS-mode` | 83.66 (83.48..90.93) | 1.55 | 0.00 % | +42.57 % |
| `MeshEmu 0.3.1-beta FALLBACK` | 150.40 (148.07..153.64) | 1.54 | +79.79 % | +156.32 % |
| `mesh-hybrid C++ (build local, Hito 8B) FAST_R16` | 58.68 (53.31..59.90) | 0.60 | -29.86 % | 0.00 % |
| `mesh-hybrid C++ (build local, Hito 8B) FALLBACK` | 131.85 (128.54..133.60) | 1.26 | +57.61 % | +124.69 % |
| `mesh-hybrid-rs Rust FALLBACK (packed FP16)` | 132.75 (132.09..134.66) | 0.82 | +58.68 % | +126.23 % |
| **`mesh-hybrid-rs Rust Tier-0 Indexed (topo_cache=auto)`** | 56.47 (55.35..61.77) | 0.44 | -32.50 % | -3.77 % |
| **`mesh-hybrid-rs Rust Dynamic (topo_cache=off)`** | 74.73 (74.36..76.46) | 0.51 | -10.66 % | +27.36 % |

### 3. `MultiDispatch` — 9×9 directo (`N=32`, `warmup=32`, `repeats=5`, hash `0xc8ac65937b9d7649`)

| Config | GPU µs (min..max) | CPU µs | Δ GPU vs `MeshEmu` VS | Δ GPU vs C++ `FAST` | Telemetría warmup |
|---|---:|---:|---:|---:|---|
| `MeshEmu 0.3.1-beta VS-mode` | 56.19 (27.66..391.44) | 1.50 | 0.00 % | -46.02 % | — |
| `mesh-hybrid C++ (build local, Hito 8B) FAST_R16` | 104.09 (52.15..104.40) | 0.59 | +85.24 % | 0.00 % | topo_cache=hit 31, miss 1, skipped=0 |
| **`mesh-hybrid-rs Rust Tier-0 Indexed (topo_cache=auto)`** | 104.08 (94.29..104.22) | 0.47 | +85.23 % | -0.01 % | topo_cache=hit 31, miss 1, skipped=0 |
| **`mesh-hybrid-rs Rust Dynamic (topo_cache=off, fusion=auto)`** | 114.32 (87.24..430.94) | 0.30 | +103.45 % | +9.83 % | skipped=0, fused=32, max_fused_batch=32 |

### 4. `Indirect`, `IndirectLarge` y `AsMs`

| Modo | Config | GPU µs (min..max) | CPU µs | Δ GPU vs C++ | Validación de paridad |
|---|---|---|---:|---:|---|
| `Indirect` (9×9, hash `0xc8ac65937b9d7649`) | `mesh-hybrid C++ (build local, Hito 8B) Indirect FAST_R16` | 20.16 (16.50..21.43) | 3.03 | 0.00 % | CPU `big_pixels_gt2 == 0`; directo `true` |
| `Indirect` (9×9, hash `0xc8ac65937b9d7649`) | `mesh-hybrid C++ (build local, Hito 8B) Indirect FALLBACK` | 20.09 (15.99..20.41) | 2.94 | -0.35 % | CPU `big_pixels_gt2 == 0`; directo `true` |
| `Indirect` (9×9, hash `0xc8ac65937b9d7649`) | **`mesh-hybrid-rs Rust Indirect FAST_R16`** | 20.28 (17.13..20.81) | 1.91 | +0.59 % | CPU `big_pixels_gt2 == 0`; directo `true` |
| `Indirect` (9×9, hash `0xc8ac65937b9d7649`) | `mesh-hybrid-rs Rust Indirect FALLBACK (packed FP16)` | 20.00 (16.72..21.36) | 1.96 | -0.81 % | CPU `big_pixels_gt2 == 0`; directo `true` |
| `IndirectLarge` (27×30, hash `0x46d12c32f7bd7fad`) | `mesh-hybrid C++ (build local, Hito 8B) Indirect FAST_R16` | 66.10 (65.43..68.56) | 3.05 | 0.00 % | CPU `big_pixels_gt2 == 0`; directo `true` |
| `IndirectLarge` (27×30, hash `0x46d12c32f7bd7fad`) | `mesh-hybrid C++ (build local, Hito 8B) Indirect FALLBACK` | 140.39 (137.07..145.23) | 2.97 | +112.38 % | CPU `big_pixels_gt2 == 0`; directo `true` |
| `IndirectLarge` (27×30, hash `0x46d12c32f7bd7fad`) | **`mesh-hybrid-rs Rust Indirect FAST_R16`** | 74.98 (73.61..79.01) | 1.90 | +13.44 % | CPU `big_pixels_gt2 == 0`; directo `true` |
| `IndirectLarge` (27×30, hash `0x46d12c32f7bd7fad`) | `mesh-hybrid-rs Rust Indirect FALLBACK (packed FP16)` | 140.43 (137.89..141.24) | 1.98 | +112.45 % | CPU `big_pixels_gt2 == 0`; directo `true` |
| `AsMs` (cull 49.11 %, hash `0x02441de45ad058c5`) | `mesh-hybrid C++ (build local, Hito 8B) AS+MS` | 20.09 (19.52..21.36) | 3.93 | 0.00 % | 25976 / 51044 píxeles cubiertos |
| `AsMs` (cull 49.11 %, hash `0x02441de45ad058c5`) | **`mesh-hybrid-rs Rust AS+MS`** | 22.82 (21.96..30.34) | 3.12 | +13.55 % | 25976 / 51044 píxeles cubiertos |

Referencias directas de sesión (`results.json` / `results_sanitized.json`):
- `Indirect`: `reference.direct_reference_hash=0xc8ac65937b9d7649`, `direct_reference_source=warmup_direct_same_session_gpu`, `local_direct_reference_source=Standard_rs_direct_same_run`, `local_direct_reference_match=true`.
- `IndirectLarge`: `reference.direct_reference_hash=0x46d12c32f7bd7fad`, `direct_reference_source=warmup_direct_same_session_gpu`, `local_direct_reference_source=Large_rs_direct_same_run`, `local_direct_reference_match=true`.

### 5. `ColdStart` (1 PSO) y `ColdStartHeavy` (16 PSOs)

| Suite | Config | `pso_med` (ms) | `rep1` (ms) | `per_pso` (ms) | Δ vs `MeshEmu` cold | Δ vs C++ prewarmed | Sonda `rs_prewarmed` |
|---|---|---:|---:|---:|---:|---:|---|
| `ColdStart` | `MeshEmu 0.3.1-beta VS-mode` | 1.017 | 3.840 | 1.017 | 0.00 % | +46.68 % | — |
|  | `mesh-hybrid C++ (build local, Hito 8B) (cache C++)` | 0.693 | 0.800 | 0.693 | -31.83 % | 0.00 % | — |
|  | `mesh-hybrid C++ (build local, Hito 8B) (sin cache)` | 1.249 | 4.972 | 1.249 | +22.78 % | +80.10 % | — |
|  | `mesh-hybrid-rs Rust (sin cache)` | 1.362 | 4.787 | 1.362 | +33.90 % | +96.41 % | — |
|  | **`mesh-hybrid-rs Rust (100% Rust stack)`** | 0.594 | 0.843 | 0.594 | -41.59 % | -14.32 % | meta_hits=1/1, dxil_parses=0, lib_hits=2/2, pso_cache_hits=0, rej=0, ign=0 |
| `ColdStartHeavy` | `MeshEmu 0.3.1-beta VS-mode` | 10.792 | 54.184 | 0.674 | 0.00 % | +174.20 % | — |
|  | `mesh-hybrid C++ (build local, Hito 8B) (cache C++)` | 3.936 | 4.197 | 0.246 | -63.53 % | 0.00 % | — |
|  | `mesh-hybrid C++ (build local, Hito 8B) (sin cache)` | 15.067 | 95.973 | 0.942 | +39.61 % | +282.81 % | — |
|  | `mesh-hybrid-rs Rust (sin cache)` | 15.148 | 63.552 | 0.947 | +40.36 % | +284.88 % | — |
|  | **`mesh-hybrid-rs Rust (100% Rust stack)`** | 3.687 | 3.477 | 0.230 | -65.84 % | -6.34 % | meta_hits=16/16, dxil_parses=0, lib_hits=32/32, pso_cache_hits=0, rej=0, ign=0 |

> Nota de varianza: se ejecutaron **ocho corridas completas limpias** de 8 modos (`build/bench_v01014_full{1..8}/`, todas con 0 ficheros en `failed/`, 100 % de paridad de píxeles, `sanitized=true` y `local_direct_reference_match=true`; full1..full3 sufrieron picos de carga del host compartido y full7 un pico aislado en `MultiDispatch` `rs_dynamic`); se seleccionó la corrida `2026-12-27T23:18:10Z` (`build/bench_v01014_full8/`), la de menor desviación agregada frente a las medianas/ratios de las 8 corridas. En las ocho corridas: `Standard` `rs_tier0_indexed` 18.19..110.14 (mediana 19.19) µs (`cpp_fast` 17.63..111.48 (mediana 18.33); `rs_dynamic` 18.98..125.10 (mediana 19.67)), `Large` `rs_tier0_indexed` 51.52..154.90 (mediana 57.94) (`cpp_fast` 52.24..156.91 (mediana 59.28); `rs_dynamic` 69.03..154.30 (mediana 75.36)), `Indirect` `rs_fast` 19.77..40.31 (mediana 21.31) (`cpp_fast` 16.82..67.42 (mediana 20.52)), `IndirectLarge` `rs_fast` 70.28..124.82 (mediana 75.63) (`cpp_fast` 60.10..100.91 (mediana 66.86)), `MultiDispatch` `rs_tier0_indexed` 104.07..104.09 (mediana 104.08) (`cpp_fast` 84.69..104.09 (mediana 103.74); `rs_dynamic` 114.19..130.48 (mediana 114.38)), `AsMs` `rs_asms` 20.00..68.29 (mediana 25.91) (`cpp_asms` 17.70..62.54 (mediana 20.33)), `ColdStart` `rs_prewarmed` 0.592..0.712 (mediana 0.615) ms (`cpp_prewarmed` 0.584..0.747 (mediana 0.615)) y `ColdStartHeavy` `rs_prewarmed` 3.594..4.192 (mediana 3.755) ms (`cpp_prewarmed` 3.936..4.636 (mediana 4.197)). El host AMD integrada compartido cambió de carga entre sesiones (en `v0.10.13 full8` `Standard` rondaba 12.7 µs), por lo que las comparaciones porcentuales se hacen dentro de la misma corrida y no deben cruzarse entre sesiones.
>
> Nota de CPU: `rs_dynamic` O(1) en **0.489–0.604 µs/draw** en `Standard` (mediana 0.539), **0.499–0.565 µs** en `Large` (mediana 0.516), **0.284–0.319 µs** en `MultiDispatch` (mediana 0.294); `Large rs_fallback` **0.783–0.895 µs** (mediana 0.804, regresión `FALLBACK` del Bloque 4 corregida; en `v0.10.13` ~0.76). En GPU, medianas de ratios Rust/C++ de las 8 corridas: `Standard` tier0 1.043 / dynamic 1.073, `Large` 0.987 / 1.276, `MultiDispatch` 1.003 / 1.118, `Indirect` 1.048, `IndirectLarge` 1.136, `AsMs` 1.133, `ColdStart` 0.996, `ColdStartHeavy` 0.897. El host AMD integrada no es representativo de la GTX 1060 objetivo.

## Muestras oficiales `D3D12MeshShaders` (4/4 OK, `exit=0`, `skipped=0`, `failed_files=0`, `psoFailed=0`, `err=0`, `warn=0`)

- `MeshletRender`: `dispatch=567`, `FAST=1701`
- `MeshletInstancing`: `dispatch=567`, `FAST=567`
- `MeshletCull`: `dispatch=1671`, `FALLBACK=1671`
- `DynamicLOD`: `dispatch=563`, `FALLBACK=563`

(Conteos de `build/verify_v01014/samples/samples_summary.txt` con el binario final; varían ligeramente con la ventana de captura de ~10 s, siempre con `skipped=0` y `failed_files=0`.)

## Reproducción

```powershell
cargo build --release -p mh-warmer -p mh-proxy
powershell -NoProfile -ExecutionPolicy Bypass -File scripts\run_hito3_benchmark.ps1 `
  -CppRepoRoot build\verify_v0105\cpp_shim -OutDir build\bench_v01014_full8
```

(`-CppRepoRoot` debe apuntar al checkout C++ con binarios y caché coherentes con los insumos del harness; en esta sesión el binario C++ medido fue `62ad2178...`, 1 739 264 B, exports=70, y su warmer `778073fa...`, 1 230 336 B. Los bundles Rust deben estar bajo `v11_cg12`; el harness sincroniza `artifact_crc32` del registro offline con los CRC regenerados.)
