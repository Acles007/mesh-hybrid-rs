# Benchmark `v0.10.4` — `mesh-hybrid-rs` (Hito 6.4, hotfix Issue #1 / #2)

> Datos en bruto saneados: [`docs/benchmark_v0104_results.json`](benchmark_v0104_results.json)
> (`schema=mesh-hybrid-rs-bench-v0104`, `milestone="Hito 6.4"`, `version="0.10.4"`, sin rutas locales ni hostname).
> Script reproducible: [`scripts/run_hito3_benchmark.ps1`](../scripts/run_hito3_benchmark.ps1).
> Ejecución: `2026-12-23T01:15:28Z`. Host: Windows 10 (`10.0.19044`), **16 CPUs lógicos**,
> GPU **AMD Radeon (TM) Graphics** (`MeshShaderTier=0` real, `HighestShaderModel=0x67`),
> Agility SDK `1.618.3.0.20251110.1`. `MESH_HYBRID_CAPTURE=0` en repeticiones cronometradas; paridad de píxeles **100 %** (`big_pixels_gt2 = 0`).
> Los hashes de píxeles de `Indirect`/`IndirectLarge` se validan en cada ejecución contra la referencia CPU y contra el hash directo de la misma sesión/GPU (`reference.direct_reference_*`), sin hashes hardcodeados por GPU.

## Binarios auditados

| Artefacto | Tamaño | Exports | Imports prohibidos | SHA-256 |
|---|---:|---:|---:|---|
| `d3d12.dll` (Rust `v0.10.4`, LTO fat) | **1 295 360 B** (−24.1 % vs C++ local) | **70** (69 + `@99 NONAME`) | **0** | `f63f7b6a5ed22b0b3f6ac0e2fd188bb04d9164923c3e26cd8c724b7905448036` |
| `d3d12.dll` (C++ local actual) | 1 705 984 B | **70** | — | `697dede40b6625751a822f3132045dd472320c8bf8c53af136b77d987e4d5f80` |
| `d3d12.dll` (`MeshEmu 0.3.1-beta`) | 576 000 B | — | — | `9967b1cef0a2f8fd5c538c6b1c25f373c9677f50cf41d4caa206f667229a03c2` |
| `mesh_warmer.exe` (Rust `v0.10.4`, LTO fat) | **1 409 536 B** | `D3D12SDKPath` + `D3D12SDKVersion` | **0** | `52774ed2ec4a2af9def60d465af52e8b0b920f37a25741c620a1337d1d1629da` |
| `mesh_warmer.exe` (C++ local actual) | 1 197 568 B | — | — | `be0cfbf6e53eae5c2e716dbaffc1f2715f8a28f03d3912aa2cacbe2e4ad42663` |

## Análisis técnico de `v0.10.4` (4 bloques)

### Bloque 1 — Issue #1: vtables por instancia (Agility SDK 1.620.2, `cl+0x5d8`)
- `SlotTab` sin tope fijo (`MAX_VTABLES` eliminado): `canonical_orig` por slot + mapa dinámico solo para originales no canónicos; `orig_for(obj)` en O(1) nunca devuelve `NULL` para un slot hookeado.
- Escritura atómica de slots; `VirtualQuery` evita `VirtualProtect` en páginas heap RW y solo lo usa (restaurando protección) en páginas de solo lectura.
- `unregister_vtable` al destruir la CL (`Release == 0`); `cl_core_hooks_installed` sin falsos positivos; post-hook de `QueryInterface` idempotente y filtrado para no tocar DXGI/subobjetos; traza `close_vtable_change`.
- Tests: >300 vtables por instancia, vtable copiada de plantilla parcheada, heap RW sin `VirtualProtect`, read-only con restauración, originales no canónicos, `unregister_vtable`, y test GPU real `gpu_swapchain_and_command_allocator_reset_sequence` (`IDXGIFactory4` + SwapChain + `CreateCommandList1` → `Reset` → `Close` → `ExecuteCommandLists` → fence → `CommandAllocator::Reset`, todo `S_OK`).

### Bloque 2 — Issue #2: warmer NVIDIA (`0x80070057`)
- `mesh_warmer.exe` exporta `D3D12SDKVersion`/`D3D12SDKPath` (`/EXPORT:...,DATA` desde `build.rs`) con política dinámica: activa exports solo si se pide Agility y existe `D3D12\D3D12Core.dll`; si no, neutraliza `0`/`""` para runtime inbox.
- `SetSDKVersion` como diagnóstico con `HRESULT`; staging con árbol `D3D12\` completo; `--d3d12-debug`/`MESH_HYBRID_WARMER_DEBUG=1` con Debug Layer + `ID3D12InfoQueue` (volcado `mesh_warmer[d3d12-debug]`), `--d3d12-debug-smoke` y campos `d3d12_*` en el report.
- Test de integración `d3d12_debug_smoke_inbox_zero_infoqueue_errors`: `d3d12_infoqueue_errors=0`, `psos_compiled=1`; con Agility 1.618.3 local `d3d12_core_path` apunta al core local (`exports_enabled; SetSDKVersion=ok`).

### Bloque 3 — Benchmark GPU-agnóstico y reproducibilidad
- `Indirect`/`IndirectLarge` validan cada repetición contra la referencia CPU determinista (`big_pixels_gt2 == 0`) y contra el hash directo de warmups Rust de la misma sesión/GPU; si `Standard`/`Large` corren en la misma invocación se cruza además con el hash Rust directo local de esa suite.
- `results.json` añade `reference.direct_reference_hash` / `direct_reference_source` y, por configuración indirect, `pixel_match.direct_reference_hash` / `direct_reference_match`.
- Resolución automática de insumos Hito 5B desde `build\prep_hito5b\` o `build\bench_*\work\warm_inputs_rs\` (error explícito con parámetros si no existen), sin parches manuales en clones limpios.

### Bloque 4 — Verificación
- `cargo check --workspace`: 0 warnings; `cargo test --workspace`: **161 passed / 0 failed**; `cargo clippy --workspace --all-targets -- -D warnings`: 0 warnings; `cargo build --release -p mh-warmer -p mh-proxy`: OK.
- **4/4 samples oficiales `D3D12MeshShaders`** (`exit=0`, `skipped=0`, `failed_files=0`): `MeshletRender` `FAST=1725`, `MeshletInstancing` `FAST=537`, `MeshletCull` `FALLBACK=1686`, `DynamicLOD` `FALLBACK=579`.
- Auditoría `verifier`: **APTO** (0 bloqueantes); `forbid(unsafe_code)` intacto en `mh-abi`/`mh-dxil`; `refs/` intacto; `// SAFETY:` en todos los bloques `unsafe` del diff.

## Resultados del benchmark de 8 modos (`MESH_HYBRID_CAPTURE=0`, 100 % paridad píxeles)

### 1. `Standard` — 9×9 directo (`N=1000`, `warmup=200`, `repeats=5`, hash `0xc8ac65937b9d7649`)

| Config | GPU µs (min..max) | CPU µs | Δ GPU vs `MeshEmu` VS | Δ GPU vs C++ `FAST` |
|---|---:|---:|---:|---:|
| `MeshEmu 0.3.1-beta` VS-mode | 13.98 (13.54..14.59) | 1.46 | 0.00 % | +9.17 % |
| `MeshEmu 0.3.1-beta` FALLBACK | 13.99 (13.51..18.51) | 1.47 | +0.11 % | +9.29 % |
| `C++ local` `FAST` | 12.80 (12.69..17.25) | 0.29 | −8.40 % | 0.00 % |
| `C++ local` `FALLBACK` | 19.18 (18.62..21.70) | 0.92 | +37.23 % | +49.81 % |
| `Rust FALLBACK` (packed FP16) | 18.20 (17.79..18.86) | 0.63 | +30.21 % | +42.14 % |
| **`Rust Tier-0 Indexed (auto)`** | **10.96 (10.76..11.36)** | **0.38** | **−21.57 %** | **−14.39 %** |
| **`Rust Dynamic (topo_cache=off)`** | **12.56 (12.04..12.82)** | **0.56** | **−10.12 %** | **−1.88 %** |

### 2. `Large` — 27×30 directo (`N=1000`, `warmup=200`, `repeats=5`, hash `0x46d12c32f7bd7fad`)

| Config | GPU µs (min..max) | CPU µs | Δ GPU vs `MeshEmu` VS | Δ GPU vs C++ `FAST` |
|---|---:|---:|---:|---:|
| `MeshEmu 0.3.1-beta` VS-mode | 73.18 (72.13..80.89) | 1.46 | 0.00 % | +55.71 % |
| `MeshEmu 0.3.1-beta` FALLBACK | 161.68 (148.22..168.81) | 1.51 | +120.92 % | +243.98 % |
| `C++ local` `FAST` | 47.00 (46.17..48.00) | 0.29 | −35.78 % | 0.00 % |
| `C++ local` `FALLBACK` | 212.64 (207.97..215.02) | 0.92 | +190.55 % | +352.40 % |
| `Rust FALLBACK` (packed FP16) | 215.36 (207.86..216.96) | 0.54 | +194.27 % | +358.20 % |
| **`Rust Tier-0 Indexed (auto)`** | **47.55 (46.37..48.05)** | **0.37** | **−35.03 %** | **+1.16 %** |
| **`Rust Dynamic (topo_cache=off)`** | **65.67 (60.94..70.54)** | **0.87** | **−10.27 %** | +39.71 % |

### 3. `MultiDispatch` — 9×9 directo (`N=32`, `warmup=32`, `repeats=5`, hash `0xc8ac65937b9d7649`)

| Config | GPU µs (min..max) | CPU µs | Δ GPU vs `MeshEmu` VS | Δ GPU vs C++ `FAST` | Telemetría warmup |
|---|---:|---:|---:|---:|---|
| `MeshEmu 0.3.1-beta` VS-mode | 13.42 (13.42..13.42) | 1.51 | 0.00 % | +28.93 % | — |
| `C++ local` `FAST` | 10.41 (10.41..10.96) | 0.29 | −22.44 % | 0.00 % | `topo_cache=hit 31, miss 1` |
| **`Rust Tier-0 Indexed (auto)`** | **10.41 (10.41..10.41)** | **0.39** | **−22.44 %** | **0.00 %** | `topo_cache=hit 31, miss 1` |
| **`Rust Dynamic (topo_cache=off, fusion=auto)`** | **11.88 (11.81..12.08)** | **0.33** | **−11.50 %** | +14.11 % | `fused=32, max_batch=32` |

### 4. `Indirect`, `IndirectLarge` y `AsMs`

| Modo | Config | GPU µs (min..max) | CPU µs | Δ GPU vs C++ | Validación de paridad |
|---|---|---:|---:|---:|---|
| `Indirect` (9×9, hash `0xc8ac65937b9d7649`) | `C++ local` `FAST` | 14.55 (14.34..14.68) | 4.42 | 0.00 % | CPU `big_pixels_gt2 == 0`; directo `true` |
| `Indirect` (9×9) | `Rust rs_fallback` | 13.93 (13.49..14.13) | 1.95 | −4.26 % | CPU `big_pixels_gt2 == 0`; directo `true` |
| `Indirect` (9×9) | **`Rust rs_fast`** | **14.09 (13.70..14.59)** | **2.06** | **−3.21 %** | CPU `big_pixels_gt2 == 0`; directo `true` |
| `IndirectLarge` (27×30, hash `0x46d12c32f7bd7fad`) | `C++ local` `FAST` | 56.08 (55.64..67.05) | 4.29 | 0.00 % | CPU `big_pixels_gt2 == 0`; directo `true` |
| `IndirectLarge` (27×30) | `Rust rs_fallback` | 149.14 (139.43..155.77) | 2.00 | +165.92 % | CPU `big_pixels_gt2 == 0`; directo `true` |
| `IndirectLarge` (27×30) | **`Rust rs_fast`** | **56.23 (55.68..56.65)** | **1.93** | **+0.26 %** | CPU `big_pixels_gt2 == 0`; directo `true` |
| `AsMs` (cull 49.11 %, hash `0x02441de45ad058c5`) | `C++ local` `AS+MS` | 13.11 (12.36..14.58) | 3.57 | 0.00 % | 25 976 / 51 044 píxeles cubiertos |
| `AsMs` (cull 49.11 %, hash `0x02441de45ad058c5`) | **`Rust rs_asms`** | **11.01 (10.85..11.47)** | **3.29** | **−16.04 %** | 25 976 / 51 044 píxeles cubiertos |

Referencias directas de sesión (`results.json`):
- `Indirect`: `direct_reference_hash=0xc8ac65937b9d7649`, `direct_reference_source=warmup_direct_same_session_gpu`, `local_direct_reference_source=Standard_rs_direct_same_run`, `local_direct_reference_match=true`.
- `IndirectLarge`: `direct_reference_hash=0x46d12c32f7bd7fad`, `direct_reference_source=warmup_direct_same_session_gpu`, `local_direct_reference_source=Large_rs_direct_same_run`, `local_direct_reference_match=true`.

### 5. `ColdStart` (1 PSO) y `ColdStartHeavy` (16 PSOs)

| Suite | Config | `pso_med` (ms) | `rep1` (ms) | Δ vs `MeshEmu` cold | Δ vs C++ prewarmed | Sonda `rs_prewarmed` |
|---|---|---:|---:|---:|---:|---|
| `ColdStart` | `MeshEmu 0.3.1-beta` | 0.972 | 3.744 | 0.00 % | −18.82 % | — |
| | `C++ local` prewarmed | 1.197 | 1.490 | +23.18 % | 0.00 % | — |
| | `Rust rs_cold` | 2.219 | 4.419 | +128.39 % | +85.41 % | — |
| | **`Rust rs_prewarmed`** | **1.285** | **1.423** | +32.24 % | +7.35 % | `meta_hits=1/1, dxil_parses=0, lib_hits=2/2, rej=0` |
| `ColdStartHeavy` | `MeshEmu 0.3.1-beta` | 9.855 | 47.013 | 0.00 % | +161.35 % | — |
| | `C++ local` prewarmed | 3.771 | 3.732 | −61.74 % | 0.00 % | — |
| | `Rust rs_cold` | 13.043 | 74.974 | +32.34 % | +245.89 % | — |
| | **`Rust rs_prewarmed`** | **3.443** | **3.538** | **−65.06 %** | **−8.69 %** | `meta_hits=16/16, dxil_parses=0, lib_hits=32/32, rej=0` |

> Nota de varianza: en este host compartido (`ColdStart` 1 PSO) los valores absolutos y medianas fluctúan entre ejecuciones (el propio `C++ local` prewarmed varía ~0.5–1.2 ms). En esta ejecución `Rust rs_prewarmed` tiene media **1.062 ms** (min **0.440 ms**) frente a `C++ local` prewarmed media **1.108 ms** (min **0.589 ms**); la mediana de `rs_prewarmed` queda +7.35 % por encima solo por dispersión de cola. `ColdStartHeavy` (16 PSOs) es estable y `rs_prewarmed` queda **−8.69 %** vs C++ prewarmed.

## Muestras oficiales `D3D12MeshShaders` (4/4 OK, `exit=0`, `skipped=0`, `failed_files=0`)

- `MeshletRender`: `FAST=1725`
- `MeshletInstancing`: `FAST=537`
- `MeshletCull`: `FALLBACK=1686`
- `DynamicLOD`: `FALLBACK=579`

## Reproducción

```powershell
cargo build --release -p mh-warmer -p mh-proxy
powershell -NoProfile -ExecutionPolicy Bypass -File scripts\run_hito3_benchmark.ps1 -OutDir build\bench_v0104
```
