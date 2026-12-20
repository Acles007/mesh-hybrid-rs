# Hito 1 — Mapa C++ (`refs/mesh-hybrid-cpp/src/dxil/`) → Rust (`crates/mh-dxil/src/`)

Port **100 % Rust seguro** (`#![forbid(unsafe_code)]`, cero dependencias de LLVM ni `dxcompiler.dll` en `[dependencies]`).

## Correspondencia de Módulos

| Origen C++ (`refs/mesh-hybrid-cpp/`) | Destino Rust (`crates/mh-dxil/src/`) | Responsabilidad |
|---|---|---|
| `src/dxil/null_vs_blob.h`, `src/proxy/ms_meta.cpp` (`ShaderNeedsNative16`, `ExtractMsMetaFromDxbc`) | `dxbc.rs` | Parser/writer de contenedores `DXBC`, hash MD5 estándar de DirectX (padding modificado sobre `data[20..]`), extracción/construcción de chunks `DXIL`, `PSV0`, `SFI0`, `ISG1`/`OSG1`/`PSG1`, `RDEF`, `HASH` y `NULL_VS_BYTECODE` (1404 B). |
| *(nuevo: reemplaza dependencia de `IDxcCompiler3::Disassemble` para lectura/round-trip DXIL)* | `bitcode.rs` | Reader/writer puro de bitstream LLVM 3.7 (`BC\xC0\xDE` + wrapper opcional `0x0B17C0DE`), VBR, Fixed, Char6, Array, Blob, subbloques, herencia `BLOCKINFO`, round-trip exacto byte a byte y emisión sin abreviaciones. |
| `src/dxil/llvm_ir.{h,cpp}` (IR helpers, `LowerNative16`, `StripDebugInfo`, `PlanLayout`, `CheckLinkage`, NaN helpers) + decoder binario LLVM 3.7 | `ir.rs` | Decodificador binario `BitcodeModule` (`MODULE_BLOCK`, `TYPE_BLOCK_ID_NEW`, `PARAMATTR_BLOCK`, `CONSTANTS_BLOCK`, `VALUE_SYMTAB_BLOCK`, `METADATA_BLOCK`, `FUNCTION_BLOCK`) → emisor de texto LLVM 3.7 `.ll`; más `IrModule`, `strip_debug_info`, `has_native16_types`, `lower_native16`, `plan_layout`, `check_linkage`, `collect_payload_fields`. |
| `src/proxy/ms_meta.{h,cpp}`, `src/dxil/dxil_converter.{h,cpp}` (`VariantMeta`, `MetaFile`, constantes ABI 11, `ValidateVariantBasic`, `CacheMetaMatchesRequest`, `ComputeBundleCrc`), `src/dxil/llvm_ir.cpp` (`ParseMsInfo`, `ParseAsInfo`, `ShouldPreferDirectR16`) | `meta.rs` | Constantes ABI 11 y offsets scratch `space 999` (`kAsHeaderOffset = 0x10110000`, `kAsWorklistOffset = 0x10110100`, `kAsPayloadPoolOffset = 0x10510100`), `MsMeta`, `MsInfo`, `AsInfo`, `VariantMeta` (64 B), `MetaFile` (208 B), `extract_ms_meta_from_dxbc`, `extract_as_info_from_dxbc`, `should_prefer_direct_r16`, `validate_variant_basic`, `cache_meta_matches_request`, `compute_bundle_crc`. |
| `src/dxil/llvm_ir.cpp` (`ConvertMs`, `ConvertMsToVs`, `GenVs`, `VsModeBlocker`, `CountsCanExceedPrims`) | `convert_ms.rs` | Reescritura `ms_6_x → cs_6_x` (`FALLBACK`, `FAST_R16_DIRECT`, `FAST_R16_COMPACTED`, `FAST_R32_LEGACY`, `FAST_R32_COMPACTED`, `has_as=true`, `TRIANGLE` 12 B/prim y `LINE` 8 B/prim, saneamiento NaN/Inf selectivo por `nan_free`, `lower16`), `convert_ms_to_vs`, `gen_vs`, `vs_mode_blocker`, `counts_can_exceed_prims`. |
| `src/dxil/llvm_ir.cpp` (`ConvertAs`, `CollectPayloadFields`, `FormatGepIndices`) | `convert_as.rs` | Reescritura `as_6_x → cs_6_x` con reserva atómica en `kAsHeaderOffset`, copia cooperativa tipada por campo de payload sin `bitcast` de punteros TGSM/alloca, stripping de `addrspace(N)` y relleno de worklist en `kAsWorklistOffset`. |
| `src/dxil/dxc_com.{h,cpp}` *(solo validación en tests de integración y Hito 2/3; fuera de `mh-dxil`)* | `crates/mh-d3d12-raw/src/dxc.rs` | Helper COM dinámico (`LoadLibraryExW` + `GetProcAddress("DxcCreateInstance")`) para `IDxcAssembler`, `IDxcValidator`, `IDxcCompiler3`, `IDxcLibrary`. |

## Reglas de Paridad y Seguridad
- `mh-dxil` depende únicamente de `mh-abi` en `[dependencies]`. `mh-d3d12-raw` vive solo en `[dev-dependencies]` para los tests de integración contra `dxcompiler.dll` / `dxil.dll`.
- Cero `unsafe`, cero `.unwrap()` sobre datos no confiables, errores tipados con `DxilError`.
- Se preserva el split SM 6.5 (`dx.op.createHandle(57)`) vs SM 6.6 (`createHandleFromBinding(217)` + `annotateHandle(216)`).
