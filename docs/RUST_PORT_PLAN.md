# `mesh-hybrid-rs` — Plan Maestro de Port a Rust (MSVC x64)

Port idiomático en Rust de `mesh-hybrid` C++ v0.8.0 (referencia de solo lectura en `refs/mesh-hybrid-cpp/`) usando **bindings C crudos (`windows-sys`) + vtables COM `#[repr(C)]`** sin imports estáticos de `d3d12.dll` ni `dxcompiler.dll`.

## Arquitectura del Cargo Workspace

| Crate | Tipo | `unsafe` | Responsabilidad | Estado |
|---|---|---|---|---|
| `crates/mh-abi` | `lib` | `#![forbid(unsafe_code)]` | `mesh_registry.bin` v1 (ABI 11), `pso_cache.bin` v2, `pipeline_lib.bin` MHPL v1, CRC-32 IEEE, SHA-256, SplitMix64, FNV-1a, `layout_hash` | **Hito 0 (100 %)** |
| `crates/mh-dxil` | `lib` | `#![forbid(unsafe_code)]` | Parser/rewriter DXIL bitcode LLVM 3.7 (`AS -> CS`, `MS -> CS`, `FAST_R16_DIRECT`, `line` & `triangle`) | **Hito 1 (100 %)** |
| `crates/mh-d3d12-raw` | `lib` | Restringido (`// SAFETY:`) | Mapa GUIDs/CLSIDs SDK 10.0.26100.0, `ComPtr<T>`, tipos `#[repr(C)]`, vtables COM exactas con tests `offset_of!` (D3D12 + DXGI), cargador dinámico `System32\d3d12.dll`, `System32\dxgi.dll` y `dxcompiler.dll` | **Hito 3 (ampliado)** |
| `crates/mh-emu` | `lib` | Restringido (`// SAFETY:`) | Motor de emulación (`ClState`, `FlushEmuStateIfActive`, `AS+MS` scratch `space 999`, `ExecuteIndirect` 64 args, `ID3D12PipelineLibrary1`) | **Hito 3 (100 %)** |
| `crates/mh-proxy` | `cdylib` (`d3d12.dll`) | Restringido (`// SAFETY:`) | Exports `.def` vía `build.rs`, thunks `core::arch::global_asm!`, hooks de vtable COM (`SlotTab`), telemetría `capture.jsonl` | **Hito 3 (100 %)** |
| `crates/mh-warmer` | `bin` (`mesh_warmer.exe`) | Mínimo | Precompilación paralela (`rayon`), `--pipeline-lib`, `--target-exe`, identidad `D3D12Core.dll` | **Hito 2 (100 %)** |

> **Regla de cero imports prohibidos:** `mh-d3d12-raw`, `mh-emu` y `mh-proxy` no enlazan estáticamente `d3d12.lib` ni `dxcompiler.lib`. Toda resolución de entrypoints ocurre en tiempo de ejecución vía `LoadLibraryExW` + `GetProcAddress` (`Win32_System_LibraryLoader`), verificable con `dumpbin /imports`.

> **Nota sobre `windows-sys` v0.101:** `windows-sys` no incluye namespaces COM (`Win32_Graphics_Direct3D12`). El workspace usa `windows-sys` únicamente para `Win32_Foundation`, `Win32_System_LibraryLoader`, `Win32_System_Memory` y `Win32_System_SystemInformation`; todos los GUIDs, tipos ABI y vtables COM D3D12 viven verificados en `crates/mh-d3d12-raw`.

## Roadmap por Hitos

### Hito 0 — Andamiaje + `mh-abi` + base de `mh-d3d12-raw` ✅
- Workspace raíz con `[profile.release]` (`lto = "fat"`, `codegen-units = 1`, `panic = "abort"`, `opt-level = 3`).
- `crates/mh-abi` completo al 100 % sin `unsafe`, con vectores binarios cruzados exactos extraídos de `refs/mesh-hybrid-cpp/tools/registry_schema.py` y paridad con `tests/cpp/test_registry_loader.cpp` y `tests/cpp/test_warmer_logic.cpp`.
- `crates/mh-d3d12-raw` con GUIDs, tipos base, vtables COM (`IUnknown`, `ID3DBlob`, `ID3D12Device..Device2`, `ID3D12GraphicsCommandList..6`, `ID3D12CommandQueue`, `ID3D12PipelineLibrary/1`, `ID3D12DeviceFactory`, `ID3D12SDKConfiguration1`), tests de índice de slot y cargador dinámico de `System32\d3d12.dll` / `dxcompiler.dll`.

### Hito 1 — `crates/mh-dxil` (Parser / Rewriter DXIL LLVM 3.7 puro)
- Lector/escritor de bitcode LLVM 3.7 (`#![forbid(unsafe_code)]`) y parser de contenedor DXBC/DXIL (`DXIL` part + `SFI0` + `HASH`).
- Extracción de metadata MS (tag 9: `numthreads`, `max_verts`, `max_prims`, `topology_raw`, `payload_bytes`) y AS (tag 10: `numthreads`, `payload_bytes`).
- `convert_as`: `as_6_x -> cs_6_x`, reemplazo de `dx.op.dispatchMesh(173)` por reserva atómica en `kAsHeaderOffset` (`0x10110000`) + copia cooperativa de payload hacia `kAsPayloadPoolOffset` (`0x10510100`) y worklist (`0x10110100`).
- `convert_ms`: `ms_6_x -> cs_6_x` con soporte de:
  - `has_as = true` (`groupId` desde worklist, `getMeshPayload(170)` desde `alloca` tipado sin `bitcast`).
  - Topologías `triangle` (`12 B/prim`) y `line` (`8 B/prim`, `vertsPerPrim = 2`).
  - Selección automática `FAST_R16_DIRECT` vs `FAST_R16_COMPACTED` (`should_prefer_direct_r16`).
- Integración de `MetaFile` (208 B, `reserved[0..2]` = `(as_cs_size, as_cs_crc32, as_payload_bytes)`).
- Verificación contra los `.cso` de `MeshletRender`, `MeshletInstancing`, `MeshletCull` y `DynamicLOD` (sin modificar `refs/`).

### Hito 2 — `crates/mh-warmer` (`mesh_warmer.exe`) ✅
- `mh-d3d12-raw` ampliado con `ComPtr<T>` genérico, loader dinámico de `System32\dxgi.dll`, GUIDs/structs/vtables COM D3D12 (`RootSignature`, `PipelineState::GetCachedBlob`, `Device3..6`, `SDKConfiguration`) y DXGI (`IDXGIAdapter/1`, `IDXGIFactory/1..4`) con tests `offset_of!` y test real en GPU (`GetAdapterLuid` out-pointer MSVC x64, `EnumAdapterByLuid`, `CheckInterfaceSupport`, `CreatePipelineLibrary`, `SetBackgroundProcessingMode` slot 65).
- Identidad runtime compatible con `pso_cache_identity.h` (`adapter_luid` + `mix_identity_with_core(umd_version, fnv1a64_le16(size, mtime))`).
- CLI compatible con C++ v0.8.0 (incluyendo alias `--cache`, `--jobs`/`-j`, `--target-exe`; `--prepare` devuelve error claro porque depende de `capture.jsonl` del proxy de Hito 3).
- Descubrimiento determinista de bundles (`LoadBundle` en `crates/mh-warmer/src/bundle.rs`) y planificación de 5 stages (`CsFast`, `CsFallback`, `VsFast`, `VsFallback`, `AsCs = 4`) + `NullVs`.
- Scheduler paralelo con `rayon` (`ThreadPoolBuilder`, orden determinista y `catch_unwind`), staging seguro estilo SCSKiller (`--target-exe`/`--exe-name` con guarda `--staged` y limpieza).
- Serialización atómica de `pso_cache.bin` v2 y `pipeline_lib.bin` MHPL v1 (`ID3D12PipelineLibrary1`), verificada en GPU real con **7/7 blobs recargados y 0 rechazados**.
- Reporte JSON determinista compatible con `test_warmer_logic.cpp`.

### Hito 3 — `crates/mh-emu` + `crates/mh-proxy` (`d3d12.dll`) ✅
- `mh-d3d12-raw`: ampliado con `ID3D12Resource`, `ID3D12Heap`, `ID3D12DescriptorHeap`, `ID3D12CommandSignature`, `ID3D12Fence`, `ID3D12VersionedRootSignatureDeserializer`, `ID3D12Device7..9`, corregido `D3D12_INDIRECT_ARGUMENT_TYPE_DISPATCH_MESH = 10` y test real GPU `gpu_abi` **2/2 PASS**.
- `mh-dxil`: corregido `decode_signed_vbr_exact` (`wrapping_neg()` según LLVM 3.7 `DecodeSignRotatedValue`).
- `mh-emu` (**13 tests PASS**): `stream.rs` (tamaños Win64 SDK exactos incl. stream de 688 B), `logic.rs` (`FAST_R16_DIRECT`/`COMPACTED`/`FALLBACK`, `nan_free`, firmas hasta 64 args), `track.rs` (`ClState` dirty-tracking), `cache.rs` (`pipeline_lib.bin` MHPL v1 -> `pso_cache.bin` v2, `compile_hlsl` para `gen_vs`, `capture.jsonl`), `root_sig.rs` (`space 999` + `rs_cache`), `engine.rs` (`MS`, `AS+MS`, `LINE`, `ExecuteIndirect` 64 args + `COUNT_PREP_HLSL`).
- `mh-proxy` (`target\release\d3d12.dll`, **943 616 B**, **0** imports prohibidos): `d3d12.def` (70 exports), 66 thunks `global_asm!`, `SlotTab` thread-safe (3 tests PASS), hooks COM completos y `DllMain` loader-lock-safe.
- **Validación GPU real 4/4 samples (`skipped=0`, `convFail=0`, `failed_files=0`, `exit=0`):**
  - `MeshletRender`: 348/348 `FAST` (`skip=0`)
  - `MeshletInstancing`: 346/346 `FAST` (`skip=0`)
  - `MeshletCull`: 1020/1020 (`asMs=680`, `line=340`, `skip=0`)
  - `DynamicLOD`: 343/343 `AS+MS` (`skip=0`)
- **Paridad de píxeles exacta vs C++ v0.8.0 (`bench_harness.exe`):** `direct` y `indirect` **100 % bit-a-bit** (`pixel_hash=0xc8ac65937b9d7649`, SHA-256 `B3496243F669A837`, 51 044/65 536 píxeles cubiertos).

- **Benchmark Hito 3 (`v0.8.0-alpha.2`, 7 modos):** ver [`docs/BENCHMARK_HITO3.md`](BENCHMARK_HITO3.md) y [`docs/benchmark_hito3_results.json`](benchmark_hito3_results.json).

### Hito 4 — Cierre de producción y release estable `v0.8.0` ✅
- **Tabla exacta de 70 exports en `d3d12.dll`:** eliminados `#[no_mangle]`/`pub` de `mh_not_here`, `real_*`, `Proxy_*` y `DllMain`, reemplazados por thunks `global_asm!` con operandos `sym`. `dumpbin /exports` confirma **69 nombres + `@99 [NONAME]` = 70 exports exactos** (0 internos expuestos).
- **`mh-warmer --prepare` de extremo a extremo:** `mh-emu::cache` emite `capture.jsonl` con `ms_hash`/`ps_hash`/`as_hash`/`root_sig_hash`, sidecars en `logs/shaders/` y `logs/rs/`, y trazas `emu: pipeline_lib`/`pso_cache` (`cargado`/`hit`/`rechazado`). `crates/mh-warmer/src/prepare.rs` reemplaza el stub con códigos deterministas (`0` OK, `1` `capture_missing`, `3` corrupto/sidecar ausente) y test E2E `prepare_from_capture_and_warm_on_gpu` **PASS**.
- **Micro-optimización CPU en `ExecuteIndirect`:** eliminados `QI(CL6)/Release`, doble búsqueda en `sig_map`, 20 lookups en `SlotTab` (`EmuClOps` cacheado por vtable), `GetDevice()`/`dev_map` por dispatch (`ClState.emu_device_slot`) y alloc de `Vec<RootParamSigInfo>`. El gap CPU frente a `cpp_fast` en `Indirect`/`IndirectLarge` bajó de **+19.5 % / +19.4 %** a **+5.1 % / +4.9 %** (manteniendo 100 % de validación de 64 args y paridad de píxeles).
- **API pública y doc-tests:** re-exports limpios en `mh-abi`, `mh-dxil` y `mh-emu`; doc-tests compilables y verificados en `mh-abi` y `mh-dxil`.
- **Auditoría `v0.8.0`:** `cargo check`, `cargo test` (incl. doc-tests), `cargo clippy --all-targets -- -D warnings` (0 warnings), `dumpbin /imports` (0 prohibidos), `dumpbin /exports` (70 exactos), **4/4 samples oficiales** (`skip=0`, `failedFiles=0`) y benchmark completo en [`docs/BENCHMARK.md`](BENCHMARK.md) + [`docs/benchmark_results.json`](benchmark_results.json).
