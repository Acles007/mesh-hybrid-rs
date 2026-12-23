# Hotfix `v0.10.7` — Issue #1: aislamiento/restauración de Root Signature (Compute/Graphics)

- **Rama:** `fix/v0.10.7-root-sig-state-isolation` (base `master` `4b7c938`, `v0.10.6`).
- **Compatibilidad binaria:** intacta (`ABI 11`, `MHMI v1`, `MHPL v1`, `pso_cache.bin` v2); `refs/` sin cambios.
- **Seguridad:** `#![forbid(unsafe_code)]` intacto en `mh-abi` y `mh-dxil`; sin cambios en esos crates.
- **Paridad de referencia:** C++ `v0.10.6` (`refs/mesh-hybrid-cpp`, sin cambios); causas raíz y diseño documentados para portar 1:1 a C++ `v0.10.6`.
- **Evidencia:** `build/issue1_v0106/` (`v0106_default`, `v0106_topo_off`, `v0106_lowspec`), `build/verify_v0107/`, `build/audit_v0107/`, `build/bench_v0107_final2/`; informe [`docs/BENCHMARK_V0107.md`](BENCHMARK_V0107.md) y datos [`docs/benchmark_v0107_results.json`](benchmark_v0107_results.json).

## Bloque 1 — Causa raíz: crash residual `nvwgf2umx.dll+0x6c0995`

Evidencia forense (`build/issue1_v0106/`):
- Fallo en `nvwgf2umx.dll+0x6c0995` con patrón de direccionamiento `rax == rdx*0x38`:
  - `v0106_default` Run 1 y Run 2: `rdx=5`, `rax=0x118`.
  - `v0106_lowspec` Run 1 (`driver_pso_failure=0`): `rdx=4`, `rax=0xe0`.
  - Registro índice `rcx=-1` / `rcx=0xffffffff00000014`.
- Stacks desde `vodka.exe+0x60ae9f` / `0x3775de`.
- `capture.jsonl`: ~2 005 `dispatch_mesh` emulados indirectos antes del fallo.

Causa raíz exacta:
- `handle_dispatch_mesh` / `TopologyCache` / compactor 3-pass / `ExecuteIndirect` dejan vinculado en el driver el estado de emulación: root signature de emulación (`e.compute_rs`, variante Compute recortada por `compute_param_map`; `compactor_rs` de 3 parámetros; `e.gfx_rs`), `emu_pso`, index buffer scratch y topología.
- Los hooks `SetComputeRoot*` / `SetGraphicsRoot*` de `mh-proxy` reenviaban directo al driver sin restaurar `host_cs_rs` / `host_gfx_rs` + bindings.
- Un `SetComputeRoot*(4/5/7)` o `SetGraphicsRoot*(4/5/7)` del host sin `Set*RootSignature` previo indexa fuera de la tabla de la root signature emulada/compactor (`rdx * 0x38` bytes por entrada) → crash.
- **Vector D descartado:** `CreateRootSignature` devuelve al host la RS original/saneada con todos los parámetros; las variantes auxiliares internas nunca se exponen.

Slots verificados contra `d3d12.h` con `offset_of!` en `mh-d3d12-raw`:
- `CL_SET_COMPUTE_ROOT_SIGNATURE=29`, `CL_SET_GRAPHICS_ROOT_SIGNATURE=30`
- `CL_SET_COMPUTE_ROOT_DESCRIPTOR_TABLE=31` .. `CL_SET_GRAPHICS_ROOT_UAV=42`
- `CL_IA_SET_INDEX_BUFFER=43`, `CL_IA_SET_VERTEX_BUFFERS=44`
- `CL_SET_PIPELINE_STATE=25`, `CL_SET_DESCRIPTOR_HEAPS=28`, `CL_IA_SET_PRIMITIVE_TOPOLOGY=20`
- `CL_DISPATCH=14`, `CL_DRAW_INSTANCED=12`, `CL_DRAW_INDEXED_INSTANCED=13`
- `CL_EXECUTE_INDIRECT=59`, `CL_DISPATCH_MESH=79`

## Bloque 2 — Aislamiento y restauración de estado host/emu

- **`mh-emu::track` (`crates/mh-emu/src/track.rs`):**
  - `ClState` gana flags `compute_state_dirty` / `graphics_state_dirty` (inicialización y reset en `new`/`full_reset`/`emu_upload_reset`/`on_cmd_close`).
  - Marcado en todas las rutas de emulación: Tier-0, `AS + MS`, `FAST`, `FALLBACK`, `TopologyCache` hit/miss, compactor 3-pass, Barrier Fusion y `ExecuteIndirect`.
  - Red de seguridad en `set_emu_active(true)`: marca ambos stages dirty.
  - `on_cmd_set_root_signature` limpia el flag correspondiente y baja `emu_active` si ambos flags quedan `false` sin `pending_dispatches`.
- **`mh-emu::engine` (`crates/mh-emu/src/engine.rs`):**
  - `restore_host_compute_state_if_dirty(cl, ops)`: restaura PSO host (si no emulado), `host_cs_rs` + bindings; si no hay RS host explícitamente desvincula con `SetComputeRootSignature(null)`; limpia flag/cachés y `emu_active` cuando corresponde.
  - `restore_host_graphics_state_if_dirty(cl, ops)`: restaura PSO host, `host_gfx_rs` + bindings, index buffer host y topología; limpia flag/cachés y `emu_active` cuando corresponde.
  - `prepare_new_compute_root_signature(cl, ops)`: restaura sólo PSO host y limpia tracking de RS compute antes de que el host fije una nueva RS.
  - `prepare_new_graphics_root_signature(cl, ops)`: restaura PSO host, index buffer y topología (sin replay de root bindings) antes de una nueva RS graphics del host.
  - Traza opt-in `MESH_HYBRID_TRACE_ROOTS=1`: eventos `roots_trace` (`restore_compute`, `restore_graphics`, `prepare_new_cs_rs`, `prepare_new_gfx_rs`, `host_cs_rs`, `host_gfx_rs`, `host_root_param`, `bind_root_arg`) en `capture.jsonl`.
- **`mh-proxy` (`crates/mh-proxy/src/hooks.rs`):**
  - `SetComputeRootSignature` / `SetGraphicsRootSignature`: `maybe_flush_pending` → traza `host_cs_rs`/`host_gfx_rs` → si `any_emu_active()` `prepare_new_*` → `track::on_cmd_set_root_signature` → forward.
  - `SetComputeRoot*` / `SetGraphicsRoot*` (los 12 setters): `maybe_flush_pending` → traza `host_root_param` → si `any_emu_active()` `restore_host_{compute,graphics}_state_if_dirty` **antes** de `track::on_cmd_root_*` y del reenvío al driver.
  - `SetPipelineState` (`!is_emu`) y `SetDescriptorHeaps`: `maybe_flush_pending` + restore de ambas etapas (compute y graphics) antes de tracking/forward. Los stand-ins `is_emu` siguen sin reenviarse al driver (`SetPipelineState` sólo actualiza tracking).
  - `IASetPrimitiveTopology` / `IASetIndexBuffer` / `IASetVertexBuffers`: `maybe_flush_pending` + restore graphics antes de tracking/forward.
  - `Close`: `maybe_flush_pending` + restore de ambas etapas antes de reenviar `Close` y `on_cmd_close`.
  - `DrawInstanced` / `DrawIndexedInstanced` / `Dispatch` / `ExecuteIndirect`: `maybe_flush_pending` + `flush_emu_state_if_active` cuando hay emulación activa (el host nunca observa `emu_pso`/`emu_cs_rs`/bindings emulados).
  - Camino caliente Tier-0 sin overhead: la restauración sólo ocurre al salir a una llamada host que toca estado (flags consultados con coste O(1)); sin cambios de formato binario.

## Bloque 3 — Tests GPU Debug Layer y unitarios

- Nuevos tests GPU con Debug Layer (`infoqueue_errors=0 warnings=0`):
  - `crates/mh-warmer/tests/gpu_block3_root_sig_isolation_debug_layer.rs` (TOPO `auto`):
    - Test 1: RS de 8 parámetros + `compactor_rs` + `DispatchMesh` + `Set*Root*(4/5/7)` + `Dispatch`/`DrawInstanced`/`ExecuteIndirect` sin volver a llamar `Set*RootSignature` (reproduce el patrón del crash Issue #1).
    - Test 2: RS de 61 DWORDs + variantes recortadas.
  - `crates/mh-warmer/tests/gpu_block3_root_sig_isolation_topo_off_debug_layer.rs` (TOPO `off`).
  - `crates/mh-warmer/tests/gpu_block3_common/` (helpers compartidos).
- Tests unitarios nuevos en `mh-emu` (restore/prepare/orden de llamadas y limpieza de flags) y `mh-proxy` (los 12 setters de root, RS compute/graphics, descriptor heaps/Close, topología/IB/dispatch/drawIndexed, trazas y estado de tracking).
- Total `cargo test --workspace`: **196 passed / 0 failed** (23 bloques result, 0 ignorados).

## Bloque 4 — Verificación y benchmark (`build/audit_v0107/`, `build/verify_v0107/`)

- `cargo check --workspace`: OK, 0 warnings.
- `cargo test --workspace`: **196 passed / 0 failed** (23 bloques result, 0 ignorados).
- `cargo clippy --workspace --all-targets -- -D warnings`: 0 warnings.
- `cargo build --release -p mh-warmer -p mh-proxy`: OK.
- `target\release\d3d12.dll`:
  - Tamaño: **1 340 928 B**.
  - **70 exports exactos** (69 nombres + `@99 NONAME stub_Ordinal99`).
  - **0 imports prohibidos** (sólo `kernel32`, `ntdll`, `bcryptprimitives`, `VCRUNTIME140`, `api-ms-*`).
  - SHA-256: `414195C2406FDFF86B2B6F2142E2460D46C49F315B094C0B78690403D362468F`.
- `target\release\mesh_warmer.exe`:
  - Tamaño: **1 414 144 B**.
  - Exports: `D3D12SDKPath` + `D3D12SDKVersion`.
  - **0 imports prohibidos**.
  - SHA-256: `861ED864E3654708F606AC9B319ABB77FF32D7F594B6E2DB2D82523F76B288DD`.
- **4/4 samples oficiales** (`build/verify_v0107/samples/samples_summary.txt`): `exit=0`, `skipped=0`, `failed_files=0`, `psoFailed=0`, `err=0`, `warn=0`:
  - `MeshletRender`: `FAST=1743`.
  - `MeshletInstancing`: `FAST=583`.
  - `MeshletCull`: `FALLBACK=1722`.
  - `DynamicLOD`: `FALLBACK=579`.
- **Benchmark completo `v0.10.7` (8 modos, reps por defecto 5/3, `MESH_HYBRID_CAPTURE=0`, 100 % paridad píxeles, sin ficheros `failed/`):** [`docs/BENCHMARK_V0107.md`](BENCHMARK_V0107.md) y [`docs/benchmark_v0107_results.json`](benchmark_v0107_results.json).
  - Corrida seleccionada `2026-12-23T20:52:23Z` (`build/bench_v0107_final2/`, log `build/audit_v0107/bench_final2_console.log`), de tres corridas completas limpias (`final2`, `final3`, `final4`); insumos C++ fijados con `-CppRepoRoot build\verify_v0105\cpp_shim` (binario C++ actual `4d6d210f...`, 1 595 392 B, exports=70; caché Hito 5B coincidente; `cpp_prewarmed` `total_hits=10` y `96`, `rejected=0`).
  - `Standard`: `rs_tier0_indexed` **11.09 µs GPU / 0.40 µs CPU** (−22.31 % vs `MeshEmu` VS, −13.90 % vs `cpp_fast`); `rs_dynamic` 12.62 µs (−11.65 % / −2.09 %).
  - `Large`: `rs_tier0_indexed` **47.81 µs GPU / 0.41 µs CPU** (−35.11 % vs `MeshEmu` VS, −0.32 % vs `cpp_fast`); `rs_dynamic` 64.28 µs (−12.76 % / +34.01 %).
  - `MultiDispatch`: `rs_tier0_indexed` **104.10 µs GPU / 0.47 µs CPU** (−22.46 % vs `MeshEmu`, +0.01 % vs `cpp_fast`, `topo_cache=hit 31, miss 1`); `rs_dynamic` 127.93 µs (`fused=32, max_batch=32`).
  - `Indirect`: `rs_fast` **19.69 µs** (−5.55 % vs C++ FAST), `rs_fallback` 20.30 µs (−2.61 %); `IndirectLarge`: `rs_fast` **58.53 µs** (+0.51 %), `rs_fallback` 145.48 µs; `AsMs`: `rs_asms` **48.29 µs** (−10.51 % vs C++ AS+MS, 25 976 / 51 044 píxeles cubiertos). `Indirect`/`IndirectLarge` validados contra CPU (`big_pixels_gt2 == 0`) y hashes directos de sesión (`0xc8ac65937b9d7649` / `0x46d12c32f7bd7fad`, `local_direct_reference_match=true`).
  - `ColdStart`: `rs_prewarmed` **0.650 ms** (−62.10 % vs `MeshEmu` cold, −7.35 % vs `cpp_prewarmed`); `ColdStartHeavy`: **3.392 ms** (−65.08 % / −10.03 %). Sondas: `meta_hits=1/1` y `16/16`, `lib_hits=2/2` y `32/32`, `pso_cache_hits=0`, `dxil_parses=0`, `rej=0`, `ign=0`.
  - Varianza del host documentada en el informe (3 corridas completas; `AsMs`/`Indirect` y `ColdStart*` fluctúan con el reloj/estado compartido de la GPU).
- `git status -s refs/` vacío; `refs/` intacto. `#![forbid(unsafe_code)]` intacto en `mh-abi`/`mh-dxil`; todos los bloques `unsafe` nuevos llevan `// SAFETY:`.
- **Publicación:** commit en `fix/v0.10.7-root-sig-state-isolation`, fast-forward a `master`, tag anotado `v0.10.7` y GitHub Release `v0.10.7` (`Latest`) con `d3d12.dll` y `mesh_warmer.exe`. Validación física en GTX 1060 (Runs 1..4) y port 1:1 a C++ `v0.10.6` quedan pendientes en host remoto.

## Portabilidad a C++ `v0.10.6`

Este documento es la referencia para portar 1:1 a C++ `v0.10.6`:
1. Añadir flags `compute_state_dirty`/`graphics_state_dirty` a `ClState` (init/reset) y marcarlos en todas las rutas de emulación + `SetEmuActive(true)`.
2. Implementar `RestoreHostComputeStateIfDirty`, `RestoreHostGraphicsStateIfDirty`, `PrepareNewComputeRootSignature`, `PrepareNewGraphicsRootSignature` con el mismo orden de llamadas y limpieza de flags/`emu_active`.
3. Cablear los hooks `Set*RootSignature` / `Set*Root*` / `SetPipelineState` / `SetDescriptorHeaps` / `IASet*` / `Close` / `Draw*` / `Dispatch` / `ExecuteIndirect` exactamente como en `crates/mh-proxy/src/hooks.rs` (restore antes de tracking y de reenviar al driver).
4. Mantener la RS host original/saneada expuesta por `CreateRootSignature` (variantes internas nunca visibles al host).
