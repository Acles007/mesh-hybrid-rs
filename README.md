# mesh-hybrid-rs

Port a **Rust** de [`mesh-hybrid`](https://github.com/Acles007/mesh-hybrid) C++ v0.8.0: proxy híbrido de DirectX 12 para ejecutar contenido con **Mesh Shaders** (`DispatchMesh`) y **Amplification Shaders** (`AS + MS`, incluyendo topología `LINE`) en GPUs sin soporte hardware de DirectX 12 Ultimate (AMD Vega/GCN, Polaris, RDNA 1, NVIDIA Pascal/GTX 10, etc.).

El proyecto unifica en un único workspace Cargo las mismas tres capas del original:

1. **Traducción DXIL híbrida (`mh-dxil`):** parser/rewriter puro de bitcode LLVM 3.7 y contenedores `DXBC` que traduce `ms_6_x`/`as_6_x` a `cs_6_x`/`vs_6_x` (`FALLBACK`, `FAST_R16_DIRECT`, `FAST_R16_COMPACTED`, `FAST_R32_LEGACY`, `AS + MS`, `TRIANGLE`/`LINE`), con política `nan_free` y `lower16`.
2. **Precalentador offline de PSOs (`mh-warmer`, tipo SCSKiller):** planificado para el Hito 2 (`mesh_warmer.exe`, paralelismo con `rayon`, `pso_cache.bin` v2 y `pipeline_lib.bin` MHPL v1).
3. **Emulación en runtime + registro de IDs (`mh-emu` / `mh-proxy`):** planificado para el Hito 3 (`d3d12.dll` proxy con hooks COM, `DispatchMesh`/`ExecuteIndirect(DISPATCH_MESH)`, auto-FAST, FALLBACK perezoso y resolución O(1) por `MeshGroupID`/`layout_hash` sobre `mesh_registry.bin` ABI 11).

Estado actual: **Hito 0 + Hito 1 completados** (`v0.8.0-alpha.0`). `mh-abi` y `mh-dxil` están implementados al 100 % en Rust seguro (`#![forbid(unsafe_code)]`); `mh-d3d12-raw` incluye la base COM y el cargador dinámico de DXC; `mh-emu`, `mh-proxy` y `mh-warmer` son scaffolds para los hitos siguientes.

## Estructura del repositorio

| Ruta | Contenido |
| :--- | :--- |
| `crates/mh-abi/` | Contratos binarios 100 % seguros y sin dependencias externas: `mesh_registry.bin` v1 (ABI 11), `pso_cache.bin` v2, `pipeline_lib.bin` MHPL v1, CRC-32 IEEE, SHA-256, SplitMix64, FNV-1a y `layout_hash`. |
| `crates/mh-dxil/` | Parser/rewriter DXIL LLVM 3.7 puro (`#![forbid(unsafe_code)]`): `dxbc`, `bitcode`, `ir`, `meta`, `convert_ms`, `convert_as`; reescritura `MS -> CS/VS` y `AS -> CS`. |
| `crates/mh-d3d12-raw/` | GUIDs/CLSIDs del SDK `10.0.26100.0`, tipos `#[repr(C)]`, vtables COM exactas con tests `offset_of!`, cargador dinámico (`LoadLibraryExW` + `GetProcAddress`) y helper COM de DXC (`dxc.rs`). |
| `crates/mh-emu/` | Scaffold del motor de emulación (Hito 3): `ClState`, `AS + MS` scratch `space 999`, `ExecuteIndirect` hasta 64 argumentos. |
| `crates/mh-proxy/` | Scaffold del proxy `cdylib` → `d3d12.dll` (Hito 3): exports `.def`, thunks `global_asm!`, hooks COM. |
| `crates/mh-warmer/` | Scaffold del precompilador offline `mesh_warmer.exe` (Hito 2). |
| `docs/` | Plan maestro del port (`RUST_PORT_PLAN.md`) y mapa de paridad DXIL C++ → Rust (`HITO1_DXIL_MAP.md`). |
| `refs/` | **No versionado** (solo lectura local). Checkout de referencia `mesh-hybrid` C++ usado para validación cruzada. |

## Estado por hitos

| Hito | Crate(s) | Estado |
| :--- | :--- | :--- |
| Hito 0 — Andamiaje + `mh-abi` + base `mh-d3d12-raw` | workspace, `mh-abi`, `mh-d3d12-raw` | ✅ Completado |
| Hito 1 — Parser/Rewriter DXIL LLVM 3.7 puro | `mh-dxil` | ✅ Completado |
| Hito 2 — Warmer offline paralelo (`mesh_warmer.exe`) | `mh-warmer` | ⏳ Planificado |
| Hito 3 — Motor de emulación + proxy `d3d12.dll` | `mh-emu`, `mh-proxy` | ⏳ Planificado |
| Hito 4 — Validación end-to-end y benchmark | — | ⏳ Planificado |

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
