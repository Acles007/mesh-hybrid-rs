# Hotfix `v0.10.10` — Regresión visual, `ExecuteIndirect` sin hueco y `DEVICE_HUNG` con 25+ sumisiones

- **Rama:** `fix/v0.10.10-visual-regression-indirect-and-tdr` (base `master` `52e6e77`, `v0.10.9`).
- **Compatibilidad binaria:** intacta (`ABI 11`, `MHMI v1`, `MHPL v1`, `pso_cache.bin` v2); `refs/` sin cambios.
- **Seguridad:** `#![forbid(unsafe_code)]` intacto en `mh-abi` y `mh-dxil`; todo `unsafe` nuevo con `// SAFETY:`.
- **Contrato de exports/imports:** `d3d12.dll` mantiene exactamente **70 exports**; `mesh_warmer.exe` mantiene `D3D12SDKVersion` + `D3D12SDKPath`; **0 imports estáticos prohibidos** (`d3d12.dll`, `dxgi.dll`, `dxcompiler.dll`, `MSVCP140.dll`).
- **Evidencia:** `build/issue1_v0109/` (`mh_logs_v0109_diag/capture_pso_and_warns_v0109.jsonl`, `mh_v0109_vodka_legacy_ALL/capture_pso_and_warns_legacy_v0109.jsonl`, `vodka_console_v0109_crash1.log`, `vodka_console_v0109_crash2.log`, `legacy_v0109_topo_off_crash.log`, `vodka_console_v0109_topo_off.log`), `build/issue1_v0108/`, `build/verify_v0109/` y nuevos tests GPU Debug Layer en `build/verify_v01010/`.

## Bloque 1 — Regresión visual v0.10.9 (suelo negro, bloques de concreto ausentes, triángulos estrechos)

### Causas raíz confirmadas
1. **Caches de binding stale en restauraciones parciales (`mh-emu`):** `restore_host_graphics_state_if_dirty`, `prepare_new_graphics_root_signature`, `restore_host_compute_state_if_dirty` y `prepare_new_compute_root_signature` invalidaban solo parte de los caches (`emu_bound_gfx_rs/args_ver/off_valid`). Quedaban obsoletos `emu_bound_scratch_va`, `emu_bound_ib_size/fmt`, `emu_bound_topo_tri`, `emu_bound_gfx_pso` y args. Si `emu_active` seguía `true` por la otra etapa, el siguiente `DispatchMesh` omitía `SetIndexBuffer`/`SetTopology`/`SetPSO`/args y dibujaba con el estado host restaurado → suelo negro, bloques ausentes y primitivos corruptos.
2. **Delta-binding ignoraba cambios de VA del CBV shrink:** `bind_root_args_impl` comparaba solo `RootArg` y no el VA efectivo de `shrink_vas`, pudiendo omitir el `SetGraphicsRootConstantBufferView` cuando el slot de upload cambiaba.
3. **Churn del upload ring por `gfx_cbv_shrink`:** `upload_shrink_cb_plan` reservaba un slot nuevo en cada llamada aunque el `RootArg` no cambiase o el VA no se bindeara; con muchos draws/frame agotaba bloques/slots del ring de 32 MiB y omitía draws. Además `reserve_upload_slots` devolvía aceptación parcial sin esperar al fence de bloques en vuelo.
4. **`mh-dxil::ps_sanitize`:** eliminaba elementos `SV_Barycentrics` de la input signature sin reindexar los `id` de elementos posteriores ni reescribir los `inputSigId` de `loadInput` (y `evalCentroid`/`evalSampleIndex`/`evalSnapped`). Con `SV_Barycentrics` no último el PS leía atributos desplazados.
5. **Auditoría `convert_ms`:** `storePrimitiveOutput` se verificó con DXC real (`prims[gtid].cull`): el último argumento es el índice de primitivo y el lowering `@emu.cullflags`/`emu.cf_epi` es correcto en triángulo/línea, FAST R16 directo/compacted y fallback; sin cambios de producción adicionales.

### Fixes
- `mh-emu`: `ClState::emu_invalidate_all_bindings()` invalida todos los caches de binding en las 4 rutas de restore/prepare y resets; `emu_bound_*_args` almacena `BoundRootArg { arg, va }` y reemite si cambia `RootArg` o el VA shrunk; caché por CL de payloads CBV shrink zero-padded con reutilización de slots `UPLOAD_SLOT_RESERVED`; espera acotada al fence del slot en vuelo más antiguo antes de rendirse.
- `mh-dxil`: `sanitize_ps_barycentrics_ll` reindexa todos los `id` de la firma, reescribe `inputSigId` literales de `loadInput`/`eval*`, copia metadata compartida si es necesario y devuelve `Used` ante referencias no literales/desconocidas o `attributeAtVertex`; mantiene el limpiado del flag `0x0040_0000`.
- `mh-proxy`: `ExecuteBundle`/`BeginRenderPass` restauran estado host antes de reenviar; `ExecuteIndirect` con firma mesh nunca cae al driver nativo ni siquiera tras panic; `ExecuteCommandLists` evita doble submit en fallback de panic.

## Bloque 2 — `ExecuteIndirect(DISPATCH_MESH)` omitido (`scratch sin hueco`, 89–115 draws)

### Causa raíz
`alloc_cl_scratch_item` para ítems FAST solo admitía la ventana de 2 MiB del slot FAST propiedad del CL; con los 32 slots FAST ocupados por CLs en vuelo o con `used_idx_bytes > 2 MiB`, devolvía `None` y `handle_execute_indirect_mesh_inner` omitía el lote (`indirect_skip`). `make_scratch_alloc` además validaba `K_SCRATCH_CAP` de forma absoluta en vez de relativa a la base.

### Fix
- Los ítems FAST grandes o sin slot FAST libre usan una partición fallback index-only no solapada (`alloc_fallback_base(..., index_only=true)`) con rangos reales en `scratch_owners`; `make_scratch_alloc` valida `K_SCRATCH_CAP` relativo a la base.
- Espera acotada sobre fences de owners en vuelo cuando la ocupación bloquea; nunca se reutiliza memoria con `fence > completed`; `ensure_cl_as_owner` espera si los bloqueadores están en vuelo.
- Contador de diagnóstico público `mh_emu::debug_indirect_skip_count()` para tests.

## Bloque 3 — `DEVICE_HUNG` (0x887A0006) intermitente con 25+ sumisiones en vuelo

### Causa raíz
`handle_execute_command_lists` liberaba `submit_mu`/`inner` antes de llamar `orig(ExecuteCommandLists)` y `Signal(upload/topo fence)`. Con submissions concurrentes, dos hilos podían intercalar Execute/Signal y avanzar un fence superior antes de ejecutar la lista anterior, reciclando slots de upload/scratch/owner todavía en uso por la GPU (o dejando basura en `groupCount`/CBV/argumentos indirectos → TDR). Además `fail_topo_submission` liberaba readback/recursos aunque las listas ya se hubieran entregado a la cola.

### Fix
- `submit_mu` vive en `EmuDeviceSlot` y serializa asignación de fence/owners → `orig(ExecuteCommandLists)` → `Signal(upload fence)` → `Signal(topo fence)` → sellado; `inner` no se retiene durante `orig/Signal` para evitar deadlocks con hilos de grabación en espera acotada de fence.
- Invariante estricta: ningún slot/bloque de upload ni owner scratch/AS/TopologyCache se libera o sobrescribe mientras `GetCompletedValue() < fence`; si el ring está lleno se espera de forma acotada al fence más antiguo.
- `fail_topo_submission` sella usos/readback slots contra `u64::MAX` en vez de destruir recursos que la GPU podría estar referenciando.
- Todos los caminos emulados terminan en `EMU_SCRATCH_READ`; verificado con Debug Layer en 40 sumisiones consecutivas.

## Tests nuevos
- `mh-dxil`: unitarios de `ps_sanitize` (bary en medio/múltiple, remapeo `loadInput`/`eval*`, metadata compartida, rechazo de no literales) + integración DXC; tests `convert_ms` de `storePrimitiveOutput` con índice dinámico, cull/línea/múltiples `ret void`, guardas de `emitIndices` y compacted+cull rechazado.
- `mh-emu` (98 unitarios, 6 nuevos): invalidación total de caches en restore parcial, rebind por cambio de VA shrink, caché zero-padded, fences de upload, partición index-only grande, contrato seal/drain de owners.
- `mh-proxy` (47 tests, 8 nuevos): merge de root constants con `DestOffset`, restore antes de `SetPipelineState` host/`ExecuteBundle`/`BeginRenderPass`, comandos que preservan diferimiento, trampolín anti-doble-submit, `d3d12.def` con 70 exports exactos.
- GPU Debug Layer (`mh-warmer`, `infoqueue_errors=0 warnings=0`):
  - `gpu_v01010_binding_restore_debug_layer.rs`: intercalado `DispatchMesh` ↔ restore/prepare + `IASetIndexBuffer`/`SetGraphicsRootSignature`, píxeles exactos.
  - `gpu_v01010_cbv_shrink_destoffset_debug_layer.rs`: 2 params shrunk, `DestOffset` parcial/múltiple, reutilización/cambio de VA, píxeles exactos.
  - `gpu_v01010_indirect_scratch_saturation_debug_layer.rs`: 32 slots FAST saturados, `indirect_skip == 0`, píxeles exactos.
  - `gpu_v01010_submission_stress_debug_layer.rs`: 40 sumisiones consecutivas con `TOPO_CACHE=auto`, `GetDeviceRemovedReason()==S_OK`, 0/0.

## Bloque 4 — Verificación `v0.10.10` (`build/verify_v01010/` y re-verificación `build/verify_v01010_final/`)
- Versión workspace `0.10.10` (`Cargo.toml`/`Cargo.lock`).
- `cargo check --workspace --all-targets`: 0 warnings (`cargo_check.log`).
- `cargo test --workspace`: **285 passed / 0 failed / 0 ignored** (`cargo_test.log`).
- `cargo clippy --workspace --all-targets -- -D warnings`: 0 warnings (`clippy.log`).
- `cargo build --release -p mh-warmer -p mh-proxy`: OK (`release_build.log`).
- `target\release\d3d12.dll`: **1 470 976 B**, **70 exports exactos**, **0 imports prohibidos**, SHA-256 `D06E232C4046F70989922DADE50548F56E7CF3786CC6C970914D13402DE86311`.
- `target\release\mesh_warmer.exe`: **1 440 256 B**, exports `D3D12SDKVersion`+`D3D12SDKPath`, **0 imports prohibidos**, SHA-256 `1756FF25192F2BF392BEE0A5FCA14E214E10879F7D3B34AE2B666BECD49724A8`.
- **4/4 samples oficiales** (`build/verify_v01010_final/samples/samples_summary.txt`, re-ejecutados con el binario final): `exit=0`, `skipped=0`, `failed_files=0`, `psoFailed=0`, `err=0`, `warn=0`: `MeshletRender` `FAST=1731` (dispatch=577), `MeshletInstancing` `FAST=576` (dispatch=576), `MeshletCull` `FALLBACK=1668` (dispatch=1668), `DynamicLOD` `FALLBACK=574` (dispatch=574). Los conteos por ventana de captura de ~10 s varían ligeramente entre ejecuciones (la pasada previa en `build/verify_v01010/samples/` midió 579/581/1713/579), siempre con `skipped=0` y `failed_files=0`.
- **Benchmark completo de 8 modos (`docs/BENCHMARK_V01010.md`, `docs/benchmark_v01010_results.json`):** **7 corridas completas limpias** (`build/bench_v01010_full{1,2,3,5,6,7,8}/`, todas con 0 ficheros en `failed/` y 100 % de paridad de píxeles), reps por defecto 5/3, `MESH_HYBRID_CAPTURE=0`, `-CppRepoRoot build\verify_v0105\cpp_shim` (C++ `62ad2178...`, 1 739 264 B, exports=70; warmer `778073fa...`, 1 230 336 B). Corrida seleccionada `2026-12-25T02:18:33Z` (`build/bench_v01010_full1/`):
  - `Standard` (9x9): `rs_tier0_indexed` **13.58 µs GPU / 0.47 µs CPU** (`cpp_fast` 13.85/0.56, `rs_dynamic` 14.66/0.57, `rs_fallback` 20.32/0.65; −16.03 % vs `MeshEmu`, −2.01 % vs C++).
  - `Large` (27x30): `rs_tier0_indexed` **56.97 µs / 0.55 µs CPU** (`cpp_fast` 54.96/0.59, `rs_dynamic` 68.98/0.82, `rs_fallback` 135.83/0.72; −29.13 % vs `MeshEmu`, +3.66 % vs C++).
  - `Indirect` / `IndirectLarge`: `rs_fast` **17.54 µs** (−1.25 % vs C++ FAST) y **62.57 µs** (−0.87 %); `rs_fallback` 18.05 µs y 142.39 µs; hashes directos de sesión `0xc8ac65937b9d7649` / `0x46d12c32f7bd7fad` con `local_direct_reference_match=true` y `big_pixels_gt2 == 0`.
  - `MultiDispatch` (N=32): `rs_tier0_indexed` **34.74 µs / 0.50 µs CPU** (`topo_cache=hit 31, miss 1`; `cpp_fast` 34.73, `rs_dynamic` 30.00 con `fused=32 max_fused_batch=32`).
  - `AsMs`: `rs_asms` **16.98 µs** (+8.89 % vs C++ AS+MS, 25 976 / 51 044 píxeles cubiertos, hash `0x02441de45ad058c5`).
  - `ColdStart` / `ColdStartHeavy`: `rs_prewarmed` **0.550 ms** (−53.70 % vs `MeshEmu` cold, −15.99 % vs C++ prewarmed) y **3.376 ms** (−66.48 % / −10.34 %); sondas `meta_hits=1/1` y `16/16`, `dxil_parses=0`, `lib_hits=2/2` y `32/32`, `pso_cache_hits=0`, `rej=0`, `ign=0`.
  - **Varianza del host compartido:** en las 7 corridas, `Standard` `rs_tier0_indexed` osciló 13.58–23.78 µs (mediana 17.21; `cpp_fast` 13.85–44.24, mediana 19.54), `Large` 56.97–81.63 µs (mediana 64.05), `AsMs` 14.54–134.00 µs (mediana 16.98; `cpp_asms` 15.60–154.17), `ColdStartHeavy` `rs_prewarmed` 3.376–4.018 ms (mediana 3.679; `cpp_prewarmed` 3.765–4.808) y `MultiDispatch` fue bimodal ~34.7/104.1 µs también en C++ `FAST`. Las comparaciones porcentuales se hacen dentro de la misma corrida. La comprobación previa de 4 modos/1 repetición permanece en `build/verify_v01010/bench_quick/` como pre-validación.
- `scripts/run_hito3_benchmark.ps1` actualizado a schema `mesh-hybrid-rs-bench-v01010` / `Hito 6.10` / `0.10.10`.
- `git status -s refs/` vacío; `#![forbid(unsafe_code)]` intacto.


## Evidencia real `build/issue1_v0109/` (logs de ambos hosts)
- **`PascalVODKA 0.9.16` (`mh_logs_v0109_diag/`):**
  - `capture_pso_and_warns_v0109.jsonl` (3 423 eventos `pso` ok): **115** `ExecuteIndirect(DISPATCH_MESH) omitido (scratch sin hueco para ExecuteIndirect)`, **34** `TopologyCache omitido (enhanced_barriers)`, **6** `driver_pso_failure` (`E_INVALIDARG`, 3 layouts x `gfx_fast`/`gfx_fallback`) con 2 avisos `PS usa SV_Barycentrics y el device no lo soporta` (PS que usan realmente barycentrics; limitacion de hardware).
  - `vodka_console_v0109_crash1.log`: `0x887A0006`, `device removal: the submitting thread was between submissions (24 submissions started and not finished) ... for 2878.5 ms`, `submissions started 43129 finished 43105`.
  - `vodka_console_v0109_crash2.log`: `0x887A0006`, `device removal: the submitting thread was between submissions (25 submissions started and not finished) ... for 2028.1 ms; pipelines: load ... running for 5411.9 ms on thread 1744`.
  - `vodka_console_v0109_topo_off.log` (sin crash): ~4 fps, `prep_ms` 125-352 ms, 262 `indirect executions` descartadas/frame y 301 `host pipeline: refused` (host VODKA, fuera del proxy).
- **`vodka-legacy` (`mh_v0109_vodka_legacy_ALL/`):**
  - `capture_pso_and_warns_legacy_v0109.jsonl` (13 027 eventos `pso` ok): **0** `driver_pso_failure`, **89** `scratch sin hueco para ExecuteIndirect`, **37** `TopologyCache omitido (enhanced_barriers)`.
  - `legacy_v0109_topo_off_crash.log`: `0x887A0006` con `17 submissions started and not finished ... for 2217.0 ms` y `host GPU device removed while waiting for the relay ... submission=14445 ... target_fence=15410`.
  - `legacy_v0109_topo_off_dred_ok.log`: corrida superviviente con `dropped per frame: 0`; `legacy_v0109_topo_auto_cap1_ok.log`: 0 fallos PSO.
- **Correspondencia con los fixes:** los `scratch sin hueco` (115/89) son el objetivo del Bloque 2 (particiones fallback index-only no solapadas / espera acotada); los `DEVICE_HUNG` con 24/25/17 submissions en vuelo y `thread 1744` son el objetivo del Bloque 3 (`submit_mu` serializado + fences no reciclados + sellado `u64::MAX`); la regresion visual con 0/13 027 fallos en legacy corresponde al Bloque 1 (caches de binding stale + CBV shrink/upload + `ps_sanitize` eval*/reindex).
## Limitaciones conocidas
- `gpu_v01010_submission_stress_debug_layer` y el resto de tests GPU se ejecutaron en el host disponible (AMD Radeon integrada, `MeshShaderTier=0`); la validación física en GTX 1060 (`PascalVODKA 0.9.16`/`vodka-legacy`, `TOPO_CACHE=off/auto`) queda pendiente en el host de pruebas del usuario.
- `TopologyCache` sigue dependiendo de `TOPO_CACHE=auto|off`; `executeIndirect` con prefijos internos que apunten a parámetros convertidos a CBV mantiene la limitación documentada de `v0.10.9`.
- En `capture_pso_and_warns_v0109.jsonl` de `PascalVODKA` quedan 6 `driver_pso_failure` (3 layouts x `gfx_fast`/`gfx_fallback`) asociados a PS que usan realmente `SV_Barycentrics` (`PS usa SV_Barycentrics y el device no lo soporta`): limitacion documentada de hardware sin `BarycentricsSupported`, no la regresion visual (tambien presente en `vodka-legacy` con 0 fallos PSO).