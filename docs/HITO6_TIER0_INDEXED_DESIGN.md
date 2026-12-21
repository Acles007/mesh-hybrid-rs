# Hito 6 (`v0.10.0`) — Diseño `Tier-0 Indexed` y `TopologyCache`

> **Objetivo:** Llevar el throughput GPU de `mesh-hybrid-rs` a **≥50 % más rápido que `MeshEmu 0.3.1-beta`** (2×+) en `Standard` (≤ 6.96 µs), `Large` (≤ 35.28 µs) y `MultiDispatch` (≤ 6.71 µs), preservando 100 % de paridad bit a bit (`big_pixels_gt2 = 0`), CPU ≤ 0.5 µs, ColdStart con `dxil_parses = 0`, 4/4 samples oficiales (`skipped = 0`), 70 exports exactos y 0 imports prohibidos.

## 1. Desglose de timestamps GPU (Bloque 0 — AMD Radeon (TM) Graphics)

Medido con `MESH_HYBRID_PROFILE_GPU=1` y `MESH_HYBRID_CAPTURE=0` (`n = 1020`, frecuencia 100 MHz, `ms_game.dxil` + `ps_simple.dxil`):

| Workload | Modo | `CS` (µs) | `Barrera UAV→IB` (µs) | `VS+PS` (µs) | `Total` (µs) | Meta Hito 6 |
|---|---|---:|---:|---:|---:|---:|
| **`Standard` (9×9, 81 grupos)** | `fused=off` | 0.98 (6.8 %) | 0.73 (5.1 %) | **12.59 (88.0 %)** | 14.30 | ≤ 6.96 µs |
| **`Standard` (9×9, 81 grupos)** | `fused=auto` (batch 32) | 1.37/d | 0.03/d | **12.96/d** | 14.57 (12.26 en corrida estable) | ≤ 6.96 µs |
| **`Large` (27×30, 810 grupos)** | `fused=off` | 10.35 (16.9 %) | 0.79 (1.3 %) | **50.27 (81.9 %)** | 61.41 | ≤ 35.28 µs |
| **`Large` (27×30, 810 grupos)** | `fused=auto` (batch 4, L2 cap 2 MiB) | 13.47/d | 0.19/d | **48.87/d** | 62.54 | ≤ 35.28 µs |

### Hallazgos clave del Bloque 0
1. **El gap `+4.33 µs` vs C++ en `Large` (`59.20` vs `54.87 µs`)** se debía a que Barrier Fusion con 32 slots escribía `32 × 612 KiB = 19.6 MiB` antes de que el `VS` leyera un solo índice, desbordando la caché L2 de la iGPU AMD. Con `fused=off`, `Large` midió **`54.61 µs`** en la primera pasada (ya por debajo de C++ `54.87 µs`).
2. **`VS+PS` domina el 82–88 % del tiempo GPU**: eliminar únicamente `CS` + `Barrera` no basta para cruzar `6.96 µs` / `35.28 µs`.
3. **Tres ineficiencias directas halladas al desensamblar `ms_game.dxil` y `fast_vs.dxil`:**
   - `ms_game.dxil` emite **90 o 98 triángulos vivos sobre `max_prims = 98`** (grupos impares emiten 8 triángulos degenerados, y shaders reales como `D3D12MeshletRender` pueden emitir muchos menos que `max_prims = 126`).
   - `fast_vs.dxil` ejecutaba **4 divisiones/módulos enteros `udiv`/`urem` de 32 bits por vértice** (`dimx`, `dimy`). Sustituido por multiplicación mágica exacta de 32 bits (`pack_fast_udiv_magic`, exacta para `0 ≤ g ≤ 32767` y `1 ≤ d ≤ 65535`, sin flags `i64`, con fallback `%emu.sdiv` cuando `pack_x == 0` para `ExecuteIndirect`).
   - `fast_vs.dxil` conservaba **código muerto** del bloque `emitIndices` eliminado (incluidos `urem 7` y `udiv 14`). Eliminado mediante paso DCE de liveness hacia atrás (`dce_vs_main`) que renombra valores/etiquetas numéricos de LLVM 3.7 para preservar la validez de `IDxcValidator`.

## 2. Arquitectura `Tier-0 Indexed` + `TopologyCache`

A diferencia de `Tier-0 Pull-VS` (`DrawInstanced` no indexado, que pierde la caché post-transform y duplica trabajo en `Large`), **`Tier-0 Indexed`** reutiliza el **`VS` de `FAST`** con un **búfer `R16_UINT` persistente y compactado** en VRAM:

- **Análisis estático de elegibilidad (`mh-dxil::static_topo`, `#![forbid(unsafe_code)]`)**:
  - Parte de todos los `@dx.op.setMeshOutputCounts` y `@dx.op.emitIndices`.
  - Traza el *slice* inverso SSA + `alloca` locales + dependencias de control (condiciones de rama de bloques predecesores).
  - Mapea cada handle (`createHandle` vía `!dx.resources`, `createHandleFromBinding` + `annotateHandle`) a `(class, space, reg)`.
  - **Rechaza** (fallback seguro a `FAST` dinámico) si: no es `ms_6_5+`, no es topología `triangle`, tiene `AS` payload, tiene `vs_mode_blocker`, existe cualquier UAV (`class == 1`) / operación atómica en el slice, o algún recurso no se resuelve con certeza.
  - Devuelve únicamente los bindings `srv_bindings` y `cbv_bindings` que realmente afectan a la topología — excluyendo automáticamente CBVs de cámara por frame (p. ej. `Globals` en `D3D12MeshletRender`/`MeshletInstancing` o `b0` en `ms_game.dxil`).
- **Clave de caché (`TopologyCacheKey`)**:
  - `(pso_key, ox, oy, oz, nx, ny, nz, deps_hash)` donde `deps_hash` solo incluye los root args mapeados desde `srv_bindings`/`cbv_bindings` en `RsEmuInfo`.
- **Cache MISS (Frame 1)**:
  1. Reserva una entrada en `DEFAULT` heap (presupuesto LRU acotado, `MESH_HYBRID_TOPO_CACHE_MB`, defecto `64` MiB).
  2. Ejecuta el `CS` de `FAST_R16_DIRECT` y, si `const_prim_count != Some(max_prims)`, ejecuta **`COMPACT_IB_HLSL`** (una sola vez) para eliminar el 100 % de los triángulos degenerados preservando el **orden exacto original** (paridad de píxeles 100 % bit a bit) y escribir `DrawIndexedArguments { live_indices, 1, 0, 0, 0 }` más un slot de lectura asíncrona de 4 B.
  3. Transiciona el búfer persistente **una sola vez** a `INDEX_BUFFER | INDIRECT_ARGUMENT`.
- **Cache HIT (Frames 2..N)**:
  - **Cero Compute Shader, cero barreras UAV, cero slot del upload ring.**
  - Si ya se resolvió `live_indices` de forma asíncrona (fence completado, sin *stall* CPU), emite `IASetIndexBuffer` + `DrawIndexedInstanced(live_indices, 1, 0, 0, 0)` con *dirty-tracking* de `ClState`. Mientras el fence del MISS sigue en vuelo, usa `ExecuteIndirect(1)` sobre los 20 B escritos por la compactación.
- **Invalidación estricta (sin datos obsoletos)**:
  - `UPLOAD`-heap CBVs: si un binding CBV de topología reside en un heap `UPLOAD` (escritura CPU silenciosa sin `CopyBufferRegion`), no se cachea.
  - `CopyBufferRegion` / `CopyResource`: invalida entradas cuyo `tracked_vas` se solapa con `dst` (y sube `table_buf_gen` si `has_table_dep`).
  - `ResourceBarrier`: cualquier barrera `UAV` o transición desde `UNORDERED_ACCESS`/`COPY_DEST` (llamadas del juego, no internas) invalida entradas afectadas (o todas si `pResource == null`).
  - `CreateShaderResourceView` / `CreateUnorderedAccessView`: incrementa `descriptor_gen` para entradas con `has_table_dep`.
  - `unregister_emu_pso`: desaloja entradas asociadas al PSO liberado.
- **Control y ColdStart**:
  - `MESH_HYBRID_TOPO_CACHE=auto|off` (`auto` por defecto).
  - El análisis `analyze_static_topology_eligibility` se ejecuta de forma perezosa en el primer `DispatchMesh` (no en `CreatePipelineState`), manteniendo `ColdStart` con **`dxil_parses = 0`**.
