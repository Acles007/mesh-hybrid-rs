//! Thread-safe COM vtable slot patching table (`SlotTab`).
//!
//! Design (v0.10.4, Issue #1):
//! - Patches a single COM slot index per table across an unlimited number of
//!   distinct vtables (including per-instance heap vtables created by D3D12Core).
//! - Lock-free `orig_for` lookup indexed by the live object's vtable pointer:
//!   1. read vtable pointer atomically;
//!   2. read the current slot entry atomically; if it is not our hook, that
//!      entry is its own original (covers unknown/unhooked vtables and
//!      `IUnknown` subobjects);
//!   3. if it is our hook, resolve the exact original from the dynamic map when
//!      that vtable had a non-canonical original, otherwise fall back to
//!      `canonical_orig` (which is always populated by the first successful
//!      `hook_slot`). This guarantees `orig_for` never returns null for a
//!      hooked slot, even for vtables copied from an already-patched template.
//! - `VirtualProtect` is only invoked for pages that are not already writable,
//!   so per-instance heap vtables (RW) are patched without touching page
//!   protection.

use core::ffi::c_void;
use core::mem::size_of;
use core::ptr;
use core::sync::atomic::{AtomicI32, AtomicPtr, AtomicUsize, Ordering};
use std::sync::{Mutex, OnceLock};

use windows_sys::Win32::Foundation::HMODULE;
use windows_sys::Win32::System::LibraryLoader::{
    GetModuleHandleExW, GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS, GET_MODULE_HANDLE_EX_FLAG_PIN,
};
use windows_sys::Win32::System::Memory::{
    VirtualProtect, VirtualQuery, MEMORY_BASIC_INFORMATION, MEM_COMMIT, PAGE_EXECUTE_READWRITE,
    PAGE_EXECUTE_WRITECOPY, PAGE_GUARD, PAGE_NOACCESS, PAGE_READWRITE, PAGE_WRITECOPY,
};

const MAX_SLOT_INDEX: usize = 512;

static HOOK_LOCK: Mutex<()> = Mutex::new(());
static PIN_ONCE: OnceLock<()> = OnceLock::new();

/// Number of times `VirtualProtect` was needed to make a read-only vtable page
/// writable (once per patched vtable that actually required it).
static VIRTUAL_PROTECT_CALLS: AtomicUsize = AtomicUsize::new(0);

/// Test-only serialization lock so tests sharing global [`SlotTab`] statics and
/// the process-wide `VIRTUAL_PROTECT_CALLS` counter cannot interfere.
#[cfg(test)]
pub(crate) static TEST_SERIAL: Mutex<()> = Mutex::new(());

#[cfg(test)]
pub(crate) fn lock_tests() -> std::sync::MutexGuard<'static, ()> {
    TEST_SERIAL.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
}

#[cfg(test)]
pub(crate) fn virtual_protect_calls() -> usize {
    VIRTUAL_PROTECT_CALLS.load(Ordering::Acquire)
}

/// Pins the proxy DLL in process memory so patched vtable pointers remain valid
/// for the lifetime of the process.
pub fn pin_self() {
    PIN_ONCE.get_or_init(|| {
        let mut self_mod: HMODULE = ptr::null_mut();
        // SAFETY: `pin_self` is a valid code address inside this module and `self_mod` is writable.
        unsafe {
            GetModuleHandleExW(
                GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS | GET_MODULE_HANDLE_EX_FLAG_PIN,
                pin_self as *const () as *const u16,
                &mut self_mod,
            );
        }
    });
}

/// Reads an object's vtable pointer atomically.
///
/// # Safety
/// `obj` must be null or a valid COM interface pointer whose first pointer-sized
/// field is its vtable pointer.
#[inline]
unsafe fn read_vtable(obj: *mut c_void) -> usize {
    if obj.is_null() {
        return 0;
    }
    // SAFETY: Caller guarantees `obj` is a live COM object; its first word is an
    // aligned vtable pointer that other threads may swap atomically.
    let vt = unsafe { (*(obj as *const AtomicPtr<c_void>)).load(Ordering::Acquire) };
    vt as usize
}

/// Reads a vtable slot entry atomically.
///
/// # Safety
/// `entry` must point to an aligned, readable vtable slot.
#[inline]
unsafe fn load_slot(entry: *const *mut c_void) -> *mut c_void {
    // SAFETY: Caller guarantees `entry` is an aligned vtable slot address.
    unsafe { (*(entry as *const AtomicPtr<c_void>)).load(Ordering::Acquire) }
}

/// Writes a vtable slot entry atomically.
///
/// # Safety
/// `entry` must point to an aligned, writable vtable slot.
#[inline]
unsafe fn store_slot(entry: *mut *mut c_void, value: *mut c_void) {
    // SAFETY: Caller guarantees `entry` is an aligned writable vtable slot.
    unsafe { (*(entry as *const AtomicPtr<c_void>)).store(value, Ordering::Release) };
}

/// True when `addr` lies in committed, writable data memory (so patching the
/// slot does not require `VirtualProtect`).
fn is_writable_page(addr: *const c_void) -> bool {
    let mut mbi = MEMORY_BASIC_INFORMATION::default();
    // SAFETY: `mbi` is a valid writable buffer of exact size `size_of::<...>()`;
    // `VirtualQuery` only inspects memory metadata and never dereferences `addr`.
    let queried = unsafe {
        VirtualQuery(addr, &mut mbi, size_of::<MEMORY_BASIC_INFORMATION>())
    };
    if queried != size_of::<MEMORY_BASIC_INFORMATION>() {
        return false;
    }
    if mbi.State != MEM_COMMIT {
        return false;
    }
    if (mbi.Protect & (PAGE_GUARD | PAGE_NOACCESS)) != 0 {
        return false;
    }
    let prot = mbi.Protect & 0xFF;
    prot == PAGE_READWRITE
        || prot == PAGE_EXECUTE_READWRITE
        || prot == PAGE_WRITECOPY
        || prot == PAGE_EXECUTE_WRITECOPY
}

/// True when `addr` lies in a mapped module image (static `.rdata`/`.data`
/// vtable template). Heap allocations are `MEM_PRIVATE`.
pub(crate) fn is_image_page(addr: *const c_void) -> bool {
    let mut mbi = MEMORY_BASIC_INFORMATION::default();
    // SAFETY: `mbi` is a valid writable buffer; VirtualQuery never dereferences `addr`.
    let queried = unsafe {
        VirtualQuery(addr, &mut mbi, size_of::<MEMORY_BASIC_INFORMATION>())
    };
    queried == size_of::<MEMORY_BASIC_INFORMATION>()
        && mbi.Type == windows_sys::Win32::System::Memory::MEM_IMAGE
}

/// Per-hook table mapping any number of distinct vtable pointers to their
/// original function pointers for a single COM slot index.
pub struct SlotTab {
    slot: AtomicI32,
    hook: AtomicPtr<c_void>,
    /// Original function of the first successfully hooked vtable. Used as the
    /// default original for vtables whose slot already points at `hook`
    /// (e.g. D3D12Core per-instance copies of a patched template vtable).
    canonical_orig: AtomicPtr<c_void>,
    /// Exact-original overrides for vtables whose original differs from
    /// `canonical_orig`. Only populated when needed, so the common case keeps
    /// `dynamic_count == 0` and `orig_for` never takes the lock.
    dynamic: Mutex<Vec<(usize, usize)>>,
    dynamic_count: AtomicUsize,
    /// Test-only journal of patched vtable slots `(entry_address, original)`
    /// so `reset_for_tests` can restore real D3D12Core vtables between tests.
    #[cfg(test)]
    patched: Mutex<Vec<(usize, usize)>>,
}

impl SlotTab {
    pub const fn new() -> Self {
        Self {
            slot: AtomicI32::new(-1),
            hook: AtomicPtr::new(ptr::null_mut()),
            canonical_orig: AtomicPtr::new(ptr::null_mut()),
            dynamic: Mutex::new(Vec::new()),
            dynamic_count: AtomicUsize::new(0),
            #[cfg(test)]
            patched: Mutex::new(Vec::new()),
        }
    }

    fn insert_dynamic(&self, vt: usize, orig: usize) {
        let mut entries = self
            .dynamic
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if let Some((_, existing)) = entries.iter_mut().find(|(v, _)| *v == vt) {
            *existing = orig;
        } else {
            entries.push((vt, orig));
        }
        self.dynamic_count.store(entries.len(), Ordering::Release);
    }

    fn remove_dynamic(&self, vt: usize) {
        let mut entries = self
            .dynamic
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let before = entries.len();
        entries.retain(|(v, _)| *v != vt);
        if entries.len() != before {
            self.dynamic_count.store(entries.len(), Ordering::Release);
        }
    }

    /// Forgets any non-canonical original override recorded for `vt`.
    /// Call when the owning command list (and its heap vtable) is destroyed.
    pub fn unregister_vtable(&self, vt: usize) {
        if vt == 0 {
            return;
        }
        let _guard = HOOK_LOCK
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        self.remove_dynamic(vt);
    }

    /// Patches `slot` on `obj`'s vtable to point to `hook`, saving the original
    /// function pointer for `orig_for`. Safe to call concurrently and repeatedly.
    ///
    /// # Safety
    /// `obj` must be a valid COM interface pointer whose first pointer-sized field
    /// points to a valid vtable with at least `slot + 1` entries.
    pub unsafe fn hook_slot(&self, obj: *mut c_void, slot: usize, hook: *mut c_void) {
        if obj.is_null() || slot >= MAX_SLOT_INDEX || hook.is_null() {
            return;
        }
        let _guard = HOOK_LOCK
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());

        // Re-read the current vtable under the lock (D3D12Core may swap it).
        // SAFETY: Caller guarantees `obj` is a valid COM object starting with a vtable pointer.
        let vt = unsafe { read_vtable(obj) };
        if vt == 0 {
            return;
        }

        let cur_slot = self.slot.load(Ordering::Acquire);
        if cur_slot < 0 {
            self.slot.store(slot as i32, Ordering::Release);
            self.hook.store(hook, Ordering::Release);
        } else if cur_slot as usize != slot {
            return;
        }

        let vt_ptr = vt as *mut *mut c_void;
        // SAFETY: Caller guarantees `vt` has at least `slot + 1` entries.
        let entry_ptr = unsafe { vt_ptr.add(slot) };
        // SAFETY: `entry_ptr` points to a readable/aligned vtable slot entry.
        let current = unsafe { load_slot(entry_ptr as *const *mut c_void) };

        if current == hook {
            // Vtable already carries our hook (e.g. copied from a patched template).
            // Never overwrite an existing exact original recorded for this vtable;
            // `orig_for` resolves through `dynamic[vt]` first, then `canonical_orig`.
            let _ = self.canonical_orig.load(Ordering::Acquire);
            return;
        }

        let writable = is_writable_page(entry_ptr as *const c_void);
        let mut old_prot: u32 = 0;
        if !writable {
            VIRTUAL_PROTECT_CALLS.fetch_add(1, Ordering::Relaxed);
            // SAFETY: `entry_ptr` spans one pointer in the vtable; `old_prot` is writable.
            let ok = unsafe {
                VirtualProtect(
                    entry_ptr as *const c_void,
                    size_of::<*mut c_void>(),
                    PAGE_EXECUTE_READWRITE,
                    &mut old_prot,
                )
            };
            if ok == 0 {
                // Do not mark the slot as hooked and do not record the original.
                return;
            }
        }

        // Publish canonical original (first successful patch) before any reader
        // can observe `hook` in the slot. It remains the fallback for copied
        // patched vtables that were never registered individually.
        if self.canonical_orig.load(Ordering::Acquire).is_null() {
            self.canonical_orig.store(current, Ordering::Release);
        }

        // Always record the exact original for this vtable address. A per-instance
        // heap vtable can be rewritten/reused by D3D12Core with a different original
        // in the same slot (e.g. COPY -> DIRECT); without an exact per-vtable entry
        // `orig_for` would fall back to `canonical_orig` from another state/type.
        self.insert_dynamic(vt, current as usize);

        #[cfg(test)]
        if !writable || is_image_page(entry_ptr as *const c_void) {
            // Journal module-image/static vtable pages (D3D12Core templates)
            // so `reset_for_tests` can restore them between tests. Heap
            // (`MEM_PRIVATE`) vtables may be freed with their object.
            let mut patched = self
                .patched
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            patched.push((entry_ptr as usize, current as usize));
        }

        // SAFETY: `entry_ptr` is an aligned slot and the page is writable (either
        // natively or made so by `VirtualProtect` above).
        unsafe { store_slot(entry_ptr, hook) };

        if !writable {
            let mut tmp_prot: u32 = 0;
            // SAFETY: Restores the previous page protection of `entry_ptr`.
            unsafe {
                VirtualProtect(
                    entry_ptr as *const c_void,
                    size_of::<*mut c_void>(),
                    old_prot,
                    &mut tmp_prot,
                );
            }
        }
    }

    /// Looks up the original function pointer for `obj`'s vtable.
    ///
    /// # Safety
    /// `obj` must be null or a valid COM interface pointer starting with a vtable pointer.
    pub unsafe fn orig_for(&self, obj: *mut c_void) -> *mut c_void {
        // SAFETY: Caller guarantees `obj` is null or a valid COM pointer.
        let vt = unsafe { read_vtable(obj) };
        if vt == 0 {
            return ptr::null_mut();
        }

        let slot = self.slot.load(Ordering::Acquire);
        if slot < 0 || slot as usize >= MAX_SLOT_INDEX {
            return ptr::null_mut();
        }
        let hook = self.hook.load(Ordering::Acquire);
        if hook.is_null() {
            return ptr::null_mut();
        }

        let vt_ptr = vt as *const *mut c_void;
        // SAFETY: `slot` was validated for this COM interface family when the
        // table was first configured; `vt` has at least `slot + 1` entries.
        let cur = unsafe { load_slot(vt_ptr.add(slot as usize)) };
        if cur != hook {
            // Vtable is not hooked in this slot (or unknown): its current entry
            // is its own original function.
            return cur;
        }

        if self.dynamic_count.load(Ordering::Acquire) > 0 {
            let entries = self
                .dynamic
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            if let Some(&(_, orig)) = entries.iter().find(|(v, _)| *v == vt) {
                return orig as *mut c_void;
            }
        }
        self.canonical_orig.load(Ordering::Acquire)
    }

    #[cfg(test)]
    pub(crate) fn reset_for_tests(&self) {
        let _guard = HOOK_LOCK
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());

        // Undo every real/fake vtable slot we patched so subsequent tests see
        // pristine D3D12Core vtables.
        let recorded: Vec<(usize, usize)> = {
            let mut patched = self
                .patched
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            std::mem::take(&mut *patched)
        };
        for (entry_addr, orig) in recorded.into_iter().rev() {
            let entry = entry_addr as *mut *mut c_void;
            let writable = is_writable_page(entry as *const c_void);
            let mut old_prot: u32 = 0;
            if !writable {
                // SAFETY: `entry` is a valid previously patched vtable slot address.
                let ok = unsafe {
                    VirtualProtect(
                        entry as *const c_void,
                        size_of::<*mut c_void>(),
                        PAGE_EXECUTE_READWRITE,
                        &mut old_prot,
                    )
                };
                if ok == 0 {
                    continue;
                }
            }
            // SAFETY: `entry` is an aligned writable vtable slot now.
            unsafe { store_slot(entry, orig as *mut c_void) };
            if !writable {
                let mut tmp_prot: u32 = 0;
                // SAFETY: Restore the page protection observed before the update.
                unsafe {
                    VirtualProtect(
                        entry as *const c_void,
                        size_of::<*mut c_void>(),
                        old_prot,
                        &mut tmp_prot,
                    );
                }
            }
        }

        self.slot.store(-1, Ordering::Relaxed);
        self.hook.store(ptr::null_mut(), Ordering::Relaxed);
        self.canonical_orig.store(ptr::null_mut(), Ordering::Relaxed);
        {
            let mut entries = self
                .dynamic
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            entries.clear();
        }
        self.dynamic_count.store(0, Ordering::Release);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows_sys::Win32::System::Memory::{
        VirtualAlloc, VirtualFree, MEM_RELEASE, MEM_RESERVE, PAGE_READONLY,
    };

    extern "system" fn orig_a() -> u32 {
        11
    }
    extern "system" fn orig_b() -> u32 {
        22
    }
    extern "system" fn hook_fn() -> u32 {
        99
    }

    #[repr(C)]
    struct DummyObj {
        vtbl: *mut *mut c_void,
    }

    #[test]
    fn hooks_multiple_vtables_and_preserves_originals() {
        let _serial = lock_tests();
        let tab = SlotTab::new();
        let mut vt_a = [orig_a as *const () as *mut c_void; 4];
        let mut vt_b = [orig_b as *const () as *mut c_void; 4];
        let mut obj_a = DummyObj {
            vtbl: vt_a.as_mut_ptr(),
        };
        let mut obj_b = DummyObj {
            vtbl: vt_b.as_mut_ptr(),
        };
        let hook_ptr = hook_fn as *const () as *mut c_void;

        // SAFETY: Both dummy objects point to valid 4-slot vtables.
        unsafe {
            tab.hook_slot(&mut obj_a as *mut _ as *mut c_void, 2, hook_ptr);
            // Idempotent repeat.
            tab.hook_slot(&mut obj_a as *mut _ as *mut c_void, 2, hook_ptr);
            tab.hook_slot(&mut obj_b as *mut _ as *mut c_void, 2, hook_ptr);

            assert_eq!(vt_a[2], hook_ptr);
            assert_eq!(vt_b[2], hook_ptr);
            assert_eq!(
                tab.orig_for(&mut obj_a as *mut _ as *mut c_void),
                orig_a as *const () as *mut c_void
            );
            assert_eq!(
                tab.orig_for(&mut obj_b as *mut _ as *mut c_void),
                orig_b as *const () as *mut c_void
            );
        }
        assert_eq!(
            tab.dynamic_count.load(Ordering::Acquire),
            2,
            "every patched vtable must record its exact original"
        );
    }

    #[test]
    fn rejects_mismatched_slot_index_on_same_table() {
        let _serial = lock_tests();
        let tab = SlotTab::new();
        let mut vt = [orig_a as *const () as *mut c_void; 4];
        let mut obj = DummyObj {
            vtbl: vt.as_mut_ptr(),
        };
        let hook_ptr = hook_fn as *const () as *mut c_void;

        // SAFETY: `obj` points to a valid 4-slot vtable.
        unsafe {
            tab.hook_slot(&mut obj as *mut _ as *mut c_void, 1, hook_ptr);
            tab.hook_slot(&mut obj as *mut _ as *mut c_void, 3, hook_ptr);
        }
        assert_eq!(vt[1], hook_ptr);
        assert_eq!(vt[3], orig_a as *const () as *mut c_void);
    }

    #[test]
    fn hooks_hundreds_of_per_instance_heap_vtables_without_limit() {
        let _serial = lock_tests();
        let tab = SlotTab::new();
        let hook_ptr = hook_fn as *const () as *mut c_void;
        let before_vp = virtual_protect_calls();

        const COUNT: usize = 320;
        let mut vtables: Vec<Box<[*mut c_void; 4]>> = Vec::with_capacity(COUNT);
        let mut objects: Vec<DummyObj> = Vec::with_capacity(COUNT);
        for _ in 0..COUNT {
            let mut vt = Box::new([orig_a as *const () as *mut c_void; 4]);
            objects.push(DummyObj {
                vtbl: vt.as_mut_ptr(),
            });
            vtables.push(vt);
        }

        // SAFETY: Every dummy object points to its own live 4-slot heap vtable.
        unsafe {
            for (i, obj) in objects.iter_mut().enumerate() {
                tab.hook_slot(obj as *mut _ as *mut c_void, 2, hook_ptr);
                assert_eq!(vtables[i][2], hook_ptr, "vtable {i} should be hooked");
                assert_eq!(
                    tab.orig_for(obj as *mut _ as *mut c_void),
                    orig_a as *const () as *mut c_void,
                    "vtable {i} resolved a wrong original"
                );
            }
        }
        assert_eq!(
            virtual_protect_calls(),
            before_vp,
            "heap RW vtables must not call VirtualProtect"
        );
    }

    #[test]
    fn copied_patched_vtable_resolves_canonical_original() {
        let _serial = lock_tests();
        let tab = SlotTab::new();
        let mut vt1 = [orig_a as *const () as *mut c_void; 4];
        let mut obj1 = DummyObj {
            vtbl: vt1.as_mut_ptr(),
        };
        let hook_ptr = hook_fn as *const () as *mut c_void;

        // SAFETY: `obj1` points to a valid 4-slot vtable.
        unsafe { tab.hook_slot(&mut obj1 as *mut _ as *mut c_void, 2, hook_ptr) };
        assert_eq!(vt1[2], hook_ptr);

        // D3D12Core copies the already-patched template vtable per instance.
        let mut vt2 = vt1;
        let mut obj2 = DummyObj {
            vtbl: vt2.as_mut_ptr(),
        };
        let before_vp = virtual_protect_calls();
        // SAFETY: `obj2` points to a valid 4-slot vtable copy whose slot already hooks.
        unsafe { tab.hook_slot(&mut obj2 as *mut _ as *mut c_void, 2, hook_ptr) };
        assert_eq!(vt2[2], hook_ptr);
        assert_eq!(
            virtual_protect_calls(),
            before_vp,
            "already-patched vtable must not call VirtualProtect"
        );
        // SAFETY: `obj2` is a valid dummy COM object.
        let orig = unsafe { tab.orig_for(&mut obj2 as *mut _ as *mut c_void) };
        assert_eq!(orig, orig_a as *const () as *mut c_void);
    }

    #[test]
    fn heap_rw_vtable_patches_without_virtual_protect_or_protection_change() {
        let _serial = lock_tests();
        let tab = SlotTab::new();
        let mut vt = [orig_a as *const () as *mut c_void; 4];
        let mut obj = DummyObj {
            vtbl: vt.as_mut_ptr(),
        };
        let hook_ptr = hook_fn as *const () as *mut c_void;

        let mut before_mbi = MEMORY_BASIC_INFORMATION::default();
        // SAFETY: `vt` is a live stack/heap array; `before_mbi` is writable.
        unsafe {
            let q = VirtualQuery(
                vt.as_ptr() as *const c_void,
                &mut before_mbi,
                size_of::<MEMORY_BASIC_INFORMATION>(),
            );
            assert_eq!(q, size_of::<MEMORY_BASIC_INFORMATION>());
        }

        let before_vp = virtual_protect_calls();
        // SAFETY: `obj` points to a valid 4-slot vtable.
        unsafe { tab.hook_slot(&mut obj as *mut _ as *mut c_void, 2, hook_ptr) };
        assert_eq!(vt[2], hook_ptr);
        assert_eq!(
            virtual_protect_calls(),
            before_vp,
            "writable vtable must not call VirtualProtect"
        );
        // SAFETY: `obj` is a valid dummy COM object.
        unsafe {
            assert_eq!(
                tab.orig_for(&mut obj as *mut _ as *mut c_void),
                orig_a as *const () as *mut c_void
            );
        }

        let mut after_mbi = MEMORY_BASIC_INFORMATION::default();
        // SAFETY: `vt` is still live; `after_mbi` is writable.
        unsafe {
            let q = VirtualQuery(
                vt.as_ptr() as *const c_void,
                &mut after_mbi,
                size_of::<MEMORY_BASIC_INFORMATION>(),
            );
            assert_eq!(q, size_of::<MEMORY_BASIC_INFORMATION>());
        }
        assert_eq!(before_mbi.Protect, after_mbi.Protect);
    }

    #[test]
    fn read_only_vtable_uses_virtual_protect_and_restores_protection() {
        let _serial = lock_tests();
        let tab = SlotTab::new();
        let hook_ptr = hook_fn as *const () as *mut c_void;

        // SAFETY: Allocating one RW page from the process heap.
        let base = unsafe {
            VirtualAlloc(
                ptr::null(),
                4096,
                MEM_COMMIT | MEM_RESERVE,
                PAGE_READWRITE,
            )
        };
        assert!(!base.is_null(), "VirtualAlloc failed");

        // Fill the vtable (4 slots) while the page is writable.
        let vt = base as *mut *mut c_void;
        for i in 0..4 {
            // SAFETY: `vt` points to a 4-slot region inside the 4096-byte page.
            unsafe { *vt.add(i) = orig_a as *const () as *mut c_void };
        }
        let mut old_prot: u32 = 0;
        // SAFETY: Page is writable; make it read-only to simulate static .rdata.
        let ok = unsafe {
            VirtualProtect(base, 4096, PAGE_READONLY, &mut old_prot)
        };
        assert_ne!(ok, 0, "VirtualProtect(PAGE_READONLY) failed");

        let mut obj = DummyObj { vtbl: vt };
        let before_vp = virtual_protect_calls();
        // SAFETY: `obj` points to a valid 4-slot vtable inside the allocated page.
        unsafe { tab.hook_slot(&mut obj as *mut _ as *mut c_void, 2, hook_ptr) };
        assert_eq!(
            virtual_protect_calls(),
            before_vp + 1,
            "read-only vtable must call VirtualProtect"
        );
        // SAFETY: Slot 2 is now the hook; read it back with a normal load.
        assert_eq!(unsafe { *vt.add(2) }, hook_ptr);
        // SAFETY: `obj` is valid; orig_for reads the slot atomically.
        unsafe {
            assert_eq!(
                tab.orig_for(&mut obj as *mut _ as *mut c_void),
                orig_a as *const () as *mut c_void
            );
        }

        let mut mbi = MEMORY_BASIC_INFORMATION::default();
        // SAFETY: Page is still allocated; `mbi` is writable.
        let q = unsafe {
            VirtualQuery(base, &mut mbi, size_of::<MEMORY_BASIC_INFORMATION>())
        };
        assert_eq!(q, size_of::<MEMORY_BASIC_INFORMATION>());
        assert_eq!(
            mbi.Protect & 0xFF,
            PAGE_READONLY,
            "original PAGE_READONLY protection must be restored"
        );

        // SAFETY: Free the page allocated above.
        let freed = unsafe { VirtualFree(base, 0, MEM_RELEASE) };
        assert_ne!(freed, 0, "VirtualFree failed");
    }

    #[test]
    fn distinct_originals_use_dynamic_map_and_unregister_falls_back_to_canonical() {
        let _serial = lock_tests();
        let tab = SlotTab::new();
        let mut vt_a = [orig_a as *const () as *mut c_void; 4];
        let mut vt_b = [orig_b as *const () as *mut c_void; 4];
        let mut obj_a = DummyObj {
            vtbl: vt_a.as_mut_ptr(),
        };
        let mut obj_b = DummyObj {
            vtbl: vt_b.as_mut_ptr(),
        };
        let hook_ptr = hook_fn as *const () as *mut c_void;

        // SAFETY: Both dummy objects point to valid 4-slot vtables.
        unsafe {
            tab.hook_slot(&mut obj_a as *mut _ as *mut c_void, 2, hook_ptr);
            tab.hook_slot(&mut obj_b as *mut _ as *mut c_void, 2, hook_ptr);
            assert_eq!(
                tab.orig_for(&mut obj_a as *mut _ as *mut c_void),
                orig_a as *const () as *mut c_void
            );
            assert_eq!(
                tab.orig_for(&mut obj_b as *mut _ as *mut c_void),
                orig_b as *const () as *mut c_void
            );
        }
        let vt_b_addr = vt_b.as_mut_ptr() as usize;
        tab.unregister_vtable(vt_b_addr);
        assert_eq!(
            tab.dynamic_count.load(Ordering::Acquire),
            1,
            "only the canonical vtable entry remains after unregistering vt_b"
        );
        // After unregistering the non-canonical override, the vtable falls back
        // to the canonical original (heap reuse / destroyed list cleanup).
        // SAFETY: `obj_b` still points to a valid 4-slot vtable.
        unsafe {
            assert_eq!(
                tab.orig_for(&mut obj_b as *mut _ as *mut c_void),
                orig_a as *const () as *mut c_void
            );
        }
    }

    #[test]
    fn reused_vtable_pointer_updates_exact_original_for_new_content() {
        let _serial = lock_tests();
        let tab = SlotTab::new();
        let mut vt = [orig_a as *const () as *mut c_void; 4];
        let mut obj = DummyObj {
            vtbl: vt.as_mut_ptr(),
        };
        let hook_ptr = hook_fn as *const () as *mut c_void;

        // SAFETY: `obj` points to a valid 4-slot vtable.
        unsafe {
            tab.hook_slot(&mut obj as *mut _ as *mut c_void, 2, hook_ptr);
            assert_eq!(
                tab.orig_for(&mut obj as *mut _ as *mut c_void),
                orig_a as *const () as *mut c_void
            );

            // Same vtable address/object memory is reused (COPY -> DIRECT) and
            // D3D12Core rewrites the slot contents with a different original.
            vt[2] = orig_b as *const () as *mut c_void;
            tab.hook_slot(&mut obj as *mut _ as *mut c_void, 2, hook_ptr);
            assert_eq!(vt[2], hook_ptr);
            assert_eq!(
                tab.orig_for(&mut obj as *mut _ as *mut c_void),
                orig_b as *const () as *mut c_void,
                "reused vtable must resolve its new exact original"
            );

            // And after unregister + a fresh rewrite (release -> new object at
            // the same heap address), it must not resolve the stale original.
            tab.unregister_vtable(vt.as_mut_ptr() as usize);
            vt[2] = orig_a as *const () as *mut c_void;
            assert_eq!(vt[2], orig_a as *const () as *mut c_void);
            tab.hook_slot(&mut obj as *mut _ as *mut c_void, 2, hook_ptr);
            assert_eq!(
                tab.orig_for(&mut obj as *mut _ as *mut c_void),
                orig_a as *const () as *mut c_void
            );
        }
    }

    #[test]
    fn unknown_vtable_fallback_reads_its_own_slot() {
        let _serial = lock_tests();
        let tab = SlotTab::new();
        let mut vt_a = [orig_a as *const () as *mut c_void; 4];
        let mut vt_c = [orig_b as *const () as *mut c_void; 4];
        let mut obj_a = DummyObj {
            vtbl: vt_a.as_mut_ptr(),
        };
        let mut obj_c = DummyObj {
            vtbl: vt_c.as_mut_ptr(),
        };
        let hook_ptr = hook_fn as *const () as *mut c_void;

        // SAFETY: Both dummy objects point to valid 4-slot vtables.
        unsafe {
            tab.hook_slot(&mut obj_a as *mut _ as *mut c_void, 2, hook_ptr);
            assert_eq!(
                tab.orig_for(&mut obj_c as *mut _ as *mut c_void),
                orig_b as *const () as *mut c_void
            );
        }
    }
}
