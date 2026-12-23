# Benchmark `v0.10.7` — `mesh-hybrid-rs` (Hito 6.7, hotfix Issue #1: aislamiento/restauración de Root Signature Compute/Graphics)

> Datos en bruto saneados: [`docs/benchmark_v0107_results.json`](benchmark_v0107_results.json)
> (`schema=mesh-hybrid-rs-bench-v0107`, `milestone="Hito 6.7"`, `version="0.10.7"`, sin rutas locales ni hostname).
> Script reproducible: [`scripts/run_hito3_benchmark.ps1`](../scripts/run_hito3_benchmark.ps1).
> Ejecución seleccionada: `2026-12-23T20:52:23Z` (`build/bench_v0107_final2/`). Host: Windows 10 (`10.0.19044`), **16 CPUs lógicos**,
> GPU **AMD Radeon (TM) Graphics** (`MeshShaderTier=0` real, `HighestShaderModel=0x67`),
> Agility SDK `1.618.3.0.20251110.1`, DXC `1.9.2602.17`. `MESH_HYBRID_CAPTURE=0` en repeticiones cronometradas; paridad de píxeles **100 %** (`big_pixels_gt2 = 0`).
> Los hashes de píxeles de `Indirect`/`IndirectLarge` se validan en cada ejecución contra la referencia CPU y contra el hash directo de la misma sesión/GPU (`reference.direct_reference_*` / `local_direct_reference_*`), sin hashes hardcodeados por GPU.

## Binarios auditados

| Artefacto | Tamaño | Exports | Imports prohibidos | SHA-256 |
|---|---:|---:|---:|---|
| `d3d12.dll` (Rust `v0.10.7`, LTO fat) | **1 340 928 B** (−16.0 % vs C++ local) | **70** (69 + `@99 NONAME`) | **0** | `414195c2406fdff86b2b6f2142e2460d46c49f315b094c0b78690403d362468f` |
| `d3d12.dll` (C++ local fijado) | 1 595 392 B | **70** | — | `4d6d210f052e4a933850f9ab528186e30fa03af602b996352c7527828496a9c3` |
| `d3d12.dll` (`MeshEmu 0.3.1-beta`) | 576 000 B | — | — | `9e086a0ca5fc30daadcb2105d353cf21796dc00aa2a03fa48807588457729f35` |
| `mesh_warmer.exe` (Rust `v0.10.7`, LTO fat) | **1 414 144 B** | `D3D12SDKPath` + `D3D12SDKVersion` | **0** | `861ed864e3654708f606ac9b319abb77ff32d7f594b6e2db2d82523f76b288dd` |
| `mesh_warmer.exe` (C++ local fijado) | 1 203 712 B | — | — | `76a380df872553840412ac31ad7b4c2eafc6116f57211212489550017b4056ad` |

## Análisis técnico de `v0.10.7` (3 bloques, Issue #1)

### Bloque 1 — Causa raíz: crash residual `nvwgf2umx.dll+0x6c0995`
- Evidencia forense (`build/issue1_v0106/`): fallo con patrón de direccionamiento `rax == rdx*0x38`:
  - `v0106_default` Run 1 y Run 2: `rdx=5`, `rax=0x118`.
  - `v0106_lowspec` Run 1 (`driver_pso_failure=0`): `rdx=4`, `rax=0xe0`.
  - Registro índice `rcx=-1` / `rcx=0xffffffff00000014`; stacks desde `vodka.exe+0x60ae9f` / `0x3775de`; ~2 005 `dispatch_mesh` emulados indirectos antes del fallo en `capture.jsonl`.
- Causa raíz: `handle_dispatch_mesh` / `TopologyCache` / compactor 3-pass / `ExecuteIndirect` dejaban vinculado en el driver el estado de emulación (`e.compute_rs` recortada por `compute_param_map`, `compactor_rs` de 3 parámetros, `e.gfx_rs`, `emu_pso`, index buffer scratch y topología). Los hooks `SetComputeRoot*` / `SetGraphicsRoot*` de `mh-proxy` reenviaban directo al driver sin restaurar `host_cs_rs` / `host_gfx_rs` + bindings. Un `SetComputeRoot*(4/5/7)` o `SetGraphicsRoot*(4/5/7)` del host sin `Set*RootSignature` previo indexaba fuera de la tabla de la root signature emulada/compactor (`rdx * 0x38` bytes por entrada) → crash.
- **Vector D descartado:** `CreateRootSignature` devuelve al host la RS original/saneada con todos los parámetros; las variantes auxiliares internas nunca se exponen.
- Slots verificados contra `d3d12.h` con `offset_of!` en `mh-d3d12-raw`: `CL_SET_COMPUTE_ROOT_SIGNATURE=29`, `CL_SET_GRAPHICS_ROOT_SIGNATURE=30`, `CL_SET_COMPUTE_ROOT_DESCRIPTOR_TABLE=31`..`CL_SET_GRAPHICS_ROOT_UAV=42`, `CL_IA_SET_INDEX_BUFFER=43`, `CL_IA_SET_VERTEX_BUFFERS=44`, `CL_SET_PIPELINE_STATE=25`, `CL_SET_DESCRIPTOR_HEAPS=28`, `CL_IA_SET_PRIMITIVE_TOPOLOGY=20`, `CL_DISPATCH=14`, `CL_DRAW_INSTANCED=12`, `CL_DRAW_INDEXED_INSTANCED=13`, `CL_EXECUTE_INDIRECT=59`, `CL_DISPATCH_MESH=79`.

### Bloque 2 — Aislamiento y restauración de estado host/emu
- `mh-emu::track` (`crates/mh-emu/src/track.rs`): `ClState` añade `compute_state_dirty` / `graphics_state_dirty` (init/reset en `new`/`full_reset`/`emu_upload_reset`/`on_cmd_close`). Marcado en todas las rutas de emulación (Tier-0, `AS + MS`, `FAST`, `FALLBACK`, `TopologyCache` hit/miss, compactor 3-pass, Barrier Fusion y `ExecuteIndirect`) y red de seguridad en `set_emu_active(true)` (marca ambos stages dirty). `on_cmd_set_root_signature` limpia el flag correspondiente y baja `emu_active` cuando ambos quedan `false` sin `pending_dispatches`.
- `mh-emu::engine` (`crates/mh-emu/src/engine.rs`): `restore_host_compute_state_if_dirty` / `restore_host_graphics_state_if_dirty` restauran PSO host, `host_cs_rs`/`host_gfx_rs` + bindings, index buffer host y topología; `prepare_new_compute_root_signature` / `prepare_new_graphics_root_signature` restauran sólo PSO/IB/topología antes de que el host fije una nueva RS; si no hay RS host explícitamente desvinculan con `Set*RootSignature(null)`; limpian flags/cachés y `emu_active` cuando corresponde.
- `mh-proxy` (`crates/mh-proxy/src/hooks.rs`): `SetComputeRootSignature` / `SetGraphicsRootSignature` → `maybe_flush_pending` + `prepare_new_*` + `on_cmd_set_root_signature` + forward; los 12 setters `SetComputeRoot*` / `SetGraphicsRoot*` → `maybe_flush_pending` + restore de la etapa **antes** de tracking y del reenvío; `SetPipelineState` (`!is_emu`) / `SetDescriptorHeaps` → restore de ambas etapas; `IASetPrimitiveTopology` / `IASetIndexBuffer` / `IASetVertexBuffers` → restore graphics; `Close` → restore de ambas antes de reenviar; `DrawInstanced` / `DrawIndexedInstanced` / `Dispatch` / `ExecuteIndirect` → `flush_emu_state_if_active` cuando hay emulación activa.
- Traza opt-in `MESH_HYBRID_TRACE_ROOTS=1`: eventos `roots_trace` en `capture.jsonl` (`restore_compute`, `restore_graphics`, `prepare_new_cs_rs`, `prepare_new_gfx_rs`, `host_cs_rs`, `host_gfx_rs`, `host_root_param`, etc.) con coste cero apagada (`OnceLock<bool>`). Camino caliente Tier-0 sin overhead; sin cambios de formato binario.

### Bloque 3 — Tests GPU Debug Layer y unitarios
- Nuevos tests GPU con Debug Layer (`infoqueue_errors=0 warnings=0`):
  - `crates/mh-warmer/tests/gpu_block3_root_sig_isolation_debug_layer.rs` (TOPO `auto`): RS de 8 parámetros + `compactor_rs` + `DispatchMesh` + `Set*Root*(4/5/7)` + `Dispatch`/`DrawInstanced`/`ExecuteIndirect` sin volver a llamar `Set*RootSignature` (patrón del crash Issue #1); RS de 61 DWORDs + variantes recortadas.
  - `crates/mh-warmer/tests/gpu_block3_root_sig_isolation_topo_off_debug_layer.rs` (TOPO `off`).
  - `crates/mh-warmer/tests/gpu_block3_common/` (helpers compartidos).
- Tests unitarios nuevos en `mh-emu` (restore/prepare/orden de llamadas y limpieza de flags) y `mh-proxy` (los 12 setters de root, RS compute/graphics, descriptor heaps/Close, topología/IB/dispatch/drawIndexed, trazas y estado de tracking).
- Total `cargo test --workspace`: **196 passed / 0 failed** (23 bloques result, 0 ignorados).

## Resultados del benchmark de 8 modos (`MESH_HYBRID_CAPTURE=0`, 100 % paridad píxeles)

### 1. `Standard` — 9×9 directo (`N=1000`, `warmup=200`, `repeats=5`, hash `0xc8ac65937b9d7649`)

| Config | GPU µs (min..max) | CPU µs | Δ GPU vs `MeshEmu` VS | Δ GPU vs C++ `FAST` |
|---|---:|---:|---:|---:|
| `MeshEmu 0.3.1-beta` VS-mode | 14.28 (13.64..22.34) | 1.41 | 0.00 % | +10.82 % |
| `MeshEmu 0.3.1-beta` FALLBACK | 14.29 (14.03..17.97) | 1.41 | +0.06 % | +10.89 % |
| `C++ local` `FAST` | 12.88 (12.35..13.23) | 0.34 | −9.76 % | 0.00 % |
| `C++ local` `FALLBACK` | 19.37 (19.28..23.24) | 0.91 | +35.63 % | +50.31 % |
| `Rust FALLBACK` (packed FP16) | 18.41 (18.12..19.01) | 0.55 | +28.93 % | +42.89 % |
| **`Rust Tier-0 Indexed (auto)`** | **11.09 (10.51..11.60)** | **0.40** | **−22.31 %** | **−13.90 %** |
| **`Rust Dynamic (topo_cache=off)`** | **12.62 (12.34..12.97)** | **0.57** | **−11.65 %** | **−2.09 %** |

### 2. `Large` — 27×30 directo (`N=1000`, `warmup=200`, `repeats=5`, hash `0x46d12c32f7bd7fad`)

| Config | GPU µs (min..max) | CPU µs | Δ GPU vs `MeshEmu` VS | Δ GPU vs C++ `FAST` |
|---|---:|---:|---:|---:|
| `MeshEmu 0.3.1-beta` VS-mode | 73.68 (70.59..87.49) | 1.44 | 0.00 % | +53.62 % |
| `MeshEmu 0.3.1-beta` FALLBACK | 151.35 (141.28..165.87) | 1.41 | +105.42 % | +215.56 % |
| `C++ local` `FAST` | 47.96 (47.05..49.52) | 0.34 | −34.90 % | 0.00 % |
| `C++ local` `FALLBACK` | 225.89 (210.61..232.13) | 0.91 | +206.58 % | +370.97 % |
| `Rust FALLBACK` (packed FP16) | 226.72 (222.57..234.67) | 0.55 | +207.71 % | +372.69 % |
| **`Rust Tier-0 Indexed (auto)`** | **47.81 (47.22..48.04)** | **0.41** | **−35.11 %** | **−0.32 %** |
| **`Rust Dynamic (topo_cache=off)`** | **64.28 (60.65..68.77)** | **0.82** | **−12.76 %** | **+34.01 %** |

### 3. `MultiDispatch` — 9×9 directo (`N=32`, `warmup=32`, `repeats=5`, hash `0xc8ac65937b9d7649`)

| Config | GPU µs (min..max) | CPU µs | Δ GPU vs `MeshEmu` VS | Δ GPU vs C++ `FAST` | Telemetría warmup |
|---|---:|---:|---:|---:|---|
| `MeshEmu 0.3.1-beta` VS-mode | 134.24 (134.23..159.07) | 1.43 | 0.00 % | +28.97 % | — |
| `C++ local` `FAST` | 104.09 (104.06..104.10) | 0.34 | −22.46 % | 0.00 % | `topo_cache=hit 31, miss 1` |
| **`Rust Tier-0 Indexed (auto)`** | **104.10 (104.06..104.33)** | **0.47** | **−22.46 %** | **+0.01 %** | `topo_cache=hit 31, miss 1` |
| **`Rust Dynamic (topo_cache=off, fusion=auto)`** | **127.93 (111.76..136.86)** | **0.35** | **−4.70 %** | **+22.91 %** | `fused=32, max_batch=32` |

### 4. `Indirect`, `IndirectLarge` y `AsMs`

| Modo | Config | GPU µs (min..max) | CPU µs | Δ GPU vs C++ | Validación de paridad |
|---|---|---|---:|---:|---|
| `Indirect` (9×9, hash `0xc8ac65937b9d7649`) | `C++ local` `FAST` | 20.84 (19.73..21.47) | 2.67 | 0.00 % | CPU `big_pixels_gt2 == 0`; directo `true` |
| `Indirect` (9×9) | `C++ local` `FALLBACK` | 20.33 (19.13..25.51) | 2.68 | −2.48 % | CPU `big_pixels_gt2 == 0`; directo `true` |
| `Indirect` (9×9) | `Rust rs_fallback` | 20.30 (14.41..22.50) | 1.98 | −2.61 % | CPU `big_pixels_gt2 == 0`; directo `true` |
| `Indirect` (9×9) | **`Rust rs_fast`** | **19.69 (17.97..50.30)** | **2.02** | **−5.55 %** | CPU `big_pixels_gt2 == 0`; directo `true` |
| `IndirectLarge` (27×30, hash `0x46d12c32f7bd7fad`) | `C++ local` `FAST` | 58.23 (57.35..59.72) | 2.69 | 0.00 % | CPU `big_pixels_gt2 == 0`; directo `true` |
| `IndirectLarge` (27×30) | `C++ local` `FALLBACK` | 144.80 (136.22..158.25) | 2.87 | +148.66 % | CPU `big_pixels_gt2 == 0`; directo `true` |
| `IndirectLarge` (27×30) | `Rust rs_fallback` | 145.48 (141.01..150.80) | 2.02 | +149.84 % | CPU `big_pixels_gt2 == 0`; directo `true` |
| `IndirectLarge` (27×30) | **`Rust rs_fast`** | **58.53 (57.93..60.32)** | **1.98** | **+0.51 %** | CPU `big_pixels_gt2 == 0`; directo `true` |
| `AsMs` (cull 49.11 %, hash `0x02441de45ad058c5`) | `C++ local` `AS+MS` | 53.96 (36.45..65.26) | 3.85 | 0.00 % | 25 976 / 51 044 píxeles cubiertos |
| `AsMs` (cull 49.11 %, hash `0x02441de45ad058c5`) | **`Rust rs_asms`** | **48.29 (47.89..60.26)** | **3.09** | **−10.51 %** | 25 976 / 51 044 píxeles cubiertos |

Referencias directas de sesión (`results.json` / `results_sanitized.json`):
- `Indirect`: `reference.direct_reference_hash=0xc8ac65937b9d7649`, `direct_reference_source=warmup_direct_same_session_gpu`, `local_direct_reference_source=Standard_rs_direct_same_run`, `local_direct_reference_match=true`.
- `IndirectLarge`: `reference.direct_reference_hash=0x46d12c32f7bd7fad`, `direct_reference_source=warmup_direct_same_session_gpu`, `local_direct_reference_source=Large_rs_direct_same_run`, `local_direct_reference_match=true`.

### 5. `ColdStart` (1 PSO) y `ColdStartHeavy` (16 PSOs)

| Suite | Config | `pso_med` (ms) | `rep1` (ms) | Δ vs `MeshEmu` cold | Δ vs C++ prewarmed | Sonda `rs_prewarmed` |
|---|---|---:|---:|---:|---:|---|
| `ColdStart` | `MeshEmu 0.3.1-beta` | 1.714 | 3.780 | 0.00 % | +144.50 % | — |
| | `C++ local` prewarmed | 0.701 | 0.701 | −59.10 % | 0.00 % | — |
| | `C++ local` cold | 1.186 | 4.941 | −30.84 % | +69.09 % | — |
| | `Rust rs_cold` | 2.372 | 3.838 | +38.36 % | +238.28 % | — |
| | **`Rust rs_prewarmed`** | **0.650** | **0.650** | **−62.10 %** | **−7.35 %** | `meta_hits=1/1, dxil_parses=0, lib_hits=2/2, pso_cache_hits=0, rej=0, ign=0` |
| `ColdStartHeavy` | `MeshEmu 0.3.1-beta` | 9.714 | 48.111 | 0.00 % | +157.66 % | — |
| | `C++ local` prewarmed | 3.770 | 3.549 | −61.19 % | 0.00 % | — |
| | `C++ local` cold | 13.774 | 93.706 | +41.79 % | +265.34 % | — |
| | `Rust rs_cold` | 12.889 | 59.298 | +32.68 % | +241.87 % | — |
| | **`Rust rs_prewarmed`** | **3.392** | **3.836** | **−65.08 %** | **−10.03 %** | `meta_hits=16/16, dxil_parses=0, lib_hits=32/32, pso_cache_hits=0, rej=0, ign=0` |

> Nota de varianza: en este host compartido se ejecutaron tres corridas completas de 8 modos (`final2`, `final3`, `final4`), todas con 0 ficheros `failed/` y 100 % de paridad de píxeles; se seleccionó la ejecución limpia de `2026-12-23T20:52:23Z` (`build/bench_v0107_final2/`). Los valores absolutos de `AsMs`/`Indirect` y de `ColdStart*` fluctúan con el reloj/estado compartido de la GPU (p. ej. `AsMs` `rs_asms`/`cpp_asms`: 48.29/53.96, 33.02/43.42 y 10.99/15.09 µs en las tres corridas; `ColdStartHeavy` `rs_prewarmed` mediana por corrida: 3.392 / 3.373 / 10.855 ms, mediana 3.392 ms; `cpp_prewarmed`: 3.770 / 3.704 / 7.746 ms, mediana 3.770 ms; `ColdStart` `rs_prewarmed`: 0.650 / 0.498 / 0.644 ms, mediana 0.644 ms). Por eso las comparaciones porcentuales se hacen dentro de la misma corrida. Los probes de `rs_prewarmed` confirman ruta cacheada pura: `meta_hits=1/1` y `16/16`, `dxil_parses=0`, `lib_hits=2/2` y `32/32`, `pso_cache_hits=0`, `rejected=0`, `ignored=0`.

> Nota de insumos C++: se ejecutó con `-CppRepoRoot build\verify_v0105\cpp_shim` (copia local fijada; su binario C++ actual es `4d6d210f...`, 1 595 392 B, exports=70, y su caché de layouts Hito 5B coincide con los insumos del harness); `cpp_prewarmed` obtiene `total_hits=10` (ColdStart) y `96` (ColdStartHeavy), `rejected=0`, y ningún fichero `failed/`.

## Muestras oficiales `D3D12MeshShaders` (4/4 OK, `exit=0`, `skipped=0`, `failed_files=0`)

- `MeshletRender`: `FAST=1743`
- `MeshletInstancing`: `FAST=583`
- `MeshletCull`: `FALLBACK=1722`
- `DynamicLOD`: `FALLBACK=579`

## Reproducción

```powershell
cargo build --release -p mh-warmer -p mh-proxy
powershell -NoProfile -ExecutionPolicy Bypass -File scripts\run_hito3_benchmark.ps1 `
  -CppRepoRoot build\verify_v0105\cpp_shim -OutDir build\bench_v0107_final2
```

(`-CppRepoRoot` debe apuntar al checkout C++ con binarios y caché Hito 5B coherentes con los insumos del harness; sin el parámetro se usa el checkout hermano `..\mesh-hybrid`, cuya caché `mh_prewarmed` tiene hashes de layout desalineados y provoca fallos `0x80070057` en `cpp_prewarmed`.)
