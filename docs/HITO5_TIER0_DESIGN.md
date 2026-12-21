# Hito 5B — Tier-0 Direct Pull-VS (MS -> VS) y contrato Tier-1 packed-attr

Estado: **implementado y verificado en `v0.9.0` (Hito 5B)**. Implementación pura
y segura en `crates/mh-dxil` (`pull_vs.rs`, `convert_ms.rs`, `meta.rs`, `ir.rs`) y
`crates/mh-abi` (`pso_cache.rs`, `meta_index.rs`), más integración runtime en
`crates/mh-emu`, `crates/mh-proxy` y `crates/mh-warmer`. `mh-abi` y `mh-dxil`
conservan `#![forbid(unsafe_code)]`.

Objetivo de Tier-0: para mesh shaders compatibles, eliminar compute shader,
scratch buffer y barreras traduciendo el `ms` a un `vs` "pull" que reconstruye
el trabajo por invocación de vértice. Un único `DrawInstanced` sustituye al
`DispatchMesh` del camino CS/VS.

## 1. Criterio EXACTO de elegibilidad (IR real)

`analyze_pull_vs_eligibility(ms_ll)` (y `_from_dxbc`) trabaja sobre el IR LLVM
3.7 ya pasado por `lower_native16` + `strip_debug_info`. Un IR malformado
devuelve `Err`; un shader bien formado pero no soportado devuelve
`Ok(PullVsEligibility { eligible: false, blocker: Some(..), .. })`.

Condiciones (todas obligatorias):

1. **Tipo y versión**: `!dx.shaderModel` es `"ms"` y SM >= 6.5.
2. **Estado mesh (tag 9)**: `!dx.entryPoints` propiedades contienen el estado
   mesh `!{numthreads, max_verts, max_prims, topology, payload}`.
   - `numthreads = (nx, ny, nz)` con `ny == 1`, `nz == 1`, `nx > 0`
     (`nthreads = nx*ny*nz`).
   - `max_verts > 0`, `max_prims > 0` y ambos `<= nthreads`.
   - `topology == 2` (triangle; `1` = line se rechaza).
3. **Sin salidas per-primitive**: `entry sig[2] == "null"`.
4. **Salida `SV_Position` presente**: la firma de salida de vértice contiene
   un elemento `SV_Position` (case-insensitive).
5. **Sin recursos/ops no soportados**:
   - sin `addrspace(3)` (groupshared),
   - sin `@dx.op.barrier`, `@dx.op.wave*`, `@dx.op.quad*`,
   - sin escrituras UAV (`bufferStore`, `rawBufferStore`, `textureStore`,
     `atomic*`, `bufferUpdateCounter`),
   - sin `@dx.op.getMeshPayload` (payload AS),
   - sin `@dx.op.storePrimitiveOutput`.
6. **Cuerpo de entrada**:
   - exactamente un `ret` (y debe ser `ret void`); se rechazan funciones con
     múltiples `ret` o sin `ret`.
   - `setMeshOutputCounts` aparece exactamente una vez y **post-domina la
     entrada** (`call_post_dominates`, es decir, toda ruta desde el bloque de
     entrada hasta la salida pasa por la llamada). En `MeshletInstancing`
     DXC sitúa la llamada en el bloque merge `%36` tras un `if` de conteo de
     instancias; ese bloque está post-dominado, por lo que se acepta. La
     intención de "único en el bloque de entrada" se materializa como
     "único y ejecutado incondicionalmente en toda ruta".
   - `emitIndices` aparece exactamente una vez y su índice de primitiva (`p`)
     es el SSA del id de hilo (`threadIdInGroup`/`flattenedThreadIdInGroup`/
     `threadId`, componente 0).
   - todos los `storeVertexOutput` usan exactamente ese mismo SSA de hilo como
     índice de vértice (`vi == p`), y hay al menos uno.
   - la fila (`row`) de cada `storeVertexOutput` es un literal entero
     ("sin filas dinámicas"; un SSA de fila se rechaza).
   - cualquier forma de op MS no contemplada o no parseable (por ejemplo
     `threadIdInGroup`/`groupId` con argumentos inesperados) se rechaza con
     `Unsupported`.
   - el bloqueo `vs_mode_blocker` queda subsumido por estas condiciones.

Tests sintéticos: IR tipo `MS_TRI` con `emitIndices(i32 %tid, ...)` cubre
elegibilidad, rechazo de groupshared, payload, `SV_Position` ausente, multi-ret,
emitIndices no indexado por hilo, entrada no-MS (`as`) y barrier.

## 2. Traducción MS -> Pull-VS

### 2.1 Modelo de ejecución

La PSO de vértice Tier-0 se dibuja con:

```text
DrawInstanced(max_prims * 3, total_groups, 0, 0)
```

- `SV_VertexID` -> `vid = loadInput(row 0)`, `prim = vid / 3`,
  `corner = vid % 3` (0..2). `vid`/`prim` se emiten siempre porque `validp`
  compara `prim`; `corner` sólo si Pass A usa la selección de `vt`.
- `SV_InstanceID` = índice de grupo **local dentro del chunk** (0..total_groups-1).
  Su `loadInput(row 1)` (`%emu.inst`) se omite si ningún group id reconstruido
  es usado por las líneas vivas.
- Reconstrucción del group id global con root constants en `space999, b0[6]` =
  `{ox, oy, oz, nx, ny, nz}`, con slicing estático por eje: se detectan los
  `%emu.gx`/`%emu.gy`/`%emu.gz` usados en Pass A/B tras la poda y se emite sólo
  lo necesario:
  - `gx`: `lx = inst % nx`, `gx = lx + ox` (requiere `ox`, `nx`).
  - `gy`: añade `q = inst / nx`, `ly = q % ny`, `gy = ly + oy` (`oy`, `ny`;
    no calcula `lx`/`gx` si no se usa `gx`).
  - `gz`: añade `q`, `lz = q / ny`, `gz = lz + oz` (`oz`, `ny`; extrae también
    `nz` si se usa `gz`).
  - `cbufferLoadLegacy.i32` índice 0 (`ox,oy,oz,nx`) se emite sólo si se usa
    algún eje, extrayendo únicamente las lanes necesarias (`ox` si `gx`, `oy`
    si `gy`, `oz` si `gz`, `nx` siempre que haya eje). Índice 1 (`ny,nz`) sólo
    si se usa `gy`/`gz`, extrayendo `ny` (y `nz` para `gz`). Si ningún eje se
    usa no se emite ni handle ni carga CBV.
- El helper `ir::add_group_bounds` sigue registrando el CBV de 24 B en
  `space999 register 0` (`%struct.EmuGroupBounds = { <6 x i32> }`,
  `ResourceProperties { 13, 24 }`); el layout legacy de `add_group_offset`
  (3 dwords) no se modifica.
- `dx.op.createHandleFromBinding`/`annotateHandle` se emite para SM >= 6.6;
  para SM 6.5 se usa `createHandle` legacy (coherente con los CSOs reales de
  DXC 6.5, que ya usan ese handle). Sólo se emiten las líneas de handle si se
  reconstruye algún eje, y las cargas `cbufferLoadLegacy.i32` son las
  condicionales descritas arriba.

### 2.2 Metadatos

- `!dx.shaderModel` -> `!{"vs", i32 major, i32 minor}` (misma versión).
- Se **preservan** los shader flags originales sin forzar `|= 0x10`. Motivo
  verificado con `IDxcValidator`: el bit `0x10` es "Raw and Structured
  buffers"; `ms_game` sólo usa un CBV (flags declarados 0) y forzar `0x10`
  produce `Flags must match usage (declared=16, actual=0)`. `MeshletRender` y
  `MeshletInstancing` ya traen `0x10` porque usan SRV raw/structured y se
  preserva.
- Firma de entrada nueva con dos elementos (mask `!{i32 3, i32 1}`):
  - row 0: `SV_VertexID` (`comp=5` uint, `kind=1`, `start_row=0`, id 0)
  - row 1: `SV_InstanceID` (`comp=5` uint, `kind=2`, `start_row=1`, id 1)
  - Lectura con `dx.op.loadInput.i32(i32 4, i32 row, i32 0, i8 0, i32 undef)`:
    `row = 0` siempre; `row = 1` sólo si se reconstruye algún group id (sección 2.1).
- Firma de salida intacta; `entry sig = {inputs, outputs, null}`
  (`null` per-primitive).
- Se elimina `!dx.viewIdState` y el estado mesh (tag 9) de las propiedades;
  las propiedades de entrada quedan `{i32 0, i64 flags}` (+ otras no-mesh).

### 2.3 Doble pasada clonada + slice estático + poda de CFG

El cuerpo del `ms` se clona dos veces renombrando todos los locales
`%N`/nombres y labels a prefijos disjuntos: `%a.N` / labels `a.N:` (Pass A)
y `%b.N` / `b.N:` (Pass B). El label implícito `%0` se materializa como
`a.0:` / `b.0:`. Las líneas `; <label>:N` pasan a labels explícitos.
Los nombres de tipo (`%dx.types.*`, `%struct.*`, etc.) no se renombran.

Reemplazos comunes:
- `threadIdInGroup` / `flattenedThreadIdInGroup` / `threadId` -> tid de la
  pasada (`componente 0`; componentes > 0 -> 0).
- `groupId` comp. 0/1/2 -> `%emu.gx`/`%emu.gy`/`%emu.gz` (sólo si la línea
  sobrevive al slice; el preludio de reconstrucción se poda por eje).

**Pass A** (tid = `%emu.prim`):
- `setMeshOutputCounts(v, p)` no emite instrucciones: sus operandos renombrados
  `v`/`p` (SSA o literales) se capturan como raíces vivas y se usan
  directamente en `emu.pass_b` para `validv`/`validp` (sin allocas ni
  stores/loads de counts). Si `v`/`p` son SSA, su bloque domina `emu.pass_b`
  porque `setMeshOutputCounts` post-domina la entrada.
- `emitIndices(p, v0, v1, v2)` -> en el mismo punto de control se selecciona
  `corner = 0 ? v0 : (corner = 1 ? v1 : v2)` sin store a memoria; el valor SSA
  resultante se propaga como raíz de valor y se materializa en `emu.pass_b`:
  con varios predecesores se emite un único `phi i32`
  `%emu.vtv = phi i32 [ valor_vt, %pred_emit ], [ 0, %pred_skip ] ...` usando
  los predecesores reales de `emu.pass_b` tras la poda; si el bloque de
  `emitIndices` es el único predecesor se usa directamente ese valor; si
  `emitIndices` es inalcanzable/eliminado se usa `0`. No hay alloca `%emu.vt`.
- `storeVertexOutput` -> se omite.
- `ret void` -> `br label %emu.pass_b`.

**Entre pasadas** (`emu.pass_b`):
- El `phi`/valor SSA de `vt` (`%emu.vtv`) se usa sin load de ninguna alloca.
- `validp = prim < p`, `validv = vt < v` (expresiones SSA/literales `p`/`v`
  capturadas en Pass A). `validm = vt < max_verts` sólo se emite si `v` no es
  un literal igual a `max_verts`; en ese caso `valid = validp & validv`
  reutiliza `validv` como `validm` (sin segundo `icmp`).
- `br i1 valid, label %emu.b_entry, label %emu.invalid`.

**Pass B** (tid = `%emu.vtv`/valor SSA de `vt`):
- `setMeshOutputCounts` y `emitIndices` se omiten.
- Cada `storeVertexOutput.<ty>(i32 171, sig_id, i32 row, i8 col, ty val, i32 vi)`
  se convierte directamente en
  `call void @dx.op.storeOutput.<ty>(i32 5, i32 sig_id, i32 row, i8 col, ty val)`
  en su punto de control original. Si `sanitize_nan` está activo y `ty == f32`,
  se sanitiza el valor justo ahí (bitcast/and/icmp/select -> 0) antes del
  `storeOutput`. No hay allocas `%emu.out.*` ni bloque final con loads/selects.
- `ret void` -> `br label %emu.done` (`emu.done:` sólo hace `ret void`).

**Bloque `emu.invalid`**:
- Se emite directamente `storeOutput` con constantes para todos los slots
  `(sig_id, row, col, ty)` descubiertos estáticamente en los `storeVertexOutput`:
  componentes `f32` de `SV_Position` con NaN (`bitcast i32 2143289344 to float`),
  resto con `0`/`0.0`, y `ret void`. Las invocaciones inválidas no ejecutan
  Pass B (aunque sí pasan por Pass A para conocer counts/índices y validez).

**Slice estático + poda de CFG (por pasada, antes de emitir)**:
tras los reemplazos, cada pasada se parsea en bloques (label -> instrucciones
+ terminador) y se recorta a un slice estático backward desde sus raíces
vivas, eliminando el trabajo de la otra pasada. El driver no elimina code
muerto en el VS generado, por lo que esta poda es la que evita ejecutar el
cuerpo MS completo en cada invocación.

- **Raíces vivas**: en Pass A, el valor de selección de `vt` (cadena `v0..v2`
  y su guarda) más los operandos `v`/`p` de `setMeshOutputCounts` inyectados
  como raíces de valor; en Pass B, las llamadas directas
  `call void @dx.op.storeOutput.*` (valores de `storeVertexOutput`, con la
  cadena de sanitización si aplica). Cualquier instrucción no-SSA (stores,
  `call` no `dx.op` desconocidos) se conserva conservadoramente como raíz; las
  lecturas `dx.op` son puras y se eliminan si no alimentan una raíz.
- **Def-use + control**: se marcan vivas las definiciones SSA alcanzables
  backward desde las raíces y los operandos de condiciones de rama de bloques
  vivos. Los bloques vivos son los alcanzables desde la entrada que pueden
  llegar a una instrucción viva; un terminador redirige sucesores muertos al
  label de salida de la pasada (`%emu.pass_b` en A, `%emu.done` en B), de
  modo que el flujo de salida aparece una sola vez y bien conectado. Si una
  rama queda con ambos sucesores en el mismo bloque/exit, se colapsa a
  `br label` y su condición deja de ser viva. `switch` (si apareciera) se
  remapea por labels; `unreachable` y terminadores no estándar se conservan.
- **Poda de bloques vacíos**: los bloques sin instrucciones vivas con salto
  incondicional (o condicional ya colapsado) se puentean iterativamente hacia
  su destino, con verificación de ciclos y sin atravesar bloques destino con
  phis vivas; así se eliminan diamantes/detours vacíos y sus condiciones
  (p. ej. `tid < PrimCount` o el `if` de conteo de instancias) cuando no
  afectan a ninguna raíz.
- **Phis**: en un bloque vivo se conservan sólo las entradas de predecesores
  vivos; con un único predecesor la phi se sustituye por su valor (resolución
  transitiva con detección de ciclos), con 0 entradas se sustituye por
  `undef`, y las phis muertas se eliminan. Esto cubre `MeshletInstancing`
  (phis tras el `if` de conteo de instancias) y `MeshletRender` (phi del
  bloque 50). Las raíces de valor capturadas se resuelven también a través de
  la sustitución de phis. La phi de `vt` en `emu.pass_b` se construye con los
  predecesores reales tras esta poda y las mismas sustituciones.
- **Resultado**: en el LL final quedan sólo las declaraciones usadas, las
  instrucciones vivas de cada pasada (en A la lógica de conteos/índices y la
  selección SSA de `vt`; en B los atributos de vértice, su índice y los
  `storeOutput` directos), `emu.done`, el bloque `emu.invalid` con constantes,
  la reconstrucción de grupo sólo para los ejes usados y las fronteras de
  pasada; no hay allocas `%emu.out.*`/counts/índices/`%emu.vt` ni loads de
  salida. En los 3 shaders reales el LL pasa de 557/707/318 líneas (cuerpo
  MS duplicado) a 413/513/268 (slice inicial), a 355/455/218 tras eliminar
  allocas/selects diferidos y a 342/442/209 tras convertir `vt` a phi SSA,
  podar el preludio de grupo y reutilizar `validv` como `validm` (3/3
  validados con `IDxcValidator` con `sanitize=true` y `false`).

### 2.4 Resultado

`PullVsConvertResult { ll, max_verts, max_prims, nthreads, nan_sanitized }`.
`nan_sanitized` es `true` si `sanitize_nan` aplicó sanitización a algún slot
`f32`; el centinela NaN de descarte de invocaciones inválidas existe siempre
que haya `SV_Position` f32.

Validación real con `IDxcValidator` (SDK `dxil.dll` 1.9) y traducción pure-Rust
desde `.cso`/`.dxil`:

| Shader | SM | eligible | max_v/max_p/nthreads | san=true | san=false |
|---|---|---|---|---|---|
| `MeshletRender/bin/MeshletMS.cso` | 6.5 | sí | 64 / 126 / 128 | OK | OK |
| `MeshletInstancing/bin/MeshletMS.cso` | 6.5 | sí | 64 / 126 / 128 | OK | OK |
| `bench_hito5a/.../ms_game.dxil` | 6.6 | sí | 64 / 98 / 128 | OK | OK |

## 3. Contratos ABI / metadatos

### 3.1 `mh-abi`

- `PsoStage::GfxTier0 = 5` (`from_u32(5)`, `is_valid_stage(stage <= 5)`):
  variante Tier-0 en `pso_cache.bin` v2.
- `meta_index.rs`:
  - `entry_flags::TIER0_AVAILABLE = 1 << 10`,
    `entry_flags::FALLBACK_PACKED_ATTR = 1 << 11`, `KNOWN_MASK = 0x0FFF`.
  - `MetaIndexEntry` mantiene 192 B y los mismos offsets; el antiguo
    `reserved: [u32; 5]` se parte en:

    | offset | campo | default |
    |---|---|---|
    | 172 | `tier0_vs_blob_idx` | `NO_BLOB` |
    | 176 | `tier0_vs_crc32` | 0 |
    | 180 | `fb_max_verts` | 0 |
    | 184 | `fb_vertex_bytes` | 0 |
    | 188 | `reserved_tail` | 0 |

  - Compatibilidad: entradas antiguas (5 words a 0) cargan bien; con
    `TIER0_AVAILABLE` activo se exige `tier0_vs_blob_idx != NO_BLOB`,
    `tier0_vs_crc32 != 0` y blob/CRC válidos; con el flag apagado los campos
    Tier-0 se ignoran. `reserved_tail` debe ser 0 (builder y loader).

### 3.2 `mh-dxil::meta`

- `VARIANT_FLAG_PACKED_ATTR = 1 << 9`, `KNOWN_VARIANT_FLAGS_MASK = 0x3FF`;
  `validate_variant_basic` acepta `PACKED_ATTR` sólo en fallback y lo rechaza
  en fast.
- Contrato `MetaFile` para Tier-0 (sólo cuando `dxil_as_hash == 0`; con AS los
  `reserved[0..2]` siguen siendo AS):
  `reserved[0] = tier0_vs_size`, `reserved[1] = tier0_vs_crc32`,
  `reserved[2] = 0`. Helpers `tier0_vs_meta(&MetaFile) -> Option<(u32, u32)>`
  y `set_tier0_vs_meta(&mut MetaFile, size, crc)`.
- `compute_bundle_crc_ex(..., tier0_vs: Option<&[u8]>)` añade el blob Tier-0
  al final sólo si es `Some` y no vacío; `compute_bundle_crc` delega con
  `None` para no romper paridad.
- `ConvertMsOptions.packed_attr` y `MsConvertMeta.packed_attr` (por defecto
  `false` en la API pura) implementan Tier-1: `plan_layout_packed` empaqueta
  atributos interpolados `float32` compresibles (`!SV_*`, `comp==9`, `interp!=1`,
  `rows==1`) a `f16` (2 B/comp) mediante `dx.op.legacyF32ToF16` +
  `rawBufferStore.i16` en el CS y `StructuredBuffer<uint>` + `f16tof32` en el VS,
  con fallback automático por atributo. `SV_Position` y atributos no compresibles
  permanecen en `float32`. El flag `PACKED_ATTR` se propaga al bundle y a
  `meta_index.bin` (`FALLBACK_PACKED_ATTR`). El runtime y `--prepare` lo activan
  por defecto; `MESH_HYBRID_PACKED_ATTR=auto|off` permite desactivarlo. En los
  samples oficiales el stride baja de 48 a 36 B (`MeshletRender`,
  `MeshletInstancing`, `MeshletCull`) y de 64 a 44 B (`DynamicLOD`); en el shader
  del benchmark, de 24 a 20 B.

## 4. Limitaciones y riesgos

- **Coste de ejecución**: cada invocación VS ejecuta Pass A y, sólo si es
  válida, Pass B. Gracias al slice estático + poda de CFG, Pass A sólo ejecuta
  el cálculo de conteos/índices (`setMeshOutputCounts`/`emitIndices`) y la
  selección SSA de `%emu.vt`, y Pass B sólo la lógica que alimenta los `storeOutput` directos
  y sus condiciones de guarda; el resto del cuerpo MS (p. ej. la matemática de
  atributos en A o el cálculo de índices de primitiva en B) ya no se ejecuta.
  Se eliminaron las allocas/loads/stores diferidos de salida, counts e índices
  y los selects/sanitización del bloque final; las invocaciones inválidas
  escriben constantes directamente en `emu.invalid` sin ejecutar Pass B. Aun
  así el trabajo de vértice se repite hasta 3 veces (un corner por primitiva) y
  Pass A se ejecuta en cada corner (incluidos los inválidos) aunque su
  resultado es compartido por la primitiva; es el precio de no tener
  compute/scratch/barreras. El beneficio es 1 draw y cero sincronización.
- **Residual de control**: el slice conserva el esqueleto de control y las
  condiciones necesarias para que las raíces se ejecuten bajo las mismas
  condiciones que en el MS original; bloques/condiciones no relacionados con
  las raíces se eliminan, pero puede quedar algún salto/rama trivial hacia
  `emu.pass_b`/`emu.done`. No se hace simplificación algebraica ni de valores
  más allá del DCE backward; `emu.invalid` emite un `storeOutput` constante
  por cada slot estático descubierto.
- **Sobredraw de invocaciones inválidas**: se dibujan siempre
  `max_prims*3*total_groups` vértices aunque `pcnt/vcnt` sean pequeños; las
  inválidas se descartan con `SV_Position = NaN`, pero consumen invocaciones
  de VS. Adecuado para mallas densas (p. ej. `ms_game`, `MeshletRender`),
  subóptimo para grupos muy dispersos.
- **Límite de índice/draw**: `prim` se deriva de `SV_VertexID/3`, por lo que
  `max_prims` debe caber en el rango de `DrawInstanced`; `SV_InstanceID` es
  el grupo local del chunk y el runtime debe particionar chunks cuyos
  `nx*ny*nz` quepan en 32 bits.
- **Root signature**: requiere exponer `space999, b0[6]` como root constants
  `{ox,oy,oz,nx,ny,nz}`; el PSO de VS debe usar una root signature compatible
  con los recursos SRV/CBV originales del MS.
- **Cobertura**: no soporta per-primitive outputs, payload AS, groupshared,
  wave/quad, barreras, UAV writes, topología line, `max_*` > nthreads, filas
  dinámicas, múltiples `ret` ni emisión de varias primitivas por hilo.
  Quedan en `FALLBACK` CS/VS o en Tier-1.
- **Descarte por NaN**: depende de que el rasterizador descarte primitivas
  con `SV_Position` NaN; es el mecanismo estándar, pero no elimina el coste
  de sombreado previo. Pipeline con depth-only u otras etapas debe mantener
  el winding/atención habitual.
- **Shader flags**: no forzar `0x10`; si en el futuro el pull-VS introdujera
  buffers raw/structured, habría que sincronizar flags con uso para que el
  validador no informe `Flags must match usage`.
- **Tier-1**: implementado para atributos interpolados `float32` compresibles en
  el camino `FALLBACK` (ver sección 3.2). `SV_Position`, atributos no
  compresibles o no soportados por el layout se mantienen en `float32`; `FAST`,
  `LINE` y `AS+MS` ignoran `packed_attr` y reportan `meta.packed_attr=false`.

## 5. Política de runtime y resultados (`v0.9.0`)

- **Tier-0** (`MESH_HYBRID_TIER0=auto|off|force`):
  - `auto` (por defecto) prefiere **FAST**; Tier-0 queda opt-in porque en la GPU
    de referencia (AMD Radeon integrada) resultó más lento en mallas grandes.
  - `force` emite Tier-0 cuando el artefacto `tier0_vs` está disponible; `off`
    lo desactiva.
  - Sólo aplica a `DispatchMesh` directo; `ExecuteIndirect(DISPATCH_MESH)` sigue
    usando FAST/FALLBACK.
  - Paridad verificada con `Standard` (`0xc8ac65937b9d7649`) y `Large`
    (`0x46d12c32f7bd7fad`), `big_pixels_gt2=0`, `max_channel_delta=1`.
- **Benchmark Hito 5B** (`build/bench_hito5b`, `MESH_HYBRID_CAPTURE=0`):
  - `rs_fast` (default): `Standard` 12.49 µs GPU / 0.49 µs CPU (−10.23 % vs
    MeshEmu, −14.20 % vs C++); `Large` 59.20 µs / 0.52 µs CPU (−16.10 % vs
    MeshEmu, +7.88 % vs C++).
  - `rs_tier0` (`force`): `Standard` 12.81 µs / 0.26 µs CPU; `Large` 123.00 µs /
    0.26 µs CPU (2.08× FAST). El `DrawInstanced` no indexado evalúa
    `max_prims*3` esquinas por grupo y repite Pass A por esquina; el menor CPU no
    compensa el coste GPU en `Large`.
  - `rs_fallback` packed FP16 vs unpacked: `Standard` 16.85 vs 18.13 µs (−7.1 %);
    `Large` 131.65 vs 142.10 µs (−7.4 %). Sigue muy por encima de FAST en
    `Large` por el coste del scratch/L2 del camino CS+VS.
  - Samples oficiales 4/4 con el binario final (default `auto`→FAST): sin
    `skipped`, `failed_files`, `psoFail` ni errores; con `force`, `MeshletRender`
    y `MeshletInstancing` emiten `variant=TIER0` con los mismos ceros.
- Detalle completo y JSON saneado: [`docs/BENCHMARK_HITO5B.md`](BENCHMARK_HITO5B.md)
  y [`docs/benchmark_hito5b_results.json`](benchmark_hito5b_results.json).
