# Hotfix `v0.10.4` — Vtables por instancia (`cl+0x5d8`), Agility 1.620.2 y warmer NVIDIA (Issue #1 / Issue #2)

- **Rama:** `fix/v0.10.4-per-instance-vtable-and-warmer` (base `master` `c3687d4`, `v0.10.3`).
- **Compatibilidad binaria:** intacta (`ABI 11`, `meta_index.bin` `MHMI v1`, `pipeline_lib.bin` `MHPL v1`, `pso_cache.bin` `MHPC v2`).
- **Estado:** implementado, verificado, auditado (`verifier` APTO) y publicado como `v0.10.4`; benchmark completo de 8 modos en [`docs/BENCHMARK_V0104.md`](BENCHMARK_V0104.md) y [`docs/benchmark_v0104_results.json`](benchmark_v0104_results.json). Evidencia de verificación en `build/verify_v0104/` y `build/audit_v0104/`.

## Bloque 1 — Issue #1: regresión de arranque GTX 1060 / Agility SDK 1.620.2

### Evidencia forense (`build/issue1_v0103/`)
- `vodka_console.log`: `D3D12.X device made version=0x20004`; a los ~3 s fallan `swap chain: not made (0x80004005)` y `a command allocator did not reset (0x80004005)`. En `v0.10.2` (`build/issue1_v0102/`) el mismo host creaba swap chain y funcionaba minutos.
- `capture.jsonl` (637 líneas, `MESH_HYBRID_TRACE_CL=1`):
  - 630 CLs únicas; **todas** usan vtable incrustada en el propio objeto: `vtable_before = vtable_after = cl + 0x5d8`.
  - Primeras 8 CLs: `has_list6=true`, `has_list7=true`. Las 617 restantes: `hooked=true` (falso positivo) pero `has_list6=false`, `has_list7=false` (622 eventos con `has_list6:false`).
  - 3 eventos `reset_vtable_change`: `vtable_before = 0x7fffae93a720` (vtable estática de lista cerrada) -> `vtable_after = cl + 0x5d8` (vtable por instancia de lista abierta).

### Causa raíz exacta
1. `D3D12Core` de Agility SDK `1.620.2` (y posteriores) usa **vtable por instancia incrustada en el objeto** (`cl + 0x5d8`) para las command lists. En estado cerrado usa una vtable estática compartida (`0x7fffae93a720`) y al crear/abrir copia/usa la vtable incrustada.
2. En `v0.10.3`, `hk_cl_close` reengancha la vtable tras `Close()`; el primer `Close()` parchea la **plantilla estática** `0x7fffae93a720`. Las CLs creadas después nacen con una copia de esa plantilla ya modificada: sus slots 0 (`QueryInterface`), 2 (`Release`), Close, Reset, etc. ya contienen nuestros hooks.
3. `SlotTab::hook_slot` tenía un **early-return** `if current_fn == hook { return; }` **antes** de registrar `vt`/`orig`. Esa vtable nunca entraba en la tabla. Después, `orig_for(obj)` no la encontraba, caía al fallback y como `n != 1` devolvía `NULL`.
4. Con `orig_fn` devolviendo `None`, los hooks devolvían error/0 sin llamar al original:
   - `hk_cl_query_interface` -> `E_FAIL`: rompe `QI(List6/List7)` y cualquier QI interna de DXGI/driver.
   - `hk_cl_close` -> `E_FAIL` sin cerrar la CL: el command allocator no puede resetearse (`0x80004005`).
   - `hk_cl_reset` -> `E_FAIL` sin resetear la CL.
   - `hk_cl_release` -> `0` sin `Release` real.
   - `hk_dev_query_interface` -> `E_FAIL` si la vtable del device quedaba en la misma situación (p. ej. QI para `IDXGIDevice`), rompiendo `CreateSwapChainForHwnd` (`swap chain: not made 0x80004005`).
5. `cl_core_hooks_installed` veía `slot0 == hk_cl_query_interface` y, al fallar `QI(GraphicsCommandList)`, tomaba la lista como no gráfica (`COPY/VIDEO`) y devolvía `true`; por eso la traza reportaba `hooked=true` con `has_list6=false`.
6. Problemas secundarios del diseño anterior con vtables por instancia:
   - `VirtualProtect` sobre páginas de heap `PAGE_READWRITE` (donde vive `cl+0x5d8`) es innecesario y arriesgado; basta store atómico de 8 bytes.
   - `MAX_VTABLES=128` por `SlotTab` se agota con vtables efímeras por CL y descartaba silenciosamente hooks (aunque fuesen ya copiados de plantilla), degradando el emulador.

### Corrección `v0.10.4` (Rust y paridad 1:1 C++)
1. **`SlotTab` sin tope y con resolución canónica**:
   - Se elimina el array fijo `MAX_VTABLES` y el descarte silencioso.
   - Se guarda `canonical_orig` (primer original observado por slot) y un mapa dinámico `RwLock<HashMap<vt, orig>>` **solo** para vtables cuyo original difiere del canónico.
   - `orig_for(obj)` en O(1): lee `vt = *(obj)` y `cur = vt[slot]` atómicamente; si `cur != hook` devuelve `cur`; si `cur == hook` busca `vt` en el mapa dinámico y, si no está, devuelve `canonical_orig`. Nunca devuelve `NULL` para un slot hookeado.
   - `hook_slot`: si `cur == hook` no reescribe ni falla (la resolución canónica cubre la copia de plantilla); si `cur != hook`, fija `canonical_orig` si era el primero, consulta `VirtualQuery` y:
     * página ya escribible (`PAGE_READWRITE`, `PAGE_EXECUTE_READWRITE`, `PAGE_WRITECOPY`, `PAGE_EXECUTE_WRITECOPY`, sin `PAGE_GUARD`): **NO llama a `VirtualProtect`**; escribe con store atómico (interlocked x64).
     * página de solo lectura (`.rdata`): `VirtualProtect` temporal + store atómico + restauración de protección original.
     * registra `vt -> cur` en el mapa dinámico solo si `cur != canonical_orig`; si `cur == canonical_orig`, limpia cualquier entrada previa para `vt` (reutilización de dirección heap).
   - `unregister_vtable(vt)` elimina la entrada dinámica; `hk_cl_release` lo invoca al destruir la CL (refcount 0).
2. **`hook_command_list` / `QueryInterface`**:
   - Se mantienen hooks de `IUnknown::QueryInterface` en Device/CL con filtros de IID; `hk_dev_query_interface` reenvía exactamente y solo reengancha interfaces Device0..17 (nunca DXGI ni subobjetos), con post-hook idempotente (`device_direct_hooks_installed` / `cl_core_hooks_installed`) para no interferir con DXGI/swap chain.
   - `cl_core_hooks_installed`: si `QI(ID3D12GraphicsCommandList)` falla en una lista de tipo DIRECT/BUNDLE/COMPUTE devuelve `false` (ya no se enmascara como lista no gráfica); solo COPY/VIDEO_* pueden ser no gráficas con hooks IUnknown.
   - Reenganche tras `Reset()`/`Close()` (con traza `reset_vtable_change`/`close_vtable_change`) y en `ExecuteCommandLists`.
3. **Tests**:
   - Unitarios `SlotTab`: >300 vtables por instancia hookeadas sin tope; vtable copiada de plantilla ya parcheada resuelve el original canónico; vtable heap RW no llama `VirtualProtect` (contador); vtable read-only sí lo llama y restaura; originales no canónicos exactos y `unregister_vtable`.
   - Regresión `hooks.rs` sin GPU: copia de vtable parcheada -> QI/Close/Reset invocan originales y devuelven `S_OK`.
   - **Integración GPU real** (`mh-proxy`): `D3D12CreateDevice` + hook device -> ventana oculta -> `IDXGIFactory4` -> `CreateSwapChainForHwnd` -> `CreateCommandQueue` + hook -> `CommandAllocator::Reset` -> `CreateCommandList1` -> `Reset` -> `Close` -> `ExecuteCommandLists` -> fence wait -> `CommandAllocator::Reset`; todo `S_OK`.

### Portabilidad 1:1 a C++ `v0.10.4` (`refs/mesh-hybrid-cpp/src/proxy/proxy.cpp`)
1. Eliminar `kMaxVtables`/array fijo y el early-return por `cur == hook` sin registro en `HookSlot`/`OrigFor`.
2. Añadir `canonicalOrig` por `SlotTab`, mapa dinámico `unordered_map<void*, void*>` bajo lock solo para originales no canónicos, y fallback canónico en `OrigFor` cuando el slot ya es el hook.
3. En `HookSlot`: `VirtualQuery` -> si página escribible, `InterlockedExchangePointer` sin `VirtualProtect`; si no, `VirtualProtect` + exchange + restaurar. Limpiar/actualizar entrada dinámica según `cur == canonicalOrig`.
4. `Hk_ClRelease`: leer `VtablePtrOf(self)` antes del Release original y, con refcount 0, desregistrar la vtable de los `SlotTab` de CL (`UnregisterVtable`) antes/junto a `mh::emu::OnClDestroyed`.
5. `ClCoreHooksInstalled`: no devolver `true` si `QI(ID3D12GraphicsCommandList)` falla para listas DIRECT/BUNDLE/COMPUTE.
6. Mantener filtros `RiidIsDeviceQi`/`RiidIsHookableClQi` y post-hook idempotente en `Hk_ClQueryInterface`/`Hk_DevQueryInterface`.
7. Añadir tests equivalentes en `tests/cpp/test_v0103_hooks.cpp` / `test_v0103_contract.cpp` y `mesh_hooks_gpu` (secuencia swap chain + allocator reset + CL), y dejar `kMaxVtables` eliminado o documentado como obsoleto.

## Bloque 2 — Issue #2 parte 1: `mesh_warmer.exe` NVIDIA (`0x80070057`)

Causa raíz confirmada en C++ `v0.10.3` (`refs/mesh-hybrid-cpp/docs/HOTFIX_V0103_CONTRACT.md`): `mesh_warmer.exe` no exportaba `D3D12SDKVersion`/`D3D12SDKPath`; `SetSDKVersion` falla silenciosamente sin Windows Developer Mode y el proceso cae al runtime inbox (`System32\D3D12Core.dll`), que rechaza shaders SM 6.6 con `E_INVALIDARG` (`0x80070057`) en GTX 1060.

Portado a `crates/mh-warmer`:
1. Exportar `D3D12SDKVersion` (`u32`) y `D3D12SDKPath` (`*const c_char`) desde el PE `mesh_warmer.exe` (símbolos de datos con `/EXPORT:...,DATA`, sin imports estáticos prohibidos).
2. `ConfigureAgilitySdkExports` al inicio antes de cargar/usar D3D12: si se pidió Agility (`--sdk-version`/`--sdk-path`) y existe `<exe>\<sdkRel>\D3D12Core.dll`, activa exports; si no se pidió o falta el core, neutraliza (`version=0`, `path=""`) para runtime inbox.
3. `SetSDKVersion` solo como override/diagnóstico comprobando `HRESULT`; estado en `d3d12_sdk_status`.
4. Staging: el hijo copiado conserva los exports del PE y se copia el árbol `D3D12\` completo (incluido `D3D12SDKLayers.dll` cuando exista).
5. `--d3d12-debug` / `MESH_HYBRID_WARMER_DEBUG=1`: `D3D12GetDebugInterface` + `ID3D12Debug::EnableDebugLayer` antes del device; `ID3D12InfoQueue` tras crearlo; volcado de mensajes (severidad/ID/descripción) con prefijo `mesh_warmer[d3d12-debug]` al fallar un PSO; degradación limpia si falta la capa.
6. Modo `--d3d12-debug-smoke` (device + root signature mínima + PSO compute trivial bajo Debug Layer) y campos `d3d12_*` en `warmer_report.json` (`d3d12_core_path`, `d3d12_core_version`, `d3d12_debug*`, `d3d12_infoqueue_*`, `d3d12_sdk_status`).
7. Test de integración que ejecuta `mesh_warmer.exe --d3d12-debug-smoke` y exige `d3d12_infoqueue_errors == 0`.

## Bloque 3 — Issue #2 parte 2: benchmark GPU-agnóstico (`scripts/run_hito3_benchmark.ps1`)
- El script no contenía hashes de AMD hardcodeados; se refuerza la validación:
  - `Indirect`/`IndirectLarge`: cada repetición se compara contra la referencia CPU determinista (`bench_reference.py --compare`, `big_pixels_gt2 == 0`) y contra el hash directo obtenido en la misma sesión/GPU con warmups directos Rust (`rs_fallback` + `rs_fast`; fallo si no coinciden). Si `Standard`/`Large` se ejecutan en la misma invocación, se cruza además contra el hash Rust directo local de esa suite.
  - `results.json` añade `reference.direct_reference_hash` / `direct_reference_source` y, por config en indirect, `pixel_match.direct_reference_hash` / `direct_reference_match`.
- Reproducibilidad en clones limpios: resolución automática de insumos Rust Hito 5B desde `build\prep_hito5b\` o, si falta, desde `build\bench_*\work\warm_inputs_rs\` de ejecuciones previas; si no hay candidatos, error explícito con los parámetros `-RustBundlesSrc/-RustRegistrySrc/-RustSidecarRsSrc/-RustSidecarShSrc/-RustGfxStateSrc` y la receta warmup+prepare (sin parches manuales).

## Bloque 4 — Verificación previa a auditoría (`v0.10.4`)
- `Cargo.toml` workspace `version = 0.10.4` (features añadidas: `Win32_UI_WindowsAndMessaging`, `Win32_Graphics_Gdi` para la ventana oculta del test GPU).
- **Build/Tests (`build/verify_v0104/`):**
  - `cargo check --workspace`: OK, 0 warnings.
  - `cargo test --workspace`: **161 passed / 0 failed** (incluye `hooks_hundreds_of_per_instance_heap_vtables_without_limit`, `copied_patched_vtable_resolves_canonical_original`, `heap_rw_vtable_patches_without_virtual_protect_or_protection_change`, `gpu_swapchain_and_command_allocator_reset_sequence` y `d3d12_debug_smoke_inbox_zero_infoqueue_errors`).
  - `cargo clippy --workspace --all-targets -- -D warnings`: 0 warnings.
  - `cargo build --release -p mh-warmer -p mh-proxy`: OK.
- **Binarios release:**
  - `target\release\d3d12.dll`: **1 295 360 B**, **70 exports exactos** (69 nombres + `@99 [NONAME]`), **0 imports prohibidos** (`d3d12.dll`/`dxgi.dll`/`dxcompiler.dll`/`MSVCP140.dll`), SHA-256 `F63F7B6A5ED22B0B3F6AC0E2FD188BB04D9164923C3E26CD8C724B7905448036`.
  - `target\release\mesh_warmer.exe`: **1 409 536 B**, exports `D3D12SDKPath` + `D3D12SDKVersion`, **0 imports prohibidos**, SHA-256 `52774ED2EC4A2AF9DEF60D465AF52E8B0B920F37A25741C620A1337D1D1629DA`.
- **Samples oficiales 4/4** (`skipped=0`, `failed_files=0`, `exit=0`): `MeshletRender` FAST=1725, `MeshletInstancing` FAST=537, `MeshletCull` FALLBACK=1686, `DynamicLOD` FALLBACK=579 (`build/verify_v0104/samples_run.log`).
- **Smoke warmer:** `mesh_warmer.exe --d3d12-debug-smoke --quiet --report ...` (inbox + Debug Layer System32): `d3d12_debug=true`, `d3d12_debug_layer=true`, `d3d12_debug_status="enabled; infoqueue_attached"`, `d3d12_infoqueue_errors=0`, `psos_compiled=1`, exit 0. Con Agility local (`--sdk-version 618 --sdk-path .\D3D12\` + `D3D12Core.dll` v1.618.3): `d3d12_core_path` apunta al core local, `d3d12_sdk_status="exports_enabled; SetSDKVersion=ok"`; sin `D3D12Core.dll` neutraliza exports (`core_missing:...`) y degrada al inbox.
- **Benchmark rápido (`build/bench_v0104_quick2`, 3 reps; `MESH_HYBRID_CAPTURE=0`; hashes `0xc8ac65937b9d7649` / `0x46d12c32f7bd7fad` 100 % paridad):**
  - `Standard`: `rs_tier0_indexed` **11.91 µs** CPU 0.40 µs (−23.0 % vs `cpp_fast`) | `rs_dynamic` 13.47 µs / 0.52 µs (−12.9 % vs C++).
  - `Large`: `rs_tier0_indexed` **55.38 µs** / 0.44 µs (+2.84 % vs C++) | `rs_dynamic` 75.34 µs / 0.82 µs.
  - `ColdStartHeavy`: `rs_prewarmed` **3.430 ms** (per 0.214 ms; −17.06 % vs `cpp_prewarmed`), sonda `meta_hits=16/16`, `dxil_parses=0`, `lib_hits=32/32`, `rej=0`, `ign=0`.
  - `Indirect`/`IndirectLarge` (quick 1 rep, `build/bench_v0104_quick`): hashes directos de sesión `0xc8ac65937b9d7649` / `0x46d12c32f7bd7fad` validados contra CPU (`big_pixels_gt2=0`) y contra `Standard`/`Large`; `rs_fast` 134.51 µs / 57.60 µs.
- **Limpieza/reproducibilidad:** `git status -s refs/` vacío. Verificado en copia local sin `build\prep_hito5b` (renombrado temporalmente): `run_hito3_benchmark.ps1` resolvió los insumos desde `build\bench_v0104_quick\work\warm_inputs_rs` y completó `Standard` sin parches manuales (`build/verify_v0104/bench_resolve_test.log`).
- **Benchmark completo `v0.10.4` (`build/bench_v0104_clean`, 8 modos, 5 reps; `MESH_HYBRID_CAPTURE=0`, 100 % paridad):** `Standard` `rs_tier0_indexed` **10.96 µs / 0.38 µs CPU** (−14.39 % vs `cpp_fast`); `Large` **47.55 µs / 0.37 µs** (+1.16 % vs C++); `MultiDispatch` **10.41 µs / 0.39 µs** (0.00 % vs C++); `Indirect` **14.09 µs** (−3.21 %); `IndirectLarge` **56.23 µs** (+0.26 %); `AsMs` **11.01 µs** (−16.04 %); `ColdStart` **1.285 ms** (media 1.062 ms, min 0.440 ms; mediana +7.35 % vs C++ prewarmed por varianza del host); `ColdStartHeavy` **3.443 ms** (−8.69 % vs C++ prewarmed, −65.06 % vs `MeshEmu`). Sondas `dxil_parses=0`, `meta_hits=1/1` y `16/16`, `lib_hits=2/2` y `32/32`, `rej=0`; `Indirect`/`IndirectLarge` validados contra CPU (`big_pixels_gt2 == 0`) y hashes directos de sesión (`local_direct_reference_match=true`). Reporte en [`docs/BENCHMARK_V0104.md`](BENCHMARK_V0104.md).
- **Auditoría final `verifier`:** **APTO** (0 bloqueantes; B-1 documental README/HANDOFF resuelto y confirmado en re-auditoría; código, 161/161 tests, clippy, release, 70 exports, 0 imports prohibidos, `forbid(unsafe_code)` y `refs/` intacto).
