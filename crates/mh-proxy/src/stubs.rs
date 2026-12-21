//! Forwarding export pointers and x86_64 `global_asm!` tail-jump thunks.
//!
//! Mirrors `refs/mesh-hybrid-cpp/src/proxy/stubs.asm` and `real_exports_list.inc`
//! without requiring external MASM. Every `real_<Name>` starts pointing to
//! `mh_not_here` (`E_NOTIMPL`) and is populated dynamically when
//! `System32\d3d12.dll` is loaded.

use core::ffi::{c_void, CStr};
use core::sync::atomic::{AtomicPtr, Ordering};

use mh_d3d12_raw::loader::is_executable_address;
use mh_d3d12_raw::types::E_NOTIMPL;
use mh_d3d12_raw::{RealD3D12, HRESULT};

/// Fallback target returning `E_NOTIMPL` in `rax` when an export is missing or
/// non-executable in the loaded runtime `d3d12.dll`.
#[no_mangle]
pub extern "system" fn mh_not_here() -> HRESULT {
    E_NOTIMPL
}

macro_rules! define_stubs {
    ($($name:ident => $real_sym:ident),* $(,)?) => {
        $(
            #[no_mangle]
            #[allow(non_upper_case_globals)]
            pub static $real_sym: AtomicPtr<c_void> =
                AtomicPtr::new(mh_not_here as *const () as *mut c_void);
        )*

        #[cfg(target_arch = "x86_64")]
        core::arch::global_asm!(
            $(
                concat!(
                    ".global stub_", stringify!($name), "\n",
                    "stub_", stringify!($name), ":\n",
                    "    jmp qword ptr [rip + ", stringify!($real_sym), "]\n"
                ),
            )*
        );
    };
}

define_stubs! {
    Ordinal99 => real_Ordinal99,
    GetBehaviorValue => real_GetBehaviorValue,
    D3D12GetDebugInterface => real_D3D12GetDebugInterface,
    SetAppCompatStringPointer => real_SetAppCompatStringPointer,
    D3D12CoreCreateLayeredDevice => real_D3D12CoreCreateLayeredDevice,
    D3D12CoreGetLayeredDeviceSize => real_D3D12CoreGetLayeredDeviceSize,
    D3D12CoreRegisterLayers => real_D3D12CoreRegisterLayers,
    D3D12CreateRootSignatureDeserializer => real_D3D12CreateRootSignatureDeserializer,
    D3D12CreateVersionedRootSignatureDeserializer => real_D3D12CreateVersionedRootSignatureDeserializer,
    D3D12DeviceRemovedExtendedData => real_D3D12DeviceRemovedExtendedData,
    D3D12EnableExperimentalFeatures => real_D3D12EnableExperimentalFeatures,
    D3D12PIXEventsReplaceBlock => real_D3D12PIXEventsReplaceBlock,
    D3D12PIXGetThreadInfo => real_D3D12PIXGetThreadInfo,
    D3D12PIXNotifyWakeFromFenceSignal => real_D3D12PIXNotifyWakeFromFenceSignal,
    D3D12PIXReportCounter => real_D3D12PIXReportCounter,
    D3D11CreateDeviceForD3D12 => real_D3D11CreateDeviceForD3D12,
    D3DKMTCloseAdapter => real_D3DKMTCloseAdapter,
    D3DKMTDestroyAllocation => real_D3DKMTDestroyAllocation,
    D3DKMTDestroyContext => real_D3DKMTDestroyContext,
    D3DKMTDestroyDevice => real_D3DKMTDestroyDevice,
    D3DKMTDestroySynchronizationObject => real_D3DKMTDestroySynchronizationObject,
    D3DKMTPresent => real_D3DKMTPresent,
    D3DKMTQueryAdapterInfo => real_D3DKMTQueryAdapterInfo,
    D3DKMTSetDisplayPrivateDriverFormat => real_D3DKMTSetDisplayPrivateDriverFormat,
    D3DKMTSignalSynchronizationObject => real_D3DKMTSignalSynchronizationObject,
    D3DKMTUnlock => real_D3DKMTUnlock,
    D3DKMTWaitForSynchronizationObject => real_D3DKMTWaitForSynchronizationObject,
    EnableFeatureLevelUpgrade => real_EnableFeatureLevelUpgrade,
    OpenAdapter10 => real_OpenAdapter10,
    OpenAdapter10_2 => real_OpenAdapter10_2,
    CreateDirect3D11DeviceFromDXGIDevice => real_CreateDirect3D11DeviceFromDXGIDevice,
    CreateDirect3D11SurfaceFromDXGISurface => real_CreateDirect3D11SurfaceFromDXGISurface,
    D3D11CoreCreateDevice => real_D3D11CoreCreateDevice,
    D3D11CoreCreateLayeredDevice => real_D3D11CoreCreateLayeredDevice,
    D3D11CoreGetLayeredDeviceSize => real_D3D11CoreGetLayeredDeviceSize,
    D3D11CoreRegisterLayers => real_D3D11CoreRegisterLayers,
    D3D11CreateDevice => real_D3D11CreateDevice,
    D3D11CreateDeviceAndSwapChain => real_D3D11CreateDeviceAndSwapChain,
    D3D11On12CreateDevice => real_D3D11On12CreateDevice,
    D3DKMTCreateAllocation => real_D3DKMTCreateAllocation,
    D3DKMTCreateContext => real_D3DKMTCreateContext,
    D3DKMTCreateDevice => real_D3DKMTCreateDevice,
    D3DKMTCreateSynchronizationObject => real_D3DKMTCreateSynchronizationObject,
    D3DKMTEscape => real_D3DKMTEscape,
    D3DKMTGetContextSchedulingPriority => real_D3DKMTGetContextSchedulingPriority,
    D3DKMTGetDeviceState => real_D3DKMTGetDeviceState,
    D3DKMTGetDisplayModeList => real_D3DKMTGetDisplayModeList,
    D3DKMTGetMultisampleMethodList => real_D3DKMTGetMultisampleMethodList,
    D3DKMTGetRuntimeData => real_D3DKMTGetRuntimeData,
    D3DKMTGetSharedPrimaryHandle => real_D3DKMTGetSharedPrimaryHandle,
    D3DKMTLock => real_D3DKMTLock,
    D3DKMTOpenAdapterFromHdc => real_D3DKMTOpenAdapterFromHdc,
    D3DKMTOpenResource => real_D3DKMTOpenResource,
    D3DKMTQueryAllocationResidency => real_D3DKMTQueryAllocationResidency,
    D3DKMTQueryResourceInfo => real_D3DKMTQueryResourceInfo,
    D3DKMTRender => real_D3DKMTRender,
    D3DKMTSetAllocationPriority => real_D3DKMTSetAllocationPriority,
    D3DKMTSetContextSchedulingPriority => real_D3DKMTSetContextSchedulingPriority,
    D3DKMTSetDisplayMode => real_D3DKMTSetDisplayMode,
    D3DKMTSetGammaRamp => real_D3DKMTSetGammaRamp,
    D3DKMTSetVidPnSourceOwner => real_D3DKMTSetVidPnSourceOwner,
    D3DKMTWaitForVerticalBlankEvent => real_D3DKMTWaitForVerticalBlankEvent,
    D3DPerformance_BeginEvent => real_D3DPerformance_BeginEvent,
    D3DPerformance_EndEvent => real_D3DPerformance_EndEvent,
    D3DPerformance_GetStatus => real_D3DPerformance_GetStatus,
    D3DPerformance_SetMarker => real_D3DPerformance_SetMarker,
}

#[inline]
fn store_export(slot: &AtomicPtr<c_void>, addr: Option<*const c_void>) {
    let fallback = mh_not_here as *const () as *mut c_void;
    let ptr = addr.map(|p| p as *mut c_void).unwrap_or(fallback);
    slot.store(ptr, Ordering::Release);
}

#[inline]
fn resolve_named(real: &RealD3D12, slot: &AtomicPtr<c_void>, name: &CStr) {
    store_export(slot, real.get_proc_address(name));
}

/// Resolves all 66 forwarding stub targets from the real `System32\d3d12.dll`.
pub fn resolve_all_stubs(real: &RealD3D12) {
    store_export(&real_Ordinal99, real.get_proc_address_ordinal(99));

    macro_rules! res {
        ($slot:ident, $name:literal) => {
            resolve_named(real, &$slot, $name);
        };
    }

    res!(real_GetBehaviorValue, c"GetBehaviorValue");
    res!(real_D3D12GetDebugInterface, c"D3D12GetDebugInterface");
    res!(real_SetAppCompatStringPointer, c"SetAppCompatStringPointer");
    res!(real_D3D12CoreCreateLayeredDevice, c"D3D12CoreCreateLayeredDevice");
    res!(real_D3D12CoreGetLayeredDeviceSize, c"D3D12CoreGetLayeredDeviceSize");
    res!(real_D3D12CoreRegisterLayers, c"D3D12CoreRegisterLayers");
    res!(real_D3D12CreateRootSignatureDeserializer, c"D3D12CreateRootSignatureDeserializer");
    res!(
        real_D3D12CreateVersionedRootSignatureDeserializer,
        c"D3D12CreateVersionedRootSignatureDeserializer"
    );
    res!(real_D3D12DeviceRemovedExtendedData, c"D3D12DeviceRemovedExtendedData");
    res!(real_D3D12EnableExperimentalFeatures, c"D3D12EnableExperimentalFeatures");
    res!(real_D3D12PIXEventsReplaceBlock, c"D3D12PIXEventsReplaceBlock");
    res!(real_D3D12PIXGetThreadInfo, c"D3D12PIXGetThreadInfo");
    res!(real_D3D12PIXNotifyWakeFromFenceSignal, c"D3D12PIXNotifyWakeFromFenceSignal");
    res!(real_D3D12PIXReportCounter, c"D3D12PIXReportCounter");
    res!(real_D3D11CreateDeviceForD3D12, c"D3D11CreateDeviceForD3D12");
    res!(real_D3DKMTCloseAdapter, c"D3DKMTCloseAdapter");
    res!(real_D3DKMTDestroyAllocation, c"D3DKMTDestroyAllocation");
    res!(real_D3DKMTDestroyContext, c"D3DKMTDestroyContext");
    res!(real_D3DKMTDestroyDevice, c"D3DKMTDestroyDevice");
    res!(real_D3DKMTDestroySynchronizationObject, c"D3DKMTDestroySynchronizationObject");
    res!(real_D3DKMTPresent, c"D3DKMTPresent");
    res!(real_D3DKMTQueryAdapterInfo, c"D3DKMTQueryAdapterInfo");
    res!(real_D3DKMTSetDisplayPrivateDriverFormat, c"D3DKMTSetDisplayPrivateDriverFormat");
    res!(real_D3DKMTSignalSynchronizationObject, c"D3DKMTSignalSynchronizationObject");
    res!(real_D3DKMTUnlock, c"D3DKMTUnlock");
    res!(real_D3DKMTWaitForSynchronizationObject, c"D3DKMTWaitForSynchronizationObject");
    res!(real_EnableFeatureLevelUpgrade, c"EnableFeatureLevelUpgrade");
    res!(real_OpenAdapter10, c"OpenAdapter10");
    res!(real_OpenAdapter10_2, c"OpenAdapter10_2");
    res!(real_CreateDirect3D11DeviceFromDXGIDevice, c"CreateDirect3D11DeviceFromDXGIDevice");
    res!(real_CreateDirect3D11SurfaceFromDXGISurface, c"CreateDirect3D11SurfaceFromDXGISurface");
    res!(real_D3D11CoreCreateDevice, c"D3D11CoreCreateDevice");
    res!(real_D3D11CoreCreateLayeredDevice, c"D3D11CoreCreateLayeredDevice");
    res!(real_D3D11CoreGetLayeredDeviceSize, c"D3D11CoreGetLayeredDeviceSize");
    res!(real_D3D11CoreRegisterLayers, c"D3D11CoreRegisterLayers");
    res!(real_D3D11CreateDevice, c"D3D11CreateDevice");
    res!(real_D3D11CreateDeviceAndSwapChain, c"D3D11CreateDeviceAndSwapChain");
    res!(real_D3D11On12CreateDevice, c"D3D11On12CreateDevice");
    res!(real_D3DKMTCreateAllocation, c"D3DKMTCreateAllocation");
    res!(real_D3DKMTCreateContext, c"D3DKMTCreateContext");
    res!(real_D3DKMTCreateDevice, c"D3DKMTCreateDevice");
    res!(real_D3DKMTCreateSynchronizationObject, c"D3DKMTCreateSynchronizationObject");
    res!(real_D3DKMTEscape, c"D3DKMTEscape");
    res!(real_D3DKMTGetContextSchedulingPriority, c"D3DKMTGetContextSchedulingPriority");
    res!(real_D3DKMTGetDeviceState, c"D3DKMTGetDeviceState");
    res!(real_D3DKMTGetDisplayModeList, c"D3DKMTGetDisplayModeList");
    res!(real_D3DKMTGetMultisampleMethodList, c"D3DKMTGetMultisampleMethodList");
    res!(real_D3DKMTGetRuntimeData, c"D3DKMTGetRuntimeData");
    res!(real_D3DKMTGetSharedPrimaryHandle, c"D3DKMTGetSharedPrimaryHandle");
    res!(real_D3DKMTLock, c"D3DKMTLock");
    res!(real_D3DKMTOpenAdapterFromHdc, c"D3DKMTOpenAdapterFromHdc");
    res!(real_D3DKMTOpenResource, c"D3DKMTOpenResource");
    res!(real_D3DKMTQueryAllocationResidency, c"D3DKMTQueryAllocationResidency");
    res!(real_D3DKMTQueryResourceInfo, c"D3DKMTQueryResourceInfo");
    res!(real_D3DKMTRender, c"D3DKMTRender");
    res!(real_D3DKMTSetAllocationPriority, c"D3DKMTSetAllocationPriority");
    res!(real_D3DKMTSetContextSchedulingPriority, c"D3DKMTSetContextSchedulingPriority");
    res!(real_D3DKMTSetDisplayMode, c"D3DKMTSetDisplayMode");
    res!(real_D3DKMTSetGammaRamp, c"D3DKMTSetGammaRamp");
    res!(real_D3DKMTSetVidPnSourceOwner, c"D3DKMTSetVidPnSourceOwner");
    res!(real_D3DKMTWaitForVerticalBlankEvent, c"D3DKMTWaitForVerticalBlankEvent");
    res!(real_D3DPerformance_BeginEvent, c"D3DPerformance_BeginEvent");
    res!(real_D3DPerformance_EndEvent, c"D3DPerformance_EndEvent");
    res!(real_D3DPerformance_GetStatus, c"D3DPerformance_GetStatus");
    res!(real_D3DPerformance_SetMarker, c"D3DPerformance_SetMarker");

    // On Windows 10 19041, D3D12DeviceRemovedExtendedData can be a DATA export.
    // Guard against jumping into non-executable memory.
    let dred = real_D3D12DeviceRemovedExtendedData.load(Ordering::Acquire);
    let fallback = mh_not_here as *const () as *mut c_void;
    if dred != fallback && !is_executable_address(dred) {
        real_D3D12DeviceRemovedExtendedData.store(fallback, Ordering::Release);
    }
}
