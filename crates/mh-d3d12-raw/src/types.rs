//! Core `#[repr(C)]` ABI types and constants for Direct3D 12.
//!
//! No static imports are declared here; these mirror Windows SDK `10.0.26100.0`
//! definitions verbatim for use in COM vtable signatures.

use core::ffi::c_void;

pub type D3DFeatureLevel = u32;
pub const D3D_FEATURE_LEVEL_12_0: D3DFeatureLevel = 0xc000;
pub const D3D_FEATURE_LEVEL_12_1: D3DFeatureLevel = 0xc100;
pub const D3D_FEATURE_LEVEL_12_2: D3DFeatureLevel = 0xc200;

pub type D3DShaderModel = u32;
pub const D3D_SHADER_MODEL_6_5: D3DShaderModel = 0x65;

pub type D3DRootSignatureVersion = u32;
pub const D3D_ROOT_SIGNATURE_VERSION_1_0: D3DRootSignatureVersion = 1;
pub const D3D_ROOT_SIGNATURE_VERSION_1_1: D3DRootSignatureVersion = 2;

pub type D3D12Feature = u32;
pub const D3D12_FEATURE_FEATURE_LEVELS: D3D12Feature = 2;
pub const D3D12_FEATURE_SHADER_MODEL: D3D12Feature = 7;
pub const D3D12_FEATURE_D3D12_OPTIONS4: D3D12Feature = 18;
pub const D3D12_FEATURE_D3D12_OPTIONS7: D3D12Feature = 32;
/// Historical sentinel supported by `refs/mesh-hybrid-cpp/src/proxy/proxy.cpp`.
pub const D3D12_FEATURE_MESH_SHADER_TIER_SENTINEL: D3D12Feature = 0x4D53_4854;

pub type D3D12MeshShaderTier = u32;
pub const D3D12_MESH_SHADER_TIER_NOT_SUPPORTED: D3D12MeshShaderTier = 0;
pub const D3D12_MESH_SHADER_TIER_1: D3D12MeshShaderTier = 10;

pub type D3D12CommandListType = u32;
pub const D3D12_COMMAND_LIST_TYPE_DIRECT: D3D12CommandListType = 0;
pub const D3D12_COMMAND_LIST_TYPE_BUNDLE: D3D12CommandListType = 1;
pub const D3D12_COMMAND_LIST_TYPE_COMPUTE: D3D12CommandListType = 2;
pub const D3D12_COMMAND_LIST_TYPE_COPY: D3D12CommandListType = 3;

pub type D3D12PipelineStateSubobjectType = u32;
pub const D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_MS: D3D12PipelineStateSubobjectType = 25;
pub const D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_AS: D3D12PipelineStateSubobjectType = 24;

pub type D3D12IndirectArgumentType = u32;
pub const D3D12_INDIRECT_ARGUMENT_TYPE_DRAW: D3D12IndirectArgumentType = 0;
pub const D3D12_INDIRECT_ARGUMENT_TYPE_DRAW_INDEXED: D3D12IndirectArgumentType = 1;
pub const D3D12_INDIRECT_ARGUMENT_TYPE_DISPATCH: D3D12IndirectArgumentType = 2;
pub const D3D12_INDIRECT_ARGUMENT_TYPE_DISPATCH_MESH: D3D12IndirectArgumentType = 9;

pub type D3D12GpuVirtualAddress = u64;
pub type D3D12PrimitiveTopology = u32;
pub type D3D12ResourceStates = u32;
pub type D3D12HeapFlags = u32;
pub type DxgiFormat = u32;

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Luid {
    pub low_part: u32,
    pub high_part: i32,
}

impl Luid {
    #[inline]
    pub const fn pack_u64(self) -> u64 {
        (self.low_part as u64) | ((self.high_part as u32 as u64) << 32)
    }
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct D3D12CpuDescriptorHandle {
    pub ptr: usize,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct D3D12GpuDescriptorHandle {
    pub ptr: u64,
}

#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct D3D12ShaderBytecode {
    pub p_shader_bytecode: *const c_void,
    pub bytecode_length: usize,
}

#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct D3D12CachedPipelineState {
    pub p_cached_blob: *const c_void,
    pub cached_blob_size_in_bytes: usize,
}

#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct D3D12PipelineStateStreamDesc {
    pub size_in_bytes: usize,
    pub p_pipeline_state_subobject_stream: *mut c_void,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct D3D12CommandQueueDesc {
    pub typ: D3D12CommandListType,
    pub priority: i32,
    pub flags: u32,
    pub node_mask: u32,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct D3D12IndexBufferView {
    pub buffer_location: D3D12GpuVirtualAddress,
    pub size_in_bytes: u32,
    pub format: DxgiFormat,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct D3D12VertexBufferView {
    pub buffer_location: D3D12GpuVirtualAddress,
    pub size_in_bytes: u32,
    pub stride_in_bytes: u32,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct D3D12Rect {
    pub left: i32,
    pub top: i32,
    pub right: i32,
    pub bottom: i32,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct D3D12FeatureDataShaderModel {
    pub highest_shader_model: D3DShaderModel,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct D3D12FeatureDataD3D12Options7 {
    pub mesh_shader_tier: D3D12MeshShaderTier,
    pub sampler_feedback_tier: u32,
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::mem::size_of;

    #[test]
    fn abi_struct_sizes() {
        assert_eq!(size_of::<Luid>(), 8);
        assert_eq!(size_of::<D3D12GpuDescriptorHandle>(), 8);
        assert_eq!(size_of::<D3D12PipelineStateStreamDesc>(), size_of::<usize>() * 2);
        assert_eq!(size_of::<D3D12CommandQueueDesc>(), 16);
        assert_eq!(size_of::<D3D12IndexBufferView>(), 16);
        assert_eq!(size_of::<D3D12VertexBufferView>(), 16);
        assert_eq!(size_of::<D3D12Rect>(), 16);
        assert_eq!(size_of::<D3D12FeatureDataD3D12Options7>(), 8);
        assert_eq!(
            Luid {
                low_part: 0x5566_7788,
                high_part: 0x1122_3344
            }
            .pack_u64(),
            0x1122_3344_5566_7788
        );
    }
}
