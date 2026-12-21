# Análisis Técnico y Benchmark End-to-End — Hito 3 (`v0.8.0-alpha.2`)

> Datos en bruto saneados: [`docs/benchmark_hito3_results.json`](benchmark_hito3_results.json)
> (`schema=mesh-hybrid-rs-bench-hito3-v1`, sin rutas locales ni hostname).
> Script reproducible: [`scripts/run_hito3_benchmark.ps1`](../scripts/run_hito3_benchmark.ps1).
> Ejecución: `2026-12-21T03:33:17Z`. Host: Windows 10 (`10.0.19044`), **16 CPUs lógicos**,
> GPU **AMD Radeon (TM) Graphics** (`MeshShaderTier=0` real, `HighestShaderModel=0x67`),
> Agility SDK `D3D12Core.dll` `1.618.3.0.20251110.1`, DXC `1.9.2602.17`.

## Binarios medidos

| Artefacto | Tamaño | Δ vs C++ v0.8.0 | Exports | SHA-256 |
|---|---:|---:|---:|---|
| `d3d12.dll` (Rust Hito 3, LTO fat) | **943 616 B** (922 KiB) | **−16.6 %** | 142 (70 `.def` + internos `real_*`) | `1f21d541f7b1a9a337709e8ab4864c9c6789d55bb17d850ee5d7fd28273a48bb` |
| `d3d12.dll` (C++ v0.8.0 Release) | 1 131 520 B (1 105 KiB) | — | 70 | `85cd8354beab96fbdbf6a64bb2830fafbc4025551166d64b16e1471f22379abf` |
| `d3d12.dll` (`MeshEmu` 0.3.1-beta) | 576 000 B (563 KiB) | — | — | `0074144d0e0174ba9c43f3db508169bb0c6d66284e7d3f0f8f4fc00204229b0e` |
| `mesh_warmer.exe` (Rust Hito 3, LTO fat) | **580 608 B** (567 KiB) | **−38.9 %** | — | `ebdecbaad85d8003fdc6ef78717012351ab633efee270486aebf5212cc46ec33` |
| `mesh_warmer.exe` (C++ v0.8.0 Release) | 950 272 B (928 KiB) | — | — | `492ee9f95a01c19859859fec8c5bd6744ff15c4d33332bb836fcb2c97f6dab1d` |

## Análisis técnico del Hito 3

1. **Cero imports estáticos prohibidos (`dumpbin /imports`):**
   - `target\release\d3d12.dll` (Rust): **0** imports estáticos de `d3d12.dll`, `dxgi.dll`, `dxcompiler.dll` ni `MSVCP140.dll`.
     Solo enlaza `kernel32.dll`, `api-ms-win-core-synch-l1-2-0.dll`, `ntdll.dll`, `bcryptprimitives.dll`, `VCRUNTIME140.dll`, `api-ms-win-crt-string-l1-1-0.dll` y `api-ms-win-crt-runtime-l1-1-0.dll`.
   - `d3d12.dll` (C++ v0.8.0): importa estáticamente `dxgi.dll` y `MSVCP140.dll`.
   - **Nota sobre exports (`dumpbin /exports`):** Rust expone los 70 exports `.def` D3D12 exactos más símbolos internos `#[no_mangle]` (`real_*`, `mh_not_here`, `DllMain`, total 142) referenciados por `global_asm!`. Limpiar/ocultar esos símbolos internos queda como afinamiento opcional de Hito 4.

2. **Arquitectura `mh-emu` + `mh-proxy`:**
   - `crates/mh-abi` y `crates/mh-dxil` mantienen `#![forbid(unsafe_code)]`; en Fase 3C se corrigió `decode_signed_vbr_exact` en `crates/mh-dxil/src/ir.rs` (`wrapping_neg()` según LLVM 3.7 `DecodeSignRotatedValue`).
   - `crates/mh-d3d12-raw`: ampliado con `ID3D12Resource`, `ID3D12Heap`, `ID3D12DescriptorHeap`, `ID3D12CommandSignature`, `ID3D12Fence`, `ID3D12Device7..9`, `D3D12_INDIRECT_ARGUMENT_TYPE_DISPATCH_MESH = 10` y `gpu_abi` **2/2 PASS**.
   - `crates/mh-emu` (**13 tests PASS**): `stream.rs` (tamaños Win64 SDK exactos incl. stream de 688 B), `logic.rs` (`FAST_R16_DIRECT`/`COMPACTED`/`FALLBACK`, `nan_free`, firmas hasta 64 args), `track.rs` (`ClState` dirty-tracking + `flush_emu_state_if_active`), `cache.rs` (`pipeline_lib.bin` MHPL v1 → `pso_cache.bin` v2 → frío, `compile_hlsl` para `gen_vs`, `capture.jsonl`), `root_sig.rs` (`space 999` + dedup) y `engine.rs` (`MS`, `AS+MS`, `LINE`, `ExecuteIndirect` 64 args).
   - `crates/mh-proxy` (**3 tests PASS**): `d3d12.def` (70 exports), 66 thunks `core::arch::global_asm!`, `SlotTab` lock-free en lectura con `VirtualProtect` + `pin_self()`, `DllMain` mínimo seguro bajo loader lock y carga diferida Agility SDK.

3. **Validación en samples oficiales `D3D12MeshShaders` (GPU real):**
   - **4/4 samples PASS** (`exit=0`, `convOk=7/7`, `convFail=0`, `skipped=0`, `failed_files=0`):
     - `MeshletRender`: 348/348 `FAST` (`skip=0`).
     - `MeshletInstancing`: 346/346 `FAST` (`skip=0`).
     - `MeshletCull`: 1 020/1 020 (`asMs=680`, `line=340`, `skip=0`).
     - `DynamicLOD`: 343/343 `AS+MS` (`skip=0`).

---

## Resultados del Benchmark (7 modos)

Todas las mediciones de throughput corren con **`MESH_HYBRID_CAPTURE` desactivado**, repeticiones intercaladas (orden invertido en repeticiones pares) y validación de píxeles contra referencia CPU determinista (`pass=true`, `big_pixels_gt2=0` en el **100 %** de corridas).

### 1. `Standard` — 9×9 directo (`N=1000`, `warmup=200`, `repeats=5`)

Hash exacto en las 6 configs: `0xc8ac65937b9d7649` (`51 044/65 536` píxeles cubiertos).

| Config | GPU µs/disp (mediana) | Min | Max | CPU µs/disp | Δ vs `meshemu_vs` | Δ vs `cpp_fast` |
|---|---:|---:|---:|---:|---:|---:|
| `meshemu_vs` | 14.50 | 13.60 | 24.98 | 1.40 | 0.00 % | +0.71 % |
| `meshemu_fallback` | 14.03 | 13.47 | 14.57 | 1.42 | −3.28 % | −2.59 % |
| `cpp_fallback` | 14.90 | 14.39 | 64.02 | 1.62 | +2.72 % | +3.46 % |
| `cpp_fast` | 14.40 | 14.14 | 14.86 | 1.63 | −0.71 % | 0.00 % |
| **`rs_fallback`** | **13.42** | 13.31 | 14.46 | **1.46** | **−7.50 %** | **−6.84 %** |
| **`rs_fast`** | **13.86** | 13.32 | 14.43 | **1.44** | **−4.46 %** | **−3.78 %** |

### 2. `Large` — 27×30 directo (`N=1000`, `warmup=200`, `repeats=5`)

Hash exacto en las 6 configs: `0x46d12c32f7bd7fad` (`50 821/65 536` píxeles cubiertos).

| Config | GPU µs/disp (mediana) | Min | Max | CPU µs/disp | Δ vs `meshemu_vs` | Δ vs `cpp_fast` | Δ vs `rs_fallback` |
|---|---:|---:|---:|---:|---:|---:|---:|
| `meshemu_vs` | 71.49 | 71.09 | 71.96 | 1.45 | 0.00 % | +32.16 % | −47.04 % |
| `meshemu_fallback` | 133.39 | 131.93 | 143.00 | 1.43 | +86.58 % | +146.58 % | −1.18 % |
| `cpp_fallback` | 130.36 | 127.72 | 131.66 | 1.63 | +82.35 % | +140.99 % | −3.42 % |
| **`cpp_fast`** | **54.10** | 53.30 | 55.19 | 1.68 | **−24.33 %** | 0.00 % | −59.92 % |
| `rs_fallback` | 134.98 | 129.91 | 147.75 | 1.50 | +88.81 % | +149.52 % | 0.00 % |
| **`rs_fast`** | **55.30** | 54.28 | 55.68 | 1.70 | **−22.64 %** | +2.23 % | **−59.03 %** |

### 3. `Indirect` — 9×9 `ExecuteIndirect(DISPATCH_MESH)` (`N=1000`, `warmup=200`, `repeats=5`)

Hash exacto en las 4 configs: `0xc8ac65937b9d7649`.

| Config | GPU µs/disp (mediana) | Min | Max | CPU µs/disp | Δ vs `cpp_fast` | Δ vs `rs_fallback` |
|---|---:|---:|---:|---:|---:|---:|
| `cpp_fallback` | 14.60 | 14.11 | 15.26 | 1.85 | −2.14 % | +4.47 % |
| `cpp_fast` | 14.92 | 14.27 | 16.24 | 1.85 | 0.00 % | +6.76 % |
| `rs_fallback` | 13.97 | 13.63 | 14.30 | 2.16 | −6.33 % | 0.00 % |
| **`rs_fast`** | **13.74** | 13.48 | 14.32 | 2.21 | **−7.88 %** | **−1.66 %** |

### 4. `IndirectLarge` — 27×30 `ExecuteIndirect(DISPATCH_MESH)` (`N=1000`, `warmup=200`, `repeats=5`)

Hash exacto en las 4 configs: `0x46d12c32f7bd7fad`.

| Config | GPU µs/disp (mediana) | Min | Max | CPU µs/disp | Δ vs `cpp_fast` | Δ vs `rs_fallback` |
|---|---:|---:|---:|---:|---:|---:|
| `cpp_fallback` | 138.56 | 128.44 | 158.32 | 1.90 | +147.33 % | +2.32 % |
| `cpp_fast` | 56.02 | 55.32 | 58.06 | 1.86 | 0.00 % | −58.63 % |
| `rs_fallback` | 135.42 | 132.20 | 171.62 | 2.19 | +141.72 % | 0.00 % |
| **`rs_fast`** | **55.52** | 53.85 | 72.22 | 2.22 | **−0.89 %** | **−59.00 %** |

### 5. `AsMs` — 9×9 Amplification Shader culling 49.11 % (`N=500`, `warmup=100`, `repeats=3`)

Hash idéntico entre C++ y Rust: `0x02441de45ad058c5` (`25 976/51 044` píxeles cubiertos).

| Config | GPU µs/disp (mediana) | Min | Max | CPU µs/disp | Δ vs `cpp_asms` |
|---|---:|---:|---:|---:|---:|
| `cpp_asms` | 15.62 | 12.39 | 41.76 | 3.42 | 0.00 % |
| **`rs_asms`** | **11.44** | **10.68** | **11.77** | **3.30** | **−26.78 %** |

### 6. `ColdStart` (`PsoCount=1`, `repeats=5`) y 7. `ColdStartHeavy` (`PsoCount=16`, `repeats=3`)

Procesos frescos intercalados, hash exacto `0xc8ac65937b9d7649` (`51 044/65 536` píxeles). `rs_prewarmed` usa el stack **100 % Rust** (`d3d12.dll` Rust + `pso_cache.bin`/`pipeline_lib.bin` de `mesh_warmer.exe` Rust).

#### `ColdStart` (`PsoCount=1`, `repeats=5`)

| Config | `pso_create_ms` mediana | `per_pso` mediana | `rep1` frío (ms) | GPU 1er disp (ms) | `record_ms` | Δ vs `meshemu_cold` | Δ vs `cpp_prewarmed` |
|---|---:|---:|---:|---:|---:|---:|---:|
| `meshemu_cold` | **0.924** | 0.924 | 3.665 | 0.097 | 10.97 | 0.00 % | −23.81 % |
| `cpp_cold` | 1.226 | 1.226 | 5.078 | 0.096 | 12.18 | +32.66 % | +1.07 % |
| `cpp_prewarmed` (10 hits, 0 rej) | 1.213 | 1.213 | 4.242 | 0.097 | 12.21 | +31.25 % | 0.00 % |
| `rs_cold` | 1.079 | 1.079 | **3.649** | 0.022 | 12.65 | +16.70 % | −11.09 % |
| **`rs_prewarmed`** (100 % Rust) | **1.096** | **1.096** | **3.719** | 0.097 | 12.23 | +18.51 % | **−9.71 %** |

#### `ColdStartHeavy` (`PsoCount=16`, `repeats=3`)

| Config | `pso_create_ms` mediana | `per_pso` mediana | `rep1` frío (ms) | GPU 1er disp (ms) | `record_ms` | Δ vs `meshemu_cold` | Δ vs `cpp_prewarmed` |
|---|---:|---:|---:|---:|---:|---:|---:|
| `meshemu_cold` | **9.528** | 0.596 | **47.389** | 0.094 | 12.04 | 0.00 % | −35.34 % |
| `cpp_cold` | 13.459 | 0.841 | 71.405 | 0.097 | 12.57 | +41.26 % | −8.67 % |
| `cpp_prewarmed` (96 hits, 0 rej) | 14.736 | 0.921 | 61.992 | 0.097 | 12.65 | +54.66 % | 0.00 % |
| `rs_cold` | 12.012 | 0.751 | 135.539 | 0.021 | 12.44 | +26.07 % | −18.49 % |
| **`rs_prewarmed`** (100 % Rust) | **13.238** | **0.827** | **51.210** | 0.098 | 12.10 | +38.93 % | **−10.17 %** |

---

## Nota de honestidad

- **Empate / ventaja ligera según escenario:**
  - En **`Standard`**, **`Indirect`** y **`AsMs`**, Rust es entre **−3.78 % y −26.78 % más rápido** en mediana GPU que C++ v0.8.0 (en `AsMs`, incluso comparando mínimos: `10.68 µs` vs `12.39 µs`, **−13.8 %**, porque `cpp_asms` tuvo un spike de `41.76 µs`).
  - En **`Large`** (carga pesada directa), C++ `cpp_fast` fue ligeramente más rápido (`54.10 µs` vs `55.30 µs`, **+2.23 %**), mientras ambos superan ampliamente a `meshemu_vs` (`71.49 µs`, **−22.64 %** en Rust) y a `FALLBACK` (`134.98 µs`, **−59.03 %**).
  - En **`Indirect`** e **`IndirectLarge`**, el overhead CPU de Rust es ~**+0.35 µs/disp** frente a C++ (`2.21` vs `1.85 µs` y `2.22` vs `1.86 µs`), un punto claro de optimización para el Hito 4.
  - En **`ColdStart`** / **`ColdStartHeavy`**, `rs_prewarmed` es **~10 % más rápido en mediana** que `cpp_prewarmed` (`−9.71 %` y `−10.17 %`) y en `ColdStartHeavy` **`rep1` frío baja de `135.54 ms` (`rs_cold`) a `51.21 ms` (`rs_prewarmed`, 2.65× más rápido)**. Nota: `mh-emu` aún no emite líneas de log `emu: pipeline_lib hit` cuando `MESH_HYBRID_CAPTURE` está off, por lo que los contadores de hit del JSON solo se populan en `cpp_prewarmed` (`10/10` y `96/96`, `0` rechazados).
- **Exports de `d3d12.dll`:** hoy exporta 142 símbolos (70 `.def` + símbolos `real_*` internos). Ocultar los internos y conectar `mh-warmer --prepare` con `capture.jsonl` queda para el Hito 4.

## Reproducción

```powershell
# 1. Compilar binarios release
cargo build --release -p mh-proxy -p mh-warmer

# 2. Ejecutar suite completa de 7 modos (no modifica refs/ ni el repo C++)
powershell -NoProfile -ExecutionPolicy Bypass -File scripts\run_hito3_benchmark.ps1
```
