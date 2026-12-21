# mesh-hybrid-rs

Port a **Rust** de [`mesh-hybrid`](https://github.com/Acles007/mesh-hybrid) C++ v0.8.0: proxy híbrido de DirectX 12 para ejecutar contenido con **Mesh Shaders** (`DispatchMesh`) y **Amplification Shaders** (`AS + MS`, incluyendo topología `LINE`) en GPUs sin soporte hardware de DirectX 12 Ultimate (AMD Vega/GCN, Polaris, RDNA 1, NVIDIA Pascal/GTX 10, etc.).

El proyecto unifica en un único workspace Cargo las mismas tres capas del original:

1. **Traducción DXIL híbrida (`mh-dxil`):** parser/rewriter puro de bitcode LLVM 3.7 y contenedores `DXBC` que traduce `ms_6_x`/`as_6_x` a `cs_6_x`/`vs_6_x` (`FALLBACK`, `FAST_R16_DIRECT`, `FAST_R16_COMPACTED`, `FAST_R32_LEGACY`, `AS + MS`, `TRIANGLE`/`LINE`), con política `nan_free` y `lower16`.
2. **Precalentador offline de PSOs (`mh-warmer`, tipo SCSKiller):** implementado en el Hito 2 (`mesh_warmer.exe`, paralelismo con `rayon`, 5 etapas `CsFast..AsCs`, `NullVs`, `--target-exe`, `pso_cache.bin` v2 y `pipeline_lib.bin` MHPL v1).
3. **Emulación en runtime + registro de IDs (`mh-emu` / `mh-proxy`):** planificado para el Hito 3 (`d3d12.dll` proxy con hooks COM, `DispatchMesh`/`ExecuteIndirect(DISPATCH_MESH)`, auto-FAST, FALLBACK perezoso y resolución O(1) por `MeshGroupID`/`layout_hash` sobre `mesh_registry.bin` ABI 11).

Estado actual: **Hito 0 + Hito 1 + Hito 2 completados** (`v0.8.0-alpha.1`). `mh-abi` y `mh-dxil` están implementados al 100 % en Rust seguro (`#![forbid(unsafe_code)]`); `mh-d3d12-raw` incluye `ComPtr<T>`, vtables D3D12/DXGI y loaders dinámicos (`d3d12.dll`, `dxgi.dll`, `dxcompiler.dll`); `mh-warmer` (`mesh_warmer.exe`) está implementado, benchmarked frente a `MeshEmu` y C++ v0.8.0 ([`docs/BENCHMARK_HITO2.md`](docs/BENCHMARK_HITO2.md)) y verificado en GPU real con 0 blobs rechazados; `mh-emu` y `mh-proxy` son scaffolds para el Hito 3.

## Estructura del repositorio

| Ruta | Contenido |
| :--- | :--- |
| `crates/mh-abi/` | Contratos binarios 100 % seguros y sin dependencias externas: `mesh_registry.bin` v1 (ABI 11), `pso_cache.bin` v2, `pipeline_lib.bin` MHPL v1, CRC-32 IEEE, SHA-256, SplitMix64, FNV-1a y `layout_hash`. |
| `crates/mh-dxil/` | Parser/rewriter DXIL LLVM 3.7 puro (`#![forbid(unsafe_code)]`): `dxbc`, `bitcode`, `ir`, `meta`, `convert_ms`, `convert_as`; reescritura `MS -> CS/VS` y `AS -> CS`. |
| `crates/mh-d3d12-raw/` | `ComPtr<T>`, GUIDs/CLSIDs del SDK `10.0.26100.0`, tipos `#[repr(C)]`, vtables COM D3D12/DXGI exactas con tests `offset_of!`, cargadores dinámicos (`d3d12.dll`, `dxgi.dll`, `dxcompiler.dll`) y helper COM de DXC (`dxc.rs`). |
| `crates/mh-emu/` | Scaffold del motor de emulación (Hito 3): `ClState`, `AS + MS` scratch `space 999`, `ExecuteIndirect` hasta 64 argumentos. |
| `crates/mh-proxy/` | Scaffold del proxy `cdylib` → `d3d12.dll` (Hito 3): exports `.def`, thunks `global_asm!`, hooks COM. |
| `crates/mh-warmer/` | Precompilador offline `mesh_warmer.exe` (Hito 2): CLI compatible con C++ v0.8.0, 5 etapas (`CsFast`, `CsFallback`, `GfxFast`, `GfxFallback`, `AsCs`), `NullVs`, `rayon`, `--target-exe`, `pso_cache.bin` v2 y `pipeline_lib.bin` MHPL v1. |
| `scripts/` | Suite reproducible de benchmark Hito 2 (`run_hito2_benchmark.ps1`) comparando Rust vs `MeshEmu` y C++ v0.8.0. |
| `docs/` | Plan maestro (`RUST_PORT_PLAN.md`), mapa DXIL (`HITO1_DXIL_MAP.md`), análisis y benchmark Hito 2 (`BENCHMARK_HITO2.md`, `benchmark_hito2_results.json`). |
| `refs/` | **No versionado** (solo lectura local). Checkout de referencia `mesh-hybrid` C++ usado para validación cruzada. |

## Estado por hitos

| Hito | Crate(s) | Estado |
| :--- | :--- | :--- |
| Hito 0 — Andamiaje + `mh-abi` + base `mh-d3d12-raw` | workspace, `mh-abi`, `mh-d3d12-raw` | ✅ Completado |
| Hito 1 — Parser/Rewriter DXIL LLVM 3.7 puro | `mh-dxil` | ✅ Completado |
| Hito 2 — Warmer offline paralelo (`mesh_warmer.exe`) | `mh-d3d12-raw`, `mh-warmer` | ✅ Completado |
| Hito 3 — Motor de emulación + proxy `d3d12.dll` | `mh-emu`, `mh-proxy` | ⏳ Planificado |
| Hito 4 — Validación end-to-end y benchmark | — | ⏳ Planificado |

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

## Licencia

Este proyecto se distribuye bajo la **GNU General Public License v3.0**. Ver [`LICENSE`](LICENSE).

`refs/` no forma parte de este repositorio; el proyecto de referencia [`Acles007/mesh-hybrid`](https://github.com/Acles007/mesh-hybrid) conserva su propia licencia.
