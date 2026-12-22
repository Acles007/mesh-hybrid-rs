//! Thread-safe COM vtable slot patching table (`SlotTab`).
//!
//! Mirrors `refs/mesh-hybrid-cpp/src/proxy/proxy.cpp:467-555`:
//! - Patches a single slot once per distinct vtable pointer (up to 128 vtables).
//! - Lock-free `orig_for` lookup indexed by the live object's vtable pointer.
//! - Uses `VirtualProtect` to temporarily make the target slot writable.

use core::ffi::c_void;
use core::mem::size_of;
use core::ptr;
use core::sync::atomic::{AtomicI32, AtomicPtr, AtomicUsize, Ordering};
use std::sync::{Mutex, Once, OnceLock};

use windows_sys::Win32::Foundation::HMODULE;
use windows_sys::Win32::System::LibraryLoader::{
    GetModuleHandleExW, GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS, GET_MODULE_HANDLE_EX_FLAG_PIN,
};
use windows_sys::Win32::System::Memory::{VirtualProtect, PAGE_EXECUTE_READWRITE};

pub const MAX_VTABLES: usize = 128;
const MAX_SLOT_INDEX: usize = 512;

static HOOK_LOCK: Mutex<()> = Mutex::new(());
static PIN_ONCE: OnceLock<()> = OnceLock::new();

/// Number of times a brand-new vtable had to be dropped because every
/// `MAX_VTABLES` slot of a [`SlotTab`] was already occupied. Exposed so tests
/// and diagnostics can detect silent hook coverage loss.
static OVERFLOW_COUNT: AtomicUsize = AtomicUsize::new(0);
static OVERFLOW_WARN_ONCE: Once = Once::new();

/// Returns how many distinct vtable registrations were rejected due to a full
/// [`SlotTab`] since process start.
#[inline]
#[allow(dead_code)]
pub fn overflow_count() -> usize {
    OVERFLOW_COUNT.load(Ordering::Acquire)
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
            OVERFLOW_COUNT.fetch_add(1, Ordering::Release);
            OVERFLOW_WARN_ONCE.call_once(|| {
                eprintln!(
                    "[mesh-hybrid] warning: SlotTab capacity ({MAX_VTABLES}) exceeded; \
                     some COM vtables are not hooked"
                );
            });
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
    fn overflow_beyond_max_vtables_is_counted_and_capacity_is_generous() {
        const { assert!(MAX_VTABLES >= 64) };
        let tab = SlotTab::new();
        let before = overflow_count();

        // Allocate one distinct 4-slot vtable per object (leaked Box arrays stay alive
        // while the local SlotTab references their addresses).
        let mut vtables: Vec<Box<[*mut c_void; 4]>> = Vec::with_capacity(MAX_VTABLES + 1);
        let mut objects: Vec<DummyObj> = Vec::with_capacity(MAX_VTABLES + 1);
        for _ in 0..=MAX_VTABLES {
            let mut vt = Box::new([orig_a as *const () as *mut c_void; 4]);
            objects.push(DummyObj {
                vtbl: vt.as_mut_ptr(),
            });
            vtables.push(vt);
        }
        let hook_ptr = hook_fn as *const () as *mut c_void;

        // SAFETY: Every dummy object points to its own live 4-slot vtable.
        unsafe {
            for (i, obj) in objects.iter_mut().enumerate() {
                tab.hook_slot(obj as *mut _ as *mut c_void, 2, hook_ptr);
                let slot2 = vtables[i][2];
                if i < MAX_VTABLES {
                    assert_eq!(slot2, hook_ptr, "vtable {i} should be hooked");
                } else {
                    assert_eq!(
                        slot2,
                        orig_a as *const () as *mut c_void,
                        "vtable beyond MAX_VTABLES must remain untouched"
                    );
                }
            }
        }
        assert_eq!(tab.count.load(Ordering::Acquire), MAX_VTABLES);
        assert_eq!(overflow_count(), before + 1);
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
