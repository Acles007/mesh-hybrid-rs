# Benchmark Hito 6 — `mesh-hybrid-rs` `v0.10.0`

> Datos en bruto saneados: [`docs/benchmark_hito6_results.json`](benchmark_hito6_results.json)
> (`schema=mesh-hybrid-rs-bench-v0100`, `milestone="Hito 6"`, `version="0.10.0"`, sin rutas locales ni hostname).
> Diseño técnico: [`docs/HITO6_TIER0_INDEXED_DESIGN.md`](HITO6_TIER0_INDEXED_DESIGN.md).
> Script reproducible: [`scripts/run_hito3_benchmark.ps1`](../scripts/run_hito3_benchmark.ps1).
> Ejecución: `2026-12-21T21:26:50Z`. Host: Windows 10 (`10.0.19044`), **16 CPUs lógicos**,
> GPU **AMD Radeon (TM) Graphics** (`MeshShaderTier=0` real, `HighestShaderModel=0x67`),
> Agility SDK `1.618.3.0.20251110.1`. `MESH_HYBRID_CAPTURE=0` en las mediciones cronometradas; paridad de píxeles **100 %** (`big_pixels_gt2 = 0`).

## Binarios auditados

| Artefacto | Tamaño | Exports | Imports prohibidos | SHA-256 |
|---|---:|---:|---:|---|
| `d3d12.dll` (Rust `v0.10.0`, LTO fat) | **1 280 512 B** (−5.1 % vs C++ local) | **70** (69 + `@99 NONAME`) | **0** | `4bc19a577accd5c51827186810751a2c8104bf8b72d5e9b5b443f41c66a3e1b5` |
| `d3d12.dll` (C++ local, Hito 8B `db514f6`) | 1 349 120 B | **70** | — | `cebc5c99ee381d9c77064f3b2cf5f59fbd7ed33d872840ef02485f8591728376` |
| `d3d12.dll` (`MeshEmu 0.3.1-beta`) | 576 000 B | — | — | `eb38b0d12a76963beee883150e06b43b9940f9f30d36e16dff91a36c0961be45` |
| `mesh_warmer.exe` (Rust `v0.10.0`, LTO fat) | **1 369 088 B** | — | **0** | `795d319ef1b5d69fe1d64f28585b7650461658b437e76ece5dc6320bcc94459f` |
| `mesh_warmer.exe` (C++ local, Hito 8B) | 1 123 840 B | — | — | `3ee84e76c84d3ac67e1b1d38387ce27363494ae7eec9d3badecbda68056900df` |

> Ambos warmers compilaron **80/80 PSOs** (16 bundles × 5 etapas) con artefactos idénticos en tamaño: `pso_cache.bin` v2 **`80 704 B`** y `pipeline_lib.bin` MHPL v1 **`15 020 B`** (Rust: `186 ms`, C++: `219 ms`).

## Análisis técnico (3 bloques de Hito 6)

### Bloque 0 — Profiler GPU (`MESH_HYBRID_PROFILE_GPU=1`) + `FAST` dinámico
- `crates/mh-d3d12-raw/src/{guids,types,vtables}.rs`: `ID3D12QueryHeap`, `D3D12QueryHeapDesc`, `IID_ID3D12_QUERY_HEAP` y slots tipados `create_query_heap`/`end_query`/`resolve_query_data`/`get_timestamp_frequency`.
- Tope L2 de `2 MiB` en `try_alloc_scratch_slot` para evitar evicción de la caché L2 de la iGPU cuando `Barrier Fusion` acumulaba ~19.6 MiB antes del `VS`.
- `pack_fast_udiv_magic` (división mágica exacta de 32 bits, `0 ≤ g ≤ 32767`, `1 ≤ d ≤ 65535`), slots upload `16 → 32 B`, `convert_ms_to_vs` con `lshr`/`and` para potencias de 2 y multiplicación mágica (fallback `%emu.sdiv` para `ExecuteIndirect`).
- `dce_vs_main`: eliminación de código muerto por *liveness* hacia atrás en `@main()` con renombrado numérico compatible con LLVM 3.7 / `IDxcValidator`.

### Bloque 1 — Elegibilidad estática (`crates/mh-dxil/src/static_topo.rs`, `#![forbid(unsafe_code)]`)
- *Slice* inverso SSA + `alloca` locales + dependencias de control sobre `@dx.op.setMeshOutputCounts` y `@dx.op.emitIndices`.
- Excluye CBVs de cámara por frame (`b0`/`Globals`) y rechaza UAVs, atómicos, `AS` o recursos ambiguos (**5/5** tests PASS, incl. `ms_game.dxil`, `MeshletRender` y `MeshletInstancing`).

### Bloque 2 — `Tier-0 Indexed` + `TopologyCache` VRAM (`crates/mh-emu/src/topo_cache.rs`)
- `MESH_HYBRID_TOPO_CACHE=auto|off` (`auto` por defecto), presupuesto LRU `MESH_HYBRID_TOPO_CACHE_MB` (`64` MiB por defecto).
- Búferes `R16_UINT` persistentes y compactados en VRAM (`COMPACT_IB_HLSL` de 3 pasadas con `InterlockedOr` + readback asíncrono de 4 B `rb_fence`).
- En `cache hit`: `IASetIndexBuffer` + `DrawIndexedInstanced` directo (**0 Compute Shader, 0 barreras UAV, 0 slots del upload ring**).
- Invalidación estricta en `CopyBufferRegion`, `CopyResource`, `ResourceBarrier`, `CreateShaderResourceView`, `CreateUnorderedAccessView`, `unregister_emu_pso`, más guarda de CBV en heap `UPLOAD`.
- Análisis perezoso en el primer `DispatchMesh`, manteniendo **`dxil_parses = 0`** en `ColdStart`/`ColdStartHeavy`.

## Resultados del benchmark de 8 modos (`MESH_HYBRID_CAPTURE=0`, 100 % paridad píxeles)

> Las tablas principales incluyen **explícitamente ambas filas de Rust Hito 6**: **`Tier-0 Indexed (topo_cache=auto)`** y **`Dynamic (topo_cache=off)`** frente a **`MeshEmu 0.3.1-beta`** y C++ local (Hito 8B `db514f6`).

### 1. `Standard` — 9×9 directo (`N=1000`, `warmup=200`, `repeats=5`, hash `0xc8ac65937b9d7649`)

| Config | GPU µs (min..max) | CPU µs | Δ GPU vs `MeshEmu` VS | Δ CPU vs `MeshEmu` VS | Δ GPU vs C++ `FAST` |
|---|---:|---:|---:|---:|---:|
| `MeshEmu 0.3.1-beta` VS-mode | 13.99 (13.62..14.34) | 1.41 | 0.00 % | 0.00 % | +2.63 % |
| `MeshEmu 0.3.1-beta` FALLBACK | 13.67 (13.62..13.99) | 1.41 | −2.30 % | 0.00 % | +0.27 % |
| `C++ (Hito 8B)` `FAST` | 13.64 (13.57..14.34) | 0.79 | −2.56 % | −43.97 % | 0.00 % |
| `C++ (Hito 8B)` `FALLBACK` | 18.55 (17.78..54.47) | 0.79 | +32.52 % | −43.97 % | +36.00 % |
| `Rust FALLBACK` (packed FP16) | 18.12 (17.03..19.64) | 0.52 | +29.45 % | −63.12 % | +32.86 % |
| **`Rust Tier-0 Indexed (auto)`** | **11.47 (10.41..11.63)** | **0.38** | **−18.05 %** | **−73.05 %** | **−15.89 %** |
| **`Rust Dynamic (topo_cache=off)`** | **12.99 (11.85..14.61)** | **0.52** | **−7.17 %** | **−63.12 %** | **−4.73 %** |

### 2. `Large` — 27×30 directo (`N=1000`, `warmup=200`, `repeats=5`, hash `0x46d12c32f7bd7fad`)

| Config | GPU µs (min..max) | CPU µs | Δ GPU vs `MeshEmu` VS | Δ CPU vs `MeshEmu` VS | Δ GPU vs C++ `FAST` |
|---|---:|---:|---:|---:|---:|
| `MeshEmu 0.3.1-beta` VS-mode | 71.04 (69.08..82.64) | 1.45 | 0.00 % | 0.00 % | +18.41 % |
| `MeshEmu 0.3.1-beta` FALLBACK | 135.87 (132.57..138.34) | 1.43 | +91.25 % | −1.38 % | +126.47 % |
| `C++ (Hito 8B)` `FAST` | 59.99 (56.69..65.81) | 0.83 | −15.55 % | −42.76 % | 0.00 % |
| `C++ (Hito 8B)` `FALLBACK` | 128.61 (126.29..147.59) | 0.82 | +81.03 % | −43.45 % | +114.37 % |
| `Rust FALLBACK` (packed FP16) | 128.44 (118.73..135.24) | 0.54 | +80.80 % | −62.76 % | +114.09 % |
| **`Rust Tier-0 Indexed (auto)`** | **47.01 (45.67..49.74)** | **0.38** | **−33.82 %** | **−73.79 %** | **−21.64 %** |
| **`Rust Dynamic (topo_cache=off)`** | **60.01 (59.61..71.06)** | **0.80** | **−15.52 %** | **−44.83 %** | +0.03 % |

### 3. `MultiDispatch` — 9×9 directo (`N=32`, `warmup=32`, `repeats=5`, hash `0xc8ac65937b9d7649`)

| Config | GPU µs (min..max) | CPU µs | Δ GPU vs `MeshEmu` VS | Δ CPU vs `MeshEmu` VS | Δ GPU vs C++ `FAST` | Telemetría warmup |
|---|---:|---:|---:|---:|---:|---|
| `MeshEmu 0.3.1-beta` VS-mode | 15.23 (13.42..29.36) | 1.42 | 0.00 % | 0.00 % | +27.67 % | — |
| `C++ (Hito 8B)` `FAST` | 11.93 (11.84..30.72) | 0.51 | −21.67 % | −64.08 % | 0.00 % | — |
| **`Rust Tier-0 Indexed (auto)`** | **10.41 (10.41..10.70)** | **0.45** | **−31.65 %** | **−68.31 %** | **−12.73 %** | `topo_cache=hit 31, miss 1` |
| **`Rust Dynamic (topo_cache=off, fusion=auto)`** | **11.63 (11.62..23.98)** | **0.36** | **−23.63 %** | **−74.65 %** | **−2.49 %** | `fused=32, max_batch=32` |

### 4. `Indirect`, `IndirectLarge` y `AsMs`

| Modo | Config | GPU µs (min..max) | CPU µs | Δ GPU vs C++ |
|---|---|---:|---:|---:|
| `Indirect` (9×9) | `C++ (Hito 8B)` `FAST` | 15.07 (14.66..28.02) | 1.91 | 0.00 % |
| `Indirect` (9×9) | **`Rust rs_fast`** | **13.93 (13.82..17.54)** | **1.90** | **−7.56 %** |
| `Indirect` (9×9) | `Rust rs_fallback` | 15.01 (13.85..15.51) | 1.91 | −0.41 % |
| `IndirectLarge` (27×30) | `C++ (Hito 8B)` `FAST` | 56.34 (53.89..56.99) | 1.92 | 0.00 % |
| `IndirectLarge` (27×30) | **`Rust rs_fast`** | **56.09 (54.89..56.67)** | **1.88** | **−0.44 %** |
| `IndirectLarge` (27×30) | `Rust rs_fallback` | 124.15 (119.70..125.11) | 1.93 | +120.38 % |
| `AsMs` (cull 49.11 %, hash `0x02441de45ad058c5`) | `C++ (Hito 8B)` `AS+MS` | 13.60 (13.55..14.06) | 3.52 | 0.00 % |
| `AsMs` (cull 49.11 %, hash `0x02441de45ad058c5`) | **`Rust rs_asms`** | **11.48 (11.32..11.77)** | **3.20** | **−15.59 %** (−9.09 % CPU) |

### 5. `ColdStart` (1 PSO) y `ColdStartHeavy` (16 PSOs)

| Suite | Config | `pso_med` (ms) | `rep1` (ms) | Δ vs `MeshEmu` cold | Δ vs C++ prewarmed | Sonda `rs_prewarmed` |
|---|---|---:|---:|---:|---:|---|
| `ColdStart` | `MeshEmu 0.3.1-beta` | 1.001 | 3.597 | 0.00 % | +89.71 % | — |
| | `C++ (Hito 8B)` prewarmed | 0.528 | 0.610 | −47.29 % | 0.00 % | — |
| | `Rust rs_cold` | 1.197 | 5.015 | +19.57 % | +126.83 % | — |
| | **`Rust rs_prewarmed`** | **0.477** | **0.703** | **−52.31 %** | **−9.53 %** | `meta_hits=1/1, dxil_parses=0, lib_hits=2/2, rej=0` |
| `ColdStartHeavy` | `MeshEmu 0.3.1-beta` | 10.820 | 48.367 | 0.00 % | +229.58 % | — |
| | `C++ (Hito 8B)` prewarmed | 3.283 | 3.552 | −69.66 % | 0.00 % | — |
| | `Rust rs_cold` | 13.069 | 62.463 | +20.79 % | +298.09 % | — |
| | **`Rust rs_prewarmed`** | **3.379** | **3.379** | **−68.77 %** | +2.93 % | `meta_hits=16/16, dxil_parses=0, lib_hits=32/32, rej=0` |

## Muestras oficiales `D3D12MeshShaders` (4/4, 8 s, `CAPTURE=1`, `skip=0`)

- **`MeshletRender`:** `FAST=1389`, `topo_hit=1386`, `topo_miss=3`, `count=Some(275454)` (~**2.96×** vs `470` frames en Hito 5B).
- **`MeshletInstancing`:** `FAST=463`, `topo_hit=462`, `topo_miss=1`, `count=Some(68436)`.
- **`MeshletCull`:** `FALLBACK=1374`, `skip=0`.
- **`DynamicLOD`:** `FALLBACK=462`, `skip=0`.

## Notas honestas

- La meta de diseño de **≤ 50 % vs `MeshEmu 0.3.1-beta`** (≤ 6.96 / ≤ 35.28 / ≤ 6.71 µs) aún no se alcanza en el harness sintético de 1 CL porque `VS+PS` por sí solo mide `12.59 µs` (`Standard`) y `50.27 µs` (`Large`). Sin embargo, **`Tier-0 Indexed`** ya logra **−18.05 % / −33.82 % / −31.65 % GPU** y **−68 % a −74 % CPU** frente a `MeshEmu`, y **~2.96×** frames en `D3D12MeshletRender`.
- **Tests:** `cargo clippy --workspace --all-targets -- -D warnings` = **0 warnings**; `cargo test --workspace --no-fail-fast` = **105/106 PASS** (incl. 2 doc-tests, 5 `static_topo`, 5 `topo_cache`, `fast_udiv_magic`). El único fallo es pre-existente de Hito 5B: `crates/mh-dxil/tests/dxc_validation.rs:263` (`48 vs 36`) al usar `MESH_HYBRID_SAMPLES_ROOT` apuntando al caché `packed_attr=true` del C++ local (confirmado reproduciéndolo en un worktree limpio de `edde515`).
- Se reutilizó `build/bench_v080/work/meshemu_fb_cache` por falso positivo de Defender (`WinError 225`) en `dxasm.exe`.
