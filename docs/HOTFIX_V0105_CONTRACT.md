# Hotfix `v0.10.5` — Vida útil del blob de `CreatePipelineLibrary` e higiene D3D12 Debug Layer

- **Rama:** `fix/v0.10.5-pipelib-blob-lifetime` (base `master` `86c7dd5`, `v0.10.4`).
- **Compatibilidad binaria:** intacta (`ABI 11`, `MHMI v1`, `MHPL v1`, `MHPC v2`); `shared/` sin cambios.
- **Estado:** implementado, verificado, auditado (`verifier` APTO), publicado como `v0.10.5`; benchmark completo de 8 modos en [`docs/BENCHMARK_V0105.md`](BENCHMARK_V0105.md) y [`docs/benchmark_v0105_results.json`](benchmark_v0105_results.json). Evidencia de verificación en `build/verify_v0105/`, `build/audit_v0105/` y `build/bench_v0105_final3/`.
- **Paridad de referencia:** fix C++ `v0.10.4` (`refs/mesh-hybrid-cpp`, commit `f788cd1`, `docs/HOTFIX_V0104_CONTRACT.md`).

## Bloque 1 — Retención del blob de `CreatePipelineLibrary` y diagnósticos

Causa raíz (Issue #2): `ID3D12Device1::CreatePipelineLibrary` no copia el búfer `pLibraryBlob`; el driver mantiene el puntero crudo mientras viva `ID3D12PipelineLibrary1`. En Rust el blob se liberaba al salir del bloque de `init_pso_cache_locked`.

1. `crates/mh-emu/src/cache.rs`:
   - `PsoCacheDeviceState` añade `pipe_lib_blob: Box<[u8]>` (heap de dirección estable, nunca reasignado) declarado después de `pipe_lib`.
   - `Drop` explícito libera `self.pipe_lib = None` antes de soltar campos: orden estricto `Release()` COM de la librería → liberación del blob.
   - En `init_pso_cache_locked` el blob MHPL v1 se mueve a `st.pipe_lib_blob` antes de `CreatePipelineLibrary`; en fallo se limpia (`Box::default()`), se libera cualquier puntero devuelto y se registra `driver_pso_failure`. Si es `DEVICE_REMOVED` (o falla `GetDeviceRemovedReason`) sale sin usar `pso_cache.bin`; si es recuperable degrada a `pso_cache.bin` v2.
   - Helpers `hr_symbolic_name`, `removed_reason_name`, `query_device_removed_reason` (slot 37 de `ID3D12DeviceVtbl`, `OpaqueSlot` transmutado con `// SAFETY:`), `is_device_removed_hr`, `removed_reason_field`, `log_driver_pso_failure` y `pso_stage_name`.
2. `crates/mh-emu/src/engine.rs`:
   - Diagnósticos `driver_pso_failure` y parada temprana (paridad C++ v0.10.4) ante `DEVICE_REMOVED` en `create_cs_pso`, `create_gfx_pso`, `create_dummy_compute_pso`, `try_create_stream_fallback` y ruta Zero-Parse (`cs_fast`/`gfx_fast`/`gfx_tier0`), sin reintentos en bucle ni caída a ruta completa desde la ruta Zero-Parse si el device quedó removido.
   - Fallo de `pso_cache` con detalle de `removed_reason` y reintento único sin `CachedPSO` solo cuando el error no es `DEVICE_REMOVED`.
3. Warmer: `CreatePipelineLibrary(ptr::null(), 0)` (librería vacía) auditado sin blob que retener; `tests/gpu_warm.rs` mantiene `pl_file` vivo hasta soltar `pl`.
4. Tests unitarios (`cache.rs`): dirección/contenido estables del `Box<[u8]>` al mover el estado, `Release()` exactamente una vez con COM falso, y tablas de nombres HRESULT/removed reason.

## Bloque 2 — Higiene D3D12 Debug Layer

1. `GetGPUDescriptorHandleForHeapStart`: sin llamadas runtime en `mh-emu`/`mh-proxy` (solo definición vtable/test ABI en `mh-d3d12-raw`); no requiere cambios.
2. `crates/mh-emu/src/engine.rs` (TopologyCache miss): `rawIb` se crea en `D3D12_RESOURCE_STATE_COMMON` y transiciona de inmediato con `ResourceBarrier` a `D3D12_RESOURCE_STATE_UNORDERED_ACCESS` (elimina warning 1328); resto de `create_buf` auditados con estados iniciales legales.
3. Test GPU real `crates/mh-warmer/tests/gpu_coldstart_debug_layer.rs`: warmer CLI `--prepare` + warm para generar `pipeline_lib.bin` + `meta_index.bin` + `pso_cache.bin`; device fresco con `ID3D12Debug` + `ID3D12InfoQueue`; `mh_emu::on_device_created` carga los 3 caches y verifica `pipe_lib_blob` estable/no vacío; ejecuta ColdStart Zero-Parse + `DispatchMesh` real (TopologyCache miss) con `infoqueue_errors=0`, `warnings=0`.
   - Salida: `gpu_coldstart_debug_layer ok: pipe_lib_entries=5 blob_bytes=1732 pso_cache_blobs=5 infoqueue_errors=0 warnings=0`.

## Bloque 3 — Verificación previa a auditoría

- `Cargo.toml` workspace `version = "0.10.5"`; `mh-warmer` añade `mh-emu` como `dev-dependency`.
- `cargo check --workspace`: 0 warnings.
- `cargo test --workspace`: **165 passed / 0 failed** (20 bloques `test result: ok`, 0 ignorados).
- `cargo clippy --workspace --all-targets -- -D warnings`: 0 warnings.
- `cargo build --release -p mh-warmer -p mh-proxy`: OK.
- `target\release\d3d12.dll`: **1 307 648 B**, **70 exports exactos** (69 nombres + `@99 [NONAME]`), **0 imports prohibidos**, SHA-256 `96FE0C9F218878C6ED898BDE47D7F90DD19E3A53A85B60DE457D2D2377F896A6`.
- `target\release\mesh_warmer.exe`: **1 409 536 B**, exports `D3D12SDKPath` + `D3D12SDKVersion`, **0 imports prohibidos**, SHA-256 `D0FEB30911CCDE5154AAA06576DB88EE6AAD9C03F39495AF89213AEF7C8A60AF`.
- **4/4 samples oficiales:** `MeshletRender` `FAST=1740`, `MeshletInstancing` `FAST=580`, `MeshletCull` `FALLBACK=1716`, `DynamicLOD` `FALLBACK=579`; todos `exit=0`, `skipped=0`, `failed_files=0`, `psoFailed=0`.
- **Interop `Rust v0.10.5 ↔ C++ v0.10.4`:** `meta_index.bin` (15 036 B, SHA-256 `1BE8C80DE9A15B501A2E8F0CA84D9FC317FB275952AF1E5F2B81C66A2131FBCB`) y `pso_cache.bin` (5 104 B, SHA-256 `48E8C2D04F2B272207BA4FEFFB78A0A91190E1E1DD6B3BA7ECAF63B1FD572026`) byte a byte idénticos entre warmers; `pipeline_lib.bin` 1 820 B MHPL v1 válido en ambos; warmers 5/5 PSOs/0 fallos (`exports_enabled; SetSDKVersion=ok`); cross-runs `cpp_to_rs`/`rs_to_cpp`: `meta_hits=1/1`, `pipeline_lib_hits=2`, `dxil_parses=0`, `pixel_hash=0xc8ac65937b9d7649`, `covered_pixels=51044`, `out.rgba` SHA-256 `B3496243F669A837BABC9CA0FDDBE1064E98BEF9DD7F1743478B38F521D9DAAA` idéntico y PASS CPU.
- **Regresión rápida (`Standard`/`Large`/`ColdStartHeavy`, 2 reps, `MESH_HYBRID_CAPTURE=0`):** `Standard` `rs_tier0_indexed` **10.64 µs** (−19.06 % vs `cpp_fast`), `Large` **46.87 µs** (−4.53 % vs `cpp_fast`), `ColdStartHeavy` `rs_prewarmed` **3.813 ms** vs `cpp_prewarmed` **11.450 ms**; sonda `meta_hits=16/16`, `lib_hits=32/32`, `dxil_parses=0`, `rej=0`, `ign=0`; paridad de píxeles PASS.
- **Benchmark completo `v0.10.5` (8 modos, reps por defecto 5/3; `MESH_HYBRID_CAPTURE=0`, 100 % paridad píxeles):** [`docs/BENCHMARK_V0105.md`](BENCHMARK_V0105.md) y [`docs/benchmark_v0105_results.json`](benchmark_v0105_results.json). `Standard` `rs_tier0_indexed` **10.56 µs** (−25.75 % vs `MeshEmu`, −16.14 % vs `cpp_fast`); `Large` **47.22 µs** (−35.50 % / −2.26 %); `MultiDispatch` **104.09 µs** (0.00 % vs `cpp_fast`); `Indirect` **20.56 µs** (−8.04 %), `IndirectLarge` **57.66 µs** (+0.14 %), `AsMs` **61.43 µs** (+1.35 %); `ColdStart` `rs_prewarmed` **0.668 ms** (−66.45 % vs `MeshEmu`, −43.56 % vs C++ prewarmed); `ColdStartHeavy` **7.546 ms** (−54.28 % / −24.36 %). Sondas `meta_hits=1/1` y `16/16`, `lib_hits=2/2` y `32/32`, `dxil_parses=0`, `rej=0`, `ign=0`. `Indirect`/`IndirectLarge` validados contra CPU (`big_pixels_gt2 == 0`) y hashes directos de sesión (`local_direct_reference_match=true`). Ejecución con copia C++ fijada (`-CppRepoRoot build\verify_v0105\cpp_shim`, mismo binario C++ `e4ceb232...` y caché Hito 5B coincidente; la caché del hermano se había regenerado con layouts distintos en este host).
- `git status -s refs/` vacío; `refs/` intacto. Auditoría final `verifier`: **APTO** (0 bloqueantes). Evidencia: `build/verify_v0105/`, `build/audit_v0105/`, `build/bench_v0105_final3/`.
- **Nota de publicación:** release `v0.10.5` publicado con `d3d12.dll` y `mesh_warmer.exe`; verificado con `gh release view v0.10.5 --json assets` (SHA-256 coincidentes con los anteriores). Validación en GTX 1060 física queda pendiente en host remoto.
