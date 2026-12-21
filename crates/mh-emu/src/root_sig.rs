//! Root signature rewriting (`space 999` aux params), canonicalization, and
//! deduplication per `(device, original_hash64)`.
//!
//! Mirrors `refs/mesh-hybrid-cpp/src/proxy/emu.cpp:1457-1848`.

use core::ffi::c_void;
use core::ptr;
use std::collections::HashMap;
use std::sync::{Arc, Mutex, OnceLock, RwLock};

use mh_abi::sha256_u64;
use mh_d3d12_raw::guids::{IID_ID3D12_ROOT_SIGNATURE, IID_ID3D12_VERSIONED_ROOT_SIGNATURE_DESERIALIZER};
use mh_d3d12_raw::loader::{
    PfnD3D12CreateVersionedRootSignatureDeserializer, PfnD3D12SerializeVersionedRootSignature,
};
use mh_d3d12_raw::types::{
    D3D12DescriptorRange1, D3D12RootConstants, D3D12RootDescriptor1, D3D12RootParameter1,
    D3D12RootParameter1Union, D3D12RootSignatureDesc1, D3D12StaticSamplerDesc,
    D3D12VersionedRootSignatureDesc, D3D12VersionedRootSignatureDescUnion,
    D3D12_ROOT_DESCRIPTOR_FLAG_DATA_VOLATILE, D3D12_ROOT_PARAMETER_TYPE_32BIT_CONSTANTS,
    D3D12_ROOT_PARAMETER_TYPE_DESCRIPTOR_TABLE, D3D12_ROOT_PARAMETER_TYPE_SRV,
    D3D12_ROOT_PARAMETER_TYPE_UAV, D3D12_ROOT_SIGNATURE_FLAG_CBV_SRV_UAV_HEAP_DIRECTLY_INDEXED,
    D3D12_ROOT_SIGNATURE_FLAG_DENY_HULL_SHADER_ROOT_ACCESS,
    D3D12_ROOT_SIGNATURE_FLAG_DENY_VERTEX_SHADER_ROOT_ACCESS,
    D3D12_ROOT_SIGNATURE_FLAG_LOCAL_ROOT_SIGNATURE,
    D3D12_ROOT_SIGNATURE_FLAG_SAMPLER_HEAP_DIRECTLY_INDEXED, D3D12_SHADER_VISIBILITY_ALL,
    D3D12_SHADER_VISIBILITY_AMPLIFICATION, D3D12_SHADER_VISIBILITY_HULL,
    D3D12_SHADER_VISIBILITY_MESH, D3D12_SHADER_VISIBILITY_VERTEX,
    D3D_ROOT_SIGNATURE_VERSION_1_1,
};
use mh_d3d12_raw::vtables::{
    ID3D12Device, ID3D12RootSignature, ID3D12VersionedRootSignatureDeserializer, ID3DBlob,
};
use mh_d3d12_raw::ComPtr;

use crate::cache::{get_pso_cache_state, queue_rs_sidecar};
use crate::engine::EmuDeviceOps;
use crate::logic::RootParamSigInfo;
use crate::EMU_SCRATCH_SPACE;

const PLACEHOLDER_SPACE: u32 = 10_000;
const EMU_OFF_DWORDS: u32 = 6;

#[derive(Clone, Copy, Debug, Default)]
pub struct RsParamLayout {
    pub typ: u32,
    pub shader_register: u32,
    pub space: u32,
    pub num_dwords: u32,
}

#[derive(Clone, Debug, Default)]
pub struct RootSigRewrite {
    pub rewrite_gfx: bool,
    pub gfx_blob: Vec<u8>,
    pub compute_blob: Vec<u8>,
    pub num_params: u32,
    pub node_mask: u32,
    pub emu_uav: i32,
    pub emu_srv: i32,
    pub emu_args: i32,
    pub emu_off: i32,
    pub params: Vec<RsParamLayout>,
}

pub struct RsEmuInfo {
    pub original_hash64: u64,
    pub original_blob: Vec<u8>,
    pub node_mask: u32,
    pub num_params: u32,
    pub emu_uav: i32,
    pub emu_srv: i32,
    pub emu_args: i32,
    pub emu_off: i32,
    pub params: Arc<[RsParamLayout]>,
    pub param_sig_info: Arc<[RootParamSigInfo]>,
    pub mesh: bool,
    pub variants_built: bool,
    pub gfx_variant_rs: Option<ComPtr<ID3D12RootSignature>>,
    pub compute_rs: Option<ComPtr<ID3D12RootSignature>>,
}

// SAFETY: Always accessed behind `Mutex<RsEmuInfo>`.
unsafe impl Send for RsEmuInfo {}
// SAFETY: Always accessed behind `Mutex<RsEmuInfo>`.
unsafe impl Sync for RsEmuInfo {}

#[derive(Clone, Copy, Default)]
struct RootSigApi {
    serialize_vrs: Option<PfnD3D12SerializeVersionedRootSignature>,
    create_deser: Option<PfnD3D12CreateVersionedRootSignatureDeserializer>,
}

fn api_cell() -> &'static RwLock<RootSigApi> {
    static API: OnceLock<RwLock<RootSigApi>> = OnceLock::new();
    API.get_or_init(|| RwLock::new(RootSigApi::default()))
}

type RsMap = RwLock<HashMap<usize, &'static Mutex<RsEmuInfo>>>;

fn rs_map() -> &'static RsMap {
    static M: OnceLock<&'static RsMap> = OnceLock::new();
    M.get_or_init(|| Box::leak(Box::new(RwLock::new(HashMap::new()))))
}

pub fn set_root_sig_api(
    serialize_vrs: Option<PfnD3D12SerializeVersionedRootSignature>,
    create_deser: Option<PfnD3D12CreateVersionedRootSignatureDeserializer>,
) {
    if let Ok(mut g) = api_cell().write() {
        g.serialize_vrs = serialize_vrs;
        g.create_deser = create_deser;
    }
}

fn get_api() -> RootSigApi {
    api_cell().read().map(|g| *g).unwrap_or_default()
}

fn blob_to_vec(blob: &ComPtr<ID3DBlob>) -> Vec<u8> {
    // SAFETY: `blob` is a live `ID3DBlob`.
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

fn serialize_desc1(
    serialize: PfnD3D12SerializeVersionedRootSignature,
    desc1: &D3D12RootSignatureDesc1,
) -> Option<Vec<u8>> {
    let vd = D3D12VersionedRootSignatureDesc {
        version: D3D_ROOT_SIGNATURE_VERSION_1_1,
        desc: D3D12VersionedRootSignatureDescUnion { desc_1_1: *desc1 },
    };
    let mut out_raw: *mut ID3DBlob = ptr::null_mut();
    let mut err_raw: *mut ID3DBlob = ptr::null_mut();
    // SAFETY: `vd` and its referenced slices live for the synchronous call.
    let hr = unsafe {
        serialize(
            &vd as *const _ as *const c_void,
            &mut out_raw,
            &mut err_raw,
        )
    };
    // SAFETY: Owning blob pointers returned by DX12 runtime (or null).
    let out_blob = unsafe { ComPtr::from_raw(out_raw) };
    // SAFETY: Same as above.
    let _err_blob = unsafe { ComPtr::from_raw(err_raw) };
    if hr < 0 {
        return None;
    }
    let bytes = blob_to_vec(out_blob.as_ref()?);
    if bytes.is_empty() {
        None
    } else {
        Some(bytes)
    }
}

fn root_cost(p: &D3D12RootParameter1) -> u32 {
    match p.parameter_type {
        D3D12_ROOT_PARAMETER_TYPE_DESCRIPTOR_TABLE => 1,
        // SAFETY: `parameter_type` matches `constants` union member.
        D3D12_ROOT_PARAMETER_TYPE_32BIT_CONSTANTS => unsafe { p.data.constants.num_32bit_values },
        _ => 2,
    }
}

fn remap_vis(v: u32) -> u32 {
    if v == D3D12_SHADER_VISIBILITY_MESH {
        D3D12_SHADER_VISIBILITY_VERTEX
    } else if v == D3D12_SHADER_VISIBILITY_AMPLIFICATION {
        D3D12_SHADER_VISIBILITY_HULL
    } else {
        v
    }
}

/// Reserializes a root signature blob (or embedded shader root signature) into its
/// canonical serialized form matching `mesh_warmer.exe`.
pub fn canonicalize_root_signature(blob: &[u8]) -> Option<Vec<u8>> {
    if blob.len() < 16 {
        return None;
    }
    let api = get_api();
    let (serialize, create_deser) = (api.serialize_vrs?, api.create_deser?);
    let mut des_raw: *mut c_void = ptr::null_mut();
    // SAFETY: `blob` is readable for `blob.len()` bytes.
    let hr = unsafe {
        create_deser(
            blob.as_ptr() as *const c_void,
            blob.len(),
            &IID_ID3D12_VERSIONED_ROOT_SIGNATURE_DESERIALIZER,
            &mut des_raw,
        )
    };
    if hr < 0 || des_raw.is_null() {
        return None;
    }
    // SAFETY: `create_deser` succeeded with `IID_ID3D12_VERSIONED_ROOT_SIGNATURE_DESERIALIZER`.
    let des = unsafe { ComPtr::from_raw(des_raw as *mut ID3D12VersionedRootSignatureDeserializer) }?;
    // SAFETY: `des` is valid and returns a pointer owned by `des`.
    let vd = unsafe {
        ((*(*des.as_ptr()).vtbl).get_unconverted_root_signature_desc)(des.as_ptr())
    };
    if vd.is_null() {
        return None;
    }
    let mut out_raw: *mut ID3DBlob = ptr::null_mut();
    let mut err_raw: *mut ID3DBlob = ptr::null_mut();
    // SAFETY: `vd` lives while `des` is alive.
    let hr = unsafe { serialize(vd as *const c_void, &mut out_raw, &mut err_raw) };
    // SAFETY: Owning blob pointers (or null).
    let out_blob = unsafe { ComPtr::from_raw(out_raw) };
    // SAFETY: Same.
    let _err_blob = unsafe { ComPtr::from_raw(err_raw) };
    if hr < 0 {
        return None;
    }
    let bytes = blob_to_vec(out_blob.as_ref()?);
    if bytes.is_empty() {
        None
    } else {
        Some(bytes)
    }
}

/// Builds `gfx` and `compute` root signature variants appending `space 999`
/// (`u0`, `t0`, `t1`, `b0[6]`).
pub fn build_root_signature_variants(
    blob: &[u8],
    require_mesh_visibility: bool,
) -> Option<RootSigRewrite> {
    if blob.len() < 16 {
        return None;
    }
    let api = get_api();
    let (serialize, create_deser) = (api.serialize_vrs?, api.create_deser?);
    let mut des_raw: *mut c_void = ptr::null_mut();
    // SAFETY: `blob` is readable for `blob.len()` bytes.
    let hr = unsafe {
        create_deser(
            blob.as_ptr() as *const c_void,
            blob.len(),
            &IID_ID3D12_VERSIONED_ROOT_SIGNATURE_DESERIALIZER,
            &mut des_raw,
        )
    };
    if hr < 0 || des_raw.is_null() {
        return None;
    }
    // SAFETY: `create_deser` succeeded.
    let des = unsafe { ComPtr::from_raw(des_raw as *mut ID3D12VersionedRootSignatureDeserializer) }?;
    let mut vd_ptr: *const D3D12VersionedRootSignatureDesc = ptr::null();
    // SAFETY: `des` is valid; `vd_ptr` stays owned by `des`.
    let hr = unsafe {
        ((*(*des.as_ptr()).vtbl).get_root_signature_desc_at_version)(
            des.as_ptr(),
            D3D_ROOT_SIGNATURE_VERSION_1_1,
            &mut vd_ptr,
        )
    };
    if hr < 0 || vd_ptr.is_null() {
        return None;
    }
    // SAFETY: `D3D_ROOT_SIGNATURE_VERSION_1_1` was requested, so `desc_1_1` is active.
    let d = unsafe { &(*vd_ptr).desc.desc_1_1 };
    if (d.flags & D3D12_ROOT_SIGNATURE_FLAG_LOCAL_ROOT_SIGNATURE) != 0 {
        return None;
    }
    if d.num_parameters > 64
        || (d.num_parameters > 0 && d.p_parameters.is_null())
        || d.num_static_samplers > 64
        || (d.num_static_samplers > 0 && d.p_static_samplers.is_null())
    {
        return None;
    }

    let mut params: Vec<D3D12RootParameter1> = if d.num_parameters > 0 {
        // SAFETY: Validated non-null and bounded to `<= 64`.
        unsafe { core::slice::from_raw_parts(d.p_parameters, d.num_parameters as usize).to_vec() }
    } else {
        Vec::new()
    };
    let mut samplers: Vec<D3D12StaticSamplerDesc> = if d.num_static_samplers > 0 {
        // SAFETY: Validated non-null and bounded to `<= 64`.
        unsafe {
            core::slice::from_raw_parts(d.p_static_samplers, d.num_static_samplers as usize)
                .to_vec()
        }
    } else {
        Vec::new()
    };

    let has_mesh_vis = params.iter().any(|p| {
        p.shader_visibility == D3D12_SHADER_VISIBILITY_MESH
            || p.shader_visibility == D3D12_SHADER_VISIBILITY_AMPLIFICATION
    }) || samplers.iter().any(|s| {
        s.shader_visibility == D3D12_SHADER_VISIBILITY_MESH
            || s.shader_visibility == D3D12_SHADER_VISIBILITY_AMPLIFICATION
    });
    if require_mesh_visibility && !has_mesh_vis {
        return None;
    }

    let orig_layouts: Vec<RsParamLayout> = params
        .iter()
        .map(|p| match p.parameter_type {
            // SAFETY: Union field selected by `p.parameter_type`.
            D3D12_ROOT_PARAMETER_TYPE_32BIT_CONSTANTS => unsafe {
                RsParamLayout {
                    typ: p.parameter_type,
                    shader_register: p.data.constants.shader_register,
                    space: p.data.constants.register_space,
                    num_dwords: p.data.constants.num_32bit_values,
                }
            },
            D3D12_ROOT_PARAMETER_TYPE_DESCRIPTOR_TABLE => {
                // SAFETY: Union field selected by `p.parameter_type`.
                let dt = unsafe { p.data.descriptor_table };
                let (reg, sp) = if dt.num_descriptor_ranges > 0 && !dt.p_descriptor_ranges.is_null() {
                    // SAFETY: Descriptor range pointer is readable while `des` is alive.
                    let r0 = unsafe { &*(dt.p_descriptor_ranges as *const D3D12DescriptorRange1) };
                    (r0.base_shader_register, r0.register_space)
                } else {
                    (0, 0)
                };
                RsParamLayout {
                    typ: p.parameter_type,
                    shader_register: reg,
                    space: sp,
                    num_dwords: 0,
                }
            }
            // SAFETY: Remaining types (CBV/SRV/UAV) use `descriptor` union member.
            _ => unsafe {
                RsParamLayout {
                    typ: p.parameter_type,
                    shader_register: p.data.descriptor.shader_register,
                    space: p.data.descriptor.register_space,
                    num_dwords: 0,
                }
            },
        })
        .collect();

    // Compute variant: keep parameter indices identical; replace non-compute-visible
    // parameters with placeholders in `space 10000 + i`.
    let mut cparams = params.clone();
    let mut placeholder_ranges = vec![D3D12DescriptorRange1::default(); cparams.len()];
    for (i, p) in cparams.iter_mut().enumerate() {
        let vis = p.shader_visibility;
        if vis == D3D12_SHADER_VISIBILITY_ALL
            || vis == D3D12_SHADER_VISIBILITY_MESH
            || vis == D3D12_SHADER_VISIBILITY_AMPLIFICATION
        {
            p.shader_visibility = D3D12_SHADER_VISIBILITY_ALL;
            continue;
        }
        p.shader_visibility = D3D12_SHADER_VISIBILITY_ALL;
        match p.parameter_type {
            D3D12_ROOT_PARAMETER_TYPE_DESCRIPTOR_TABLE => {
                // SAFETY: `parameter_type` is descriptor table.
                let dt = unsafe { p.data.descriptor_table };
                let mut r = if dt.num_descriptor_ranges > 0 && !dt.p_descriptor_ranges.is_null() {
                    // SAFETY: First range readable while `des` is alive.
                    unsafe { *(dt.p_descriptor_ranges as *const D3D12DescriptorRange1) }
                } else {
                    D3D12DescriptorRange1::default()
                };
                r.num_descriptors = 1;
                r.base_shader_register = 0;
                r.register_space = PLACEHOLDER_SPACE + i as u32;
                r.offset_in_descriptors_from_table_start = 0;
                placeholder_ranges[i] = r;
                p.data.descriptor_table.num_descriptor_ranges = 1;
                p.data.descriptor_table.p_descriptor_ranges =
                    &placeholder_ranges[i] as *const D3D12DescriptorRange1 as *const c_void;
            }
            D3D12_ROOT_PARAMETER_TYPE_32BIT_CONSTANTS => {
                p.data.constants.shader_register = 0;
                p.data.constants.register_space = PLACEHOLDER_SPACE + i as u32;
            }
            _ => {
                p.data.descriptor.shader_register = 0;
                p.data.descriptor.register_space = PLACEHOLDER_SPACE + i as u32;
            }
        }
    }

    let mut csamplers = Vec::new();
    for s in &samplers {
        if s.shader_visibility == D3D12_SHADER_VISIBILITY_ALL
            || s.shader_visibility == D3D12_SHADER_VISIBILITY_MESH
            || s.shader_visibility == D3D12_SHADER_VISIBILITY_AMPLIFICATION
        {
            let mut cs = *s;
            cs.shader_visibility = D3D12_SHADER_VISIBILITY_ALL;
            csamplers.push(cs);
        }
    }

    let mut cost = 0u32;
    for p in &mut params {
        p.shader_visibility = remap_vis(p.shader_visibility);
        cost = cost.saturating_add(root_cost(p));
    }
    for s in &mut samplers {
        s.shader_visibility = remap_vis(s.shader_visibility);
    }

    if cost + 3 * 2 + EMU_OFF_DWORDS > 64 {
        return None;
    }

    let uav = D3D12RootParameter1 {
        parameter_type: D3D12_ROOT_PARAMETER_TYPE_UAV,
        data: D3D12RootParameter1Union {
            descriptor: D3D12RootDescriptor1 {
                shader_register: 0,
                register_space: EMU_SCRATCH_SPACE,
                flags: D3D12_ROOT_DESCRIPTOR_FLAG_DATA_VOLATILE,
            },
        },
        shader_visibility: D3D12_SHADER_VISIBILITY_ALL,
    };
    let srv = D3D12RootParameter1 {
        parameter_type: D3D12_ROOT_PARAMETER_TYPE_SRV,
        ..uav
    };
    let args_srv = D3D12RootParameter1 {
        parameter_type: D3D12_ROOT_PARAMETER_TYPE_SRV,
        data: D3D12RootParameter1Union {
            descriptor: D3D12RootDescriptor1 {
                shader_register: 1,
                register_space: EMU_SCRATCH_SPACE,
                flags: D3D12_ROOT_DESCRIPTOR_FLAG_DATA_VOLATILE,
            },
        },
        shader_visibility: D3D12_SHADER_VISIBILITY_ALL,
    };
    let off = D3D12RootParameter1 {
        parameter_type: D3D12_ROOT_PARAMETER_TYPE_32BIT_CONSTANTS,
        data: D3D12RootParameter1Union {
            constants: D3D12RootConstants {
                shader_register: 0,
                register_space: EMU_SCRATCH_SPACE,
                num_32bit_values: EMU_OFF_DWORDS,
            },
        },
        shader_visibility: D3D12_SHADER_VISIBILITY_ALL,
    };

    let emu_uav = params.len() as i32;
    params.push(uav);
    cparams.push(uav);
    let emu_srv = params.len() as i32;
    params.push(srv);
    cparams.push(srv);
    let emu_args = params.len() as i32;
    params.push(args_srv);
    cparams.push(args_srv);
    let emu_off = params.len() as i32;
    params.push(off);
    cparams.push(off);

    let cflags = d.flags
        & (D3D12_ROOT_SIGNATURE_FLAG_CBV_SRV_UAV_HEAP_DIRECTLY_INDEXED
            | D3D12_ROOT_SIGNATURE_FLAG_SAMPLER_HEAP_DIRECTLY_INDEXED);
    let cd = D3D12RootSignatureDesc1 {
        num_parameters: cparams.len() as u32,
        p_parameters: cparams.as_ptr(),
        num_static_samplers: csamplers.len() as u32,
        p_static_samplers: if csamplers.is_empty() {
            ptr::null()
        } else {
            csamplers.as_ptr()
        },
        flags: cflags,
    };
    let compute_blob = serialize_desc1(serialize, &cd).unwrap_or_default();

    let gflags = d.flags
        & !(D3D12_ROOT_SIGNATURE_FLAG_DENY_VERTEX_SHADER_ROOT_ACCESS
            | D3D12_ROOT_SIGNATURE_FLAG_DENY_HULL_SHADER_ROOT_ACCESS);
    let gd = D3D12RootSignatureDesc1 {
        num_parameters: params.len() as u32,
        p_parameters: params.as_ptr(),
        num_static_samplers: samplers.len() as u32,
        p_static_samplers: if samplers.is_empty() {
            ptr::null()
        } else {
            samplers.as_ptr()
        },
        flags: gflags,
    };
    let gfx_blob = serialize_desc1(serialize, &gd)?;

    Some(RootSigRewrite {
        rewrite_gfx: true,
        gfx_blob,
        compute_blob,
        num_params: d.num_parameters,
        node_mask: 0,
        emu_uav,
        emu_srv,
        emu_args,
        emu_off,
        params: orig_layouts,
    })
}

/// Registers a created root signature and optionally adopts `compute_rs` (one COM ref).
///
/// # Safety
/// `rs` and `compute_rs` (if non-null) must be valid COM `ID3D12RootSignature*` pointers.
pub unsafe fn register_root_signature(
    rs: *mut c_void,
    node_mask: u32,
    original_blob: &[u8],
    rw: &RootSigRewrite,
    compute_rs: *mut ID3D12RootSignature,
) {
    // SAFETY: Caller transferred ownership of one ref on `compute_rs` (or null).
    let compute_com = unsafe { ComPtr::from_raw(compute_rs) };
    let (hash64, blob_copy) = if !original_blob.is_empty() {
        let canonical = canonicalize_root_signature(original_blob);
        let id = canonical.as_deref().unwrap_or(original_blob);
        let h64 = sha256_u64(id);
        queue_rs_sidecar(h64, "orig", id);
        if !rw.gfx_blob.is_empty() {
            queue_rs_sidecar(h64, "gfx", &rw.gfx_blob);
        }
        if !rw.compute_blob.is_empty() {
            queue_rs_sidecar(h64, "compute", &rw.compute_blob);
        }
        let copy = if id.len() <= (4 << 20) {
            id.to_vec()
        } else {
            Vec::new()
        };
        (h64, copy)
    } else {
        (0, Vec::new())
    };

    let mut gfx_com = None;
    let mut comp_com = None;
    let mut variants_built = false;
    if rw.rewrite_gfx && rw.emu_uav >= 0 && !rs.is_null() {
        // SAFETY: Retain our own reference to the game's root signature.
        unsafe {
            let unk = rs as *mut ID3D12RootSignature;
            ((*(*unk).vtbl).base.base.base.add_ref)(unk as *mut _);
            gfx_com = ComPtr::from_raw(unk);
        }
        variants_built = compute_com.is_some();
        comp_com = compute_com;
    }

    let params_arc: Arc<[RsParamLayout]> = Arc::from(rw.params.as_slice());
    let param_sig_info: Arc<[RootParamSigInfo]> = Arc::from(
        rw.params
            .iter()
            .map(|p| RootParamSigInfo {
                typ: p.typ,
                num_dwords: p.num_dwords,
            })
            .collect::<Vec<_>>(),
    );
    let info = Box::leak(Box::new(Mutex::new(RsEmuInfo {
        original_hash64: hash64,
        original_blob: blob_copy,
        node_mask,
        num_params: rw.num_params,
        emu_uav: rw.emu_uav,
        emu_srv: rw.emu_srv,
        emu_args: rw.emu_args,
        emu_off: rw.emu_off,
        params: params_arc,
        param_sig_info,
        mesh: rw.rewrite_gfx && rw.emu_uav >= 0,
        variants_built,
        gfx_variant_rs: gfx_com,
        compute_rs: comp_com,
    })));
    if let Ok(mut g) = rs_map().write() {
        g.insert(rs as usize, info);
    }
}

pub fn get_rs_info(rs: usize) -> Option<&'static Mutex<RsEmuInfo>> {
    if rs == 0 {
        return None;
    }
    let g = rs_map().read().ok()?;
    g.get(&rs).copied()
}

/// Lazily builds `gfx` and `compute` root signature variants for ALL-visibility
/// root signatures, deduplicating by `(device, original_hash64)`.
///
/// # Safety
/// `dev` must be a valid live `ID3D12Device*`.
pub unsafe fn ensure_rs_variants(
    dev: *mut ID3D12Device,
    info_cell: &'static Mutex<RsEmuInfo>,
    ops: &EmuDeviceOps,
) -> bool {
    let Ok(mut info) = info_cell.lock() else {
        return false;
    };
    if info.variants_built
        && info.gfx_variant_rs.is_some()
        && info.compute_rs.is_some()
        && info.emu_uav >= 0
    {
        return true;
    }
    if info.original_blob.is_empty() || dev.is_null() {
        return false;
    }
    let Some(create_rs) = ops.create_root_signature else {
        return false;
    };
    let Some(rw) = build_root_signature_variants(&info.original_blob, false) else {
        return false;
    };
    if !rw.rewrite_gfx || rw.gfx_blob.is_empty() || rw.compute_blob.is_empty() || rw.emu_uav < 0 {
        return false;
    }

    // Deduplicate auxiliary root signatures per (device, original_hash64).
    let mut cached_pair: Option<(ComPtr<ID3D12RootSignature>, ComPtr<ID3D12RootSignature>)> = None;
    if info.original_hash64 != 0 {
        if let Some(pst_cell) = get_pso_cache_state(dev as usize) {
            if let Ok(pst) = pst_cell.lock() {
                if let Some((g, c)) = pst.rs_cache.get(&info.original_hash64) {
                    // SAFETY: AddRef both cached root signatures while holding `pst`.
                    unsafe {
                        ((*(*g.as_ptr()).vtbl).base.base.base.add_ref)(g.as_ptr() as *mut _);
                        ((*(*c.as_ptr()).vtbl).base.base.base.add_ref)(c.as_ptr() as *mut _);
                        if let (Some(cg), Some(cc)) =
                            (ComPtr::from_raw(g.as_ptr()), ComPtr::from_raw(c.as_ptr()))
                        {
                            cached_pair = Some((cg, cc));
                        }
                    }
                }
            }
        }
    }

    let (gfx_com, comp_com) = if let Some(pair) = cached_pair {
        pair
    } else {
        let mut gfx_raw: *mut c_void = ptr::null_mut();
        // SAFETY: `dev` is live and `rw.gfx_blob` is valid for the call.
        let hr_g = unsafe {
            create_rs(
                dev,
                info.node_mask,
                rw.gfx_blob.as_ptr() as *const c_void,
                rw.gfx_blob.len(),
                &IID_ID3D12_ROOT_SIGNATURE,
                &mut gfx_raw,
            )
        };
        if hr_g < 0 || gfx_raw.is_null() {
            return false;
        }
        // SAFETY: `create_rs` succeeded.
        let Some(gfx_com) = (unsafe { ComPtr::from_raw(gfx_raw as *mut ID3D12RootSignature) }) else {
            return false;
        };

        let mut comp_raw: *mut c_void = ptr::null_mut();
        // SAFETY: `dev` is live and `rw.compute_blob` is valid for the call.
        let hr_c = unsafe {
            create_rs(
                dev,
                info.node_mask,
                rw.compute_blob.as_ptr() as *const c_void,
                rw.compute_blob.len(),
                &IID_ID3D12_ROOT_SIGNATURE,
                &mut comp_raw,
            )
        };
        if hr_c < 0 || comp_raw.is_null() {
            return false;
        }
        // SAFETY: `create_rs` succeeded.
        let Some(comp_com) = (unsafe { ComPtr::from_raw(comp_raw as *mut ID3D12RootSignature) }) else {
            return false;
        };

        if info.original_hash64 != 0 {
            if let Some(pst_cell) = get_pso_cache_state(dev as usize) {
                if let Ok(mut pst) = pst_cell.lock() {
                    if let std::collections::hash_map::Entry::Vacant(e) =
                        pst.rs_cache.entry(info.original_hash64)
                    {
                        // SAFETY: AddRef to store independent refs inside `rs_cache`.
                        unsafe {
                            ((*(*gfx_com.as_ptr()).vtbl).base.base.base.add_ref)(
                                gfx_com.as_ptr() as *mut _,
                            );
                            ((*(*comp_com.as_ptr()).vtbl).base.base.base.add_ref)(
                                comp_com.as_ptr() as *mut _,
                            );
                            if let (Some(g2), Some(c2)) = (
                                ComPtr::from_raw(gfx_com.as_ptr()),
                                ComPtr::from_raw(comp_com.as_ptr()),
                            ) {
                                e.insert((g2, c2));
                            }
                        }
                    }
                }
            }
        }
        queue_rs_sidecar(info.original_hash64, "gfx", &rw.gfx_blob);
        queue_rs_sidecar(info.original_hash64, "compute", &rw.compute_blob);
        (gfx_com, comp_com)
    };

    info.gfx_variant_rs = Some(gfx_com);
    info.compute_rs = Some(comp_com);
    info.num_params = rw.num_params;
    info.emu_uav = rw.emu_uav;
    info.emu_srv = rw.emu_srv;
    info.emu_args = rw.emu_args;
    info.emu_off = rw.emu_off;
    info.param_sig_info = Arc::from(
        rw.params
            .iter()
            .map(|p| RootParamSigInfo {
                typ: p.typ,
                num_dwords: p.num_dwords,
            })
            .collect::<Vec<_>>(),
    );
    info.params = Arc::from(rw.params);
    info.mesh = true;
    info.variants_built = true;
    true
}

#[cfg(test)]
mod tests {
    use super::*;
    use mh_d3d12_raw::types::D3D12_SHADER_VISIBILITY_PIXEL;

    #[test]
    fn remap_vis_matches_cpp_vertex_and_hull() {
        assert_eq!(remap_vis(D3D12_SHADER_VISIBILITY_MESH), D3D12_SHADER_VISIBILITY_VERTEX);
        assert_eq!(
            remap_vis(D3D12_SHADER_VISIBILITY_AMPLIFICATION),
            D3D12_SHADER_VISIBILITY_HULL
        );
        assert_eq!(remap_vis(D3D12_SHADER_VISIBILITY_ALL), D3D12_SHADER_VISIBILITY_ALL);
        assert_eq!(remap_vis(D3D12_SHADER_VISIBILITY_PIXEL), D3D12_SHADER_VISIBILITY_PIXEL);
    }
}
