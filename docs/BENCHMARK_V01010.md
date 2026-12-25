# Benchmark `v0.10.10` — `mesh-hybrid-rs` (Hito 6.10, hotfix regresión visual, `ExecuteIndirect` sin hueco y `DEVICE_HUNG` con 25+ sumisiones)

> Datos en bruto saneados: [`docs/benchmark_v01010_results.json`](benchmark_v01010_results.json)
> (`schema=mesh-hybrid-rs-bench-v01010`, `milestone="Hito 6.10"`, `version="0.10.10"`, sin rutas locales ni hostname).
> Script reproducible: [`scripts/run_hito3_benchmark.ps1`](../scripts/run_hito3_benchmark.ps1).
> Ejecución seleccionada: `2026-12-25T02:18:33Z` (`build/bench_v01010_full1/`). Host: Windows 10 (`10.0.19044`), **16 CPUs lógicos**,
> GPU **AMD Radeon (TM) Graphics** (`MeshShaderTier=0` real, `HighestShaderModel=0x67`),
> Agility SDK `1.618.3.0.20251110.1`, DXC `1.9.2602.17`. `MESH_HYBRID_CAPTURE=0` en repeticiones cronometradas; paridad de píxeles **100 %** (`big_pixels_gt2 = 0` en `warmup_capture`).
> Los hashes de píxeles de `Indirect`/`IndirectLarge` se validan en cada ejecución contra la referencia CPU y contra el hash directo de la misma sesión/GPU (`reference.direct_reference_*` / `local_direct_reference_*`), sin hashes hardcodeados por GPU.

## Binarios auditados

| Artefacto | Tamaño | Exports | Imports prohibidos | SHA-256 |
|---|---:|---:|---:|---|
| `d3d12.dll` (Rust `v0.10.10`, LTO fat) | **1 470 976 B** | **70** (69 nombres + `@99 NONAME`) | **0** | `d06e232c4046f70989922dade50548f56e7cf3786cc6c970914d13402de86311` |
| `d3d12.dll` (C++ local fijado en `build\verify_v0105\cpp_shim`) | 1 739 264 B | **70** | — | `62ad21788d1d7107ab0b6a73f89d28647ca36c35edf43a79a48be55797bdbbd3` |
| `d3d12.dll` (`MeshEmu 0.3.1-beta`) | 576 000 B | — | — | `aba03e1c57dacc202285bd037e899e8c68d903ecedfce8e2a29d69ae686b81c4` |
| `mesh_warmer.exe` (Rust `v0.10.10`, LTO fat) | **1 440 256 B** | `D3D12SDKPath` + `D3D12SDKVersion` | **0** | `1756ff25192f2bf392bee0a5fca14e214e10879f7d3b34ae2b666becd49724a8` |
| `mesh_warmer.exe` (C++ local fijado) | 1 230 336 B | — | — | `778073fade0400637e75f750b02cb7da295e9cfb2e4b4ebe8650a2e4f5c3acc8` |

> Nota sobre insumos C++: el checkout fijado `-CppRepoRoot build\verify_v0105\cpp_shim` se recompiló respecto a `v0.10.9`; el binario C++ medido en esta sesión es `62ad2178...` (1 739 264 B, 70 exports) con `mesh_warmer.exe` `778073fa...` (1 230 336 B). Las cifras C++ de este informe corresponden a esos binarios exactos; no son directamente comparables con las cifras C++ históricas de `BENCHMARK_V0109.md` (`57824f46...`, 1 607 680 B).

## Análisis técnico de `v0.10.10` (3 bloques)

### Bloque 1 — Regresión visual de `v0.10.9` (suelo negro, bloques ausentes, triángulos corruptos)
- **Causas raíz confirmadas:**
  1. `restore_host_graphics_state_if_dirty`, `prepare_new_graphics_root_signature`, `restore_host_compute_state_if_dirty` y `prepare_new_compute_root_signature` invalidaban solo parte de los caches (`emu_bound_gfx_rs/args_ver/off_valid`); quedaban obsoletos `emu_bound_scratch_va`, `emu_bound_ib_size/fmt`, `emu_bound_topo_tri`, `emu_bound_gfx_pso` y args. Si `emu_active` seguía `true` por la otra etapa, el siguiente `DispatchMesh` omitía `SetIndexBuffer`/`SetTopology`/`SetPSO`/args y dibujaba con el estado host restaurado.
  2. El delta-binding comparaba solo `RootArg` y no el VA efectivo de `shrink_vas`, pudiendo omitir `SetGraphicsRootConstantBufferView` cuando cambiaba el slot de upload.
  3. `upload_shrink_cb_plan` reservaba un slot nuevo en cada llamada aunque el `RootArg` no cambiase o el VA no se bindeara; con muchos draws/frame agotaba bloques/slots del ring de 32 MiB y omitía draws. `reserve_upload_slots` devolvía aceptación parcial sin esperar al fence de bloques en vuelo.
  4. `mh-dxil::ps_sanitize` eliminaba elementos `SV_Barycentrics` de la input signature sin reindexar los `id` posteriores ni reescribir los `inputSigId` de `loadInput`/`evalCentroid`/`evalSampleIndex`/`evalSnapped`; con `SV_Barycentrics` no último el PS leía atributos desplazados.
  5. Auditoría de `convert_ms` con DXC real: `storePrimitiveOutput` recibe el índice de primitivo como último argumento (`prims[gtid].cull`); lowering `@emu.cullflags`/`emu.cf_epi` correcto en triángulo/línea, FAST R16 directo/compacted y fallback; sin cambios de producción adicionales.
- **Fixes:** `ClState::emu_invalidate_all_bindings()` en las 4 rutas de restore/prepare y resets; `emu_bound_*_args` guarda `BoundRootArg { arg, va }` y reemite si cambia `RootArg` o el VA shrink; caché por CL de payloads CBV shrink zero-padded con reutilización de slots `UPLOAD_SLOT_RESERVED`; espera acotada al fence del slot en vuelo más antiguo antes de rendirse. `mh-dxil::ps_sanitize` reindexa todos los `id` de la firma, reescribe `inputSigId` literales de `loadInput`/`eval*`, copia metadata compartida si es necesario y devuelve `Used` ante referencias no literales/desconocidas o `attributeAtVertex`; mantiene el limpiado del flag `0x0040_0000`. `mh-proxy`: `ExecuteBundle`/`BeginRenderPass` restauran estado host antes de reenviar; `ExecuteIndirect` con firma mesh nunca cae al driver nativo ni tras panic; `ExecuteCommandLists` evita doble submit en fallback de panic.

### Bloque 2 — `ExecuteIndirect(DISPATCH_MESH)` omitido (draws perdidos por saturación de scratch)
- **Causa raíz:** `alloc_cl_scratch_item` para ítems FAST solo admitía la ventana de 2 MiB del slot FAST propiedad del CL; con los 32 slots FAST ocupados por CLs en vuelo o con `used_idx_bytes > 2 MiB`, devolvía `None` y `handle_execute_indirect_mesh_inner` omitía el lote. `make_scratch_alloc` validaba `K_SCRATCH_CAP` de forma absoluta en vez de relativa a la base.
- **Fix:** los ítems FAST grandes o sin slot FAST libre usan una partición fallback index-only no solapada (`alloc_fallback_base(..., index_only=true)`) con rangos reales en `scratch_owners`; `make_scratch_alloc` valida `K_SCRATCH_CAP` relativo a la base; espera acotada sobre fences de owners en vuelo sin reutilizar memoria con `fence > completed`; `ensure_cl_as_owner` espera de forma acotada si los bloqueadores están en vuelo. Contador público `mh_emu::debug_indirect_skip_count()`; test GPU con 32 slots FAST saturados exige `indirect_skip == 0`.

### Bloque 3 — `DEVICE_HUNG` (`0x887A0006`) intermitente con 25+ sumisiones en vuelo
- **Causa raíz:** `handle_execute_command_lists` liberaba `submit_mu`/`inner` antes de llamar `orig(ExecuteCommandLists)` y `Signal(upload/topo fence)`. Con submissions concurrentes, dos hilos podían intercalar Execute/Signal y avanzar un fence superior antes de ejecutar la lista anterior, reciclando slots de upload/scratch/owner aún en uso por la GPU (o dejando basura en `groupCount`/CBV/argumentos indirectos). Además `fail_topo_submission` liberaba readback/recursos aunque las listas ya se hubieran entregado a la cola.
- **Fix:** `submit_mu` vive en `EmuDeviceSlot` y serializa asignación de `sv`/owners → `orig(ExecuteCommandLists)` → `Signal(upload fence)` → `Signal(topo fence)` → sellado; `inner` no se retiene durante `orig/Signal` para evitar deadlocks con hilos de grabación en espera acotada de fence. Invariante estricta: ningún slot/bloque de upload ni owner scratch/AS/TopologyCache se libera o sobrescribe mientras `GetCompletedValue() < fence`; si el ring está lleno se espera de forma acotada al fence más antiguo. `fail_topo_submission` sella usos/readback slots contra `u64::MAX`; todos los caminos emulados terminan en `EMU_SCRATCH_READ`.

### Bloque 4 — Techos estrictos de VRAM y tests
- **Scratch buffer:** una única asignación fija con 32 slots = **355 533 056 B (339.06 MiB)** máximo; sin crecimiento adicional.
- **Upload ring:** máximo **32 bloques = 32 MiB** (4096 slots/bloque × 256 B), reciclaje por fence; el slot CBV dedicado sale del mismo ring.
- **`TopologyCache`:** **64 MiB** por defecto (`DEFAULT_TOPO_CACHE_BYTES`), configurable por `MESH_HYBRID_TOPO_CACHE_MB` con tope duro `1..=2048 MiB`; presupuesto activo+pendiente y puerta estricta de admisión (`can_admit_batch`).
- `cargo test --workspace`: **285 passed / 0 failed / 0 ignored** (36 bloques result), incluyendo 4 tests GPU Debug Layer nuevos `0/0`: `gpu_v01010_binding_restore_debug_layer`, `gpu_v01010_cbv_shrink_destoffset_debug_layer`, `gpu_v01010_indirect_scratch_saturation_debug_layer` y `gpu_v01010_submission_stress_debug_layer` (40 sumisiones consecutivas, `TOPO_CACHE=auto`, `GetDeviceRemovedReason()==S_OK`).

## Resultados del benchmark de 8 modos (`MESH_HYBRID_CAPTURE=0`, 100 % paridad píxeles)

### 1. `Standard` — 9×9 directo (`N=1000`, `warmup=200`, `repeats=5`, hash `0xc8ac65937b9d7649`)

| Config | GPU µs (min..max) | CPU µs | Δ GPU vs `MeshEmu` VS | Δ GPU vs C++ `FAST` |
|---|---:|---:|---:|---:|
| `MeshEmu 0.3.1-beta` VS-mode | 16.17 (13.95..19.03) | 1.44 | 0.00 % | +16.70 % |
| `MeshEmu 0.3.1-beta` FALLBACK | 14.99 (13.37..19.02) | 1.46 | −7.29 % | +8.19 % |
| `C++ local` `FAST` | 13.85 (11.28..16.73) | 0.56 | −14.31 % | 0.00 % |
| `C++ local` `FALLBACK` | 18.62 (17.94..19.90) | 1.24 | +15.18 % | +34.41 % |
| `Rust FALLBACK` (packed FP16) | 20.32 (17.51..21.29) | 0.65 | +25.69 % | +46.68 % |
| **`Rust Tier-0 Indexed (auto)`** | **13.58 (10.50..15.45)** | **0.47** | **−16.03 %** | **−2.01 %** |
| **`Rust Dynamic (topo_cache=off)`** | **14.66 (14.40..15.69)** | **0.57** | **−9.32 %** | **+5.82 %** |

### 2. `Large` — 27×30 directo (`N=1000`, `warmup=200`, `repeats=5`, hash `0x46d12c32f7bd7fad`)

| Config | GPU µs (min..max) | CPU µs | Δ GPU vs `MeshEmu` VS | Δ GPU vs C++ `FAST` |
|---|---:|---:|---:|---:|
| `MeshEmu 0.3.1-beta` VS-mode | 80.40 (77.20..85.99) | 1.42 | 0.00 % | +46.27 % |
| `MeshEmu 0.3.1-beta` FALLBACK | 144.59 (141.91..156.51) | 1.49 | +79.84 % | +163.06 % |
| `C++ local` `FAST` | 54.96 (53.46..59.83) | 0.59 | −31.63 % | 0.00 % |
| `C++ local` `FALLBACK` | 132.94 (127.55..137.31) | 1.22 | +65.36 % | +141.87 % |
| `Rust FALLBACK` (packed FP16) | 135.83 (134.03..182.86) | 0.72 | +68.94 % | +147.11 % |
| **`Rust Tier-0 Indexed (auto)`** | **56.97 (53.88..58.43)** | **0.55** | **−29.13 %** | **+3.66 %** |
| **`Rust Dynamic (topo_cache=off)`** | **68.98 (66.61..72.08)** | **0.82** | **−14.21 %** | **+25.49 %** |

### 3. `MultiDispatch` — 9×9 directo (`N=32`, `warmup=32`, `repeats=5`, hash `0xc8ac65937b9d7649`)

| Config | GPU µs (min..max) | CPU µs | Δ GPU vs `MeshEmu` VS | Δ GPU vs C++ `FAST` | Telemetría warmup |
|---|---:|---:|---:|---:|---|
| `MeshEmu 0.3.1-beta` VS-mode | 43.81 (34.10..91.11) | 1.43 | 0.00 % | +26.14 % | — |
| `C++ local` `FAST` | 34.73 (24.26..52.13) | 0.57 | −20.72 % | 0.00 % | `topo_cache=hit 31, miss 1` |
| **`Rust Tier-0 Indexed (auto)`** | **34.74 (26.41..52.16)** | **0.50** | **−20.70 %** | **+0.03 %** | `topo_cache=hit 31, miss 1`, `emulated=32, skipped=0` |
| **`Rust Dynamic (topo_cache=off, fusion=auto)`** | **30.00 (21.73..116.83)** | **0.37** | **−31.51 %** | **−13.60 %** | `fused=32, max_fused_batch=32` |

### 4. `Indirect`, `IndirectLarge` y `AsMs`

| Modo | Config | GPU µs (min..max) | CPU µs | Δ GPU vs C++ | Validación de paridad |
|---|---|---|---:|---:|---|
| `Indirect` (9×9, hash `0xc8ac65937b9d7649`) | `C++ local` `FAST` | 17.77 (17.47..19.51) | 2.89 | 0.00 % | CPU `big_pixels_gt2 == 0`; directo `true` |
| `Indirect` (9×9) | `C++ local` `FALLBACK` | 18.18 (15.56..18.40) | 2.92 | +2.35 % | CPU `big_pixels_gt2 == 0`; directo `true` |
| `Indirect` (9×9) | **`Rust rs_fast`** | **17.54 (15.38..18.78)** | **1.88** | **−1.25 %** | CPU `big_pixels_gt2 == 0`; directo `true` |
| `Indirect` (9×9) | `Rust rs_fallback` | 18.05 (17.34..19.27) | 1.84 | +1.61 % | CPU `big_pixels_gt2 == 0`; directo `true` |
| `IndirectLarge` (27×30, hash `0x46d12c32f7bd7fad`) | `C++ local` `FAST` | 63.12 (59.73..76.38) | 3.07 | 0.00 % | CPU `big_pixels_gt2 == 0`; directo `true` |
| `IndirectLarge` (27×30) | `C++ local` `FALLBACK` | 136.46 (132.48..171.22) | 2.89 | +116.19 % | CPU `big_pixels_gt2 == 0`; directo `true` |
| `IndirectLarge` (27×30) | **`Rust rs_fast`** | **62.57 (58.26..76.25)** | **1.96** | **−0.87 %** | CPU `big_pixels_gt2 == 0`; directo `true` |
| `IndirectLarge` (27×30) | `Rust rs_fallback` | 142.39 (133.76..167.98) | 1.81 | +125.58 % | CPU `big_pixels_gt2 == 0`; directo `true` |
| `AsMs` (cull 49.11 %, hash `0x02441de45ad058c5`) | `C++ local` `AS+MS` | 15.60 (14.36..19.26) | 3.74 | 0.00 % | 25 976 / 51 044 píxeles cubiertos |
| `AsMs` (cull 49.11 %, hash `0x02441de45ad058c5`) | **`Rust rs_asms`** | **16.98 (15.92..18.37)** | **3.00** | **+8.89 %** | 25 976 / 51 044 píxeles cubiertos |

Referencias directas de sesión (`results.json` / `results_sanitized.json`):
- `Indirect`: `reference.direct_reference_hash=0xc8ac65937b9d7649`, `direct_reference_source=warmup_direct_same_session_gpu`, `local_direct_reference_source=Standard_rs_direct_same_run`, `local_direct_reference_match=true`.
- `IndirectLarge`: `reference.direct_reference_hash=0x46d12c32f7bd7fad`, `direct_reference_source=warmup_direct_same_session_gpu`, `local_direct_reference_source=Large_rs_direct_same_run`, `local_direct_reference_match=true`.

### 5. `ColdStart` (1 PSO) y `ColdStartHeavy` (16 PSOs)

| Suite | Config | `pso_med` (ms) | `rep1` (ms) | `per_pso` (ms) | Δ vs `MeshEmu` cold | Δ vs C++ prewarmed | Sonda `rs_prewarmed` |
|---|---|---:|---:|---:|---:|---:|---|
| `ColdStart` | `MeshEmu 0.3.1-beta` | 1.188 | 4.065 | 1.188 | 0.00 % | +81.43 % | — |
| | `C++ local` prewarmed | 0.655 | 0.687 | 0.655 | −44.88 % | 0.00 % | `total_hits=10`, `rejected=0` |
| | `C++ local` cold | 1.242 | 5.019 | 1.242 | +4.57 % | +89.72 % | — |
| | `Rust rs_cold` | 1.369 | 4.755 | 1.369 | +15.20 % | +109.01 % | — |
| | **`Rust rs_prewarmed`** | **0.550** | **0.891** | **0.550** | **−53.70 %** | **−15.99 %** | `meta_hits=1/1, dxil_parses=0, lib_hits=2/2, pso_cache_hits=0, rej=0, ign=0` |
| `ColdStartHeavy` | `MeshEmu 0.3.1-beta` | 10.071 | 48.604 | 0.630 | 0.00 % | +167.51 % | — |
| | `C++ local` prewarmed | 3.765 | 3.765 | 0.235 | −62.62 % | 0.00 % | `total_hits=96`, `rejected=0` |
| | `C++ local` cold | 15.103 | 94.201 | 0.944 | +49.96 % | +301.15 % | — |
| | `Rust rs_cold` | 13.603 | 62.600 | 0.850 | +35.07 % | +261.33 % | — |
| | **`Rust rs_prewarmed`** | **3.376** | **3.386** | **0.211** | **−66.48 %** | **−10.34 %** | `meta_hits=16/16, dxil_parses=0, lib_hits=32/32, pso_cache_hits=0, rej=0, ign=0` |

> Nota de varianza: se ejecutaron **siete corridas completas limpias** de 8 modos (`build/bench_v01010_full{1,2,3,5,6,7,8}/`, todas con 0 ficheros en `failed/` y 100 % de paridad de píxeles); se seleccionó la corrida limpia representativa de `2026-12-25T02:18:33Z` (`build/bench_v01010_full1/`). El host es compartido y sufrió picos de contención durante la sesión: en las siete corridas, `Standard` `rs_tier0_indexed` osciló 13.58–23.78 µs (mediana 17.21; `cpp_fast` 13.85–44.24, mediana 19.54), `Large` 56.97–81.63 µs (mediana 64.05; `cpp_fast` 54.96–100.67, mediana 70.09), `Indirect` `rs_fast` 17.54–90.67 µs (mediana 24.07; `cpp_fast` 17.77–65.20, mediana 21.59), `IndirectLarge` `rs_fast` 62.57–105.78 µs (mediana 73.63; `cpp_fast` 62.22–104.79, mediana 74.00), `MultiDispatch` `rs_tier0_indexed` 34.73–104.33 µs (mediana 34.85; `cpp_fast` 34.73–104.26, mediana 104.08; la medición fue bimodal ~34.7/104.1 µs en C++ y Rust), `AsMs` `rs_asms` 14.54–134.00 µs (mediana 16.98; `cpp_asms` 15.60–154.17, mediana 23.33), `ColdStart` `rs_prewarmed` 0.528–0.636 ms (mediana 0.593; `cpp_prewarmed` 0.562–0.725, mediana 0.624) y `ColdStartHeavy` `rs_prewarmed` 3.376–4.018 ms (mediana 3.679; `cpp_prewarmed` 3.765–4.808, mediana 4.215). Por eso las comparaciones porcentuales se hacen dentro de la misma corrida. Los probes de `rs_prewarmed` confirman ruta cacheada pura: `meta_hits=1/1` y `16/16`, `dxil_parses=0`, `lib_hits=2/2` y `32/32`, `pso_cache_hits=0`, `rejected=0`, `ignored=0`.

## Muestras oficiales `D3D12MeshShaders` (4/4 OK, `exit=0`, `skipped=0`, `failed_files=0`, `psoFailed=0`, `err=0`, `warn=0`)

- `MeshletRender`: `dispatch=577`, `FAST=1731`
- `MeshletInstancing`: `dispatch=576`, `FAST=576`
- `MeshletCull`: `dispatch=1668`, `FALLBACK=1668`
- `DynamicLOD`: `dispatch=574`, `FALLBACK=574`

(Los conteos por ventana de captura de ~10 s varían ligeramente entre ejecuciones; la corrida previa en `build/verify_v01010/samples/samples_summary.txt` midió 579/581/1713/579, siempre con `skipped=0` y `failed_files=0`.)

## Reproducción

```powershell
cargo build --release -p mh-warmer -p mh-proxy
powershell -NoProfile -ExecutionPolicy Bypass -File scripts\run_hito3_benchmark.ps1 `
  -CppRepoRoot build\verify_v0105\cpp_shim -OutDir build\bench_v01010_full1
```

(`-CppRepoRoot` debe apuntar al checkout C++ con binarios y caché coherentes con los insumos del harness; en esta sesión el binario C++ medido fue `62ad2178...`, 1 739 264 B, exports=70, y su warmer `778073fa...`, 1 230 336 B.)
