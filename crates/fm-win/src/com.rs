use std::marker::PhantomData;

use windows::Win32::System::Com::{
    COINIT_APARTMENTTHREADED, COINIT_DISABLE_OLE1DDE, CoInitializeEx, CoUninitialize,
};

/// COM for the current thread, until dropped.
pub(crate) struct Apartment(PhantomData<*const ()>);

impl Apartment {
    pub(crate) fn enter() -> windows::core::Result<Self> {
        // SAFETY: Fails if the thread is in another kind of apartment. Otherwise `drop`
        // balances this call on the same thread.
        unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE) }.ok()?;
        Ok(Self(PhantomData))
    }
}

impl Drop for Apartment {
    fn drop(&mut self) {
        // SAFETY: `enter` succeeded on this thread; the type does not leave its thread.
        unsafe { CoUninitialize() };
    }
}
