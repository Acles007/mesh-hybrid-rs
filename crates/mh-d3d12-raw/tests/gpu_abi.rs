//! Real-host GPU ABI verification for `mh-d3d12-raw`:
//! - `ID3D12Device::GetAdapterLuid` hidden out-pointer MSVC x64 convention
//! - `RealDxgi` (`CreateDXGIFactory1`) -> `IDXGIFactory4::EnumAdapterByLuid`
//! - `IDXGIAdapter::GetDesc` & `CheckInterfaceSupport`
//! - `ID3D12Device1::CreatePipelineLibrary` -> `ID3D12PipelineLibrary1::GetSerializedSize`
//! - `ID3D12Device6::SetBackgroundProcessingMode` (slot 65)

use core::ffi::c_void;
use core::ptr;

use mh_d3d12_raw::guids::{
    IID_ID3D10_DEVICE, IID_ID3D11_DEVICE, IID_ID3D12_DEVICE, IID_ID3D12_DEVICE1,
    IID_ID3D12_DEVICE6, IID_ID3D12_PIPELINE_LIBRARY1, IID_IDXGI_ADAPTER1, IID_IDXGI_FACTORY4,
};
use mh_d3d12_raw::types::{
    D3D12_BACKGROUND_PROCESSING_MODE_ALLOWED, D3D12_MEASUREMENTS_ACTION_KEEP_ALL,
    D3D_FEATURE_LEVEL_12_0, D3D_FEATURE_LEVEL_12_1, D3D_FEATURE_LEVEL_12_2, DxgiAdapterDesc, Luid,
};
use mh_d3d12_raw::vtables::{
    ID3D12Device, ID3D12Device1, ID3D12Device6, ID3D12PipelineLibrary1, IDXGIAdapter,
    IDXGIAdapter1, IDXGIFactory4,
};
use mh_d3d12_raw::{ComPtr, RealD3D12, RealDxgi};

fn create_real_device(d3d: &RealD3D12) -> ComPtr<ID3D12Device> {
    let create = d3d.create_device.expect("D3D12CreateDevice missing");
    for fl in [
        D3D_FEATURE_LEVEL_12_2,
        D3D_FEATURE_LEVEL_12_1,
        D3D_FEATURE_LEVEL_12_0,
    ] {
        let mut raw: *mut c_void = ptr::null_mut();
        // SAFETY: `create` is resolved from System32\d3d12.dll; IID matches `ID3D12Device`.
        let hr = unsafe { create(ptr::null_mut(), fl, &IID_ID3D12_DEVICE, &mut raw) };
        if hr >= 0 && !raw.is_null() {
            // SAFETY: `D3D12CreateDevice` succeeded and returned an owning `ID3D12Device`.
            return unsafe { ComPtr::from_raw(raw as *mut ID3D12Device) }
                .expect("non-null ID3D12Device");
        }
    }
    panic!("D3D12CreateDevice failed for 12_2/12_1/12_0");
}

#[test]
fn host_gpu_get_adapter_luid_dxgi_and_pipeline_lib() {
    let d3d = RealD3D12::load(ptr::null_mut()).expect("load System32\\d3d12.dll");
    let dxgi = RealDxgi::load().expect("load System32\\dxgi.dll");
    let dev = create_real_device(&d3d);

    // 1. Verify GetAdapterLuid MSVC x64 hidden out-pointer ABI (slot 43).
    let mut luid = Luid::default();
    let out_ptr: *mut Luid = &mut luid;
    // SAFETY: `dev` is a valid live `ID3D12Device`; MSVC x64 returns LUID via hidden 2nd arg.
    let ret_ptr = unsafe { ((*(*dev.as_ptr()).vtbl).get_adapter_luid)(dev.as_ptr(), out_ptr) };
    assert_eq!(ret_ptr, out_ptr, "GetAdapterLuid must return out-pointer");
    assert_ne!(luid.pack_u64(), 0, "adapter LUID should be non-zero");

    // 2. Verify CreateDXGIFactory1 -> IDXGIFactory4 -> EnumAdapterByLuid (by-value LUID).
    let create_f1 = dxgi.create_factory1.expect("CreateDXGIFactory1 missing");
    let mut fac_raw: *mut c_void = ptr::null_mut();
    // SAFETY: `create_f1` is resolved from System32\dxgi.dll; IID matches `IDXGIFactory4`.
    let hr = unsafe { create_f1(&IID_IDXGI_FACTORY4, &mut fac_raw) };
    assert!(hr >= 0, "CreateDXGIFactory1(IDXGIFactory4) failed: 0x{:08x}", hr as u32);
    // SAFETY: `CreateDXGIFactory1` returned an owning `IDXGIFactory4`.
    let factory = unsafe { ComPtr::from_raw(fac_raw as *mut IDXGIFactory4) }
        .expect("non-null IDXGIFactory4");

    let mut adp_raw: *mut c_void = ptr::null_mut();
    // SAFETY: `factory` is valid; `EnumAdapterByLuid` accepts `Luid` by value on Win64.
    let hr = unsafe {
        ((*(*factory.as_ptr()).vtbl).enum_adapter_by_luid)(
            factory.as_ptr(),
            luid,
            &IID_IDXGI_ADAPTER1,
            &mut adp_raw,
        )
    };
    assert!(hr >= 0, "EnumAdapterByLuid failed: 0x{:08x}", hr as u32);
    // SAFETY: `EnumAdapterByLuid` succeeded with `IID_IDXGI_ADAPTER1`.
    let adapter = unsafe { ComPtr::from_raw(adp_raw as *mut IDXGIAdapter1) }
        .expect("non-null IDXGIAdapter1");

    // 3. Verify IDXGIAdapter::GetDesc (slot 8) matches the device LUID.
    let mut desc = DxgiAdapterDesc::default();
    // SAFETY: `IDXGIAdapter1` inherits `IDXGIAdapter`; `desc` is writable.
    let hr = unsafe {
        ((*(*adapter.as_ptr()).vtbl).base.get_desc)(adapter.as_ptr() as *mut IDXGIAdapter, &mut desc)
    };
    assert!(hr >= 0, "IDXGIAdapter::GetDesc failed: 0x{:08x}", hr as u32);
    assert_eq!(desc.adapter_luid, luid, "DXGI adapter LUID must match D3D12 device LUID");
    let name = desc.description_string();
    assert!(!name.is_empty(), "adapter description must be non-empty");

    // 4. Verify IDXGIAdapter::CheckInterfaceSupport (slot 9).
    let mut umd_version: i64 = 0;
    // SAFETY: `adapter` is valid and `umd_version` is writable.
    let mut hr_umd = unsafe {
        ((*(*adapter.as_ptr()).vtbl).base.check_interface_support)(
            adapter.as_ptr() as *mut IDXGIAdapter,
            &IID_ID3D11_DEVICE,
            &mut umd_version,
        )
    };
    if hr_umd < 0 {
        umd_version = 0;
        // SAFETY: fallback query for `IID_ID3D10_DEVICE`.
        hr_umd = unsafe {
            ((*(*adapter.as_ptr()).vtbl).base.check_interface_support)(
                adapter.as_ptr() as *mut IDXGIAdapter,
                &IID_ID3D10_DEVICE,
                &mut umd_version,
            )
        };
    }
    eprintln!(
        "GPU ABI ok: adapter='{name}' luid=0x{:016x} umd_hr=0x{:08x} umd=0x{:016x}",
        luid.pack_u64(),
        hr_umd as u32,
        umd_version as u64
    );

    // 5. Verify ID3D12Device1::CreatePipelineLibrary -> ID3D12PipelineLibrary1.
    // SAFETY: `IID_ID3D12_DEVICE1` matches `ID3D12Device1`.
    let dev1: ComPtr<ID3D12Device1> =
        unsafe { dev.query_interface(&IID_ID3D12_DEVICE1) }.expect("QI ID3D12Device1");
    let mut pl_raw: *mut c_void = ptr::null_mut();
    // SAFETY: empty blob (null, 0) creates an empty pipeline library.
    let hr = unsafe {
        ((*(*dev1.as_ptr()).vtbl).create_pipeline_library)(
            dev1.as_ptr(),
            ptr::null(),
            0,
            &IID_ID3D12_PIPELINE_LIBRARY1,
            &mut pl_raw,
        )
    };
    assert!(hr >= 0, "CreatePipelineLibrary failed: 0x{:08x}", hr as u32);
    // SAFETY: `CreatePipelineLibrary` returned an owning `ID3D12PipelineLibrary1`.
    let pl = unsafe { ComPtr::from_raw(pl_raw as *mut ID3D12PipelineLibrary1) }
        .expect("non-null ID3D12PipelineLibrary1");
    // SAFETY: `pl` is a valid live `ID3D12PipelineLibrary1` inheriting `ID3D12PipelineLibrary`.
    let sz = unsafe {
        ((*(*pl.as_ptr()).vtbl).base.get_serialized_size)(pl.as_ptr() as *mut _)
    };
    assert!(sz > 0, "empty pipeline library serialized size should be > 0");
    drop(pl);

    // 6. Verify ID3D12Device6::SetBackgroundProcessingMode (slot 65) if supported.
    // SAFETY: `IID_ID3D12_DEVICE6` matches `ID3D12Device6`.
    if let Ok(dev6) = unsafe { dev.query_interface::<ID3D12Device6>(&IID_ID3D12_DEVICE6) } {
        let mut further: i32 = 0;
        // SAFETY: `dev6` is valid; null event with `KEEP_ALL` is valid per SDK docs.
        let hr = unsafe {
            ((*(*dev6.as_ptr()).vtbl).set_background_processing_mode)(
                dev6.as_ptr(),
                D3D12_BACKGROUND_PROCESSING_MODE_ALLOWED,
                D3D12_MEASUREMENTS_ACTION_KEEP_ALL,
                ptr::null_mut(),
                &mut further,
            )
        };
        eprintln!("ID3D12Device6::SetBackgroundProcessingMode hr=0x{:08x} further={further}", hr as u32);
    }

    drop(dev1);
    drop(adapter);
    drop(factory);
    drop(dev);
}
