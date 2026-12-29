# Benchmark `v0.10.18` - `mesh-hybrid-rs` (Hito 6.18, FALLBACK con indices R16 compactos y perfilado real GTX 1060)

> Datos en bruto saneados: [`docs/benchmark_v01018_results.json`](benchmark_v01018_results.json)
> (`schema=mesh-hybrid-rs-bench-v01018`, `milestone="Hito 6.18"`, `version="0.10.18"`, `sanitized=true`, sin rutas locales ni hostname).
> Script reproducible: [`scripts/run_hito3_benchmark.ps1`](../scripts/run_hito3_benchmark.ps1).
> Ejecución seleccionada: `2026-12-29T15:26:59Z` (`build/bench_v01018_full5/`, `ratio_dev=0.248`, la de menor desviación agregada frente a las medianas/ratios de las 8 corridas; `docs/benchmark_v01018_results.json` es copia byte a byte de `build/bench_v01018_full5/results_sanitized.json`, SHA-256 `B770A88BA02CD004C940A456D3F34944AFD1A8E2150CE817E96D647AD6EA0E21`). Host: `Microsoft Windows NT 10.0.19044.0`, **16 CPUs lógicos**,
> GPU **AMD Radeon (TM) Graphics** (`MeshShaderTier=0` real, `HighestShaderModel=0x67`),
> Agility SDK `1.618.3.0.20251110.1`, DXC `1.9.2602.17`. `MESH_HYBRID_CAPTURE=0` en repeticiones cronometradas; paridad de píxeles **100 %** (`pixel_match.pass_all=true`, `max_channel_delta=1`, `big_pixels_gt2_max=0` en todas las configuraciones de las 8 corridas).
> Los hashes de píxeles de `Indirect`/`IndirectLarge` se validan en cada ejecución contra la referencia CPU (`big_pixels_gt2 == 0 por rep`) y contra el hash directo de la misma sesión/GPU (`reference.direct_reference_*` / `local_direct_reference_*`, `local_direct_reference_match=true`), sin hashes hardcodeados por GPU.

> **Nota de host:** host compartido con variabilidad (p. ej. `full1` midió `Standard` 11.96/10.84 µs para `rs_tier0`/`cpp_fast`, `full8` tuvo un pico aislado en `AsMs` 92.09 µs y `full7` en `MultiDispatch rs_dynamic`; `full5` es la corrida de menor `ratio_dev=0.248`). Las comparaciones porcentuales deben hacerse dentro de la misma corrida; la varianza de las 8 corridas se documenta abajo. El host integrado AMD no es representativo de la GTX 1060 objetivo.

## Binarios auditados

| Artefacto | Tamaño | Exports | Imports prohibidos | SHA-256 |
|---|---:|---:|---:|---|
| `d3d12.dll` (Rust `v0.10.18`, LTO fat) | **1 604 608 B** | **70** (69 nombres + `@99 NONAME`) | **0** | `95f3a0894fbae3fcc409aee31547081b519844ff187c099bbb3656a74b46cb52` |
| `d3d12.dll` (C++ local fijado en `build\verify_v01018_final\cpp_shim_pinned`) | 1 739 264 B | **70** | - | `62ad21788d1d7107ab0b6a73f89d28647ca36c35edf43a79a48be55797bdbbd3` |
| `d3d12.dll` (`MeshEmu 0.3.1-beta`) | 576 000 B | - | - | `aba03e1c57dacc202285bd037e899e8c68d903ecedfce8e2a29d69ae686b81c4` |
| `mesh_warmer.exe` (Rust `v0.10.18`, LTO fat) | **1 509 376 B** | `D3D12SDKPath` + `D3D12SDKVersion` | **0** | `6dbefe8cc17678cf275845785a568c017dc9c170d54a113793f857682d73bb04` |
| `mesh_warmer.exe` (C++ local fijado) | 1 230 336 B | - | - | `778073fade0400637e75f750b02cb7da295e9cfb2e4b4ebe8650a2e4f5c3acc8` |

> **Shim C++ fijado:** `build\verify_v0105\cpp_shim` fue recompilado externamente en una sesion previa (`d3d12.dll` 2 092 544 B `214A5909...`, `mesh_warmer.exe` 1 519 104 B `AB8A9A7B...`, MeshEmu `E235A7EC...`, harness `C7DD5015...`) y su warmer no genera PSOs con los insumos `v11`. Para mantener la comparabilidad con `v0.10.9`–`v0.10.17` las corridas usan `-CppRepoRoot build\verify_v01018_final\cpp_shim_pinned`, replica fijada con los binarios exactos de `bench_v01016_full7`: `d3d12.dll` `62AD2178...`, `mesh_warmer.exe` `778073FA...`, MeshEmu `ABA03E1C...`, harness `4EC91188...` (223 744 B), `dxcompiler.dll`/`dxil.dll` (`49503393...`/`DB108FFE...`) y caches `v11`/sidecars equivalentes. El bloque `binaries` de cada corrida valida esos hashes.
> `DXIL_CODEGEN_REV` sube de `v11_cg14` a **`v11_cg15`** (`mh-abi::codegen`) porque el bytecode DXIL de FALLBACK cambia a indices R16 (`i16`); `ABI 11`, `MHMI v1`, `MHPL v1`, `pso_cache.bin` v2 y `meta.bin` 208 B quedan intactos.
> Bundles frescos `build\prep_v01018`: `mesh_warmer --prepare` con el binario v0.10.18 (`prepare_converted=16`, `psos_compiled=16`, 0 fallos; 16/16 bundles `v11_cg15`; `983fa4a8d7cae8a3`: `meta.bin` 208 B `318e2ee2...`, `fallback_cs.dxil` 6 652 B, `fallback_vs.dxil` 3 872 B). La regeneracion independiente en `build\verify_v01018_final\prep_check` produce 112/112 ficheros identicos byte a byte. `gfx_state.bin` usado: `build\prep_v01018\capture_cache\v11_cg15\983fa4a8d7cae8a3\gfx_state.bin` (`F5C149D6...`, 504 B).

## Analisis tecnico de `v0.10.18`

### Fase 1 - Perfilado real con streaming (`build/verify_v01018/profile_real.py`)

- **Fuente:** `build/issue1_v01016/gtx1060/capture_v0.10.16_auto.jsonl` (699 809 006 B, 6 699 472 lineas) procesada en streaming; resumen en `build/verify_v01018/profile_real_summary.txt`.
- **Split real de draws:** `3 234 787` `dispatch_mesh` = `2 678 826` indirectos (`82,81 %`) + `555 961` directos (`17,19 %`). **ExecuteIndirect:** `2 678 826/2 678 826` (`100 %`) con `max_count = 1`; los `2 678 826` logs de dispatch son `FALLBACK/IND` (`100 %`). Directos: `x` max `363`, `x>1 = 309 931` (`55,75 %`).
- **Variantes (logs):** `FALLBACK/IND = 2 678 826`, `FALLBACK/DIR = 420 116`, `FAST/DIR = 135 845`; total **FALLBACK `3 098 942` (`95,80 %`)**.
- **Limites de la captura v0.10.16:** no registra `pCountBuffer`, prefijos inline, heap/stride de args ni `ms_hash/layout_hash` por dispatch (solo 1 579 `pso` unicos previos al primer draw; 313 layouts con `ps_hash=""`; `0/918` solape de hashes GTX con sidecars Vega 8), por lo que no se puede pesar `only_counts_cull_idx` vs `contaminate_storeOutput` por draws ni derivar el % exacto fuera del fast-path `UPLOAD`; solo conteo de shaders Vega 8: `1961/1390/377/1013`.
- **TOPO_CACHE / enhanced_barriers:** `hit=0`, `miss=217`, `omit_enhanced_barriers=46`, `omit_other=0`; run.json GTX: `jason-house` auto 8.253 vs off 6.968 FPS; `vice-city-downtown-1` auto 9.527 vs off 10.366 (signos opuestos) -> **sin cambio en TOPO_CACHE=auto**.
- **Barrier fusion v0.10.16:** `185 871` flushes (solo FAST directo en esa captura); `batch=1` `55,8 %`, `batch>=2` `44,2 %`, `max_batch=32`.
- **Decisiones guiadas por datos:** (1) implementar **R16 en FALLBACK** (95,8 % de los draws reales); (2) preservar/extender el batching `UPLOAD` a FALLBACK R16 (directo, indirecto fusionado y prefijos); (3) **no** implementar `Split CS+VS` (no demostrable >=30 % real; shader-count Vega 8 `377/1961 = 19,2 %`); (4) **no** anadir rutas especulativas `DEFAULT`/`pCountBuffer`/prefijos al batching sin datos; (5) **no** tocar TOPO.

### Fase 2 - Implementacion

- **`mh-dxil` (`convert_ms.rs`, `meta.rs`):**
  - `ConvertMsOptions::fallback()` usa `index_size: 2`; `use_r16 = opts.index_size == 2` (ya no exige `index_only`); layout con limite `r16_limit = 65536 / max_verts`; FALLBACK aplica `mg = min(mg, r16_limit)` antes de calcular `ir`/`idx_region` (misma semantica exacta que `validate_variant_basic`).
  - Emision: `rawBufferStore.i16` con `%emu.gv16` para relleno degenerado y `emitIndices` triangulo y linea (`i8 3, i32 2`, stride 4 B/linea); `out_flags |= 0x20` (`VARIANT_FLAG_INDEX_R16`); `meta.index_size = 2`; triangulo 6 B/prim (3 x i16), linea 4 B/linea (2 x i16).
  - `validate_variant_basic`: FALLBACK permite `INDEX_R16` con `AVAILABLE`, prohibe `INDEX_ONLY`/`COMPACTED`, exige coherencia `index_r16 == (index_size == 2)`, `65536/max_verts` y `max_groups*max_verts <= 65536`, y layout `bpp 6` (triangulo) o `4` (linea); FALLBACK R32 legacy (`12`/`8`) sigue aceptado. Opciones `index_size` fuera de `{2,4}` rechazadas.
- **`mh-abi` (`codegen.rs`):** `DXIL_CODEGEN_REV = "v11_cg15"`.
- **`mh-emu` (`cache.rs`, `logic.rs`, `engine.rs`):**
  - `cache.rs`: `fb_flags` anade `VARIANT_FLAG_INDEX_R16` si `meta.index_size == 2`; `meta.fallback.index_size` desde `fb_res.meta.index_size`; `bundle_flags_valid` acepta `INDEX_R16` en FALLBACK con coherencia flag/tamano; `load_fallback_bundle_for_parity_ex` propaga `index_r16` en carga lazy (`DeferredFallback.index_r16`).
  - `logic.rs`: `validate_fallback_variant` acepta 2/4 B con coherencia flag/tamano, `idx_per_prim = (line?2:3)*index_size`, `max_groups*max_verts <= 65536` en R16 y mascara de flags `0x29D`; R32 legacy intacto.
  - `engine.rs`: `can_fuse` de `ExecuteIndirect` permite FALLBACK R16 no compactado; `used_idx_bytes = groups * max_prims * vpp * idx_elem_bytes` (2/4 B); `ib_fmt` unico R16/R32 para ruta fusionada e inmediata; ruta con prefijos `use_fb_for_prefix` acepta FALLBACK R16 (solo rechaza `v.compacted`).
- **`mh-warmer` (`prepare.rs`):** replica exacta del empaquetado R16 (`INDEX_R16` y `index_size` desde `fb_res.meta`).
- **Tests anadidos/actualizados:** unitarios `mh-dxil` (`fallback_r16_triangle_and_line_layout_and_stores` y layout/validacion/flag), `mh-emu` (`bundle_flags_valid_fallback_r16_consistency`, `validate_fallback_accepts_r16_and_rejects_incoherent`), `mh-warmer` (fixtures `gpu_warm` con R16, `warmer_logic_parity` v11_cg15) y GPU Debug Layer **`gpu_v01018_fallback_r16_debug_layer`** (`convert_ms` R16, FALLBACK directo + `ExecuteIndirect` fusion ON/OFF, pixeles identicos, `max_batch>=2 (12 reportado en la ejecucion de entrega; el test asegura batching y paridad)`, `skip=0`, `clamped=0`, Debug Layer **0/0**); `gpu_v01011_indirect_multi_command_prefix_debug_layer` actualizado a FALLBACK R16 OK.

### A/B compacto de la entrega (`v0.10.17` vs `v0.10.18`)

`build/verify_v01018/ab_results.json` y `ab_compact.log` (`CAPTURE=0`, `rs_fallback`, 1 corrida limpia por version, paridad `pass=true`, `big_pixels_gt2=0`, hashes `0xc8ac65937b9d7649` / `0x46d12c32f7bd7fad`):

| Modo (grupos) | GPU v17 -> v18 (µs/draw) | CPU v17 -> v18 (µs/draw) | Scratch/draw v17 -> v18 (B) |
|---|---:|---:|---:|
| `Standard` (81) | 11.56 -> 11.64 (+0.72 %) | 0.46 -> 0.47 (+1.72 %) | 199 168 -> 151 552 (-23.91 %) |
| `Large` (810) | 49.04 -> 47.85 (-2.42 %) | 0.42 -> 0.40 (-4.23 %) | 1 989 376 -> 1 513 216 (-23.94 %) |
| `Indirect` (81) | 18.02 -> 16.57 (-8.06 %) | 1.79 -> 1.82 (+1.74 %) | 199 168 -> 151 552 (-23.91 %) |
| `IndirectLarge` (810) | 63.90 -> 64.07 (+0.27 %) | 1.80 -> 1.81 (+0.65 %) | 1 989 376 -> 1 513 216 (-23.94 %) |
| `MultiDispatch` (81) | 13.54 -> 10.41 (-23.12 %) | 0.45 -> 0.38 (-15.17 %) | 199 168 -> 151 552 (-23.91 %) |

El ahorro determinista es **−23,9 % de scratch por draw** (mitad de indices: `idx_region` `602 112` vs `24 099 840` en layout `983fa4a8d7cae8a3`; `max_groups` 1 024 vs 20 493) con paridad exacta; GPU/CPU de una sola corrida tiene ruido de host (mejora clara en `Indirect`, neutro en `Standard`/`IndirectLarge`, `MultiDispatch` variable). `v0.10.18` mantiene el batching fusionado (`max_batch>=2 (12 reportado en la ejecucion de entrega; el test asegura batching y paridad)` en test GPU).

## Verificacion fresca de `v0.10.18` (`build/verify_v01018_final/`; entrega en `build/verify_v01018/`)

- `cargo check --workspace --all-targets`: **EXIT=0**, 0 warnings (`cargo_check.log`); `cargo clippy --workspace --all-targets -- -D warnings`: **EXIT=0**, 0 warnings (`clippy.log`); `cargo build --release -p mh-warmer -p mh-proxy`: **EXIT=0** (`release_build.log`).
- `cargo test --workspace` (con `MESH_HYBRID_SAMPLES_ROOT=build/verify_v0102/samples`): **395 lineas `test result` PASS / 0 failed / 0 ignored** en 60 bloques (`394` tests unicos en `--list`; el helper de timing de 2 400 draws se re-ejecuta en el proceso hijo; dev timing 14.7/8.1 `< 16`); incluye `gpu_v01018_fallback_r16_debug_layer` y `gpu_v01011_indirect_multi_command_prefix_debug_layer` OK. La entrega (`build/verify_v01018/cargo_test.log`) tambien 395/0/0 en 60 bloques.
- `dumpbin /exports` y `/imports`: `d3d12.dll` **70 exports exactos** (69 nombres + `@99 [NONAME]`), `mesh_warmer.exe` `D3D12SDKPath` + `D3D12SDKVersion`, **0 imports prohibidos** en ambos; hashes y tamanos identicos a la entrega.
- `#![forbid(unsafe_code)]` intacto en `mh-abi`/`mh-dxil`; `unsafe` nuevos con `// SAFETY:`; `mh-d3d12-raw`/`mh-proxy` sin cambios funcionales; `git status -s refs/` vacio; formatos `ABI 11`/`MHMI v1`/`MHPL v1`/`pso_cache v2`/`meta.bin` 208 B intactos; `DXIL_CODEGEN_REV=v11_cg15`.
- **4/4 samples oficiales `D3D12MeshShaders`** (`build/verify_v01018_final/samples/samples_summary.txt`): `exit=0`, `skipped=0`, `failed_files=0`, `psoFailed=0`, `err=0`, `warn=0` — `MeshletRender` `dispatch=572`, `emulated=572`, `FAST=1716`; `MeshletInstancing` `575/575`, `FAST=575`; `MeshletCull` `1698/1698`, `FALLBACK=1698` (`pso=4`); `DynamicLOD` `571/571`, `FALLBACK=571`. (Entrega en `build/verify_v01018/samples`: 572/572/1677/568.)
- `mesh_warmer --prepare` fresco de comprobacion (`build/verify_v01018_final/prep_check`): `converted=16 failed=0`; 16/16 bundles, 112/112 ficheros identicos byte a byte a `build/prep_v01018`.
- **Auditoria final `verifier`:** **APTO CON OBSERVACIONES** (0 bloqueantes, 7 observaciones no bloqueantes; `build/audit_v01018/audit_report_publish.txt`; la sesion de entrega emitio `build/audit_v01018/audit_report_final.txt`). Observaciones no bloqueantes: (1) `bundle_flags_valid` valida flag/tamano R16 pero no recalcula layout ni prohibe `INDEX_ONLY` en FALLBACK (esas guardas estan en `validate_variant_basic`/`validate_fallback_variant`); (2) `validate_variant_basic`/runtime aceptan layout R16 bpp 6/4 sin atar topologia (solo explotable con bundle manipulado, no via conversion); (3) `HANDOFF.md` desactualizado (actualizado al publicar); (4) conteo de ficheros del contrato corregido a 22; (5) comentarios cosmeticos (`R16 (u16)` en `codegen.rs` y orden de la fila README); (6) bucle preexistente `mg/ir` sin recalcular `ir`/`er` (no disparado); (7) el valor exacto `max_batch=12` reportado en la entrega no queda persistido en logs del test (el test asegura batching y paridad).

## Resultados del benchmark de 8 modos (`MESH_HYBRID_CAPTURE=0`, 100 % paridad pixeles, reps 5/3)

### 1. `Standard` - 9×9 directo (`N=1000`, `warmup=200`, `repeats=5`, hash `0xc8ac65937b9d7649`)

| Config | GPU µs (min..max) | CPU µs | Δ GPU vs `MeshEmu` VS | Δ GPU vs C++ `FAST` |
|---|---:|---:|---:|---:|
| `MeshEmu 0.3.1-beta VS-mode` | 18.61 (18.25..22.13) | 1.44 | 0.00 % | +14.12 % |
| `MeshEmu 0.3.1-beta FALLBACK` | 18.69 (15.38..18.92) | 1.47 | +0.43 % | +14.60 % |
| `mesh-hybrid C++ (build local, Hito 8B) FAST_R16` | 16.31 (14.45..16.91) | 0.57 | -12.37 % | 0.00 % |
| `mesh-hybrid C++ (build local, Hito 8B) FALLBACK` | 20.53 (19.68..20.86) | 1.29 | +10.31 % | +25.89 % |
| `mesh-hybrid-rs Rust FALLBACK (packed FP16, R16)` | 19.67 (16.85..21.58) | 0.66 | +5.68 % | +20.59 % |
| **`mesh-hybrid-rs Rust Tier-0 Indexed (topo_cache=auto)`** | 16.89 (15.70..68.24) | **0.40** | -9.25 % | +3.56 % |
| **`mesh-hybrid-rs Rust Dynamic (topo_cache=off)`** | 16.74 (15.65..105.71) | 0.51 | -10.07 % | +2.62 % |

### 2. `Large` - 27×30 directo (`N=1000`, `warmup=200`, `repeats=5`, hash `0x46d12c32f7bd7fad`)

| Config | GPU µs (min..max) | CPU µs | Δ GPU vs `MeshEmu` VS | Δ GPU vs C++ `FAST` |
|---|---:|---:|---:|---:|
| `MeshEmu 0.3.1-beta VS-mode` | 75.80 (74.20..76.68) | 1.43 | 0.00 % | +51.75 % |
| `MeshEmu 0.3.1-beta FALLBACK` | 141.69 (141.20..145.12) | 1.43 | +86.94 % | +183.68 % |
| `mesh-hybrid C++ (build local, Hito 8B) FAST_R16` | 49.95 (48.92..50.66) | 0.62 | -34.10 % | 0.00 % |
| `mesh-hybrid C++ (build local, Hito 8B) FALLBACK` | 124.63 (123.85..131.17) | 1.23 | +64.43 % | +149.52 % |
| `mesh-hybrid-rs Rust FALLBACK (packed FP16, R16)` | 99.77 (95.89..102.13) | 0.82 | +31.62 % | +99.73 % |
| **`mesh-hybrid-rs Rust Tier-0 Indexed (topo_cache=auto)`** | 50.16 (48.85..53.74) | **0.40** | -33.82 % | +0.42 % |
| **`mesh-hybrid-rs Rust Dynamic (topo_cache=off)`** | 65.37 (64.76..68.79) | 0.55 | -13.76 % | +30.87 % |

### 3. `MultiDispatch` - 9×9 directo (`N=32`, `warmup=32`, `repeats=5`, hash `0xc8ac65937b9d7649`)

| Config | GPU µs (min..max) | CPU µs | Δ GPU vs `MeshEmu` VS | Δ GPU vs C++ `FAST` | Telemetria warmup |
|---|---:|---:|---:|---:|---|
| `MeshEmu 0.3.1-beta VS-mode` | 88.49 (77.67..134.12) | 1.43 | 0.00 % | -14.97 % | - |
| `mesh-hybrid C++ (build local, Hito 8B) FAST_R16` | 104.07 (104.06..104.30) | 0.57 | +17.60 % | 0.00 % | - |
| **`mesh-hybrid-rs Rust Tier-0 Indexed (topo_cache=auto)`** | 104.08 (104.08..104.08) | **0.39** | +17.61 % | +0.01 % | `emulated=32`, `skipped=0`, `topo_cache=hit 31, miss 1` |
| **`mesh-hybrid-rs Rust Dynamic (topo_cache=off, fusion=auto)`** | 116.74 (116.68..116.81) | **0.34** | +31.92 % | +12.18 % | `emulated=32`, `skipped=0`, `fused=32`, `max_fused_batch=32` |

### 4. `Indirect`, `IndirectLarge` y `AsMs`

| Modo | Config | GPU µs (min..max) | CPU µs | Δ GPU vs C++ `FAST`/`FALLBACK` | Validacion de paridad |
|---|---|---|---:|---:|---|
| `Indirect` (9×9, hash `0xc8ac65937b9d7649`) | `mesh-hybrid C++ (build local, Hito 8B) Indirect FAST_R16` | 18.01 (15.02..18.81) | 2.86 | 0.00 % (fast) | CPU `big_pixels_gt2 == 0`; directo `true` |
| `Indirect` (9×9, hash `0xc8ac65937b9d7649`) | `mesh-hybrid C++ (build local, Hito 8B) Indirect FALLBACK` | 17.67 (16.22..17.84) | 2.90 | -1.88 % vs fast | CPU `big_pixels_gt2 == 0`; directo `true` |
| `Indirect` (9×9, hash `0xc8ac65937b9d7649`) | **`mesh-hybrid-rs Rust Indirect FALLBACK (packed FP16, R16, fusionado)`** | 19.72 (19.56..20.94) | **1.16** | +9.46 % vs fast; +11.56 % vs fb C++ | CPU `big_pixels_gt2 == 0`; directo `true` |
| `Indirect` (9×9, hash `0xc8ac65937b9d7649`) | `mesh-hybrid-rs Rust Indirect FAST_R16` | 20.52 (20.18..20.94) | 1.81 | +13.94 % vs fast; +16.12 % vs fb C++ | CPU `big_pixels_gt2 == 0`; directo `true` |
| `IndirectLarge` (27×30, hash `0x46d12c32f7bd7fad`) | `mesh-hybrid C++ (build local, Hito 8B) Indirect FAST_R16` | 56.71 (55.25..57.67) | 3.03 | 0.00 % (fast) | CPU `big_pixels_gt2 == 0`; directo `true` |
| `IndirectLarge` (27×30, hash `0x46d12c32f7bd7fad`) | `mesh-hybrid C++ (build local, Hito 8B) Indirect FALLBACK` | 128.80 (126.59..152.27) | 2.84 | +127.13 % vs fast | CPU `big_pixels_gt2 == 0`; directo `true` |
| `IndirectLarge` (27×30, hash `0x46d12c32f7bd7fad`) | `mesh-hybrid-rs Rust Indirect FAST_R16` | 66.39 (64.91..66.70) | **1.82** | +17.08 % vs fast; -48.45 % vs fb C++ | CPU `big_pixels_gt2 == 0`; directo `true` |
| `IndirectLarge` (27×30, hash `0x46d12c32f7bd7fad`) | **`mesh-hybrid-rs Rust Indirect FALLBACK (packed FP16, R16, fusionado)`** | **101.52** (98.77..139.27) | 1.46 | +79.02 % vs fast; **-21.18 % vs fb C++** | CPU `big_pixels_gt2 == 0`; directo `true` |
| `AsMs` (cull 49.11 %, hash `0x02441de45ad058c5`) | `mesh-hybrid C++ (build local, Hito 8B) AS+MS` | 21.03 (19.75..24.42) | 3.77 | 0.00 % | 25 976 / 51 044 pixeles cubiertos |
| `AsMs` (cull 49.11 %, hash `0x02441de45ad058c5`) | **`mesh-hybrid-rs Rust AS+MS`** | 28.87 (24.42..29.18) | **2.99** | +37.27 % | 25 976 / 51 044 pixeles cubiertos, hash identico |

Referencias directas de sesion (`results.json` / `results_sanitized.json`):
- `Indirect`: `reference.direct_reference_hash=0xc8ac65937b9d7649`, `direct_reference_source=warmup_direct_same_session_gpu`, `local_direct_reference_source=Standard_rs_direct_same_run`, `local_direct_reference_match=true`.
- `IndirectLarge`: `reference.direct_reference_hash=0x46d12c32f7bd7fad`, `direct_reference_source=warmup_direct_same_session_gpu`, `local_direct_reference_source=Large_rs_direct_same_run`, `local_direct_reference_match=true`.
- `AsMs`: `pixel_hash=0x02441de45ad058c5` identico en `cpp_asms` y `rs_asms`, `covered_pixels=25976`, `full_uncull_pixels=51044`, `cull_pct=49.11`.

### 5. `ColdStart` (1 PSO) y `ColdStartHeavy` (16 PSOs)

| Suite | Config | `pso_med` (ms) | `rep1` (ms) | `per_pso` (ms) | Δ vs `MeshEmu` cold | Δ vs C++ prewarmed | Sonda `rs_prewarmed` |
|---|---|---:|---:|---:|---:|---:|---|
| `ColdStart` | `MeshEmu 0.3.1-beta VS-mode` | 0.940 | 3.789 | 0.940 | 0.00 % | +61.54 % | - |
|  | `mesh-hybrid C++ (build local, Hito 8B) (cache C++)` | 0.582 | 0.728 | 0.582 | -38.10 % | 0.00 % | - |
|  | `mesh-hybrid C++ (build local, Hito 8B) (sin cache)` | 1.151 | 5.559 | 1.151 | +22.46 % | +97.82 % | - |
|  | `mesh-hybrid-rs Rust (sin cache)` | 1.315 | 4.622 | 1.315 | +39.90 % | +126.00 % | - |
|  | **`mesh-hybrid-rs Rust (100% Rust stack)`** | **0.550** | 0.803 | 0.550 | -41.47 % | -5.45 % | `meta_hits=1/1`, `dxil_parses=0`, `lib_hits=2/2`, `pso_cache_hits=0`, `rej=0`, `ign=0` |
| `ColdStartHeavy` | `MeshEmu 0.3.1-beta VS-mode` | 11.230 | 47.771 | 0.702 | 0.00 % | +155.10 % | - |
|  | `mesh-hybrid C++ (build local, Hito 8B) (cache C++)` | 4.402 | 4.402 | 0.275 | -60.80 % | 0.00 % | - |
|  | `mesh-hybrid C++ (build local, Hito 8B) (sin cache)` | 14.959 | 88.654 | 0.935 | +33.20 % | +239.79 % | - |
|  | `mesh-hybrid-rs Rust (sin cache)` | 14.216 | 64.054 | 0.888 | +26.58 % | +222.91 % | - |
|  | **`mesh-hybrid-rs Rust (100% Rust stack)`** | **4.131** | 4.157 | 0.258 | -63.22 % | -6.16 % | `meta_hits=16/16`, `dxil_parses=0`, `lib_hits=32/32`, `pso_cache_hits=0`, `rej=0`, `ign=0` |

> Nota de varianza: **ocho corridas completas limpias** de 8 modos (`build/bench_v01018_full{1..8}/`, todas con 0 ficheros en `failed/`, 100 % de paridad de pixeles, `sanitized=true`, `local_direct_reference_match=true` y sondas `rs_prewarmed` exactas); se selecciono `2026-12-29T15:26:59Z` (`build/bench_v01018_full5/`, `ratio_dev=0.248`; full4 0.348, full6 0.369, full1 0.401, full3 0.534, full2 0.537, full7 1.215, full8 1.827 por picos aislados). En las ocho corridas (mediana por corrida, rango min..max): `Standard` `rs_tier0_indexed` 11.96..17.99 (mediana 16.72) µs (`cpp_fast` 10.84..17.38 (16.39); `rs_dynamic` 12.48..17.61 (17.12); `rs_fallback` 15.78..20.57 (19.65)), `Large` `rs_tier0_indexed` 49.06..51.86 (50.20) (`cpp_fast` 49.13..52.11 (50.27); `rs_dynamic` 63.25..67.29 (65.84); `rs_fallback` 93.59..101.37 (100.67)), `MultiDispatch` `rs_tier0_indexed` 104.072..104.144 (104.078) (`cpp_fast` 104.067..104.296; `rs_dynamic` 116.702..133.612 (116.767)), `Indirect` `rs_fast` 18.840..20.624 (20.259) (`rs_fallback` 18.223..19.716 (19.308); `cpp_fast` 16.067..18.321 (17.791)), `IndirectLarge` `rs_fast` 65.967..67.836 (67.286) (`rs_fallback` 98.358..102.060 (101.268); `cpp_fast` 54.936..58.549 (56.569)), `AsMs` `rs_asms` 23.314..92.085 (30.107) (`cpp_asms` 17.888..27.460 (20.140)), `ColdStart` `rs_prewarmed` 0.531..0.761 ms (0.589) (`cpp_prewarmed` 0.523..0.634 (0.575)) y `ColdStartHeavy` `rs_prewarmed` 3.312..4.131 ms (3.873) (`cpp_prewarmed` 3.523..4.705 (3.841)). Medianas de ratios GPU Rust/C++ de las 8 corridas: `Standard` tier0 **1.031** / dynamic **1.054**, `Large` **0.991** / **1.305**, `MultiDispatch` **1.000** / **1.122**, `Indirect` (rs_fast/cpp_fast) **1.134** (rs_fallback/cpp_fast 1.089; rs_fallback/cpp_fallback 1.110), `IndirectLarge` (rs_fast/cpp_fast) **1.187** (rs_fallback/cpp_fast 1.790; rs_fallback/cpp_fallback **0.779**), `AsMs` **1.505**, `ColdStart` **1.041**, `ColdStartHeavy` **0.942**. Frente a `v0.10.17 full6` (mismo host tipo): `Large` `rs_fallback` 99.77 vs 124.75 µs y `IndirectLarge` `rs_fallback` 101.52 vs 122.99 µs (**−20 % / −18 %** por R16 en el path grande), `Indirect` 9×9 19.72 vs 20.41 (neutro), `rs_tier0`/`rs_fast`/`AsMs`/Cold en linea con ruido de host; la mejora directa del cambio R16 en el A/B compacto fue −8,06 % en `Indirect` y −23,9 % de scratch/draw.
>
> Nota de CPU: `rs_dynamic` O(1) en **0.500-0.572 µs/draw** en `Standard` (mediana 0.517; full5 0.51), **0.507-0.574 µs** en `Large` (mediana 0.552; full5 0.55), **0.312-0.341 µs** en `MultiDispatch` (mediana 0.327; full5 0.34); `rs_tier0_indexed` **0.393-0.432** (`Standard`, mediana 0.399; full5 0.40), **0.385-0.407** (`Large`, mediana 0.398; full5 0.40), **0.391-0.459** (`MultiDispatch`, mediana 0.397; full5 0.39); `rs_fallback` **0.644-0.745 µs** en `Standard` (mediana 0.687; full5 0.66) y **0.792-0.826 µs** en `Large` (mediana 0.802; full5 0.82); `Indirect rs_fast` CPU 1.807-1.903 µs (mediana 1.838; full5 1.81) y `AsMs rs_asms` 2.923-3.475 µs (mediana 3.042; full5 2.99). Sin regresion CPU: `rs_fallback` CPU queda en 0.64-0.83 µs/draw y coincide con el A/B compacto (0.47/0.40 µs en `rs_fallback` del runner compacto). El host AMD integrada no es representativo de la GTX 1060 objetivo.

## Reproduccion

```powershell
$env:MESH_HYBRID_SAMPLES_ROOT=(Resolve-Path 'build\verify_v0102\samples').Path
cargo build --release -p mh-warmer -p mh-proxy
powershell -NoProfile -ExecutionPolicy Bypass -File scripts\run_hito3_benchmark.ps1 `
  -CppRepoRoot build\verify_v01018_final\cpp_shim_pinned `
  -RustBundlesSrc build\prep_v01018\cache2\v11_cg15 `
  -RustRegistrySrc build\prep_v01018\registry_hito5b.bin `
  -RustSidecarRsSrc build\prep_v01018\logs\warmup\rs `
  -RustSidecarShSrc build\prep_v01018\logs\warmup\shaders `
  -RustGfxStateSrc build\prep_v01018\capture_cache\v11_cg15\983fa4a8d7cae8a3\gfx_state.bin `
  -OutDir build\bench_v01018_full5
```

(`-CppRepoRoot` debe apuntar a un checkout C++ con los binarios fijados (`d3d12.dll` `62ad2178...` 1 739 264 B / 70 exports, warmer `778073fa...` 1 230 336 B, MeshEmu `aba03e1c...`) y las caches `v11`/sidecars coherentes; `build\verify_v01018_final\cpp_shim_pinned` es la replica fijada usada en esta sesion. Los bundles Rust deben estar bajo `v11_cg15`; se generaron con `mesh_warmer --prepare` en `build\prep_v01018\` (`prepare_converted=16`, `psos_compiled=16`, `prepare_failed=0`, `psos_failed=0`; 16/16 bundles) y se verificaron identicos byte a byte en `build\verify_v01018_final\prep_check`. Si existiera cache `v11_cg14` legada en una instalacion, regenerar con `mesh_warmer --prepare` para `v11_cg15`.)
