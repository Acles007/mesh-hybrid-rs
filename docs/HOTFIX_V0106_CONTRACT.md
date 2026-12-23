# Hotfix `v0.10.6` — Issue #1: `ExecuteIndirect` `0xC0000005`, `TopologyCache` hang / `Close`, `driver_pso_failure` y traza

- **Rama:** `fix/v0.10.6-execute-indirect-and-topo-hang` (base `master` `45bb3c9`, `v0.10.5`).
- **Compatibilidad binaria:** intacta (`ABI 11`, `MHMI v1`, `MHPL v1`, `pso_cache.bin` v2); `refs/` sin cambios.
- **Paridad de referencia:** C++ `v0.10.4` (`refs/mesh-hybrid-cpp`, `f788cd1`); causas raíz documentadas para portar 1:1 a C++ `v0.10.5`.
- **Evidencia:** `build/issue1_v0105/` (logs Run 1..4 + C++), `build/verify_v0106/`, `build/audit_v0106/` (re-auditoría final), `build/bench_v0106_final3/`.

## Bloque 1 — `ExecuteIndirect(DISPATCH_MESH)`: crash determinista `0xC0000005`

Evidencia: `nvwgf2umx.dll+0x6c0995 (read 0xffffffffffffffff, rcx=0xffffffffffffffff)` desde `hk_cl_execute_indirect`→`try_handle_execute_indirect_mesh` tras ~141–147 `dispatch_mesh` (idéntico en C++ `v0.10.4`, `run1`/`run4`); justo antes `larp_gpu::list: indirect execution: dropped ... stride=12 args=[[2,1,0,0]] max=1 ...`.

Causas raíz:
1. Rust no replicaba en `hk_dev_create_command_signature` el fallback C++: si el runtime rechaza `DISPATCH_MESH`, se debe reintentar con una firma stand-in `DISPATCH` (mismo layout/stride/root signature) y registrar la firma como mesh para interceptarla siempre en `ExecuteIndirect`.
2. `hk_cl_execute_indirect` podía reenviar `ExecuteIndirect` nativo con `pCommandSignature = null` / firma no registrada.
3. `make_emu_cl_ops` cacheaba `EmuClOps` globalmente por puntero de vtable (`FAST_VTBL/FAST_OPS` + `CACHE`) sin invalidar al reutilizarse objetos/vtables por instancia (`cl + 0x5d8`) y sin distinguir el tipo/estado de CL (COPY↔DIRECT), pudiendo invocar `orig_*` obsoletos.
4. `try_handle_execute_indirect_mesh` no validaba de forma exhaustiva layout/stride/rango/PSOs degradados/variantes antes de llamar al driver.

Cambios:
- `crates/mh-proxy/src/hooks.rs` / `slottab.rs`:
  - `desc_has_dispatch_mesh` con validación de punteros y tope 64 argumentos.
  - Fallback `CreateCommandSignature(DISPATCH_MESH)` → stand-in `DISPATCH` con log `emu: CreateCommandSignature(DISPATCH_MESH) rechazado ...; stand-in DISPATCH -> ...`; registro con `has_mesh && SUCCEEDED(hr)`; nunca se lee `*pp_sig` en fallo.
  - `hk_cl_execute_indirect`: `sig == null` retorna fail-safe sin llamada nativa (`emu: ExecuteIndirect(sig=null) omitido (fail-safe)`); `NotMesh` sólo reenvía con `sig` no nulo.
  - `EmuClOps` cacheado por `(cl_addr, vtable actual)` con invalidación en Release/Reset/Close/ClearState/creación.
- `crates/mh-emu/src/engine.rs`:
  - Validación completa previa al driver: layout soportado, `byte_stride` 4..=512 múltiplo de 4, `max_count` 0..=4096, `mesh_offset` dentro del récord, `args`/`count_buf` alineados/en rango/VA no nula/heap != READBACK, PSO no rechazado/degradado (dummy/null_vs sin variante), `game_rs` coincidente, `compute_rs/gfx_rs` no nulos, `emu_* >= 0`, `cs/gfx` presentes, `scratch/zero_blob/dispatch_sig/draw_indexed_sig/norm_buf/count_prep_*/draw_rec_buf/as_*` presentes.
  - `indirect_skip(reason)` con log throttled `emu: ExecuteIndirect(DISPATCH_MESH) omitido (...)` y retorno `Failed` (sin passthrough).
  - `get_or_create_internal_sig` reforzado: valida `create_command_signature`/`target_rs`/tail (`DISPATCH=12`, `DRAW_INDEXED=20`), prefijo/stride ≤512, tope 4096 y fingerprint de layout en la clave.
  - Tests unitarios con COM/ops falsas (stride/max_count/offset/count_buf/PSO degradado/firma inválida; 0 llamadas a `exec_indirect` en rechazo) y test GPU ExecuteIndirect mesh con Debug Layer 0/0.

## Bloque 2 — `Close() = 0x80004005` (Run 2) y `0x887A0006 DEVICE_HUNG` en `TopologyCache` (Run 3 / C++)

Evidencia: en `run2_defaults_on` el CL `0x21c835c3230` reutilizó la misma vtable heap `0x21c835c3808` (`cl+0x5d8`) pasando de COPY (type 3) a DIRECT (type 0); `Close()` devolvió `0x80004005` con vtable final en plantilla estática. En `run3_fusion_off_topo_on` y `cpp-0.10.4-default` la GPU cuelga (`0x887A0006`) tras 20/30 misses consecutivos de `TopologyCache` (`x=130`, `max_prims=128`, `bytes=100608`, `compact=true`).

Causas raíz:
1. `SlotTab::orig_for` resolvía slots ya parcheados (copias de plantilla/reuso de vtable) con un `canonical_orig` global por slot, que puede pertenecer a otra vtable/estado/tipo de CL → `Close`/métodos llamaban al original equivocado (`E_FAIL`).
2. `make_emu_cl_ops` reutilizaba ops de una vtable reciclada.
3. Faltaba paridad de tracking con C++: `on_cmd_close` no existía y `on_cmd_set_root_signature` no limpiaba `emu_bound_gfx_rs/compute_rs/args_ver/off_valid` (podía omitirse el rebind de root signature en la ruta emulada).
4. `TopologyCache`: sin guardas de límites dispatching (`num_blocks > 65535`, dims >65535, R16 `max_verts*groups > 65536`, desbordes de offsets/tamaño), sin validación/clamp de `resolved_index_count`, sin fail-safe si el CL usa Enhanced Barriers, y los recursos evictos/invalidados se destruían inmediatamente pudiendo estar aún en uso por GPU (UAF/lifetime).

Cambios:
- `crates/mh-proxy/src/slottab.rs` / `hooks.rs`:
  - Las plantillas de vtable en imagen (`MEM_IMAGE`) ya no se parchean in-place: se clona una vtable privada por objeto (tamaño según interfaces validadas; hasta List10=86 slots, no-gráficas 32) y se libera al destruir el CL; las vtables heap por instancia se parchean in-place registrando el original exacto por vtable (actualizado si la misma dirección cambia de contenido).
  - `unregister_cl_vtable`, mapa `cl -> heap_vt` y limpieza de vtables privadas en Release; invalidación de caché de ops en Release/Reset/Close.
  - `hk_cl_close` llama a `mh_emu::track::on_cmd_close` si `SUCCEEDED(hr)`.
  - `hk_cl_barrier` (Enhanced Barriers) llama a `mh_emu::track::on_cl_enhanced_barrier(self_)`.
- `crates/mh-emu/src/track.rs`:
  - `ClState::enhanced_barriers_seen`, `on_cl_enhanced_barrier`, `on_cmd_close`.
  - `on_cmd_set_root_signature` limpia `emu_bound_gfx_rs/args_ver/off_valid` (graphics) y `emu_bound_compute_rs/off_valid` (compute), paridad C++.
- `crates/mh-emu/src/topo_cache.rs` / `engine.rs`:
  - `plan_topo_miss` puro con guardas: `num_blocks > 0 && <= 65535`, `nx/ny/nz <= 65535`, R16 `max_verts * groups <= 65536`, overflow checked de `max_indices/args_off/blocks_off/alloc_bytes` (u32), `max_indices*2 <= K_SCRATCH_CAP`.
  - Clamp de `resolved_index_count` (`> 0 && <= max_indices`; si no, warn y usar `max_indices`).
  - TopologyCache omitido fail-safe a FAST dinámico si `enhanced_barriers_seen` (`emu: TopologyCache omitido (enhanced_barriers)`).
  - Retención deferred (`pending_release`) de entradas evictas/invalidadas/reemplazadas estampadas con el siguiente fence de submission (`u64::MAX` si no hay fence), liberadas sólo al completar el fence (`drain_released`).
  - Validación de entrada cacheada en hit (VA/size/fmt) y VAs de buffers nuevos != 0.
  - Tests unitarios de límites (incluye caso forense `x=52`/`130`, `bytes=40448/100608`, `num_blocks>65535`, overflow R16) y de cola/fence deferred.
  - Test GPU `crates/mh-warmer/tests/gpu_block2_topo_debug_layer.rs` con D3D12 Debug Layer: (a) CL VS+PS normal con FUSION+TOPO on y Reset/Close repetidos → `Close()==S_OK`; (b) 6 misses `x=130`, `compact=true`, `bytes=100608`, presupuesto 1 MiB (evicciones + retención deferred) sin hang; fail-safe Enhanced Barriers; y PSO convertido con root signature que lleva todos los `DENY_*`; todo con `infoqueue_errors=0 warnings=0`.

## Bloque 3 — `driver_pso_failure` `0x80070057` y clave duplicada `cl_trace`

Evidencia: 451 layouts únicos fallan `gfx_fast` `E_INVALIDARG` (226 también `gfx_fallback`); todos tienen PS y agrupan 100 % por `root_sig_hash` (207 root sigs fallan todos sus layouts, 103 funcionan todos, 0 mixtos); `ps_lowered=0`, `needs_lower16=0`.

Causa raíz: la variante GFX/host de root signature sólo limpiaba `DENY_VERTEX|DENY_HULL`; conservaba `DENY_PIXEL/DOMAIN/GEOMETRY/AMPLIFICATION/MESH` y no añadía `ALLOW_INPUT_ASSEMBLER_INPUT_LAYOUT`. El stream convertido además podía arrastrar un `INPUT_LAYOUT` no vacío del pipeline mesh y los sidecars `.gfx.bin` del warmer mantenían los flags antiguos.

Cambios:
- `crates/mh-d3d12-raw/src/types.rs`: constantes `ALLOW_INPUT_ASSEMBLER_INPUT_LAYOUT (0x1)`, `DENY_DOMAIN (0x8)`, `DENY_GEOMETRY (0x10)`, `DENY_PIXEL (0x20)`, `ALLOW_STREAM_OUTPUT (0x40)`, `DENY_AMPLIFICATION (0x100)`, `DENY_MESH (0x200)`.
- `crates/mh-emu/src/root_sig.rs`: `gfx_root_signature_flags` limpia todos los `DENY_*_SHADER_ROOT_ACCESS`, añade `ALLOW_INPUT_ASSEMBLER_INPUT_LAYOUT`, preserva `ALLOW_STREAM_OUTPUT` y flags heap-direct; se aplica a la variante GFX y a `build_host_root_signature_blob`; compute conserva sólo heap flags; `RsEmuInfo`/`RootSigRewrite` guardan `orig_flags`/`gfx_flags`; tests.
- `crates/mh-emu/src/engine.rs` / `stream.rs`:
  - `emu_base_stream`: descarta `INPUT_LAYOUT` del stream mesh y añade un `INPUT_LAYOUT` vacío canónico antes de `ROOT_SIGNATURE` (misma posición que el warmer); `pod_stream` sigue usando los bytes raw para `gfx_aux_hash`/`meta_index`/`pso_cache v2` (sin cambio de claves/ABI); `FLAGS` saneados a bits conocidos.
  - Diagnóstico en fallos `create_gfx_pso`/zero-parse: `emu: driver_pso_failure_detail stage=... layout=... subobjs=[...] rs_flags=0x... orig_rs_flags=0x... flags=... ps_len=... input_layout_elems=...`.
  - Helpers/tests en `stream.rs` (`describe_subobjects`, `subobject_types`, `has_input_layout`, `read_flags`, `append_empty_input_layout`, `sanitize_gfx_pipeline_flags`, `inspect_stream_bytes`).
- `crates/mh-warmer/src/d3d12.rs`: normaliza sidecars `.gfx.bin` al cargar (`rewrite_root_signature_flags` vía `D3D12CreateVersionedRootSignatureDeserializer` + `D3D12SerializeVersionedRootSignature`), usa el mismo orden de stream (`INPUT_LAYOUT` vacío + `ROOT_SIGNATURE` + PS/VS/topología), sanea `FLAGS` del `gfx_state.bin` y genera `emit_sample_root_signatures` con flags GFX nuevos; test `rs_flag_normalization_and_sample_rs_and_gfx_state_sanitize`.
- `crates/mh-proxy/src/hooks.rs`: `cl_trace` usa `"cl_type":<typ>` (un único `"type":"cl_trace"`); escritura de `capture.jsonl` serializada con `mh_emu::cache::capture_file_lock()` compartido con `capture_log`.
- `scripts/run_hito3_benchmark.ps1`: versión/milestone `0.10.6` / `Hito 6.6`, schema `mesh-hybrid-rs-bench-v0106`.

## Verificación (`v0.10.6`)

- `cargo check --workspace`: 0 warnings.
- `cargo test --workspace`: **184 passed / 0 failed** (21 bloques, 0 ignorados), incluidos nuevos tests de ExecuteIndirect, TopoCache, Close/Reset, flags/stream y `gpu_block2_topo_debug_layer` (`infoqueue_errors=0 warnings=0`).
- `cargo clippy --workspace --all-targets -- -D warnings`: 0 warnings.
- `cargo build --release -p mh-warmer -p mh-proxy`: OK.
- `target\release\d3d12.dll`: **1 328 128 B**, **70 exports exactos** (69 nombres + `@99 [NONAME]`), **0 imports prohibidos**, SHA-256 `66F2A4161329AEABEB678AD2538058E488FF4157E3A37B3F54F2B644BD96E9E8`.
- `target\release\mesh_warmer.exe`: **1 414 144 B**, exports `D3D12SDKPath` + `D3D12SDKVersion`, **0 imports prohibidos**, SHA-256 `1856E8F1F7A178B28250EC79D92C362E4CFA5D76545853E09F2E3BFA24EE2F39`.
- **4/4 samples oficiales** (re-ejecución final en `build/audit_v0106/samples_run.log`, `exit=0`, `skipped=0`, `failed_files=0`, `psoFailed=0`): `MeshletRender` `FAST=1749`, `MeshletInstancing` `FAST=583`, `MeshletCull` `FALLBACK=1722`, `DynamicLOD` `FALLBACK=580`.
- **Benchmark completo `v0.10.6` (8 modos, reps por defecto 5/3, `MESH_HYBRID_CAPTURE=0`, 100 % paridad píxeles, sin ficheros `failed/`):** [`docs/BENCHMARK_V0106.md`](BENCHMARK_V0106.md) y [`docs/benchmark_v0106_results.json`](benchmark_v0106_results.json).
  - `Standard`: `rs_tier0_indexed` **11.46 µs GPU / 0.39 µs CPU** (−22.47 % vs `MeshEmu` VS, −13.51 % vs `cpp_fast`); `rs_dynamic` 12.88 µs (−12.83 % / −2.76 %).
  - `Large`: `rs_tier0_indexed` **49.94 µs GPU / 0.43 µs CPU** (−31.56 % vs `MeshEmu` VS, +0.80 % vs `cpp_fast`); `rs_dynamic` 61.42 µs (−15.83 % / +23.97 %).
  - `MultiDispatch`: `rs_tier0_indexed` **104.10 µs** (0.00 % vs `cpp_fast`, −22.46 % vs `MeshEmu`, `topo_cache=hit 31, miss 1`); `rs_dynamic` 111.76 µs (`fused=32`, `max_batch=32`).
  - `Indirect`: `rs_fast` **20.13 µs** (−2.72 % vs C++ FAST), `rs_fallback` 20.05 µs (−3.13 %); `IndirectLarge`: `rs_fast` **57.39 µs** (−1.52 %), `rs_fallback` 127.15 µs (+118.18 %); `AsMs`: `rs_asms` **28.79 µs** (−42.61 %). `Indirect`/`IndirectLarge` validados contra CPU (`big_pixels_gt2 == 0`) y hashes directos de sesión (`local_direct_reference_match=true`).
  - `ColdStart`: `rs_prewarmed` **0.505 ms** (−46.46 % vs `MeshEmu` cold, −7.30 % vs `cpp_prewarmed`); `ColdStartHeavy`: **3.277 ms** (−69.43 % / −26.19 %). Sondas: `meta_hits=1/1` y `16/16`, `lib_hits=2/2` y `32/32`, `dxil_parses=0`, `pso_cache_hits=0`, `rej=0`, `ign=0`.
- `git status -s refs/` vacío; `refs/` intacto. `#![forbid(unsafe_code)]` intacto en `mh-abi`/`mh-dxil` (sin cambios en el hotfix).
- **Nota de publicación:** tras publicar `v0.10.6`, verificar assets con `gh release view v0.10.6 --json assets` (SHA-256 anteriores). Validación física en GTX 1060 queda pendiente en host remoto (Run 1..4 con la nueva DLL).
