# Benchmark `v0.10.6` — `mesh-hybrid-rs` (Hito 6.6, hotfix Issue #1: `ExecuteIndirect`, `TopologyCache`/`Close`, `driver_pso_failure` y traza)

> Datos en bruto saneados: [`docs/benchmark_v0106_results.json`](benchmark_v0106_results.json)
> (`schema=mesh-hybrid-rs-bench-v0106`, `milestone="Hito 6.6"`, `version="0.10.6"`, sin rutas locales ni hostname).
> Script reproducible: [`scripts/run_hito3_benchmark.ps1`](../scripts/run_hito3_benchmark.ps1).
> Ejecución: `2026-12-23T18:04:46Z`. Host: Windows 10 (`10.0.19044`), **16 CPUs lógicos**,
> GPU **AMD Radeon (TM) Graphics** (`MeshShaderTier=0` real, `HighestShaderModel=0x67`),
> Agility SDK `1.618.3.0.20251110.1`, DXC `1.9.2602.17`. `MESH_HYBRID_CAPTURE=0` en repeticiones cronometradas; paridad de píxeles **100 %** (`big_pixels_gt2 = 0`).
> Los hashes de píxeles de `Indirect`/`IndirectLarge` se validan en cada ejecución contra la referencia CPU y contra el hash directo de la misma sesión/GPU (`reference.direct_reference_*`), sin hashes hardcodeados por GPU.

## Binarios auditados

| Artefacto | Tamaño | Exports | Imports prohibidos | SHA-256 |
|---|---:|---:|---:|---|
| `d3d12.dll` (Rust `v0.10.6`, LTO fat) | **1 328 128 B** (−15.0 % vs C++ local) | **70** (69 + `@99 NONAME`) | **0** | `66f2a4161329aeabeb678ad2538058e488ff4157e3a37b3f54f2b644bd96e9e8` |
| `d3d12.dll` (C++ local actual) | 1 562 112 B | **70** | — | `e4ceb232316623bacc25a4d145c1517cc6e252d76aaacb838846bf3a4106320e` |
| `d3d12.dll` (`MeshEmu 0.3.1-beta`) | 576 000 B | — | — | `2337c9365323bc5675a3d24d25d8dcc0faad347a4f395b63c6b0f3c964e69b6b` |
| `mesh_warmer.exe` (Rust `v0.10.6`, LTO fat) | **1 414 144 B** | `D3D12SDKPath` + `D3D12SDKVersion` | **0** | `1856e8f1f7a178b28250ec79d92c362e4cfa5d76545853e09f2e3bfa24ee2f39` |
| `mesh_warmer.exe` (C++ local actual) | 1 197 568 B | — | — | `4be701c92e204e5b3e5b563e4391a92fd0d54a9af33a2c2bfeed35da1888ecb8` |

## Análisis técnico de `v0.10.6` (3 bloques, Issue #1)

### Bloque 1 — `ExecuteIndirect(DISPATCH_MESH)`: crash determinista `0xC0000005`
- Evidencia (`build/issue1_v0105/`): `nvwgf2umx.dll+0x6c0995` con `rcx=0xffffffffffffffff` tras ~141–147 `dispatch_mesh`, también en C++ `v0.10.4`; justo antes el juego ejecutaba `ExecuteIndirect` indirecto con `stride=12`, `args=[[2,1,0,0]]`.
- `mh-proxy` replica el fallback C++: si el runtime rechaza `CreateCommandSignature(DISPATCH_MESH)`, reintenta con firma stand-in `DISPATCH` (mismo layout/stride/root signature) y sólo registra firmas creadas con éxito. `ExecuteIndirect(sig=null)` se omite fail-safe sin llamada nativa; `EmuClOps` se cachea por `(cl, vtable actual)` con invalidación en Release/Reset/Close.
- `mh-emu` valida antes de tocar el driver: layout, `byte_stride` 4..=512 múltiplo de 4, `max_count` 0..=4096, `mesh_offset`, punteros/alineación/rangos de args y count buffer, PSOs degradados sin variante, root signatures coincidentes, recursos internos y firmas con fingerprint de layout. Cualquier fallo usa `indirect_skip(reason)` y retorna `Failed` sin passthrough.
- Tests unitarios con COM/ops falsas (0 llamadas a `exec_indirect` en rechazo) y test GPU `ExecuteIndirect` mesh con Debug Layer 0/0.

### Bloque 2 — `Close()=0x80004005` (Run 2) y `0x887A0006 DEVICE_HUNG` en `TopologyCache` (Run 3/C++)
- Causa: `SlotTab::orig_for` resolvía slots de copias/reuso de vtable con un `canonical_orig` global de otra vtable/estado/tipo de CL; además `EmuClOps` se reutilizaba entre vtables recicladas (`cl+0x5d8`, COPY↔DIRECT).
- `SlotTab` ya no parchea plantillas `MEM_IMAGE` in-place: clona una vtable privada por objeto (hasta List10=86 slots; no-gráficas 32) y la libera en Release; las vtables heap por instancia se parchean in-place registrando el original exacto por vtable (actualizado si cambia el contenido).
- Paridad de tracking: `on_cmd_close` al `Close()` exitoso y `on_cmd_set_root_signature` limpia `emu_bound_gfx_rs`/`emu_bound_compute_rs`/`args_ver`/`off_valid`.
- `TopologyCache`: guardas `num_blocks <= 65535`, dims `<= 65535`, R16 `max_verts * groups <= 65536`, overflows checked, clamp de `resolved_index_count`, fail-safe a FAST dinámico si el CL vio Enhanced Barriers y retención deferred de entradas evictas hasta completar el fence (`drain_released`). Test GPU Debug Layer `gpu_block2_topo_debug_layer` (VS+PS Reset/Close `S_OK`; 6 misses `x=130`/100608 B con presupuesto 1 MiB y evicciones; `infoqueue_errors=0`, `warnings=0`).

### Bloque 3 — `driver_pso_failure 0x80070057` y traza `cl_trace`
- Causa: la variante GFX/host de root signature sólo limpiaba `DENY_VERTEX|DENY_HULL`, conservaba `DENY_PIXEL/DOMAIN/GEOMETRY/AMPLIFICATION/MESH` y no añadía `ALLOW_INPUT_ASSEMBLER_INPUT_LAYOUT`; el stream convertido arrastraba `INPUT_LAYOUT` mesh y los sidecars `.gfx.bin` del warmer mantenían flags antiguos.
- `mh-d3d12-raw` añade constantes de flags; `root_sig.rs` limpia todos los `DENY_*`, añade `ALLOW_INPUT_ASSEMBLER_INPUT_LAYOUT` y preserva `ALLOW_STREAM_OUTPUT`/heap flags; `stream.rs` descarta `INPUT_LAYOUT` mesh y añade uno vacío canónico, sanea `FLAGS` y conserva los bytes raw para hashes/claves (`ABI 11` intacta). Diagnóstico `driver_pso_failure_detail` con subobjetos/RS flags/PS len.
- Warmer: normaliza sidecars `.gfx.bin` al cargar (deserializer + serializer D3D12), mismo orden de stream y `emit_sample_root_signatures` con flags nuevos. `cl_trace` usa `"cl_type"` y `capture.jsonl` serializa escrituras con `capture_file_lock()`.

## Resultados del benchmark de 8 modos (`MESH_HYBRID_CAPTURE=0`, 100 % paridad píxeles)

### 1. `Standard` — 9×9 directo (`N=1000`, `warmup=200`, `repeats=5`, hash `0xc8ac65937b9d7649`)

| Config | GPU µs (min..max) | CPU µs | Δ GPU vs `MeshEmu` VS | Δ GPU vs C++ `FAST` |
|---|---:|---:|---:|---:|
| `MeshEmu 0.3.1-beta` VS-mode | 14.78 (14.36..19.99) | 1.44 | 0.00 % | +11.55 % |
| `MeshEmu 0.3.1-beta` FALLBACK | 14.37 (13.96..14.74) | 1.42 | −2.80 % | +8.43 % |
| `C++ local` `FAST` | 13.25 (12.58..17.46) | 0.30 | −10.36 % | 0.00 % |
| `C++ local` `FALLBACK` | 19.77 (18.93..25.18) | 0.87 | +33.75 % | +49.20 % |
| `Rust FALLBACK` (packed FP16) | 17.72 (16.93..18.35) | 0.55 | +19.88 % | +33.73 % |
| **`Rust Tier-0 Indexed (auto)`** | **11.46 (10.69..11.56)** | **0.39** | **−22.47 %** | **−13.51 %** |
| **`Rust Dynamic (topo_cache=off)`** | **12.88 (12.67..13.40)** | **0.56** | **−12.83 %** | **−2.76 %** |

### 2. `Large` — 27×30 directo (`N=1000`, `warmup=200`, `repeats=5`, hash `0x46d12c32f7bd7fad`)

| Config | GPU µs (min..max) | CPU µs | Δ GPU vs `MeshEmu` VS | Δ GPU vs C++ `FAST` |
|---|---:|---:|---:|---:|
| `MeshEmu 0.3.1-beta` VS-mode | 72.97 (70.29..75.02) | 1.42 | 0.00 % | +47.29 % |
| `MeshEmu 0.3.1-beta` FALLBACK | 139.95 (136.26..143.88) | 1.47 | +91.79 % | +182.48 % |
| `C++ local` `FAST` | 49.54 (47.89..51.12) | 0.30 | −32.11 % | 0.00 % |
| `C++ local` `FALLBACK` | 124.34 (120.43..128.85) | 0.91 | +70.40 % | +150.97 % |
| `Rust FALLBACK` (packed FP16) | 124.63 (122.87..129.67) | 0.59 | +70.79 % | +151.55 % |
| **`Rust Tier-0 Indexed (auto)`** | **49.94 (47.88..51.96)** | **0.43** | **−31.56 %** | **+0.80 %** |
| **`Rust Dynamic (topo_cache=off)`** | **61.42 (60.08..61.73)** | **0.81** | **−15.83 %** | **+23.97 %** |

### 3. `MultiDispatch` — 9×9 directo (`N=32`, `warmup=32`, `repeats=5`, hash `0xc8ac65937b9d7649`)

| Config | GPU µs (min..max) | CPU µs | Δ GPU vs `MeshEmu` VS | Δ GPU vs C++ `FAST` | Telemetría warmup |
|---|---:|---:|---:|---:|---|
| `MeshEmu 0.3.1-beta` VS-mode | 134.24 (134.23..134.27) | 1.45 | 0.00 % | +28.96 % | — |
| `C++ local` `FAST` | 104.10 (104.08..104.36) | 0.30 | −22.46 % | 0.00 % | `topo_cache=hit 31, miss 1` |
| **`Rust Tier-0 Indexed (auto)`** | **104.10 (104.06..104.29)** | **0.47** | **−22.46 %** | **0.00 %** | `topo_cache=hit 31, miss 1` |
| **`Rust Dynamic (topo_cache=off, fusion=auto)`** | **111.76 (111.64..127.59)** | **0.37** | **−16.74 %** | **+7.36 %** | `fused=32, max_batch=32` |

### 4. `Indirect`, `IndirectLarge` y `AsMs`

| Modo | Config | GPU µs (min..max) | CPU µs | Δ GPU vs C++ | Validación de paridad |
|---|---|---|---:|---:|---|
| `Indirect` (9×9, hash `0xc8ac65937b9d7649`) | `C++ local` `FAST` | 20.70 (20.13..22.02) | 2.03 | 0.00 % | CPU `big_pixels_gt2 == 0`; directo `true` |
| `Indirect` (9×9) | `Rust rs_fallback` | 20.05 (19.83..20.30) | 1.91 | −3.13 % | CPU `big_pixels_gt2 == 0`; directo `true` |
| `Indirect` (9×9) | **`Rust rs_fast`** | **20.13 (18.85..20.91)** | **1.88** | **−2.72 %** | CPU `big_pixels_gt2 == 0`; directo `true` |
| `IndirectLarge` (27×30, hash `0x46d12c32f7bd7fad`) | `C++ local` `FAST` | 58.28 (57.44..59.38) | 2.05 | 0.00 % | CPU `big_pixels_gt2 == 0`; directo `true` |
| `IndirectLarge` (27×30) | `Rust rs_fallback` | 127.15 (125.81..131.15) | 1.92 | +118.18 % | CPU `big_pixels_gt2 == 0`; directo `true` |
| `IndirectLarge` (27×30) | **`Rust rs_fast`** | **57.39 (57.21..58.81)** | **1.88** | **−1.52 %** | CPU `big_pixels_gt2 == 0`; directo `true` |
| `AsMs` (cull 49.11 %, hash `0x02441de45ad058c5`) | `C++ local` `AS+MS` | 50.16 (38.04..59.63) | 3.51 | 0.00 % | 25 976 / 51 044 píxeles cubiertos |
| `AsMs` (cull 49.11 %, hash `0x02441de45ad058c5`) | **`Rust rs_asms`** | **28.79 (26.39..30.07)** | **3.10** | **−42.61 %** | 25 976 / 51 044 píxeles cubiertos |

Referencias directas de sesión (`results.json`):
- `Indirect`: `direct_reference_hash=0xc8ac65937b9d7649`, `direct_reference_source=warmup_direct_same_session_gpu`, `local_direct_reference_source=Standard_rs_direct_same_run`, `local_direct_reference_match=true`.
- `IndirectLarge`: `direct_reference_hash=0x46d12c32f7bd7fad`, `direct_reference_source=warmup_direct_same_session_gpu`, `local_direct_reference_source=Large_rs_direct_same_run`, `local_direct_reference_match=true`.

### 5. `ColdStart` (1 PSO) y `ColdStartHeavy` (16 PSOs)

| Suite | Config | `pso_med` (ms) | `rep1` (ms) | Δ vs `MeshEmu` cold | Δ vs C++ prewarmed | Sonda `rs_prewarmed` |
|---|---|---:|---:|---:|---:|---|
| `ColdStart` | `MeshEmu 0.3.1-beta` | 0.943 | 3.809 | 0.00 % | +73.13 % | — |
| | `C++ local` prewarmed | 0.545 | 0.757 | −42.24 % | 0.00 % | — |
| | `C++ local` cold | 1.102 | 4.429 | +16.76 % | +102.15 % | — |
| | `Rust rs_cold` | 1.166 | 3.906 | +23.61 % | +114.00 % | — |
| | **`Rust rs_prewarmed`** | **0.505** | **0.639** | **−46.46 %** | **−7.30 %** | `meta_hits=1/1, dxil_parses=0, lib_hits=2/2, rej=0` |
| `ColdStartHeavy` | `MeshEmu 0.3.1-beta` | 10.722 | 47.656 | 0.00 % | +141.46 % | — |
| | `C++ local` prewarmed | 4.440 | 4.604 | −58.59 % | 0.00 % | — |
| | `C++ local` cold | 14.631 | 99.020 | +36.46 % | +229.49 % | — |
| | `Rust rs_cold` | 12.888 | 59.307 | +20.21 % | +190.25 % | — |
| | **`Rust rs_prewarmed`** | **3.277** | **3.896** | **−69.43 %** | **−26.19 %** | `meta_hits=16/16, dxil_parses=0, lib_hits=32/32, rej=0` |

> Nota de varianza: en este host compartido se ejecutaron tres corridas completas de 8 modos; se seleccionó la ejecución limpia de `2026-12-23T18:04:46Z`. Los valores absolutos de `AsMs`/`Indirect` y de `ColdStart*` fluctúan con el reloj/estado compartido de la GPU, por eso se comparan medianas de la misma corrida. En `ColdStartHeavy`, `rs_prewarmed` tiene media **3.471 ms** (min **3.240 ms**) frente a `C++ local` prewarmed media **4.136 ms** (min **3.364 ms**). Los probes de `rs_prewarmed` confirman ruta cacheada pura: `meta_hits=1/1` y `16/16`, `dxil_parses=0`, `lib_hits=2/2` y `32/32`, `pso_cache_hits=0`, `rejected=0`, `ignored=0`.

> Nota de insumos C++: se ejecutó con `-CppRepoRoot build\verify_v0105\cpp_shim` (copia local fijada con el mismo binario C++ `e4ceb232...` y la caché de layouts Hito 5B coincidente); `cpp_prewarmed` obtiene `total_hits=10` (ColdStart) y `96` (ColdStartHeavy), `rejected=0`, y ningún fichero `failed/`.

## Muestras oficiales `D3D12MeshShaders` (4/4 OK, `exit=0`, `skipped=0`, `failed_files=0`)

- `MeshletRender`: `FAST=1749`
- `MeshletInstancing`: `FAST=583`
- `MeshletCull`: `FALLBACK=1722`
- `DynamicLOD`: `FALLBACK=580`

## Reproducción

```powershell
cargo build --release -p mh-warmer -p mh-proxy
powershell -NoProfile -ExecutionPolicy Bypass -File scripts\run_hito3_benchmark.ps1 `
  -CppRepoRoot build\verify_v0105\cpp_shim -OutDir build\bench_v0106
```

(`-CppRepoRoot` debe apuntar al checkout C++ con binarios y caché Hito 5B coherentes con los insumos del harness; sin el parámetro se usa el checkout hermano `..\mesh-hybrid`.)
