//! Read-only parser and 8-byte-aligned builder for `D3D12_PIPELINE_STATE_STREAM_DESC`.
//!
//! Mirrors `refs/mesh-hybrid-cpp/src/proxy/stream.{h,cpp}`.

use core::ffi::c_void;
use core::mem::size_of;
use core::ptr;

use mh_d3d12_raw::types::{
    D3D12PipelineStateStreamDesc, D3D12PipelineStateSubobjectType, D3D12ShaderBytecode,
    D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_AS, D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_BLEND,
    D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_CACHED_PSO, D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_CS,
    D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_DEPTH_STENCIL,
    D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_DEPTH_STENCIL1,
    D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_DEPTH_STENCIL2,
    D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_DEPTH_STENCIL_FORMAT,
    D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_DS, D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_FLAGS,
    D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_GS, D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_HS,
    D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_IB_STRIP_CUT_VALUE,
    D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_INPUT_LAYOUT, D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_MS,
    D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_NODE_MASK,
    D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_PRIMITIVE_TOPOLOGY,
    D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_PS, D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_RASTERIZER,
    D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_RASTERIZER1,
    D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_RASTERIZER2,
    D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_RENDER_TARGET_FORMATS,
    D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_ROOT_SIGNATURE,
    D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_SAMPLE_DESC,
    D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_SAMPLE_MASK,
    D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_STREAM_OUTPUT,
    D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_VIEW_INSTANCING, D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_VS,
};
use mh_d3d12_raw::vtables::ID3D12RootSignature;

const MAX_SUBOBJECTS: usize = 256;

/// Returns the 8-byte-aligned total subobject size in a D3D12 pipeline state stream
/// (Win64 MSVC ABI, matching `CD3DX12_PIPELINE_STATE_STREAM_*`).
pub const fn subobj_size(t: D3D12PipelineStateSubobjectType) -> usize {
    match t {
        D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_ROOT_SIGNATURE => 16,
        D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_VS
        | D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_PS
        | D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_DS
        | D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_HS
        | D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_GS
        | D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_CS
        | D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_AS
        | D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_MS => 24,
        D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_STREAM_OUTPUT => 40,
        D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_BLEND => 336,
        D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_SAMPLE_MASK => 8,
        D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_RASTERIZER => 48,
        D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_DEPTH_STENCIL => 56,
        D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_INPUT_LAYOUT => 24,
        D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_IB_STRIP_CUT_VALUE => 8,
        D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_PRIMITIVE_TOPOLOGY => 8,
        D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_RENDER_TARGET_FORMATS => 40,
        D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_DEPTH_STENCIL_FORMAT => 8,
        D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_SAMPLE_DESC => 16,
        D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_NODE_MASK => 8,
        D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_CACHED_PSO => 24,
        D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_FLAGS => 8,
        D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_DEPTH_STENCIL1 => 64,
        D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_VIEW_INSTANCING => 32,
        D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_DEPTH_STENCIL2 => 64,
        D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_RASTERIZER1 => 48,
        D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_RASTERIZER2 => 48,
        _ => 0,
    }
}

#[repr(C)]
#[derive(Clone, Copy)]
struct SubObj<T: Copy> {
    typ: D3D12PipelineStateSubobjectType,
    inner: T,
}

#[derive(Clone, Copy, Debug)]
pub struct StreamItem {
    pub typ: D3D12PipelineStateSubobjectType,
    pub ptr: *const u8,
    pub size: usize,
}

/// Read-only parsed view of a `D3D12_PIPELINE_STATE_STREAM_DESC`.
#[derive(Clone, Debug)]
pub struct StreamView {
    pub total: usize,
    pub ok: bool,
    pub items: Vec<StreamItem>,
}

impl StreamView {
    /// Parses a raw `D3D12_PIPELINE_STATE_STREAM_DESC` pointer.
    ///
    /// # Safety
    /// If non-null, `desc` and its `p_pipeline_state_subobject_stream[..size_in_bytes]`
    /// must remain valid and readable while the returned `StreamView` is used.
    pub unsafe fn parse(desc: *const D3D12PipelineStateStreamDesc) -> Self {
        if desc.is_null() {
            return Self {
                total: 0,
                ok: false,
                items: Vec::new(),
            };
        }
        // SAFETY: Caller guarantees `desc` is readable.
        let d = unsafe { &*desc };
        if d.p_pipeline_state_subobject_stream.is_null() || d.size_in_bytes == 0 {
            return Self {
                total: 0,
                ok: false,
                items: Vec::new(),
            };
        }
        // SAFETY: Caller guarantees stream buffer is readable for `d.size_in_bytes`.
        let base = d.p_pipeline_state_subobject_stream as *const u8;
        let total = d.size_in_bytes;
        let mut off = 0usize;
        let mut items = Vec::new();
        while total >= 4 && off <= total - 4 {
            let mut t: D3D12PipelineStateSubobjectType = 0;
            // SAFETY: `off <= total - 4`, so 4 bytes at `base + off` are in bounds.
            unsafe {
                ptr::copy_nonoverlapping(base.add(off), &mut t as *mut u32 as *mut u8, 4);
            }
            let sz = subobj_size(t);
            if sz == 0 || sz > total - off || items.len() >= MAX_SUBOBJECTS {
                return Self {
                    total,
                    ok: false,
                    items: Vec::new(),
                };
            }
            // SAFETY: `off + sz <= total`.
            items.push(StreamItem {
                typ: t,
                ptr: unsafe { base.add(off) },
                size: sz,
            });
            off += sz;
        }
        if off != total {
            return Self {
                total,
                ok: false,
                items: Vec::new(),
            };
        }
        Self {
            total,
            ok: true,
            items,
        }
    }

    pub fn find(&self, typ: D3D12PipelineStateSubobjectType) -> Option<&StreamItem> {
        self.items.iter().find(|it| it.typ == typ)
    }

    /// Reads a `D3D12_SHADER_BYTECODE` subobject if present and non-empty.
    ///
    /// # Safety
    /// The underlying stream buffer must still be live and readable.
    pub unsafe fn shader(&self, typ: D3D12PipelineStateSubobjectType) -> Option<D3D12ShaderBytecode> {
        let it = self.find(typ)?;
        if it.size < 24 {
            return None;
        }
        // SAFETY: `it.ptr` points to a valid 24-byte `SubObj<D3D12ShaderBytecode>` (`offsetof(inner) == 8`).
        let bc = unsafe {
            let mut val = core::mem::MaybeUninit::<D3D12ShaderBytecode>::uninit();
            ptr::copy_nonoverlapping(
                it.ptr.add(8),
                val.as_mut_ptr() as *mut u8,
                size_of::<D3D12ShaderBytecode>(),
            );
            val.assume_init()
        };
        if bc.p_shader_bytecode.is_null() || bc.bytecode_length == 0 {
            return None;
        }
        Some(bc)
    }

    /// Reads the `ID3D12RootSignature*` subobject if present.
    ///
    /// # Safety
    /// The underlying stream buffer must still be live and readable.
    pub unsafe fn root_signature(&self) -> *mut ID3D12RootSignature {
        let Some(it) = self.find(D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_ROOT_SIGNATURE) else {
            return ptr::null_mut();
        };
        if it.size < 16 {
            return ptr::null_mut();
        }
        // SAFETY: `it.ptr` points to a valid 16-byte `SubObj<*mut ID3D12RootSignature>` (`offsetof(inner) == 8`).
        unsafe {
            let mut rs: *mut ID3D12RootSignature = ptr::null_mut();
            ptr::copy_nonoverlapping(
                it.ptr.add(8),
                &mut rs as *mut _ as *mut u8,
                size_of::<*mut ID3D12RootSignature>(),
            );
            rs
        }
    }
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

    pub fn append_raw(&mut self, bytes: &[u8]) {
        if bytes.is_empty() {
            return;
        }
        let n_words = bytes.len().div_ceil(8);
        let start = self.words.len();
        self.words.resize(start + n_words, 0);
        // SAFETY: `self.words[start..]` has `n_words * 8 >= bytes.len()` writable bytes.
        unsafe {
            ptr::copy_nonoverlapping(
                bytes.as_ptr(),
                self.words[start..].as_mut_ptr() as *mut u8,
                bytes.len(),
            );
        }
    }

    pub fn append_subobj<T: Copy>(&mut self, typ: D3D12PipelineStateSubobjectType, value: T) {
        debug_assert!(core::mem::align_of::<T>() <= 8);
        let obj = SubObj { typ, inner: value };
        let byte_len = size_of::<SubObj<T>>();
        let n_words = byte_len.div_ceil(8);
        let start = self.words.len();
        self.words.resize(start + n_words, 0);
        // SAFETY: `self.words[start..]` has `n_words * 8 >= byte_len` writable bytes.
        unsafe {
            ptr::copy_nonoverlapping(
                &obj as *const SubObj<T> as *const u8,
                self.words[start..].as_mut_ptr() as *mut u8,
                byte_len,
            );
        }
    }

    pub fn as_bytes(&self) -> &[u8] {
        // SAFETY: `u64` words are initialized and aligned.
        unsafe { core::slice::from_raw_parts(self.words.as_ptr() as *const u8, self.words.len() * 8) }
    }

    pub fn len_bytes(&self) -> usize {
        self.words.len() * 8
    }

    pub fn is_empty(&self) -> bool {
        self.words.is_empty()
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

#[cfg(test)]
mod tests {
    use super::*;
    use mh_d3d12_raw::types::D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_MS;

    #[test]
    fn parses_ms_and_as_subobjects_from_aligned_stream() {
        let fake_ms = [0x11u8; 32];
        let fake_as = [0x22u8; 16];
        let mut buf = AlignedStreamBuf::new();
        buf.append_subobj(
            D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_ROOT_SIGNATURE,
            0xDEAD_BEEFusize as *mut ID3D12RootSignature,
        );
        buf.append_subobj(
            D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_MS,
            D3D12ShaderBytecode {
                p_shader_bytecode: fake_ms.as_ptr() as *const c_void,
                bytecode_length: fake_ms.len(),
            },
        );
        buf.append_subobj(
            D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_AS,
            D3D12ShaderBytecode {
                p_shader_bytecode: fake_as.as_ptr() as *const c_void,
                bytecode_length: fake_as.len(),
            },
        );
        let desc = buf.as_mut_stream_desc();
        // SAFETY: `buf`, `fake_ms`, and `fake_as` remain alive for the entire check.
        unsafe {
            let sv = StreamView::parse(&desc);
            assert!(sv.ok);
            assert_eq!(sv.items.len(), 3);
            assert_eq!(sv.root_signature() as usize, 0xDEAD_BEEF);
            let ms = sv.shader(D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_MS).unwrap();
            assert_eq!(ms.bytecode_length, 32);
            let as_bc = sv.shader(D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_AS).unwrap();
            assert_eq!(as_bc.bytecode_length, 16);
            assert!(sv.find(D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_VS).is_none());
        }
    }

    #[test]
    fn rejects_invalid_or_truncated_stream() {
        let bad = [0xFFu8; 16];
        let desc = D3D12PipelineStateStreamDesc {
            size_in_bytes: bad.len(),
            p_pipeline_state_subobject_stream: bad.as_ptr() as *mut c_void,
        };
        // SAFETY: `bad` is valid for 16 bytes.
        let sv = unsafe { StreamView::parse(&desc) };
        assert!(!sv.ok);
        assert!(sv.items.is_empty());

        // SAFETY: null pointer is explicitly handled.
        let sv_null = unsafe { StreamView::parse(ptr::null()) };
        assert!(!sv_null.ok);
    }

    #[test]
    fn subobj_sizes_match_win64_sdk_and_688_byte_mesh_stream() {
        assert_eq!(subobj_size(D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_STREAM_OUTPUT), 40);
        assert_eq!(subobj_size(D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_VIEW_INSTANCING), 32);
        assert_eq!(subobj_size(D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_DEPTH_STENCIL2), 64);
        assert_eq!(subobj_size(D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_RASTERIZER2), 48);

        // Synthetic 688-byte stream mirroring D3DX12_MESH_SHADER_PIPELINE_STATE_DESC (with DS1).
        let layout: &[(D3D12PipelineStateSubobjectType, usize)] = &[
            (D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_ROOT_SIGNATURE, 16),
            (D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_AS, 24),
            (D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_MS, 24),
            (D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_PS, 24),
            (D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_BLEND, 336),
            (D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_SAMPLE_MASK, 8),
            (D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_RASTERIZER, 48),
            (D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_DEPTH_STENCIL1, 64),
            (D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_PRIMITIVE_TOPOLOGY, 8),
            (D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_RENDER_TARGET_FORMATS, 40),
            (D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_DEPTH_STENCIL_FORMAT, 8),
            (D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_SAMPLE_DESC, 16),
            (D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_NODE_MASK, 8),
            (D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_CACHED_PSO, 24),
            (D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_FLAGS, 8),
            (D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_VIEW_INSTANCING, 32),
        ];
        let mut raw = Vec::new();
        for &(typ, sz) in layout {
            assert_eq!(subobj_size(typ), sz);
            raw.extend_from_slice(&typ.to_le_bytes());
            raw.resize(raw.len() + (sz - 4), 0);
        }
        assert_eq!(raw.len(), 688);
        let desc = D3D12PipelineStateStreamDesc {
            size_in_bytes: raw.len(),
            p_pipeline_state_subobject_stream: raw.as_mut_ptr() as *mut c_void,
        };
        // SAFETY: `raw` is valid for 688 bytes.
        let sv = unsafe { StreamView::parse(&desc) };
        assert!(sv.ok);
        assert_eq!(sv.items.len(), layout.len());
        assert!(sv.find(D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_MS).is_some());
    }
}
