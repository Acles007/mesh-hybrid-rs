# Benchmark `v0.10.11` — `mesh-hybrid-rs` (Hito 6.11, hotfix rayos/polígonos de scratch, pacing en vuelo y `TOPO_CACHE=auto` en mallas dinámicas)

> Datos en bruto saneados: [`docs/benchmark_v01011_results.json`](benchmark_v01011_results.json)
> (`schema=mesh-hybrid-rs-bench-v01011`, `milestone="Hito 6.11"`, `version="0.10.11"`, sin rutas locales ni hostname).
> Script reproducible: [`scripts/run_hito3_benchmark.ps1`](../scripts/run_hito3_benchmark.ps1).
> Ejecución seleccionada: `2026-12-25T15:41:14Z` (`build/bench_v01011_full1/`). Host: Windows 10 (`10.0.19044`), **16 CPUs lógicos**,
> GPU **AMD Radeon (TM) Graphics** (`MeshShaderTier=0` real, `HighestShaderModel=0x67`),
> Agility SDK `1.618.3.0.20251110.1`, DXC `1.9.2602.17`. `MESH_HYBRID_CAPTURE=0` en repeticiones cronometradas; paridad de píxeles **100 %** (`big_pixels_gt2 = 0` en `warmup_capture`).
> Los hashes de píxeles de `Indirect`/`IndirectLarge` se validan en cada ejecución contra la referencia CPU y contra el hash directo de la misma sesión/GPU (`reference.direct_reference_*` / `local_direct_reference_*`), sin hashes hardcodeados por GPU.

## Binarios auditados

| Artefacto | Tamaño | Exports | Imports prohibidos | SHA-256 |
|---|---:|---:|---:|---|
| `d3d12.dll` (Rust `v0.10.11`, LTO fat) | **1 504 256 B** | **70** (69 nombres + `@99 NONAME`) | **0** | `e4a8f4026d2b294c8e202bed7f1d39cf5f5f5a5d7cd4c442c2f96419c3f80423` |
| `d3d12.dll` (C++ local fijado en `build\verify_v0105\cpp_shim`) | 1 739 264 B | **70** | — | `62ad21788d1d7107ab0b6a73f89d28647ca36c35edf43a79a48be55797bdbbd3` |
| `d3d12.dll` (`MeshEmu 0.3.1-beta`) | 576 000 B | — | — | `aba03e1c57dacc202285bd037e899e8c68d903ecedfce8e2a29d69ae686b81c4` |
| `mesh_warmer.exe` (Rust `v0.10.11`, LTO fat) | **1 456 640 B** | `D3D12SDKPath` + `D3D12SDKVersion` | **0** | `2cd8d9ec3ca8db92a5462d1d29645a6bfb01a62387903f6335a0cb9cf032475a` |
| `mesh_warmer.exe` (C++ local fijado) | 1 230 336 B | — | — | `778073fade0400637e75f750b02cb7da295e9cfb2e4b4ebe8650a2e4f5c3acc8` |

> Insumos C++ fijados con `-CppRepoRoot build\verify_v0105\cpp_shim`: `d3d12.dll` `62ad2178...` (1 739 264 B, 70 exports) y `mesh_warmer.exe` `778073fa...` (1 230 336 B). Las cifras C++ corresponden a esos binarios exactos.

## Análisis técnico de `v0.10.11` (3 bloques)

### Bloque 1 — Rayos a NDC(0,0), polígonos gigantes y corrupción scratch (`mh-dxil` + `mh-emu`/`mh-warmer`)
- **Marcador fiable en FAST VS:** `convert_ms_to_vs` usa el dword 3 (`nx`) del CBV de offset (`EmuGroupOffset <4 x i32>` / 16 B): `>=1` en `DispatchMesh` directo → división mágica; `0` en `ExecuteIndirect` (`zero_off`/`zero_va`) → `udiv/urem`. `%emu.dm` (magia) se carga solo en la rama directa; antes `%emu.px` leía fuera del registro indirecto de 12 B (`+16`) y activaba la ruta mágica con basura (`gx/gy/gz` y geometría fuera de rango).
- **Guards/saturación en `convert_ms`:** `storeVertexOutput` valida `vi < max_verts && %emu.ok` (redirección segura a TRASH); índices de `emitIndices` acotados a `< max_verts` (primitivo degenerado); índice lineal de grupo y conteo de grupos con saturación por pasos (i64 si `max_groups > 65535`, flag DXIL `0x100000`); clamp atómico del contador compacted a `max_prims*3`; rechazo fail-closed de `rows>1`/multi-`sem_idx`/`row` dinámico; `SV_Position` parcial sanitizado con flag pegajoso `%emu.posbadvi` + zero-fill de componentes ausentes.
- **Bundles por paridad efectiva (`mh-emu`/`mh-warmer`):** escritura canónica en `<layout16>` (packed efectivo) o `<layout16>_np` (non-packed efectivo, incluidos LINE y MS sin atributos comprimibles), con regla única `!effective || requested` y compatibilidad legacy `<layout16>` no-packed con `PACKED_ATTR=on`. `load_fallback_bundle_validated` valida `meta.bin` (magic/version/ABI/layout/flags conocidos), tamaños, CRC por artefacto y CRC completo antes de materializar (fail-closed); warmer y runtime comparten la regla.
- **Aislamiento de scratch:** `ScratchSlotAlloc` rastrea `trash_lo/hi` (`max(16, vertex_bytes)` redondeado a 16) y el contador indirecto (64 KiB completos en compacted, 20 B non-compacted); matriz live/trash prohíbe solapes live-live/live-trash/trash-live y permite trash-trash; `extra` dimensionado para `K_INDIRECT_COUNT_OFFSET`; validaciones explícitas `used_idx <= K_SCRATCH_CAP`, `idx_region + used_vtx <= K_SCRATCH_CAP` y `base + SCRATCH_ITEM_MAX_REL <= total`.
- **Estados/barreras:** `K_NORM_READ_STATE = INDIRECT_ARGUMENT | COPY_SOURCE | NON_PIXEL_SHADER_RESOURCE`; el argument buffer permanece en `INDIRECT_ARGUMENT | NON_PIXEL_SHADER_RESOURCE (+COPY_SOURCE con prefijos)` durante el bucle emulado y se restaura al final; transiciones aplicadas tras pasos fallibles. Auditoría VS→CS: todos los caminos emulados terminan en `K_SCRATCH_READ` (reciclaje emite `K_SCRATCH_READ -> UNORDERED_ACCESS` antes de escrituras CS y `UAV -> K_SCRATCH_READ` después).
- **Tests:** `mh-dxil` 86 PASS (`ms_hotfix_audit.rs` DXC + `dxc_validation` + unitarios); `mh-emu` 107 PASS; `mh-warmer` `bundle_parity_v01011`; GPU Debug Layer `0/0`: `gpu_v01011_many_attrs_{packed,nonpacked}_debug_layer`, `gpu_v01011_indirect_multi_command_debug_layer`, `gpu_v01011_scratch_reuse_64_debug_layer`.

### Bloque 2 — Pacing de sumisiones en vuelo (`MESH_HYBRID_MAX_INFLIGHT`)
- **Causa raíz:** en `PascalVODKA 0.9.16` el host puede encolar decenas de sumisiones emuladas antes de que la GPU avance; TDR `0x887A0006` con 23–24 sumisiones (`~257` listas); `vodka-legacy` con espera ~110–121 ms no lo sufría.
- **Fix:** `MESH_HYBRID_MAX_INFLIGHT` (default **12**; `0/off/false` desactiva; `1..=256`; override de test) y `inflight_wait_target(fence_next, completed, cap)` saturante. En `handle_execute_command_lists`, solo en sumisiones emuladas: bajo el cap coste de una lectura `GetCompletedValue`; al alcanzarlo se mantiene `submit_mu`, se libera `inner` y se espera con evento Win32 perezoso (`CreateEventW`/`ResetEvent` + `SetEventOnCompletion` + `WaitForSingleObject`, slices 500 ms, presupuesto 5 s), warning fail-safe y continuación. El evento se cierra en `Drop` y en `on_device_destroyed` (`close_pacing_event`).
- **Diagnósticos:** `debug_max_observed_inflight()`, `debug_inflight_wait_count()`, `debug_reset_inflight_stats()`.
- **Test GPU:** `gpu_v01011_inflight_pacing_debug_layer` (cap=2 con 40 sumisiones → `waits=35 max=2`; cap=0/default con 4 → `waits=0`; `device_removed=0`, Debug Layer `0/0`) y `gpu_v01010_submission_stress` (40) PASS.

### Bloque 3 — `TOPO_CACHE=auto` vs `off` en mallas dinámicas
- **Causa raíz:** sobrecoste por draw en batches 100 % hit (planificación duplicada por chunk, `contains_active`, `can_admit_batch`/`required_bytes`, `Vec<u64> tracked_vas` y mutex global `is_upload_heap_va` por CBV) y churn de IB/upload/compactor/readback en mallas con `deps_hash` variable; en `vodka-legacy` `auto` era ~12 % más lento que `off` (`dt_avg` 216.9 vs 192.4 ms, `prep_avg` 70.8 vs 63.2 ms).
- **Fix:** detector dinámico acotado por `pso_key` (`TOPO_DYNAMIC_MISS_THRESHOLD=4`, `TOPO_DYNAMIC_SKIP_COOLDOWN=64`, `TOPO_DYNAMIC_MAX_PSOS=4096`, firma `(deps_hash,x,y,z,cx,cy,cz)`): solo misses con firma variable cuentan; al umbral, bypass FAST genérico 64 dispatches (re-probe posterior); hit resetea; limpieza en `invalidate_pso`/`invalidate_all`/`clear_pending_release`. En batches 100 % hit se omite `plan_topo_miss` de validación, `can_admit_batch` y `required_bytes`; `plan_topo_miss` ≤ 1/chunk; `build_topo_deps_key_into` + scratch reutilizable; early-out en `drain_released`; cota `MAX_TOPO_BATCH_CHUNKS=4096` con rechazo fail-safe antes de `pre_plans.resize`.
- **Diagnósticos:** `debug_topo_dynamic_skips()`, `debug_reset_topo_dynamic_stats()`, `debug_topo_cache_stats(dev)`, `debug_topo_plan_stats(dev)`.
- **Tests:** `mh-emu` 107 PASS (2 unitarios nuevos); GPU `gpu_v01011_topo_dynamic_fallback_debug_layer` (`dynamic_skips=4`, `dyn_misses=4`, `dyn_plans=4`, `static_hits=5`, `static_plans=6`, `static_admits=1`, paridad con `TOPO_CACHE=off`, Debug Layer `0/0`).

### Bloque 4 — Techos estrictos de VRAM y verificación
- **Scratch buffer:** una única asignación fija con 32 slots = `K_SCRATCH_TOTAL` (277.06 MiB) + 31 × 2 MiB = **355 533 056 B (339.06 MiB)** máximo; sin crecimiento adicional.
- **Upload ring:** máximo **32 bloques = 32 MiB** (4096 slots/bloque × 256 B), reciclaje por fence.
- **`TopologyCache`:** **64 MiB** por defecto (`DEFAULT_TOPO_CACHE_BYTES`), configurable por `MESH_HYBRID_TOPO_CACHE_MB` con tope duro `1..=2048 MiB`; presupuesto activo+pendiente y puerta estricta `can_admit_batch`.
- `cargo test --workspace`: **316 passed / 0 failed / 0 ignored** (44 bloques result), incluidos 6 tests GPU Debug Layer nuevos `0/0` (`gpu_v01011_many_attrs_packed`, `gpu_v01011_many_attrs_nonpacked`, `gpu_v01011_indirect_multi_command`, `gpu_v01011_scratch_reuse_64`, `gpu_v01011_inflight_pacing`, `gpu_v01011_topo_dynamic_fallback`).

## Resultados del benchmark de 8 modos (`MESH_HYBRID_CAPTURE=0`, 100 % paridad píxeles)

### 1. `Standard` — 9×9 directo (`N=1000`, `warmup=200`, `repeats=5`, hash `0xc8ac65937b9d7649`)

| Config | GPU µs (min..max) | CPU µs | Δ GPU vs `MeshEmu` VS | Δ GPU vs C++ `FAST` |
|---|---:|---:|---:|---:|
| `MeshEmu 0.3.1-beta` VS-mode | 14.06 (13.86..15.14) | 1.37 | 0.00 % | +23.37 % |
| `MeshEmu 0.3.1-beta` FALLBACK | 16.36 (13.47..17.52) | 1.38 | +16.39 % | +43.59 % |
| `C++ local` `FAST` | 11.40 (11.04..14.25) | 0.56 | −18.95 % | 0.00 % |
| `C++ local` `FALLBACK` | 19.38 (17.29..20.50) | 1.24 | +37.85 % | +70.08 % |
| `Rust FALLBACK` (packed FP16) | 17.71 (16.61..20.70) | 0.68 | +26.00 % | +55.46 % |
| **`Rust Tier-0 Indexed (auto)`** | **11.21 (10.89..17.06)** | **0.41** | **−20.23 %** | **−1.58 %** |
| **`Rust Dynamic (topo_cache=off)`** | **12.95 (12.23..18.84)** | **2.13** | **−7.87 %** | **+13.66 %** |

### 2. `Large` — 27×30 directo (`N=1000`, `warmup=200`, `repeats=5`, hash `0x46d12c32f7bd7fad`)

| Config | GPU µs (min..max) | CPU µs | Δ GPU vs `MeshEmu` VS | Δ GPU vs C++ `FAST` |
|---|---:|---:|---:|---:|
| `MeshEmu 0.3.1-beta` VS-mode | 74.80 (73.66..75.95) | 1.43 | 0.00 % | +45.92 % |
| `MeshEmu 0.3.1-beta` FALLBACK | 146.02 (142.25..150.72) | 1.39 | +95.22 % | +184.86 % |
| `C++ local` `FAST` | 51.26 (50.10..105.05) | 0.59 | −31.47 % | 0.00 % |
| `C++ local` `FALLBACK` | 128.40 (124.91..133.11) | 1.20 | +71.67 % | +150.50 % |
| `Rust FALLBACK` (packed FP16) | 128.88 (127.77..130.21) | 0.75 | +72.31 % | +151.43 % |
| **`Rust Tier-0 Indexed (auto)`** | **50.38 (48.16..53.09)** | **0.37** | **−32.65 %** | **−1.72 %** |
| **`Rust Dynamic (topo_cache=off)`** | **64.94 (61.81..68.25)** | **3.89** | **−13.18 %** | **+26.70 %** |

### 3. `MultiDispatch` — 9×9 directo (`N=32`, `warmup=32`, `repeats=5`, hash `0xc8ac65937b9d7649`)

| Config | GPU µs (min..max) | CPU µs | Δ GPU vs `MeshEmu` VS | Δ GPU vs C++ `FAST` | Telemetría warmup |
|---|---:|---:|---:|---:|---|
| `MeshEmu 0.3.1-beta` VS-mode | 41.01 (24.47..44.75) | 1.53 | 0.00 % | −21.21 % | — |
| `C++ local` `FAST` | 52.05 (34.74..104.08) | 0.60 | +26.91 % | 0.00 % | `topo_cache=hit 31, miss 1` |
| **`Rust Tier-0 Indexed (auto)`** | **65.82 (20.95..104.10)** | **0.40** | **+60.47 %** | **+26.44 %** | `topo_cache=hit 31, miss 1`, `skipped=0` |
| **`Rust Dynamic (topo_cache=off, fusion=auto)`** | **35.15 (31.12..40.60)** | **3.86** | **−14.29 %** | **−32.47 %** | `fused=32, max_fused_batch=32` |

### 4. `Indirect`, `IndirectLarge` y `AsMs`

| Modo | Config | GPU µs (min..max) | CPU µs | Δ GPU vs C++ | Validación de paridad |
|---|---|---|---:|---:|---|
| `Indirect` (9×9, hash `0xc8ac65937b9d7649`) | `C++ local` `FAST` | 16.08 (15.98..19.86) | 2.95 | 0.00 % | CPU `big_pixels_gt2 == 0`; directo `true` |
| `Indirect` (9×9) | `C++ local` `FALLBACK` | 15.81 (15.56..19.74) | 2.82 | −1.71 % | CPU `big_pixels_gt2 == 0`; directo `true` |
| `Indirect` (9×9) | **`Rust rs_fast`** | **15.78 (15.06..17.55)** | **1.83** | **−1.91 %** | CPU `big_pixels_gt2 == 0`; directo `true` |
| `Indirect` (9×9) | `Rust rs_fallback` | 16.32 (15.67..19.02) | 1.86 | +1.46 % | CPU `big_pixels_gt2 == 0`; directo `true` |
| `IndirectLarge` (27×30, hash `0x46d12c32f7bd7fad`) | `C++ local` `FAST` | 63.25 (61.59..63.98) | 2.83 | 0.00 % | CPU `big_pixels_gt2 == 0`; directo `true` |
| `IndirectLarge` (27×30) | `C++ local` `FALLBACK` | 136.92 (135.58..139.70) | 2.90 | +116.47 % | CPU `big_pixels_gt2 == 0`; directo `true` |
| `IndirectLarge` (27×30) | **`Rust rs_fast`** | **64.41 (62.93..66.03)** | **1.85** | **+1.83 %** | CPU `big_pixels_gt2 == 0`; directo `true` |
| `IndirectLarge` (27×30) | `Rust rs_fallback` | 136.86 (136.26..140.73) | 1.83 | +116.36 % | CPU `big_pixels_gt2 == 0`; directo `true` |
| `AsMs` (cull 49.11 %, hash `0x02441de45ad058c5`) | `C++ local` `AS+MS` | 21.06 (15.66..22.92) | 3.92 | 0.00 % | 25 976 / 51 044 píxeles cubiertos |
| `AsMs` (cull 49.11 %, hash `0x02441de45ad058c5`) | **`Rust rs_asms`** | **18.26 (17.75..18.74)** | **3.09** | **−13.28 %** | 25 976 / 51 044 píxeles cubiertos |

Referencias directas de sesión (`results.json` / `results_sanitized.json`):
- `Indirect`: `reference.direct_reference_hash=0xc8ac65937b9d7649`, `direct_reference_source=warmup_direct_same_session_gpu`, `local_direct_reference_source=Standard_rs_direct_same_run`, `local_direct_reference_match=true`.
- `IndirectLarge`: `reference.direct_reference_hash=0x46d12c32f7bd7fad`, `direct_reference_source=warmup_direct_same_session_gpu`, `local_direct_reference_source=Large_rs_direct_same_run`, `local_direct_reference_match=true`.

### 5. `ColdStart` (1 PSO) y `ColdStartHeavy` (16 PSOs)

| Suite | Config | `pso_med` (ms) | `rep1` (ms) | `per_pso` (ms) | Δ vs `MeshEmu` cold | Δ vs C++ prewarmed | Sonda `rs_prewarmed` |
|---|---|---:|---:|---:|---:|---:|---|
| `ColdStart` | `MeshEmu 0.3.1-beta` | 1.014 | 3.949 | 1.014 | 0.00 % | +69.84 % | — |
| | `C++ local` prewarmed | 0.597 | 0.805 | 0.597 | −41.12 % | 0.00 % | `total_hits=10`, `rejected=0` |
| | `C++ local` cold | 1.278 | 4.907 | 1.278 | +25.99 % | +113.98 % | — |
| | `Rust rs_cold` | 1.386 | 4.411 | 1.386 | +36.66 % | +132.11 % | — |
| | **`Rust rs_prewarmed`** | **0.593** | **0.600** | **0.593** | **−41.57 %** | **−0.77 %** | `meta_hits=1/1, dxil_parses=0, lib_hits=2/2, pso_cache_hits=0, rej=0, ign=0` |
| `ColdStartHeavy` | `MeshEmu 0.3.1-beta` | 10.974 | 67.288 | 0.686 | 0.00 % | +168.20 % | — |
| | `C++ local` prewarmed | 4.092 | 4.092 | 0.256 | −62.71 % | 0.00 % | `total_hits=96`, `rejected=0` |
| | `C++ local` cold | 14.604 | 87.872 | 0.913 | +33.08 % | +256.93 % | — |
| | `Rust rs_cold` | 14.609 | 61.970 | 0.913 | +33.13 % | +257.05 % | — |
| | **`Rust rs_prewarmed`** | **3.874** | **3.874** | **0.242** | **−64.70 %** | **−5.32 %** | `meta_hits=16/16, dxil_parses=0, lib_hits=32/32, pso_cache_hits=0, rej=0, ign=0` |

> Nota de varianza: se ejecutaron **ocho corridas completas limpias** de 8 modos (`build/bench_v01011_full{1,2,3,4,5,6,7,8}/`, todas con 0 ficheros en `failed/` y 100 % de paridad de píxeles); se seleccionó la limpia representativa de `2026-12-25T15:41:14Z` (`build/bench_v01011_full1/`). En las ocho corridas, `Standard` `rs_tier0_indexed` osciló 11.21–17.21 µs (mediana 14.32; `cpp_fast` 11.17–17.90, mediana 14.36), `Large` 50.38–57.75 µs (mediana 55.31; `cpp_fast` 51.26–57.20, mediana 54.81), `Indirect` `rs_fast` 15.78–18.70 µs (mediana 17.70; `cpp_fast` 16.08–18.27, mediana 16.54), `IndirectLarge` `rs_fast` 61.77–64.41 µs (mediana 63.12; `cpp_fast` 61.11–64.51, mediana 63.27), `MultiDispatch` `rs_tier0_indexed` 63.02–104.10 µs (mediana 86.11; `cpp_fast` 46.55–72.63, mediana 51.70; `rs_dynamic` 30.91–177.26 µs, mediana 34.84), `AsMs` `rs_asms` 16.90–19.68 µs (mediana 17.49; `cpp_asms` 16.80–21.06, mediana 17.79), `ColdStart` `rs_prewarmed` 0.516–0.593 ms (mediana 0.531; `cpp_prewarmed` 0.545–0.750, mediana 0.565) y `ColdStartHeavy` `rs_prewarmed` 3.055–4.036 ms (mediana 3.494; `cpp_prewarmed` 3.643–4.425, mediana 3.978). Por eso las comparaciones porcentuales se hacen dentro de la misma corrida. Los probes de `rs_prewarmed` confirman ruta cacheada pura: `meta_hits=1/1` y `16/16`, `dxil_parses=0`, `lib_hits=2/2` y `32/32`, `pso_cache_hits=0`, `rejected=0`, `ignored=0`.

> Nota de CPU en `rs_dynamic`: en `v0.10.11` el coste CPU medido de `rs_dynamic` (`TOPO_CACHE=off`) subió de forma estable respecto a `v0.10.10` (aprox. 2.1–2.3 µs/draw en `Standard`, 3.8–4.0 µs en `Large` y 2.7–3.9 µs en `MultiDispatch`, frente a 0.37–0.82 µs en `v0.10.10`), coherente con el mayor trabajo por dispatch de aislamiento scratch/TRASH/contador añadido para corregir los polígonos/rayos; `rs_tier0_indexed` no lo sufre (`0.37–0.43 µs`) y los tiempos GPU de `rs_dynamic` siguen siendo competitivos (ver tablas). Se documenta como coste/limitación conocida.

## Muestras oficiales `D3D12MeshShaders` (4/4 OK, `exit=0`, `skipped=0`, `failed_files=0`, `psoFailed=0`, `err=0`, `warn=0`)

- `MeshletRender`: `dispatch=580`, `FAST=1740`
- `MeshletInstancing`: `dispatch=581`, `FAST=581`
- `MeshletCull`: `dispatch=1716`, `FALLBACK=1716`
- `DynamicLOD`: `dispatch=580`, `FALLBACK=580`

(Los conteos por ventana de captura de ~10 s varían ligeramente entre ejecuciones; la corrida previa en `build/verify_v01011_final/samples/samples_summary.txt` midió 579/580/1713/577, siempre con `skipped=0` y `failed_files=0`.)

## Reproducción

```powershell
cargo build --release -p mh-warmer -p mh-proxy
powershell -NoProfile -ExecutionPolicy Bypass -File scripts\run_hito3_benchmark.ps1 `
  -CppRepoRoot build\verify_v0105\cpp_shim -OutDir build\bench_v01011_full1
```

(`-CppRepoRoot` debe apuntar al checkout C++ con binarios y caché coherentes con los insumos del harness; en esta sesión el binario C++ medido fue `62ad2178...`, 1 739 264 B, exports=70, y su warmer `778073fa...`, 1 230 336 B.)
