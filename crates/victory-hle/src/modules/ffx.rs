//! `amd_fidelityfx_loader_xbox.dll`: the title's FidelityFX loader, through
//! which it makes and runs its temporal upscaler.
//!
//! The title ships the loader and the upscaler library behind it; their
//! programs are the console's. Served here instead, the title's four
//! calls go to `victory_gpu::upscale`, which runs the host's upscaler on
//! the title's frames.
#![allow(non_snake_case, clippy::not_unsafe_ptr_arg_deref)]

use std::ffi::c_void;

use crate::{HleModule, hle_export};

#[cfg(windows)]
type Header = victory_gpu::upscale::Header;
#[cfg(not(windows))]
type Header = c_void;

/// No upscaler without a host GPU: the API's "no provider".
#[cfg(not(windows))]
const NO_PROVIDER: u32 = 4;

extern "C" fn ffxCreateContext(context: *mut *mut c_void, desc: *mut Header, _memory: *const c_void) -> u32 {
    #[cfg(windows)]
    // SAFETY: the title's arguments, as the API takes them.
    unsafe {
        victory_gpu::upscale::title_create(context, desc)
    }
    #[cfg(not(windows))]
    {
        let _ = (context, desc);
        NO_PROVIDER
    }
}

extern "C" fn ffxDestroyContext(context: *mut *mut c_void, _memory: *const c_void) -> u32 {
    #[cfg(windows)]
    // SAFETY: as above.
    unsafe {
        victory_gpu::upscale::title_destroy(context)
    }
    #[cfg(not(windows))]
    {
        let _ = context;
        NO_PROVIDER
    }
}

extern "C" fn ffxConfigure(_context: *mut *mut c_void, _desc: *const Header) -> u32 {
    0
}

extern "C" fn ffxQuery(context: *mut *mut c_void, desc: *mut Header) -> u32 {
    #[cfg(windows)]
    // SAFETY: as above.
    unsafe {
        victory_gpu::upscale::title_query(context, desc)
    }
    #[cfg(not(windows))]
    {
        let _ = (context, desc);
        NO_PROVIDER
    }
}

extern "C" fn ffxDispatch(context: *mut *mut c_void, desc: *const Header) -> u32 {
    #[cfg(windows)]
    // SAFETY: as above.
    unsafe {
        victory_gpu::upscale::title_dispatch(context, desc)
    }
    #[cfg(not(windows))]
    {
        let _ = (context, desc);
        NO_PROVIDER
    }
}

pub(crate) fn module() -> HleModule {
    HleModule {
        name: "ffx",
        dlls: &["amd_fidelityfx_loader_xbox.dll"],
        exports: vec![
            hle_export!(ffxCreateContext),
            hle_export!(ffxDestroyContext),
            hle_export!(ffxConfigure),
            hle_export!(ffxQuery),
            hle_export!(ffxDispatch),
        ],
    }
}
