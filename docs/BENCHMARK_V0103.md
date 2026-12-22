# Benchmark `v0.10.3` — `mesh-hybrid-rs` (Hito 6.3, hotfix compatibilidad real)

> Datos en bruto saneados: [`docs/benchmark_v0103_results.json`](benchmark_v0103_results.json)
> (`schema=mesh-hybrid-rs-bench-v0103`, `milestone="Hito 6.3"`, `version="0.10.3"`, sin rutas locales ni hostname).
> Script reproducible: [`scripts/run_hito3_benchmark.ps1`](../scripts/run_hito3_benchmark.ps1).
> Ejecución: `2026-12-22T21:50:51Z`. Host: Windows 10 (`10.0.19044`), **16 CPUs lógicos**,
> GPU **AMD Radeon (TM) Graphics** (`MeshShaderTier=0` real, `HighestShaderModel=0x67`),
> Agility SDK `1.618.3.0.20251110.1`. `MESH_HYBRID_CAPTURE=0` en repeticiones cronometradas; paridad de píxeles **100 %** (`big_pixels_gt2 = 0`).

## Binarios auditados

| Artefacto | Tamaño | Exports | Imports prohibidos | SHA-256 |
|---|---:|---:|---:|---|
| `d3d12.dll` (Rust `v0.10.3`, LTO fat) | **1 479 680 B** (−4.4 % vs C++ local) | **70** (69 + `@99 NONAME`) | **0** | `f19c2d1e7295b2896f6fb77caebdcbeed8087fc661113f8ff562cdeeccaf2137` |
| `d3d12.dll` (C++ local actual) | 1 547 264 B | **70** | — | `92098a56c0158ea9bf085eed5beece2a47a8705319345091ccfd76227a6609c2` |
| `d3d12.dll` (`MeshEmu 0.3.1-beta`) | 576 000 B | — | — | `39f04aa49211edaf19a8767939159153ff3d4457a8a9bf9203a2940547469617` |
| `mesh_warmer.exe` (Rust `v0.10.3`, LTO fat) | **1 373 696 B** | — | **0** | `213596ca0ab4e5841ad2d702377004d2c658d69af41fb62577b0634c8a9e577b` |
| `mesh_warmer.exe` (C++ local actual) | 1 159 680 B | — | — | `3e6f014ef74ad405a81baa0378ca72bd05e5e4b8243127f3dce43a859eb7ad9d` |

> Ambos warmers compilaron **80/80 PSOs** con cachés de igual tamaño: `pso_cache.bin` v2 **`80 704 B`** y `pipeline_lib.bin` MHPL v1 **`15 020 B`** (Rust: `210 ms`, C++: `264 ms`).

## Análisis técnico de `v0.10.3` (4 bloques)

### Bloque 1 — Cierre de vías de escape de vtables CL/Device
- Re-hook de la vtable actual tras `Reset()`, `Close()` y en `ExecuteCommandLists`.
- Parcheo directo de la vtable del objeto + `QueryInterface` a `List6`/`List7` (con `Release` de temporales).
- Hook de `IUnknown::QueryInterface` (slot 0) con guards TLS de reentrancia para re-hookear interfaces superiores al vuelo.
- Cobertura de `DeviceFactory::CreateDevice` y `Device15..17`; filtro `riid_is_device_qi` para no parchear vtables no-device (DXGI u otros subobjetos).
- `MAX_VTABLES = 128` con contador/warning de overflow; sin filtro por tipo ni `riid` en `CreateCommandList`/`CreateCommandList1`.

### Bloque 2 — Enhanced Barriers (`ID3D12GraphicsCommandList7::Barrier`, slot 80)
- Structs y constantes del SDK `10.0.26100.0` (`D3D12_BARRIER_GROUP`, `D3D12_GLOBAL_BARRIER`, `D3D12_BUFFER_BARRIER`, `D3D12_TEXTURE_BARRIER`) verificados con `offset_of!`/`size_of!`.
- Hook instalado solo con QI positivo a `List7`; `maybe_flush_pending` + `flush_emu_state_if_active` antes de reenviar.
- Invalidación precisa de `TopologyCache` (`GLOBAL` con acceso escritura/UAV → `notify_resource_mutated(0)`; `BUFFER` → recurso rastreado).

### Bloque 3 — Traza opt-in `MESH_HYBRID_TRACE_CL=1` y test GPU real
- Flag atómico de coste cero apagado; emite eventos `CreateCommandList`, `CreateCommandList1`, `DeviceFactory::CreateDevice` y cambio de vtable en `Reset` dentro de `capture.jsonl`.
- Test GPU real: `CreateCommandList1` → QI `List6`/`List7` → `Reset` → `Close() == S_OK` con allocator real.

### Bloque 4 — Endurecimiento de auditoría
- `// SAFETY:` verificado en todos los bloques `unsafe` del diff; tests unitarios de filtro device, QI no-device, `Barrier` y swap de vtable; **150/150 PASS**.

## Resultados del benchmark de 8 modos (`MESH_HYBRID_CAPTURE=0`, 100 % paridad píxeles)

### 1. `Standard` — 9×9 directo (`N=1000`, `warmup=200`, `repeats=5`, hash `0xc8ac65937b9d7649`)

| Config | GPU µs (min..max) | CPU µs | Δ GPU vs `MeshEmu` VS | Δ GPU vs C++ `FAST` |
|---|---:|---:|---:|---:|
| `MeshEmu 0.3.1-beta` VS-mode | 13.79 (13.50..14.11) | 1.43 | 0.00 % | +11.69 % |
| `MeshEmu 0.3.1-beta` FALLBACK | 13.95 (13.51..14.07) | 1.42 | +1.15 % | +12.98 % |
| `C++ local` `FAST` | 12.35 (12.28..13.35) | 0.27 | −10.47 % | 0.00 % |
| `C++ local` `FALLBACK` | 18.67 (18.14..20.11) | 0.82 | +35.35 % | +51.17 % |
| `Rust FALLBACK` (packed FP16) | 17.92 (16.82..20.31) | 0.53 | +29.91 % | +45.10 % |
| **`Rust Tier-0 Indexed (auto)`** | **11.59 (10.41..12.79)** | **0.36** | **−15.93 %** | **−6.10 %** |
| **`Rust Dynamic (topo_cache=off)`** | **12.18 (11.99..12.37)** | **0.51** | **−11.66 %** | **−1.33 %** |

### 2. `Large` — 27×30 directo (`N=1000`, `warmup=200`, `repeats=5`, hash `0x46d12c32f7bd7fad`)

| Config | GPU µs (min..max) | CPU µs | Δ GPU vs `MeshEmu` VS | Δ GPU vs C++ `FAST` |
|---|---:|---:|---:|---:|
| `MeshEmu 0.3.1-beta` VS-mode | 70.96 (69.47..71.94) | 1.49 | 0.00 % | +49.79 % |
| `MeshEmu 0.3.1-beta` FALLBACK | 138.60 (137.49..145.48) | 1.42 | +95.32 % | +192.58 % |
| `C++ local` `FAST` | 47.37 (44.97..48.46) | 0.28 | −33.24 % | 0.00 % |
| `C++ local` `FALLBACK` | 147.87 (145.20..156.60) | 0.85 | +108.38 % | +212.14 % |
| `Rust FALLBACK` (packed FP16) | 147.70 (146.06..154.87) | 0.53 | +108.13 % | +211.77 % |
| **`Rust Tier-0 Indexed (auto)`** | **45.97 (45.06..48.31)** | **0.40** | **−35.22 %** | **−2.97 %** |
| **`Rust Dynamic (topo_cache=off)`** | **58.92 (57.07..60.73)** | **0.80** | **−16.97 %** | +24.37 % |

### 3. `MultiDispatch` — 9×9 directo (`N=32`, `warmup=32`, `repeats=5`, hash `0xc8ac65937b9d7649`)

| Config | GPU µs (min..max) | CPU µs | Δ GPU vs `MeshEmu` VS | Δ GPU vs C++ `FAST` | Telemetría warmup |
|---|---:|---:|---:|---:|---|
| `MeshEmu 0.3.1-beta` VS-mode | 13.42 (13.42..21.46) | 1.46 | 0.00 % | +17.68 % | — |
| `C++ local` `FAST` | 11.41 (10.41..104.08) | 0.28 | −15.02 % | 0.00 % | — |
| **`Rust Tier-0 Indexed (auto)`** | **10.41 (10.41..10.41)** | **0.39** | **−22.45 %** | **−8.75 %** | `topo_cache=hit 31, miss 1` |
| **`Rust Dynamic (topo_cache=off, fusion=auto)`** | **11.79 (11.65..27.20)** | **0.39** | **−12.17 %** | +3.35 % | `fused=32, max_batch=32` |

### 4. `Indirect`, `IndirectLarge` y `AsMs`

| Modo | Config | GPU µs (min..max) | CPU µs | Δ GPU vs C++ |
|---|---|---:|---:|---:|
| `Indirect` (9×9) | `C++ local` `FAST` | 14.79 (14.42..15.55) | 1.87 | 0.00 % |
| `Indirect` (9×9) | **`Rust rs_fast`** | **13.96 (13.95..14.29)** | **1.85** | **−5.58 %** |
| `Indirect` (9×9) | `Rust rs_fallback` | 13.86 (13.48..15.70) | 1.86 | −6.27 % |
| `IndirectLarge` (27×30) | `C++ local` `FAST` | 56.08 (53.81..56.88) | 1.86 | 0.00 % |
| `IndirectLarge` (27×30) | **`Rust rs_fast`** | **56.11 (54.60..57.53)** | **1.87** | +0.04 % |
| `IndirectLarge` (27×30) | `Rust rs_fallback` | 128.27 (120.14..136.13) | 1.86 | +128.72 % |
| `AsMs` (cull 49.11 %, hash `0x02441de45ad058c5`) | `C++ local` `AS+MS` | 12.91 (12.44..14.58) | 3.49 | 0.00 % |
| `AsMs` (cull 49.11 %, hash `0x02441de45ad058c5`) | **`Rust rs_asms`** | **10.72 (10.62..10.73)** | **3.05** | **−16.97 %** |

### 5. `ColdStart` (1 PSO) y `ColdStartHeavy` (16 PSOs)

| Suite | Config | `pso_med` (ms) | `rep1` (ms) | Δ vs `MeshEmu` cold | Δ vs C++ prewarmed | Sonda `rs_prewarmed` |
|---|---|---:|---:|---:|---:|---|
| `ColdStart` | `MeshEmu 0.3.1-beta` | 0.852 | 3.567 | 0.00 % | +74.38 % | — |
| | `C++ local` prewarmed | 0.489 | 0.615 | −42.65 % | 0.00 % | — |
| | `Rust rs_cold` | 1.159 | 4.204 | +35.94 % | +137.06 % | — |
| | **`Rust rs_prewarmed`** | **0.428** | **0.668** | **−49.79 %** | **−12.44 %** | `meta_hits=1/1, dxil_parses=0, lib_hits=2/2, rej=0` |
| `ColdStartHeavy` | `MeshEmu 0.3.1-beta` | 9.567 | 47.647 | 0.00 % | +171.88 % | — |
| | `C++ local` prewarmed | 3.519 | 3.673 | −63.22 % | 0.00 % | — |
| | `Rust rs_cold` | 12.770 | 66.200 | +33.48 % | +262.91 % | — |
| | **`Rust rs_prewarmed`** | **3.297** | **3.394** | **−65.54 %** | **−6.30 %** | `meta_hits=16/16, dxil_parses=0, lib_hits=32/32, rej=0` |

## Muestras oficiales `D3D12MeshShaders` (4/4 OK, `exit=0`, `skipped=0`, `failed_files=0`)

- `MeshletRender`: `FAST=1731`
- `MeshletInstancing`: `FAST=582`
- `MeshletCull`: `FALLBACK=1722`
- `DynamicLOD`: `FALLBACK=580`
