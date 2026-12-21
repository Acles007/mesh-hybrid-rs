# Benchmark End-to-End — `mesh-hybrid-rs` `v0.8.0` (Hito 4)

> Datos en bruto saneados: [`docs/benchmark_results.json`](benchmark_results.json)
> (`schema=mesh-hybrid-rs-bench-v080`, `milestone="Hito 4"`, `version="0.8.0"`, sin rutas locales ni hostname).
> Script reproducible: [`scripts/run_hito3_benchmark.ps1`](../scripts/run_hito3_benchmark.ps1).
> Ejecución: `2026-12-21T04:22:20Z`. Host: Windows 10 (`10.0.19044`), **16 CPUs lógicos**,
> GPU **AMD Radeon (TM) Graphics** (`MeshShaderTier=0` real, `HighestShaderModel=0x67`),
> Agility SDK `D3D12Core.dll` `1.618.3.0.20251110.1`, DXC `1.9.2602.17`.

## Binarios medidos (`v0.8.0`)

| Artefacto | Tamaño | Δ vs C++ `v0.8.0` | Exports | Imports prohibidos | SHA-256 completo |
|---|---:|---:|---:|---:|---|
| `d3d12.dll` (Rust `v0.8.0`, LTO fat) | **944 640 B** | **−16.5 %** | **70** (69 + `@99 NONAME`) | **0** | `0cfdba44f74c3d9bc029826bb0c5b8f48db0933265964b9c98bd301dd79ffcb9` |
| `d3d12.dll` (C++ `v0.8.0` Release) | 1 131 520 B | — | **70** | `dxgi.dll`, `MSVCP140.dll` | `85cd8354beab96fbdbf6a64bb2830fafbc4025551166d64b16e1471f22379abf` |
| `d3d12.dll` (`MeshEmu` `0.3.1-beta`) | 576 000 B | — | — | — | `0074144d0e0174ba9c43f3db508169bb0c6d66284e7d3f0f8f4fc00204229b0e` |
| `mesh_warmer.exe` (Rust `v0.8.0`, LTO fat + `--prepare`) | **1 183 744 B** | +24.6 % | — | **0** | `2255b5d52719dc596d51f9c3bad8f3f9d3adbc4251d305cc5ebe9dfb5fd1168c` |
| `mesh_warmer.exe` (C++ `v0.8.0` Release) | 950 272 B | — | — | `dxgi.dll`, `MSVCP140.dll` | `492ee9f95a01c19859859fec8c5bd6744ff15c4d33332bb836fcb2c97f6dab1d` |

> `mesh_warmer.exe` en `v0.8.0` incluye el conversor DXIL offline completo (`--prepare` sobre `capture.jsonl` y sidecars `.ms.dxil`/`.ps.dxil`/`.as.dxil`), manteniendo **0 imports estáticos** de `d3d12.dll`, `dxgi.dll`, `dxcompiler.dll` y `MSVCP140.dll`.
> Además, el `pso_cache.bin` v2 generado por el warmer de Rust y el de C++ son **idénticos byte a byte** (SHA-256 `65182071da7312a210d09729b85fe7f8128a014ee5984e059f7eab3012f461b4`, `64 576 B`), y ambos `pipeline_lib.bin` MHPL v1 tienen `12 204 B`.

## Fix crítico de paridad detectado por la sonda de telemetría (`remap_vis`)

Al añadir la sonda de caché dedicada (`MESH_HYBRID_CAPTURE=1`, 1 proceso posterior a las repeticiones cronometradas) para `rs_prewarmed` en `scripts/run_hito3_benchmark.ps1`, se detectó que `crates/mh-emu/src/root_sig.rs::remap_vis` mapeaba `D3D12_SHADER_VISIBILITY_MESH` y `D3D12_SHADER_VISIBILITY_AMPLIFICATION` a `D3D12_SHADER_VISIBILITY_ALL` (`0`), mientras que `refs/mesh-hybrid-cpp/src/proxy/emu.cpp` (`RemapVis`) los remapea a:

- `D3D12_SHADER_VISIBILITY_MESH` → `D3D12_SHADER_VISIBILITY_VERTEX` (`1`)
- `D3D12_SHADER_VISIBILITY_AMPLIFICATION` → `D3D12_SHADER_VISIBILITY_HULL` (`2`)

Esa diferencia de 2 bytes en `gfx.bin` provocaba `miss` de `ID3D12PipelineLibrary1::LoadPipeline` en `GfxFast` (`stage=2`) y rechazo `hr=0x80070057` (`E_INVALIDARG`) en `pso_cache.bin`. Tras corregir `remap_vis` (con test unitario `remap_vis_matches_cpp_vertex_and_hull`), `fe7fb3ae71d6b0e7.gfx.bin` coincide **byte a byte** con C++ (`8CC4893ACBB8E7BB60348596028EA8A31EE79B5C6789576DFDD205B2C9A1D693`) y `rs_prewarmed` pasó de `1/2` hits a **100 % hits en `PipelineLibrary1`**:

- **`ColdStart` (`PsoCount=1`):** `loaded_lib=True`, `loaded_pc=True`, **`hits=2/2` (`lib=2`, `pc=0`)**, `rej=0`, `ign=0` (`pso_med` **1.858 ms**, **−19.60 %** vs `cpp_prewarmed` 2.311 ms, **−3.51 %** vs `rs_cold` 1.926 ms).
- **`ColdStartHeavy` (`PsoCount=16`):** `loaded_lib=True`, `loaded_pc=True`, **`hits=32/32` (`lib=32`, `pc=0`)**, `rej=0`, `ign=0` (`pso_med` **21.924 ms**, **−10.38 %** vs `cpp_prewarmed` 24.464 ms; `rep1` **103.066 ms**, **−17.87 %** vs `cpp_prewarmed` 125.492 ms).

## Resultados (7 modos, `MESH_HYBRID_CAPTURE=0`)

> **Nota de frecuencia:** Durante esta corrida el host operó en un estado de reloj más conservador que en el snapshot Hito 3 (visible en `cpp_fast` y `meshemu_vs`, p. ej. `Standard` GPU ~38 µs vs ~14 µs en Hito 3 y `Indirect` CPU ~2.95 µs vs ~1.85 µs). Todas las comparaciones relativas dentro de esta misma corrida son válidas y honestas. Para el baseline histórico de reloj alto de Hito 3, ver [`docs/BENCHMARK_HITO3.md`](BENCHMARK_HITO3.md).

### 1. `Standard` — 9×9 directo (`N=1000`, `warmup=200`, `repeats=5`, hash `0xc8ac65937b9d7649`)

| Config | GPU µs/disp | Min | Max | CPU µs/disp | Δ GPU vs `meshemu_vs` | Δ GPU vs `cpp_fast` |
|---|---:|---:|---:|---:|---:|---:|
| `meshemu_vs` | 38.20 | 37.54 | 40.54 | 2.26 | 0.00 % | −0.33 % |
| `meshemu_fallback` | 38.74 | 37.25 | 39.07 | 2.27 | +1.40 % | +1.07 % |
| `cpp_fallback` | 37.83 | 37.56 | 38.23 | 2.63 | −0.96 % | −1.29 % |
| `cpp_fast` | 38.33 | 37.06 | 39.28 | 2.59 | +0.33 % | 0.00 % |
| **`rs_fallback`** | **37.57** | 37.16 | 38.40 | **2.20** | **−1.66 %** | **−1.98 %** |
| **`rs_fast`** | **38.78** | 37.08 | 39.30 | **2.20** | +1.52 % | +1.19 % |

### 2. `Large` — 27×30 directo (`N=1000`, `warmup=200`, `repeats=5`, hash `0x46d12c32f7bd7fad`)

| Config | GPU µs/disp | Min | Max | CPU µs/disp | Δ GPU vs `meshemu_vs` | Δ GPU vs `cpp_fast` |
|---|---:|---:|---:|---:|---:|---:|
| `meshemu_vs` | 166.72 | 165.16 | 175.75 | 2.36 | 0.00 % | +6.76 % |
| `meshemu_fallback` | 214.85 | 213.63 | 249.35 | 2.25 | +28.86 % | +37.58 % |
| `cpp_fallback` | 226.02 | 193.05 | 239.06 | 2.59 | +35.56 % | +44.73 % |
| `cpp_fast` | 156.16 | 147.57 | 158.05 | 2.71 | −6.33 % | 0.00 % |
| `rs_fallback` | 230.09 | 218.50 | 241.24 | 2.19 | +38.01 % | +47.34 % |
| **`rs_fast`** | **150.87** | 147.62 | 157.81 | **2.31** | **−9.51 %** | **−3.39 %** |

### 3. `Indirect` — 9×9 `ExecuteIndirect(DISPATCH_MESH)` (`N=1000`, `warmup=200`, `repeats=5`, hash `0xc8ac65937b9d7649`)

| Config | GPU µs/disp | Min | Max | CPU µs/disp | Δ GPU vs `cpp_fast` | Δ CPU vs `cpp_fast` |
|---|---:|---:|---:|---:|---:|---:|
| `cpp_fallback` | 38.95 | 38.01 | 40.14 | 3.20 | +0.54 % | +8.47 % |
| `cpp_fast` | 38.74 | 37.55 | 38.94 | 2.95 | 0.00 % | 0.00 % |
| `rs_fallback` | 38.09 | 37.24 | 39.05 | 3.10 | −1.68 % | +5.08 % |
| **`rs_fast`** | **39.00** | 38.41 | 39.46 | **3.27** | +0.67 % | +10.85 % (antes +19.5 %) |

### 4. `IndirectLarge` — 27×30 `ExecuteIndirect(DISPATCH_MESH)` (`N=1000`, `warmup=200`, `repeats=5`, hash `0x46d12c32f7bd7fad`)

| Config | GPU µs/disp | Min | Max | CPU µs/disp | Δ GPU vs `cpp_fast` | Δ CPU vs `cpp_fast` |
|---|---:|---:|---:|---:|---:|---:|
| `cpp_fallback` | 202.18 | 193.83 | 238.68 | 2.99 | +31.34 % | +2.40 % |
| `cpp_fast` | 153.94 | 149.79 | 161.41 | 2.92 | 0.00 % | 0.00 % |
| `rs_fallback` | 234.31 | 219.31 | 258.62 | 3.19 | +52.21 % | +9.25 % |
| **`rs_fast`** | **156.96** | 153.45 | 161.38 | **3.19** | +1.96 % | +9.25 % (antes +19.4 %) |

### 5. `AsMs` — 9×9 Amplification Shader cull 49.11 % (`N=500`, `warmup=100`, `repeats=3`, hash `0x02441de45ad058c5`)

| Config | GPU µs/disp | Min | Max | CPU µs/disp | Δ GPU vs `cpp_asms` | Δ CPU vs `cpp_asms` |
|---|---:|---:|---:|---:|---:|---:|
| `cpp_asms` | 29.74 | 28.99 | 29.85 | 5.37 | 0.00 % | 0.00 % |
| **`rs_asms`** | **29.06** | 28.99 | 29.82 | **5.18** | **−2.29 %** | **−3.54 %** |

### 6. `ColdStart` (`PsoCount=1`, `repeats=5`)

| Config | `pso_med` (ms) | `rep1` frío (ms) | GPU 1er disp (ms) | Δ vs `meshemu_cold` | Δ vs `cpp_prewarmed` | Telemetría sonda `rs_prewarmed` |
|---|---:|---:|---:|---:|---:|---|
| `meshemu_cold` | 1.744 | 7.157 | 0.098 | 0.00 % | −24.54 % | — |
| `cpp_cold` | 2.330 | 8.360 | 0.097 | +33.59 % | +0.80 % | — |
| `cpp_prewarmed` | 2.311 | 8.046 | 0.097 | +32.52 % | 0.00 % | — |
| `rs_cold` | 1.926 | 6.629 | 0.097 | +10.42 % | −16.68 % | — |
| **`rs_prewarmed`** | **1.858** | **6.669** | 0.097 | +6.54 % | **−19.60 %** | `2/2` `pipeline_lib` hits, `0` rej, `0` ign |

### 7. `ColdStartHeavy` (`PsoCount=16`, `repeats=3`)

| Config | `pso_med` (ms) | `per_pso` (ms) | `rep1` frío (ms) | GPU 1er disp (ms) | Δ vs `cpp_prewarmed` | Telemetría sonda `rs_prewarmed` |
|---|---:|---:|---:|---:|---:|---|
| `meshemu_cold` | 16.901 | 1.056 | 86.603 | 0.098 | −30.91 % | — |
| `cpp_cold` | 24.871 | 1.555 | 159.323 | 0.089 | +1.67 % | — |
| `cpp_prewarmed` | 24.464 | 1.529 | 125.492 | 0.096 | 0.00 % | — |
| `rs_cold` | 21.116 | 1.320 | 98.366 | 0.097 | −13.68 % | — |
| **`rs_prewarmed`** | **21.924** | 1.370 | **103.066** | 0.097 | **−10.38 %** | `32/32` `pipeline_lib` hits, `0` rej, `0` ign |

## Validación de samples oficiales (`v0.8.0`)

4/4 samples `D3D12MeshShaders` con `MESH_HYBRID_CAPTURE=1`, `psoFail=0`, `skip=0`, `failedFiles=0`, `alive=True`, `exit=0`:

- `D3D12MeshletRender`: `psoOk=1`, `emul=213`, `skip=0`, `failedFiles=0`
- `D3D12MeshletInstancing`: `psoOk=1`, `emul=221`, `skip=0`, `failedFiles=0`
- `D3D12MeshletCull`: `psoOk=4`, `emul=609`, `skip=0`, `failedFiles=0`
- `D3D12DynamicLOD`: `psoOk=1`, `emul=208`, `skip=0`, `failedFiles=0`

## Verificación de micro-optimizaciones en `ExecuteIndirect`

Cambios aplicados en Hito 4 (sin debilitar validación de 64 argumentos ni bounds/heap checks):
1. Eliminado `QueryInterface(IID_ID3D12GraphicsCommandList6)` + `Release()` por llamada (`try_handle_execute_indirect_mesh` opera directamente sobre `ID3D12GraphicsCommandList`).
2. `sig_map()` usa `Arc<MeshSigInfo>` + fast-path `AtomicUsize` (`MESH_SIG_COUNT`) para una única búsqueda sin clones de `Vec`.
3. `make_emu_cl_ops` cachea la tabla `EmuClOps` por puntero de vtable (eliminando 20 búsquedas en `SlotTab` por dispatch).
4. `ClState.emu_device_slot` cachea el `EmuDeviceSlot` por command list (evitando `GetDevice()` + `dev_map().lock()`).
5. `EmuPso.rs_param_sig_info` precomputa `Vec<RootParamSigInfo>` al crear el PSO (cero asignaciones en ruta caliente).

## Reproducción

```powershell
cargo build --release --workspace
powershell -NoProfile -ExecutionPolicy Bypass -File scripts\run_hito3_benchmark.ps1 -OutDir build\bench_hito4
```
