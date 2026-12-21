//! Dynamic COM wrapper for `dxcompiler.dll` / `dxil.dll`.
//!
//! Zero static imports: resolves `DxcCreateInstance` dynamically via
//! `LoadLibraryExW` + `GetProcAddress`. Mirrors
//! `refs/mesh-hybrid-cpp/src/dxil/dxc_com.cpp`.

use core::ffi::c_void;
use core::ptr;
use std::path::{Path, PathBuf};

use windows_sys::core::{GUID, HRESULT};
use windows_sys::Win32::Foundation::HMODULE;
use windows_sys::Win32::System::LibraryLoader::{
    GetProcAddress, LoadLibraryExW, LOAD_LIBRARY_SEARCH_DEFAULT_DIRS,
    LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR,
};

use crate::com::{ComInterface, ComPtr};
use crate::guids::{
    CLSID_DXC_ASSEMBLER, CLSID_DXC_COMPILER, CLSID_DXC_LIBRARY, CLSID_DXC_VALIDATOR,
    IID_IDXC_ASSEMBLER, IID_IDXC_COMPILER3, IID_IDXC_LIBRARY, IID_IDXC_RESULT, IID_IDXC_VALIDATOR,
};
use crate::loader::PfnDxcCreateInstance;

const DXC_CP_UTF8: u32 = 65001;
const DXC_VALIDATOR_FLAGS_IN_PLACE_EDIT: u32 = 1;

#[repr(C)]
struct DxcBuffer {
    ptr: *const c_void,
    size: usize,
    encoding: u32,
}

#[repr(C)]
struct IDxcBlobVtbl {
    query_interface:
        unsafe extern "system" fn(*mut c_void, *const GUID, *mut *mut c_void) -> HRESULT,
    add_ref: unsafe extern "system" fn(*mut c_void) -> u32,
    release: unsafe extern "system" fn(*mut c_void) -> u32,
    get_buffer_pointer: unsafe extern "system" fn(*mut c_void) -> *mut c_void,
    get_buffer_size: unsafe extern "system" fn(*mut c_void) -> usize,
}

#[repr(C)]
struct IDxcBlob {
    vtbl: *const IDxcBlobVtbl,
}
// SAFETY: `IDxcBlob` is `#[repr(C)]` with leading vtable starting with `IUnknown` slots.
unsafe impl ComInterface for IDxcBlob {}

#[repr(C)]
struct IDxcLibraryVtbl {
    query_interface:
        unsafe extern "system" fn(*mut c_void, *const GUID, *mut *mut c_void) -> HRESULT,
    add_ref: unsafe extern "system" fn(*mut c_void) -> u32,
    release: unsafe extern "system" fn(*mut c_void) -> u32,
    set_malloc: unsafe extern "system" fn(*mut c_void, *mut c_void) -> HRESULT,
    create_blob_from_blob:
        unsafe extern "system" fn(*mut c_void, *mut c_void, u32, u32, *mut *mut c_void) -> HRESULT,
    create_blob_from_file:
        unsafe extern "system" fn(*mut c_void, *const u16, *const u32, *mut *mut c_void) -> HRESULT,
    create_blob_with_encoding_from_pinned:
        unsafe extern "system" fn(*mut c_void, *const c_void, u32, u32, *mut *mut c_void) -> HRESULT,
    create_blob_with_encoding_on_heap_copy:
        unsafe extern "system" fn(*mut c_void, *const c_void, u32, u32, *mut *mut c_void) -> HRESULT,
}

#[repr(C)]
struct IDxcLibrary {
    vtbl: *const IDxcLibraryVtbl,
}
// SAFETY: `IDxcLibrary` is `#[repr(C)]` with leading vtable starting with `IUnknown` slots.
unsafe impl ComInterface for IDxcLibrary {}

#[repr(C)]
struct IDxcOperationResultVtbl {
    query_interface:
        unsafe extern "system" fn(*mut c_void, *const GUID, *mut *mut c_void) -> HRESULT,
    add_ref: unsafe extern "system" fn(*mut c_void) -> u32,
    release: unsafe extern "system" fn(*mut c_void) -> u32,
    get_status: unsafe extern "system" fn(*mut c_void, *mut HRESULT) -> HRESULT,
    get_result: unsafe extern "system" fn(*mut c_void, *mut *mut IDxcBlob) -> HRESULT,
    get_error_buffer: unsafe extern "system" fn(*mut c_void, *mut *mut IDxcBlob) -> HRESULT,
}

#[repr(C)]
struct IDxcOperationResult {
    vtbl: *const IDxcOperationResultVtbl,
}
// SAFETY: `IDxcOperationResult` is `#[repr(C)]` with leading vtable starting with `IUnknown` slots.
unsafe impl ComInterface for IDxcOperationResult {}

#[repr(C)]
struct IDxcCompiler3Vtbl {
    query_interface:
        unsafe extern "system" fn(*mut c_void, *const GUID, *mut *mut c_void) -> HRESULT,
    add_ref: unsafe extern "system" fn(*mut c_void) -> u32,
    release: unsafe extern "system" fn(*mut c_void) -> u32,
    compile: unsafe extern "system" fn(
        *mut c_void,
        *const DxcBuffer,
        *const *const u16,
        u32,
        *mut c_void,
        *const GUID,
        *mut *mut c_void,
    ) -> HRESULT,
    disassemble: unsafe extern "system" fn(
        *mut c_void,
        *const DxcBuffer,
        *const GUID,
        *mut *mut c_void,
    ) -> HRESULT,
}

#[repr(C)]
struct IDxcCompiler3 {
    vtbl: *const IDxcCompiler3Vtbl,
}
// SAFETY: `IDxcCompiler3` is `#[repr(C)]` with leading vtable starting with `IUnknown` slots.
unsafe impl ComInterface for IDxcCompiler3 {}

#[repr(C)]
struct IDxcAssemblerVtbl {
    query_interface:
        unsafe extern "system" fn(*mut c_void, *const GUID, *mut *mut c_void) -> HRESULT,
    add_ref: unsafe extern "system" fn(*mut c_void) -> u32,
    release: unsafe extern "system" fn(*mut c_void) -> u32,
    assemble_to_container: unsafe extern "system" fn(
        *mut c_void,
        *mut c_void,
        *mut *mut IDxcOperationResult,
    ) -> HRESULT,
}

#[repr(C)]
struct IDxcAssembler {
    vtbl: *const IDxcAssemblerVtbl,
}
// SAFETY: `IDxcAssembler` is `#[repr(C)]` with leading vtable starting with `IUnknown` slots.
unsafe impl ComInterface for IDxcAssembler {}

#[repr(C)]
struct IDxcValidatorVtbl {
    query_interface:
        unsafe extern "system" fn(*mut c_void, *const GUID, *mut *mut c_void) -> HRESULT,
    add_ref: unsafe extern "system" fn(*mut c_void) -> u32,
    release: unsafe extern "system" fn(*mut c_void) -> u32,
    validate: unsafe extern "system" fn(
        *mut c_void,
        *mut c_void,
        u32,
        *mut *mut IDxcOperationResult,
    ) -> HRESULT,
}

#[repr(C)]
struct IDxcValidator {
    vtbl: *const IDxcValidatorVtbl,
}
// SAFETY: `IDxcValidator` is `#[repr(C)]` with leading vtable starting with `IUnknown` slots.
unsafe impl ComInterface for IDxcValidator {}

fn wide_nul(path: &Path) -> Vec<u16> {
    use std::os::windows::ffi::OsStrExt;
    let mut v: Vec<u16> = path.as_os_str().encode_wide().collect();
    v.push(0);
    v
}

fn load_dll(path: &Path) -> HMODULE {
    let w = wide_nul(path);
    // SAFETY: `w` is a NUL-terminated UTF-16 path; DLL search flags restrict lookup safely.
    unsafe {
        LoadLibraryExW(
            w.as_ptr(),
            ptr::null_mut(),
            LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR | LOAD_LIBRARY_SEARCH_DEFAULT_DIRS,
        )
    }
}

fn resolve_dxc_create(module: HMODULE) -> Option<PfnDxcCreateInstance> {
    if module.is_null() {
        return None;
    }
    // SAFETY: `module` is a valid loaded DLL handle; symbol name is static NUL-terminated ASCII.
    let proc = unsafe { GetProcAddress(module, c"DxcCreateInstance".as_ptr() as *const u8) }?;
    // SAFETY: `DxcCreateInstance` matches `PfnDxcCreateInstance` (`extern "system"`).
    let typed: PfnDxcCreateInstance = unsafe { core::mem::transmute_copy(&proc) };
    Some(typed)
}

fn blob_bytes(blob: *mut IDxcBlob) -> Vec<u8> {
    if blob.is_null() {
        return Vec::new();
    }
    // SAFETY: `blob` is a valid `IDxcBlob`; `GetBufferPointer`/`GetBufferSize` return a valid range.
    unsafe {
        let p = ((*(*blob).vtbl).get_buffer_pointer)(blob as *mut c_void) as *const u8;
        let n = ((*(*blob).vtbl).get_buffer_size)(blob as *mut c_void);
        if p.is_null() || n == 0 {
            Vec::new()
        } else {
            core::slice::from_raw_parts(p, n).to_vec()
        }
    }
}

fn blob_text(blob: *mut IDxcBlob) -> String {
    let mut b = blob_bytes(blob);
    while b.last() == Some(&0) {
        b.pop();
    }
    String::from_utf8_lossy(&b).into_owned()
}

fn check_op_status(op: *mut IDxcOperationResult, what: &str) -> Result<(), String> {
    if op.is_null() {
        return Err(format!("{what}: null operation result"));
    }
    let mut st: HRESULT = 0;
    // SAFETY: `op` is a valid `IDxcOperationResult` and `st` is writable.
    let hr = unsafe { ((*(*op).vtbl).get_status)(op as *mut c_void, &mut st) };
    let effective = if hr < 0 { hr } else { st };
    if effective >= 0 {
        return Ok(());
    }
    let mut err_blob: *mut IDxcBlob = ptr::null_mut();
    // SAFETY: `op` is valid and `err_blob` is an out-pointer.
    let ehr = unsafe { ((*(*op).vtbl).get_error_buffer)(op as *mut c_void, &mut err_blob) };
    // SAFETY: `err_blob` is an owning pointer returned by `GetErrorBuffer` (or null).
    let _guard = unsafe { ComPtr::from_raw(err_blob) };
    let msg = if ehr >= 0 && !err_blob.is_null() {
        blob_text(err_blob)
    } else {
        String::new()
    };
    if msg.is_empty() {
        Err(format!("{what} failed: 0x{:08x}", effective as u32))
    } else {
        Err(format!("{what} failed (0x{:08x}): {msg}", effective as u32))
    }
}

fn get_op_result_blob(op: *mut IDxcOperationResult, what: &str) -> Result<ComPtr<IDxcBlob>, String> {
    check_op_status(op, what)?;
    let mut out: *mut IDxcBlob = ptr::null_mut();
    // SAFETY: `op` is valid and `out` is a writable out-pointer.
    let hr = unsafe { ((*(*op).vtbl).get_result)(op as *mut c_void, &mut out) };
    if hr < 0 || out.is_null() {
        return Err(format!("{what}: GetResult failed (0x{:08x})", hr as u32));
    }
    // SAFETY: `out` is non-null owning `IDxcBlob` returned by `GetResult`.
    unsafe { ComPtr::from_raw(out) }
        .ok_or_else(|| format!("{what}: GetResult returned null"))
}

/// Dynamically loaded DXC compiler/assembler/validator session.
pub struct DxcSession {
    pub dir: PathBuf,
    _comp_mod: HMODULE,
    _dxil_mod: HMODULE,
    create_comp: PfnDxcCreateInstance,
    create_dxil: PfnDxcCreateInstance,
}

// SAFETY: DXC module handles and factory pointers are safe to share across threads.
unsafe impl Send for DxcSession {}
// SAFETY: DXC module handles and factory pointers are safe to share across threads.
unsafe impl Sync for DxcSession {}

impl DxcSession {
    /// Loads `dxil.dll` (optional, loaded first) and `dxcompiler.dll` from `dir`.
    pub fn load_from_dir(dir: &Path) -> Result<Self, String> {
        let comp_path = dir.join("dxcompiler.dll");
        if !comp_path.is_file() {
            return Err(format!("dxcompiler.dll not found in {}", dir.display()));
        }
        let dxil_path = dir.join("dxil.dll");
        let dxil_mod = if dxil_path.is_file() {
            load_dll(&dxil_path)
        } else {
            ptr::null_mut()
        };
        let comp_mod = load_dll(&comp_path);
        if comp_mod.is_null() {
            return Err(format!("failed to load {}", comp_path.display()));
        }
        let create_comp = resolve_dxc_create(comp_mod)
            .ok_or_else(|| "dxcompiler.dll missing DxcCreateInstance".to_string())?;
        let create_dxil = resolve_dxc_create(dxil_mod).unwrap_or(create_comp);
        Ok(Self {
            dir: dir.to_path_buf(),
            _comp_mod: comp_mod,
            _dxil_mod: dxil_mod,
            create_comp,
            create_dxil,
        })
    }

    /// Discovers DXC in `MESH_HYBRID_DXC_DIR`, `refs/mesh-hybrid-cpp/third_party/dxc`,
    /// or the Windows 10 SDK `10.0.26100.0\x64` folder.
    pub fn discover() -> Result<Self, String> {
        let mut candidates: Vec<PathBuf> = Vec::new();
        if let Ok(env_dir) = std::env::var("MESH_HYBRID_DXC_DIR") {
            if !env_dir.is_empty() {
                candidates.push(PathBuf::from(env_dir));
            }
        }
        candidates.push(PathBuf::from(r"refs\mesh-hybrid-cpp\third_party\dxc"));
        candidates.push(PathBuf::from(
            r"C:\Program Files (x86)\Windows Kits\10\bin\10.0.26100.0\x64",
        ));
        if let Ok(pf) = std::env::var("ProgramFiles(x86)") {
            let kits = PathBuf::from(pf).join(r"Windows Kits\10\bin");
            if let Ok(entries) = std::fs::read_dir(&kits) {
                let mut vers: Vec<PathBuf> = entries
                    .filter_map(|e| e.ok().map(|e| e.path().join("x64")))
                    .filter(|p| p.join("dxcompiler.dll").is_file())
                    .collect();
                vers.sort();
                vers.reverse();
                candidates.extend(vers);
            }
        }
        let mut last_err = "no dxcompiler.dll candidate found".to_string();
        for dir in candidates {
            if dir.join("dxcompiler.dll").is_file() {
                match Self::load_from_dir(&dir) {
                    Ok(s) => return Ok(s),
                    Err(e) => last_err = e,
                }
            }
        }
        Err(last_err)
    }

    fn create_instance<T: ComInterface>(
        &self,
        factory: PfnDxcCreateInstance,
        clsid: &GUID,
        iid: &GUID,
        what: &str,
    ) -> Result<ComPtr<T>, String> {
        let mut p: *mut c_void = ptr::null_mut();
        // SAFETY: `factory` is a resolved `DxcCreateInstance`; `clsid`/`iid` are valid GUIDs.
        let hr = unsafe { factory(clsid, iid, &mut p) };
        if hr < 0 {
            return Err(format!(
                "DxcCreateInstance({what}) failed: 0x{:08x}",
                hr as u32
            ));
        }
        // SAFETY: `factory` succeeded with `iid` matching `T` and returned an owning COM pointer.
        unsafe { ComPtr::from_raw(p as *mut T) }
            .ok_or_else(|| format!("DxcCreateInstance({what}) returned null"))
    }

    /// Disassembles a DXIL container to LLVM 3.7 IR text.
    pub fn disassemble(&self, container: &[u8]) -> Result<String, String> {
        let comp: ComPtr<IDxcCompiler3> = self.create_instance(
            self.create_comp,
            &CLSID_DXC_COMPILER,
            &IID_IDXC_COMPILER3,
            "IDxcCompiler3",
        )?;
        let buf = DxcBuffer {
            ptr: container.as_ptr() as *const c_void,
            size: container.len(),
            encoding: 0,
        };
        let mut res_raw: *mut c_void = ptr::null_mut();
        // SAFETY: `comp` and `buf` are valid for the duration of the synchronous call.
        let hr = unsafe {
            ((*(*comp.as_ptr()).vtbl).disassemble)(
                comp.as_ptr() as *mut c_void,
                &buf,
                &IID_IDXC_RESULT,
                &mut res_raw,
            )
        };
        // SAFETY: `res_raw` is an owning pointer returned by `Disassemble` (or null).
        let res = unsafe { ComPtr::from_raw(res_raw as *mut IDxcOperationResult) };
        let res = match res {
            Some(r) if hr >= 0 => r,
            _ => return Err(format!("Disassemble failed: 0x{:08x}", hr as u32)),
        };
        let blob = get_op_result_blob(res.as_ptr(), "disassemble")?;
        Ok(blob_text(blob.as_ptr()))
    }

    /// Assembles LLVM 3.7 IR text into a DXIL container and validates/signs it via `IDxcValidator`.
    pub fn assemble_and_validate(&self, ll: &str) -> Result<Vec<u8>, String> {
        let lib: ComPtr<IDxcLibrary> = self.create_instance(
            self.create_comp,
            &CLSID_DXC_LIBRARY,
            &IID_IDXC_LIBRARY,
            "IDxcLibrary",
        )?;
        let assembler: ComPtr<IDxcAssembler> = self.create_instance(
            self.create_comp,
            &CLSID_DXC_ASSEMBLER,
            &IID_IDXC_ASSEMBLER,
            "IDxcAssembler",
        )?;
        let validator: ComPtr<IDxcValidator> = self.create_instance(
            self.create_dxil,
            &CLSID_DXC_VALIDATOR,
            &IID_IDXC_VALIDATOR,
            "IDxcValidator",
        )?;

        let mut src_raw: *mut c_void = ptr::null_mut();
        // SAFETY: `ll` stays pinned and immutable until `assembler` finishes returning `asm_op`.
        let hr = unsafe {
            ((*(*lib.as_ptr()).vtbl).create_blob_with_encoding_from_pinned)(
                lib.as_ptr() as *mut c_void,
                ll.as_ptr() as *const c_void,
                ll.len() as u32,
                DXC_CP_UTF8,
                &mut src_raw,
            )
        };
        // SAFETY: `src_raw` is an owning pointer returned by `CreateBlobWithEncodingFromPinned`.
        let src = unsafe { ComPtr::from_raw(src_raw as *mut IDxcBlob) };
        let src = match src {
            Some(s) if hr >= 0 => s,
            _ => {
                return Err(format!(
                    "CreateBlobWithEncodingFromPinned failed: 0x{:08x}",
                    hr as u32
                ));
            }
        };

        let mut asm_op_raw: *mut IDxcOperationResult = ptr::null_mut();
        // SAFETY: `assembler` and `src` are valid live COM objects.
        let ah = unsafe {
            ((*(*assembler.as_ptr()).vtbl).assemble_to_container)(
                assembler.as_ptr() as *mut c_void,
                src.as_ptr() as *mut c_void,
                &mut asm_op_raw,
            )
        };
        // SAFETY: `asm_op_raw` is an owning pointer returned by `AssembleToContainer` (or null).
        let asm_op = unsafe { ComPtr::from_raw(asm_op_raw) };
        let asm_op = match asm_op {
            Some(op) if ah >= 0 => op,
            Some(op) => {
                let _ = check_op_status(op.as_ptr(), "assembly");
                return Err(format!("AssembleToContainer failed: 0x{:08x}", ah as u32));
            }
            None => return Err(format!("AssembleToContainer failed: 0x{:08x}", ah as u32)),
        };
        let container = get_op_result_blob(asm_op.as_ptr(), "assembly")?;

        let mut val_op_raw: *mut IDxcOperationResult = ptr::null_mut();
        // SAFETY: `validator` and `container` are valid live COM objects.
        let vh = unsafe {
            ((*(*validator.as_ptr()).vtbl).validate)(
                validator.as_ptr() as *mut c_void,
                container.as_ptr() as *mut c_void,
                DXC_VALIDATOR_FLAGS_IN_PLACE_EDIT,
                &mut val_op_raw,
            )
        };
        // SAFETY: `val_op_raw` is an owning pointer returned by `Validate` (or null).
        let val_op = unsafe { ComPtr::from_raw(val_op_raw) };
        let val_op = match val_op {
            Some(op) if vh >= 0 => op,
            Some(op) => {
                let _ = check_op_status(op.as_ptr(), "validation");
                return Err(format!("Validate failed: 0x{:08x}", vh as u32));
            }
            None => return Err(format!("Validate failed: 0x{:08x}", vh as u32)),
        };
        check_op_status(val_op.as_ptr(), "validation")?;
        Ok(blob_bytes(container.as_ptr()))
    }

    /// Validates an existing DXBC/DXIL container via `IDxcValidator`.
    pub fn validate_container(&self, container_bytes: &[u8]) -> Result<Vec<u8>, String> {
        let lib: ComPtr<IDxcLibrary> = self.create_instance(
            self.create_comp,
            &CLSID_DXC_LIBRARY,
            &IID_IDXC_LIBRARY,
            "IDxcLibrary",
        )?;
        let validator: ComPtr<IDxcValidator> = self.create_instance(
            self.create_dxil,
            &CLSID_DXC_VALIDATOR,
            &IID_IDXC_VALIDATOR,
            "IDxcValidator",
        )?;
        let mut src_raw: *mut c_void = ptr::null_mut();
        // SAFETY: `container_bytes` outlives `src` copy; on-heap copy allows in-place edit safely.
        let hr = unsafe {
            ((*(*lib.as_ptr()).vtbl).create_blob_with_encoding_on_heap_copy)(
                lib.as_ptr() as *mut c_void,
                container_bytes.as_ptr() as *const c_void,
                container_bytes.len() as u32,
                0,
                &mut src_raw,
            )
        };
        // SAFETY: `src_raw` is an owning pointer returned by `CreateBlobWithEncodingOnHeapCopy`.
        let src = unsafe { ComPtr::from_raw(src_raw as *mut IDxcBlob) };
        let src = match src {
            Some(s) if hr >= 0 => s,
            _ => return Err(format!("CreateBlob failed: 0x{:08x}", hr as u32)),
        };
        let mut val_op_raw: *mut IDxcOperationResult = ptr::null_mut();
        // SAFETY: `validator` and `src` are valid live COM objects.
        let vh = unsafe {
            ((*(*validator.as_ptr()).vtbl).validate)(
                validator.as_ptr() as *mut c_void,
                src.as_ptr() as *mut c_void,
                DXC_VALIDATOR_FLAGS_IN_PLACE_EDIT,
                &mut val_op_raw,
            )
        };
        // SAFETY: `val_op_raw` is an owning pointer returned by `Validate` (or null).
        let val_op = unsafe { ComPtr::from_raw(val_op_raw) };
        let val_op = match val_op {
            Some(op) if vh >= 0 => op,
            Some(op) => {
                let _ = check_op_status(op.as_ptr(), "validation");
                return Err(format!("Validate failed: 0x{:08x}", vh as u32));
            }
            None => return Err(format!("Validate failed: 0x{:08x}", vh as u32)),
        };
        check_op_status(val_op.as_ptr(), "validation")?;
        Ok(blob_bytes(src.as_ptr()))
    }

    /// Compiles HLSL source with `-T <target> -E <entry> -O3`.
    pub fn compile_hlsl(&self, hlsl: &str, target: &str, entry: &str) -> Result<Vec<u8>, String> {
        let comp: ComPtr<IDxcCompiler3> = self.create_instance(
            self.create_comp,
            &CLSID_DXC_COMPILER,
            &IID_IDXC_COMPILER3,
            "IDxcCompiler3",
        )?;
        let buf = DxcBuffer {
            ptr: hlsl.as_ptr() as *const c_void,
            size: hlsl.len(),
            encoding: DXC_CP_UTF8,
        };
        let a_t: Vec<u16> = "-T\0".encode_utf16().collect();
        let a_target: Vec<u16> = target.encode_utf16().chain(Some(0)).collect();
        let a_e: Vec<u16> = "-E\0".encode_utf16().collect();
        let a_entry: Vec<u16> = entry.encode_utf16().chain(Some(0)).collect();
        let a_o3: Vec<u16> = "-O3\0".encode_utf16().collect();
        let args = [
            a_t.as_ptr(),
            a_target.as_ptr(),
            a_e.as_ptr(),
            a_entry.as_ptr(),
            a_o3.as_ptr(),
        ];
        let mut res_raw: *mut c_void = ptr::null_mut();
        // SAFETY: `comp`, `buf`, and all UTF-16 argument slices remain live throughout `Compile`.
        let hr = unsafe {
            ((*(*comp.as_ptr()).vtbl).compile)(
                comp.as_ptr() as *mut c_void,
                &buf,
                args.as_ptr(),
                args.len() as u32,
                ptr::null_mut(),
                &IID_IDXC_RESULT,
                &mut res_raw,
            )
        };
        // SAFETY: `res_raw` is an owning pointer returned by `Compile` (or null).
        let res = unsafe { ComPtr::from_raw(res_raw as *mut IDxcOperationResult) };
        let res = match res {
            Some(r) if hr >= 0 => r,
            _ => return Err(format!("Compile failed: 0x{:08x}", hr as u32)),
        };
        let blob = get_op_result_blob(res.as_ptr(), "compile")?;
        Ok(blob_bytes(blob.as_ptr()))
    }
}
