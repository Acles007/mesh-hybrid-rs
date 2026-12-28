# Benchmark `v0.10.16` - `mesh-hybrid-rs` (Hito 6.16, hotfix `gfx_fallback` linkage y scratch FALLBACK sin livelock)

> Datos en bruto saneados: [`docs/benchmark_v01016_results.json`](benchmark_v01016_results.json)
> (`schema=mesh-hybrid-rs-bench-v01016`, `milestone="Hito 6.16"`, `version="0.10.16"`, `sanitized=true`, sin rutas locales ni hostname).
> Script reproducible: [`scripts/run_hito3_benchmark.ps1`](../scripts/run_hito3_benchmark.ps1).
> Ejecución seleccionada: `2026-12-28T04:53:10Z` (`build/bench_v01016_full7/`, `ratio_dev=0.398`, la de menor desviación agregada frente a las medianas/ratios de las 8 corridas). Host: `Microsoft Windows NT 10.0.19044.0`, **16 CPUs lógicos**,
> GPU **AMD Radeon (TM) Graphics** (`MeshShaderTier=0` real, `HighestShaderModel=0x67`),
> Agility SDK `1.618.3.0.20251110.1`, DXC `1.9.2602.17`. `MESH_HYBRID_CAPTURE=0` en repeticiones cronometradas; paridad de píxeles **100 %** (`pixel_match.pass_all=true`, `max_channel_delta=1`, `big_pixels_gt2_max=0` en todas las configuraciones de las 8 corridas).
> Los hashes de píxeles de `Indirect`/`IndirectLarge` se validan en cada ejecución contra la referencia CPU (`big_pixels_gt2 == 0 por rep`) y contra el hash directo de la misma sesión/GPU (`reference.direct_reference_*` / `local_direct_reference_*`, `local_direct_reference_match=true`), sin hashes hardcodeados por GPU.

## Binarios auditados

| Artefacto | Tamaño | Exports | Imports prohibidos | SHA-256 |
|---|---:|---:|---:|---|
| `d3d12.dll` (Rust `v0.10.16`, LTO fat) | **1 584 640 B** | **70** (69 nombres + `@99 NONAME`) | **0** | `aff95df91c9b422a2f2ae026f93563242b16e887f2cfe9d5a997be1c8c562c67` |
| `d3d12.dll` (C++ local fijado en `build\verify_v0105\cpp_shim`) | 1 739 264 B | **70** | - | `62ad21788d1d7107ab0b6a73f89d28647ca36c35edf43a79a48be55797bdbbd3` |
| `d3d12.dll` (`MeshEmu 0.3.1-beta`) | 576 000 B | - | - | `aba03e1c57dacc202285bd037e899e8c68d903ecedfce8e2a29d69ae686b81c4` |
| `mesh_warmer.exe` (Rust `v0.10.16`, LTO fat) | **1 507 328 B** | `D3D12SDKPath` + `D3D12SDKVersion` | **0** | `62b72aabbf0189d6b1036f5911c1de7d15089cee4550992ce4a17cc313d9096e` |
| `mesh_warmer.exe` (C++ local fijado) | 1 230 336 B | - | - | `778073fade0400637e75f750b02cb7da295e9cfb2e4b4ebe8650a2e4f5c3acc8` |

> Insumos C++ fijados con `-CppRepoRoot build\verify_v0105\cpp_shim`: `d3d12.dll` `62ad2178...` (1 739 264 B, 70 exports) y `mesh_warmer.exe` `778073fa...` (1 230 336 B). Las cifras C++ corresponden a esos binarios exactos.
> `DXIL_CODEGEN_REV` sube de `v11_cg13` a **`v11_cg14`** (`mh-abi::codegen`): invalida bundles/metadata `v11_cg13` porque el VS FALLBACK generado cambia (alineación de firma de salida a los registros del PS); `ABI 11`, `MHMI v1`, `MHPL v1`, `pso_cache.bin` v2 y `meta.bin` 208 B quedan intactos. Los 16 bundles del benchmark preparados en `build/prep_v01016/cache2/v11_cg14` son byte a byte iguales a sus equivalentes `v11_cg13` (`fallback_vs.dxil`, `meta.bin`, `fast_vs`, `fast_cs`, `tier0_vs`, `fallback_cs` 16/16 idénticos: la alineación fue no-op en esos layouts y el fix no altera la ruta FAST).

## Análisis técnico de `v0.10.16`

### Causa raíz 1 - `gfx_fallback` `E_INVALIDARG` (Debug Layer id=660)

- **Evidencia real (`build/issue1_v01015/vega8/capture_v01015.jsonl`):** `24 982` `dispatch_mesh` en 1 sesión (`emulated=false` `22 900`; `scratch_alloc_failed` `21 975`, PSO degradado/root signature `817`, `variant_none` `108`; `emulated=true` `2 082` = `1 970` FALLBACK + `112` FAST); `12 754` líneas `pso` (`1 404` layouts únicos, +2 respecto a v0.10.14), todos `ok=true` en conversión; `414` líneas `warn`, de las cuales **`173` `driver_pso_failure stage=gfx_fallback source=live hr=0x80070057 (E_INVALIDARG)`** + `173` `driver_pso_failure_detail` (`subobjs=[BLEND,SAMPLE_MASK,RASTERIZER,DEPTH_STENCIL,RT_FORMATS,DEPTH_STENCIL_FORMAT,SAMPLE_DESC,INPUT_LAYOUT,ROOT_SIGNATURE,PS,VS,PRIMITIVE_TOPOLOGY]`, `rs_flags=0xc01`, `orig_rs_flags=0xd1e`, `input_layout_elems=Some(0)`) + `68` `ExecuteIndirect(DISPATCH_MESH)` omitido (`65` por `scratch_alloc_failed` + `3` por PSO degradado). **`131` layouts únicos fallidos**, `0` con `ps_hash=""`.
- **Error exacto (arnés con D3D12 Debug Layer sobre pares reales):** `severity=ERROR id=660 desc=ID3D12Device::CreateGraphicsPipelineState: Vertex Shader - Pixel Shader linkage error: Signatures between stages are incompatible. Semantic 'TEXCOORD' is defined for mismatched hardware registers between the output stage and input stage.`
- **Mecanismo:** DXC empaqueta los outputs del VS generado por `gen_vs` en registros distintos de la firma de entrada ISG1 del PS original. Ejemplo: layout `5045379502ab87e2` (`ms=5a3c32fb452059c8`, `ps=8f4d902355b054a2`), el PS espera `TEXCOORD9` en `r6.w` (`start_row=6,start_col=3`) y `TEXCOORD4` en `r5`, mientras DXC emite `TEXCOORD9` en `r4.w` (backfill del hueco de `TEXCOORD1`). `mh_dxil::ir::check_linkage` solo comparaba `start_row/start_col` del VS FAST/MS, no la firma del VS FALLBACK compilado por DXC.
- **Alcance:** de los `1 093` pares MS/PS reales, **`165` pares tenían desajuste de registros/máscara (`207` elementos semánticos)**; `131` se crearon en vivo en `stage=gfx_fallback` y fallaron; los otros `34` (no bloqueados/deferred) eran latentes.
- **Fix (`mh-dxil/src/ir.rs` + `lib.rs`, `mh-emu/src/cache.rs`, `mh-warmer/src/prepare.rs`):**
  - `mh_dxil::align_vs_output_signature(vs_ll_raw, ps_inputs) -> Result<Option<String>, DxilError>`: empareja outputs del VS (`entry_info_of` -> `ei.sig[1]`) con `ps_inputs` por nombre case-insensitive + `sem_idx`; reescribe los campos 8/9 (`start_row` `i32`, `start_col` `i8`) de la metadata al registro del PS; fail-closed si `cols`/`rows` no coinciden; recoloca outputs extra del VS (`SV_ClipDistance`/`SV_CullDistance`) que solapen máscaras del PS a la primera fila libre tras `max_ps_row` (hasta 64); solo toca metadata de firma y preserva el resto byte a byte (incluido CRLF); `Ok(None)` si no hay cambios.
  - `mh-emu::cache::convert_or_load_bundle` y `mh-warmer::prepare::convert_and_write_bundle`: tras `compile_hlsl(fallback_vs)`, si hay `ps_inputs`, hacen `disassemble_dxbc_to_ll` -> `align_vs_output_signature` -> `assemble_and_validate`; el `fallback_vs.dxil` persistido, `vs_size` y `vs_crc32` usan el VS alineado.
  - **Validación:** `0` desajustes semánticos/registros en `1 093/1 093` pares tras el fix; Debug Layer `CreatePipelineState` **0 errores / 0 warnings** para los `131/131` layouts fallidos y `1 092/1 092` pares con PS real (PS clonado con la misma firma ISG1; falta 1 `.ps.dxil` en el volcado v0.10.14).

### Causa raíz 2 - `scratch_alloc_failed` masivo y freeze CPU 3 % / GPU 1 %

- **Geometría FALLBACK:** `idx_region` llega a `21 570 048 B` (14 043 grupos × 128 prims × 3 × 4) y el vertex scratch hasta `28 760 064 B` (14 043 × 128 × 16 B) = `50 330 112 B` ≤ `K_SCRATCH_CAP=48 MiB` por solo `1 536 B`: cada draw FALLBACK llena el arena de 48 MiB y **solo cabe en base 0**. El path indirecto reserva siempre `max_groups` (no las dims reales de GPU) -> `needed_bytes=21 570 048` por draw.
- **Mecanismo del freeze:** con 8 hilos grabando CLs en paralelo (aún sin `ExecuteCommandLists`), el owner `fence=0` del primer CL bloquea base 0 para todos los demás. `alloc_cl_scratch_item` entraba en `UNSUBMITTED_SCRATCH_WAIT_BUDGET_MS=4 ms` con `sleep(200 µs)` en bucle **manteniendo `record_mu` + `inner` globales**: `21 975` fallos × ~4 ms ≈ **88 s de espera serializada** -> “El programa no responde” sin CPU/GPU/disco. `0` `scratch_clamped` confirma que la geometría individual era factible y que el fallo era de exclusividad/espera entre CLs (`indirect` `19 161` + directo `2 814`; `needed_bytes` típicos `21 570 048` (7 596), `15 098 880` (1 877), `7 190 016` (1 777); `free_slots=765`/`max_run=765` en `18 230` fallos, bitmap FAST vacío).
- **Fix (`mh-emu/src/engine.rs`, `mh-emu/src/track.rs`):**
  - Eliminados los sleeps de owners unsubmitted (`UNSUBMITTED_SCRATCH_WAIT_BUDGET_MS`, `UNSUBMITTED_SCRATCH_YIELD_US`, `unsubmitted_wait_applicable` y el bucle `yield_now/sleep`). En `Occupied` solo se espera acotadamente (`wait_device_fence_at_least`) si hay `min_inflight_scratch_fence` de trabajo **submitted** (`scratch_occupied_wait_target(min_inflight, completed)`); con solo owners unsubmitted se registra diagnóstico y se devuelve `None` inmediato sin bloquear los locks globales.
  - **Invariante de serialización:** toda secuencia emulada empieza y termina en `K_SCRATCH_READ` (`EMU_SCRATCH_READ`) con transiciones explícitas `K_SCRATCH_READ -> UNORDERED_ACCESS/COPY_DEST` antes de escribir (CS) y `UNORDERED_ACCESS -> K_SCRATCH_READ` antes de leer (VS/IA); en una única queue (`multi_queue_disabled` fail-safe) las barreras en orden de submission serializan la reutilización de scratch entre CLs/batches. Por tanto solo los allocs del batch de fusión pendiente actual deben ser disjuntos.
  - `alloc_fallback_base`: obstáculos solo desde `existing` (batch pendiente actual + bases prohibidas) y owners `As` ajenos (la exclusividad AS entre CLs se conserva). `alloc_cl_scratch_item_attempt` (base FALLBACK cacheada en `emu_scratch_fallback_bases`) comprueba solo `As` ajeno (`scratch_alloc_conflicts_foreign_as`) además de `try_alloc_scratch_at_base(&pending_allocs)`; cada CL reutiliza inmediatamente su base (normalmente 0) entre draws/chunks secuenciales.
  - **FAST:** mantiene bitmap/aislamiento de slot-runs entre CLs, pero los helpers de conflicto ignoran owners legacy FALLBACK (`slot_len==0 && kind==Fallback`) de otros CLs; `has_legacy` sustituido por `has_foreign_fast_conflict_owner`.
  - `touch_scratch_owner`: para un owner FALLBACK reutilizado reemplaza `ranges`/`trash` por los del alloc actual (sin acumular historial de miles de draws). Owner FAST/AS sin cambios.
  - `track.rs`: `EMU_SCRATCH_READ` añade `PIXEL_SHADER_RESOURCE` -> `INDEX_BUFFER | PIXEL_SHADER_RESOURCE | NON_PIXEL_SHADER_RESOURCE | INDIRECT_ARGUMENT | COPY_SOURCE`; la transición `PS/VS -> CS` cubre ambos estados de shader (`PIXEL|NON_PIXEL -> UNORDERED_ACCESS`) con Debug Layer `0/0`.

### Gate `vs_mode_blocker` (desglose de `1 402` layouts v0.10.14 / `1 404` v0.10.15)

- **v0.10.14 (`1 402` layouts):** `371` layouts (`244` MS) FAST-elegibles (`371/371` ensamblan R16C/R16D/R32 y `282/282` con PS enlazan; `0` rechazos por `check_linkage`) y `1 031` a FALLBACK (`1 029` wave/quad: `1 018` solo wave, `11` wave+quad, `0` solo barrier; `2` groupshared); `0` por `counts_can_exceed_prims` y `0` por `check_linkage`.
- **v0.10.15 (`1 404` layouts, +2 wave-blocked):** los mismos `371` FAST-elegibles y `1 033` a FALLBACK (`1 031` wave/quad: `1 020` solo wave, `11` wave+quad, `0` solo barrier; `2` groupshared); **`0` por `counts_can_exceed_prims`** y **`0` por `check_linkage`**.
- Por líneas PSO (captura v0.10.14 `25 504` / v0.10.15 `12 754`): `27,1 %` FAST-elegible, `72,7 %` wave/quad (`71,9 %` wave puro + `0,8 %` wave+quad) y `0,2 %` groupshared. Los `1 390` MS con `waveReadLaneFirst`/ballot/op/quad tienen `wave_taint` no nulo -> mantenerlos en FALLBACK es obligatorio; el test GPU v0.10.15 demuestra que en FAST `WaveReadLaneFirst` devuelve valores incorrectos. No se expulsa a FALLBACK ningún shader seguro en FAST.

### Tests de regresión añadidos

- **`mh-dxil` unitarios (`align_vs_output_signature`, 6):** `align_matched_output_moves_to_ps_register`, `align_already_matching_returns_none`, `align_relocates_colliding_extra_and_keeps_free_extra`, `align_matches_name_case_insensitively`, `align_does_not_match_different_sem_idx`, `align_errors_on_component_width_mismatch` (CRLF preservado, fail-closed).
- **`mh-emu` unitarios (3 + helper):** `occupied_with_only_unsubmitted_owners_does_not_wait`, `alloc_cl_scratch_item_fails_fast_for_unsubmitted_only_occupancy` (con device COM fake de test, `elapsed < 3 ms`, diagnóstico registrado), `fallback_base_reuses_across_cls_and_replaces_owner_footprint` (reutilización cross-CL, segundo item del batch disjunto, rangos reemplazados no acumulados), `fast_conflict_helpers_ignore_legacy_fallback_but_keep_fast_and_as`. `mh-emu` queda en `144` tests PASS.
- **`gpu_v01016_fallback_pso_linkage_debug_layer`:** MS sintético wave-bloqueado + PS con layout in-order forzado (`TEXCOORD1 r4`, `TEXCOORD4 r5`, `TEXCOORD3 r6.xyz`, `TEXCOORD9 r6.w`, `TEXCOORD7 r7`); PSO creado con **Debug Layer `0/0`** alrededor de la creación (sin id=660), render `[55,77,99]` exacto, `emulated=true reason="none"`, `scratch_clamped=0`, Debug Layer `0/0` final.
- **`gpu_v01016_fallback_mass_draws_multi_cl_debug_layer`:** dos fases para `BARRIER_FUSION on/off`:
  1. **Debug Layer** (proceso principal): 8 hilos × 300 = `2 400` draws FALLBACK (mitad directos, mitad `ExecuteIndirect`), CLs cerrados y sin submitir hasta terminar todos; readback por draw (una ranura de 8×8 por draw) con **paridad exacta de los 2 400 draws**, `indirect_skip` delta `0`, `scratch_clamped=0`, `device_removed_reason=0`, Debug Layer `0/0`.
  2. **Throughput sin Debug Layer** (proceso hijo limpio, `d3d12_debug=false`, verificado sin `ID3D12InfoQueue`): 8 hilos × 300 draws, bucle cronometrado solo `SetGraphicsRoot32BitConstants` + dispatch/indirect, sin flush/copiado por draw; mediana de 3 pasadas. **Release: `fusion on 4.359 µs/draw` (muestras 4.359/4.053/4.417), `fusion off 4.825 µs/draw` (4.949/4.717/4.825) — `< 5.0 µs/draw`**; dev (binario sin optimizar, techo documentado 16 µs): medianas on `11.972`, off `8.299`; el bug previo de sleep era `4 000 µs/draw` fallido. El helper devuelve sin device cuando `MH_V01016_TIMING_RESULT` no está definido (normal `cargo test`).

## Verificación fresca de `v0.10.16` (`build/verify_v01016_final/`)

- `cargo check --workspace --all-targets`: **EXIT=0**, 0 warnings.
- `cargo test --workspace`: **382 tests únicos PASS (383 líneas `test result` en 57; 56 bloques de target), 0 failed / 0 ignored** — la línea 57 es la re-ejecución del helper `gpu_v01016_timing_phase_no_debug_layer_helper` en el proceso hijo del test de 2 400 draws; incluye 6 unitarios `mh-dxil`, 3+1 `mh-emu`, 2 tests GPU `gpu_v01016_*` con Debug Layer `0/0`; `mh-emu` 144, `mh-proxy` 47, `mh-dxil` 75 unit + integración DXC).
- `cargo clippy --workspace --all-targets -- -D warnings`: **EXIT=0, 0 warnings**.
- `cargo build --release -p mh-warmer -p mh-proxy`: **EXIT=0**.
- `dumpbin /exports` y `/imports` (`build/verify_v01016_final/dumpbin_*.txt`): `d3d12.dll` **70 exports exactos** (69 nombres + `@99 [NONAME]`, `[NONAME] stub_Ordinal99`), **0 imports prohibidos**; `mesh_warmer.exe` `D3D12SDKPath` + `D3D12SDKVersion`, **0 imports prohibidos** (sin `d3d12.dll`/`dxgi.dll`/`dxcompiler.dll`/`MSVCP140.dll`).
- `#![forbid(unsafe_code)]` intacto en `mh-abi`/`mh-dxil`; todo `unsafe` nuevo/movido con `// SAFETY:`; `mh-d3d12-raw`/`mh-proxy` sin cambios; `git status -s refs/` vacío; formatos `ABI 11`/`MHMI v1`/`MHPL v1`/`pso_cache v2`/`meta.bin` 208 B intactos.
- **4/4 samples oficiales `D3D12MeshShaders`** (`build/verify_v01016_final/samples/samples_summary.txt`, `build/verify_v01016_final/samples_console.log`): `exit=0`, `skipped=0`, `failed_files=0`, `psoFailed=0`, `err=0`, `warn=0` — `MeshletRender` `dispatch=570`, `emulated=570`, `FAST=1710`; `MeshletInstancing` `576/576`, `FAST=576`; `MeshletCull` `1686/1686`, `FALLBACK=1686` (`pso=4`); `DynamicLOD` `574/574`, `FALLBACK=574`. (La entrega previa en `build/verify_v01016/samples` dio 573/574/1692/569: los conteos varían ligeramente con la ventana de captura de ~10 s, siempre con `skipped=0`, `failed_files=0`, `err=0`, `warn=0`.)
- **Auditoría final `verifier`:** **APTO CON OBSERVACIONES** (0 bloqueantes, 9 observaciones no bloqueantes; informe `build/audit_v01016/audit_report_final.txt`, 468 líneas). Observaciones: (1) desglose del gate corregido a v0.10.15 (`1 404` layouts: `371` FAST + `1 033` FALLBACK = `1 031` wave/quad + `2` groupshared; v0.10.14 `1 402` = `371` + `1 031` = `1 029` wave/quad + `2` groupshared); (2) conteo real `382` tests únicos / `383` líneas `test result` (`56` bloques de target; la 57 es el helper de timing re-ejecutado en el hijo) y `finallogs/cargo_test.log` previo con `382`+`1 ignored` frente a `cargo_test_final.log` `383/0/0`; (3) `HANDOFF.md` pre-publicación (actualizado al cierre); (4) casos teóricos fuera del corpus real en `align_vs_output_signature` (entradas PS multi-fila no marcadas en `occupied`; outputs de sistema como `SV_Position` tratados como extra; en el corpus `22 929` entradas `PS_IN`, `0` multi-fila y `1 826/1 826` PS incluyen `SV_Position`); (5) sensibilidad de timings a carga del host compartido (release `< 5 µs/draw` con margen 4-13 %, dev 16 µs, guard Debug Layer `1 000 µs`, unitario `< 3 ms`); (6) `scratch_legacy_fallback_owner_count` sigue manteniéndose pero ya no se lee (limpieza futura); (7) `bundles_total=0` en `prepare_report.json` pese a `16/16` convertidos/PSOs; (8) logs de harness forense solo-resumen (`skip=312` = 311 filas sin PS + 1 `.ps.dxil` ausente; `ps_len` 5 018..130 705 B); (9) avisos CRLF de `git diff --check` en ficheros heredados.

## Resultados del benchmark de 8 modos (`MESH_HYBRID_CAPTURE=0`, 100 % paridad píxeles, reps 5/3)

### 1. `Standard` - 9×9 directo (`N=1000`, `warmup=200`, `repeats=5`, hash `0xc8ac65937b9d7649`)

| Config | GPU µs (min..max) | CPU µs | Δ GPU vs `MeshEmu` VS | Δ GPU vs C++ `FAST` |
|---|---:|---:|---:|---:|
| `MeshEmu 0.3.1-beta VS-mode` | 19.86 (15.98..20.31) | 1.44 | 0.00 % | +17.54 % |
| `MeshEmu 0.3.1-beta FALLBACK` | 19.79 (16.32..20.38) | 1.42 | -0.38 % | +17.10 % |
| `mesh-hybrid C++ (build local, Hito 8B) FAST_R16` | 16.90 (14.17..19.99) | 0.67 | -14.93 % | 0.00 % |
| `mesh-hybrid C++ (build local, Hito 8B) FALLBACK` | 22.02 (18.05..22.94) | 1.28 | +10.88 % | +30.33 % |
| `mesh-hybrid-rs Rust FALLBACK (packed FP16)` | 22.79 (18.66..23.07) | **0.69** | +14.75 % | +34.88 % |
| **`mesh-hybrid-rs Rust Tier-0 Indexed (topo_cache=auto)`** | 17.48 (13.20..19.54) | **0.42** | -12.02 % | +3.41 % |
| **`mesh-hybrid-rs Rust Dynamic (topo_cache=off)`** | 19.05 (15.25..19.68) | 0.53 | -4.07 % | +12.76 % |

### 2. `Large` - 27×30 directo (`N=1000`, `warmup=200`, `repeats=5`, hash `0x46d12c32f7bd7fad`)

| Config | GPU µs (min..max) | CPU µs | Δ GPU vs `MeshEmu` VS | Δ GPU vs C++ `FAST` |
|---|---:|---:|---:|---:|
| `MeshEmu 0.3.1-beta VS-mode` | 87.64 (84.20..90.50) | 1.51 | 0.00 % | +50.45 % |
| `MeshEmu 0.3.1-beta FALLBACK` | 150.19 (148.04..154.87) | 1.44 | +71.38 % | +157.83 % |
| `mesh-hybrid C++ (build local, Hito 8B) FAST_R16` | 58.25 (57.47..62.55) | 0.65 | -33.53 % | 0.00 % |
| `mesh-hybrid C++ (build local, Hito 8B) FALLBACK` | 132.79 (131.20..137.02) | 1.32 | +51.53 % | +127.97 % |
| `mesh-hybrid-rs Rust FALLBACK (packed FP16)` | 134.93 (133.48..136.16) | **0.86** | +53.96 % | +131.64 % |
| **`mesh-hybrid-rs Rust Tier-0 Indexed (topo_cache=auto)`** | 58.58 (53.52..69.94) | **0.43** | -33.16 % | +0.56 % |
| **`mesh-hybrid-rs Rust Dynamic (topo_cache=off)`** | 74.30 (73.30..75.79) | 0.55 | -15.21 % | +27.56 % |

### 3. `MultiDispatch` - 9×9 directo (`N=32`, `warmup=32`, `repeats=5`, hash `0xc8ac65937b9d7649`)

| Config | GPU µs (min..max) | CPU µs | Δ GPU vs `MeshEmu` VS | Δ GPU vs C++ `FAST` | Telemetría warmup |
|---|---:|---:|---:|---:|---|
| `MeshEmu 0.3.1-beta VS-mode` | 56.45 (44.77..57.93) | 1.41 | 0.00 % | -45.14 % | - |
| `mesh-hybrid C++ (build local, Hito 8B) FAST_R16` | 102.89 (52.33..104.41) | 0.57 | +82.28 % | 0.00 % | - |
| **`mesh-hybrid-rs Rust Tier-0 Indexed (topo_cache=auto)`** | 104.08 (104.08..104.36) | 0.49 | +84.39 % | +1.16 % | `emulated=32`, `skipped=0`, `topo_cache=hit 31, miss 1` |
| **`mesh-hybrid-rs Rust Dynamic (topo_cache=off, fusion=auto)`** | 116.88 (116.78..137.09) | **0.32** | +107.06 % | +13.59 % | `emulated=32`, `skipped=0`, `fused=32`, `max_fused_batch=32` |

### 4. `Indirect`, `IndirectLarge` y `AsMs`

| Modo | Config | GPU µs (min..max) | CPU µs | Δ GPU vs C++ `FAST`/`AS+MS` | Validación de paridad |
|---|---|---|---:|---:|---|
| `Indirect` (9×9, hash `0xc8ac65937b9d7649`) | `mesh-hybrid C++ (build local, Hito 8B) Indirect FAST_R16` | 19.73 (16.49..20.12) | 2.93 | 0.00 % | CPU `big_pixels_gt2 == 0`; directo `true` |
| `Indirect` (9×9, hash `0xc8ac65937b9d7649`) | `mesh-hybrid C++ (build local, Hito 8B) Indirect FALLBACK` | 16.48 (15.77..20.78) | 2.98 | -16.50 % | CPU `big_pixels_gt2 == 0`; directo `true` |
| `Indirect` (9×9, hash `0xc8ac65937b9d7649`) | **`mesh-hybrid-rs Rust Indirect FAST_R16`** | 22.90 (18.93..23.57) | **1.93** | +16.08 % | CPU `big_pixels_gt2 == 0`; directo `true` |
| `Indirect` (9×9, hash `0xc8ac65937b9d7649`) | `mesh-hybrid-rs Rust Indirect FALLBACK (packed FP16)` | 22.32 (18.75..23.76) | 1.96 | +13.13 % | CPU `big_pixels_gt2 == 0`; directo `true` |
| `IndirectLarge` (27×30, hash `0x46d12c32f7bd7fad`) | `mesh-hybrid C++ (build local, Hito 8B) Indirect FAST_R16` | 65.47 (64.82..65.93) | 2.96 | 0.00 % | CPU `big_pixels_gt2 == 0`; directo `true` |
| `IndirectLarge` (27×30, hash `0x46d12c32f7bd7fad`) | `mesh-hybrid C++ (build local, Hito 8B) Indirect FALLBACK` | 142.21 (140.50..146.07) | 2.89 | +117.23 % | CPU `big_pixels_gt2 == 0`; directo `true` |
| `IndirectLarge` (27×30, hash `0x46d12c32f7bd7fad`) | **`mesh-hybrid-rs Rust Indirect FAST_R16`** | 77.98 (75.72..79.47) | **1.90** | +19.11 % | CPU `big_pixels_gt2 == 0`; directo `true` |
| `IndirectLarge` (27×30, hash `0x46d12c32f7bd7fad`) | `mesh-hybrid-rs Rust Indirect FALLBACK (packed FP16)` | 144.64 (142.67..145.17) | 1.98 | +120.94 % | CPU `big_pixels_gt2 == 0`; directo `true` |
| `AsMs` (cull 49.11 %, hash `0x02441de45ad058c5`) | `mesh-hybrid C++ (build local, Hito 8B) AS+MS` | 20.02 (19.45..25.60) | 4.14 | 0.00 % | 25 976 / 51 044 píxeles cubiertos |
| `AsMs` (cull 49.11 %, hash `0x02441de45ad058c5`) | **`mesh-hybrid-rs Rust AS+MS`** | 31.55 (22.60..31.80) | **3.13** | +57.58 % | 25 976 / 51 044 píxeles cubiertos, hash idéntico |

Referencias directas de sesión (`results.json` / `results_sanitized.json`):
- `Indirect`: `reference.direct_reference_hash=0xc8ac65937b9d7649`, `direct_reference_source=warmup_direct_same_session_gpu`, `local_direct_reference_source=Standard_rs_direct_same_run`, `local_direct_reference_match=true`.
- `IndirectLarge`: `reference.direct_reference_hash=0x46d12c32f7bd7fad`, `direct_reference_source=warmup_direct_same_session_gpu`, `local_direct_reference_source=Large_rs_direct_same_run`, `local_direct_reference_match=true`.
- `AsMs`: `pixel_hash=0x02441de45ad058c5` idéntico en `cpp_asms` y `rs_asms`, `covered_pixels=25976`, `full_uncull_pixels=51044`, `cull_pct=49.11`.

### 5. `ColdStart` (1 PSO) y `ColdStartHeavy` (16 PSOs)

| Suite | Config | `pso_med` (ms) | `rep1` (ms) | `per_pso` (ms) | Δ vs `MeshEmu` cold | Δ vs C++ prewarmed | Sonda `rs_prewarmed` |
|---|---|---:|---:|---:|---:|---:|---|
| `ColdStart` | `MeshEmu 0.3.1-beta VS-mode` | 1.000 | 3.687 | 1.000 | 0.00 % | +56.42 % | - |
|  | `mesh-hybrid C++ (build local, Hito 8B) (cache C++)` | 0.639 | 0.716 | 0.639 | -36.07 % | 0.00 % | - |
|  | `mesh-hybrid C++ (build local, Hito 8B) (sin cache)` | 1.288 | 4.774 | 1.288 | +28.84 % | +101.53 % | - |
|  | `mesh-hybrid-rs Rust (sin cache)` | 1.441 | 4.854 | 1.441 | +44.17 % | +125.51 % | - |
|  | **`mesh-hybrid-rs Rust (100% Rust stack)`** | **0.571** | 0.797 | 0.571 | -42.85 % | -10.61 % | `meta_hits=1/1`, `dxil_parses=0`, `lib_hits=2/2`, `pso_cache_hits=0`, `rej=0`, `ign=0` |
| `ColdStartHeavy` | `MeshEmu 0.3.1-beta VS-mode` | 10.885 | 50.690 | 0.680 | 0.00 % | +148.59 % | - |
|  | `mesh-hybrid C++ (build local, Hito 8B) (cache C++)` | 4.379 | 4.379 | 0.274 | -59.77 % | 0.00 % | - |
|  | `mesh-hybrid C++ (build local, Hito 8B) (sin cache)` | 14.644 | 84.320 | 0.915 | +34.53 % | +234.43 % | - |
|  | `mesh-hybrid-rs Rust (sin cache)` | 14.397 | 66.930 | 0.900 | +32.26 % | +228.79 % | - |
|  | **`mesh-hybrid-rs Rust (100% Rust stack)`** | **4.108** | 3.852 | 0.257 | -62.26 % | -6.19 % | `meta_hits=16/16`, `dxil_parses=0`, `lib_hits=32/32`, `pso_cache_hits=0`, `rej=0`, `ign=0` |

> Nota de varianza: se ejecutaron **ocho corridas completas limpias** de 8 modos (`build/bench_v01016_full{1..8}/`, todas con 0 ficheros en `failed/`, 100 % de paridad de píxeles, `sanitized=true`, `local_direct_reference_match=true` y sondas `rs_prewarmed` exactas); se seleccionó la corrida `2026-12-28T04:53:10Z` (`build/bench_v01016_full7/`), la de menor desviación agregada frente a las medianas/ratios de las 8 corridas (`ratio_dev=0.398`; full6 `0.552`, full1 `0.674`, full3 `0.689`, full5 `0.858`, full4 `1.387`, full8 `2.419`, full2 `2.790`). En las ocho corridas (mediana por corrida, rango min..max): `Standard` `rs_tier0_indexed` 14.58..52.02 (mediana 17.97) µs (`cpp_fast` 13.49..59.62 (17.61); `rs_dynamic` 15.61..20.15 (18.66); `rs_fallback` 19.02..36.13 (22.76)), `Large` `rs_tier0_indexed` 53.77..121.19 (57.69) (`cpp_fast` 55.66..117.22 (57.66); `rs_dynamic` 72.12..135.36 (74.24); `rs_fallback` 133.94..172.03 (136.13)), `MultiDispatch` `rs_tier0_indexed` 50.06..104.09 (104.08) (`cpp_fast` 44.33..104.26 (101.12); `rs_dynamic` 88.02..133.24 (116.67)), `Indirect` `rs_fast` 19.23..52.12 (22.86) (`rs_fallback` 22.28..59.66 (22.75)), `IndirectLarge` `rs_fast` 75.35..98.67 (77.74) (`rs_fallback` 142.72..158.63 (144.15)), `AsMs` `rs_asms` 18.76..31.55 (29.71), `ColdStart` `rs_prewarmed` 0.566..0.614 ms (0.577) (`cpp_prewarmed` 0.549..0.639 (0.587)) y `ColdStartHeavy` `rs_prewarmed` 3.232..4.211 ms (3.509) (`cpp_prewarmed` 3.582..4.379 (3.871)). El host AMD integrada compartido sufrió **carga pesada en full2** (mediana de `Standard` 52.02/59.62 µs, `Large` 121.19/117.22, `MultiDispatch` 50.06/44.33, `Indirect` 52.12/28.72 en Rust/C++) y `MultiDispatch` es bimodal (~44-56 vs ~103-104 µs) también en C++ `FAST`; las comparaciones porcentuales se hacen dentro de la misma corrida y no deben cruzarse entre sesiones. En `v0.10.15 full7` `Standard` fue 18.11/15.78 µs y en `v0.10.16 full7` 17.48/16.90 µs.
>
> Nota de CPU: `rs_dynamic` O(1) en **0.501-0.546 µs/draw** en `Standard` (mediana 0.521; full7 0.53), **0.505-0.606 µs** en `Large` (mediana 0.534; full7 0.55), **0.294-0.334 µs** en `MultiDispatch` (mediana 0.319; full7 0.32); `rs_tier0_indexed` **0.409-0.451** (`Standard`, mediana 0.422; full7 0.42), **0.403-0.462** (`Large`, mediana 0.416; full7 0.43), **0.403-0.494** (`MultiDispatch`, mediana 0.433; full7 0.49); `rs_fallback` **0.670-0.724 µs** en `Standard` (mediana 0.696; full7 0.69) y **0.803-0.968 µs** en `Large` (mediana 0.840; full7 0.86), sin regresión del path FALLBACK; `Indirect rs_fast` CPU 1.902-2.218 µs (mediana 1.934) y `AsMs rs_asms` 2.989-3.250 µs (mediana 3.125). En GPU, medianas de ratios Rust/C++ de las 8 corridas: `Standard` tier0 **1.000** / dynamic **1.064**, `Large` **1.002** / **1.270**, `MultiDispatch` **1.006** / **1.227**, `Indirect` **1.174**, `IndirectLarge` **1.172**, `AsMs` **1.461**, `ColdStart` **0.987**, `ColdStartHeavy` **0.923**. El host AMD integrada no es representativo de la GTX 1060 objetivo.

## Reproducción

```powershell
cargo build --release -p mh-warmer -p mh-proxy
powershell -NoProfile -ExecutionPolicy Bypass -File scripts\run_hito3_benchmark.ps1 `
  -CppRepoRoot build\verify_v0105\cpp_shim `
  -RustBundlesSrc build\prep_v01016\cache2\v11_cg14 `
  -RustRegistrySrc build\prep_v01016\registry_hito5b.bin `
  -RustSidecarRsSrc build\prep_v01016\logs\warmup\rs `
  -RustSidecarShSrc build\prep_v01016\logs\warmup\shaders `
  -RustGfxStateSrc build\prep_v01016\capture_cache\v11_cg14\983fa4a8d7cae8a3\gfx_state.bin `
  -OutDir build\bench_v01016_full7
```

(`-CppRepoRoot` debe apuntar al checkout C++ con binarios y caché coherentes con los insumos del harness; en esta sesión el binario C++ medido fue `62ad2178...`, 1 739 264 B, exports=70, y su warmer `778073fa...`, 1 230 336 B. Los bundles Rust deben estar bajo `v11_cg14`; en esta sesión se generaron con `mesh_warmer --prepare` en `build\prep_v01016\` (`prepare_converted=16`, `psos_compiled=16`, `prepare_failed=0`, `psos_failed=0`, `bundles_total=0` en el report; 16/16 ficheros por directorio) y el harness sincroniza `artifact_crc32` del registro offline con los CRC regenerados. Si existiera `meta_index.bin`/`pipeline_lib.bin` legado de `v11_cg13` en una instalación, regenerarlo con `mesh_warmer` para `v11_cg14`.)
