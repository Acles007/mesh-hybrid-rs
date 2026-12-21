//! Thread-safe COM vtable slot patching table (`SlotTab`).
//!
//! Mirrors `refs/mesh-hybrid-cpp/src/proxy/proxy.cpp:467-555`:
//! - Patches a single slot once per distinct vtable pointer (up to 16 vtables).
//! - Lock-free `orig_for` lookup indexed by the live object's vtable pointer.
//! - Uses `VirtualProtect` to temporarily make the target slot writable.

use core::ffi::c_void;
use core::mem::size_of;
use core::ptr;
use core::sync::atomic::{AtomicI32, AtomicPtr, AtomicUsize, Ordering};
use std::sync::{Mutex, OnceLock};

use windows_sys::Win32::Foundation::HMODULE;
use windows_sys::Win32::System::LibraryLoader::{
    GetModuleHandleExW, GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS, GET_MODULE_HANDLE_EX_FLAG_PIN,
};
use windows_sys::Win32::System::Memory::{VirtualProtect, PAGE_EXECUTE_READWRITE};

pub const MAX_VTABLES: usize = 16;
const MAX_SLOT_INDEX: usize = 512;

static HOOK_LOCK: Mutex<()> = Mutex::new(());
static PIN_ONCE: OnceLock<()> = OnceLock::new();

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

/// Per-hook table mapping up to `MAX_VTABLES` distinct vtable pointers to their
/// original function pointers for a single COM slot index.
pub struct SlotTab {
    vt: [AtomicPtr<*mut c_void>; MAX_VTABLES],
    orig: [AtomicPtr<c_void>; MAX_VTABLES],
    slot: AtomicI32,
    hook: AtomicPtr<c_void>,
    count: AtomicUsize,
}

impl SlotTab {
    pub const fn new() -> Self {
        Self {
            vt: [const { AtomicPtr::new(ptr::null_mut()) }; MAX_VTABLES],
            orig: [const { AtomicPtr::new(ptr::null_mut()) }; MAX_VTABLES],
            slot: AtomicI32::new(-1),
            hook: AtomicPtr::new(ptr::null_mut()),
            count: AtomicUsize::new(0),
        }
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
        // SAFETY: Caller guarantees `obj` is a valid COM object starting with a vtable pointer.
        let vt = unsafe { *(obj as *mut *mut *mut c_void) };
        if vt.is_null() {
            return;
        }

        let _guard = match HOOK_LOCK.lock() {
            Ok(g) => g,
            Err(poisoned) => poisoned.into_inner(),
        };

        let cur = self.slot.load(Ordering::Relaxed);
        if cur < 0 {
            self.slot.store(slot as i32, Ordering::Release);
            self.hook.store(hook, Ordering::Release);
        } else if cur as usize != slot {
            return;
        }

        let n = self.count.load(Ordering::Relaxed);
        for slot_vt in self.vt.iter().take(n) {
            if slot_vt.load(Ordering::Relaxed) == vt {
                return;
            }
        }
        if n >= MAX_VTABLES {
            return;
        }

        // SAFETY: Caller guarantees `vt` has at least `slot + 1` entries.
        let entry_ptr = unsafe { vt.add(slot) };
        // SAFETY: `entry_ptr` points to a readable vtable slot entry.
        let current_fn = unsafe { *entry_ptr };
        if current_fn == hook {
            return;
        }

        let mut old_prot: u32 = 0;
        // SAFETY: `entry_ptr` spans one pointer in the vtable; `old_prot` is writable.
        let ok = unsafe {
            VirtualProtect(
                entry_ptr as *mut c_void,
                size_of::<*mut c_void>(),
                PAGE_EXECUTE_READWRITE,
                &mut old_prot,
            )
        };
        if ok == 0 {
            return;
        }

        self.vt[n].store(vt, Ordering::Relaxed);
        self.orig[n].store(current_fn, Ordering::Relaxed);
        // SAFETY: `entry_ptr` was just marked `PAGE_EXECUTE_READWRITE` by `VirtualProtect`.
        unsafe { *entry_ptr = hook };

        let mut tmp_prot: u32 = 0;
        // SAFETY: Restores the previous page protection of `entry_ptr`.
        unsafe {
            VirtualProtect(
                entry_ptr as *mut c_void,
                size_of::<*mut c_void>(),
                old_prot,
                &mut tmp_prot,
            );
        }

        self.count.store(n + 1, Ordering::Release);
    }

    /// Looks up the original function pointer for `obj`'s vtable.
    ///
    /// # Safety
    /// `obj` must be null or a valid COM interface pointer starting with a vtable pointer.
    pub unsafe fn orig_for(&self, obj: *mut c_void) -> *mut c_void {
        if obj.is_null() {
            return ptr::null_mut();
        }
        // SAFETY: Caller guarantees `obj` is a valid COM object starting with a vtable pointer.
        let vt = unsafe { *(obj as *mut *mut *mut c_void) };
        if vt.is_null() {
            return ptr::null_mut();
        }

        let n = self.count.load(Ordering::Acquire);
        for i in 0..n {
            if self.vt[i].load(Ordering::Relaxed) == vt {
                return self.orig[i].load(Ordering::Relaxed);
            }
        }

        // Unknown vtable fallback: if its own slot is not our hook, that is its original.
        let slot = self.slot.load(Ordering::Acquire);
        let hook = self.hook.load(Ordering::Acquire);
        if slot >= 0 && (slot as usize) < MAX_SLOT_INDEX {
            // SAFETY: Slot index was previously validated for this COM interface family.
            let cand = unsafe { *vt.add(slot as usize) };
            if !cand.is_null() && cand != hook {
                return cand;
            }
        }

        if n == 1 {
            return self.orig[0].load(Ordering::Relaxed);
        }
        ptr::null_mut()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
        assert_eq!(tab.count.load(Ordering::Acquire), 2);
    }

    #[test]
    fn rejects_mismatched_slot_index_on_same_table() {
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
    fn unknown_vtable_fallback_reads_its_own_slot() {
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
