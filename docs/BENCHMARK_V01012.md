# Benchmark `v0.10.12` — `mesh-hybrid-rs` (Hito 6.12, hotfix caché DXIL versionada, pool scratch compacto, auditoría visual y rendimiento)

> Datos en bruto saneados: [`docs/benchmark_v01012_results.json`](benchmark_v01012_results.json)
> (`schema=mesh-hybrid-rs-bench-v01012`, `milestone="Hito 6.12"`, `version="0.10.12"`, sin rutas locales ni hostname).
> Script reproducible: [`scripts/run_hito3_benchmark.ps1`](../scripts/run_hito3_benchmark.ps1).
> Ejecución seleccionada: `2026-12-25T21:56:26Z` (`build/bench_v01012_full8/`, la de menor desviación agregada frente a las medianas/ratios de las 8 corridas). Host: Windows 10 (`10.0.19044`), **16 CPUs lógicos**,
> GPU **AMD Radeon (TM) Graphics** (`MeshShaderTier=0` real, `HighestShaderModel=0x67`),
> Agility SDK `1.618.3.0.20251110.1`, DXC `1.9.2602.17`. `MESH_HYBRID_CAPTURE=0` en repeticiones cronometradas; paridad de píxeles **100 %** (`big_pixels_gt2 = 0` en `warmup_capture`).
> Los hashes de píxeles de `Indirect`/`IndirectLarge` se validan en cada ejecución contra la referencia CPU y contra el hash directo de la misma sesión/GPU (`reference.direct_reference_*` / `local_direct_reference_*`), sin hashes hardcodeados por GPU.

## Binarios auditados

| Artefacto | Tamaño | Exports | Imports prohibidos | SHA-256 |
|---|---:|---:|---:|---|
| `d3d12.dll` (Rust `v0.10.12`, LTO fat) | **1 515 008 B** | **70** (69 nombres + `@99 NONAME`) | **0** | `485ed80486bf060f13c8ead03697602307d91f75f223c82c0a50706cc570c08d` |
| `d3d12.dll` (C++ local fijado en `build\verify_v0105\cpp_shim`) | 1 739 264 B | **70** | — | `62ad21788d1d7107ab0b6a73f89d28647ca36c35edf43a79a48be55797bdbbd3` |
| `d3d12.dll` (`MeshEmu 0.3.1-beta`) | 576 000 B | — | — | `aba03e1c57dacc202285bd037e899e8c68d903ecedfce8e2a29d69ae686b81c4` |
| `mesh_warmer.exe` (Rust `v0.10.12`, LTO fat) | **1 465 344 B** | `D3D12SDKPath` + `D3D12SDKVersion` | **0** | `0e2c1c3a9d7ab163e83300944ef236744ab2c874932c955494f486947f01e4fb` |
| `mesh_warmer.exe` (C++ local fijado) | 1 230 336 B | — | — | `778073fade0400637e75f750b02cb7da295e9cfb2e4b4ebe8650a2e4f5c3acc8` |

> Insumos C++ fijados con `-CppRepoRoot build\verify_v0105\cpp_shim`: `d3d12.dll` `62ad2178...` (1 739 264 B, 70 exports) y `mesh_warmer.exe` `778073fa...` (1 230 336 B). Las cifras C++ corresponden a esos binarios exactos.

## Análisis técnico de `v0.10.12` (4 bloques)

### Bloque 1 — Caché `.dxil` versionada por codegen (`mh-abi` + `mh-emu`/`mh-warmer`)
- **Causa raíz:** `v0.10.11` reutilizó `48,324` `.dxil` obsoletos generados por `v0.10.10` porque el subdirectorio de bundles era solo `v11` (`CONVERT_ABI_CURRENT=11`), aunque el codegen DXIL cambió.
- **Fix:** `mh_abi::DXIL_CODEGEN_REV = "v11_cg12"` con `dxil_cache_dir_name()` y `dxil_cache_dir(&Path)` (`<cacheRoot>/v11_cg12/`) en `crates/mh-abi/src/codegen.rs`. `mh-emu::cache::bundle_dir_for_parity` y `mh-warmer` (`bundle_dir_with_parity`, `discover_bundles`, `discover_cache_root`, `--prepare`) usan exactamente esa función; `d3d12.dll` y `mesh_warmer.exe` comparten revisión de codegen.
- **Formatos intactos:** `ABI 11`, `meta_index.bin` `MHMI` v1, `pipeline_lib.bin` `MHPL` v1, `pso_cache.bin` v2 y `meta.bin` (208 B/campos/versión) no cambian; solo cambia el nombre del subdirectorio de caché.
- **Harness:** `scripts/run_hito3_benchmark.ps1` usa `$DxilCodegenRev = 'v11_cg12'` para los insumos Rust (C++ legacy mantiene `v11`) y `Sync-RustRegistryArtifactCrcs` recalcula `artifact_crc32` de entrada y CRC global del registro offline a partir de los `bundle.crc32` regenerados (antes el registro viejo hacía caer FAST a FALLBACK).

### Bloque 2 — Pool scratch compacto (`339 MiB -> 96/128 MiB`) y auditoría visual (`mh-dxil` + `mh-emu`)
- **Causa raíz:** el layout ABI 11 reservaba `K_SCRATCH_CAP = 256 MiB` por ítem relativo (`draw_args` en +256 MiB) y el pool `v0.10.11` creaba `277.06 MiB + 31 x 2 MiB = 339.06 MiB` fijos al arrancar, agravando `streaming pressure` en GTX 1060 6 GB; además los fallos de asignación de scratch devolvían `false` (draw omitido) y `scratch_ring_slots` se confundía con los slots FAST físicos.
- **Layout compacto:** `K_SCRATCH_CAP = 48 MiB`; offsets derivados `K_DRAW_ARGS_OFFSET=0x0300_0000`, `K_INDIRECT_COUNT_OFFSET=0x0300_FFF0`, `K_TRASH_OFFSET=0x0301_0000`, `K_AS_HEADER_OFFSET=0x0311_0000`, `K_AS_WORKLIST_OFFSET=0x0311_0100`, `K_AS_PAYLOAD_POOL_OFFSET=0x0351_0100`, `K_SCRATCH_TOTAL=0x0451_0100` (~69.06 MiB). `K_EMU_VS_PARAMS_OFFSET = 0x0300_FF00` (32 B en el hueco libre antes de `K_INDIRECT_COUNT_OFFSET`).
- **Pool y asignación:** `SCRATCH_FAST_SLOT_STRIDE = 4 MiB`, `SCRATCH_FAST_SLOTS = 12`, `SCRATCH_FAST_ZONE_BYTES = 48 MiB`; `SCRATCH_FUSION_BATCH_CAP = 32` separado de los slots físicos. Los datos del ítem viven en `[0, K_SCRATCH_CAP)`; draw-args/params/trash en `base + offsets` (≥48 MiB). `MESH_HYBRID_SCRATCH_MB`: default **96 MiB** con VRAM dedicada `<= 6 GiB`/desconocida y **128 MiB** si `> 6 GiB` (`off/0/auto/inválido` -> default), rango `72..=512 MiB`, override de test `set_scratch_pool_mb_override`; candidatos descendentes `requested -> 96 -> 72`, nunca 339 MiB. Items que no caben o `used_idx > 4 MiB` van a fallback/large sin truncar meshlets.
- **Diagnósticos:** `debug_scratch_total_bytes(dev)`, `debug_scratch_fast_slot_count(dev)`, `debug_scratch_fusion_batch_cap(dev)`, `debug_scratch_clamped()`, `debug_reset_scratch_stats()`; log CAPTURE `scratch_clamped ...` (0 en toda la verificación GPU).
- **Auditoría visual DXC:** `storeVertexOutput` en bucle multi-iteración (`vi = gtid + k*group_size`, phis) sin bug, 100 % de vértices 0..64 emitidos; `PS == null` (depth-only/Z-prepass/shadow) conserva `SV_Position`/`SV_ClipDistance`/`SV_CullDistance` con `SV_Position` en offset 0; `SV_CullPrimitive` soportado en FALLBACK y FAST no-compacted, y en `compacted` se rechaza fail-closed degradando a FALLBACK no fatal; `emitIndices`/clamps no recortan índices válidos (`max_groups` FALLBACK se reduce ~5.3x pero `compute_chunk_dims` trocea sin recortar grupos válidos).

### Bloque 3 — Recuperación de rendimiento (`rs_dynamic` CPU y FAST VS indirecto) (`mh-dxil` + `mh-emu`)
- **Causa raíz:** en `v0.10.11` el hot path CPU de `rs_dynamic` costaba ~2.1–4.0 µs/draw por escaneos de owners/`GetCompletedValue`/heap/sort por draw; en `indirect=1` (84 % draws en `vodka-legacy`) el FAST VS indirecto seguía necesitando dims/magics sin lecturas fuera de los 12 B del argumento.
- **CPU O(1):** `drain_scratch_owners()` omite `GetCompletedValue` si no hay owners enviados (`scratch_submitted_owners`); slot FAST cacheado por generación de owner (`emu_scratch_fast_owner_gen`/`emu_scratch_gen`); `try_alloc_scratch_fast_seq` y `try_alloc_scratch_fallback_seq` sin `Vec`/sort/intervalos; owner registra su ventana/ rangos completos; `scratch_ring_slots` = cap de fusión 32 separado de los 12 slots FAST. `MESH_HYBRID_MAX_INFLIGHT` (default 12) y semántica intactos.
- **FAST VS indirecto sin OOB:** en variantes `index_only` el CS convertido escribe (solo `tid==0`) un registro de 32 B en `K_EMU_VS_PARAMS_OFFSET`: `[dimx,dimy,dimz,0, magic_x,magic_y,0,0]`, magics con divisor seguro (`d in 1..=65535`, `0` si inválida) y solo 1–2 `udiv` por grupo. El FAST VS (`convert_ms_to_vs`) usa `emu.fdiv` solo si el marcador `od3 != 0` **y** ambos magics `!= 0`; en caso contrario usa `emu.sdiv` (`udiv/urem`) sin leer `%emu.args+16`. `ExecuteIndirect` FAST bindea `emu_args_gfx` a `scratch_item_va + K_EMU_VS_PARAMS_OFFSET` y el CBV de offset usa el marcador `[0,0,0,1]` en un segundo bloque alineado dentro de `zero_blob` de 512 B (`zero_va + 256`); FALLBACK mantiene cero/mesh args; la ruta lenta sigue siendo segura para 12 B.

### Bloque 4 — Verificación y tests
- `cargo check --workspace --all-targets`: EXIT=0, 0 warnings.
- `cargo test --workspace`: **338 passed / 0 failed / 0 ignored** (47 bloques), incluidos `mh-abi` codegen, `mh-dxil` (`ms_hotfix_audit` DXC real: multi-iteración, `PS==null`, `SV_CullPrimitive`, layout 48 MiB/params gap; `dxc_validation` actualizado), `mh-emu` (pool 96/72 MiB, arena 48 MiB, fast-seq, fusión 32, `scratch_clamped`, `bundle_dir_for_parity`), `mh-warmer` (`bundle_dir_with_parity`, `warmer_logic_parity`, `bundle_parity_v01011`) y GPU Debug Layer `0/0`: `gpu_v01012_compact_pool_and_large_draw_debug_layer`, `gpu_v01012_indirect_fast_params_debug_layer`, `gpu_v01012_store_loop_debug_layer`.
- `cargo clippy --workspace --all-targets -- -D warnings`: 0 warnings. `cargo build --release -p mh-warmer -p mh-proxy`: OK.
- `dumpbin /exports` y `/imports`: `d3d12.dll` **70 exports exactos** (69 nombres + `@99 NONAME`), `mesh_warmer.exe` `D3D12SDKPath`+`D3D12SDKVersion`, **0 imports prohibidos** en ambos.
- `#![forbid(unsafe_code)]` intacto en `mh-abi`/`mh-dxil`; todo `unsafe` nuevo/alterado con `// SAFETY:`; `git status -s refs/` vacío.

## Resultados del benchmark de 8 modos (`MESH_HYBRID_CAPTURE=0`, 100 % paridad píxeles)

### 1. `Standard` — 9×9 directo (`N=1000`, `warmup=200`, `repeats=5`, hash `0xc8ac65937b9d7649`)

| Config | GPU µs (min..max) | CPU µs | Δ GPU vs `MeshEmu` VS | Δ GPU vs C++ `FAST` |
|---|---:|---:|---:|---:|
| `MeshEmu 0.3.1-beta` VS-mode | 17.04 (15.52..20.94) | 1.50 | 0.00 % | +4.60 % |
| `MeshEmu 0.3.1-beta` FALLBACK | 18.62 (15.18..20.89) | 1.47 | +9.29 % | +14.32 % |
| `C++ local` `FAST` | 16.29 (14.62..18.29) | 0.60 | −4.40 % | 0.00 % |
| `C++ local` `FALLBACK` | 20.39 (18.85..23.26) | 1.30 | +19.68 % | +25.19 % |
| `Rust FALLBACK` (packed FP16) | 21.69 (18.75..23.06) | 0.68 | +27.31 % | +33.17 % |
| **`Rust Tier-0 Indexed (auto)`** | **17.87 (17.01..20.41)** | **0.42** | **+4.85 %** | **+9.68 %** |
| **`Rust Dynamic (topo_cache=off)`** | **16.89 (15.07..19.46)** | **0.51** | **−0.84 %** | **+3.72 %** |

### 2. `Large` — 27×30 directo (`N=1000`, `warmup=200`, `repeats=5`, hash `0x46d12c32f7bd7fad`)

| Config | GPU µs (min..max) | CPU µs | Δ GPU vs `MeshEmu` VS | Δ GPU vs C++ `FAST` |
|---|---:|---:|---:|---:|
| `MeshEmu 0.3.1-beta` VS-mode | 82.25 (80.28..84.16) | 1.47 | 0.00 % | +54.79 % |
| `MeshEmu 0.3.1-beta` FALLBACK | 147.25 (143.69..149.67) | 1.47 | +79.02 % | +177.10 % |
| `C++ local` `FAST` | 53.14 (52.16..56.86) | 0.60 | −35.39 % | 0.00 % |
| `C++ local` `FALLBACK` | 131.52 (128.50..136.64) | 1.27 | +59.90 % | +147.50 % |
| `Rust FALLBACK` (packed FP16) | 131.62 (126.87..133.27) | 0.82 | +60.02 % | +147.69 % |
| **`Rust Tier-0 Indexed (auto)`** | **55.14 (52.01..61.17)** | **0.40** | **−32.96 %** | **+3.77 %** |
| **`Rust Dynamic (topo_cache=off)`** | **73.03 (70.63..77.13)** | **0.98** | **−11.21 %** | **+37.44 %** |

### 3. `MultiDispatch` — 9×9 directo (`N=32`, `warmup=32`, `repeats=5`, hash `0xc8ac65937b9d7649`)

| Config | GPU µs (min..max) | CPU µs | Δ GPU vs `MeshEmu` VS | Δ GPU vs C++ `FAST` | Telemetría warmup |
|---|---:|---:|---:|---:|---|
| `MeshEmu 0.3.1-beta` VS-mode | 49.68 (38.11..175.69) | 1.47 | 0.00 % | −4.96 % | — |
| `C++ local` `FAST` | 52.28 (50.34..104.10) | 0.58 | +5.22 % | 0.00 % | `topo_cache=hit 31, miss 1` |
| **`Rust Tier-0 Indexed (auto)`** | **63.92 (44.23..104.28)** | **0.40** | **+28.66 %** | **+22.27 %** | `topo_cache=hit 31, miss 1`, `skipped=0` |
| **`Rust Dynamic (topo_cache=off, fusion=auto)`** | **55.80 (25.89..115.17)** | **0.30** | **+12.30 %** | **+6.73 %** | `fused=32, max_fused_batch=32` |

### 4. `Indirect`, `IndirectLarge` y `AsMs`

| Modo | Config | GPU µs (min..max) | CPU µs | Δ GPU vs C++ | Validación de paridad |
|---|---|---:|---:|---:|---|
| `Indirect` (9×9, hash `0xc8ac65937b9d7649`) | `C++ local` `FAST` | 19.19 (16.00..20.35) | 2.97 | 0.00 % | CPU `big_pixels_gt2 == 0`; directo `true` |
| `Indirect` (9×9) | `C++ local` `FALLBACK` | 16.27 (15.48..18.40) | 2.95 | −15.23 % | CPU `big_pixels_gt2 == 0`; directo `true` |
| `Indirect` (9×9) | **`Rust rs_fast`** | **18.49 (16.34..31.90)** | **1.86** | **−3.66 %** | CPU `big_pixels_gt2 == 0`; directo `true` |
| `Indirect` (9×9) | `Rust rs_fallback` | 18.45 (16.56..20.56) | 1.94 | −3.90 % | CPU `big_pixels_gt2 == 0`; directo `true` |
| `IndirectLarge` (27×30, hash `0x46d12c32f7bd7fad`) | `C++ local` `FAST` | 63.94 (59.94..109.00) | 3.12 | 0.00 % | CPU `big_pixels_gt2 == 0`; directo `true` |
| `IndirectLarge` (27×30) | `C++ local` `FALLBACK` | 136.38 (134.02..151.83) | 2.93 | +113.29 % | CPU `big_pixels_gt2 == 0`; directo `true` |
| `IndirectLarge` (27×30) | **`Rust rs_fast`** | **70.97 (70.04..72.20)** | **1.83** | **+10.99 %** | CPU `big_pixels_gt2 == 0`; directo `true` |
| `IndirectLarge` (27×30) | `Rust rs_fallback` | 134.12 (133.45..145.91) | 1.89 | +109.74 % | CPU `big_pixels_gt2 == 0`; directo `true` |
| `AsMs` (cull 49.11 %, hash `0x02441de45ad058c5`) | `C++ local` `AS+MS` | 18.56 (17.87..25.71) | 3.97 | 0.00 % | 25 976 / 51 044 píxeles cubiertos |
| `AsMs` (cull 49.11 %, hash `0x02441de45ad058c5`) | **`Rust rs_asms`** | **21.84 (19.71..29.71)** | **3.20** | **+17.72 %** | 25 976 / 51 044 píxeles cubiertos |

Referencias directas de sesión (`results.json` / `results_sanitized.json`):
- `Indirect`: `reference.direct_reference_hash=0xc8ac65937b9d7649`, `direct_reference_source=warmup_direct_same_session_gpu`, `local_direct_reference_source=Standard_rs_direct_same_run`, `local_direct_reference_match=true`.
- `IndirectLarge`: `reference.direct_reference_hash=0x46d12c32f7bd7fad`, `direct_reference_source=warmup_direct_same_session_gpu`, `local_direct_reference_source=Large_rs_direct_same_run`, `local_direct_reference_match=true`.

### 5. `ColdStart` (1 PSO) y `ColdStartHeavy` (16 PSOs)

| Suite | Config | `pso_med` (ms) | `rep1` (ms) | `per_pso` (ms) | Δ vs `MeshEmu` cold | Δ vs C++ prewarmed | Sonda `rs_prewarmed` |
|---|---|---:|---:|---:|---:|---:|---|
| `ColdStart` | `MeshEmu 0.3.1-beta` | 0.990 | 4.614 | 0.990 | 0.00 % | +56.70 % | — |
| | `C++ local` prewarmed | 0.632 | 0.720 | 0.632 | −36.19 % | 0.00 % | `total_hits=10`, `rejected=0` |
| | `C++ local` cold | 1.198 | 6.853 | 1.198 | +21.06 % | +89.71 % | — |
| | `Rust rs_cold` | 1.385 | 4.675 | 1.385 | +39.94 % | +119.30 % | — |
| | **`Rust rs_prewarmed`** | **0.599** | **0.801** | **0.599** | **−39.53 %** | **−5.24 %** | `meta_hits=1/1, dxil_parses=0, lib_hits=2/2, pso_cache_hits=0, rej=0, ign=0` |
| `ColdStartHeavy` | `MeshEmu 0.3.1-beta` | 11.009 | 48.315 | 0.688 | 0.00 % | +175.47 % | — |
| | `C++ local` prewarmed | 3.996 | 3.856 | 0.250 | −63.70 % | 0.00 % | `total_hits=96`, `rejected=0` |
| | `C++ local` cold | 14.620 | 76.030 | 0.914 | +32.80 % | +265.83 % | — |
| | `Rust rs_cold` | 14.479 | 66.549 | 0.905 | +31.52 % | +262.31 % | — |
| | **`Rust rs_prewarmed`** | **4.104** | **4.104** | **0.257** | **−62.72 %** | **+2.69 %** | `meta_hits=16/16, dxil_parses=0, lib_hits=32/32, pso_cache_hits=0, rej=0, ign=0` |

> Nota de varianza: se ejecutaron **ocho corridas completas limpias** de 8 modos (`build/bench_v01012_full{1,2,3,4,5,6,7,8}/`, todas con 0 ficheros en `failed/` y 100 % de paridad de píxeles); se seleccionó la corrida `2026-12-25T21:56:26Z` (`build/bench_v01012_full8/`), la de menor desviación agregada frente a las medianas/ratios de las 8 corridas. En las ocho corridas: `Standard` `rs_tier0_indexed` osciló 13.93–27.00 µs (mediana 18.01; `cpp_fast` 10.77–37.16, mediana 16.35; `rs_dynamic` 14.45–25.21, mediana 18.07), `Large` `rs_tier0_indexed` 49.25–62.46 (mediana 55.22; `cpp_fast` 52.03–61.86, mediana 54.46; `rs_dynamic` 66.76–81.81, mediana 71.11), `Indirect` `rs_fast` 16.44–20.23 (mediana 18.65; `cpp_fast` 16.09–21.73, mediana 19.05), `IndirectLarge` `rs_fast` 61.08–76.55 (mediana 72.21; `cpp_fast` 52.96–63.94, mediana 62.57), `MultiDispatch` `rs_tier0_indexed` 52.12–104.27 (mediana 104.08; `cpp_fast` 34.73–104.43, mediana 91.83; `rs_dynamic` 38.15–114.33, mediana 57.78), `AsMs` `rs_asms` 18.90–44.89 (mediana 21.74; `cpp_asms` 16.43–31.90, mediana 18.75), `ColdStart` `rs_prewarmed` 0.544–0.715 ms (mediana 0.585; `cpp_prewarmed` 0.545–0.744, mediana 0.595) y `ColdStartHeavy` `rs_prewarmed` 3.350–4.263 ms (mediana 3.839; `cpp_prewarmed` 3.774–4.469, mediana 4.081). `MultiDispatch` y algunos picos de `Standard`/`AsMs` son bimodales por ruido del host compartido; las comparaciones porcentuales se hacen dentro de la misma corrida. En las 8 corridas los probes de `rs_prewarmed` confirman ruta cacheada pura: `meta_hits=1/1` y `16/16`, `dxil_parses=0`, `lib_hits=2/2` y `32/32`, `pso_cache_hits=0`, `rejected=0`, `ignored=0`.

> Nota de CPU (`rs_dynamic`): la recuperación O(1) devuelve el coste CPU a **0.48–0.56 µs/draw** en `Standard` (mediana 0.514; `v0.10.11` medía ~2.1–2.3), **0.87–0.98 µs** en `Large` (mediana 0.938; antes ~3.8–4.0) y **0.27–0.30 µs** en `MultiDispatch` (mediana 0.295; antes ~2.7–3.9). `rs_tier0_indexed` se mantiene en ~0.39–0.43 µs. En GPU, `rs_tier0_indexed` queda a ~10 % de `cpp_fast` en `Standard` (mediana de ratios 1.10) y prácticamente empatado en `Large` (razón 1.002); en `Indirect` está en paridad (razón 0.984, `rs_fast` 18.65 vs `cpp_fast` 19.05 µs) y en `IndirectLarge` ~15 % por encima (razón 1.155; 72.21 vs 62.57 µs). `AsMs` queda ~21 % por encima en mediana (21.74 vs 18.75 µs) y `ColdStartHeavy` ~6 % por debajo (3.839 vs 4.081 ms). El host AMD integrada no es representativo de la GTX 1060 objetivo.

## Muestras oficiales `D3D12MeshShaders` (4/4 OK, `exit=0`, `skipped=0`, `failed_files=0`, `psoFailed=0`, `err=0`, `warn=0`)

- `MeshletRender`: `dispatch=578`, `FAST=1734`
- `MeshletInstancing`: `dispatch=579`, `FAST=579`
- `MeshletCull`: `dispatch=1710`, `FALLBACK=1710`
- `DynamicLOD`: `dispatch=576`, `FALLBACK=576`

(Conteos de la re-verificación fresca `build/verify_v01012_final/samples/samples_summary.txt`; varían ligeramente con la ventana de captura de ~10 s, igual que en `build/verify_v01012/samples` con 580/581/1716/577, siempre con `skipped=0` y `failed_files=0`.)

## Reproducción

```powershell
cargo build --release -p mh-warmer -p mh-proxy
powershell -NoProfile -ExecutionPolicy Bypass -File scripts\run_hito3_benchmark.ps1 `
  -CppRepoRoot build\verify_v0105\cpp_shim -OutDir build\bench_v01012_full8
```

(`-CppRepoRoot` debe apuntar al checkout C++ con binarios y caché coherentes con los insumos del harness; en esta sesión el binario C++ medido fue `62ad2178...`, 1 739 264 B, exports=70, y su warmer `778073fa...`, 1 230 336 B. Los bundles Rust deben estar bajo `v11_cg12`; el harness sincroniza `artifact_crc32` del registro offline con los CRC regenerados.)
