//! Object contexts — the Rust equivalent of `WDF_DECLARE_CONTEXT_TYPE_WITH_NAME`.
//!
//! `crates/wdk` ships no context support at all, and the WDF C macro cannot be reused
//! from Rust: it allocates the `WDF_OBJECT_CONTEXT_TYPE_INFO` in a named linker
//! section that the framework walks at load to hand out `UniqueType` identities. A
//! Rust static lives in an ordinary section, so it has to carry its own identity —
//! which is why the macro below takes the static's address as `UniqueType` (the same
//! shape a shipped Rust UMDF driver uses, and the shape this milestone's device
//! context relies on).
//!
//! The context memory itself is still allocated and freed by the framework: it is
//! requested through `WDF_OBJECT_ATTRIBUTES.ContextTypeInfo` at object creation and
//! is valid until the object is deleted. [`ContextTypeInfo::get`] only ever borrows
//! it.

use core::cell::UnsafeCell;
use core::marker::PhantomData;
use core::mem::size_of;

use wdk_sys::{
    PCWDF_OBJECT_CONTEXT_TYPE_INFO, PFN_WDF_OBJECT_CONTEXT_CLEANUP, ULONG, WDF_OBJECT_ATTRIBUTES,
    WDF_OBJECT_CONTEXT_TYPE_INFO, WDF_SYNCHRONIZATION_SCOPE, WDFOBJECT,
    call_unsafe_wdf_function_binding,
};

/// One declared WDF object-context type; the storage the framework reads.
///
/// Declare one with [`wdf_declare_context_type!`] rather than constructing it by hand:
/// the `UniqueType` identity has to be the static's own address.
#[repr(transparent)]
pub struct ContextTypeInfo<T> {
    info: UnsafeCell<WDF_OBJECT_CONTEXT_TYPE_INFO>,
    _context: PhantomData<T>,
}

// SAFETY: the framework writes `UniqueType` once, at load, before any device exists;
// after that the structure is read-only, and every access goes through a shared
// reference to the static.
unsafe impl<T> Sync for ContextTypeInfo<T> {}

impl<T> ContextTypeInfo<T> {
    /// Build the type info for `T`. Called from a `static` initialiser by the macro.
    ///
    /// # Safety
    /// `unique_type` must stay valid for the life of the program; the macro passes the
    /// address of the static it is defining, which does.
    #[must_use]
    pub const unsafe fn new(
        context_name: &'static [u8],
        unique_type: *const WDF_OBJECT_CONTEXT_TYPE_INFO,
    ) -> Self {
        Self {
            info: UnsafeCell::new(WDF_OBJECT_CONTEXT_TYPE_INFO {
                Size: size_of::<WDF_OBJECT_CONTEXT_TYPE_INFO>() as ULONG,
                ContextName: context_name.as_ptr().cast(),
                ContextSize: size_of::<T>(),
                UniqueType: unique_type,
                EvtDriverGetUniqueContextType: None,
            }),
            _context: PhantomData,
        }
    }

    /// The pointer WDF takes in `WDF_OBJECT_ATTRIBUTES.ContextTypeInfo` and in
    /// `WdfObjectGetTypedContextWorker`.
    #[must_use]
    pub fn as_ptr(&self) -> PCWDF_OBJECT_CONTEXT_TYPE_INFO {
        self.info.get().cast_const()
    }

    /// `WDF_OBJECT_ATTRIBUTES_INIT_CONTEXT_TYPE` plus the two fields the C++ sets:
    /// `ExecutionLevel`/`SynchronizationScope` are *not* left at zero, because zero is
    /// `WdfExecutionLevelInvalid`/`WdfSynchronizationScopeInvalid` and `WdfDeviceCreate`
    /// rejects that with `0xC0200209` (the trap the M1 spike measured).
    #[must_use]
    pub fn attributes(
        &self,
        cleanup: PFN_WDF_OBJECT_CONTEXT_CLEANUP,
        synchronization_scope: WDF_SYNCHRONIZATION_SCOPE,
    ) -> WDF_OBJECT_ATTRIBUTES {
        WDF_OBJECT_ATTRIBUTES {
            Size: size_of::<WDF_OBJECT_ATTRIBUTES>() as ULONG,
            EvtCleanupCallback: cleanup,
            ExecutionLevel: wdk_sys::_WDF_EXECUTION_LEVEL::WdfExecutionLevelInheritFromParent,
            SynchronizationScope: synchronization_scope,
            ContextTypeInfo: self.as_ptr(),
            ..WDF_OBJECT_ATTRIBUTES::default()
        }
    }

    /// The context the framework allocated on `object`, or `None` when the object was
    /// created without this context type.
    ///
    /// The returned borrow is tied to `object`'s lifetime by the caller's `unsafe`
    /// contract, not by the compiler: the framework frees the memory when the object is
    /// deleted, so the reference must not outlive it.
    ///
    /// # Safety
    /// `object` must be a live framework object created with this context type, and the
    /// caller must not hold another `&mut T` to the same context.
    #[must_use]
    pub unsafe fn get<'a>(&self, object: WDFOBJECT) -> Option<&'a mut T> {
        // SAFETY: the caller's contract.
        unsafe { self.get_raw(object).as_mut() }
    }

    /// The context as a raw pointer, for the code that runs on a thread of its own.
    ///
    /// The read path's thread holds this across queue callbacks, where a `&mut` borrow
    /// cannot be asserted: the queue callbacks lend `&mut T` for the duration of one
    /// callback, and the thread is running at the same time. Every access through this
    /// pointer is therefore a **place expression** (`(*ptr).field`), never a reference to
    /// the whole context, and the fields the thread touches are either atomics or state
    /// only that thread owns while it runs.
    ///
    /// # Safety
    /// `object` must be live for as long as the pointer is used, and the caller must
    /// respect the aliasing and data-race rules for every field it touches.
    #[must_use]
    pub unsafe fn get_raw(&self, object: WDFOBJECT) -> *mut T {
        // SAFETY: the caller guarantees the object carries this context type.
        unsafe {
            (call_unsafe_wdf_function_binding!(
                WdfObjectGetTypedContextWorker,
                object,
                self.as_ptr()
            )) as *mut T
        }
    }

    /// The size WDF will allocate, for the tests that pin the declaration to the struct.
    #[must_use]
    pub const fn context_size(&self) -> usize {
        size_of::<T>()
    }
}

/// Declare a WDF object-context type, like `WDF_DECLARE_CONTEXT_TYPE_WITH_NAME`.
///
/// ```ignore
/// #[repr(C)]
/// pub struct DeviceContext { /* ... */ }
/// htsvsp_wdf::wdf_declare_context_type!(pub static DEVICE_CONTEXT: DeviceContext);
/// ```
///
/// The generated static is the only handle WDF needs: pass it to
/// [`ContextTypeInfo::attributes`] when creating the object and to
/// [`ContextTypeInfo::get`] when reading the context back.
#[macro_export]
macro_rules! wdf_declare_context_type {
    ($(#[$meta:meta])* $vis:vis static $name:ident: $ty:ty) => {
        $(#[$meta])*
        $vis static $name: $crate::context::ContextTypeInfo<$ty> = {
            // SAFETY: the identity is the static's own address, which outlives the
            // program, and `ContextTypeInfo` is `repr(transparent)` over the structure
            // WDF reads, so the cast names the same memory.
            unsafe {
                $crate::context::ContextTypeInfo::new(
                    ::core::concat!(::core::stringify!($ty), "\0").as_bytes(),
                    &$name as *const $crate::context::ContextTypeInfo<$ty>
                        as *const $crate::wdk_sys::WDF_OBJECT_CONTEXT_TYPE_INFO,
                )
            }
        };
    };
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::nt::NTSTATUS;

    #[repr(C)]
    struct DemoContext {
        counter: u32,
        handle: usize,
    }

    wdf_declare_context_type!(static DEMO_CONTEXT: DemoContext);

    #[test]
    fn the_declaration_reports_the_struct_size_and_name() {
        assert_eq!(DEMO_CONTEXT.context_size(), size_of::<DemoContext>());
        // SAFETY: reading the immutable type info of a static.
        let info = unsafe { &*DEMO_CONTEXT.as_ptr() };
        assert_eq!(info.ContextSize, size_of::<DemoContext>());
        assert_eq!(
            info.Size as usize,
            size_of::<WDF_OBJECT_CONTEXT_TYPE_INFO>()
        );
        assert_eq!(info.ContextName, c"DemoContext".as_ptr().cast());
    }

    #[test]
    fn the_identity_is_the_static_itself() {
        // Two context types must never share a `UniqueType`, and it must not be null:
        // the framework uses it as the per-type identity.
        // SAFETY: as above.
        let info = unsafe { &*DEMO_CONTEXT.as_ptr() };
        assert!(!info.UniqueType.is_null());
        assert_eq!(
            info.UniqueType as *const ContextTypeInfo<DemoContext>,
            &DEMO_CONTEXT as *const _
        );
    }

    #[test]
    fn the_attributes_register_the_context_and_do_not_leave_the_invalid_zeros() {
        let attributes = DEMO_CONTEXT.attributes(
            None,
            wdk_sys::_WDF_SYNCHRONIZATION_SCOPE::WdfSynchronizationScopeDevice,
        );
        assert_eq!(attributes.ContextTypeInfo, DEMO_CONTEXT.as_ptr());
        assert_eq!(
            attributes.SynchronizationScope,
            wdk_sys::_WDF_SYNCHRONIZATION_SCOPE::WdfSynchronizationScopeDevice
        );
        assert_ne!(
            attributes.ExecutionLevel,
            wdk_sys::_WDF_EXECUTION_LEVEL::WdfExecutionLevelInvalid
        );
        assert_eq!(attributes.Size as usize, size_of::<WDF_OBJECT_ATTRIBUTES>());
        // A context-less `Size`/`ContextTypeInfo` pair is the silent failure the spike
        // measured (`0xC0200209`), so the two sizes must agree with the bindings.
        let _: Option<NTSTATUS> = None;
    }
}
