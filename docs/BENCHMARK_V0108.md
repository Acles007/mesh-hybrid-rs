# Benchmark `v0.10.8` — `mesh-hybrid-rs` (Hito 6.8, hotfix Issue #1: estabilidad in-game, flicker/draws perdidos y FPS)

> Datos en bruto saneados: [`docs/benchmark_v0108_results.json`](benchmark_v0108_results.json)
> (`schema=mesh-hybrid-rs-bench-v0108`, `milestone="Hito 6.8"`, `version="0.10.8"`, sin rutas locales ni hostname).
> Script reproducible: [`scripts/run_hito3_benchmark.ps1`](../scripts/run_hito3_benchmark.ps1).
> Ejecución seleccionada: `2026-12-24T00:02:30Z` (`build/bench_v0108_final9/`). Host: Windows 10 (`10.0.19044`), **16 CPUs lógicos**,
> GPU **AMD Radeon (TM) Graphics** (`MeshShaderTier=0` real, `HighestShaderModel=0x67`),
> Agility SDK `1.618.3.0.20251110.1`, DXC `1.9.2602.17`. `MESH_HYBRID_CAPTURE=0` en repeticiones cronometradas; paridad de píxeles **100 %** (`big_pixels_gt2 = 0`).
> Los hashes de píxeles de `Indirect`/`IndirectLarge` se validan en cada ejecución contra la referencia CPU y contra el hash directo de la misma sesión/GPU (`reference.direct_reference_*` / `local_direct_reference_*`), sin hashes hardcodeados por GPU.

## Binarios auditados

| Artefacto | Tamaño | Exports | Imports prohibidos | SHA-256 |
|---|---:|---:|---:|---|
| `d3d12.dll` (Rust `v0.10.8`, LTO fat) | **1 361 408 B** (−15.3 % vs C++ local) | **70** (69 + `@99 NONAME`) | **0** | `5d160f5893dc93131de1209cc5a832306c46f5538d80cac6342018b6c95add6d` |
| `d3d12.dll` (C++ local fijado) | 1 607 680 B | **70** | — | `57824f46f32ae69b01fb4f71326ac6266161c6f01e4a2a3dc990a202e38b1ffd` |
| `d3d12.dll` (`MeshEmu 0.3.1-beta`) | 576 000 B | — | — | `995091cfffae4d2260f15ed5da43fff132aa016311eb11ff3aa8af1e48142890` |
| `mesh_warmer.exe` (Rust `v0.10.8`, LTO fat) | **1 414 144 B** | `D3D12SDKPath` + `D3D12SDKVersion` | **0** | `71cc8cbf0b768c66041a213f70cdfb0a90f6830bc684a18773ac986f2a4287e3` |
| `mesh_warmer.exe` (C++ local fijado) | 1 203 712 B | — | — | `fbde066fdd781c003f24e473ee2d6e33fd1d715e04c6436e060c40c3427f132c` |

## Análisis técnico de `v0.10.8` (4 bloques, Issue #1 y cierre de auditoría O4)

### Bloque 1 — `DXGI_ERROR_DEVICE_HUNG` (`run1-default`, `TOPO_CACHE=auto`) y retiro diferido por fence
- Evidencia forense: `DXGI_ERROR_DEVICE_HUNG` (`0x887A0006`) a los ~13 s de entrar en escena 3D, con 19 submissions en vuelo (`2 334.6 ms` entre submissions), 25 931 `dispatch_mesh` emulados, 32 misses de `TopologyCache` y listas con 3 pipelines compute seguidos de `[mesh, pixel]`.
- Causa raíz: `TopoCacheStore::retire_value` usaba un fence global `submitted_fence + 1` en lugar de `last_used_fence` por entrada sellado en `ExecuteCommandLists` con el `topo_fence` dedicado; una entrada usada por un CL grabado pero aún no enviado podía liberarse (`Release`) al completar otra submission, y entradas creadas en CLs reseteados sin enviar quedaban cacheadas sin inicializar.
- Solución: identidad monótona por instancia `entry_id` (`u64`, nunca 0), `last_used_fence` y `pending_uses` por entrada; `PendingRelease { id, value, last_used_fence, fence, pending_uses, byte_size }`; operaciones de uso/retiro siempre por `entry_id` (`mark_used`, `seal_submission(&[(id, count)], fence)`, `cancel_pending_use`, `force_retire_id`, `drain_released`, `hold_retired`, `insert_or_defer`/`insert_checked`); `topo_fence` señalizado siempre que se usan entradas (hits/misses); drenado con `GetCompletedValue() >= fence`; limpieza en CLs reseteados no enviados y hook `on_device_destroyed`; presupuesto contando activos+pendientes.
- **Cierre observación O4 — admisión estricta de VRAM:** `TopoCacheStore` expone `contains_active`, `active_is_table_independent` y `can_admit_batch(touched_keys, new_bytes)`. Antes de crear recursos GPU de `TopologyCache`, el motor estima el coste de todos los chunks (`alloc_bytes + 256`), consulta claves activas tocadas y sólo admite si `active_bytes + pending_bytes + new_bytes <= max_bytes`; los pendientes nunca son reclamables y sólo pueden evacuar entradas activas ya completadas fuera de `touched_keys`. Si no cabe, hace fallback a `FAST` dinámico sin crear recursos ni retener de más vía `hold_retired`. Test unitario `vram_budget_admission_gate_is_strict`.

### Bloque 2 — Flicker / draws perdidos (`TOPO_CACHE=off` y `auto`)
- Evidencia: `run2` con 852 077 `dispatch_mesh`, **260 175 (30.5 %) no emulados silenciosamente**; upload ring fijo de 4096×256 B (1 MiB) agotado con 2–3 frames en vuelo y ~4 700 draws/frame de media; además el fallback de chunks reiniciaba en `oz=0` y podía duplicar u omitir chunks.
- Solución: upload ring multi-bloque creciente con bloques de 4096 slots (1 MiB) bajo demanda hasta **32 bloques / 32 MiB / 131 072 slots**, reserva compartida `DispatchMesh`/`ExecuteIndirect` y reciclaje por slot sólo tras completar el fence; fallback de chunks reanuda desde el offset no emitido sin duplicados; snapshots de root args por `state_ver`/`active_bs` y offsets `Set*Root32BitConstant(s)` auditados con tests GPU.
- Hooks `mh-proxy`: los 12 setters `Set{Compute,Graphics}Root*` con `cl_emu_active(cl)` sólo hacen tracking mientras el CL está emulado (sin flush/restore/forward por draw); el host se restaura reproduciendo los args trackeados en el siguiente comando no-dispatch. Esto habilita la fusión real de `DispatchMesh` con cambios de root constants/CBVs (`fused=32, max_fused_batch=32`).

### Bloque 3 — Cuello de botella de 1–2 FPS (`run2`)
- Evidencia: 1 752 334 líneas / 179 795 711 B de `capture.jsonl` con `open`+`create_dir_all`+`write`+`close` por línea (~150–160 µs/línea, ~95 % del tiempo de escena); 6 842 PSOs sobre 1 293 layouts únicos; 941 `driver_pso_failure` sobre 488 pares únicos; todos los flushes de barrier fusion con `batch=1`.
- Solución: writer persistente de `capture.jsonl` con `Mutex<BufWriter<File>>`/`File` y flush por línea compartido por `cl_trace`/`roots_trace`; caché negativa por dispositivo de fallos PSO deterministas `E_INVALIDARG` por `(layout_hash, stage, aux_hash)`; coste cero en rutas calientes con `CAPTURE=0`/`trace_cl_enabled=0`; binds redundantes cacheados en el bucle fusionado.

### Bloque 4 — Techos estrictos de VRAM y tests
- **Scratch buffer:** una única asignación fija con slots `K_SCRATCH_TOTAL` (277.06 MiB) + `31 × 2 MiB` = **355 533 056 B (339.06 MiB)** máximo (32 slots); fallback de creación `32 → 16 → 8 → 1` slots, sin crecimiento adicional.
- **Upload ring:** crecimiento acotado a **32 bloques = 32 MiB** (4096 slots/bloque × 256 B), con reciclaje por fence y sin liberar memoria antes de completar la GPU.
- **`TopologyCache`:** **64 MiB** por defecto (`DEFAULT_TOPO_CACHE_BYTES`), configurable por `MESH_HYBRID_TOPO_CACHE_MB` con tope duro `1..=2048 MiB`; presupuesto activo+pendiente y puerta estricta de admisión (`can_admit_batch`).
- **Retiro diferido acotado:** `pending_release` se drena por fence de uso por entrada; al contabilizarse en `total_bytes()` y bloquear la admisión cuando no cabe, no se acumula VRAM fuera de presupuesto en la ruta de producción.
- Tests nuevos `gpu_v0108_fusion_args_debug_layer` (40 `DispatchMesh` con root constants a offsets variables y CBVs distintos, >2 MiB, dos frames deterministas) y `gpu_v0108_upload_ring_debug_layer` (3 CLs en vuelo = 4200 reservas >4096 + 2 CLs de reutilización = 7000 draws, contador UAV 7000/7000), ambos con `infoqueue_errors=0 warnings=0`. Total `cargo test --workspace`: **212 passed / 0 failed** (25 bloques result, 0 ignorados).

## Resultados del benchmark de 8 modos (`MESH_HYBRID_CAPTURE=0`, 100 % paridad píxeles)

### 1. `Standard` — 9×9 directo (`N=1000`, `warmup=200`, `repeats=5`, hash `0xc8ac65937b9d7649`)

| Config | GPU µs (min..max) | CPU µs | Δ GPU vs `MeshEmu` VS | Δ GPU vs C++ `FAST` |
|---|---:|---:|---:|---:|
| `MeshEmu 0.3.1-beta` VS-mode | 14.04 (13.88..14.61) | 1.42 | 0.00 % | +7.94 % |
| `MeshEmu 0.3.1-beta` FALLBACK | 14.22 (13.60..14.29) | 1.42 | +1.26 % | +9.31 % |
| `C++ local` `FAST` | 13.01 (12.73..13.11) | 0.34 | −7.36 % | 0.00 % |
| `C++ local` `FALLBACK` | 19.30 (18.70..19.50) | 0.93 | +37.46 % | +48.37 % |
| `Rust FALLBACK` (packed FP16) | 18.29 (17.93..18.96) | 0.62 | +30.24 % | +40.59 % |
| **`Rust Tier-0 Indexed (auto)`** | **10.96 (10.72..11.48)** | **0.57** | **−21.98 %** | **−15.79 %** |
| **`Rust Dynamic (topo_cache=off)`** | **12.93 (12.59..15.32)** | **0.54** | **−7.95 %** | **−0.64 %** |

### 2. `Large` — 27×30 directo (`N=1000`, `warmup=200`, `repeats=5`, hash `0x46d12c32f7bd7fad`)

| Config | GPU µs (min..max) | CPU µs | Δ GPU vs `MeshEmu` VS | Δ GPU vs C++ `FAST` |
|---|---:|---:|---:|---:|
| `MeshEmu 0.3.1-beta` VS-mode | 72.90 (72.04..73.44) | 1.43 | 0.00 % | +52.57 % |
| `MeshEmu 0.3.1-beta` FALLBACK | 150.70 (147.04..169.96) | 1.43 | +106.74 % | +215.42 % |
| `C++ local` `FAST` | 47.78 (47.54..50.44) | 0.34 | −34.46 % | 0.00 % |
| `C++ local` `FALLBACK` | 206.50 (204.84..212.51) | 1.00 | +183.27 % | +332.19 % |
| `Rust FALLBACK` (packed FP16) | 209.66 (206.98..213.54) | 0.62 | +187.61 % | +338.80 % |
| **`Rust Tier-0 Indexed (auto)`** | **47.83 (47.27..48.92)** | **0.57** | **−34.39 %** | **+0.10 %** |
| **`Rust Dynamic (topo_cache=off)`** | **64.02 (59.82..67.75)** | **0.83** | **−12.17 %** | **+34.00 %** |

### 3. `MultiDispatch` — 9×9 directo (`N=32`, `warmup=32`, `repeats=5`, hash `0xc8ac65937b9d7649`)

| Config | GPU µs (min..max) | CPU µs | Δ GPU vs `MeshEmu` VS | Δ GPU vs C++ `FAST` | Telemetría warmup |
|---|---:|---:|---:|---:|---|
| `MeshEmu 0.3.1-beta` VS-mode | 134.25 (133.83..159.29) | 1.43 | 0.00 % | +28.98 % | — |
| `C++ local` `FAST` | 104.08 (104.06..104.10) | 0.34 | −22.47 % | 0.00 % | `topo_cache=hit 31, miss 1` |
| **`Rust Tier-0 Indexed (auto)`** | **104.26 (104.08..104.29)** | **0.77** | **−22.34 %** | **+0.17 %** | `topo_cache=hit 31, miss 1` |
| **`Rust Dynamic (topo_cache=off, fusion=auto)`** | **112.17 (111.89..136.18)** | **0.35** | **−16.45 %** | **+7.76 %** | `fused=32, max_fused_batch=32` |

### 4. `Indirect`, `IndirectLarge` y `AsMs`

| Modo | Config | GPU µs (min..max) | CPU µs | Δ GPU vs C++ | Validación de paridad |
|---|---|---|---:|---:|---|
| `Indirect` (9×9, hash `0xc8ac65937b9d7649`) | `C++ local` `FAST` | 17.21 (15.77..22.66) | 2.70 | 0.00 % | CPU `big_pixels_gt2 == 0`; directo `true` |
| `Indirect` (9×9) | `C++ local` `FALLBACK` | 21.10 (16.09..26.89) | 2.71 | +22.61 % | CPU `big_pixels_gt2 == 0`; directo `true` |
| `Indirect` (9×9) | `Rust rs_fallback` | 19.86 (13.68..22.62) | 1.95 | +15.44 % | CPU `big_pixels_gt2 == 0`; directo `true` |
| `Indirect` (9×9) | **`Rust rs_fast`** | **16.37 (13.99..20.69)** | **1.91** | **−4.86 %** | CPU `big_pixels_gt2 == 0`; directo `true` |
| `IndirectLarge` (27×30, hash `0x46d12c32f7bd7fad`) | `C++ local` `FAST` | 59.01 (57.59..61.19) | 2.68 | 0.00 % | CPU `big_pixels_gt2 == 0`; directo `true` |
| `IndirectLarge` (27×30) | `C++ local` `FALLBACK` | 147.38 (134.65..163.82) | 2.72 | +149.76 % | CPU `big_pixels_gt2 == 0`; directo `true` |
| `IndirectLarge` (27×30) | `Rust rs_fallback` | 157.40 (131.42..165.80) | 1.95 | +166.74 % | CPU `big_pixels_gt2 == 0`; directo `true` |
| `IndirectLarge` (27×30) | **`Rust rs_fast`** | **57.29 (56.71..57.89)** | **1.92** | **−2.91 %** | CPU `big_pixels_gt2 == 0`; directo `true` |
| `AsMs` (cull 49.11 %, hash `0x02441de45ad058c5`) | `C++ local` `AS+MS` | 35.87 (29.26..54.53) | 3.85 | 0.00 % | 25 976 / 51 044 píxeles cubiertos |
| `AsMs` (cull 49.11 %, hash `0x02441de45ad058c5`) | **`Rust rs_asms`** | **31.46 (24.11..41.69)** | **3.08** | **−12.29 %** | 25 976 / 51 044 píxeles cubiertos |

Referencias directas de sesión (`results.json` / `results_sanitized.json`):
- `Indirect`: `reference.direct_reference_hash=0xc8ac65937b9d7649`, `direct_reference_source=warmup_direct_same_session_gpu`, `local_direct_reference_source=Standard_rs_direct_same_run`, `local_direct_reference_match=true`.
- `IndirectLarge`: `reference.direct_reference_hash=0x46d12c32f7bd7fad`, `direct_reference_source=warmup_direct_same_session_gpu`, `local_direct_reference_source=Large_rs_direct_same_run`, `local_direct_reference_match=true`.

### 5. `ColdStart` (1 PSO) y `ColdStartHeavy` (16 PSOs)

| Suite | Config | `pso_med` (ms) | `rep1` (ms) | Δ vs `MeshEmu` cold | Δ vs C++ prewarmed | Sonda `rs_prewarmed` |
|---|---|---:|---:|---:|---:|---|
| `ColdStart` | `MeshEmu 0.3.1-beta` | 0.905 | 3.700 | 0.00 % | +71.88 % | — |
| | `C++ local` prewarmed | 0.526 | 0.799 | −41.82 % | 0.00 % | — |
| | `C++ local` cold | 1.158 | 4.449 | +28.01 % | +120.03 % | — |
| | `Rust rs_cold` | 1.165 | 4.216 | +28.82 % | +121.41 % | — |
| | **`Rust rs_prewarmed`** | **0.462** | **0.578** | **−48.95 %** | **−12.26 %** | `meta_hits=1/1, dxil_parses=0, lib_hits=2/2, pso_cache_hits=0, rej=0, ign=0` |
| `ColdStartHeavy` | `MeshEmu 0.3.1-beta` | 9.902 | 46.367 | 0.00 % | +160.76 % | — |
| | `C++ local` prewarmed | 3.798 | 3.730 | −61.65 % | 0.00 % | — |
| | `C++ local` cold | 13.872 | 101.432 | +40.09 % | +265.30 % | — |
| | `Rust rs_cold` | 12.900 | 57.791 | +30.27 % | +239.71 % | — |
| | **`Rust rs_prewarmed`** | **3.334** | **3.463** | **−66.33 %** | **−12.21 %** | `meta_hits=16/16, dxil_parses=0, lib_hits=32/32, pso_cache_hits=0, rej=0, ign=0` |

> Nota de varianza: se ejecutaron **nueve corridas completas limpias** de 8 modos (`build/bench_v0108_final/` .. `final9/`, todas con 0 ficheros en `failed/` y 100 % de paridad de píxeles); se seleccionó la corrida limpia de `2026-12-24T00:02:30Z` (`build/bench_v0108_final9/`). El host es compartido y los valores absolutos de `AsMs`/`Indirect` y `ColdStart*` fluctúan con el reloj/estado de la GPU: en las nueve corridas, `Standard` `rs_tier0_indexed` osciló 10.54–20.79 µs (mediana 11.75; `cpp_fast` 12.97–19.74, mediana 13.97), `Large` 47.19–51.66 µs (mediana 48.61; `cpp_fast` 47.52–51.40, mediana 48.67), `AsMs` 18.99–112.31 µs (mediana 42.27; `cpp_asms` 25.81–112.37, mediana 47.46), `ColdStartHeavy` `rs_prewarmed` 3.096–10.807 ms (mediana 3.334; `cpp_prewarmed` 3.473–8.043, mediana 3.898) y `ColdStart` `rs_prewarmed` 0.446–1.284 ms (mediana 0.466; `cpp_prewarmed` 0.503–0.932, mediana 0.538). Por eso las comparaciones porcentuales se hacen dentro de la misma corrida. Los probes de `rs_prewarmed` confirman ruta cacheada pura: `meta_hits=1/1` y `16/16`, `dxil_parses=0`, `lib_hits=2/2` y `32/32`, `pso_cache_hits=0`, `rejected=0`, `ignored=0`.

> Nota de insumos C++: se ejecutó con `-CppRepoRoot build\verify_v0105\cpp_shim` (copia local fijada; su binario C++ actual es `57824f46...`, 1 607 680 B, exports=70, y su caché de layouts Hito 5B coincide con los insumos del harness); `cpp_prewarmed` obtiene `total_hits=10` (ColdStart) y `96` (ColdStartHeavy), `rejected=0`, y ningún fichero `failed/`.

## Muestras oficiales `D3D12MeshShaders` (4/4 OK, `exit=0`, `skipped=0`, `failed_files=0`, `psoFailed=0`, `err=0`, `warn=0`)

- `MeshletRender`: `FAST=1551`
- `MeshletInstancing`: `FAST=574`
- `MeshletCull`: `FALLBACK=1698`
- `DynamicLOD`: `FALLBACK=574`

## Reproducción

```powershell
cargo build --release -p mh-warmer -p mh-proxy
powershell -NoProfile -ExecutionPolicy Bypass -File scripts\run_hito3_benchmark.ps1 `
  -CppRepoRoot build\verify_v0105\cpp_shim -OutDir build\bench_v0108_final9
```

(`-CppRepoRoot` debe apuntar al checkout C++ con binarios y caché Hito 5B coherentes con los insumos del harness; sin el parámetro se usa el checkout hermano `..\mesh-hybrid`, cuya caché `mh_prewarmed` tiene hashes de layout desalineados y provoca fallos `0x80070057` en `cpp_prewarmed`.)
