# Benchmark `v0.10.15` - `mesh-hybrid-rs` (Hito 6.15, hotfix transparencias/parches negros: `vs_mode_blocker` en FAST)

> Datos en bruto saneados: [`docs/benchmark_v01015_results.json`](benchmark_v01015_results.json)
> (`schema=mesh-hybrid-rs-bench-v01015`, `milestone="Hito 6.15"`, `version="0.10.15"`, sin rutas locales ni hostname).
> Script reproducible: [`scripts/run_hito3_benchmark.ps1`](../scripts/run_hito3_benchmark.ps1).
> Ejecución seleccionada: `2026-12-28T02:03:06Z` (`build/bench_v01015_full7/`, `ratio_dev=0.808`, la de menor desviación agregada frente a las medianas/ratios de las 8 corridas). Host: `Microsoft Windows NT 10.0.19044.0`, **16 CPUs lógicos**,
> GPU **AMD Radeon (TM) Graphics** (`MeshShaderTier=0` real, `HighestShaderModel=0x67`),
> Agility SDK `1.618.3.0.20251110.1`, DXC `1.9.2602.17`. `MESH_HYBRID_CAPTURE=0` en repeticiones cronometradas; paridad de píxeles **100 %** (`big_pixels_gt2 = 0` en `warmup_capture`).
> Los hashes de píxeles de `Indirect`/`IndirectLarge` se validan en cada ejecución contra la referencia CPU y contra el hash directo de la misma sesión/GPU (`reference.direct_reference_*` / `local_direct_reference_*`), sin hashes hardcodeados por GPU.

## Binarios auditados

| Artefacto | Tamaño | Exports | Imports prohibidos | SHA-256 |
|---|---:|---:|---:|---|
| `d3d12.dll` (Rust `v0.10.15`, LTO fat) | **1 569 280 B** | **70** (69 nombres + `@99 NONAME`) | **0** | `99cc70c3f9cebeb6cdd67490b3d4f1a3eaa7816a7bf256617a29d323bce46063` |
| `d3d12.dll` (C++ local fijado en `build\verify_v0105\cpp_shim`) | 1 739 264 B | **70** | - | `62ad21788d1d7107ab0b6a73f89d28647ca36c35edf43a79a48be55797bdbbd3` |
| `d3d12.dll` (`MeshEmu 0.3.1-beta`) | 576 000 B | - | - | `aba03e1c57dacc202285bd037e899e8c68d903ecedfce8e2a29d69ae686b81c4` |
| `mesh_warmer.exe` (Rust `v0.10.15`, LTO fat) | **1 492 992 B** | `D3D12SDKPath` + `D3D12SDKVersion` | **0** | `255b89e6230fbfa14a7fe1f20bbbe408ebcabc03a602116924a815923f0bde77` |
| `mesh_warmer.exe` (C++ local fijado) | 1 230 336 B | - | - | `778073fade0400637e75f750b02cb7da295e9cfb2e4b4ebe8650a2e4f5c3acc8` |

> Insumos C++ fijados con `-CppRepoRoot build\verify_v0105\cpp_shim`: `d3d12.dll` `62ad2178...` (1 739 264 B, 70 exports) y `mesh_warmer.exe` `778073fa...` (1 230 336 B). Las cifras C++ corresponden a esos binarios exactos.
> `DXIL_CODEGEN_REV` sube de `v11_cg12` a **`v11_cg13`** (`mh-abi::codegen`): invalida bundles/metadata `v11_cg12` porque la selección FAST/FALLBACK cambia; `ABI 11`, `MHMI v1`, `MHPL v1`, `pso_cache.bin` v2 y `meta.bin` 208 B quedan intactos.

## Análisis técnico de `v0.10.15`

### Causa raíz - FAST construido sin `VsModeBlocker` (divergencia de la ref C++)

- **Evidencia forense (`build/issue1_v01014/vega8/`, captura de 2 sesiones equivalentes, `644 191` dispatch totales; sesión 1 `297 640`):** `0` `emulated=false`, `0` `scratch_alloc_failed`/`scratch_clamped`/`driver_pso_failure`, `0` `warn`/`error`; `12 752` líneas `pso` (`4 587` Z-prepass con `ps_hash=""`), `1 402` layouts únicos y `857` `ms_hash`; **3 787 `.dxil` reales** (`1 961` MS + `1 826` PS).
- **Escaneo de shaders reales:** `0` `PSG1`/`storePrimitiveOutput`/`SV_CullPrimitive`/`SV_PrimitiveID`; `730` MS y `1 035` PS con `nointerpolation` (paridad semántica completa en los `1 402` pares MS/PS); **`1 390/1 961` MS** usan wave/quad/barrier (`1 387` `vs_mode_blocker="barrier or wave/quad op"` + `3` groupshared). FAST se construyó para `1 029/1 402` pares y **`9 270/12 752` (72,7 %) líneas PSO** de la sesión 1 (Z-prepass `3 376/4 587`, 73,6 %).
- **Mecanismo del defecto:** `mh-emu::cache::convert_or_load_bundle` y `mh-warmer/src/prepare.rs` no llamaban a `vs_mode_blocker`, `counts_can_exceed_prims`, `check_linkage` ni a la cadena de reintentos de modo de la ref C++. `ConvertMsToVs` convertía el cuerpo MS (128 hilos de grupo con wave ops) en un VS por vértice: `WaveReadLaneFirst`/`WaveActiveBallot`/`WaveActiveOp`/`quadReadLaneAt` operaban sobre invocaciones de vértice (tids distintos/duplicados), corrompiendo atributos/UV/alpha/posición -> texturas transparentes/huecos dither en personajes/ropa y parches negros en asfalto en Vega 8 y GTX 1060.
- **Fix (`mh-emu/src/cache.rs`, `mh-warmer/src/prepare.rs`):** FAST sólo si `mh_dxil::vs_mode_blocker(&ms_ll)==Ok(None)`, `!counts_can_exceed_prims`, el VS FAST ensambla y (con PS) `mh_dxil::ir::check_linkage` no reporta problemas; reintentos R16 direct/compacted (`should_prefer_direct_r16_with_mode`) y R32 legacy reutilizando el VS validado; shaders bloqueados van a **FALLBACK** (CS con semántica de grupo/wave original + VS pull desde scratch). Tier-0 condicionado a FAST disponible. `FALLBACK` validado con DXC en `1 402/1 402` pares reales; en los `371` elegibles FAST, `R16C`/`R16D`/`R32` ensamblan `371/371` y `282/282` pares con PS enlazan.
- **Hardening `mh-dxil`:** `is_system_generated_ps_input` insensible a mayúsculas (`eq_ignore_ascii_case`); rechazo **fail-closed** de outputs per-primitive distintos de `SV_CullPrimitive` aunque el LL no contenga `@dx.op.storePrimitiveOutput`.
- **Tests de regresión añadidos:**
  - Unitarios `mh-dxil` (`system_generated_ps_inputs_match_case_insensitively` y fixture `MS_TRI` con firma per-primitive `TEXCOORD` sin `storePrimitiveOutput` rechazado en FALLBACK y FAST), `mh-emu` (`fast_gate_blocks_wave_and_groupshared_but_allows_plain_ms`) y `mh-warmer` (`prepare_fast_gates_block_wave_and_allow_plain_ms`).
  - GPU Debug Layer `0/0`: `gpu_v01015_wave_blocker_fallback_debug_layer` (reproduce el pre-fix `channel 0 got=5 expected=0` y verifica post-fix `[0,0,77]` exacto, `emulated=1`, `scratch_clamped=0`), `gpu_v01015_zprepass_attr_parity_debug_layer` (Z-prepass `PS==null` + `DEPTH_FUNC_EQUAL` vs color, `CullMode=BACK`, `nointerpolation`/`SV_IsFrontFace`/`SV_PrimitiveID`/alpha cutout FAST vs FALLBACK) y `gpu_v01015_indirect_fusion_recycle_debug_layer` (`ExecuteIndirect` multi-comando `max_count=2`, prefijo inline, `pCountBuffer`, reciclaje scratch, wave MS en FALLBACK, `BARRIER_FUSION` on/off pixel-equal).
- **Nota sobre el benchmark:** el MS sintético 9x9/27x30 no usa wave/quad/barrier; la telemetría de `warmup_capture` confirma `variant_fast_count=32`, `variant_fallback_count=0`, `emulated_dispatches=32`, `skipped_dispatches=0` en las 8 corridas (`MultiDispatch`), `topo_cache_hits=31`/`misses=1` (`rs_tier0_indexed`), `fused_dispatches=32` y `max_fused_batch=32` (`rs_dynamic`). El fix no degrada la ruta FAST de los shaders elegibles.

## Verificación de `v0.10.15` (`build/verify_v01015_final/`)

- `cargo check --workspace --all-targets`: EXIT=0, 0 warnings.
- `cargo test --workspace`: **370 passed / 0 failed / 0 ignored** (54 bloques; `mh-abi` 19, `mh-dxil` 69 unit + integración, `mh-emu` 141, `mh-proxy` 47, `mh-warmer` 5 unit + tests GPU `gpu_v01015_*` con Debug Layer `0/0`).
- `cargo clippy --workspace --all-targets -- -D warnings`: EXIT=0, 0 warnings.
- `cargo build --release -p mh-warmer -p mh-proxy`: EXIT=0.
- `dumpbin /exports` y `/imports`: `d3d12.dll` **70 exports exactos** (69 nombres + `@99 [NONAME]`), `mesh_warmer.exe` `D3D12SDKPath`+`D3D12SDKVersion`, **0 imports prohibidos** en ambos (sin `d3d12.dll`/`dxgi.dll`/`dxcompiler.dll`/`MSVCP140.dll`).
- `#![forbid(unsafe_code)]` intacto en `mh-abi`/`mh-dxil`; todo `unsafe` nuevo/alterado con `// SAFETY:`; `git status -s refs/` vacío; formatos `ABI 11`/`MHMI v1`/`MHPL v1`/`pso_cache v2`/`meta.bin` 208 B intactos.
- Auditoría final `verifier`: **APTO CON OBSERVACIONES** (0 bloqueantes; informe en `build/audit_v01015/audit_report_final.txt`). Observaciones no bloqueantes heredadas/añadidas: tests unitarios específicos de `counts`/`linkage`/retry no añadidos (cubiertos por DXC forense y tests GPU), divergencia intencional del matching case-insensitive de system PS inputs vs ref C++, falta de log del pre-fix guardado, y ventana teórica residual `ACTIVE_TOPO_ENTRIES` preexistente.

## Resultados del benchmark de 8 modos (`MESH_HYBRID_CAPTURE=0`, 100 % paridad píxeles)

### 1. `Standard` - 9×9 directo (`N=1000`, `warmup=200`, `repeats=5`, hash `0xc8ac65937b9d7649`)

| Config | GPU µs (min..max) | CPU µs | Δ GPU vs `MeshEmu` VS | Δ GPU vs C++ `FAST` |
|---|---:|---:|---:|---:|
| `MeshEmu 0.3.1-beta VS-mode` | 17.37 (16.64..20.25) | 1.45 | 0.00 % | +10.08 % |
| `MeshEmu 0.3.1-beta FALLBACK` | 17.35 (16.09..20.69) | 1.46 | -0.15 % | +9.91 % |
| `mesh-hybrid C++ (build local, Hito 8B) FAST_R16` | 15.78 (14.08..33.98) | 0.64 | -9.15 % | 0.00 % |
| `mesh-hybrid C++ (build local, Hito 8B) FALLBACK` | 18.95 (17.95..24.79) | 1.34 | +9.08 % | +20.07 % |
| `mesh-hybrid-rs Rust FALLBACK (packed FP16)` | 23.20 (19.81..30.49) | 0.67 | +33.55 % | +47.01 % |
| **`mesh-hybrid-rs Rust Tier-0 Indexed (topo_cache=auto)`** | 18.11 (13.12..32.19) | 0.40 | +4.24 % | +14.74 % |
| **`mesh-hybrid-rs Rust Dynamic (topo_cache=off)`** | 18.09 (15.36..24.48) | 0.50 | +4.11 % | +14.60 % |

### 2. `Large` - 27×30 directo (`N=1000`, `warmup=200`, `repeats=5`, hash `0x46d12c32f7bd7fad`)

| Config | GPU µs (min..max) | CPU µs | Δ GPU vs `MeshEmu` VS | Δ GPU vs C++ `FAST` |
|---|---:|---:|---:|---:|
| `MeshEmu 0.3.1-beta VS-mode` | 87.18 (85.83..91.03) | 1.44 | 0.00 % | +54.93 % |
| `MeshEmu 0.3.1-beta FALLBACK` | 153.87 (151.13..156.05) | 1.45 | +76.50 % | +173.44 % |
| `mesh-hybrid C++ (build local, Hito 8B) FAST_R16` | 56.27 (53.04..61.41) | 0.58 | -35.45 % | 0.00 % |
| `mesh-hybrid C++ (build local, Hito 8B) FALLBACK` | 136.13 (133.11..140.39) | 1.37 | +56.15 % | +141.91 % |
| `mesh-hybrid-rs Rust FALLBACK (packed FP16)` | 135.20 (133.24..140.32) | 0.75 | +55.08 % | +140.26 % |
| **`mesh-hybrid-rs Rust Tier-0 Indexed (topo_cache=auto)`** | 58.02 (54.01..58.95) | 0.40 | -33.45 % | +3.10 % |
| **`mesh-hybrid-rs Rust Dynamic (topo_cache=off)`** | 77.70 (74.67..84.76) | 0.53 | -10.88 % | +38.07 % |

### 3. `MultiDispatch` - 9×9 directo (`N=32`, `warmup=32`, `repeats=5`, hash `0xc8ac65937b9d7649`)

| Config | GPU µs (min..max) | CPU µs | Δ GPU vs `MeshEmu` VS | Δ GPU vs C++ `FAST` | Telemetría warmup |
|---|---:|---:|---:|---:|---|
| `MeshEmu 0.3.1-beta VS-mode` | 62.25 (44.70..223.66) | 1.41 | 0.00 % | -30.61 % | - |
| `mesh-hybrid C++ (build local, Hito 8B) FAST_R16` | 89.72 (52.06..104.08) | 0.58 | +44.12 % | 0.00 % | - |
| **`mesh-hybrid-rs Rust Tier-0 Indexed (topo_cache=auto)`** | 104.08 (104.08..104.20) | 0.42 | +67.20 % | +16.01 % | topo_cache=hit 31, miss 1, skipped=0 |
| **`mesh-hybrid-rs Rust Dynamic (topo_cache=off, fusion=auto)`** | 114.32 (96.44..114.42) | 0.28 | +83.65 % | +27.43 % | skipped=0, fused=32, max_fused_batch=32 |

### 4. `Indirect`, `IndirectLarge` y `AsMs`

| Modo | Config | GPU µs (min..max) | CPU µs | Δ GPU vs C++ | Validación de paridad |
|---|---|---|---:|---:|---|
| `Indirect` (9×9, hash `0xc8ac65937b9d7649`) | `mesh-hybrid C++ (build local, Hito 8B) Indirect FAST_R16` | 19.97 (16.13..20.51) | 2.94 | 0.00 % | CPU `big_pixels_gt2 == 0`; directo `true` |
| `Indirect` (9×9, hash `0xc8ac65937b9d7649`) | `mesh-hybrid C++ (build local, Hito 8B) Indirect FALLBACK` | 16.29 (15.29..20.31) | 2.93 | -18.41 % | CPU `big_pixels_gt2 == 0`; directo `true` |
| `Indirect` (9×9, hash `0xc8ac65937b9d7649`) | **`mesh-hybrid-rs Rust Indirect FAST_R16`** | 20.70 (17.31..23.73) | 1.92 | +3.69 % | CPU `big_pixels_gt2 == 0`; directo `true` |
| `Indirect` (9×9, hash `0xc8ac65937b9d7649`) | `mesh-hybrid-rs Rust Indirect FALLBACK (packed FP16)` | 19.71 (15.74..20.59) | 1.89 | -1.28 % | CPU `big_pixels_gt2 == 0`; directo `true` |
| `IndirectLarge` (27×30, hash `0x46d12c32f7bd7fad`) | `mesh-hybrid C++ (build local, Hito 8B) Indirect FAST_R16` | 65.65 (65.26..66.21) | 2.94 | 0.00 % | CPU `big_pixels_gt2 == 0`; directo `true` |
| `IndirectLarge` (27×30, hash `0x46d12c32f7bd7fad`) | `mesh-hybrid C++ (build local, Hito 8B) Indirect FALLBACK` | 140.81 (139.20..144.11) | 2.83 | +114.50 % | CPU `big_pixels_gt2 == 0`; directo `true` |
| `IndirectLarge` (27×30, hash `0x46d12c32f7bd7fad`) | **`mesh-hybrid-rs Rust Indirect FAST_R16`** | 76.28 (72.19..113.33) | 1.87 | +16.20 % | CPU `big_pixels_gt2 == 0`; directo `true` |
| `IndirectLarge` (27×30, hash `0x46d12c32f7bd7fad`) | `mesh-hybrid-rs Rust Indirect FALLBACK (packed FP16)` | 140.91 (140.70..172.58) | 1.90 | +114.65 % | CPU `big_pixels_gt2 == 0`; directo `true` |
| `AsMs` (cull 49.11 %, hash `0x02441de45ad058c5`) | `mesh-hybrid C++ (build local, Hito 8B) AS+MS` | 18.58 (18.27..20.14) | 4.00 | 0.00 % | 25976 / 51044 píxeles cubiertos |
| `AsMs` (cull 49.11 %, hash `0x02441de45ad058c5`) | **`mesh-hybrid-rs Rust AS+MS`** | 29.72 (27.72..30.21) | 2.98 | +59.91 % | 25976 / 51044 píxeles cubiertos |

Referencias directas de sesión (`results.json` / `results_sanitized.json`):
- `Indirect`: `reference.direct_reference_hash=0xc8ac65937b9d7649`, `direct_reference_source=warmup_direct_same_session_gpu`, `local_direct_reference_source=Standard_rs_direct_same_run`, `local_direct_reference_match=true`.
- `IndirectLarge`: `reference.direct_reference_hash=0x46d12c32f7bd7fad`, `direct_reference_source=warmup_direct_same_session_gpu`, `local_direct_reference_source=Large_rs_direct_same_run`, `local_direct_reference_match=true`.
- `AsMs`: `pixel_hash=0x02441de45ad058c5` idéntico en `cpp_asms` y `rs_asms`, `covered_pixels=25976`, `full_uncull_pixels=51044`, `cull_pct=49.11`.

### 5. `ColdStart` (1 PSO) y `ColdStartHeavy` (16 PSOs)

| Suite | Config | `pso_med` (ms) | `rep1` (ms) | `per_pso` (ms) | Δ vs `MeshEmu` cold | Δ vs C++ prewarmed | Sonda `rs_prewarmed` |
|---|---|---:|---:|---:|---:|---:|---|
| `ColdStart` | `MeshEmu 0.3.1-beta VS-mode` | 0.985 | 3.860 | 0.985 | 0.00 % | +71.16 % | - |
|  | `mesh-hybrid C++ (build local, Hito 8B) (cache C++)` | 0.576 | 0.946 | 0.576 | -41.57 % | 0.00 % | - |
|  | `mesh-hybrid C++ (build local, Hito 8B) (sin cache)` | 1.169 | 5.218 | 1.169 | +18.66 % | +103.09 % | - |
|  | `mesh-hybrid-rs Rust (sin cache)` | 1.348 | 4.423 | 1.348 | +36.87 % | +134.27 % | - |
|  | **`mesh-hybrid-rs Rust (100% Rust stack)`** | 0.570 | 0.756 | 0.570 | -42.09 % | -0.89 % | meta_hits=1/1, dxil_parses=0, lib_hits=2/2, pso_cache_hits=0, rej=0, ign=0 |
| `ColdStartHeavy` | `MeshEmu 0.3.1-beta VS-mode` | 10.114 | 60.731 | 0.632 | 0.00 % | +160.67 % | - |
|  | `mesh-hybrid C++ (build local, Hito 8B) (cache C++)` | 3.880 | 3.785 | 0.243 | -61.64 % | 0.00 % | - |
|  | `mesh-hybrid C++ (build local, Hito 8B) (sin cache)` | 14.678 | 114.081 | 0.917 | +45.12 % | +278.30 % | - |
|  | `mesh-hybrid-rs Rust (sin cache)` | 14.330 | 71.219 | 0.896 | +41.69 % | +269.34 % | - |
|  | **`mesh-hybrid-rs Rust (100% Rust stack)`** | 3.223 | 3.516 | 0.202 | -68.13 % | -16.92 % | meta_hits=16/16, dxil_parses=0, lib_hits=32/32, pso_cache_hits=0, rej=0, ign=0 |

> Nota de varianza: se ejecutaron **ocho corridas completas limpias** de 8 modos (`build/bench_v01015_full{1..8}/`, todas con 0 ficheros en `failed/`, 100 % de paridad de píxeles, `sanitized=true`, `local_direct_reference_match=true` y sondas `rs_prewarmed` exactas); se seleccionó la corrida `2026-12-28T02:03:06Z` (`build/bench_v01015_full7/`), la de menor desviación agregada frente a las medianas/ratios de las 8 corridas (`ratio_dev=0.808`; full5 `0.980`, full6 `0.852`, full8 `1.169`). En las ocho corridas: `Standard` `rs_tier0_indexed` 12.06..28.17 (mediana 18.28) µs (`cpp_fast` 14.02..23.63 (mediana 15.28); `rs_dynamic` 15.78..22.16 (mediana 19.29)), `Large` `rs_tier0_indexed` 54.28..58.83 (mediana 56.48) (`cpp_fast` 53.23..59.20 (mediana 57.88); `rs_dynamic` 70.47..77.70 (mediana 74.89)), `Indirect` `rs_fast` 16.93..20.70 (mediana 20.20) (`cpp_fast` 16.48..19.97 (mediana 19.08)), `IndirectLarge` `rs_fast` 72.90..78.39 (mediana 74.94) (`cpp_fast` 65.28..67.42 (mediana 66.00)), `MultiDispatch` `rs_tier0_indexed` 74.62..104.09 (mediana 104.08) (`cpp_fast` 52.09..104.10 (mediana 96.90); `rs_dynamic` 82.35..114.44 (mediana 114.32)), `AsMs` `rs_asms` 20.72..48.88 (mediana 23.54) (`cpp_asms` 18.15..51.92 (mediana 18.84)), `ColdStart` `rs_prewarmed` 0.570..0.653 ms (mediana 0.594) (`cpp_prewarmed` 0.539..0.629 (mediana 0.572)) y `ColdStartHeavy` `rs_prewarmed` 3.223..4.089 ms (mediana 3.580) (`cpp_prewarmed` 3.663..4.196 (mediana 4.017)). El host AMD integrada compartido mostró picos aislados en full6 (`Standard` 28.17/23.63 y `AsMs` 48.88/51.92 en Rust/C++) y `MultiDispatch` es bimodal (~52-104 µs) tanto en C++ `FAST` como en `rs_dynamic`; las comparaciones porcentuales se hacen dentro de la misma corrida y no deben cruzarse entre sesiones (en `v0.10.14 full8` `Standard` era 18.46/17.63 µs; en `v0.10.15 full7` 18.11/15.78 µs).
>
> Nota de CPU: `rs_dynamic` O(1) en **0.471-0.537 µs/draw** en `Standard` (mediana 0.497; full7 0.499), **0.476-0.535 µs** en `Large` (mediana 0.500; full7 0.530), **0.275-0.341 µs** en `MultiDispatch` (mediana 0.286; full7 0.281); `Large rs_fallback` **0.742-0.826 µs** (mediana 0.769; full7 0.754), sin regresión del path FALLBACK; `Indirect rs_fast` CPU 1.847-1.952 µs (mediana 1.876) y `AsMs rs_asms` 2.984-3.547 µs (mediana 3.050). En GPU, medianas de ratios Rust/C++ de las 8 corridas: `Standard` tier0 1.170 / dynamic 1.138, `Large` 0.985 / 1.298, `MultiDispatch` 1.080 / 1.186, `Indirect` 1.038, `IndirectLarge` 1.139, `AsMs` 1.175, `ColdStart` 1.044, `ColdStartHeavy` 0.914. El host AMD integrada no es representativo de la GTX 1060 objetivo.

## Muestras oficiales `D3D12MeshShaders` (4/4 OK, `exit=0`, `skipped=0`, `failed_files=0`, `psoFailed=0`, `err=0`, `warn=0`)

Con el binario final (`build/verify_v01015_final/samples/samples_summary.txt`):
- `MeshletRender`: `dispatch=575`, `emulated=575`, `FAST=1725`, `FALLBACK=0`
- `MeshletInstancing`: `dispatch=577`, `emulated=577`, `FAST=577`
- `MeshletCull`: `dispatch=1701`, `emulated=1701`, `FALLBACK=1701`
- `DynamicLOD`: `dispatch=575`, `emulated=575`, `FALLBACK=575`

(Los conteos varían ligeramente con la ventana de captura de ~10 s, siempre con `skipped=0`, `failed_files=0`, `err=0` y `warn=0`. En `build/verify_v01015/samples` fueron 573/577/1701/573. Previsión de blockers en CSOs oficiales: `MeshletRender`/`MeshletInstancing` MS sin blocker -> siguen FAST; `DynamicLOD` MS usa wave op -> bloqueado, ya era AS+MS FALLBACK; `MeshletCull` usa payload/AS -> FALLBACK.)

## Reproducción

```powershell
cargo build --release -p mh-warmer -p mh-proxy
powershell -NoProfile -ExecutionPolicy Bypass -File scripts\run_hito3_benchmark.ps1 `
  -CppRepoRoot build\verify_v0105\cpp_shim `
  -RustBundlesSrc build\prep_v01015\cache2\v11_cg13 `
  -RustRegistrySrc build\prep_v01015\registry_hito5b.bin `
  -RustSidecarRsSrc build\prep_v01015\logs\warmup\rs `
  -RustSidecarShSrc build\prep_v01015\logs\warmup\shaders `
  -RustGfxStateSrc build\prep_v01015\capture_cache\v11_cg13\983fa4a8d7cae8a3\gfx_state.bin `
  -OutDir build\bench_v01015_full7
```

(`-CppRepoRoot` debe apuntar al checkout C++ con binarios y caché coherentes con los insumos del harness; en esta sesión el binario C++ medido fue `62ad2178...`, 1 739 264 B, exports=70, y su warmer `778073fa...`, 1 230 336 B. Los bundles Rust deben estar bajo `v11_cg13`; en esta sesión se generaron con `mesh_warmer --prepare` en `build\prep_v01015\` y el harness sincroniza `artifact_crc32` del registro offline con los CRC regenerados. Si existiera `meta_index.bin`/`pipeline_lib.bin` legado de `v11_cg12` en una instalación, regenerarlo con `mesh_warmer` para `v11_cg13`.)
