# Benchmark `v0.10.9` — `mesh-hybrid-rs` (Hito 6.9, hotfix Issue #1: 604 PSOs `E_INVALIDARG`, flicker multi-CL y CPU prep)

> Datos en bruto saneados: [`docs/benchmark_v0109_results.json`](benchmark_v0109_results.json)
> (`schema=mesh-hybrid-rs-bench-v0109`, `milestone="Hito 6.9"`, `version="0.10.9"`, sin rutas locales ni hostname).
> Script reproducible: [`scripts/run_hito3_benchmark.ps1`](../scripts/run_hito3_benchmark.ps1).
> Ejecución seleccionada: `2026-12-24T05:59:12Z` (`build/bench_v0109_final11/`). Host: Windows 10 (`10.0.19044`), **16 CPUs lógicos**,
> GPU **AMD Radeon (TM) Graphics** (`MeshShaderTier=0` real, `HighestShaderModel=0x67`),
> Agility SDK `1.618.3.0.20251110.1`, DXC `1.9.2602.17`. `MESH_HYBRID_CAPTURE=0` en repeticiones cronometradas; paridad de píxeles **100 %** (`big_pixels_gt2 = 0`).
> Los hashes de píxeles de `Indirect`/`IndirectLarge` se validan en cada ejecución contra la referencia CPU y contra el hash directo de la misma sesión/GPU (`reference.direct_reference_*` / `local_direct_reference_*`), sin hashes hardcodeados por GPU.

## Binarios auditados

| Artefacto | Tamaño | Exports | Imports prohibidos | SHA-256 |
|---|---:|---:|---:|---|
| `d3d12.dll` (Rust `v0.10.9`, LTO fat) | **1 444 864 B** (−10.1 % vs C++ local) | **70** (69 + `@99 NONAME`) | **0** | `bcd4e2421911cf44040386b4aceaef68f2778a414e5338d74da48c8d5473dc4d` |
| `d3d12.dll` (C++ local fijado) | 1 607 680 B | **70** | — | `57824f46f32ae69b01fb4f71326ac6266161c6f01e4a2a3dc990a202e38b1ffd` |
| `d3d12.dll` (`MeshEmu 0.3.1-beta`) | 576 000 B | — | — | `995091cfffae4d2260f15ed5da43fff132aa016311eb11ff3aa8af1e48142890` |
| `mesh_warmer.exe` (Rust `v0.10.9`, LTO fat) | **1 440 256 B** | `D3D12SDKPath` + `D3D12SDKVersion` | **0** | `57e94dbf599434ed8d549bad63eaac4e970606fc80139029e151f4aff10947d2` |
| `mesh_warmer.exe` (C++ local fijado) | 1 203 712 B | — | — | `fbde066fdd781c003f24e473ee2d6e33fd1d715e04c6436e060c40c3427f132c` |

## Análisis técnico de `v0.10.9` (3 bloques, Issue #1 + cierre de auditoría)

### Bloque 1 — 604 PSOs `E_INVALIDARG` (`0x80070057`) y root signature de 63 DWORDs
- Evidencia real con Debug Layer y los archivos del dump `build/issue1_v0108/mh_v0108_dump_2702_e49c/`: device con `D3D12_FEATURE_D3D12_OPTIONS3.BarycentricsSupported=false` (ruta GTX 1060/Pascal). Dos causas independientes:
  - **A (PS):** ambas PS declaran `SV_Barycentrics` (metadata `SFI0` bit `0x0002_0000`) pero no lo leen (`loadInput` ids 0..9, sin `attributeAtVertex`); el runtime rechaza `CreatePixelShader` en hardware sin barycentrics y `CreatePipelineState` devuelve `E_INVALIDARG`. Fix `mh-dxil::ps_sanitize` (`dxbc_requires_barycentrics` + `sanitize_ps_barycentrics_ll -> NotBarycentric/Used/Sanitized`): elimina la entrada de firma no usada y limpia el flag `0x0040_0000` de la metadata de propiedades (`PS1 17 942 -> 17 302 B`, `PS2 17 598 -> 16 990 B`). `mh-emu` consulta `CheckFeatureSupport(21)` una vez por device, ensambla/valida con DXC y cachea globalmente por `fast_hash64(ps)`; `SANITIZED_PS_AUX_MIX` entra en las claves de `pipeline_lib`/`pso_cache` sin cambiar la búsqueda de `meta_index`.
  - **B (root signature gfx):** el root sig real `d06d9ed625c42f20.orig.bin` tiene 17 params, 2 static samplers, `orig_flags=0xd1e` y coste **63 DW**; el intento 2 de `build_root_signature_variants` dropeaba los params MESH y `fast_vs` perdía b0 space0/SRVs. Fix `mh-emu::root_sig`: `gfx_cbv_shrink: Vec<(orig_idx, num_dwords)>` convierte `32BIT_CONSTANTS` de >2 DW del variant GFX a `D3D12_ROOT_PARAMETER_TYPE_CBV` (mismo reg/space, visibility remapeada, flags NONE), ordenados por ahorro; el caso real pasa `[(0, 20)]`, `gfx_flags=0xc01`, 63 -> 45+12 = **57 DW** conservando `gfx_param_map` completo. El motor sube `RootArg::Consts` a slots dedicados 256B-aligned del upload ring y bindea `SetGraphicsRootConstantBufferView` (nunca en `restore_host_*`).
- `host pipeline: refused (0x80070057) root_dwords=64/63` (282 líneas, 137 pares únicos, `root_dwords` 15..64) provienen de pipelines no-MESH del host VODKA, reenviados sin tocar por el proxy; no son un problema de presupuesto de root sig.
- Verificación real (`build/verify_v0109/real_dump_verify.log`): `PS1`/`PS2` × `gfx_fast`/`gfx_fallback` -> `hr=0x00000000`, **0 errores / 0 warnings** en `ID3D12InfoQueue`; `cs_fast`/`cs_fallback` -> `hr=0`, 0/0; `REAL_DUMP_VERIFY_RESULT=PASS`.

### Bloque 2 — Flicker (polígonos/triángulos negros gigantes con cámara fija)
- Causa: `v0.10.8` compartía un único `EmuDevice.scratch_state` global y offsets scratch entre CLs grabados en paralelo (8 hilos de grabación intercalados con ~4 900 `DispatchMesh`/frame); el orden de grabación ≠ orden de submission dejaba transiciones y rangos scratch incorrectos entre draws/CLs, y los primitivos residuales (`tail_fill` sólo rellenaba `[p, max)`) podían dibujarse con índices viejos.
- Fix: estado scratch por CL (`ClState.emu_scratch_state`, inicio y fin en `K_SCRATCH_READ` en toda secuencia emulada), registro de dueños por CL con `ScratchOwner { owner_cl, gen, kind, base, ranges, fence }`, generación de grabación `emu_scratch_gen` (incrementada en `on_cmd_reset`/`emu_upload_reset`) y retención de dueños antiguos hasta su propio fence (corrige el bloqueante B1 de auditoría); 32 slots FAST de 2 MiB en `[0, 64 MiB)` dentro del buffer fijo de 339 804 416 B, zona FALLBACK con allocator de intervalos O(N log N) y AS exclusivo entre CLs distintos (solape intra-CL permitido), tope de batch 32.
- `convert_ms`: `degenerate_fill` inicial de todos los primitivos por grupo en modos no compactados, relleno `[p, max)` en `SetMeshOutputCounts`, `emitIndices` ignora `prim >= actual_prims` (direct y compacted) y soporte `SV_CullPrimitive` (`storePrimitiveOutput` + epílogo degenerado `emu.cf_epi`).
- Tests GPU Debug Layer (`infoqueue_errors=0 warnings=0`): `gpu_v0109_scratch_reuse_debug_layer` (44 `DispatchMesh` con conteos variables/`p=0`, fusión off/on, slots >32), `gpu_v0109_parallel_cl_scratch_debug_layer` (2 CLs/2 hilos, orden normal e inverso, 0 solape scratch/upload), `gpu_v0109_as_and_non_as_same_cl_debug_layer` (40 draws AS+MS/FAST/LINE en un CL, `emulated=40 skipped=0`), `gpu_v0109_barycentrics_root_sig_debug_layer`.

### Bloque 3 — Muro de CPU (`prep_ms = 243-247 ms`, ~50 µs/draw)
- Evidencia `build/issue1_v0108/capture/capture.jsonl` (TOPO_CACHE=off): 1 211 089 `dispatch_mesh` (518 399 emulados / 692 690 omitidos), 774+395 fallos `driver_pso_failure` sobre 604 layouts, `TopologyCache` 4 970 miss / **0 hit** / 19 omitidos por enhanced barriers, `static_topo` rechaza el MS real por barrier/wave ops.
- Fix: dirty flags reales por etapa (`cl_stage_emu_flags`, Tier-0 Indexed/Tier-0 directo sin `compute_state_dirty`, dejan de tocar compute), diferimiento graphics/compute en los 12 setters `Set*Root*` de `mh-proxy`, caché TLS de `EmuClOps`/`ClState`/`EmuPso` con epoch, delta-binding de root args por `RootArg`, eliminación de allocs/hash en `evaluate_variant_selection` y allocator de intervalos O(N log N).
- Micro-benchmark 4 hilos / 4 CLs (5 000 draws/CL): delta-binding **20 032** llamadas driver / **0.435 µs/draw** vs full-rebind **180 000** / **0.539 µs/draw** (**−88.9 %** llamadas); proxy 20 000 draws en ~13.6 ms debug (**0.68 µs/draw**).

### Bloque 4 — Techos estrictos de VRAM y tests
- **Scratch buffer:** una única asignación fija con 32 slots = **339 804 416 B (324.06 MiB)** máximo; fallback `32 -> 16 -> 8 -> 1` slots, sin crecimiento adicional.
- **Upload ring:** máximo **32 bloques = 32 MiB** (4096 slots/bloque × 256 B), reciclaje por fence; los slots CBV dedicados 256B-aligned salen del mismo ring.
- **`TopologyCache`:** **64 MiB** por defecto (`DEFAULT_TOPO_CACHE_BYTES`), configurable por `MESH_HYBRID_TOPO_CACHE_MB` con tope duro `1..=2048 MiB`; presupuesto activo+pendiente y puerta estricta de admisión (`can_admit_batch`).
- `cargo test --workspace`: **254 passed / 0 failed** (32 bloques result, 0 ignorados), incluyendo `mh-dxil` (`ps_barycentrics`, `ms_cull`, `ms_prim_bound`), 92 tests unitarios `mh-emu`, 39 `mh-proxy`, 4 tests GPU Debug Layer `gpu_v0109_*` y resto sin regresiones.

## Resultados del benchmark de 8 modos (`MESH_HYBRID_CAPTURE=0`, 100 % paridad píxeles)

### 1. `Standard` — 9×9 directo (`N=1000`, `warmup=200`, `repeats=5`, hash `0xc8ac65937b9d7649`)

| Config | GPU µs (min..max) | CPU µs | Δ GPU vs `MeshEmu` VS | Δ GPU vs C++ `FAST` |
|---|---:|---:|---:|---:|
| `MeshEmu 0.3.1-beta` VS-mode | 18.59 (14.60..90.56) | 1.49 | 0.00 % | +40.14 % |
| `MeshEmu 0.3.1-beta` FALLBACK | 16.39 (14.09..34.60) | 1.46 | −11.81 % | +23.59 % |
| `C++ local` `FAST` | 13.27 (12.70..20.26) | 0.35 | −28.64 % | 0.00 % |
| `C++ local` `FALLBACK` | 21.54 (19.27..50.14) | 1.01 | +15.84 % | +62.34 % |
| `Rust FALLBACK` (packed FP16) | 19.10 (18.52..31.17) | 0.61 | +2.74 % | +43.98 % |
| **`Rust Tier-0 Indexed (auto)`** | **12.00 (10.73..13.43)** | **0.48** | **−35.47 %** | **−9.57 %** |
| **`Rust Dynamic (topo_cache=off)`** | **16.88 (12.69..73.78)** | **0.63** | **−9.20 %** | **+27.25 %** |

### 2. `Large` — 27×30 directo (`N=1000`, `warmup=200`, `repeats=5`, hash `0x46d12c32f7bd7fad`)

| Config | GPU µs (min..max) | CPU µs | Δ GPU vs `MeshEmu` VS | Δ GPU vs C++ `FAST` |
|---|---:|---:|---:|---:|
| `MeshEmu 0.3.1-beta` VS-mode | 74.30 (73.91..82.29) | 1.48 | 0.00 % | +50.32 % |
| `MeshEmu 0.3.1-beta` FALLBACK | 156.60 (146.48..169.31) | 1.46 | +110.76 % | +216.81 % |
| `C++ local` `FAST` | 49.43 (48.08..62.98) | 0.35 | −33.48 % | 0.00 % |
| `C++ local` `FALLBACK` | 210.98 (206.95..220.69) | 1.03 | +183.93 % | +326.81 % |
| `Rust FALLBACK` (packed FP16) | 197.50 (189.73..202.84) | 0.92 | +165.80 % | +299.55 % |
| **`Rust Tier-0 Indexed (auto)`** | **47.97 (47.00..49.82)** | **0.48** | **−35.45 %** | **−2.96 %** |
| **`Rust Dynamic (topo_cache=off)`** | **66.39 (62.71..68.76)** | **1.01** | **−10.65 %** | **+34.31 %** |

### 3. `MultiDispatch` — 9×9 directo (`N=32`, `warmup=32`, `repeats=5`, hash `0xc8ac65937b9d7649`)

| Config | GPU µs (min..max) | CPU µs | Δ GPU vs `MeshEmu` VS | Δ GPU vs C++ `FAST` | Telemetría warmup |
|---|---:|---:|---:|---:|---|
| `MeshEmu 0.3.1-beta` VS-mode | 134.25 (134.24..628.74) | 2.08 | 0.00 % | +28.98 % | — |
| `C++ local` `FAST` | 104.08 (104.07..104.34) | 0.42 | −22.47 % | 0.00 % | `topo_cache=hit 31, miss 1` |
| **`Rust Tier-0 Indexed (auto)`** | **104.09 (104.07..104.34)** | **0.53** | **−22.47 %** | **+0.01 %** | `topo_cache=hit 31, miss 1`, `emulated=32, skipped=0` |
| **`Rust Dynamic (topo_cache=off, fusion=auto)`** | **112.70 (56.81..127.50)** | **0.37** | **−16.05 %** | **+8.28 %** | `fused=32, max_fused_batch=32` |

### 4. `Indirect`, `IndirectLarge` y `AsMs`

| Modo | Config | GPU µs (min..max) | CPU µs | Δ GPU vs C++ | Validación de paridad |
|---|---|---|---:|---:|---|
| `Indirect` (9×9, hash `0xc8ac65937b9d7649`) | `C++ local` `FAST` | 22.50 (18.80..98.79) | 2.92 | 0.00 % | CPU `big_pixels_gt2 == 0`; directo `true` |
| `Indirect` (9×9) | `C++ local` `FALLBACK` | 20.80 (17.83..94.90) | 2.77 | −7.57 % | CPU `big_pixels_gt2 == 0`; directo `true` |
| `Indirect` (9×9) | **`Rust rs_fast`** | **20.26 (17.57..68.03)** | **2.08** | **−9.96 %** | CPU `big_pixels_gt2 == 0`; directo `true` |
| `Indirect` (9×9) | `Rust rs_fallback` | 19.37 (17.85..71.32) | 2.01 | −13.91 % | CPU `big_pixels_gt2 == 0`; directo `true` |
| `IndirectLarge` (27×30, hash `0x46d12c32f7bd7fad`) | `C++ local` `FAST` | 107.05 (58.43..136.52) | 2.91 | 0.00 % | CPU `big_pixels_gt2 == 0`; directo `true` |
| `IndirectLarge` (27×30) | `C++ local` `FALLBACK` | 164.76 (163.66..178.14) | 3.05 | +53.92 % | CPU `big_pixels_gt2 == 0`; directo `true` |
| `IndirectLarge` (27×30) | **`Rust rs_fast`** | **101.67 (82.94..142.49)** | **2.09** | **−5.02 %** | CPU `big_pixels_gt2 == 0`; directo `true` |
| `IndirectLarge` (27×30) | `Rust rs_fallback` | 159.17 (154.41..178.90) | 2.04 | +48.69 % | CPU `big_pixels_gt2 == 0`; directo `true` |
| `AsMs` (cull 49.11 %, hash `0x02441de45ad058c5`) | `C++ local` `AS+MS` | 113.26 (112.52..116.95) | 4.37 | 0.00 % | 25 976 / 51 044 píxeles cubiertos |
| `AsMs` (cull 49.11 %, hash `0x02441de45ad058c5`) | **`Rust rs_asms`** | **117.35 (113.68..118.33)** | **3.60** | **+3.61 %** | 25 976 / 51 044 píxeles cubiertos |

Referencias directas de sesión (`results.json` / `results_sanitized.json`):
- `Indirect`: `reference.direct_reference_hash=0xc8ac65937b9d7649`, `direct_reference_source=warmup_direct_same_session_gpu`, `local_direct_reference_source=Standard_rs_direct_same_run`, `local_direct_reference_match=true`.
- `IndirectLarge`: `reference.direct_reference_hash=0x46d12c32f7bd7fad`, `direct_reference_source=warmup_direct_same_session_gpu`, `local_direct_reference_source=Large_rs_direct_same_run`, `local_direct_reference_match=true`.

### 5. `ColdStart` (1 PSO) y `ColdStartHeavy` (16 PSOs)

| Suite | Config | `pso_med` (ms) | `rep1` (ms) | Δ vs `MeshEmu` cold | Δ vs C++ prewarmed | Sonda `rs_prewarmed` |
|---|---|---:|---:|---:|---:|---|
| `ColdStart` | `MeshEmu 0.3.1-beta` | 0.960 | 5.224 | 0.00 % | −24.55 % | — |
| | `C++ local` prewarmed | 1.272 | 1.619 | +32.54 % | 0.00 % | `total_hits=10`, `rejected=0` |
| | `C++ local` cold | 1.396 | 7.520 | +45.52 % | +9.79 % | — |
| | `Rust rs_cold` | 1.631 | 6.201 | +69.99 % | +28.25 % | — |
| | **`Rust rs_prewarmed`** | **0.851** | **0.776** | **−11.30 %** | **−33.08 %** | `meta_hits=1/1, dxil_parses=0, lib_hits=2/2, pso_cache_hits=0, rej=0, ign=0` |
| `ColdStartHeavy` | `MeshEmu 0.3.1-beta` | 11.923 | 53.856 | 0.00 % | +189.40 % | — |
| | `C++ local` prewarmed | 4.120 | 7.064 | −65.45 % | 0.00 % | `total_hits=96`, `rejected=0` |
| | `C++ local` cold | 26.131 | 101.592 | +119.17 % | +534.27 % | — |
| | `Rust rs_cold` | 24.458 | 78.140 | +105.13 % | +493.65 % | — |
| | **`Rust rs_prewarmed`** | **3.557** | **10.879** | **−70.17 %** | **−13.67 %** | `meta_hits=16/16, dxil_parses=0, lib_hits=32/32, pso_cache_hits=0, rej=0, ign=0` |

> Nota de varianza: se ejecutaron **doce corridas completas limpias** de 8 modos (`build/bench_v0109_final/` .. `final12/`, todas con 0 ficheros en `failed/` y 100 % de paridad de píxeles); se seleccionó la corrida limpia representativa de `2026-12-24T05:59:12Z` (`build/bench_v0109_final11/`). El host es compartido y sufrió picos de contención durante la sesión: en las doce corridas, `Standard` `rs_tier0_indexed` osciló 10.67–103.34 µs (mediana 19.52; `cpp_fast` 13.11–106.88, mediana 23.21), `Large` 46.71–126.64 µs (mediana 49.33; `cpp_fast` 47.31–118.61, mediana 49.00), `Indirect` `rs_fast` 14.45–64.53 µs (mediana 20.93; `cpp_fast` 15.18–60.08, mediana 23.62), `IndirectLarge` `rs_fast` 55.99–129.74 µs (mediana 61.03; `cpp_fast` 57.35–126.67, mediana 60.64), `MultiDispatch` `rs_tier0_indexed` 10.41–104.10 µs (mediana 104.09; la medición fue bimodal ~10.4/104.1 µs también en C++ `FAST`, 18.86–104.10, mediana 104.08), `AsMs` `rs_asms` 17.12–117.35 µs (mediana 45.72; `cpp_asms` 19.00–113.26, mediana 50.59), `ColdStart` `rs_prewarmed` 0.484–1.287 ms (mediana 0.554; `cpp_prewarmed` 0.514–1.328, mediana 0.663) y `ColdStartHeavy` `rs_prewarmed` 3.296–10.393 ms (mediana 3.682; `cpp_prewarmed` 3.588–8.783, mediana 4.085). Por eso las comparaciones porcentuales se hacen dentro de la misma corrida; en la corrida seleccionada `AsMs` quedó elevado (~113–117 µs) de forma simultánea en C++ y Rust. Los probes de `rs_prewarmed` confirman ruta cacheada pura: `meta_hits=1/1` y `16/16`, `dxil_parses=0`, `lib_hits=2/2` y `32/32`, `pso_cache_hits=0`, `rejected=0`, `ignored=0`.

> Nota de insumos C++: se ejecutó con `-CppRepoRoot build\verify_v0105\cpp_shim` (copia local fijada; su binario C++ actual es `57824f46...`, 1 607 680 B, exports=70, y su caché de layouts Hito 5B coincide con los insumos del harness); `cpp_prewarmed` obtiene `total_hits=10` (ColdStart) y `96` (ColdStartHeavy), `rejected=0`, y ningún fichero `failed/`.

## Muestras oficiales `D3D12MeshShaders` (4/4 OK, `exit=0`, `skipped=0`, `failed_files=0`, `psoFailed=0`, `err=0`, `warn=0`)

- `MeshletRender`: `dispatch=581`, `FAST=1743`
- `MeshletInstancing`: `dispatch=583`, `FAST=583`
- `MeshletCull`: `dispatch=1716`, `FALLBACK=1716`
- `DynamicLOD`: `dispatch=580`, `FALLBACK=580`

## Reproducción

```powershell
cargo build --release -p mh-warmer -p mh-proxy
powershell -NoProfile -ExecutionPolicy Bypass -File scripts\run_hito3_benchmark.ps1 `
  -CppRepoRoot build\verify_v0105\cpp_shim -OutDir build\bench_v0109_final11
```

(`-CppRepoRoot` debe apuntar al checkout C++ con binarios y caché Hito 5B coherentes con los insumos del harness; sin el parámetro se usa el checkout hermano `..\mesh-hybrid`, cuya caché `mh_prewarmed` tiene hashes de layout desalineados y provoca fallos `0x80070057` en `cpp_prewarmed`.)
