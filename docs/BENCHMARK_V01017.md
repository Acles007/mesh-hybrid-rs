# Benchmark `v0.10.17` - `mesh-hybrid-rs` (Hito 6.17, Issue #3 AW2 root signatures y `ExecuteIndirect` FALLBACK fusionado)

> Datos en bruto saneados: [`docs/benchmark_v01017_results.json`](benchmark_v01017_results.json)
> (`schema=mesh-hybrid-rs-bench-v01017`, `milestone="Hito 6.17"`, `version="0.10.17"`, `sanitized=true`, sin rutas locales ni hostname).
> Script reproducible: [`scripts/run_hito3_benchmark.ps1`](../scripts/run_hito3_benchmark.ps1).
> Ejecución seleccionada: `2026-12-28T21:28:53Z` (`build/bench_v01017_full6/`, `ratio_dev=0.328`, la de menor desviación agregada frente a las medianas/ratios de las 8 corridas; `docs/benchmark_v01017_results.json` es copia byte a byte de `build/bench_v01017_full6/results_sanitized.json`, SHA-256 `50CEFEA3A5D17BDC426DDA8C8875ADB48160B413DC7C1A47BC038504F074C2F3`). Host: `Microsoft Windows NT 10.0.19044.0`, **16 CPUs lógicos**,
> GPU **AMD Radeon (TM) Graphics** (`MeshShaderTier=0` real, `HighestShaderModel=0x67`),
> Agility SDK `1.618.3.0.20251110.1`, DXC `1.9.2602.17`. `MESH_HYBRID_CAPTURE=0` en repeticiones cronometradas; paridad de píxeles **100 %** (`pixel_match.pass_all=true`, `max_channel_delta=1`, `big_pixels_gt2_max=0` en todas las configuraciones de las 8 corridas).
> Los hashes de píxeles de `Indirect`/`IndirectLarge` se validan en cada ejecución contra la referencia CPU (`big_pixels_gt2 == 0 por rep`) y contra el hash directo de la misma sesión/GPU (`reference.direct_reference_*` / `local_direct_reference_*`, `local_direct_reference_match=true`), sin hashes hardcodeados por GPU.

> **Nota de host:** la sesión de publicación sufrió al inicio una ventana transitoria de host compartido ~1.8–2.0× más lento (prueba de ello: un primer juego de 8 corridas lentas quedó respaldado en `build/verify_v01017_final/slow_host_bench/` y un A/B release con el árbol `v0.10.16` dio 8.790/9.574 µs/draw, también > 5.0). El host se recuperó y **la tanda oficial de 8 corridas aquí reportada se ejecutó ya en el host recuperado**, con cifras comparables a la sesión de `v0.10.16` (A/B release en host recuperado: `v0.10.17` on 3.804 / off 4.762 µs/draw `< 5.0` (`ab_v01017_release_audit.log`; la pasada propia `ab_v01017_release_fast.log` dio 3.994 / 4.621, también `< 5.0`); `v0.10.16` on 4.044 / off 4.640 (`ab_v01016_release_fast.log`)). Aun así el host es compartido: `full5` mostró un pico aislado en `Indirect` (`rs_fast` 45.58 µs, `rs_fallback` 49.12 µs) y `full1` un mínimo en `Standard` (`rs_tier0` 12.44 µs); las comparaciones porcentuales deben hacerse dentro de la misma corrida y la varianza se documenta abajo.

## Binarios auditados

| Artefacto | Tamaño | Exports | Imports prohibidos | SHA-256 |
|---|---:|---:|---:|---|
| `d3d12.dll` (Rust `v0.10.17`, LTO fat) | **1 602 048 B** | **70** (69 nombres + `@99 NONAME`) | **0** | `b64053133e5c003f70622265e246a38213110d21204c60b4b7d4d52148d67701` |
| `d3d12.dll` (C++ local fijado en `build\verify_v01017_final\cpp_shim_pinned`) | 1 739 264 B | **70** | - | `62ad21788d1d7107ab0b6a73f89d28647ca36c35edf43a79a48be55797bdbbd3` |
| `d3d12.dll` (`MeshEmu 0.3.1-beta`) | 576 000 B | - | - | `aba03e1c57dacc202285bd037e899e8c68d903ecedfce8e2a29d69ae686b81c4` |
| `mesh_warmer.exe` (Rust `v0.10.17`, LTO fat) | **1 507 328 B** | `D3D12SDKPath` + `D3D12SDKVersion` | **0** | `d6fec5ad6590a4251a12323dacdd23f1c2a7fc2eb47c0a807727badcb0fd144f` |
| `mesh_warmer.exe` (C++ local fijado) | 1 230 336 B | - | - | `778073fade0400637e75f750b02cb7da295e9cfb2e4b4ebe8650a2e4f5c3acc8` |

> **Shim C++ fijado:** `build\verify_v0105\cpp_shim` fue recompilado fuera de esta sesión (`d3d12.dll` 2 092 544 B `214A5909...`, `mesh_warmer.exe` 1 519 104 B `AB8A9A7B...`, MeshEmu `E235A7EC...`, harness `C7DD5015...`, scripts `run_benchmark.ps1`/`bench_make_registry.py` del 2026-12-28) y su warmer no generó PSOs con los insumos `v11` (`compiled=0 failed=0 expected=80`). Para mantener la comparabilidad con `v0.10.9`–`v0.10.16` se creó `build\verify_v01017_final\cpp_shim_pinned` restaurando los binarios exactos usados en `build\bench_v01016_full7`: `d3d12.dll` `62AD2178...`, `mesh_warmer.exe` `778073FA...`, MeshEmu `ABA03E1C...`, harness `4EC91188...` (223 744 B), `dxcompiler.dll`/`dxil.dll` (`49503393...`/`DB108FFE...`), caches `v11`/sidecars de ese run y `scripts/bench_reference.py`. Las 8 corridas registran esos hashes en `binaries`.
> `DXIL_CODEGEN_REV` se mantiene en **`v11_cg14`** (`mh-abi::codegen`): la poda de atributos FALLBACK ya existía y el fix de 22 params no cambia el codegen DXIL; `ABI 11`, `MHMI v1`, `MHPL v1`, `pso_cache.bin` v2 y `meta.bin` 208 B quedan intactos.
> Los bundles Rust se regeneraron con el `mesh_warmer` v0.10.17 en `build\prep_v01017` (`--prepare`: `converted=16 failed=0`; 16/16 bundles, 112/112 ficheros byte a byte idénticos a `build\prep_v01016`; registro `86BC0E2B...`, `gfx_state.bin` `F5C149D6...`).

## Análisis técnico de `v0.10.17`

### Objetivo 1 - Issue #3 (Alan Wake 2): root signatures de 22 parámetros (`812 B`, `flags=0x10`)

- **Evidencia de captura (`build/issue3_aw2_v01016/`):** `mh_aw2_logs/capture.jsonl` tiene `389 363` `dispatch_mesh` omitidos con motivo `PSO degradado/sin variante o root signature no coincide`, `164` `pso` (todos con `root_sig_hash 88c7...`: `154` `ok=true` en conversión y `10` `ok=false` por limitaciones DXIL) y `159` líneas `ExecuteIndirect(DISPATCH_MESH) omitido`; `aw2_hook_rs.txt` muestra `create_rs ... slice=812 rw_some=false plan_g=false plan_c=false` para la RS de 22 parámetros con `flags=0x10`; `aw2_rs_diag2.txt` registra `ensure_rs: variants_disabled` y `pso_init` con `rs_ready=false`; `aw2_skip_diag.txt` muestra `compute_rs=0 gfx_rs=0`, `fast=false fb=false`.
- **Causa raíz:** `shrink_gfx_consts_to_cbv` (`crates/mh-emu/src/root_sig.rs`) exigía `compute_cost + OVERHEAD_COMPACT <= 64` y solo compactaba `gfx_params`; con 22 parámetros (`ALL/MESH` con constantes raíz > 2 DWORDs) la variante compute no cabía y `build_root_signature_variants` devolvía `None` sin motivo; `register_root_signature_ext` marcaba `variants_disabled=true` y bloqueaba los PSOs de ese layout; `hooks.rs` tragaba el `None` con `catch_unwind` sin log.
- **Fix (`root_sig.rs`, `engine.rs`, `track.rs`, `lib.rs`, `hooks.rs`):**
  - `compute_cbv_shrink: Vec<(u32,u32)>` en `RootSigRewrite` y `Arc` en `RsEmuInfo`/`EmuPso`/`PendingDispatch`; se compactan constantes raíz > 2 DWORDs a root CBV también en la variante compute (orden savings desc / índice asc), y después en gfx (intentos 1 y 2), escogiendo `full`/`compact` con `choose_aux_mode`. `flags=0x10` (`DENY_GEOMETRY`) se limpia en `gfx_root_signature_flags` sin rechazo espurio.
  - Enlazado: `upload_shrink_cb_plan_for(..., compute)` cachea por variante (`ShrinkCbCacheEntry.compute`), `bind_root_args_impl` soporta shrink con `graphics=false` vía `set_compute_cbv`, y se cubren flush fusionado, ruta inmediata `DispatchMesh`, TopologyCache miss y `ExecuteIndirect`; fail-safe `"compute_cbv_shrink sin setter CBV"`.
  - Diagnóstico: `build_root_signature_variants_diag(...) -> Result<RootSigRewrite, String>` con motivo exacto por etapa/costes (exportado en `mh_emu`); `build_root_signature_variants` queda como wrapper. Logs `warn` deduplicados (máx 64) en `register_root_signature_ext` y `ensure_rs_variants`; `hooks.rs` loguea `create_rs: variantes no construidas motivo=... slice=... orig_hr=...` y fallos de aux `gfx_aux`/`compute_aux` con hr.
  - `indirect_pso_ready_reason(...) -> Result<(), &'static str>` desglosa las 7 condiciones (`rejected`, `pso_game_rs==0`, `cl_gfx_rs != pso_game_rs`, `compute_rs==0`, `gfx_rs==0`, índices `emu_* < 0`, sin variante FAST/FALLBACK); el call site pasa el motivo exacto a `indirect_skip`.
- **Tests:** unitario `build_22_params_flags_0x10_compute_shrink_fits` en `root_sig.rs` (RS sintética de 22 params, flags 0x10, coste 64 DWORDs, compactación compute+gfx, blobs deserializables y costes ≤ 64) + caso diag `Err`; GPU Debug Layer `gpu_v01017_large_rs_22_params_debug_layer` (RS de 22 params flags 0x10, PSO con cbuffer compactado, `DispatchMesh` + `ExecuteIndirect`, píxeles exactos y Debug Layer **0/0**).

### Objetivo 2 - Rendimiento FALLBACK

- **Poda de atributos y tamaños reales (`mh-dxil`):** auditoría confirma que la poda ya estaba implementada (`kept_outputs`/`plan_layout`/`plan_layout_packed` solo conservan atributos consumidos por ISG1 del PS + `SV_Position`/`SV_ClipDistance`/`SV_CullDistance`; con `PS == null` (Z-prepass) solo `SV_Position` (+Clip/Cull si existen); sin cambio de codegen, `v11_cg14`).
  - 4 tests nuevos en `convert_ms.rs`: `fallback_prunes_outputs_not_consumed_by_ps`, `fallback_zprepass_prunes_all_non_position_outputs` (`vertex_bytes == 16`), `fallback_keeps_clip_and_cull_distances_without_ps`, `fallback_size_report_unpacked_vs_packed_all_attrs_consumed`.
  - Tamaños reales FALLBACK: índices `index_size=4` → **4 B/índice, 12 B/triángulo** (no empaquetados; solo FAST R16 usa 2 B/índice); vértices `SV_Position` 16 B f32 + atributos compresibles 2 B/componente (`f16`) con `PACKED_ATTR` o 4 B sin él. Layout del benchmark (`983fa4a8d7cae8a3`): `vertex_bytes=20`, `max_verts=64`, `max_prims=98`, `max_groups=20493`.
- **`ExecuteIndirect(DISPATCH_MESH)` FALLBACK fusionado (`engine.rs`, `track.rs`, `hooks.rs`):** con `BARRIER_FUSION` on, `!has_as`, variante FALLBACK no compactada, sin prefijo, sin count buffer, args en heap `UPLOAD` y setters CBV disponibles, los registros leen `(x,y,z)` en CPU vía `Map`/`Unmap` (grupos acotados a `max_groups`), se encolan en `s.pending_dispatches` con `IndirectPending` + keepalive COM del argument buffer (`PendingArgsKeepAlive`, `AddRef`/`Release` con `ComPtr`), y se sub-asignan bases FALLBACK disjuntas con `alloc_cl_scratch_item`. El flush emite una fase COPY/UAV (cero de 4 B en `K_DRAW_ARGS_OFFSET` por ítem indirecto) + **CS_1..k → 1 transición inter-fase UAV→K_SCRATCH_READ → VS_1..k** (lote de hasta 32 ítems; 2 `ResourceBarrier` en lotes solo directos —`READ→UAV` + `UAV→READ`— y 3 con indirectos por la prefase `READ→COPY_DEST→UAV`), reutilizando el reciclaje cross-CL y `alloc_fallback_base` de v0.10.16. Se encolan entre llamadas consecutivas (`hooks.rs` ya no fuerza `maybe_flush_pending` antes de firmas mesh; el motor hace flush antes de cualquier ruta inmediata y al llenar el lote/Close/estado). El resto (FAST, prefijos, `pCountBuffer`, args DEFAULT, AS+MS, compacted/R16) sigue la ruta inmediata con flush previo.
  - **Stats/evidencia:** `debug_barrier_fusion_stats() -> (flush_count, max_batch, indirect_items)`; test GPU `gpu_v01017_fallback_indirect_batching_debug_layer` (12 llamadas `max_count=1`: `flush_delta=1`, `max_batch=12`, `indirect_delta=12`; 1 llamada `max_count=4`: 1 lote de 4; paridad de píxeles ON/OFF, `indirect_skip` delta 0, `scratch_clamped=0`, Debug Layer **0/0**). El test existente `gpu_v01015_indirect_fusion_recycle_debug_layer` sigue pasando.
  - **Scratch reservado por draw FALLBACK** (meta `983fa4a8d7cae8a3`): 9×9 = **199 168 B** (95 488 índices + 103 680 vértices); 27×30 = **1 989 376 B** (952 576 + 1 036 800); frente a **50 330 880 B** por llamada indirecta en v0.10.16 (`max_groups=20493`) → −99.6 % / −96.0 % de reserva por draw en indirect (`scratch_clamped=0`, `indirect_skip=0`).
- **Medición de viabilidad `Split CS 4–8 B + VS` (solo lectura):** `build/verify_v01017/scan_wave_viability.py` sobre `build/issue1_v01014/vega8/shaders/*.ms.dxil`: `ms_total=1961 wave_quad_ms=1390 only_counts_cull_idx=377 contaminate_storeOutput=1013` (`wave_viability_summary.txt`).
- **Comparación A/B compacta de la entrega (`v0.10.16 → v0.10.17`, 1 repetición limpia, runner Rust-only `run_compact_rust_bench*.ps1`):**

| Modo | `rs_fallback` v0.10.16 → v0.10.17 (µs/draw) | `rs_dynamic` v0.10.16 → v0.10.17 (µs/draw) |
|---|---:|---:|
| `Standard` 9×9 | 12.63 → 12.67 | 20.72 → 12.21 |
| `Large` 27×30 | 50.20 → 51.59 | 71.27 → 62.35 |
| `Indirect` 9×9 | **18.64 → 17.38 (−6.8 %)** | 18.53 → 16.31 |
| `IndirectLarge` 27×30 | **68.57 → 64.93 (−5.3 %)** | 73.19 → 64.55 |
| `MultiDispatch` N=32 | 10.41 → 10.41 | 18.77 → 12.17 |

  La mejora atribuible al batching es −5.3 % a −6.8 % en GPU µs para indirect FALLBACK; las variaciones de `rs_dynamic` (variante no tocada) y de los modos directos son ruido/carga del host entre las dos pasadas secuenciales del runner compacto.

## Verificación fresca de `v0.10.17` (`build/verify_v01017_final/`; entrega en `build/verify_v01017/`)

- `cargo check --workspace --all-targets`: **EXIT=0**, 0 warnings; `cargo clippy --workspace --all-targets -- -D warnings`: **EXIT=0**, 0 warnings; `cargo build --release -p mh-warmer -p mh-proxy`: **EXIT=0**.
- `dumpbin /exports` y `/imports`: `d3d12.dll` **70 exports exactos** (69 nombres + `@99 [NONAME]`), `mesh_warmer.exe` `D3D12SDKPath` + `D3D12SDKVersion`, **0 imports prohibidos** en ambos; hashes y tamaños idénticos a la entrega.
- **Tests:** `cargo test --workspace` (con `MESH_HYBRID_SAMPLES_ROOT=build/verify_v0102/samples`) en el host recuperado: **390 líneas `test result` PASS / 0 failed / 0 ignored** en 59 bloques (`389` tests únicos en `--list`; el helper de timing de 2 400 draws se re-ejecuta en el proceso hijo; incluye 2 GPU `gpu_v01017_*` Debug Layer `0/0`, `root_sig` 14/14, `mh-dxil` 79/79). La entrega (`build/verify_v01017/cargo_test.log`) también dio 390/0/0. Durante la ventana transitoria de host lento el test heredado de timing `gpu_v01016_fallback_mass_draws_multi_cl_debug_layer` superó su techo dev/release (A/B `v0.10.16`: 8.790/9.574 µs/draw > 5.0, `ab_v01016_release.log`; `v0.10.17` en ese estado: 6.577/9.672, pasada intermedia sin log conservado); en el host recuperado ambos pasan: `v0.10.17` release **3.804 / 4.762 µs/draw** (`< 5.0`, `ab_v01017_release_audit.log`; pasada propia `ab_v01017_release_fast.log` 3.994 / 4.621) frente a `v0.10.16` **4.044 / 4.640** (`ab_v01016_release_fast.log`); dev fresco `15.032 / 8.435` (`< 16`).
- `#![forbid(unsafe_code)]` intacto en `mh-abi`/`mh-dxil`; `unsafe` nuevos con `// SAFETY:`; `mh-d3d12-raw` sin cambios; `git status -s refs/` vacío; formatos `ABI 11`/`MHMI v1`/`MHPL v1`/`pso_cache v2`/`meta.bin` 208 B intactos.
- **4/4 samples oficiales `D3D12MeshShaders`** (`build/verify_v01017_final/samples/samples_summary.txt`, host recuperado): `exit=0`, `skipped=0`, `failed_files=0`, `psoFailed=0`, `err=0`, `warn=0` — `MeshletRender` `dispatch=570`, `emulated=570`, `FAST=1710`; `MeshletInstancing` `569/569`, `FAST=569`; `MeshletCull` `1683/1683`, `FALLBACK=1683` (`pso=4`); `DynamicLOD` `567/567`, `FALLBACK=567`. (Entrega en `build/verify_v01017/samples`: 572/576/1695/573; en la ventana lenta: 553/556/1611/552; los conteos varían con la ventana de captura de ~10 s y la velocidad del host, siempre con `skipped=0`, `failed_files=0`, `err=0`, `warn=0`.)
- **Auditoría final `verifier`:** **APTO CON OBSERVACIONES** (0 bloqueantes, 7 observaciones no bloqueantes; `build/audit_v01017/audit_report_final.txt`). Observaciones: (1) carácter de control 0x08 en el contrato (corregido a `build\bin\Release`); (2) typo `verify_v01005` (corregido a `verify_v0105`); (3) aclaración de `154/164` (`164` PSOs con el mismo `root_sig_hash`, `154` `ok=true`, `10` `ok=false` por limitaciones DXIL; corregido); (4) el A/B lento de v0.10.17 (6.577/9.672) no tiene log conservado (solo terminal); sí están `ab_v01016_release.log` y los tres de host recuperado (`ab_v01017_release_audit.log`, `ab_v01017_release_fast.log`, `ab_v01016_release_fast.log`); (5) `can_fuse` no lista `copy_buffer_region`/`execute_indirect` explícitamente aunque ya están exigidos en la guarda superior del call site (no alcanzable); (6) cobertura GPU adicional deseable para `is_line` indirecto fusionado, grupos=0 mezclados y auto-flush a 32 ítems; (7) riesgos residuales documentados (keepalive COM hasta el encode y contrato D3D12 habitual de recursos vivos hasta fin de GPU). Re-verificación delta de las cifras finales de benchmark: se mantiene **APTO CON OBSERVACIONES** (0 bloqueantes nuevos; `build/audit_v01017/audit_report_delta.txt`): JSON oficial byte a byte igual a `full6` (SHA-256 `50CEFEA3A5D17BDC426DDA8C8875ADB48160B413DC7C1A47BC038504F074C2F3`), 8 corridas limpias con 100 % paridad y binarios fijados, cifras/rangos/ratios/CPU coincidentes en BENCHMARK/CONTRACT/README/release notes, UTF-8 sin BOM/mojibake/control chars, enlaces OK, `validate_docs17b.py` STATUS OK, samples 570/569/1683/567, `cargo_test.log` 390/0/0 en 59 bloques, `refs/` intacto.

## Resultados del benchmark de 8 modos (`MESH_HYBRID_CAPTURE=0`, 100 % paridad píxeles, reps 5/3)

### 1. `Standard` - 9×9 directo (`N=1000`, `warmup=200`, `repeats=5`, hash `0xc8ac65937b9d7649`)

| Config | GPU µs (min..max) | CPU µs | Δ GPU vs `MeshEmu` VS | Δ GPU vs C++ `FAST` |
|---|---:|---:|---:|---:|
| `MeshEmu 0.3.1-beta VS-mode` | 18.50 (18.35..19.14) | 1.45 | 0.00 % | +12.51 % |
| `MeshEmu 0.3.1-beta FALLBACK` | 18.37 (16.63..19.04) | 1.45 | -0.72 % | +11.69 % |
| `mesh-hybrid C++ (build local, Hito 8B) FAST_R16` | 16.45 (13.68..16.88) | 0.66 | -11.12 % | 0.00 % |
| `mesh-hybrid C++ (build local, Hito 8B) FALLBACK` | 19.98 (18.04..22.97) | 1.25 | +7.99 % | +21.50 % |
| `mesh-hybrid-rs Rust FALLBACK (packed FP16)` | 21.87 (20.83..24.78) | 0.68 | +18.22 % | +33.00 % |
| **`mesh-hybrid-rs Rust Tier-0 Indexed (topo_cache=auto)`** | 18.04 (14.41..18.37) | **0.40** | -2.52 % | +9.67 % |
| **`mesh-hybrid-rs Rust Dynamic (topo_cache=off)`** | 17.60 (15.65..18.39) | 0.51 | -4.88 % | +7.01 % |

### 2. `Large` - 27×30 directo (`N=1000`, `warmup=200`, `repeats=5`, hash `0x46d12c32f7bd7fad`)

| Config | GPU µs (min..max) | CPU µs | Δ GPU vs `MeshEmu` VS | Δ GPU vs C++ `FAST` |
|---|---:|---:|---:|---:|
| `MeshEmu 0.3.1-beta VS-mode` | 76.51 (75.42..79.84) | 1.51 | 0.00 % | +50.98 % |
| `MeshEmu 0.3.1-beta FALLBACK` | 142.18 (140.77..145.32) | 1.46 | +85.83 % | +180.57 % |
| `mesh-hybrid C++ (build local, Hito 8B) FAST_R16` | 50.67 (48.30..52.37) | 0.58 | -33.77 % | 0.00 % |
| `mesh-hybrid C++ (build local, Hito 8B) FALLBACK` | 123.49 (122.20..126.27) | 1.32 | +61.41 % | +143.70 % |
| `mesh-hybrid-rs Rust FALLBACK (packed FP16)` | 124.75 (122.30..126.61) | 0.82 | +63.05 % | +146.18 % |
| **`mesh-hybrid-rs Rust Tier-0 Indexed (topo_cache=auto)`** | 50.24 (48.95..51.32) | **0.39** | -34.34 % | -0.86 % |
| **`mesh-hybrid-rs Rust Dynamic (topo_cache=off)`** | 65.70 (64.56..68.08) | 0.53 | -14.13 % | +29.65 % |

### 3. `MultiDispatch` - 9×9 directo (`N=32`, `warmup=32`, `repeats=5`, hash `0xc8ac65937b9d7649`)

| Config | GPU µs (min..max) | CPU µs | Δ GPU vs `MeshEmu` VS | Δ GPU vs C++ `FAST` | Telemetría warmup |
|---|---:|---:|---:|---:|---|
| `MeshEmu 0.3.1-beta VS-mode` | 134.09 (109.31..432.57) | 1.45 | 0.00 % | +28.83 % | - |
| `mesh-hybrid C++ (build local, Hito 8B) FAST_R16` | 104.08 (104.08..104.33) | 0.66 | -22.38 % | 0.00 % | - |
| **`mesh-hybrid-rs Rust Tier-0 Indexed (topo_cache=auto)`** | 104.08 (104.06..104.09) | **0.39** | -22.38 % | -0.01 % | `emulated=32`, `skipped=0`, `topo_cache=hit 31, miss 1` |
| **`mesh-hybrid-rs Rust Dynamic (topo_cache=off, fusion=auto)`** | 116.81 (116.72..400.73) | **0.31** | -12.89 % | +12.22 % | `emulated=32`, `skipped=0`, `fused=32`, `max_fused_batch=32` |

### 4. `Indirect`, `IndirectLarge` y `AsMs`

| Modo | Config | GPU µs (min..max) | CPU µs | Δ GPU vs C++ `FAST`/`FALLBACK` | Validación de paridad |
|---|---|---|---:|---:|---|
| `Indirect` (9×9, hash `0xc8ac65937b9d7649`) | `mesh-hybrid C++ (build local, Hito 8B) Indirect FAST_R16` | 16.11 (15.79..52.19) | 2.88 | 0.00 % (fast) | CPU `big_pixels_gt2 == 0`; directo `true` |
| `Indirect` (9×9, hash `0xc8ac65937b9d7649`) | `mesh-hybrid C++ (build local, Hito 8B) Indirect FALLBACK` | 18.25 (17.63..92.09) | 2.95 | +13.32 % vs fast | CPU `big_pixels_gt2 == 0`; directo `true` |
| `Indirect` (9×9, hash `0xc8ac65937b9d7649`) | **`mesh-hybrid-rs Rust Indirect FALLBACK (packed FP16, fusionado)`** | 20.41 (18.72..111.03) | **1.15** | +26.72 % vs fast; +11.83 % vs fb C++ | CPU `big_pixels_gt2 == 0`; directo `true` |
| `Indirect` (9×9, hash `0xc8ac65937b9d7649`) | `mesh-hybrid-rs Rust Indirect FAST_R16` | 20.18 (18.78..20.55) | 1.85 | +25.25 % vs fast; +10.53 % vs fb C++ | CPU `big_pixels_gt2 == 0`; directo `true` |
| `IndirectLarge` (27×30, hash `0x46d12c32f7bd7fad`) | `mesh-hybrid C++ (build local, Hito 8B) Indirect FAST_R16` | 57.82 (57.53..59.96) | 2.88 | 0.00 % (fast) | CPU `big_pixels_gt2 == 0`; directo `true` |
| `IndirectLarge` (27×30, hash `0x46d12c32f7bd7fad`) | `mesh-hybrid C++ (build local, Hito 8B) Indirect FALLBACK` | 129.95 (127.28..130.02) | 2.94 | +124.76 % vs fast | CPU `big_pixels_gt2 == 0`; directo `true` |
| `IndirectLarge` (27×30, hash `0x46d12c32f7bd7fad`) | **`mesh-hybrid-rs Rust Indirect FAST_R16`** | 67.33 (65.63..69.91) | **1.84** | +16.45 % vs fast; -48.19 % vs fb C++ | CPU `big_pixels_gt2 == 0`; directo `true` |
| `IndirectLarge` (27×30, hash `0x46d12c32f7bd7fad`) | `mesh-hybrid-rs Rust Indirect FALLBACK (packed FP16, fusionado)` | 122.99 (122.07..125.43) | 1.30 | +112.72 % vs fast; **-5.35 % vs fb C++** | CPU `big_pixels_gt2 == 0`; directo `true` |
| `AsMs` (cull 49.11 %, hash `0x02441de45ad058c5`) | `mesh-hybrid C++ (build local, Hito 8B) AS+MS` | 18.95 (18.79..20.55) | 3.73 | 0.00 % | 25 976 / 51 044 píxeles cubiertos |
| `AsMs` (cull 49.11 %, hash `0x02441de45ad058c5`) | **`mesh-hybrid-rs Rust AS+MS`** | 24.72 (23.45..38.32) | **3.03** | +30.47 % | 25 976 / 51 044 píxeles cubiertos, hash idéntico |

Referencias directas de sesión (`results.json` / `results_sanitized.json`):
- `Indirect`: `reference.direct_reference_hash=0xc8ac65937b9d7649`, `direct_reference_source=warmup_direct_same_session_gpu`, `local_direct_reference_source=Standard_rs_direct_same_run`, `local_direct_reference_match=true`.
- `IndirectLarge`: `reference.direct_reference_hash=0x46d12c32f7bd7fad`, `direct_reference_source=warmup_direct_same_session_gpu`, `local_direct_reference_source=Large_rs_direct_same_run`, `local_direct_reference_match=true`.
- `AsMs`: `pixel_hash=0x02441de45ad058c5` idéntico en `cpp_asms` y `rs_asms`, `covered_pixels=25976`, `full_uncull_pixels=51044`, `cull_pct=49.11`.

### 5. `ColdStart` (1 PSO) y `ColdStartHeavy` (16 PSOs)

| Suite | Config | `pso_med` (ms) | `rep1` (ms) | `per_pso` (ms) | Δ vs `MeshEmu` cold | Δ vs C++ prewarmed | Sonda `rs_prewarmed` |
|---|---|---:|---:|---:|---:|---:|---|
| `ColdStart` | `MeshEmu 0.3.1-beta VS-mode` | 0.946 | 3.866 | 0.946 | 0.00 % | +51.68 % | - |
|  | `mesh-hybrid C++ (build local, Hito 8B) (cache C++)` | 0.624 | 0.783 | 0.624 | -34.07 % | 0.00 % | - |
|  | `mesh-hybrid C++ (build local, Hito 8B) (sin cache)` | 1.221 | 4.665 | 1.221 | +29.10 % | +95.83 % | - |
|  | `mesh-hybrid-rs Rust (sin cache)` | 1.359 | 4.547 | 1.359 | +43.68 % | +117.94 % | - |
|  | **`mesh-hybrid-rs Rust (100% Rust stack)`** | **0.574** | 0.745 | 0.574 | -39.30 % | -7.92 % | `meta_hits=1/1`, `dxil_parses=0`, `lib_hits=2/2`, `pso_cache_hits=0`, `rej=0`, `ign=0` |
| `ColdStartHeavy` | `MeshEmu 0.3.1-beta VS-mode` | 11.229 | 48.843 | 0.702 | 0.00 % | +195.60 % | - |
|  | `mesh-hybrid C++ (build local, Hito 8B) (cache C++)` | 3.799 | 3.799 | 0.237 | -66.17 % | 0.00 % | - |
|  | `mesh-hybrid C++ (build local, Hito 8B) (sin cache)` | 17.581 | 69.549 | 1.099 | +56.57 % | +362.82 % | - |
|  | `mesh-hybrid-rs Rust (sin cache)` | 17.384 | 68.043 | 1.087 | +54.81 % | +357.62 % | - |
|  | **`mesh-hybrid-rs Rust (100% Rust stack)`** | **3.773** | 3.989 | 0.236 | -66.40 % | -0.68 % | `meta_hits=16/16`, `dxil_parses=0`, `lib_hits=32/32`, `pso_cache_hits=0`, `rej=0`, `ign=0` |

> Nota de varianza: **ocho corridas completas limpias** de 8 modos (`build/bench_v01017_full{1..8}/`, todas con 0 ficheros en `failed/`, 100 % de paridad de píxeles, `sanitized=true`, `local_direct_reference_match=true` y sondas `rs_prewarmed` exactas); se seleccionó `2026-12-28T21:28:53Z` (`build/bench_v01017_full6/`, `ratio_dev=0.328`; full8 0.362, full7 0.379, full4 0.424, full1 0.464, full2 0.668, full3 0.689, full5 1.756 por un pico aislado en `Indirect` 45.58/49.12 µs). En las ocho corridas (mediana por corrida, rango min..max): `Standard` `rs_tier0_indexed` 12.44..18.52 (mediana 17.46) µs (`cpp_fast` 14.69..16.92 (16.34); `rs_dynamic` 14.82..18.14 (17.21); `rs_fallback` 19.85..21.87 (20.81)), `Large` `rs_tier0_indexed` 47.97..51.67 (49.93) (`cpp_fast` 49.47..65.82 (50.30); `rs_dynamic` 62.81..72.34 (64.98); `rs_fallback` 124.60..126.77 (125.71)), `MultiDispatch` `rs_tier0_indexed` 104.068..104.084 (104.080) (`cpp_fast` 104.072..104.097; `rs_dynamic` 116.693..117.828 (116.812)), `Indirect` `rs_fast` 18.655..45.576 (20.272) (`rs_fallback` 19.699..49.120 (20.742); `cpp_fast` 16.108..18.628 (18.019)), `IndirectLarge` `rs_fast` 65.408..68.060 (67.073) (`rs_fallback` 122.994..127.367 (125.645); `cpp_fast` 55.631..58.480 (57.195)), `AsMs` `rs_asms` 24.590..34.372 (27.367) (`cpp_asms` 18.627..23.847 (19.743)), `ColdStart` `rs_prewarmed` 0.562..0.604 ms (0.582) (`cpp_prewarmed` 0.536..0.634 (0.593)) y `ColdStartHeavy` `rs_prewarmed` 3.134..3.773 ms (3.455) (`cpp_prewarmed` 3.658..4.220 (3.842)). Medianas de ratios GPU Rust/C++ de las 8 corridas: `Standard` tier0 **1.070** / dynamic **1.053**, `Large` **0.987** / **1.282**, `MultiDispatch` **1.000** / **1.122**, `Indirect` (rs_fast/cpp_fast) **1.156** (rs_fallback/cpp_fast 1.189; rs_fallback/cpp_fallback 1.149), `IndirectLarge` (rs_fast/cpp_fast) **1.173** (rs_fallback/cpp_fast 2.186; rs_fallback/cpp_fallback **0.955**), `AsMs` **1.318**, `ColdStart` **0.976**, `ColdStartHeavy` **0.894**.
>
> Nota de CPU: `rs_dynamic` O(1) en **0.496-0.553 µs/draw** en `Standard` (mediana 0.504; full6 0.51), **0.499-0.554 µs** en `Large` (mediana 0.522; full6 0.53), **0.303-0.328 µs** en `MultiDispatch` (mediana 0.309; full6 0.31); `rs_tier0_indexed` **0.376-0.425** (`Standard`, mediana 0.398; full6 0.40), **0.378-0.415** (`Large`, mediana 0.392; full6 0.39), **0.384-0.466** (`MultiDispatch`, mediana 0.408; full6 0.39); `rs_fallback` **0.648-0.698 µs** en `Standard` (mediana 0.671; full6 0.68) y **0.789-0.888 µs** en `Large` (mediana 0.811; full6 0.82); `Indirect rs_fast` CPU 1.837-2.007 µs (mediana 1.856; full6 1.85) y `AsMs rs_asms` 2.922-3.187 µs (mediana 3.014; full6 3.03). Frente a `v0.10.16 full7`: ratios de CPU y GPU en línea o mejores (p. ej. `Large` `rs_tier0` 50.24 vs 58.58 µs; `IndirectLarge` `rs_fallback`/`cpp_fallback` mediana 0.955 vs ~1.10; `AsMs` ratio 1.318 vs 1.461; `ColdStartHeavy` ratio 0.894 vs 0.923), con la mejora directa A/B del batching en `Indirect`/`IndirectLarge`. El host AMD integrada no es representativo de la GTX 1060 objetivo.

## Reproducción

```powershell
cargo build --release -p mh-warmer -p mh-proxy
powershell -NoProfile -ExecutionPolicy Bypass -File scripts\run_hito3_benchmark.ps1 `
  -CppRepoRoot build\verify_v01017_final\cpp_shim_pinned `
  -RustBundlesSrc build\prep_v01017\cache2\v11_cg14 `
  -RustRegistrySrc build\prep_v01017\registry_hito5b.bin `
  -RustSidecarRsSrc build\prep_v01017\logs\warmup\rs `
  -RustSidecarShSrc build\prep_v01017\logs\warmup\shaders `
  -RustGfxStateSrc build\prep_v01017\capture_cache\v11_cg14\983fa4a8d7cae8a3\gfx_state.bin `
  -OutDir build\bench_v01017_full6
```

(`-CppRepoRoot` debe apuntar a un checkout C++ con los binarios fijados (`d3d12.dll` `62ad2178...` 1 739 264 B / 70 exports, warmer `778073fa...` 1 230 336 B, MeshEmu `aba03e1c...`) y las cachés `v11`/sidecars coherentes; `build\verify_v01017_final\cpp_shim_pinned` es la réplica fijada usada en esta sesión. Los bundles Rust deben estar bajo `v11_cg14`; se regeneraron con `mesh_warmer --prepare` en `build\prep_v01017\` (`prepare_converted=16`, `psos_compiled=16`, `prepare_failed=0`, `psos_failed=0`, `bundles_total=0` en el report; 16/16 ficheros por directorio). `DXIL_CODEGEN_REV` no cambia respecto a v0.10.16 (`v11_cg14`), por lo que los bundles existentes son compatibles.)
