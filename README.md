# mesh-hybrid-rs

Port a **Rust** de [`mesh-hybrid`](https://github.com/Acles007/mesh-hybrid) (base C++ v0.8.0): proxy híbrido de DirectX 12 para ejecutar contenido con **Mesh Shaders** (`DispatchMesh`) y **Amplification Shaders** (`AS + MS`, incluyendo topología `LINE`) en GPUs sin soporte hardware de DirectX 12 Ultimate (AMD Vega/GCN, Polaris, RDNA 1, NVIDIA Pascal/GTX 10, etc.).

El proyecto unifica en un único workspace Cargo las mismas tres capas del original:

1. **Traducción DXIL híbrida (`mh-dxil`):** parser/rewriter puro de bitcode LLVM 3.7 y contenedores `DXBC` que traduce `ms_6_x`/`as_6_x` a `cs_6_x`/`vs_6_x` (`FALLBACK` con packed-vertex FP16 opcional, `FAST_R16_DIRECT`, `FAST_R16_COMPACTED`, `FAST_R32_LEGACY`, `AS + MS`, `TRIANGLE`/`LINE`) y `ms` a `vs` pull Tier-0 (`pull_vs`), con política `nan_free`, `lower16` y `packed_attr`.
2. **Precalentador offline de PSOs (`mh-warmer`, tipo SCSKiller):** implementado en el Hito 2 (`mesh_warmer.exe`, paralelismo con `rayon`, 6 etapas `CsFast`, `CsFallback`, `GfxFast`, `GfxFallback`, `AsCs`, `VsTier0`, `NullVs`, `--target-exe`, `pso_cache.bin` v2 y `pipeline_lib.bin` MHPL v1).
3. **Emulación en runtime + registro de IDs (`mh-emu` / `mh-proxy`):** completado en el Hito 3 (`d3d12.dll` proxy 100 % Rust con hooks COM, `DispatchMesh`/`ExecuteIndirect(DISPATCH_MESH)` hasta 64 args, `FAST_R16`, `FALLBACK` con stride dinámico, `AS + MS`, `LINE`, `PipelineLibrary1`, `meta_index.bin` `MHMI` v1, *barrier fusion* y resolución O(1) sobre `mesh_registry.bin` ABI 11).

Estado actual: **Hitos 0-6 completados + hotfix `v0.10.8` (Issue #1: estabilidad in-game, flicker/draws perdidos y FPS en `TOPO_CACHE=auto/off`)**. `mh-abi` y `mh-dxil` siguen implementados al 100 % en Rust seguro (`#![forbid(unsafe_code)]`) sin cambios; `mh-d3d12-raw` mantiene `ComPtr<T>`, vtables D3D12/DXGI y loaders dinámicos (`d3d12.dll`, `dxgi.dll`, `dxcompiler.dll`); `mh-warmer` (`mesh_warmer.exe`, **1 414 144 B**, exports `D3D12SDKVersion`/`D3D12SDKPath`, **0** imports prohibidos) incluye `--prepare` y normalización de sidecars `.gfx.bin`; y `mh-emu` + `mh-proxy` (`d3d12.dll`, **1 361 408 B**, **exactamente 70 exports**, **0** imports prohibidos) incorporan el hotfix `v0.10.8`: retiro diferido de `TopologyCache` por `last_used_fence`/`pending_uses` sellado con `topo_fence` en `ExecuteCommandLists` (y cancelación en Reset/Destroy no enviados + `on_device_destroyed`), presupuesto estricto con puerta de admisión `can_admit_batch` (`active+pending <= max_bytes`, pendientes no reclamables), upload ring multi-bloque creciente con liberación por fence (hasta 32 bloques / 32 MiB), fusión efectiva con root args diferidos (`cl_emu_active` en los 12 setters `Set*Root*`), fallback de chunks sin duplicados, writer persistente de `capture.jsonl` (sin `open`/`close` por línea) y caché negativa de fallos PSO `E_INVALIDARG` por device; pasan **212/212 tests** (25 bloques, 0 ignorados) con tests GPU Debug Layer `0/0` nuevos (fusión con root constants/CBVs variables y >2 MiB; upload ring >4096 slots across-frames), **4/4 samples oficiales `D3D12MeshShaders`** (`exit=0`, `skipped=0`, `failed_files=0`, `psoFailed=0`, `err=0`, `warn=0`) y benchmark completo de 8 modos (`Standard` `rs_tier0_indexed` **10.96 µs GPU / 0.57 µs CPU**, `Large` **47.83 µs**, `ColdStartHeavy` `rs_prewarmed` **3.334 ms**; sondas `meta_hits=16/16`, `lib_hits=32/32`, `dxil_parses=0`, `rej=0`, `ign=0`). Detalle forense y contrato de portabilidad a C++ en [`docs/HOTFIX_V0108_CONTRACT.md`](docs/HOTFIX_V0108_CONTRACT.md) y resultados en [`docs/BENCHMARK_V0108.md`](docs/BENCHMARK_V0108.md).

## Estructura del repositorio

| Ruta | Contenido |
| :--- | :--- |
| `crates/mh-abi/` | Contratos binarios 100 % seguros y sin dependencias externas: `mesh_registry.bin` v1 (ABI 11), `pso_cache.bin` v2, `pipeline_lib.bin` MHPL v1, `meta_index.bin` `MHMI` v1, CRC-32 IEEE, SHA-256, SplitMix64, FNV-1a y `layout_hash`. |
| `crates/mh-dxil/` | Parser/rewriter DXIL LLVM 3.7 puro (`#![forbid(unsafe_code)]`): `dxbc`, `bitcode`, `ir`, `meta`, `convert_ms` (magic `udiv` + DCE), `convert_as`, `pull_vs`, `static_topo`; reescritura `MS -> CS/VS`, `AS -> CS`, `MS -> VS` pull Tier-0, packed-vertex FP16 Tier-1. |
| `crates/mh-d3d12-raw/` | `ComPtr<T>`, GUIDs/CLSIDs del SDK `10.0.26100.0`, tipos `#[repr(C)]`, vtables COM D3D12/DXGI (`ID3D12QueryHeap`) exactas con tests `offset_of!`, cargadores dinámicos (`d3d12.dll`, `dxgi.dll`, `dxcompiler.dll`) y helper COM de DXC (`dxc.rs`). |
| `crates/mh-emu/` | Motor de emulación: `ClState`, `stream`, `logic`, `cache`, `root_sig`, `standin`, `topo_cache` (`Tier-0 Indexed` LRU 64 MiB por defecto, tope duro 2048 MiB y puerta estricta de admisión), `engine` (`MS`, `FAST_R16`, `FALLBACK` con stride dinámico y packed FP16, `AS + MS`, `LINE`, `TIER0` pull-VS opt-in, `ExecuteIndirect` hasta 64 argumentos, *barrier fusion*). |
| `crates/mh-proxy/` | Proxy `cdylib` → `d3d12.dll`: exports `.def` (70 symbols), 66 thunks `global_asm!`, `SlotTab` thread-safe, hooks COM y carga diferida Agility SDK. |
| `crates/mh-warmer/` | Precompilador offline `mesh_warmer.exe`: CLI compatible con C++ v0.8.0, 6 etapas (`CsFast`, `CsFallback`, `GfxFast`, `GfxFallback`, `AsCs`, `VsTier0`), `NullVs`, `rayon`, `--target-exe`, `pso_cache.bin` v2, `pipeline_lib.bin` MHPL v1 y `meta_index.bin`. |
| `scripts/` | Suites reproducibles de benchmark Hito 2 (`run_hito2_benchmark.ps1`) y Hito 3–6 (`run_hito3_benchmark.ps1`, 8 modos Rust `Tier-0 Indexed`/`Dynamic` vs C++ vs `MeshEmu` + sonda `rs_prewarmed`). |
| `docs/` | Plan maestro (`RUST_PORT_PLAN.md`), mapa DXIL (`HITO1_DXIL_MAP.md`), diseños (`HITO5_TIER0_DESIGN.md`, `HITO6_TIER0_INDEXED_DESIGN.md`), contratos de hotfix (`HOTFIX_V0104_CONTRACT.md`, `HOTFIX_V0105_CONTRACT.md`, `HOTFIX_V0106_CONTRACT.md`, `HOTFIX_V0107_CONTRACT.md`, `HOTFIX_V0108_CONTRACT.md`), análisis y benchmarks (`BENCHMARK.md`, `BENCHMARK_HITO2.md`, `BENCHMARK_HITO3.md`, `BENCHMARK_HITO5A.md`, `BENCHMARK_HITO5B.md`, `BENCHMARK_HITO6.md`, `BENCHMARK_V0102.md`, `BENCHMARK_V0103.md`, `BENCHMARK_V0104.md`, `BENCHMARK_V0105.md`, `BENCHMARK_V0106.md`, `BENCHMARK_V0107.md`, `BENCHMARK_V0108.md`, JSONs saneados). |
| `refs/` | **No versionado** (solo lectura local). Checkout de referencia `mesh-hybrid` C++ usado para validación cruzada. |

## Estado por hitos

| Hito | Crate(s) | Estado |
| :--- | :--- | :--- |
| Hito 0 — Andamiaje + `mh-abi` + base `mh-d3d12-raw` | workspace, `mh-abi`, `mh-d3d12-raw` | ✅ Completado |
| Hito 1 — Parser/Rewriter DXIL LLVM 3.7 puro | `mh-dxil` | ✅ Completado |
| Hito 2 — Warmer offline paralelo (`mesh_warmer.exe`) | `mh-d3d12-raw`, `mh-warmer` | ✅ Completado |
| Hito 3 — Motor de emulación + proxy `d3d12.dll` | `mh-emu`, `mh-proxy`, `mh-d3d12-raw`, `mh-dxil` | ✅ Completado |
| Hito 4 — Release estable `v0.8.0` (70 exports, `--prepare`, perf `Indirect`, API/doc-tests) | workspace completo | ✅ Completado |
| Hito 5A — PSO *zero-parse* O(1) (`MHMI` v1 + `EmuStandInPso`) + *Barrier Fusion* (`v0.9.0-alpha.0`) | `mh-abi`, `mh-d3d12-raw`, `mh-emu`, `mh-proxy`, `mh-warmer` | ✅ Completado (pre-release) |
| Hito 5B — Tier-0 pull-VS, Tier-1 packed FP16, stride FALLBACK dinámico (`v0.9.0`) | `mh-abi`, `mh-dxil`, `mh-emu`, `mh-proxy`, `mh-warmer` | ✅ Completado (estable) |
| Hito 6 — `Tier-0 Indexed` (`TopologyCache` VRAM + `static_topo`), profiler GPU, magic `udiv`/DCE (`v0.10.0`) | `mh-d3d12-raw`, `mh-dxil`, `mh-emu`, `mh-proxy` | ✅ Completado (estable) |
| Hito 6.1 — Endurecimiento `v0.10.1` (`pendingRb` con fence real, CBV/placed, LRU/GlobalInv, `dxc_validation` packed) | `mh-d3d12-raw`, `mh-dxil`, `mh-emu`, `mh-proxy` | ✅ Completado (estable) |
| Hito 6.2 — Hotfix compatibilidad real `v0.10.2` (PSO reales del driver, DXC autodetección, RS 53–64 DWORDs + RS host saneada) | `mh-d3d12-raw`, `mh-emu`, `mh-proxy` | ✅ Completado (estable) |
| Hito 6.3 — Hotfix compatibilidad real `v0.10.3` (cierre de vías de escape de vtables CL/Device, Enhanced Barriers `ID3D12GraphicsCommandList7::Barrier`, traza `CL` opt-in) | `mh-d3d12-raw`, `mh-emu`, `mh-proxy` | ✅ Completado (estable) |
| Hito 6.4 — Hotfix `v0.10.4` (vtables por instancia Agility 1.620.2 sin tope/canonical orig, QI seguro DXGI, test GPU SwapChain+AllocatorReset; warmer NVIDIA exports Agility + Debug/InfoQueue; benchmark GPU-agnóstico y resolución de bundles) | `mh-d3d12-raw`, `mh-proxy`, `mh-warmer`, `scripts` | ✅ Completado (estable) |
| Hito 6.5 — Hotfix `v0.10.5` (retención estable del blob de `CreatePipelineLibrary` con orden de Drop COM→blob, diagnósticos `driver_pso_failure`/`GetDeviceRemovedReason` y corte limpio ante `DEVICE_REMOVED`; higiene Debug Layer `rawIb` `COMMON→UAV` y test GPU ColdStart Debug Layer 0/0) | `mh-emu`, `mh-warmer`, `mh-d3d12-raw` | ✅ Completado (estable) |
| Hito 6.6 - Hotfix `v0.10.6` (Issue #1: fallback `CreateCommandSignature(DISPATCH_MESH→DISPATCH)` + endurecimiento `ExecuteIndirect`; vtables por instancia `cl+0x5d8` con originales exactos/caché por CL; `TopologyCache` con límites, retención deferred y fail-safe Enhanced Barriers; `Close`/root-sig dirty tracking; flags `DENY_*` + `ALLOW_INPUT_ASSEMBLER_INPUT_LAYOUT` + `INPUT_LAYOUT` vacío; warmer normaliza sidecars `.gfx.bin`; `cl_trace` con `cl_type` y `capture.jsonl` serializado) | `mh-d3d12-raw`, `mh-emu`, `mh-proxy`, `mh-warmer`, `scripts` | ✅ Completado (estable) |
| Hito 6.7 - Hotfix `v0.10.7` (Issue #1: aislamiento/restauración de Root Signature Compute/Graphics con flags `compute_state_dirty`/`graphics_state_dirty`, `restore_host_*_state_if_dirty`, `prepare_new_*_root_signature`, cableado de hooks `Set*Root*`/`SetPipelineState`/`SetDescriptorHeaps`/`IASet*`/`Close`/`Draw*`/`Dispatch`/`ExecuteIndirect`, traza opt-in `MESH_HYBRID_TRACE_ROOTS=1`; tests GPU Debug Layer 0/0 TOPO auto/off; sin cambios de formato binario) | `mh-emu`, `mh-proxy`, `mh-warmer`, `docs` | ✅ Completado (estable) |
| Hito 6.8 - Hotfix `v0.10.8` (Issue #1: estabilidad in-game, flicker/FPS: retiro diferido `TopologyCache` con `last_used_fence`/`pending_uses` y sellado `topo_fence`; cancelación de CLs no enviados y `on_device_destroyed`; puerta estricta de presupuesto VRAM `can_admit_batch`; upload ring multi-bloque creciente 4096 slots/bloque hasta 32 MiB; diferimiento de `Set*Root*` con `cl_emu_active`; fallback de chunks sin duplicados; writer persistente `capture.jsonl`; caché negativa PSO `E_INVALIDARG`) | `mh-emu`, `mh-proxy`, `mh-warmer`, `docs` | ✅ Completado (estable) |

### Hito 6 verificado + Benchmark (`v0.10.0`, estable)

- **Bloque 0 — Profiler GPU (`MESH_HYBRID_PROFILE_GPU=1`) + `FAST` dinámico:** timestamps GPU (`ID3D12QueryHeap`), tope L2 `2 MiB` en `try_alloc_scratch_slot`, división mágica exacta de 32 bits (`pack_fast_udiv_magic`) y eliminación de código muerto (`dce_vs_main` con renombrado numérico LLVM 3.7).
- **Bloque 1 — Elegibilidad estática (`mh-dxil::static_topo`, `#![forbid(unsafe_code)]`):** slice SSA/alloca/control-dependence sobre `setMeshOutputCounts`/`emitIndices` excluyendo CBVs de cámara (`b0`/`Globals`) y rechazando UAVs/atómicos/`AS` (5/5 tests).
- **Bloque 2 — `Tier-0 Indexed` + `TopologyCache` VRAM (`MESH_HYBRID_TOPO_CACHE=auto|off`, LRU 64 MiB):** compactación determinista 3-pass `COMPACT_IB_HLSL` (`InterlockedOr`) + readback asíncrono 4 B; `DrawIndexedInstanced` directo en *cache hit* (**0 CS, 0 barreras UAV**), invalidación estricta y **`dxil_parses=0`** en `ColdStart`.
- **Benchmark (`MESH_HYBRID_CAPTURE=0`, 100 % paridad píxeles) — `Tier-0 Indexed (auto)` y `Dynamic (topo_cache=off)` vs `MeshEmu 0.3.1-beta`:**

| Modo | `MeshEmu 0.3.1-beta` | C++ local (Hito 8B) | **Rust `Tier-0 Indexed (auto)`** | **Rust `Dynamic (topo_cache=off)`** |
|---|---:|---:|---:|---:|
| `Standard` 9×9 (GPU / CPU) | 13.99 / 1.41 µs | 13.64 / 0.79 µs | **11.47 / 0.38 µs** (−18.05 % / −73.05 %) | **12.99 / 0.52 µs** (−7.17 % / −63.12 %) |
| `Large` 27×30 (GPU / CPU) | 71.04 / 1.45 µs | 59.99 / 0.83 µs | **47.01 / 0.38 µs** (−33.82 % / −73.79 %) | **60.01 / 0.80 µs** (−15.52 % / −44.83 %) |
| `MultiDispatch` N=32 (GPU / CPU) | 15.23 / 1.42 µs | 11.93 / 0.51 µs | **10.41 / 0.45 µs** (−31.65 % / −68.31 %) | **11.63 / 0.36 µs** (−23.63 % / −74.65 %) |

- **`Indirect` / `IndirectLarge` / `AsMs`:** `rs_fast` **13.93 µs** (−7.56 % vs C++), **56.09 µs** (−0.44 % vs C++), `rs_asms` **11.48 µs** (−15.59 % vs C++).
- **`ColdStart` / `ColdStartHeavy`:** `rs_prewarmed` **0.477 ms** (**−52.31 %** vs `MeshEmu`, −9.53 % vs C++) y **3.379 ms** (**−68.77 %** vs `MeshEmu`, +2.93 % vs C++); sondas `dxil_parses=0`, `lib_hits=2/2` y `32/32`.
- **Verificación:** `cargo clippy --workspace --all-targets -- -D warnings` (**0 warnings**), `cargo test --workspace --no-fail-fast` (**105/106 PASS**; único fallo pre-existente de Hito 5B: `dxc_validation.rs:263` `48 vs 36` con caché C++ `packed_attr=true`); `d3d12.dll` **1 280 512 B**, **70 exports exactos**, **0** imports prohibidos; `mesh_warmer.exe` **1 369 088 B**, **0** imports prohibidos; **4/4 samples oficiales** (`MeshletRender` ~2.96×: `1389` frames, `topo_hit=1386`).
- Reporte y datos: [`docs/BENCHMARK_HITO6.md`](docs/BENCHMARK_HITO6.md), [`docs/benchmark_hito6_results.json`](docs/benchmark_hito6_results.json), diseño [`docs/HITO6_TIER0_INDEXED_DESIGN.md`](docs/HITO6_TIER0_INDEXED_DESIGN.md).

### Parche `v0.10.1` — Endurecimiento (estable)

- **Bloque 1 — `pendingRb` con `fenceValue` real (`mh-emu`/`mh-proxy`):** `TopoRbSlotTable` pura (token/`fenceValue`/`submitted`), `topo_fence` propia por dispositivo + contador atómico `AtomicU64`, `Signal` tras `ExecuteCommandLists` real, descarte limpio en Reset/Destroy de CL y promoción CPU no bloqueante (`submitted && completed >= fenceValue`). Tests de los 4 casos en `mh-emu`.
- **Bloque 2 — Bajos de auditoría Hito 9:** anti doble draw parcial (`emitted_any`), hook `CreateConstantBufferView` + registro de placed resources, `TopoCacheStore::insert` no evicta si `cost > max_bytes`, `unregister_tracked_buffer` + hooks `Release` + tope `MAX_TRACKED_BUFFERS`, y logs `topo_cache` deterministas con `seq=` bajo captura.
- **Bloque 3 — `dxc_validation`:** expectativa explícita de `vertex_bytes` `48` sin empaquetar y `36` con `VARIANT_FLAG_PACKED_ATTR` (paridad C++), 2/2 PASS.
- **Verificación `v0.10.1`:** `cargo check --workspace` 0 warnings; `cargo test --workspace` 100 % PASS; `cargo clippy --workspace --all-targets -- -D warnings` 0 warnings; `d3d12.dll` **1 288 192 B**, **70 exports exactos** (69 nombres + `@99 NONAME`), **0** imports prohibidos; `mesh_warmer.exe` **1 369 088 B**, **0** imports prohibidos; **4/4 samples oficiales** (`skipped=0`, `failed_files=0`, `MeshletRender` `FAST=1395`, `topo_hit=1392/miss=3`, `MeshletInstancing` `FAST=466`, `hit=465/miss=1`); interop cruzada bidireccional `Rust v0.10.1 ↔ C++ v0.10.1` (`meta_index.bin`/`pso_cache.bin` byte a byte idénticos entre warmers, `meta_hits=1/1`, `dxil_parses=0`, `pixel_hash=0xc8ac65937b9d7649`, `out.rgba` SHA-256 `B3496243...21d9daaa`).
- **Hashes `v0.10.1`:** `d3d12.dll` SHA-256 `8B29877E0E1689F32143A4432229CCAA01967D3F6DD838D7F6F466DD4813B345`; `mesh_warmer.exe` SHA-256 `FE25E5081B5417772B57C40E65BB88493103CDE3210D0335537C151EC4CDDC6B`.

### Hotfix compatibilidad real `v0.10.2`

- **Bloque 1 — PSO reales del driver (crash `0xC0000005` en `nvwgf2umx.dll`):** `CreatePipelineState` devuelve por defecto un `ID3D12PipelineState*` real del driver (`fast.gfx` → `fast.cs` → `fallback.gfx` → `fallback.cs` → `as_cs` → `tier0.gfx`, o dummy Compute PSO real en colisión/ausencia), con fallback real `null_vs` desde el stream original; `EmuStandInPso` sintético queda opt-in con `MESH_HYBRID_SYNTHETIC_STANDIN=1`. Se verificó `ID3D12Device4::CreateCommandList1` en el slot 51 (agility SDK) y se hookean todos los tipos de Command List (DIRECT/COMPUTE/BUNDLE/COPY), con guarda anti-fuga de stand-ins en `SetPipelineState`/`Reset`/`ClearState`/`ExecuteBundle`/`StorePipeline`.
- **Bloque 2 — Autodetección DXC:** `DxcSession::discover()` amplía la búsqueda en orden: `MESH_HYBRID_DXC_DIR`, carpeta del módulo (`d3d12.dll`), carpeta del `.exe` host, `LoadLibraryW("dxcompiler.dll")` estándar (con `dxil.dll` hermano), y `refs/…/third_party/dxc` + Windows Kits. Tests de orden y deduplicación.
- **Bloque 3 — Root Signatures 56–64 DWORDs:** `CreateRootSignature` nunca falla por la RS aumentada; si el blob original es rechazado por el driver (p. ej. visibilidad `MESH` en GPUs sin mesh shaders) se usa una RS host saneada (`MESH→VERTEX`, `AMP→HULL`, flags `DENY_VERTEX/HULL` limpiados) conservando bytes originales para hash. Las variantes auxiliares recortan visibilidad (`CS`: `ALL/MESH/AMP→ALL`; `GFX`: `ALL/PIXEL` + `MESH/AMP` remapeados si caben), separan índices por variante con mapas old→new, y usan modo compacto (b0 como root CBV, 8 DWORDs extra; upload ring de 256 B/slot) cuando el modo full (12 DWORDs) no cabe. Tests sintéticos 53/56/62/64 DWORDs con samplers y mezcla de visibilidades, más 64 DWORDs todo `ALL` degradando limpiamente.
- **Benchmark 8 modos `v0.10.2` (`MESH_HYBRID_CAPTURE=0`, 100 % paridad píxeles):** [`docs/BENCHMARK_V0102.md`](docs/BENCHMARK_V0102.md) y [`docs/benchmark_v0102_results.json`](docs/benchmark_v0102_results.json).

| Modo | `MeshEmu 0.3.1-beta` | C++ local | **Rust `Tier-0 Indexed (auto)`** | **Rust `Dynamic (topo_cache=off)`** |
|---|---:|---:|---:|---:|
| `Standard` 9×9 (GPU / CPU) | 13.95 / 1.48 µs | 12.33 / 0.29 µs | **10.63 / 0.38 µs** (−23.83 % vs `MeshEmu`, −13.77 % vs C++) | **13.51 / 0.55 µs** (−3.16 %) |
| `Large` 27×30 (GPU / CPU) | 70.76 / 1.47 µs | 47.18 / 0.29 µs | **48.82 / 0.40 µs** (−31.00 % vs `MeshEmu`, +3.47 % vs C++) | **59.21 / 0.81 µs** (−16.32 %) |
| `MultiDispatch` N=32 (GPU / CPU) | 13.59 / 1.49 µs | 10.54 / 0.28 µs | **10.41 / 0.39 µs** (−23.42 % vs `MeshEmu`, −1.25 % vs C++) | **11.66 / 0.35 µs** (−14.24 %) |

  Otros modos: `Indirect` **13.52 µs** (−7.81 % vs C++), `IndirectLarge` **56.41 µs** (+0.18 %), `AsMs` **10.78 µs** (−13.41 %), `ColdStart` **0.497 ms** (−45.60 % vs `MeshEmu`, −0.42 % vs C++), `ColdStartHeavy` **3.119 ms** (−67.22 % vs `MeshEmu`, −7.24 % vs C++). Sondas: `dxil_parses=0`, `meta_hits=1/1` y `16/16`, `lib_hits=2/2` y `32/32`, `rej=0`.
- **Verificación `v0.10.2`:** `cargo check --workspace` 0 warnings; `cargo test --workspace` **100 % PASS** (136 tests + 2 doc-tests); `cargo clippy --workspace --all-targets -- -D warnings` 0 warnings; `d3d12.dll` **1 301 504 B**, **70 exports exactos** (69 nombres + `@99 NONAME`), **0** imports prohibidos; `mesh_warmer.exe` **1 373 696 B**, **0** imports prohibidos; **4/4 samples oficiales** (`exit=0`, `skipped=0`, `failed_files=0`: `MeshletRender` `FAST=1401`, `MeshletInstancing` `FAST=468`, `MeshletCull` `FALLBACK=1377`, `DynamicLOD` `FALLBACK=465`).
- **Hashes `v0.10.2`:** `d3d12.dll` SHA-256 `DF0E02A386739927679F384A9E91B64367283C056560677FC68D7AE4F6E25E65`; `mesh_warmer.exe` SHA-256 `9D88617C3BD446ACAFBA824CC7F27D69593051B5250DC3CC4D97544264CFF37E`.

### Hotfix compatibilidad real `v0.10.3`

- **Bloque 1 — Cierre de vías de escape de vtables de Command List/Device:** re-hook de la vtable actual tras `Reset()`, `Close()` y en `ExecuteCommandLists`; parcheo directo de la vtable del objeto + `QueryInterface` a `List6`/`List7` (con `Release` de temporales); hook de `IUnknown::QueryInterface` (slot 0) con guards de reentrancia TLS para re-hookear interfaces superiores al vuelo; cobertura `DeviceFactory::CreateDevice` y `Device15..17`; filtro `riid_is_device_qi` para no parchear vtables no-device (DXGI u otros subobjetos); `MAX_VTABLES=128` con contador/warning de overflow; sin filtrado por tipo ni `riid` en `CreateCommandList`/`CreateCommandList1`.
- **Bloque 2 — Enhanced Barriers (`ID3D12GraphicsCommandList7::Barrier`, slot 80):** structs/constantes `D3D12_BARRIER_GROUP`, `D3D12_GLOBAL_BARRIER`, `D3D12_BUFFER_BARRIER`, `D3D12_TEXTURE_BARRIER` y enums auxiliares del SDK `10.0.26100.0` verificados con `offset_of!`/`size_of!`; hook instalado solo con QI positivo a `List7`; `maybe_flush_pending` + `flush_emu_state_if_active` antes de reenviar e invalidación de `TopologyCache` (`GLOBAL` con acceso escritura/UAV en `AccessAfter` → `notify_resource_mutated(0)`; `BUFFER` sobre recurso → `notify_resource_mutated(pResource)`).
- **Bloque 3 — Traza opt-in y test GPU real:** `MESH_HYBRID_TRACE_CL=1` con coste cero apagada (flag atómico; eventos `CreateCommandList`, `CreateCommandList1`, `DeviceFactory::CreateDevice` y cambio de vtable en `Reset` en `capture.jsonl`); test GPU real `CreateCommandList1` → QI `List6`/`List7` → `Reset` → `Close() == S_OK` con allocator real.
- **Benchmark 8 modos `v0.10.3` (`MESH_HYBRID_CAPTURE=0`, 100 % paridad píxeles):** [`docs/BENCHMARK_V0103.md`](docs/BENCHMARK_V0103.md) y [`docs/benchmark_v0103_results.json`](docs/benchmark_v0103_results.json).

| Modo | `MeshEmu 0.3.1-beta` | C++ local | **Rust `Tier-0 Indexed (auto)`** | **Rust `Dynamic (topo_cache=off)`** |
|---|---:|---:|---:|---:|
| `Standard` 9×9 (GPU / CPU) | 13.79 / 1.43 µs | 12.35 / 0.27 µs | **11.59 / 0.36 µs** (−15.93 % vs `MeshEmu`, −6.10 % vs C++) | **12.18 / 0.51 µs** (−11.66 % vs `MeshEmu`, −1.33 % vs C++) |
| `Large` 27×30 (GPU / CPU) | 70.96 / 1.49 µs | 47.37 / 0.28 µs | **45.97 / 0.40 µs** (−35.22 % vs `MeshEmu`, −2.97 % vs C++) | **58.92 / 0.80 µs** (−16.97 %) |
| `MultiDispatch` N=32 (GPU / CPU) | 13.42 / 1.46 µs | 11.41 / 0.28 µs | **10.41 / 0.39 µs** (−22.45 % vs `MeshEmu`, −8.75 % vs C++) | **11.79 / 0.39 µs** (−12.17 %) |

  Otros modos: `Indirect` **13.96 µs** (−5.58 % vs C++), `IndirectLarge` **56.11 µs** (+0.04 %), `AsMs` **10.72 µs** (−16.97 %), `ColdStart` **0.428 ms** (−49.79 % vs `MeshEmu`, −12.44 % vs C++), `ColdStartHeavy` **3.297 ms** (−65.54 % vs `MeshEmu`, −6.30 % vs C++). Sondas: `dxil_parses=0`, `meta_hits=1/1` y `16/16`, `lib_hits=2/2` y `32/32`, `rej=0`.
- **Verificación `v0.10.3`:** `cargo check --workspace` 0 warnings; `cargo test --workspace` **150/150 PASS**; `cargo clippy --workspace --all-targets -- -D warnings` 0 warnings; `d3d12.dll` **1 479 680 B**, **70 exports exactos** (69 + `@99 NONAME`), **0 imports prohibidos**, SHA-256 `f19c2d1e7295b2896f6fb77caebdcbeed8087fc661113f8ff562cdeeccaf2137`; `mesh_warmer.exe` **1 373 696 B**, **0 imports prohibidos**, SHA-256 `213596CA0AB4E5841AD2D702377004D2C658D69AF41FB62577B0634C8A9E577B`; **4/4 samples oficiales** (`exit=0`, `skipped=0`, `failed_files=0`: `MeshletRender` `FAST=1731`, `MeshletInstancing` `FAST=582`, `MeshletCull` `FALLBACK=1722`, `DynamicLOD` `FALLBACK=580`).

### Hotfix v0.10.7 - Issue #1: aislamiento/restauración de Root Signature (Compute/Graphics)

- **Bloque 1 — Causa raíz (`nvwgf2umx.dll+0x6c0995`):** evidencia forense en `build/issue1_v0106/` (`v0106_default`, `v0106_topo_off`, `v0106_lowspec`) con patrón `rax == rdx*0x38` (`rdx=5`, `rax=0x118` en Run 1/2; `rdx=4`, `rax=0xe0` en `lowspec` con `driver_pso_failure=0`), `rcx=-1`/`0xffffffff00000014`, stacks desde `vodka.exe+0x60ae9f`/`0x3775de` y ~2 005 `dispatch_mesh` emulados indirectos en `capture.jsonl`. `handle_dispatch_mesh`/`TopologyCache`/compactor 3-pass/`ExecuteIndirect` dejaban en el driver la RS de emulación (`e.compute_rs` recortada por `compute_param_map`, `compactor_rs` de 3 params, `e.gfx_rs`), `emu_pso`, IB scratch y topología; los hooks `SetComputeRoot*`/`SetGraphicsRoot*` reenviaban directo sin restaurar `host_cs_rs`/`host_gfx_rs` + bindings, y un `SetComputeRoot*(4/5/7)`/`SetGraphicsRoot*(4/5/7)` del host sin `Set*RootSignature` previo indexaba fuera de la tabla emulada (`rdx*0x38` bytes por entrada) → crash. Vector D descartado (`CreateRootSignature` devuelve al host la RS original/saneada; las variantes auxiliares internas nunca se exponen). Slots verificados contra `d3d12.h` con `offset_of!` en `mh-d3d12-raw` (`CL_SET_COMPUTE_ROOT_SIGNATURE=29`, `CL_SET_GRAPHICS_ROOT_SIGNATURE=30`, `CL_SET_COMPUTE_ROOT_DESCRIPTOR_TABLE=31`..`CL_SET_GRAPHICS_ROOT_UAV=42`, `CL_IA_SET_INDEX_BUFFER=43`, `CL_IA_SET_VERTEX_BUFFERS=44`, `CL_SET_PIPELINE_STATE=25`, `CL_SET_DESCRIPTOR_HEAPS=28`, `CL_IA_SET_PRIMITIVE_TOPOLOGY=20`, `CL_DISPATCH=14`, `CL_DRAW_INSTANCED=12`, `CL_DRAW_INDEXED_INSTANCED=13`, `CL_EXECUTE_INDIRECT=59`, `CL_DISPATCH_MESH=79`).
- **Bloque 2 — Aislamiento/restauración de estado:** `ClState` gana `compute_state_dirty`/`graphics_state_dirty` (init/reset), marcados en todas las rutas de emulación (Tier-0, `AS + MS`, `FAST`, `FALLBACK`, `TopologyCache` hit/miss, compactor 3-pass, Barrier Fusion, `ExecuteIndirect`) con red de seguridad en `set_emu_active(true)`; `on_cmd_set_root_signature` limpia el flag correspondiente y baja `emu_active` si ambos quedan `false` sin pending. APIs `restore_host_compute_state_if_dirty`, `restore_host_graphics_state_if_dirty`, `prepare_new_compute_root_signature`, `prepare_new_graphics_root_signature`; hooks cableados: `Set*RootSignature` (flush pending + `prepare_new_*` + tracking + forward), `SetComputeRoot*`/`SetGraphicsRoot*` (flush + restore de la etapa antes de tracking/forward), `SetPipelineState`/`SetDescriptorHeaps` (restore de ambas etapas), `IASet*` (restore graphics), `Close` (restore de ambas antes de `Close`), `Draw*`/`Dispatch`/`ExecuteIndirect` (flush + `flush_emu_state_if_active`); traza opt-in `MESH_HYBRID_TRACE_ROOTS=1` (`roots_trace` en `capture.jsonl`). Camino caliente Tier-0 sin overhead (restauración sólo al salir a llamada host); sin cambios de formato binario.
- **Bloque 3 — Tests GPU Debug Layer:** `gpu_block3_root_sig_isolation_debug_layer.rs` (TOPO `auto`: RS de 8 params + `compactor_rs` + `DispatchMesh` + `Set*Root*(4/5/7)` + `Dispatch`/`DrawInstanced`/`ExecuteIndirect` sin re-llamar `Set*RootSignature`; RS de 61 DWORDs + variantes recortadas) y `gpu_block3_root_sig_isolation_topo_off_debug_layer.rs` (TOPO `off`), todos con `infoqueue_errors=0 warnings=0`; más tests unitarios en `mh-emu`/`mh-proxy` (**196 passed / 0 failed** en total).
- **Bloque 4 — Verificación (`build/audit_v0107/`, `build/verify_v0107/`):** `cargo check --workspace` 0 warnings; `cargo test --workspace` **196 passed / 0 failed** (23 bloques result, 0 ignorados); `cargo clippy --workspace --all-targets -- -D warnings` 0 warnings; release build OK; `d3d12.dll` **1 340 928 B**, **70 exports exactos** (69 nombres + `@99 NONAME stub_Ordinal99`), **0 imports prohibidos** (sólo kernel32/ntdll/bcryptprimitives/VCRUNTIME140/api-ms-*), SHA-256 `414195C2406FDFF86B2B6F2142E2460D46C49F315B094C0B78690403D362468F`; `mesh_warmer.exe` **1 414 144 B**, exports `D3D12SDKPath`+`D3D12SDKVersion`, **0 imports prohibidos**, SHA-256 `861ED864E3654708F606AC9B319ABB77FF32D7F594B6E2DB2D82523F76B288DD`. **4/4 samples oficiales** (`exit=0`, `skipped=0`, `failed_files=0`, `psoFailed=0`, `err=0`, `warn=0`): `MeshletRender` FAST=1743, `MeshletInstancing` FAST=583, `MeshletCull` FALLBACK=1722, `DynamicLOD` FALLBACK=579. `refs/` intacto. Contrato completo: [`docs/HOTFIX_V0107_CONTRACT.md`](docs/HOTFIX_V0107_CONTRACT.md).
- **Benchmark completo `v0.10.7` (8 modos, reps por defecto 5/3; `MESH_HYBRID_CAPTURE=0`, 100 % paridad píxeles, sin ficheros `failed/`):** [`docs/BENCHMARK_V0107.md`](docs/BENCHMARK_V0107.md) y [`docs/benchmark_v0107_results.json`](docs/benchmark_v0107_results.json). Corrida seleccionada `2026-12-23T20:52:23Z` (`build/bench_v0107_final2/`, 3 corridas completas limpias; insumos C++ con `-CppRepoRoot build\verify_v0105\cpp_shim`, binario C++ `4d6d210f...`).

| Modo | `MeshEmu 0.3.1-beta` | C++ local | **Rust `Tier-0 Indexed (auto)`** | **Rust `Dynamic (topo_cache=off)`** |
|---|---:|---:|---:|---:|
| `Standard` 9×9 (GPU / CPU µs) | 14.28 / 1.41 | 12.88 / 0.34 | **11.09 / 0.40** (−22.31 % vs `MeshEmu`, −13.90 % vs C++) | **12.62 / 0.57** (−11.65 %, −2.09 %) |
| `Large` 27×30 (GPU / CPU µs) | 73.68 / 1.44 | 47.96 / 0.34 | **47.81 / 0.41** (−35.11 % vs `MeshEmu`, −0.32 % vs C++) | **64.28 / 0.82** (−12.76 %, +34.01 %) |
| `MultiDispatch` N=32 (GPU / CPU µs) | 134.24 / 1.43 | 104.09 / 0.34 | **104.10 / 0.47** (−22.46 % vs `MeshEmu`, +0.01 % vs C++) | **127.93 / 0.35** (−4.70 %, +22.91 %) |

  - `Indirect`: `rs_fast` **19.69 µs** (−5.55 % vs C++ FAST), `rs_fallback` 20.30 µs (−2.61 %); `IndirectLarge`: `rs_fast` **58.53 µs** (+0.51 %), `rs_fallback` 145.48 µs; `AsMs`: `rs_asms` **48.29 µs** (−10.51 % vs C++ AS+MS, 25 976 / 51 044 píxeles cubiertos).
  - `ColdStart`: `rs_prewarmed` **0.650 ms** (−62.10 % vs `MeshEmu` cold, −7.35 % vs C++ prewarmed); `ColdStartHeavy`: **3.392 ms** (−65.08 % / −10.03 %). Sondas: `meta_hits=1/1` y `16/16`, `lib_hits=2/2` y `32/32`, `pso_cache_hits=0`, `dxil_parses=0`, `rej=0`, `ign=0`.
  - `Indirect`/`IndirectLarge` validados contra CPU (`big_pixels_gt2 == 0`) y hashes directos de sesión (`0xc8ac65937b9d7649` / `0x46d12c32f7bd7fad`, `local_direct_reference_match=true`).
  - Nota de varianza: se ejecutaron tres corridas completas de 8 modos y se seleccionó la limpia de `2026-12-23T20:52:23Z`; los valores absolutos de `AsMs`/`Indirect` y `ColdStart*` fluctúan con el reloj/estado compartido de la GPU.

### Hotfix v0.10.8 - Issue #1: estabilidad in-game, flicker y FPS (`TOPO_CACHE=auto/off`)

- **Bloque 1 - Causa raíz `run1-default` (`0x887A0006` `DXGI_ERROR_DEVICE_HUNG`):** `TopologyCache` retiraba entradas con un fence global (`submitted_fence+1`) en vez de `last_used_fence` por entrada sellado en `ExecuteCommandLists` con el `topo_fence` dedicado; una entrada usada por un CL grabado pero no enviado podía liberarse (`Release`) al completar otra submission (19 submissions en vuelo, 2 334.6 ms de parón), y entradas creadas en CLs reseteados sin enviar quedaban cacheadas sin inicializar. Fix (incl. bloqueante B1 de auditoría): `entry_id` monótono por instancia + `last_used_fence` + `pending_uses` + `PendingRelease { id, value, last_used_fence, fence, pending_uses, byte_size }`, operaciones siempre por `entry_id` (nunca por key), `mark_used(id)`/`seal_submission(&[(id,count)], fence)`/`cancel_pending_use(id,count)`/`force_retire_id(id)`/`insert_or_defer`/`hold_retired`, `topo_fence` señalizado siempre que se usen claves TopologyCache, drenado con `GetCompletedValue() >= fence`, presupuesto 64 MiB contando activos+pendientes, limpieza en `cleanup_emu_cl_unsubmitted` y `on_device_destroyed`.
- **Bloque 2 - Flicker/draws perdidos (`run2`, 260 175/852 077 = 30.5 % `DispatchMesh` omitidos):** upload ring fijo de 4096×256 B agotado con 2-3 frames en vuelo (media ≈4 700 draws/frame) hacia que `handle_dispatch_mesh`/`ExecuteIndirect` devolvieran `false` y se omitieran draws; se sustituye por bloques dinámicos de 4096 slots (hasta 32 bloques / 32 MiB) con reserva compartida y liberación por fence, y se corrige el fallback de chunks que reiniciaba en `oz=0` duplicando/omitiendo chunks. Se auditaron snapshots de root args por `state_ver`/`active_bs`, offsets `Set*Root32BitConstant(s)` y barriers `UAV -> K_SCRATCH_READ`; `cl_emu_active` permite diferir los 12 setters `Set*Root*` (solo tracking, sin flush/restore/forward) para fusionar draws con cambios de root constants/CBVs y restaurar el host en el siguiente comando no-dispatch.
- **Bloque 3 - FPS (`run2` 0.4-3.4 fps, 296-2 170 ms/frame):** desglose forense en `docs/HOTFIX_V0108_CONTRACT.md` (1 752 334 líneas/179.8 MB con `open/create_dir_all/write/close` por línea ≈150-160 µs/línea ≈95 % del tiempo de escena; 6 842 PSOs sobre 1 293 layouts; 941 `driver_pso_failure` sobre 488 únicos). Optimizaciones: writer persistente `Mutex<BufWriter<File>>` con flush por línea y `write_capture_line` compartido por `cl_trace`/`roots_trace`; caché negativa de fallos PSO `E_INVALIDARG` por `(device, layout, stage, aux)`; coste cero con `CAPTURE=0` en rutas calientes; binds redundantes cacheados en el lote fusionado.
- **Bloque 4 - Verificación final post-gate (`build/verify_v0108/`):** `cargo check --workspace --all-targets` 0 warnings; `cargo test --workspace` **212 passed / 0 failed** (25 bloques result, 0 ignorados); `cargo clippy --workspace --all-targets -- -D warnings` 0 warnings; release build OK; `d3d12.dll` **1 361 408 B**, **70 exports exactos** (idénticos a v0.10.7), **0 imports prohibidos**, SHA-256 `5D160F5893DC93131DE1209CC5A832306C46F5538D80CAC6342018B6C95ADD6D`; `mesh_warmer.exe` **1 414 144 B**, exports `D3D12SDKPath`+`D3D12SDKVersion`, **0 imports prohibidos**, SHA-256 `71CC8CBF0B768C66041A213F70CDFB0A90F6830BC684A18773AC986F2A4287E3`. **4/4 samples oficiales** (`exit=0`, `skipped=0`, `failed_files=0`, `psoFailed=0`, `err=0`, `warn=0`): `MeshletRender` FAST=1551, `MeshletInstancing` FAST=574, `MeshletCull` FALLBACK=1698, `DynamicLOD` FALLBACK=574. `refs/` intacto; `#![forbid(unsafe_code)]` intacto. Auditoría previa `build/audit_v0108/audit_report.txt`: **APTO CON OBSERVACIONES** (0 bloqueantes; B1 cerrado con `entry_id` y 3 tests de aislamiento); O4 se cerró en runtime con la puerta estricta `can_admit_batch` y el test `vram_budget_admission_gate_is_strict`.
- **Techos VRAM estrictos:** scratch en una única asignación fija con `K_SCRATCH_TOTAL` (262.06 MiB) + `31 × 2 MiB` = **339 804 416 B (324.06 MiB)** máximo (32 slots; fallback `32→16→8→1`); upload ring acotado a **32 bloques = 32 MiB** con reciclaje por fence; `TopologyCache` **64 MiB** por defecto (`DEFAULT_TOPO_CACHE_BYTES`), configurable por `MESH_HYBRID_TOPO_CACHE_MB` con tope duro `1..=2048 MiB`. La admisión exige `active_bytes + pending_bytes + new_bytes <= max_bytes`: los pendientes nunca son reclamables y sólo se evacuan entradas activas ya completadas fuera de `touched_keys`; si no cabe, fallback a `FAST` dinámico sin crear recursos GPU ni retener de más vía `hold_retired`.
- **Benchmark completo `v0.10.8` (8 modos, reps por defecto 5/3; `MESH_HYBRID_CAPTURE=0`, 100 % paridad píxeles, sin ficheros `failed/`):** [`docs/BENCHMARK_V0108.md`](docs/BENCHMARK_V0108.md) y [`docs/benchmark_v0108_results.json`](docs/benchmark_v0108_results.json). Corrida seleccionada `2026-12-24T00:02:30Z` (`build/bench_v0108_final9/`, 9 corridas completas limpias; insumos C++ con `-CppRepoRoot build\verify_v0105\cpp_shim`, binario C++ `57824f46...`, 1 607 680 B, exports=70).

| Modo | `MeshEmu 0.3.1-beta` | C++ local | **Rust `Tier-0 Indexed (auto)`** | **Rust `Dynamic (topo_cache=off)`** |
|---|---:|---:|---:|---:|
| `Standard` 9×9 (GPU / CPU) | 14.04 / 1.42 µs | 13.01 / 0.34 µs | **10.96 / 0.57 µs** (−21.98 % vs `MeshEmu`, −15.79 % vs C++) | **12.93 / 0.54 µs** (−7.95 %, −0.64 %) |
| `Large` 27×30 (GPU / CPU) | 72.90 / 1.43 µs | 47.78 / 0.34 µs | **47.83 / 0.57 µs** (−34.39 % vs `MeshEmu`, +0.10 % vs C++) | **64.02 / 0.83 µs** (−12.17 %, +34.00 %) |
| `MultiDispatch` N=32 (GPU / CPU) | 134.25 / 1.43 µs | 104.08 / 0.34 µs | **104.26 / 0.77 µs** (−22.34 % vs `MeshEmu`, +0.17 % vs C++) | **112.17 / 0.35 µs** (−16.45 %, +7.76 %) |

  - `Indirect`: `rs_fast` **16.37 µs** (−4.86 % vs C++ FAST), `rs_fallback` 19.86 µs (+15.44 %); `IndirectLarge`: `rs_fast` **57.29 µs** (−2.91 %), `rs_fallback` 157.40 µs; `AsMs`: `rs_asms` **31.46 µs** (−12.29 % vs C++ AS+MS, 25 976 / 51 044 píxeles cubiertos).
  - `ColdStart`: `rs_prewarmed` **0.462 ms** (−48.95 % vs `MeshEmu` cold, −12.26 % vs C++ prewarmed); `ColdStartHeavy`: **3.334 ms** (−66.33 % / −12.21 %). Sondas: `meta_hits=1/1` y `16/16`, `lib_hits=2/2` y `32/32`, `pso_cache_hits=0`, `dxil_parses=0`, `rej=0`, `ign=0`. `MultiDispatch`: `topo_cache=hit 31, miss 1` y `fused=32, max_fused_batch=32`.
  - `Indirect`/`IndirectLarge` validados contra CPU (`big_pixels_gt2 == 0`) y hashes directos de sesión (`0xc8ac65937b9d7649` / `0x46d12c32f7bd7fad`, `local_direct_reference_match=true`).
  - Nota de varianza: 9 corridas completas limpias (`final`..`final9`, 0 ficheros en `failed/`, 100 % paridad); se seleccionó `2026-12-24T00:02:30Z`. En el host compartido, `Standard` `rs_tier0_indexed` osciló 10.54–20.79 µs (mediana 11.75), `AsMs` 18.99–112.31 µs (mediana 42.27) y `ColdStartHeavy` `rs_prewarmed` 3.096–10.807 ms (mediana 3.334). Contrato completo y portabilidad a C++: [`docs/HOTFIX_V0108_CONTRACT.md`](docs/HOTFIX_V0108_CONTRACT.md).

### Hotfix `v0.10.6` — Issue #1: `ExecuteIndirect`, `TopologyCache`/`Close`, `driver_pso_failure` y traza

- **Bloque 1 — `ExecuteIndirect(DISPATCH_MESH)` (`0xC0000005` en `nvwgf2umx`, `rcx=-1`):** el proxy replica el fallback C++ `CreateCommandSignature(DISPATCH_MESH→DISPATCH stand-in)` y registra la firma sólo si la creación tiene éxito; `ExecuteIndirect` con `sig=null` se omite fail-safe sin llamada nativa; `EmuClOps` se cachea por `(cl, vtable actual)` y se invalida en Release/Reset/Close; `try_handle_execute_indirect_mesh` valida exhaustivamente layout/stride/max_count/rangos/count buffer/PSOs degradados/firmas internas antes de tocar el driver (con tests COM falsos y GPU Debug Layer 0/0).
- **Bloque 2 — `Close()=0x80004005` (Run 2) y `0x887A0006` en `TopologyCache`:** `SlotTab` ya no parchea plantillas de imagen in-place (clona vtable privada por objeto, liberada en Release) y registra el original exacto por vtable heap (`cl+0x5d8`, actualizado si cambia el contenido); `unregister_cl_vtable`/caché de ops invalidados; paridad `on_cmd_close` y limpieza dirty de root signatures. En `TopologyCache`: guardas `num_blocks<=65535`, dims, `u16` R16, overflows y clamp de `resolved_index_count`; fail-safe a FAST dinámico con Enhanced Barriers; retención deferred de entradas evictas hasta completar el fence; test GPU `gpu_block2_topo_debug_layer` (VS+PS Reset/Close `S_OK`, 6 misses `x=130`/100608 B con presupuesto 1 MiB sin hang, `infoqueue_errors=0 warnings=0`).
- **Bloque 3 — `driver_pso_failure 0x80070057` y `capture.jsonl`:** variante GFX/host de root signature limpia todos los `DENY_*` y añade `ALLOW_INPUT_ASSEMBLER_INPUT_LAYOUT` (constantes nuevas en `mh-d3d12-raw`); stream convertido sin `INPUT_LAYOUT` mesh (se añade vacío canónico) y `FLAGS` saneados; diagnóstico `driver_pso_failure_detail` con subobjetos/flags/RS flags/PS len; warmer normaliza sidecars `.gfx.bin` (`D3D12CreateVersionedRootSignatureDeserializer` + serialize) y genera `emit_sample_root_signatures` con flags nuevos; `cl_trace` usa `cl_type` y `capture.jsonl` serializa escrituras con `capture_log`.
- **Verificación `v0.10.6` (`build/verify_v0106/`):** `cargo check --workspace` 0 warnings; `cargo test --workspace` **184 passed / 0 failed** (21 bloques); `cargo clippy --workspace --all-targets -- -D warnings` 0 warnings; release build OK; `d3d12.dll` **1 328 128 B**, **70 exports exactos** (69 nombres + `@99 [NONAME]`), **0 imports prohibidos**, SHA-256 `66F2A4161329AEABEB678AD2538058E488FF4157E3A37B3F54F2B644BD96E9E8`; `mesh_warmer.exe` **1 414 144 B**, exports `D3D12SDKPath`/`D3D12SDKVersion`, **0 imports prohibidos**, SHA-256 `1856E8F1F7A178B28250EC79D92C362E4CFA5D76545853E09F2E3BFA24EE2F39`.
  - **4/4 samples oficiales:** `MeshletRender` FAST=1749, `MeshletInstancing` FAST=583, `MeshletCull` FALLBACK=1722, `DynamicLOD` FALLBACK=580; `exit=0`, `skipped=0`, `failed_files=0`, `psoFailed=0`.
  - **Benchmark completo `v0.10.6` (8 modos, reps por defecto: 5/3; `MESH_HYBRID_CAPTURE=0`, 100 % paridad píxeles):** [`docs/BENCHMARK_V0106.md`](docs/BENCHMARK_V0106.md) y [`docs/benchmark_v0106_results.json`](docs/benchmark_v0106_results.json).
    - `Standard`: `rs_tier0_indexed` **11.46 µs GPU / 0.39 µs CPU** (−22.47 % vs `MeshEmu` VS, −13.51 % vs `cpp_fast`); `rs_dynamic` 12.88 µs (−12.83 % / −2.76 %).
    - `Large`: `rs_tier0_indexed` **49.94 µs GPU / 0.43 µs CPU** (−31.56 % vs `MeshEmu` VS, +0.80 % vs `cpp_fast`); `rs_dynamic` 61.42 µs (−15.83 % / +23.97 %).
    - `MultiDispatch`: `rs_tier0_indexed` **104.10 µs** (0.00 % vs `cpp_fast`, −22.46 % vs `MeshEmu`); `rs_dynamic` 111.76 µs (`fused=32`).
    - `Indirect`: `rs_fast` **20.13 µs** (−2.72 % vs C++ FAST); `IndirectLarge`: **57.39 µs** (−1.52 %); `AsMs`: **28.79 µs** (−42.61 %). `Indirect`/`IndirectLarge` validados contra CPU (`big_pixels_gt2 == 0`) y hashes directos de sesión (`0xc8ac65937b9d7649` / `0x46d12c32f7bd7fad`, `local_direct_reference_match=true`).
    - `ColdStart`: `rs_prewarmed` **0.505 ms** (−46.46 % vs `MeshEmu` cold, −7.30 % vs `cpp_prewarmed`); `ColdStartHeavy`: **3.277 ms** (−69.43 % / −26.19 %). Sondas: `meta_hits=1/1` y `16/16`, `lib_hits=2/2` y `32/32`, `dxil_parses=0`, `rej=0`, `ign=0`.
  - `git status -s refs/` vacío; `refs/` intacto. Auditoría final `verifier`: **APTO** (0 bloqueantes). Publicación: release `v0.10.6` con `d3d12.dll` y `mesh_warmer.exe`. Contrato completo: [`docs/HOTFIX_V0106_CONTRACT.md`](docs/HOTFIX_V0106_CONTRACT.md).

### Hotfix `v0.10.5` — retención del blob de `CreatePipelineLibrary` (Issue #2) e higiene Debug Layer

- **Bloque 1 — Vida útil del blob de `ID3D12Device1::CreatePipelineLibrary`:** el runtime no copia el blob de entrada y el driver mantiene el puntero mientras viva `ID3D12PipelineLibrary1`. `PsoCacheDeviceState` retiene el blob MHPL v1 en `pipe_lib_blob: Box<[u8]>` (dirección heap estable, nunca reasignada) con `Drop` explícito que libera `pipe_lib` antes que el blob; en fallo de creación se limpia el blob y se registra `driver_pso_failure` (`stage`/`source`/`hr` simbólico/`removed_reason`) usando `ID3D12Device::GetDeviceRemovedReason` (slot 37). Ante `DEVICE_REMOVED` se corta en la ruta de creación afectada sin reintentos en bucle (paridad de parada temprana con C++ v0.10.4); errores recuperables (`E_INVALIDARG`, mismatch de identidad) degradan limpiamente a `pso_cache.bin` v2. Diagnósticos equivalentes en `create_cs_pso`/`create_gfx_pso`/dummy compute/stream fallback/ruta Zero-Parse.
- **Bloque 2 — Debug Layer:** confirmado que no hay llamadas runtime a `GetGPUDescriptorHandleForHeapStart` en `mh-emu`/`mh-proxy` (solo vtable/test ABI); `rawIb` de `TopologyCache` se crea en `COMMON` y transiciona a `UNORDERED_ACCESS` con `ResourceBarrier` (elimina warning 1328). Nuevo test GPU real `gpu_coldstart_debug_layer`: genera y carga `pipeline_lib.bin` + `meta_index.bin` + `pso_cache.bin` reales, ejecuta ColdStart Zero-Parse + `DispatchMesh` (TopologyCache miss) con `ID3D12Debug` + `ID3D12InfoQueue`: **0 errores / 0 warnings**.
- **Verificación `v0.10.5` (`build/verify_v0105/`):** `cargo check --workspace` 0 warnings; `cargo test --workspace` **165 passed / 0 failed** (incluye `pipe_lib_blob_address_is_stable_across_moves_and_content_preserved`, `drop_releases_pipe_lib_before_releasing_blob`, `gpu_coldstart_debug_layer_caches_and_zero_parse_dispatch_mesh`); `cargo clippy --workspace --all-targets -- -D warnings` 0 warnings; `cargo build --release -p mh-warmer -p mh-proxy` OK.
  - `target\release\d3d12.dll`: **1 307 648 B**, **70 exports exactos** (69 nombres + `@99 [NONAME]`), **0 imports prohibidos**, SHA-256 `96FE0C9F218878C6ED898BDE47D7F90DD19E3A53A85B60DE457D2D2377F896A6`.
  - `target\release\mesh_warmer.exe`: **1 409 536 B**, exports `D3D12SDKPath` + `D3D12SDKVersion`, **0 imports prohibidos**, SHA-256 `D0FEB30911CCDE5154AAA06576DB88EE6AAD9C03F39495AF89213AEF7C8A60AF`.
  - **4/4 samples oficiales:** `MeshletRender` FAST=1740, `MeshletInstancing` FAST=580, `MeshletCull` FALLBACK=1716, `DynamicLOD` FALLBACK=579 (`skipped=0`, `failed_files=0`, `exit=0`).
  - **Interop `Rust v0.10.5 ↔ C++ v0.10.4`:** warmers 5/5 PSOs/0 fallos; `meta_index.bin` (15 036 B, SHA-256 `1BE8C80D...31FBCB`) y `pso_cache.bin` (5 104 B, SHA-256 `48E8C2D0...572026`) idénticos byte a byte; `pipeline_lib.bin` MHPL v1 válido (1 820 B) en ambos; `cpp_to_rs`/`rs_to_cpp` con `meta_hits=1/1`, `pipeline_lib_hits=2`, `dxil_parses=0`, `pixel_hash=0xc8ac65937b9d7649`, `covered_pixels=51044`, `out.rgba` SHA-256 `B3496243F669A837BABC9CA0FDDBE1064E98BEF9DD7F1743478B38F521D9DAAA` idéntico y PASS contra referencia CPU.
  - **Benchmark completo `v0.10.5` (8 modos, reps por defecto: 5/3; `MESH_HYBRID_CAPTURE=0`, 100 % paridad píxeles):** [`docs/BENCHMARK_V0105.md`](docs/BENCHMARK_V0105.md) y [`docs/benchmark_v0105_results.json`](docs/benchmark_v0105_results.json).
    - `Standard`: `rs_tier0_indexed` **10.56 µs GPU / 0.41 µs CPU** (−25.75 % vs `MeshEmu` VS, −16.14 % vs `cpp_fast`); `rs_dynamic` 12.87 µs (−9.53 % / +2.19 %).
    - `Large`: `rs_tier0_indexed` **47.22 µs GPU / 0.40 µs CPU** (−35.50 % vs `MeshEmu` VS, −2.26 % vs `cpp_fast`); `rs_dynamic` 65.28 µs (−10.83 % / +35.13 %).
    - `MultiDispatch`: `rs_tier0_indexed` **104.09 µs** (0.00 % vs `cpp_fast`, −22.47 % vs `MeshEmu`); `rs_dynamic` 112.02 µs (`fused=32`).
    - `Indirect`: `rs_fast` **20.56 µs** (−8.04 % vs C++ FAST); `IndirectLarge`: **57.66 µs** (+0.14 %); `AsMs`: **61.43 µs** (+1.35 %). `Indirect`/`IndirectLarge` validados contra CPU (`big_pixels_gt2 == 0`) y hashes directos de sesión (`0xc8ac65937b9d7649` / `0x46d12c32f7bd7fad`, `local_direct_reference_match=true`).
    - `ColdStart`: `rs_prewarmed` **0.668 ms** (−66.45 % vs `MeshEmu` cold, −43.56 % vs `cpp_prewarmed`); `ColdStartHeavy`: **7.546 ms** (−54.28 % / −24.36 %). Sondas: `meta_hits=1/1` y `16/16`, `lib_hits=2/2` y `32/32`, `dxil_parses=0`, `rej=0`.
  - `git status -s refs/` vacío; `refs/` intacto. Auditoría final `verifier`: **APTO** (0 bloqueantes). Publicación: release `v0.10.5` con `d3d12.dll` y `mesh_warmer.exe` (verificado con `gh release view v0.10.5 --json assets`).

### Hotfix `v0.10.4` — vtables por instancia, warmer NVIDIA y benchmark GPU-agnóstico (Issue #1 / #2)

- **Bloque 1 — Issue #1 (`0x80004005` con Agility 1.620.2 en GTX 1060):** análisis forense de `build/issue1_v0103/` (630 CLs con vtable incrustada `cl+0x5d8`; 8 primeras con `List6/List7`, 617 restantes con `has_list6=false` y `hooked=true` falso positivo). Causa: `D3D12Core` copia las vtables por instancia desde la plantilla estática parcheada y `SlotTab::hook_slot` retornaba early si `cur == hook` sin registrar el original → `orig_for` devolvía `NULL` → `QueryInterface`/`Close`/`Reset`/`VirtualProtect` fallaban con `E_FAIL`. Arreglo: `SlotTab` sin tope (`canonical_orig` + mapa dinámico para originales no canónicos), lookup O(1) que nunca devuelve null para slot hookeado, escritura atómica sin `VirtualProtect` en páginas heap RW (`VirtualQuery`), `unregister_vtable` al destruir CL (`Release==0`), `cl_core_hooks_installed` sin falso positivo, QI post-hook idempotente y filtrado DXGI, traza `close_vtable_change`, y test GPU real `gpu_swapchain_and_command_allocator_reset_sequence` (`IDXGIFactory4` + SwapChain + Allocator Reset + `CreateCommandList1` → Reset/Close → `ExecuteCommandLists` → fence → Allocator Reset, todo `S_OK`). Contrato y portabilidad 1:1 a C++ en [`docs/HOTFIX_V0104_CONTRACT.md`](docs/HOTFIX_V0104_CONTRACT.md).
- **Bloque 2 — Issue #2 (warmer NVIDIA `0x80070057`):** `mesh_warmer.exe` exporta `D3D12SDKVersion`/`D3D12SDKPath` (MSVC `/EXPORT:...,DATA`) con política dinámica (`exports_enabled` solo si se pide Agility y existe `D3D12\D3D12Core.dll`; si no, neutraliza `0`/`""` para runtime inbox), `SetSDKVersion` como diagnóstico con HRESULT, staging con árbol `D3D12\` completo, `--d3d12-debug`/`MESH_HYBRID_WARMER_DEBUG=1` con Debug Layer + `ID3D12InfoQueue` (volcado `mesh_warmer[d3d12-debug]` al fallar PSO), `--d3d12-debug-smoke` y campos `d3d12_*` en el report. Test de integración con `mesh_warmer.exe --d3d12-debug-smoke`: `d3d12_infoqueue_errors=0`, `psos_compiled=1` (inbox + Debug Layer System32) y con Agility 1.618.3 local `d3d12_core_path` apunta al core local (`exports_enabled; SetSDKVersion=ok`).
- **Bloque 3 — Benchmark GPU-agnóstico:** `scripts/run_hito3_benchmark.ps1` sin hashes GPU hardcodeados; `Indirect`/`IndirectLarge` validan cada repetición contra CPU (`big_pixels_gt2 == 0`) y contra el hash directo de warmups Rust de la misma sesión/GPU (fallo si difieren entre sí) y lo cruzan con el hash Rust directo de `Standard`/`Large` local; `results.json` añade `reference.direct_reference_hash`/`direct_reference_source` y `pixel_match.direct_reference_*`. Resolución automática de insumos Hito 5B (`build\prep_hito5b` o `build\bench_*\work\warm_inputs_rs`) con error explícito si faltan (verificado renombrando `build\prep_hito5b` en local).
- **Verificación `v0.10.4` (`build/verify_v0104/`, `build/audit_v0104/`):** `cargo check --workspace` 0 warnings; `cargo test --workspace` **161 passed / 0 failed**; `cargo clippy --workspace --all-targets -- -D warnings` 0 warnings; `cargo build --release -p mh-warmer -p mh-proxy` OK; `d3d12.dll` **1 295 360 B**, **70 exports exactos** (69 + `@99 NONAME`), **0 imports prohibidos**, SHA-256 `F63F7B6A5ED22B0B3F6AC0E2FD188BB04D9164923C3E26CD8C724B7905448036`; `mesh_warmer.exe` **1 409 536 B**, exports `D3D12SDKPath` + `D3D12SDKVersion`, **0 imports prohibidos**, SHA-256 `52774ED2EC4A2AF9DEF60D465AF52E8B0B920F37A25741C620A1337D1D1629DA`; **4/4 samples oficiales** (`exit=0`, `skipped=0`, `failed_files=0`: `MeshletRender` `FAST=1725`, `MeshletInstancing` `FAST=537`, `MeshletCull` `FALLBACK=1686`, `DynamicLOD` `FALLBACK=579`). Auditoría `verifier`: **APTO** (0 bloqueantes).
- **Benchmark completo `v0.10.4` (8 modos, 5 reps; `MESH_HYBRID_CAPTURE=0`, 100 % paridad píxeles):** [`docs/BENCHMARK_V0104.md`](docs/BENCHMARK_V0104.md) y [`docs/benchmark_v0104_results.json`](docs/benchmark_v0104_results.json).

| Modo | `MeshEmu 0.3.1-beta` | C++ local | **Rust `Tier-0 Indexed (auto)`** | **Rust `Dynamic (topo_cache=off)`** |
|---|---:|---:|---:|---:|
| `Standard` 9×9 (GPU / CPU) | 13.98 / 1.46 µs | 12.80 / 0.29 µs | **10.96 / 0.38 µs** (−21.57 % vs `MeshEmu`, −14.39 % vs C++) | **12.56 / 0.56 µs** (−10.12 %, −1.88 %) |
| `Large` 27×30 (GPU / CPU) | 73.18 / 1.46 µs | 47.00 / 0.29 µs | **47.55 / 0.37 µs** (−35.03 % vs `MeshEmu`, +1.16 % vs C++) | **65.67 / 0.87 µs** (−10.27 %) |
| `MultiDispatch` N=32 (GPU / CPU) | 13.42 / 1.51 µs | 10.41 / 0.29 µs | **10.41 / 0.39 µs** (−22.44 %, 0.00 % vs C++) | **11.88 / 0.33 µs** (−11.50 %, +14.11 %) |

  Otros modos: `Indirect` **14.09 µs** (−3.21 % vs C++), `IndirectLarge` **56.23 µs** (+0.26 %), `AsMs` **11.01 µs** (−16.04 %), `ColdStart` `rs_prewarmed` **1.285 ms** (media 1.062 ms, min 0.440 ms; mediana +7.35 % vs C++ prewarmed 1.197 ms por varianza del host), `ColdStartHeavy` **3.443 ms** (−8.69 % vs C++ prewarmed, −65.06 % vs `MeshEmu`). Sondas: `dxil_parses=0`, `meta_hits=1/1` y `16/16`, `lib_hits=2/2` y `32/32`, `rej=0`. `Indirect`/`IndirectLarge` validados contra CPU (`big_pixels_gt2 == 0`) y hashes directos de sesión (`0xc8ac65937b9d7649` / `0x46d12c32f7bd7fad`, `local_direct_reference_match=true`).

### Hito 5B verificado + Benchmark (`v0.9.0`, estable)

- **Tier-0 Direct Pull-VS (`mh-dxil::pull_vs`):** `MS -> VS` pull con slicing estático, poda de CFG, `vt` por phi SSA y bloque `invalid` con NaN; un `DrawInstanced` sustituye a `DispatchMesh` sin compute/scratch/barreras. Política `MESH_HYBRID_TIER0=auto|off|force`: `auto` (por defecto) prefiere **FAST**; `force` activa Tier-0 (opt-in); `off` lo desactiva. Sólo `DispatchMesh` directo (`ExecuteIndirect` sigue en FAST/FALLBACK).
- **Tier-1 packed-vertex FP16 + stride FALLBACK dinámico:** `MESH_HYBRID_PACKED_ATTR=auto|off` (`auto` por defecto), flag `PACKED_ATTR` (`0x200`), `vertex_bytes` 48→36 / 64→44 en samples y 24→20 en el shader del benchmark; `meta_index.bin` gana `TIER0_AVAILABLE`/`FALLBACK_PACKED_ATTR`.
- **Warmer:** 16 bundles Hito 5B válidos, **80/80 PSOs** (5 etapas por bundle), `meta_index.bin` 16 entradas / 3 blobs; C++ legacy 64/64 PSOs.
- **Benchmark (`MESH_HYBRID_CAPTURE=0`, 100 % paridad):**
  - `Standard`: `rs_fast` **12.49 µs GPU / 0.49 µs CPU** (**−10.23 %** vs `meshemu_vs`, **−14.20 %** vs `cpp_fast`); `rs_tier0` 12.81 µs / **0.26 µs CPU**; `rs_fallback` packed 16.85 µs (vs 18.13 unpacked, −7.1 %).
  - `Large`: `rs_fast` **59.20 µs / 0.52 µs CPU** (**−16.10 %** vs `meshemu_vs`, +7.88 % vs `cpp_fast`); `rs_tier0` 123.00 µs / 0.26 µs CPU (2.08× FAST, por eso `auto`→FAST); `rs_fallback` packed 131.65 µs (vs 142.10 unpacked, −7.4 %).
  - `Indirect`: `rs_fast` **13.98 µs** (−11.39 % vs `cpp_fast`); `IndirectLarge`: **56.11 µs** (+0.60 %).
  - `MultiDispatch`: `rs_fast` **11.73 µs / 0.32 µs CPU** (`fused=32`, `max_fused_batch=32`; −14.35 % GPU vs `cpp_fast`).
  - `AsMs`: `rs_asms` **11.02 µs** (−11.42 % vs `cpp_asms`, hash `0x02441de45ad058c5`).
  - `ColdStart` `rs_prewarmed` **0.477 ms** (**−60.94 %** vs `cpp_prewarmed`); `ColdStartHeavy` **3.230 ms** (**−76.07 %**); sondas `meta_hits=1/1` y `16/16`, `dxil_parses=0`, `lib_hits=2/2` y `32/32`.
- **Verificación:** `cargo check --workspace --all-targets` OK, `cargo test --workspace` **100/100**, `cargo clippy --workspace --all-targets -- -D warnings` **0 warnings**; `d3d12.dll` **1 167 872 B**, **70 exports exactos**, **0** imports prohibidos; `mesh_warmer.exe` **1 349 120 B**, **0** imports prohibidos; **4/4 samples oficiales** con el binario final (`skip=0`, `failedFiles=0`, `psoFail=0`, `errs=0`) y sonda Tier-0 (`force`) en `MeshletRender`/`MeshletInstancing`.
- Reporte y datos: [`docs/BENCHMARK_HITO5B.md`](docs/BENCHMARK_HITO5B.md), [`docs/benchmark_hito5b_results.json`](docs/benchmark_hito5b_results.json), contrato [`docs/HITO5_TIER0_DESIGN.md`](docs/HITO5_TIER0_DESIGN.md).

### Hito 5A verificado + Benchmark (`v0.9.0-alpha.0`, pre-release)

- **Fase 1 — `CreatePipelineState` O(1):** `meta_index.bin` (`MHMI` v1, generado por `mesh_warmer.exe`) + `EmuStandInPso` (COM sin llamadas al driver). `ColdStart` `rs_prewarmed` **0.238 ms** (**−75.75 %** vs `meshemu_cold`, **−80.98 %** vs C++ prewarmed); `ColdStartHeavy` **2.098 ms** (**−78.14 %** / **−84.56 %**); sonda `dxil_parses=0`.
- **Fase 2 — *Barrier Fusion* + anillo de scratch (`MESH_HYBRID_BARRIER_FUSION=auto|off`):** `MultiDispatch` `rs_fast` **11.64 µs GPU / 0.33 µs CPU** (**−13.25 % GPU / −77.24 % CPU** vs `meshemu_vs`; **−15.53 % / −81.03 %** vs `cpp_fast`). `Standard` **12.50 µs** (**−15.75 %** vs `cpp_fast`); `Large` **57.35 µs** (+3.60 % vs `cpp_fast`).
- `d3d12.dll` **1 011 200 B**, **70 exports exactos**, **0** imports prohibidos; **84/84** tests, `clippy` sin warnings, **4/4** samples oficiales.
- Hallazgo abierto para 5B: `FALLBACK` (stride `2 MiB`) es más lento que `FAST`.
- Reporte y datos: [`docs/BENCHMARK_HITO5A.md`](docs/BENCHMARK_HITO5A.md), [`docs/benchmark_hito5a_results.json`](docs/benchmark_hito5a_results.json).

### Resumen `v0.8.0` (Hito 4)

- **`target\release\d3d12.dll`:** **944 640 B** (−16.5 % vs C++ `v0.8.0` 1 131 520 B), **exactamente 70 exports** (69 con nombre + `@99 [NONAME]`), **0** imports estáticos de `d3d12.dll`, `dxgi.dll`, `dxcompiler.dll` y `MSVCP140.dll`.
- **`target\release\mesh_warmer.exe`:** **1 183 744 B** (incluye `--prepare` end-to-end sobre `capture.jsonl`), **0** imports estáticos prohibidos.
- **Verificación:** `cargo check`, `cargo test --workspace` (**79/79**, incl. doc-tests de `mh-abi` y `mh-dxil`, `remap_vis_matches_cpp_vertex_and_hull` y E2E `prepare_from_capture_and_warm_on_gpu`), `cargo clippy --workspace --all-targets -- -D warnings` (**0 warnings**), **4/4 samples oficiales** (`psoFail=0`, `skip=0`, `failedFiles=0`).

### Benchmark final `v0.8.0` (Rust vs C++ `v0.8.0` vs `MeshEmu 0.3.1-beta`)

Datos saneados en [`docs/BENCHMARK.md`](docs/BENCHMARK.md) y [`docs/benchmark_results.json`](docs/benchmark_results.json) (100 % paridad bit a bit de píxeles; `MESH_HYBRID_CAPTURE=0`; sonda dedicada `rs_prewarmed`: **2/2** hits en `ColdStart` y **32/32** en `ColdStartHeavy`, **0 rechazados**, **0 ignorados** tras el fix de paridad `remap_vis`).

| Modo | `MeshEmu 0.3.1-beta` | C++ `v0.8.0` | **Rust `v0.8.0`** | Δ Rust vs C++ |
|---|---:|---:|---:|---:|
| `Standard` (9×9, GPU / CPU) | 38.20 / 2.26 µs | 38.33 / 2.59 µs | **38.78 / 2.20 µs** | +1.19 % GPU / **−15.1 % CPU** |
| `Large` (27×30, GPU / CPU) | 166.72 / 2.36 µs | 156.16 / 2.71 µs | **150.87 / 2.31 µs** | **−3.39 % GPU** / **−14.8 % CPU** |
| `Indirect` (9×9, GPU / CPU) | n/a | 38.74 / 2.95 µs | **39.00 / 3.27 µs** | +0.67 % GPU / +10.9 % CPU (antes +19.5 %) |
| `IndirectLarge` (27×30, GPU / CPU) | n/a | 153.94 / 2.92 µs | **156.96 / 3.19 µs** | +1.96 % GPU / +9.25 % CPU (antes +19.4 %) |
| `AsMs` (9×9, GPU / CPU) | n/a | 29.74 / 5.37 µs | **29.06 / 5.18 µs** | **−2.29 % GPU** / **−3.54 % CPU** |
| `ColdStart` (1 PSO, med) | 1.744 ms | 2.311 ms (prewarm) | **1.858 ms** (prewarm) | **−19.60 %** (`2/2` hits) |
| `ColdStartHeavy` (16 PSOs, med / `rep1`) | 16.901 / 86.603 ms | 24.464 / 125.492 ms (prewarm) | **21.924 / 103.066 ms** (prewarm) | **−10.38 %** med / **−17.87 %** `rep1` (`32/32` hits) |

> Baseline histórico de reloj alto de Hito 3: [`docs/BENCHMARK_HITO3.md`](docs/BENCHMARK_HITO3.md).

### Hito 3 verificado + Benchmark (`v0.8.0-alpha.2`)

- `target\release\d3d12.dll`: **943 616 B** vs **1 131 520 B** C++ v0.8.0 (**−16.6 %**), **0** imports estáticos de `d3d12.dll`/`dxgi.dll`/`dxcompiler.dll`/`MSVCP140.dll`.
- **75/75 tests** (`cargo test --workspace`) y `cargo clippy --workspace --all-targets -- -D warnings` (**0 warnings**).
- **4/4 samples oficiales `D3D12MeshShaders`** (`exit=0`, `convOk=7/7`, `convFail=0`, `skipped=0`, `failed_files=0`):
  - `MeshletRender`: 348/348 `FAST` (`skip=0`)
  - `MeshletInstancing`: 346/346 `FAST` (`skip=0`)
  - `MeshletCull`: 1020/1020 (`asMs=680`, `line=340`, `skip=0`)
  - `DynamicLOD`: 343/343 `AS+MS` (`skip=0`)
- **Benchmark end-to-end 7 modos (Rust vs C++ v0.8.0 vs `MeshEmu` 0.3.1-beta, 100 % PASS de píxeles):**
  - `Standard` (9×9): `rs_fast` **13.86 µs** (CPU **1.44 µs**) vs `cpp_fast` 14.40 µs (**−3.78 %**) vs `meshemu_vs` 14.50 µs (**−4.46 %**).
  - `Large` (27×30): `rs_fast` **55.30 µs** vs `meshemu_vs` 71.49 µs (**−22.64 %**) vs `rs_fallback` 134.98 µs (**−59.03 %**) vs `cpp_fast` 54.10 µs (+2.23 %).
  - `Indirect` (9×9): `rs_fast` **13.74 µs** vs `cpp_fast` 14.92 µs (**−7.88 %**); `IndirectLarge` (27×30): **55.52 µs** vs `cpp_fast` 56.02 µs (**−0.89 %**).
  - `AsMs` (9×9, 49.11 % cull): `rs_asms` **11.44 µs** (CPU **3.30 µs**) vs `cpp_asms` 15.62 µs (**−26.78 %**, hash `0x02441de45ad058c5`).
  - `ColdStart` (1 PSO): `rs_prewarmed` **1.096 ms** (**−9.71 %** vs `cpp_prewarmed` 1.213 ms).
  - `ColdStartHeavy` (16 PSOs): `rs_prewarmed` **13.238 ms** (**`rep1=51.210 ms`**, **2.65×** vs `rs_cold` `135.539 ms`, **−10.17 %** vs `cpp_prewarmed` 14.736 ms).
- Reporte completo y datos saneados: [`docs/BENCHMARK_HITO3.md`](docs/BENCHMARK_HITO3.md) y [`docs/benchmark_hito3_results.json`](docs/benchmark_hito3_results.json).

### Hito 2 verificado + Benchmark (`v0.8.0-alpha.1`)

- `mesh_warmer.exe` (release LTO fat): **580 608 B** vs **950 272 B** C++ v0.8.0 (**−38.9 %**), **0** imports estáticos de `d3d12.dll`/`dxgi.dll`/`dxcompiler.dll`/`MSVCP140.dll`.
- **Traducción DXIL (Pilar A):** `mh-dxil` puro par FAST **0.889 ms** (**204.6×** vs `MeshEmu convert.py` 181.91 ms); E2E + COM DXC in-process **3.14 ms** (**57.88×**).
- **Warmer paralelo 64 PSOs (Pilar B):** tiempo interno `total_time_ms` con `rayon` **112 ms** vs 119 ms C++ en 4 threads (**−5.88 %**) y **108 ms** vs 112 ms en auto/16 threads (**−3.57 %**).
- **Interoperabilidad GPU real (Pilar C):** `pso_cache.bin` v2 (**64 576 B**) y `pipeline_lib.bin` MHPL v1 (**12 204 B**) idénticos en tamaño a C++; **10/10 hits** en `ColdStart` y **96/96 hits** en `ColdStartHeavy`, **0 blobs rechazados**, **0 ignorados**, 100 % PASS de píxeles.
- Reporte completo y datos saneados: [`docs/BENCHMARK_HITO2.md`](docs/BENCHMARK_HITO2.md) y [`docs/benchmark_hito2_results.json`](docs/benchmark_hito2_results.json).

### Hito 1 verificado

- Round-trip exacto byte a byte de bitcode LLVM 3.7 y hash MD5 de `DXBC` en **14/14** `.cso` reales (`MeshletRender`, `MeshletInstancing`, `MeshletCull`, `DynamicLOD`).
- Paridad exacta con `meta.bin` del C++ v0.8.0 (`max_verts`, `max_prims`, `vertex_bytes`, `max_groups`, offsets y `as_payload_bytes`).
- Validación real con `IDxcAssembler` + `IDxcValidator` de las variantes `FALLBACK`, `FAST_R16_DIRECT`, `FAST_R16_COMPACTED`, `FAST_R32_LEGACY`, `nan_free=0/1`, `VS`, `AS + MS` y `LINE`.

## Requisitos

- Windows x64 con Rust stable (edition 2021) y enlazador MSVC (Visual Studio Build Tools).
- Para los tests de integración DXC: `dxcompiler.dll` y `dxil.dll` del Windows SDK `10.0.26100.0` (o `MESH_HYBRID_DXC_DIR`).
- Opcional: checkout hermano del repo C++ (`..\mesh-hybrid\`) o variable `MESH_HYBRID_SAMPLES_ROOT` para los tests de paridad con `.cso` reales (se omiten si no existen).
- `dumpbin` (Visual Studio) solo para auditar imports de `d3d12.dll`.

## Compilación y pruebas

```powershell
cargo check --workspace
cargo test --workspace
cargo clippy --workspace --all-targets -- -D warnings
```

Verificación de la regla de cero imports estáticos:

```powershell
dumpbin /imports target\debug\d3d12.dll
```

## Reglas de seguridad

- `crates/mh-abi` y `crates/mh-dxil` llevan `#![forbid(unsafe_code)]`; `mh-dxil` solo depende de `mh-abi` en `[dependencies]`.
- `mh-d3d12-raw`, `mh-emu` y `mh-proxy` **no** enlazan estáticamente `d3d12.dll` ni `dxcompiler.dll`: toda resolución se hace en runtime con `LoadLibraryExW` + `GetProcAddress`.
- Todo bloque `unsafe` debe incluir un comentario `// SAFETY:` justificando sus invariantes.
- `mh-dxil` nunca carga `dxcompiler.dll` en producción; la validación con DXC vive solo en tests de integración.
- Cualquier entrada de registro desconocida, deformada o con CRC/hash no coincidente cae al fallback completo (contrato heredado del C++).

## Uso como crates de Cargo

Los crates núcleo de `mesh-hybrid-rs` pueden consumirse directamente desde proyectos Rust (por ejemplo herramientas de análisis, warmers o PortWatch):

```toml
[dependencies]
mh-abi = { git = "https://github.com/Acles007/mesh-hybrid-rs", tag = "v0.10.8" }
mh-dxil = { git = "https://github.com/Acles007/mesh-hybrid-rs", tag = "v0.10.8" }
# Opcional (runtime D3D12 / emulación en Windows x64):
# mh-emu = { git = "https://github.com/Acles007/mesh-hybrid-rs", tag = "v0.10.8" }
```

- `mh-abi` (`#![forbid(unsafe_code)]`, cero dependencias externas): `mesh_registry.bin` v1 (ABI 11), `pso_cache.bin` v2, `pipeline_lib.bin` (MHPL v1), CRC-32, SHA-256 y `layout_hash`.
- `mh-dxil` (`#![forbid(unsafe_code)]`): parser/rewriter DXIL LLVM 3.7 puro y contenedores `DXBC` sin depender de `dxcompiler.dll`.
- `mh-emu`: motor de emulación (`ClState`, `AS + MS`, `ExecuteIndirect` hasta 64 argumentos, cachés y sidecars).

Consulta los `doc-test` compilables en `crates/mh-abi/src/lib.rs` y `crates/mh-dxil/src/lib.rs`.

## Licencia

Este proyecto se distribuye bajo la **GNU General Public License v3.0**. Ver [`LICENSE`](LICENSE).

`refs/` no forma parte de este repositorio; el proyecto de referencia [`Acles007/mesh-hybrid`](https://github.com/Acles007/mesh-hybrid) conserva su propia licencia.
