//! Dynamic D3D12/DXGI warming engine for `mesh_warmer.exe`.
//!
//! Zero static imports from `d3d12.dll`, `dxgi.dll`, or `dxcompiler.dll`.
//! Mirrors `refs/mesh-hybrid-cpp/src/warmer/warmer_d3d12.cpp` and
//! `refs/mesh-hybrid-cpp/src/proxy/pso_cache_identity.h`.

use core::ffi::c_void;
use core::mem::size_of;
use core::ptr;
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::os::windows::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use mh_abi::meta_index::{
    default_meta_index_path, entry_flags as mi_flags, MetaIndexBuilder, MetaIndexEntry, NO_BLOB,
};
use mh_abi::pipeline_lib::{default_pipeline_lib_path, make_pipeline_key, PipelineLibFile};
use mh_abi::pso_cache::{
    compute_gfx_aux_hash, default_pso_cache_path, is_valid_stage, PsoCacheEntry, PsoCacheFile,
    PsoStage,
};
use mh_abi::registry::{RegistryTable, CONVERT_ABI_CURRENT};
use mh_abi::{
    compute_stream_fast_hash, fast_hash64, fnv1a64_le16, mix_identity_with_core, sha256_u64,
};
use mh_d3d12_raw::guids::{
    CLSID_D3D12_SDK_CONFIGURATION, IID_ID3D10_DEVICE, IID_ID3D11_DEVICE, IID_ID3D12_DEVICE,
    IID_ID3D12_DEVICE1, IID_ID3D12_DEVICE2, IID_ID3D12_DEVICE6, IID_ID3D12_PIPELINE_LIBRARY1,
    IID_ID3D12_PIPELINE_STATE, IID_ID3D12_ROOT_SIGNATURE, IID_ID3D12_SDK_CONFIGURATION,
    IID_IDXGI_ADAPTER1, IID_IDXGI_FACTORY4,
};
use mh_d3d12_raw::types::{
    D3D12BlendDesc, D3D12CachedPipelineState, D3D12ComputePipelineStateDesc, D3D12DepthStencilDesc,
    D3D12DepthStencilOpDesc, D3D12PipelineStateStreamDesc, D3D12PipelineStateSubobjectType,
    D3D12RasterizerDesc, D3D12RenderTargetBlendDesc, D3D12RootConstants, D3D12RootDescriptor1,
    D3D12RootParameter1, D3D12RootParameter1Union, D3D12RootSignatureDesc1, D3D12RtFormatArray,
    D3D12ShaderBytecode, D3D12VersionedRootSignatureDesc, D3D12VersionedRootSignatureDescUnion,
    DxgiAdapterDesc, DxgiSampleDesc, Luid, D3D12_BACKGROUND_PROCESSING_MODE_ALLOWED,
    D3D12_BLEND_ONE, D3D12_BLEND_OP_ADD, D3D12_BLEND_ZERO, D3D12_COLOR_WRITE_ENABLE_ALL,
    D3D12_COMPARISON_FUNC_ALWAYS, D3D12_COMPARISON_FUNC_LESS_EQUAL,
    D3D12_CONSERVATIVE_RASTERIZATION_MODE_OFF, D3D12_CULL_MODE_BACK,
    D3D12_DEFAULT_STENCIL_READ_MASK, D3D12_DEFAULT_STENCIL_WRITE_MASK,
    D3D12_DEPTH_WRITE_MASK_ALL, D3D12_FILL_MODE_SOLID, D3D12_LOGIC_OP_NOOP,
    D3D12_MEASUREMENTS_ACTION_COMMIT_RESULTS, D3D12_MEASUREMENTS_ACTION_KEEP_ALL,
    D3D12_PIPELINE_STATE_FLAG_NONE, D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_BLEND,
    D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_DEPTH_STENCIL,
    D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_PRIMITIVE_TOPOLOGY,
    D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_PS, D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_RASTERIZER,
    D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_RENDER_TARGET_FORMATS,
    D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_ROOT_SIGNATURE,
    D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_SAMPLE_DESC, D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_VS,
    D3D12_PRIMITIVE_TOPOLOGY_TYPE_TRIANGLE, D3D12_ROOT_DESCRIPTOR_FLAG_DATA_VOLATILE,
    D3D12_ROOT_DESCRIPTOR_FLAG_NONE, D3D12_ROOT_PARAMETER_TYPE_32BIT_CONSTANTS,
    D3D12_ROOT_PARAMETER_TYPE_CBV, D3D12_ROOT_PARAMETER_TYPE_SRV, D3D12_ROOT_PARAMETER_TYPE_UAV,
    D3D12_ROOT_SIGNATURE_FLAG_NONE, D3D12_SHADER_VISIBILITY_ALL, D3D12_STENCIL_OP_KEEP,
    D3D_FEATURE_LEVEL_12_0, D3D_FEATURE_LEVEL_12_1, D3D_FEATURE_LEVEL_12_2,
    D3D_ROOT_SIGNATURE_VERSION_1_1, DXGI_FORMAT_R8G8B8A8_UNORM, E_FAIL, E_INVALIDARG,
    E_NOINTERFACE,
};
use mh_d3d12_raw::vtables::{
    ID3D12Device, ID3D12Device1, ID3D12Device2, ID3D12Device6, ID3D12PipelineLibrary,
    ID3D12PipelineLibrary1, ID3D12PipelineState, ID3D12RootSignature, ID3D12SDKConfiguration,
    ID3DBlob, IDXGIAdapter, IDXGIAdapter1, IDXGIFactory4,
};
use mh_d3d12_raw::{ComPtr, RealD3D12, RealDxgi};
use mh_dxil::null_vs_bytecode;
use windows_sys::Win32::Foundation::{CloseHandle, WAIT_OBJECT_0, WAIT_TIMEOUT};
use windows_sys::Win32::System::LibraryLoader::{GetModuleFileNameW, GetModuleHandleW};
use windows_sys::Win32::System::Threading::{CreateEventW, WaitForSingleObject};

use crate::bundle::LoadedBundle;
use crate::logic::{
    build_sidecar_dir_candidates, format_hex16, format_hex32, is_graphics_stage, json_escape,
    run_jobs_parallel, JobOutcome, JobStage, PlannedJob, SidecarDirKind, WarmerOptions,
};

const K_EMU_SPACE: u32 = 999;

// ---------------------------------------------------------------------------
// 8-byte-aligned D3D12 pipeline state subobject stream builder
// ---------------------------------------------------------------------------

#[repr(C)]
#[derive(Clone, Copy)]
struct SubObj<T: Copy> {
    typ: D3D12PipelineStateSubobjectType,
    inner: T,
}

/// Guaranteed 8-byte-aligned backing buffer for `D3D12_PIPELINE_STATE_STREAM_DESC`.
#[derive(Clone, Debug, Default)]
pub struct AlignedStreamBuf {
    words: Vec<u64>,
}

impl AlignedStreamBuf {
    pub fn new() -> Self {
        Self { words: Vec::new() }
    }

    pub fn from_bytes_aligned(bytes: &[u8]) -> Result<Self, String> {
        if !bytes.len().is_multiple_of(8) {
            return Err("gfx_state.bin length must be a multiple of 8".to_string());
        }
        let mut words = vec![0u64; bytes.len() / 8];
        if !bytes.is_empty() {
            // SAFETY: `words` is freshly allocated with exact byte length `bytes.len()`.
            unsafe {
                ptr::copy_nonoverlapping(
                    bytes.as_ptr(),
                    words.as_mut_ptr() as *mut u8,
                    bytes.len(),
                );
            }
        }
        Ok(Self { words })
    }

    pub fn append<T: Copy>(&mut self, typ: D3D12PipelineStateSubobjectType, value: T) {
        assert!(core::mem::align_of::<T>() <= 8);
        let obj = SubObj { typ, inner: value };
        let byte_len = size_of::<SubObj<T>>();
        let n_words = byte_len.div_ceil(8);
        let start = self.words.len();
        self.words.resize(start + n_words, 0);
        // SAFETY: `self.words` has `n_words * 8 >= byte_len` writable bytes starting at `start`.
        unsafe {
            ptr::copy_nonoverlapping(
                &obj as *const SubObj<T> as *const u8,
                self.words[start..].as_mut_ptr() as *mut u8,
                byte_len,
            );
        }
    }

    pub fn as_bytes(&self) -> &[u8] {
        // SAFETY: `u64` words are initialized and aligned; viewing as bytes is always valid.
        unsafe { core::slice::from_raw_parts(self.words.as_ptr() as *const u8, self.words.len() * 8) }
    }

    pub fn as_mut_stream_desc(&mut self) -> D3D12PipelineStateStreamDesc {
        D3D12PipelineStateStreamDesc {
            size_in_bytes: self.words.len() * 8,
            p_pipeline_state_subobject_stream: if self.words.is_empty() {
                ptr::null_mut()
            } else {
                self.words.as_mut_ptr() as *mut c_void
            },
        }
    }
}

pub fn default_rasterizer() -> D3D12RasterizerDesc {
    D3D12RasterizerDesc {
        fill_mode: D3D12_FILL_MODE_SOLID,
        cull_mode: D3D12_CULL_MODE_BACK,
        front_counter_clockwise: 0,
        depth_bias: 0,
        depth_bias_clamp: 0.0,
        slope_scaled_depth_bias: 0.0,
        depth_clip_enable: 1,
        multisample_enable: 0,
        antialiased_line_enable: 0,
        forced_sample_count: 0,
        conservative_raster: D3D12_CONSERVATIVE_RASTERIZATION_MODE_OFF,
    }
}

pub fn default_blend() -> D3D12BlendDesc {
    let mut rt = [D3D12RenderTargetBlendDesc {
        blend_enable: 0,
        logic_op_enable: 0,
        src_blend: D3D12_BLEND_ONE,
        dest_blend: D3D12_BLEND_ZERO,
        blend_op: D3D12_BLEND_OP_ADD,
        src_blend_alpha: D3D12_BLEND_ONE,
        dest_blend_alpha: D3D12_BLEND_ZERO,
        blend_op_alpha: D3D12_BLEND_OP_ADD,
        logic_op: D3D12_LOGIC_OP_NOOP,
        render_target_write_mask: 0,
    }; 8];
    rt[0].render_target_write_mask = D3D12_COLOR_WRITE_ENABLE_ALL;
    D3D12BlendDesc {
        alpha_to_coverage_enable: 0,
        independent_blend_enable: 0,
        render_target: rt,
    }
}

pub fn default_depth_stencil() -> D3D12DepthStencilDesc {
    let face = D3D12DepthStencilOpDesc {
        stencil_fail_op: D3D12_STENCIL_OP_KEEP,
        stencil_depth_fail_op: D3D12_STENCIL_OP_KEEP,
        stencil_pass_op: D3D12_STENCIL_OP_KEEP,
        stencil_func: D3D12_COMPARISON_FUNC_ALWAYS,
    };
    D3D12DepthStencilDesc {
        depth_enable: 1,
        depth_write_mask: D3D12_DEPTH_WRITE_MASK_ALL,
        depth_func: D3D12_COMPARISON_FUNC_LESS_EQUAL,
        stencil_enable: 0,
        stencil_read_mask: D3D12_DEFAULT_STENCIL_READ_MASK,
        stencil_write_mask: D3D12_DEFAULT_STENCIL_WRITE_MASK,
        front_face: face,
        back_face: face,
    }
}

pub fn default_rt_formats() -> D3D12RtFormatArray {
    let mut rt_formats = [0u32; 8];
    rt_formats[0] = DXGI_FORMAT_R8G8B8A8_UNORM;
    D3D12RtFormatArray {
        rt_formats,
        num_render_targets: 1,
    }
}

/// Builds a POD-only `gfx_state.bin` byte stream suitable for `GfxFast`/`GfxFallback` PSO caching.
pub fn build_default_gfx_state_bytes() -> Vec<u8> {
    let mut s = AlignedStreamBuf::new();
    s.append(D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_RASTERIZER, default_rasterizer());
    s.append(D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_BLEND, default_blend());
    s.append(
        D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_DEPTH_STENCIL,
        default_depth_stencil(),
    );
    s.append(
        D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_RENDER_TARGET_FORMATS,
        default_rt_formats(),
    );
    s.append(
        D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_SAMPLE_DESC,
        DxgiSampleDesc {
            count: 1,
            quality: 0,
        },
    );
    s.as_bytes().to_vec()
}

pub fn build_gfx_stream(
    rs: *mut ID3D12RootSignature,
    vs: &[u8],
    ps: Option<&[u8]>,
    minimal: bool,
) -> AlignedStreamBuf {
    let mut s = AlignedStreamBuf::new();
    s.append(
        D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_VS,
        D3D12ShaderBytecode {
            p_shader_bytecode: vs.as_ptr() as *const c_void,
            bytecode_length: vs.len(),
        },
    );
    if let Some(ps_bytes) = ps {
        if !ps_bytes.is_empty() {
            s.append(
                D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_PS,
                D3D12ShaderBytecode {
                    p_shader_bytecode: ps_bytes.as_ptr() as *const c_void,
                    bytecode_length: ps_bytes.len(),
                },
            );
        }
    }
    s.append(
        D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_ROOT_SIGNATURE,
        rs as *mut c_void,
    );
    s.append(
        D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_PRIMITIVE_TOPOLOGY,
        D3D12_PRIMITIVE_TOPOLOGY_TYPE_TRIANGLE,
    );
    if !minimal {
        s.append(D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_RASTERIZER, default_rasterizer());
        s.append(D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_BLEND, default_blend());
        s.append(
            D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_DEPTH_STENCIL,
            default_depth_stencil(),
        );
        s.append(
            D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_RENDER_TARGET_FORMATS,
            default_rt_formats(),
        );
        s.append(
            D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_SAMPLE_DESC,
            DxgiSampleDesc {
                count: 1,
                quality: 0,
            },
        );
    }
    s
}

/// Returns the embedded precompiled signed `vs_6_0` NullVs bytecode (1404 B).
pub fn null_vs_blob() -> Vec<u8> {
    null_vs_bytecode()
}

/// Creates a graphics PSO using the precompiled `NullVs` bytecode on `dev2`.
pub fn create_null_vs_pso(
    dev2: &ComPtr<ID3D12Device2>,
    rs: &ComPtr<ID3D12RootSignature>,
    ps: Option<&[u8]>,
) -> Result<ComPtr<ID3D12PipelineState>, i32> {
    let vs = null_vs_blob();
    let mut stream = build_gfx_stream(rs.as_ptr(), &vs, ps, false);
    let desc = stream.as_mut_stream_desc();
    let mut out: *mut c_void = ptr::null_mut();
    // SAFETY: `dev2`, `desc` (8-byte aligned), and embedded `null_vs_blob()` remain valid during the call.
    let hr = unsafe {
        ((*(*dev2.as_ptr()).vtbl).create_pipeline_state)(
            dev2.as_ptr(),
            &desc,
            &IID_ID3D12_PIPELINE_STATE,
            &mut out,
        )
    };
    if hr < 0 {
        return Err(hr);
    }
    // SAFETY: `CreatePipelineState` succeeded with `IID_ID3D12_PIPELINE_STATE`.
    unsafe { ComPtr::from_raw(out as *mut ID3D12PipelineState) }.ok_or(E_FAIL)
}

// ---------------------------------------------------------------------------
// Root signature serialization
// ---------------------------------------------------------------------------

fn make_cbv(reg: u32, space: u32) -> D3D12RootParameter1 {
    D3D12RootParameter1 {
        parameter_type: D3D12_ROOT_PARAMETER_TYPE_CBV,
        data: D3D12RootParameter1Union {
            descriptor: D3D12RootDescriptor1 {
                shader_register: reg,
                register_space: space,
                flags: D3D12_ROOT_DESCRIPTOR_FLAG_NONE,
            },
        },
        shader_visibility: D3D12_SHADER_VISIBILITY_ALL,
    }
}

fn make_root_constants(reg: u32, space: u32, num: u32) -> D3D12RootParameter1 {
    D3D12RootParameter1 {
        parameter_type: D3D12_ROOT_PARAMETER_TYPE_32BIT_CONSTANTS,
        data: D3D12RootParameter1Union {
            constants: D3D12RootConstants {
                shader_register: reg,
                register_space: space,
                num_32bit_values: num,
            },
        },
        shader_visibility: D3D12_SHADER_VISIBILITY_ALL,
    }
}

fn make_srv(reg: u32, space: u32, flags: u32) -> D3D12RootParameter1 {
    D3D12RootParameter1 {
        parameter_type: D3D12_ROOT_PARAMETER_TYPE_SRV,
        data: D3D12RootParameter1Union {
            descriptor: D3D12RootDescriptor1 {
                shader_register: reg,
                register_space: space,
                flags,
            },
        },
        shader_visibility: D3D12_SHADER_VISIBILITY_ALL,
    }
}

fn make_uav(reg: u32, space: u32) -> D3D12RootParameter1 {
    D3D12RootParameter1 {
        parameter_type: D3D12_ROOT_PARAMETER_TYPE_UAV,
        data: D3D12RootParameter1Union {
            descriptor: D3D12RootDescriptor1 {
                shader_register: reg,
                register_space: space,
                flags: D3D12_ROOT_DESCRIPTOR_FLAG_DATA_VOLATILE,
            },
        },
        shader_visibility: D3D12_SHADER_VISIBILITY_ALL,
    }
}

fn append_emu_params(params: &mut Vec<D3D12RootParameter1>) {
    params.push(make_uav(0, K_EMU_SPACE));
    params.push(make_srv(0, K_EMU_SPACE, D3D12_ROOT_DESCRIPTOR_FLAG_DATA_VOLATILE));
    params.push(make_srv(1, K_EMU_SPACE, D3D12_ROOT_DESCRIPTOR_FLAG_DATA_VOLATILE));
    params.push(make_root_constants(0, K_EMU_SPACE, 6));
}

fn make_sample_base_params() -> Vec<D3D12RootParameter1> {
    vec![
        make_cbv(0, 0),
        make_root_constants(1, 0, 2),
        make_srv(0, 0, D3D12_ROOT_DESCRIPTOR_FLAG_NONE),
        make_srv(1, 0, D3D12_ROOT_DESCRIPTOR_FLAG_NONE),
        make_srv(2, 0, D3D12_ROOT_DESCRIPTOR_FLAG_NONE),
        make_srv(3, 0, D3D12_ROOT_DESCRIPTOR_FLAG_NONE),
    ]
}

fn blob_bytes(blob: &ComPtr<ID3DBlob>) -> Vec<u8> {
    // SAFETY: `blob` is a valid live `ID3DBlob`.
    unsafe {
        let p = ((*(*blob.as_ptr()).vtbl).get_buffer_pointer)(blob.as_ptr()) as *const u8;
        let n = ((*(*blob.as_ptr()).vtbl).get_buffer_size)(blob.as_ptr());
        if p.is_null() || n == 0 {
            Vec::new()
        } else {
            core::slice::from_raw_parts(p, n).to_vec()
        }
    }
}

pub fn serialize_rs(
    d3d: &RealD3D12,
    params: &[D3D12RootParameter1],
    flags: u32,
) -> Result<Vec<u8>, String> {
    let serialize = d3d
        .serialize_versioned_root_signature
        .ok_or_else(|| "D3D12SerializeVersionedRootSignature unavailable".to_string())?;
    let desc = D3D12VersionedRootSignatureDesc {
        version: D3D_ROOT_SIGNATURE_VERSION_1_1,
        desc: D3D12VersionedRootSignatureDescUnion {
            desc_1_1: D3D12RootSignatureDesc1 {
                num_parameters: params.len() as u32,
                p_parameters: if params.is_empty() {
                    ptr::null()
                } else {
                    params.as_ptr()
                },
                num_static_samplers: 0,
                p_static_samplers: ptr::null(),
                flags,
            },
        },
    };
    let mut blob_raw: *mut ID3DBlob = ptr::null_mut();
    let mut err_raw: *mut ID3DBlob = ptr::null_mut();
    // SAFETY: `desc` and `params` remain live and valid during the synchronous call.
    let hr = unsafe {
        serialize(
            &desc as *const _ as *const c_void,
            &mut blob_raw,
            &mut err_raw,
        )
    };
    // SAFETY: `blob_raw`/`err_raw` are owning pointers returned by DX12 (or null).
    let blob = unsafe { ComPtr::from_raw(blob_raw) };
    // SAFETY: same as above.
    let err_blob = unsafe { ComPtr::from_raw(err_raw) };
    if hr < 0 || blob.is_none() {
        let mut msg = format!("D3D12SerializeVersionedRootSignature failed hr=0x{:08x}", hr as u32);
        if let Some(eb) = err_blob {
            let mut b = blob_bytes(&eb);
            while b.last() == Some(&0) {
                b.pop();
            }
            if !b.is_empty() {
                msg.push(' ');
                msg.push_str(&String::from_utf8_lossy(&b));
            }
        }
        return Err(msg);
    }
    let bytes = blob_bytes(blob.as_ref().unwrap());
    if bytes.is_empty() {
        return Err("serialized root signature blob is empty".to_string());
    }
    Ok(bytes)
}

pub fn serialize_minimal_rs(d3d: &RealD3D12) -> Result<Vec<u8>, String> {
    let mut params = Vec::with_capacity(4);
    append_emu_params(&mut params);
    serialize_rs(d3d, &params, D3D12_ROOT_SIGNATURE_FLAG_NONE)
}

pub fn create_root_signature(
    dev: &ComPtr<ID3D12Device>,
    blob: &[u8],
) -> Result<ComPtr<ID3D12RootSignature>, i32> {
    let mut out: *mut c_void = ptr::null_mut();
    // SAFETY: `dev` is live and `blob` remains valid for the duration of `CreateRootSignature`.
    let hr = unsafe {
        ((*(*dev.as_ptr()).vtbl).create_root_signature)(
            dev.as_ptr(),
            0,
            blob.as_ptr() as *const c_void,
            blob.len(),
            &IID_ID3D12_ROOT_SIGNATURE,
            &mut out,
        )
    };
    if hr < 0 {
        return Err(hr);
    }
    // SAFETY: `CreateRootSignature` succeeded with `IID_ID3D12_ROOT_SIGNATURE`.
    unsafe { ComPtr::from_raw(out as *mut ID3D12RootSignature) }.ok_or(E_FAIL)
}

fn sha256_hex_full(data: &[u8]) -> String {
    let d = mh_abi::sha256(data);
    let mut s = String::with_capacity(64);
    for b in d {
        s.push_str(&format!("{b:02x}"));
    }
    s
}

/// `--emit-sample-rs <dir>`: serializes the canonical MeshletRender root signature
/// and its `space 999` emu variants into `<dir>\rs\<hash16>.{orig,gfx,compute}.bin`.
pub fn emit_sample_root_signatures(dir: &Path) -> Result<String, String> {
    let d3d = RealD3D12::load(ptr::null_mut()).map_err(|e| e.to_string())?;
    let base = make_sample_base_params();
    let orig_blob = serialize_rs(&d3d, &base, D3D12_ROOT_SIGNATURE_FLAG_NONE)?;
    let mut variant = base;
    append_emu_params(&mut variant);
    let gfx_blob = serialize_rs(&d3d, &variant, D3D12_ROOT_SIGNATURE_FLAG_NONE)?;
    let comp_blob = serialize_rs(&d3d, &variant, D3D12_ROOT_SIGNATURE_FLAG_NONE)?;

    let hash64 = sha256_u64(&orig_blob);
    let hash16 = format_hex16(hash64);
    let hash_full = sha256_hex_full(&orig_blob);
    let rs_dir = dir.join("rs");
    fs::create_dir_all(&rs_dir).map_err(|e| format!("create rs dir failed: {e}"))?;
    let orig_path = rs_dir.join(format!("{hash16}.orig.bin"));
    let gfx_path = rs_dir.join(format!("{hash16}.gfx.bin"));
    let comp_path = rs_dir.join(format!("{hash16}.compute.bin"));
    fs::write(&orig_path, &orig_blob).map_err(|e| format!("write orig rs failed: {e}"))?;
    fs::write(&gfx_path, &gfx_blob).map_err(|e| format!("write gfx rs failed: {e}"))?;
    fs::write(&comp_path, &comp_blob).map_err(|e| format!("write compute rs failed: {e}"))?;

    Ok(format!(
        "{{\"event\":\"emit_sample_rs\",\"dir\":{},\"rs_dir\":{},\"root_sig_hash\":{},\"root_sig_hash16\":{},\"orig\":{},\"gfx\":{},\"compute\":{},\"orig_size\":{},\"gfx_size\":{},\"compute_size\":{}}}\n",
        json_escape(&dir.to_string_lossy()),
        json_escape(&rs_dir.to_string_lossy()),
        json_escape(&hash_full),
        json_escape(&hash16),
        json_escape(&orig_path.to_string_lossy()),
        json_escape(&gfx_path.to_string_lossy()),
        json_escape(&comp_path.to_string_lossy()),
        orig_blob.len(),
        gfx_blob.len(),
        comp_blob.len(),
    ))
}

// ---------------------------------------------------------------------------
// Device creation & runtime identity (`pso_cache_identity.h` parity)
// ---------------------------------------------------------------------------

fn core_module_fingerprint() -> Option<u64> {
    let name: Vec<u16> = "D3D12Core.dll\0".encode_utf16().collect();
    // SAFETY: `name` is NUL-terminated UTF-16.
    let mod_h = unsafe { GetModuleHandleW(name.as_ptr()) };
    if mod_h.is_null() {
        return None;
    }
    let mut cap = 1024usize;
    let mut path_w = Vec::new();
    while cap <= 32_768 {
        path_w.resize(cap, 0u16);
        // SAFETY: `mod_h` is valid and `path_w` has length `cap`.
        let n = unsafe { GetModuleFileNameW(mod_h, path_w.as_mut_ptr(), cap as u32) } as usize;
        if n == 0 {
            return None;
        }
        if n < cap - 1 || cap >= 32_768 {
            path_w.truncate(n);
            break;
        }
        cap *= 2;
    }
    if path_w.is_empty() {
        return None;
    }
    let path_str = String::from_utf16_lossy(&path_w);
    let md = fs::metadata(&path_str).ok()?;
    Some(fnv1a64_le16(md.file_size(), md.last_write_time()))
}

/// Queries `(adapter_luid, driver_version)` with exact `pso_cache_identity.h` parity.
pub fn query_pso_cache_identity(
    dev: &ComPtr<ID3D12Device>,
    dxgi: &RealDxgi,
) -> Result<(u64, u64, String), String> {
    let mut luid = Luid::default();
    // SAFETY: `dev` is live; MSVC x64 returns `LUID` via hidden out-pointer 2nd argument.
    unsafe {
        ((*(*dev.as_ptr()).vtbl).get_adapter_luid)(dev.as_ptr(), &mut luid);
    }
    let adapter_luid = luid.pack_u64();

    let mut factory_raw: *mut c_void = ptr::null_mut();
    let mut hr = if let Some(f2) = dxgi.create_factory2 {
        // SAFETY: `f2` resolved from System32\dxgi.dll; IID matches `IDXGIFactory4`.
        unsafe { f2(0, &IID_IDXGI_FACTORY4, &mut factory_raw) }
    } else {
        E_FAIL
    };
    if hr < 0 || factory_raw.is_null() {
        factory_raw = ptr::null_mut();
        if let Some(f1) = dxgi.create_factory1 {
            // SAFETY: `f1` resolved from System32\dxgi.dll; IID matches `IDXGIFactory4`.
            hr = unsafe { f1(&IID_IDXGI_FACTORY4, &mut factory_raw) };
        }
    }

    let mut umd_version: u64 = 0;
    let mut adapter_name = "unknown".to_string();
    if hr >= 0 && !factory_raw.is_null() {
        // SAFETY: factory creation succeeded with `IID_IDXGI_FACTORY4`.
        if let Some(factory) = unsafe { ComPtr::from_raw(factory_raw as *mut IDXGIFactory4) } {
            let mut adp_raw: *mut c_void = ptr::null_mut();
            // SAFETY: `factory` is valid; `Luid` is passed by value to `EnumAdapterByLuid`.
            let ahr = unsafe {
                ((*(*factory.as_ptr()).vtbl).enum_adapter_by_luid)(
                    factory.as_ptr(),
                    luid,
                    &IID_IDXGI_ADAPTER1,
                    &mut adp_raw,
                )
            };
            if ahr >= 0 && !adp_raw.is_null() {
                // SAFETY: `EnumAdapterByLuid` succeeded with `IID_IDXGI_ADAPTER1`.
                if let Some(adapter) = unsafe { ComPtr::from_raw(adp_raw as *mut IDXGIAdapter1) } {
                    let mut desc = DxgiAdapterDesc::default();
                    // SAFETY: `IDXGIAdapter1` inherits `IDXGIAdapter`; `desc` is writable.
                    let dhr = unsafe {
                        ((*(*adapter.as_ptr()).vtbl).base.get_desc)(
                            adapter.as_ptr() as *mut IDXGIAdapter,
                            &mut desc,
                        )
                    };
                    if dhr >= 0 {
                        let s = desc.description_string();
                        if !s.is_empty() {
                            adapter_name = s;
                        }
                    }

                    let mut umd: i64 = 0;
                    // SAFETY: `adapter` is valid and `umd` is writable.
                    let mut uhr = unsafe {
                        ((*(*adapter.as_ptr()).vtbl).base.check_interface_support)(
                            adapter.as_ptr() as *mut IDXGIAdapter,
                            &IID_ID3D11_DEVICE,
                            &mut umd,
                        )
                    };
                    if uhr < 0 {
                        umd = 0;
                        // SAFETY: fallback query for `IID_ID3D10_DEVICE`.
                        uhr = unsafe {
                            ((*(*adapter.as_ptr()).vtbl).base.check_interface_support)(
                                adapter.as_ptr() as *mut IDXGIAdapter,
                                &IID_ID3D10_DEVICE,
                                &mut umd,
                            )
                        };
                    }
                    if uhr >= 0 {
                        umd_version = umd as u64;
                    }
                }
            }
        }
    }

    let driver_version = match core_module_fingerprint() {
        Some(core_fnv) => mix_identity_with_core(umd_version, core_fnv),
        None => umd_version,
    };
    Ok((adapter_luid, driver_version, adapter_name))
}

pub fn create_hidden_device(
    d3d: &RealD3D12,
    sdk_version: u32,
    sdk_path: &str,
) -> Result<ComPtr<ID3D12Device>, String> {
    let create = d3d
        .create_device
        .ok_or_else(|| "D3D12CreateDevice unavailable (System32 d3d12.dll)".to_string())?;

    if sdk_version != 0 || !sdk_path.is_empty() {
        if let Some(get_iface) = d3d.get_interface {
            let mut cfg_raw: *mut c_void = ptr::null_mut();
            // SAFETY: `get_iface` resolved from System32\d3d12.dll; GUIDs match `ID3D12SDKConfiguration`.
            let hr = unsafe {
                get_iface(
                    &CLSID_D3D12_SDK_CONFIGURATION,
                    &IID_ID3D12_SDK_CONFIGURATION,
                    &mut cfg_raw,
                )
            };
            if hr >= 0 && !cfg_raw.is_null() {
                // SAFETY: `D3D12GetInterface` returned an owning `ID3D12SDKConfiguration`.
                if let Some(cfg) = unsafe { ComPtr::from_raw(cfg_raw as *mut ID3D12SDKConfiguration) }
                {
                    let p = if sdk_path.is_empty() {
                        ".\\D3D12\\\0".to_string()
                    } else {
                        format!("{sdk_path}\0")
                    };
                    // SAFETY: `cfg` is valid and `p` is NUL-terminated UTF-8/ASCII.
                    let _ = unsafe {
                        ((*(*cfg.as_ptr()).vtbl).set_sdk_version)(cfg.as_ptr(), sdk_version, p.as_ptr())
                    };
                }
            }
        }
    }

    let mut last_hr = E_FAIL;
    for fl in [
        D3D_FEATURE_LEVEL_12_2,
        D3D_FEATURE_LEVEL_12_1,
        D3D_FEATURE_LEVEL_12_0,
    ] {
        let mut raw: *mut c_void = ptr::null_mut();
        // SAFETY: `create` resolved from System32\d3d12.dll; IID matches `ID3D12Device`.
        let hr = unsafe { create(ptr::null_mut(), fl, &IID_ID3D12_DEVICE, &mut raw) };
        if hr >= 0 && !raw.is_null() {
            // SAFETY: `D3D12CreateDevice` succeeded and returned an owning `ID3D12Device`.
            if let Some(dev) = unsafe { ComPtr::from_raw(raw as *mut ID3D12Device) } {
                return Ok(dev);
            }
        }
        last_hr = hr;
    }
    Err(format!(
        "D3D12CreateDevice failed (tried 12_2/12_1/12_0), last hr=0x{:08x}",
        last_hr as u32
    ))
}

fn commit_driver_cache(dev6: Option<&ComPtr<ID3D12Device6>>, timeout_ms: i32) -> String {
    let Some(dev6) = dev6 else {
        return "unsupported".to_string();
    };
    // SAFETY: Creates an unnamed manual-reset initially non-signaled Win32 event.
    let done = unsafe { CreateEventW(ptr::null(), 1, 0, ptr::null()) };
    if done.is_null() {
        return "event_failed".to_string();
    }
    let mut further: i32 = 0;
    // SAFETY: `dev6` and `done` event handle are valid for the call.
    let hr = unsafe {
        ((*(*dev6.as_ptr()).vtbl).set_background_processing_mode)(
            dev6.as_ptr(),
            D3D12_BACKGROUND_PROCESSING_MODE_ALLOWED,
            D3D12_MEASUREMENTS_ACTION_COMMIT_RESULTS,
            done,
            &mut further,
        )
    };
    let status = if hr < 0 {
        "failed"
    } else {
        let ms = if timeout_ms < 0 { 0u32 } else { timeout_ms as u32 };
        // SAFETY: `done` is a valid event handle owned by this scope.
        let w = unsafe { WaitForSingleObject(done, ms) };
        if w == WAIT_OBJECT_0 {
            "ok"
        } else if w == WAIT_TIMEOUT {
            "timeout"
        } else {
            "wait_failed"
        }
    };
    // SAFETY: `done` is closed exactly once before returning.
    unsafe {
        CloseHandle(done);
    }
    status.to_string()
}

// ---------------------------------------------------------------------------
// Sidecars
// ---------------------------------------------------------------------------

fn index_shader_sidecars(dirs: &[String], suffixes: &[&str]) -> BTreeMap<u64, Vec<u8>> {
    let mut map = BTreeMap::new();
    for dir in dirs {
        let base = Path::new(dir);
        let Ok(rd) = fs::read_dir(base) else {
            continue;
        };
        let mut files: Vec<PathBuf> = rd
            .flatten()
            .filter_map(|e| {
                let ft = e.file_type().ok()?;
                if !ft.is_file() {
                    return None;
                }
                let lower = e.file_name().to_string_lossy().to_ascii_lowercase();
                if suffixes.iter().any(|suf| lower.ends_with(suf)) {
                    Some(e.path())
                } else {
                    None
                }
            })
            .collect();
        files.sort();
        for f in files {
            let Ok(bytes) = fs::read(&f) else {
                continue;
            };
            if bytes.is_empty() || bytes.len() > (64 << 20) {
                continue;
            }
            let h = sha256_u64(&bytes);
            if h != 0 {
                map.entry(h).or_insert(bytes);
            }
        }
    }
    map
}

fn index_ps_sidecars(dirs: &[String]) -> BTreeMap<u64, Vec<u8>> {
    index_shader_sidecars(dirs, &[".ps.dxil", ".ps.cso"])
}

/// Generates `meta_index.bin` (`MHMI` v1) as a sibling of `pipeline_lib.bin`
/// for O(1) Zero-Parse runtime lookup in `d3d12.dll`.
#[allow(clippy::too_many_arguments)]
pub fn write_meta_index_for_warm(
    pipeline_lib_path: &Path,
    adapter_luid: u64,
    driver_version: u64,
    table: &RegistryTable,
    artifacts: &[LoadedBundle],
    shader_dirs: &[String],
    ps_dirs: &[String],
) -> Result<(PathBuf, usize, usize, usize), String> {
    use mh_dxil::dxbc::shader_needs_native16;
    use mh_dxil::meta::{
        tier0_vs_meta, VARIANT_FLAG_AVAILABLE, VARIANT_FLAG_COMPACTED, VARIANT_FLAG_INDEX_R16,
        VARIANT_FLAG_PACKED_ATTR,
    };

    let ms_map = index_shader_sidecars(shader_dirs, &[".ms.dxil", ".ms.cso"]);
    let as_map = index_shader_sidecars(shader_dirs, &[".as.dxil", ".as.cso"]);
    let ps_map = index_ps_sidecars(ps_dirs);

    let mut builder = MetaIndexBuilder::new();
    for a in artifacts {
        if a.meta.layout_hash == 0 || a.dir.as_os_str().is_empty() {
            continue;
        }
        let Ok(gfx_state) = fs::read(a.dir.join("gfx_state.bin")) else {
            continue;
        };
        if gfx_state.is_empty() || !gfx_state.len().is_multiple_of(8) {
            continue;
        }
        let Some(ms_bytes) = ms_map.get(&a.meta.dxil_ms_hash) else {
            continue;
        };
        let ps_bytes: &[u8] = if a.meta.dxil_ps_hash != 0 {
            let Some(pb) = ps_map.get(&a.meta.dxil_ps_hash) else {
                continue;
            };
            pb.as_slice()
        } else {
            &[]
        };
        let as_bytes: &[u8] = if a.meta.dxil_as_hash != 0 {
            let Some(ab) = as_map.get(&a.meta.dxil_as_hash) else {
                continue;
            };
            ab.as_slice()
        } else {
            &[]
        };

        let ms_fast = fast_hash64(ms_bytes);
        let ps_fast = if ps_bytes.is_empty() {
            0
        } else {
            fast_hash64(ps_bytes)
        };
        let as_fast = if as_bytes.is_empty() {
            0
        } else {
            fast_hash64(as_bytes)
        };
        let gfx_state_fast = fast_hash64(&gfx_state);
        let stream_hash64 = compute_stream_fast_hash(
            as_fast,
            ms_fast,
            ps_fast,
            a.meta.root_sig_hash,
            gfx_state_fast,
            0,
        );
        let gfx_aux_hash = compute_gfx_aux_hash(&gfx_state, ps_bytes);

        let res = table.resolve(a.meta.layout_hash);
        if res.rejected {
            continue;
        }
        let mut flags = 0u16;
        let mut entry_index_size = 0u16;
        let mut entry_uvi_size = 0u16;
        let mut output_topology = 3u16;
        let mut mesh_group_id = a.meta.mesh_group_id;
        if let Some(e) = res.entry {
            flags |= mi_flags::HAS_REGISTRY_ENTRY;
            if res.use_fast_path {
                flags |= mi_flags::USE_FAST_PATH;
            }
            entry_index_size = e.geometry.index_size;
            entry_uvi_size = e.geometry.unique_vertex_index_size;
            output_topology = e.geometry.output_topology;
            mesh_group_id = e.identity.mesh_group_id;
        }
        if !as_bytes.is_empty() {
            flags |= mi_flags::HAS_AS;
        }
        if output_topology == 2 {
            flags |= mi_flags::IS_LINE;
        }
        if shader_needs_native16(ms_bytes) {
            flags |= mi_flags::MS_NEEDS_LOWER16;
        }
        if !ps_bytes.is_empty() && shader_needs_native16(ps_bytes) {
            flags |= mi_flags::PS_NEEDS_NATIVE16;
        }

        let fast_avail = (a.meta.fast.flags & VARIANT_FLAG_AVAILABLE) != 0
            && !a.fast_cs.is_empty()
            && !a.fast_vs.is_empty();
        let (fast_cs_blob_idx, fast_cs_crc32, fast_vs_blob_idx, fast_vs_crc32) = if fast_avail {
            flags |= mi_flags::FAST_AVAILABLE;
            if (a.meta.fast.flags & VARIANT_FLAG_COMPACTED) != 0 {
                flags |= mi_flags::FAST_COMPACTED;
            }
            if (a.meta.fast.flags & VARIANT_FLAG_INDEX_R16) != 0 {
                flags |= mi_flags::FAST_INDEX_R16;
            }
            let (ci, cc) = builder.intern_blob(&a.fast_cs).map_err(|e| e.0)?;
            let (vi, vc) = builder.intern_blob(&a.fast_vs).map_err(|e| e.0)?;
            (ci, cc, vi, vc)
        } else {
            (NO_BLOB, 0, NO_BLOB, 0)
        };

        let (as_cs_blob_idx, as_cs_crc32) = if !a.as_cs.is_empty() {
            builder.intern_blob(&a.as_cs).map_err(|e| e.0)?
        } else {
            (NO_BLOB, 0)
        };

        let fb_avail = (a.meta.fallback.flags & VARIANT_FLAG_AVAILABLE) != 0
            && !a.fallback_cs.is_empty()
            && !a.fallback_vs.is_empty();
        if fb_avail {
            flags |= mi_flags::FALLBACK_AVAILABLE;
        }
        if (a.meta.fallback.flags & VARIANT_FLAG_PACKED_ATTR) != 0 {
            flags |= mi_flags::FALLBACK_PACKED_ATTR;
        }

        let tier0_avail = tier0_vs_meta(&a.meta).is_some() && !a.tier0_vs.is_empty();
        let (tier0_vs_blob_idx, tier0_vs_crc32) = if tier0_avail {
            flags |= mi_flags::TIER0_AVAILABLE;
            builder.intern_blob(&a.tier0_vs).map_err(|e| e.0)?
        } else {
            (NO_BLOB, 0)
        };

        builder
            .push_entry(MetaIndexEntry {
                stream_hash64,
                ms_fast_hash: ms_fast,
                ps_fast_hash: ps_fast,
                as_fast_hash: as_fast,
                gfx_state_fast_hash: gfx_state_fast,
                root_sig_hash64: a.meta.root_sig_hash,
                ms_len: ms_bytes.len() as u32,
                ps_len: ps_bytes.len() as u32,
                as_len: as_bytes.len() as u32,
                gfx_state_len: gfx_state.len() as u32,
                layout_hash: a.meta.layout_hash,
                mesh_group_id,
                ms_hash64: a.meta.dxil_ms_hash,
                ps_hash64: a.meta.dxil_ps_hash,
                as_hash64: a.meta.dxil_as_hash,
                gfx_aux_hash,
                bundle_crc32: a.meta.bundle_crc32,
                entry_index_size,
                entry_uvi_size,
                output_topology,
                flags,
                fast_max_prims: a.meta.fast.max_prims,
                fast_max_groups: a.meta.fast.max_groups,
                fast_idx_region: a.meta.fast.idx_region,
                fb_max_prims: a.meta.fallback.max_prims,
                fb_max_groups: a.meta.fallback.max_groups,
                fb_idx_region: a.meta.fallback.idx_region,
                fast_cs_blob_idx,
                fast_vs_blob_idx,
                as_cs_blob_idx,
                fast_cs_crc32,
                fast_vs_crc32,
                as_cs_crc32,
                tier0_vs_blob_idx,
                tier0_vs_crc32,
                fb_max_verts: a.meta.fallback.max_verts,
                fb_vertex_bytes: a.meta.fallback.vertex_bytes,
                reserved_tail: 0,
            })
            .map_err(|e| e.0)?;
    }

    if builder.entry_count() == 0 {
        return Err("no indexable entries (missing shader sidecars or gfx_state.bin)".to_string());
    }
    let out_path = default_meta_index_path(pipeline_lib_path);
    let bytes = builder
        .save_file(&out_path, adapter_luid, driver_version, CONVERT_ABI_CURRENT)
        .map_err(|e| e.0)?;
    Ok((out_path, builder.entry_count(), builder.blob_count(), bytes))
}

fn load_rs_sidecar(dirs: &[String], hash16: &str, suffix: &str) -> Option<Vec<u8>> {
    let name = format!("{hash16}.{suffix}.bin");
    for dir in dirs {
        let p1 = Path::new(dir).join(&name);
        if let Ok(b) = fs::read(&p1) {
            if !b.is_empty() && b.len() <= (64 << 20) {
                return Some(b);
            }
        }
        let p2 = Path::new(dir).join("rs").join(&name);
        if let Ok(b) = fs::read(&p2) {
            if !b.is_empty() && b.len() <= (64 << 20) {
                return Some(b);
            }
        }
    }
    None
}

// ---------------------------------------------------------------------------
// Warm orchestration result & execution
// ---------------------------------------------------------------------------

#[derive(Clone, Debug)]
pub struct CachedPsoBlobResult {
    pub stage: u32,
    pub layout_hash: u64,
    pub bundle_crc32: u32,
    pub aux_hash: u64,
    pub blob: Vec<u8>,
}

#[derive(Clone, Debug, Default)]
pub struct D3DWarmResult {
    pub fatal: bool,
    pub fatal_error: String,
    pub adapter: String,
    pub commit_status: String,
    pub adapter_luid: u64,
    pub driver_version: u64,
    pub identity_ok: bool,
    pub identity_error: String,
    pub cached_blobs: Vec<CachedPsoBlobResult>,
    pub pso_cache_path: String,
    pub pso_cache_written: bool,
    pub pso_cache_entries: u32,
    pub pso_cache_error: String,
    pub pipeline_lib_path: String,
    pub pipeline_lib_written: bool,
    pub pipeline_lib_entries: u32,
    pub pipeline_lib_bytes: u64,
    pub pipeline_lib_error: String,
    pub outcomes: Vec<JobOutcome>,
    pub scheduler_time_ms: u64,
}

fn pso_stage_for_job(s: JobStage) -> PsoStage {
    match s {
        JobStage::CsFast => PsoStage::CsFast,
        JobStage::CsFallback => PsoStage::CsFallback,
        JobStage::VsFast => PsoStage::GfxFast,
        JobStage::VsFallback => PsoStage::GfxFallback,
        JobStage::AsCs => PsoStage::AsCs,
        JobStage::VsTier0 => PsoStage::GfxTier0,
    }
}

struct SendRsPtr(*mut ID3D12RootSignature);
// SAFETY: `ID3D12RootSignature` is immutable after creation and safe to read across threads.
unsafe impl Send for SendRsPtr {}
// SAFETY: `ID3D12RootSignature` is immutable after creation and safe to read across threads.
unsafe impl Sync for SendRsPtr {}

struct BundleRs {
    gfx: SendRsPtr,
    compute: SendRsPtr,
    gfx_source: &'static str,
    compute_source: &'static str,
}

fn get_cached_blob(pso: &ComPtr<ID3D12PipelineState>) -> Option<Vec<u8>> {
    let mut blob_raw: *mut ID3DBlob = ptr::null_mut();
    // SAFETY: `pso` is a valid live `ID3D12PipelineState`; slot 8 is `GetCachedBlob`.
    let hr = unsafe {
        ((*(*pso.as_ptr()).vtbl).get_cached_blob)(pso.as_ptr(), &mut blob_raw)
    };
    if hr < 0 {
        return None;
    }
    // SAFETY: `GetCachedBlob` returned an owning `ID3DBlob`.
    let blob = unsafe { ComPtr::from_raw(blob_raw) }?;
    let bytes = blob_bytes(&blob);
    (!bytes.is_empty()).then_some(bytes)
}

#[allow(clippy::too_many_arguments)]
pub fn run_d3d12_warm(
    opts: &WarmerOptions,
    registry_path: &str,
    log_dir: &str,
    cache_root: &str,
    exe_dir: &str,
    cwd: &str,
    jobs: &[PlannedJob],
    artifacts: &[LoadedBundle],
    threads: usize,
) -> D3DWarmResult {
    let mut res = D3DWarmResult {
        adapter: "unknown".to_string(),
        commit_status: "not_run".to_string(),
        ..D3DWarmResult::default()
    };

    let d3d = match RealD3D12::load(ptr::null_mut()) {
        Ok(d) => d,
        Err(e) => {
            res.fatal = true;
            res.fatal_error = e.to_string();
            return res;
        }
    };
    let dxgi = RealDxgi::load().ok();

    let dev = match create_hidden_device(&d3d, opts.sdk_version, &opts.sdk_path) {
        Ok(d) => d,
        Err(e) => {
            res.fatal = true;
            res.fatal_error = e;
            return res;
        }
    };
    // SAFETY: IIDs match `ID3D12Device1`, `ID3D12Device2`, and `ID3D12Device6`.
    let dev1 = unsafe { dev.query_interface::<ID3D12Device1>(&IID_ID3D12_DEVICE1) }.ok();
    // SAFETY: same.
    let dev2 = unsafe { dev.query_interface::<ID3D12Device2>(&IID_ID3D12_DEVICE2) }.ok();
    // SAFETY: same.
    let dev6 = unsafe { dev.query_interface::<ID3D12Device6>(&IID_ID3D12_DEVICE6) }.ok();

    if let Some(ref dx) = dxgi {
        match query_pso_cache_identity(&dev, dx) {
            Ok((luid, dv, name)) => {
                res.adapter_luid = luid;
                res.driver_version = dv;
                res.adapter = name;
                res.identity_ok = true;
            }
            Err(e) => {
                res.identity_ok = false;
                res.identity_error = e;
            }
        }
    } else {
        res.identity_ok = false;
        res.identity_error = "System32\\dxgi.dll unavailable".to_string();
    }

    if let Some(ref d6) = dev6 {
        let mut further: i32 = 0;
        // SAFETY: `d6` is valid; null event with `KEEP_ALL` enables background compilation.
        let _ = unsafe {
            ((*(*d6.as_ptr()).vtbl).set_background_processing_mode)(
                d6.as_ptr(),
                D3D12_BACKGROUND_PROCESSING_MODE_ALLOWED,
                D3D12_MEASUREMENTS_ACTION_KEEP_ALL,
                ptr::null_mut(),
                &mut further,
            )
        };
    }

    let pipe_lib: Option<ComPtr<ID3D12PipelineLibrary1>> = if res.identity_ok {
        if let Some(ref d1) = dev1 {
            let mut pl_raw: *mut c_void = ptr::null_mut();
            // SAFETY: null/0 creates an empty pipeline library.
            let lhr = unsafe {
                ((*(*d1.as_ptr()).vtbl).create_pipeline_library)(
                    d1.as_ptr(),
                    ptr::null(),
                    0,
                    &IID_ID3D12_PIPELINE_LIBRARY1,
                    &mut pl_raw,
                )
            };
            if lhr >= 0 {
                // SAFETY: `CreatePipelineLibrary` returned an owning `ID3D12PipelineLibrary1`.
                unsafe { ComPtr::from_raw(pl_raw as *mut ID3D12PipelineLibrary1) }
            } else {
                res.pipeline_lib_error =
                    format!("create_pipeline_library_failed_0x{}", format_hex32(lhr as u32));
                None
            }
        } else {
            res.pipeline_lib_error = "no_id3d12device1".to_string();
            None
        }
    } else {
        None
    };

    // Minimal root signature (4 emu params in space 999, root constants b0[6]).
    let minimal_blob = match serialize_minimal_rs(&d3d) {
        Ok(b) => b,
        Err(e) => {
            res.fatal = true;
            res.fatal_error = format!("minimal root signature: {e}");
            return res;
        }
    };
    let minimal_rs = match create_root_signature(&dev, &minimal_blob) {
        Ok(r) => r,
        Err(hr) => {
            res.fatal = true;
            res.fatal_error = format!("CreateRootSignature(minimal) failed hr=0x{:08x}", hr as u32);
            return res;
        }
    };
    let minimal_rs_ptr = minimal_rs.as_ptr();
    let mut created_rs: Vec<ComPtr<ID3D12RootSignature>> = vec![minimal_rs];

    let explicit_rs = if opts.rs_dir.is_empty() {
        Vec::new()
    } else {
        vec![opts.rs_dir.clone()]
    };
    let rs_dirs = build_sidecar_dir_candidates(
        SidecarDirKind::RootSignature,
        &explicit_rs,
        registry_path,
        cache_root,
        log_dir,
        exe_dir,
        cwd,
    );

    let mut bundle_rs = Vec::with_capacity(artifacts.len());
    for a in artifacts {
        let mut brs = BundleRs {
            gfx: SendRsPtr(minimal_rs_ptr),
            compute: SendRsPtr(minimal_rs_ptr),
            gfx_source: "minimal",
            compute_source: "minimal",
        };
        if a.meta.root_sig_hash != 0 {
            let h16 = format_hex16(a.meta.root_sig_hash);
            if let Some(blob) = load_rs_sidecar(&rs_dirs, &h16, "compute") {
                if let Ok(rs) = create_root_signature(&dev, &blob) {
                    brs.compute = SendRsPtr(rs.as_ptr());
                    brs.compute_source = "sidecar";
                    created_rs.push(rs);
                }
            }
            if let Some(blob) = load_rs_sidecar(&rs_dirs, &h16, "gfx") {
                if let Ok(rs) = create_root_signature(&dev, &blob) {
                    brs.gfx = SendRsPtr(rs.as_ptr());
                    brs.gfx_source = "sidecar";
                    created_rs.push(rs);
                }
            }
        }
        bundle_rs.push(brs);
    }

    let mut explicit_ps = Vec::new();
    if !opts.ps_dir.is_empty() {
        explicit_ps.push(opts.ps_dir.clone());
    }
    if !opts.shaders_dir.is_empty() {
        explicit_ps.push(opts.shaders_dir.clone());
    }
    let ps_dirs = build_sidecar_dir_candidates(
        SidecarDirKind::Shaders,
        &explicit_ps,
        registry_path,
        cache_root,
        log_dir,
        exe_dir,
        cwd,
    );
    let ps_map = index_ps_sidecars(&ps_dirs);

    let created_psos: Arc<Mutex<Vec<ComPtr<ID3D12PipelineState>>>> =
        Arc::new(Mutex::new(Vec::new()));
    let cached_blobs: Arc<Mutex<Vec<CachedPsoBlobResult>>> = Arc::new(Mutex::new(Vec::new()));
    let pipe_lib_state: Arc<Mutex<(Option<ComPtr<ID3D12PipelineLibrary1>>, u32)>> =
        Arc::new(Mutex::new((pipe_lib, 0)));

    let collect_blob = |pso: &ComPtr<ID3D12PipelineState>,
                        stage: PsoStage,
                        layout_hash: u64,
                        bundle_crc32: u32,
                        aux_hash: u64| {
        if let Ok(mut guard) = pipe_lib_state.lock() {
            if let Some(ref pl) = guard.0 {
                let key = make_pipeline_key(layout_hash, stage as u32, bundle_crc32, aux_hash);
                let key_w: Vec<u16> = key.encode_utf16().chain(Some(0)).collect();
                // SAFETY: `pl` is locked exclusively, `key_w` is NUL-terminated UTF-16, and `pso` is valid.
                let shr = unsafe {
                    ((*(*pl.as_ptr()).vtbl).base.store_pipeline)(
                        pl.as_ptr() as *mut ID3D12PipelineLibrary,
                        key_w.as_ptr(),
                        pso.as_ptr() as *mut c_void,
                    )
                };
                if shr >= 0 {
                    guard.1 += 1;
                }
            }
        }
        if let Some(blob) = get_cached_blob(pso) {
            if let Ok(mut cb) = cached_blobs.lock() {
                cb.push(CachedPsoBlobResult {
                    stage: stage as u32,
                    layout_hash,
                    bundle_crc32,
                    aux_hash,
                    blob,
                });
            }
        }
    };

    let dev_ref = &dev;
    let dev2_ref = dev2.as_ref();
    let (outcomes, scheduler_ms) = run_jobs_parallel(jobs, threads, |job| {
        let mut o = JobOutcome::default();
        if job.bundle_index >= artifacts.len() {
            o.hresult = E_INVALIDARG;
            o.reason = "bad_bundle_index".to_string();
            return o;
        }
        let a = &artifacts[job.bundle_index];
        let brs = &bundle_rs[job.bundle_index];
        let bytecode: &[u8] = match job.stage {
            JobStage::CsFast => &a.fast_cs,
            JobStage::CsFallback => &a.fallback_cs,
            JobStage::VsFast => &a.fast_vs,
            JobStage::VsFallback => &a.fallback_vs,
            JobStage::AsCs => &a.as_cs,
            JobStage::VsTier0 => &a.tier0_vs,
        };
        if bytecode.is_empty() {
            o.hresult = E_INVALIDARG;
            o.reason = "missing_artifact".to_string();
            return o;
        }

        if is_graphics_stage(job.stage) {
            o.root_sig_source = brs.gfx_source.to_string();
            let ps_bytes = if a.meta.dxil_ps_hash != 0 {
                ps_map.get(&a.meta.dxil_ps_hash).map(|v| {
                    o.ps_source = "sidecar".to_string();
                    v.as_slice()
                })
            } else {
                None
            };
            let Some(d2) = dev2_ref else {
                o.hresult = E_NOINTERFACE;
                o.reason = "no_id3d12device2".to_string();
                return o;
            };

            let mut pso: Option<ComPtr<ID3D12PipelineState>> = None;
            let mut used_exact_gfx_state = false;
            let mut gfx_aux_hash = 0u64;

            if !a.dir.as_os_str().is_empty() {
                let ps_ready = a.meta.dxil_ps_hash == 0 || ps_bytes.is_some();
                if ps_ready {
                    let state_path = a.dir.join("gfx_state.bin");
                    if let Ok(gfx_state) = fs::read(&state_path) {
                        if !gfx_state.is_empty() {
                            if let Ok(mut stream) =
                                AlignedStreamBuf::from_bytes_aligned(&gfx_state)
                            {
                                stream.append(
                                    D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_ROOT_SIGNATURE,
                                    brs.gfx.0 as *mut c_void,
                                );
                                if let Some(pb) = ps_bytes {
                                    stream.append(
                                        D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_PS,
                                        D3D12ShaderBytecode {
                                            p_shader_bytecode: pb.as_ptr() as *const c_void,
                                            bytecode_length: pb.len(),
                                        },
                                    );
                                }
                                stream.append(
                                    D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_VS,
                                    D3D12ShaderBytecode {
                                        p_shader_bytecode: bytecode.as_ptr() as *const c_void,
                                        bytecode_length: bytecode.len(),
                                    },
                                );
                                stream.append(
                                    D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_PRIMITIVE_TOPOLOGY,
                                    D3D12_PRIMITIVE_TOPOLOGY_TYPE_TRIANGLE,
                                );
                                let desc = stream.as_mut_stream_desc();
                                let mut out: *mut c_void = ptr::null_mut();
                                // SAFETY: `d2`, aligned `stream`, `brs.gfx`, `ps_bytes`, and `bytecode` are live.
                                let ehr = unsafe {
                                    ((*(*d2.as_ptr()).vtbl).create_pipeline_state)(
                                        d2.as_ptr(),
                                        &desc,
                                        &IID_ID3D12_PIPELINE_STATE,
                                        &mut out,
                                    )
                                };
                                if ehr >= 0 {
                                    // SAFETY: `CreatePipelineState` succeeded with `IID_ID3D12_PIPELINE_STATE`.
                                    if let Some(p) = unsafe {
                                        ComPtr::from_raw(out as *mut ID3D12PipelineState)
                                    } {
                                        pso = Some(p);
                                        used_exact_gfx_state = true;
                                        gfx_aux_hash = compute_gfx_aux_hash(
                                            &gfx_state,
                                            ps_bytes.unwrap_or(&[]),
                                        );
                                        o.ok = true;
                                        o.hresult = 0;
                                        o.reason = "ok_gfx_state".to_string();
                                    }
                                }
                            }
                        }
                    }
                }
            }

            if !used_exact_gfx_state {
                let mut stream = build_gfx_stream(brs.gfx.0, bytecode, ps_bytes, false);
                let desc = stream.as_mut_stream_desc();
                let mut out: *mut c_void = ptr::null_mut();
                // SAFETY: `d2`, aligned `stream`, `brs.gfx`, `ps_bytes`, and `bytecode` are live.
                let hr = unsafe {
                    ((*(*d2.as_ptr()).vtbl).create_pipeline_state)(
                        d2.as_ptr(),
                        &desc,
                        &IID_ID3D12_PIPELINE_STATE,
                        &mut out,
                    )
                };
                if hr >= 0 {
                    // SAFETY: `CreatePipelineState` succeeded with `IID_ID3D12_PIPELINE_STATE`.
                    pso = unsafe { ComPtr::from_raw(out as *mut ID3D12PipelineState) };
                    if pso.is_some() {
                        o.ok = true;
                        o.hresult = 0;
                        o.reason = "ok".to_string();
                    }
                } else if hr == E_INVALIDARG {
                    let mut min_stream = build_gfx_stream(brs.gfx.0, bytecode, None, true);
                    let mdesc = min_stream.as_mut_stream_desc();
                    let mut mout: *mut c_void = ptr::null_mut();
                    // SAFETY: `d2`, aligned `min_stream`, `brs.gfx`, and `bytecode` are live.
                    let mhr = unsafe {
                        ((*(*d2.as_ptr()).vtbl).create_pipeline_state)(
                            d2.as_ptr(),
                            &mdesc,
                            &IID_ID3D12_PIPELINE_STATE,
                            &mut mout,
                        )
                    };
                    o.minimal_retry = true;
                    o.ps_source = "none".to_string();
                    if mhr >= 0 {
                        // SAFETY: `CreatePipelineState` succeeded with `IID_ID3D12_PIPELINE_STATE`.
                        pso = unsafe { ComPtr::from_raw(mout as *mut ID3D12PipelineState) };
                        if pso.is_some() {
                            o.ok = true;
                            o.hresult = 0;
                            o.reason = "ok_minimal_stream".to_string();
                        }
                    } else {
                        o.ok = false;
                        o.hresult = mhr;
                        o.reason = "create_gfx_pso_failed_minimal_retry".to_string();
                    }
                } else {
                    o.ok = false;
                    o.hresult = hr;
                    o.reason = "create_gfx_pso_failed".to_string();
                }
            }

            if o.ok {
                if let Some(p) = pso {
                    if used_exact_gfx_state {
                        collect_blob(
                            &p,
                            pso_stage_for_job(job.stage),
                            job.layout_hash,
                            a.meta.bundle_crc32,
                            gfx_aux_hash,
                        );
                    }
                    if let Ok(mut guard) = created_psos.lock() {
                        guard.push(p);
                    }
                }
            }
            return o;
        }

        // Compute PSO (`CsFast`, `CsFallback`, `AsCs`).
        o.root_sig_source = brs.compute_source.to_string();
        let desc = D3D12ComputePipelineStateDesc {
            p_root_signature: brs.compute.0 as *mut c_void,
            cs: D3D12ShaderBytecode {
                p_shader_bytecode: bytecode.as_ptr() as *const c_void,
                bytecode_length: bytecode.len(),
            },
            node_mask: 0,
            cached_pso: D3D12CachedPipelineState {
                p_cached_blob: ptr::null(),
                cached_blob_size_in_bytes: 0,
            },
            flags: D3D12_PIPELINE_STATE_FLAG_NONE,
        };
        let mut out: *mut c_void = ptr::null_mut();
        // SAFETY: `dev_ref` and `desc` (including `brs.compute` and `bytecode`) remain live.
        let hr = unsafe {
            ((*(*dev_ref.as_ptr()).vtbl).create_compute_pipeline_state)(
                dev_ref.as_ptr(),
                &desc as *const _ as *const c_void,
                &IID_ID3D12_PIPELINE_STATE,
                &mut out,
            )
        };
        if hr >= 0 {
            // SAFETY: `CreateComputePipelineState` succeeded with `IID_ID3D12_PIPELINE_STATE`.
            if let Some(p) = unsafe { ComPtr::from_raw(out as *mut ID3D12PipelineState) } {
                o.ok = true;
                o.hresult = 0;
                o.reason = "ok".to_string();
                collect_blob(
                    &p,
                    pso_stage_for_job(job.stage),
                    job.layout_hash,
                    a.meta.bundle_crc32,
                    0,
                );
                if let Ok(mut guard) = created_psos.lock() {
                    guard.push(p);
                }
            } else {
                o.hresult = E_FAIL;
                o.reason = "create_compute_pso_failed".to_string();
            }
        } else {
            o.hresult = hr;
            o.reason = "create_compute_pso_failed".to_string();
        }
        o
    });

    res.outcomes = outcomes;
    res.scheduler_time_ms = scheduler_ms;
    res.commit_status = commit_driver_cache(dev6.as_ref(), opts.commit_timeout_ms);

    // Persist `pso_cache.bin` v2 atomically (merging matching identity entries).
    let pso_cache_path = if opts.pso_cache.is_empty() {
        default_pso_cache_path(cache_root)
    } else {
        opts.pso_cache.clone()
    };
    res.pso_cache_path = pso_cache_path.clone();
    let mut blobs = cached_blobs
        .lock()
        .map(|mut g| core::mem::take(&mut *g))
        .unwrap_or_default();

    if !res.identity_ok {
        res.pso_cache_error = if res.identity_error.is_empty() {
            "identity_unavailable".to_string()
        } else {
            res.identity_error.clone()
        };
    } else if !blobs.is_empty() {
        blobs.sort_by_key(|a| (a.layout_hash, a.stage, a.bundle_crc32, a.aux_hash));
        let incoming_ls: BTreeSet<(u64, u32)> = blobs
            .iter()
            .filter(|b| is_valid_stage(b.stage))
            .map(|b| (b.layout_hash, b.stage))
            .collect();
        let mut by_key: BTreeMap<(u64, u32, u32, u64), PsoCacheEntry> = BTreeMap::new();
        if let Ok(existing) = PsoCacheFile::load_file(Path::new(&pso_cache_path)) {
            if existing.adapter_luid == res.adapter_luid
                && existing.driver_version == res.driver_version
            {
                for e in existing.entries {
                    let st = e.stage as u32;
                    if incoming_ls.contains(&(e.layout_hash, st)) {
                        continue;
                    }
                    by_key.insert((e.layout_hash, st, e.bundle_crc32, e.aux_hash), e);
                }
            }
        }
        for cb in &blobs {
            let Some(stage) = PsoStage::from_u32(cb.stage) else {
                continue;
            };
            by_key.insert(
                (cb.layout_hash, cb.stage, cb.bundle_crc32, cb.aux_hash),
                PsoCacheEntry {
                    layout_hash: cb.layout_hash,
                    bundle_crc32: cb.bundle_crc32,
                    stage,
                    aux_hash: cb.aux_hash,
                    blob: cb.blob.clone(),
                },
            );
        }
        let merged: Vec<PsoCacheEntry> = by_key.into_values().collect();
        let entry_count = merged.len() as u32;
        match PsoCacheFile::save_file(
            Path::new(&pso_cache_path),
            res.adapter_luid,
            res.driver_version,
            merged,
        ) {
            Ok(()) => {
                res.pso_cache_written = true;
                res.pso_cache_entries = entry_count;
            }
            Err(e) => {
                res.pso_cache_error = e.0;
            }
        }
    }
    res.cached_blobs = blobs;

    // Persist `pipeline_lib.bin` MHPL v1 atomically.
    let pipe_lib_path = if opts.pipeline_lib.is_empty() {
        default_pipeline_lib_path(Path::new(cache_root))
    } else {
        PathBuf::from(&opts.pipeline_lib)
    };
    res.pipeline_lib_path = pipe_lib_path.to_string_lossy().into_owned();
    let (pl_opt, pl_stored) = pipe_lib_state
        .lock()
        .map(|mut g| (g.0.take(), g.1))
        .unwrap_or((None, 0));
    if res.identity_ok && pl_stored > 0 {
        if let Some(ref pl) = pl_opt {
            // SAFETY: `pl` is a valid live `ID3D12PipelineLibrary1`.
            let sz = unsafe {
                ((*(*pl.as_ptr()).vtbl).base.get_serialized_size)(
                    pl.as_ptr() as *mut ID3D12PipelineLibrary,
                )
            };
            if sz == 0 {
                res.pipeline_lib_error = "serialized_size_zero".to_string();
            } else if sz as u64 > mh_abi::pipeline_lib::MAX_BLOB_BYTES {
                res.pipeline_lib_error = "serialized_size_too_large".to_string();
            } else {
                let mut lib_blob = vec![0u8; sz];
                // SAFETY: `lib_blob` has exact capacity `sz` returned by `GetSerializedSize`.
                let shr = unsafe {
                    ((*(*pl.as_ptr()).vtbl).base.serialize)(
                        pl.as_ptr() as *mut ID3D12PipelineLibrary,
                        lib_blob.as_mut_ptr() as *mut c_void,
                        sz,
                    )
                };
                if shr >= 0 {
                    match PipelineLibFile::save_file(
                        &pipe_lib_path,
                        res.adapter_luid,
                        res.driver_version,
                        CONVERT_ABI_CURRENT,
                        pl_stored,
                        &lib_blob,
                    ) {
                        Ok(()) => {
                            res.pipeline_lib_written = true;
                            res.pipeline_lib_entries = pl_stored;
                            res.pipeline_lib_bytes = lib_blob.len() as u64;
                        }
                        Err(e) => {
                            res.pipeline_lib_error = e.0;
                        }
                    }
                } else {
                    res.pipeline_lib_error =
                        format!("serialize_failed_0x{}", format_hex32(shr as u32));
                }
            }
        }
    }

    // Strict COM teardown order: pipe_lib -> PSOs -> root signatures -> device.
    drop(pl_opt);
    drop(pipe_lib_state);
    if let Ok(mut guard) = created_psos.lock() {
        guard.clear();
    }
    drop(created_psos);
    created_rs.clear();
    drop(dev6);
    drop(dev2);
    drop(dev1);
    drop(dev);
    res
}
