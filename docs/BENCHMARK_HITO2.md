# Análisis Técnico y Benchmark — Hito 2 (`v0.8.0-alpha.1`)

> Datos en bruto saneados: [`docs/benchmark_hito2_results.json`](benchmark_hito2_results.json)
> (`schema=mesh-hybrid-rs-bench-hito2-v1`, sin rutas locales ni hostname).
> Script reproducible: [`scripts/run_hito2_benchmark.ps1`](../scripts/run_hito2_benchmark.ps1).
> Micro-benchmark DXIL: [`crates/mh-warmer/examples/bench_dxil_e2e.rs`](../crates/mh-warmer/examples/bench_dxil_e2e.rs).
> Ejecución: `2026-12-21T01:05:15Z`. Host: Windows 10 (`10.0.19044`), **16 CPUs lógicos**,
> GPU **AMD Radeon (TM) Graphics** (`MeshShaderTier=0` real), Agility SDK `D3D12Core.dll` `1.618.3.0.20251110.1`,
> DXC `1.9.2602.17`.

## Binarios medidos

| Artefacto | Tamaño | Δ tamaño | SHA-256 |
|---|---:|---:|---|
| `mesh_warmer.exe` (Rust Hito 2, LTO fat) | **580 608 B** (567 KiB) | **−38.9 %** | `5785bb4c545524bc8143f740e67bf43b32792b1f9ed612ebb45854f540ab5a47` |
| `mesh_warmer.exe` (C++ v0.8.0 Release) | 950 272 B (928 KiB) | — | `492ee9f95a01c19859859fec8c5bd6744ff15c4d33332bb836fcb2c97f6dab1d` |
| `d3d12.dll` (proxy C++ v0.8.0, consumo Pilar C) | — | — | `85cd8354beab96fbdbf6a64bb2830fafbc4025551166d64b16e1471f22379abf` |
| `d3d12.dll` (`MeshEmu` 0.3.1-beta, referencia) | — | — | `0074144d0e0174ba9c43f3db508169bb0c6d66284e7d3f0f8f4fc00204229b0e` |

## Análisis técnico del Hito 2

1. **Arquitectura sin imports estáticos prohibidos (`dumpbin /imports`):**
   - `mesh_warmer.exe` (Rust): **cero** imports estáticos de `d3d12.dll`, `dxgi.dll`, `dxcompiler.dll` ni `MSVCP140.dll`.
     Solo enlaza `kernel32.dll`, `api-ms-win-core-synch-l1-2-0.dll`, `ntdll.dll`, `bcryptprimitives.dll`, `VCRUNTIME140.dll` y el UCRT.
   - `mesh_warmer.exe` (C++ v0.8.0): importa estáticamente `dxgi.dll` y `MSVCP140.dll` además del runtime CRT.
   - Toda resolución D3D12/DXGI/DXC en Rust ocurre vía `LoadLibraryExW` + `GetProcAddress` en `crates/mh-d3d12-raw`.

2. **Seguridad y contratos binarios:**
   - `crates/mh-abi` y `crates/mh-dxil` mantienen `#![forbid(unsafe_code)]`.
   - `crates/mh-d3d12-raw` añade `ComPtr<T>` genérico con `Release()` automático en `Drop`, `query_interface`,
     `RealDxgi` (`System32\dxgi.dll`), y vtables COM D3D12/DXGI verificadas con `size_of!`/`offset_of!` y tests en GPU real
     (incluyendo `ID3D12Device6::SetBackgroundProcessingMode` en slot **65** para Win32 MSVC x64).
   - `crates/mh-warmer` implementa descubrimiento y carga paralela (`rayon`), planificación determinista de **5 etapas**
     (`CsFast`, `CsFallback`, `AsCs`, `VsFast`, `VsFallback`), `NullVs` precompilado, staging `--target-exe`/`--exe-name`
     con guarda anti-recursión `--staged`, identidad runtime `pso_cache_identity.h` (`adapter_luid` + `mix_identity_with_core`),
     y escritura atómica de `pso_cache.bin` v2 + `pipeline_lib.bin` MHPL v1.

3. **Paridad binaria verificada byte a byte en tamaño e interoperabilidad:**
   - Ambos warmers (Rust y C++) generan sobre los mismos 16 bundles ABI 11 (64 PSOs):
     - `pso_cache.bin` v2: **64 576 B** (Rust) vs **64 576 B** (C++).
     - `pipeline_lib.bin` MHPL v1: **12 204 B** (Rust) vs **12 204 B** (C++).
   - Al consumir los artefactos generados por **Rust** dentro del proxy **C++ v0.8.0**, el resultado es **10/10 hits** en `ColdStart`
     y **96/96 hits** en `ColdStartHeavy`, con **0 blobs rechazados** y **0 ignorados**.

---

## Resultados del Benchmark

### Pilar A — Traducción DXIL (`mh-dxil` Rust vs `MeshEmu` `convert.py` + `dxasm.exe`)

Escena: `ms_game.dxil` (4 300 B) + `ps_simple.dxil` (3 072 B). `iters=30` (reescritura pura), `e2e_iters=5` (E2E + COM DXC in-process),
`repeats=5` para `MeshEmu convert.py` en frío (sin `.ll` pre-desensamblados).

| Implementación / Ruta | Mediana (ms) | Min (ms) | Max (ms) | Speedup vs `MeshEmu` (1 par) |
|---|---:|---:|---:|---:|
| Rust `mh-dxil` puro (par FAST: `fast_cs` + `fast_vs`, sin DXC) | **0.889** | 0.832 | 1.137 | **204.6×** |
| Rust `mh-dxil` puro (ABI 11 completo: FAST + FALLBACK) | **1.513** | 1.441 | 1.804 | — |
| Rust E2E (`mh-dxil` + COM DXC in-process, par FAST) | **3.143** | 3.048 | 3.198 | **57.88×** |
| Rust E2E (`mh-dxil` + COM DXC in-process, ABI 11 completo) | **8.487** | 8.425 | 8.617 | **21.43×** |
| `MeshEmu` `convert.py` + `dxasm.exe` (1 par, VS-mode) | 181.91 | 179.59 | 3 302.13 | 1.00× |
| `MeshEmu` `convert.py` + `dxasm.exe` (16 pares, VS-mode) | 1 698.16 | 1 686.39 | 1 808.94 | — |

Tamaños DXBC generados por Rust E2E: `fast_cs=4 976 B`, `fast_vs=4 712 B`, `fallback_cs=5 396 B`, `fallback_vs=3 808 B`.
El salto de ~58× en E2E FAST frente a `MeshEmu` `convert.py` se explica por eliminar el arranque de Python + subprocesos externos (`dxasm.exe`/`dxc.exe`) y ejecutar el parser/rewriter LLVM 3.7 en memoria con Rust seguro.

---

### Pilar B — Warmer offline paralelo (`mesh_warmer.exe` Rust `rayon` vs C++ v0.8.0)

Carga: **16 bundles ABI 11 = 64 PSOs**, `--exe-name bench_harness.exe --sdk-version 618 --sdk-path .\D3D12\`,
5 repeticiones intercaladas (`rs`/`cpp` alternados). Todas las corridas: `exit=0`, `psos_compiled=64`, `psos_failed=0`,
`commit_status=ok`, `pso_cache.bin=64 576 B` (64 entradas), `pipeline_lib.bin=12 204 B` (64 entradas).

| Configuración | Rust `wall_ms` (mediana) | C++ `wall_ms` (mediana) | Δ `wall_ms` | Rust interno `total_time_ms` | C++ interno `total_time_ms` | Δ interno |
|---|---:|---:|---:|---:|---:|---:|
| `1 thread` (`--threads 1`) | 229.2 | 197.9 | +15.80 % | 127 | 120 | +5.83 % |
| `4 threads` (`--threads 4`) | 216.6 | 201.2 | +7.63 % | **112** | 119 | **−5.88 %** |
| `auto` (16 threads) | 208.8 | 193.5 | +7.93 % | **108** | 112 | **−3.57 %** |

**Lectura honesta:** en el tiempo interno real de warming D3D12 (`total_time_ms`), Rust con `rayon` supera ligeramente a C++ en **4 threads (−5.88 %)** y **16 threads (−3.57 %)**, con menor dispersión (`std=1.09 ms` en auto vs `22.30 ms` en C++). El tiempo `wall_ms` total del proceso queda ~15–31 ms por encima (+7.6 %/+7.9 %) debido al staging y limpieza segura del proceso hijo con reintentos.

---

### Pilar C — Consumo real en GPU: `ColdStart` (`PsoCount=1`) y `ColdStartHeavy` (`PsoCount=16`)

Procesos frescos intercalados, `HARNESS_MS_GAME=1`, rejilla 9×9, Agility SDK `1.618.3`.
Validación de píxeles contra referencia CPU determinista: **PASS en el 100 % de repeticiones**
(`pixel_hash=0xc8ac65937b9d7649`, `covered=51 044`, `max_channel_delta=1/255`, `big_pixels_gt2=0`).

#### `ColdStart` (`PsoCount=1`, `Repeats=5`)

| Config | `pso_create_ms` mediana | Media ± std | `rep1` frío (ms) | GPU 1er disp (ms) | Hits (`pipeline_lib`) | Rej / Ign | Δ vs `meshemu_cold` | Δ vs `mh_cold` |
|---|---:|---:|---:|---:|---:|---:|---:|---:|
| `meshemu_cold` | 0.870 | 3.686 ± 6.283 | 14.925 | 0.098 | 0 | 0 / 0 | 0.00 % | −30.11 % |
| `mh_cold` | 1.245 | 1.809 ± 1.285 | 4.107 | 0.097 | 0 | 0 / 0 | +43.09 % | 0.00 % |
| `mh_prewarmed_cpp` | 1.305 | 1.829 ± 1.355 | 4.247 | 0.097 | 10 | **0 / 0** | +49.93 % | +4.78 % |
| `mh_prewarmed_rs` | **1.157** | **1.733 ± 1.310** | **4.076** | **0.096** | **10** | **0 / 0** | +32.98 % | **−7.07 %** |

#### `ColdStartHeavy` (`PsoCount=16`, `Repeats=3`)

| Config | `pso_create_ms` mediana | `per_pso` mediana | `rep1` frío (ms) | GPU 1er disp (ms) | Hits (`pipeline_lib`) | Rej / Ign | Δ vs `meshemu_cold` | Δ vs `mh_cold` |
|---|---:|---:|---:|---:|---:|---:|---:|---:|
| `meshemu_cold` | 9.201 | 0.575 | 44.046 | 0.022 | 0 | 0 / 0 | 0.00 % | −32.40 % |
| `mh_cold` | 13.610 | 0.851 | 62.283 | 0.095 | 0 | 0 / 0 | +47.93 % | 0.00 % |
| `mh_prewarmed_cpp` | 13.442 | 0.840 | 62.914 | 0.021 | 96 | **0 / 0** | +46.10 % | −1.24 % |
| `mh_prewarmed_rs` | **13.186** | **0.824** | **57.719** | 0.095 | **96** | **0 / 0** | +43.32 % | **−3.11 %** |

---

## Nota de honestidad y línea base para Hito 3/4

- **Alcance de Hito 2:** el proxy runtime `d3d12.dll` en Rust (`mh-emu` + `mh-proxy`) corresponde al **Hito 3**. Por ello, el Pilar C valida la **interoperabilidad binaria real** alimentando el proxy C++ v0.8.0 con los artefactos (`pso_cache.bin` v2 y `pipeline_lib.bin` MHPL v1) generados por `mesh_warmer.exe` Rust Hito 2.
- **Caché interna del driver AMD:** en `ColdStart`/`ColdStartHeavy`, `rep1` refleja el arranque más frío; a partir de `rep2`, el driver AMD reutiliza su caché de sesión, por lo que los deltas entre `mh_cold`, `mh_prewarmed_cpp` y `mh_prewarmed_rs` son modestos (~1–7 %) aunque consistentes y con **100 % de hits de `pipeline_lib.bin`**.
- **Referencia histórica de throughput GPU (C++ v0.8.0 vs `MeshEmu` 0.3.1-beta, objetivo a igualar/superar en Hito 3/4):**
  - `Standard` (9×9): `mh_fast` 16.09 µs vs `meshemu_vs` 15.08 µs (+6.70 %), `mh_fallback` 15.00 µs.
  - `Large` (27×30): `mh_fast` **57.56 µs** vs `meshemu_vs` 74.02 µs (**−22.24 %**) vs `mh_fallback` 142.29 µs (**−59.55 %**).
  - `IndirectLarge` (27×30): `mh_fast` **58.43 µs** vs `mh_fallback` 140.85 µs (**−58.52 %**).
  - `AsMs` (9×9, 49.11 % AS cull): `mh_fallback` **17.48 µs** (CPU 8.05 µs).

## Reproducción

```powershell
# 1. Compilar binarios release (incluye micro-benchmark DXIL)
cargo build --release -p mh-warmer -p mh-proxy
cargo build --release -p mh-warmer --example bench_dxil_e2e

# 2. Ejecutar suite completa (Pilares A, B y C; no modifica refs/ ni el repo C++)
powershell -NoProfile -ExecutionPolicy Bypass -File scripts\run_hito2_benchmark.ps1
```
