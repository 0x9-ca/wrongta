//! Windows driver and queue installation.
//!
//! The vendor package installs a UniDrv minidriver (GPD + OEM UI/render DLLs)
//! plus its own USB port monitor. This crate keeps the inbox Microsoft
//! components (`UNIDRV.DLL`, `UNIDRVUI.DLL`, `UNIRES.DLL`), installs our port
//! monitor, generates a GPD from [`rongta_settings`], and creates one normal
//! Windows print queue per connected printer.
//!
//! On non-Windows hosts only the platform-independent GPD/model code is
//! compiled; this is what the tests exercise.

pub mod arch;
pub mod gpd;
pub mod models;
pub mod queues;
pub mod wide;

#[cfg(windows)]
pub mod install;
#[cfg(windows)]
mod secure_fs;

pub use gpd::{generate_gpd, GpdConfig};

/// Restrict where Windows looks for DLLs loaded by name at run time to
/// System32, so a DLL planted next to the program (or in the current
/// directory) is never loaded. Both programs that can run elevated to
/// install the driver (`rongta-tool` and `rongta-gui`) call this first
/// thing in `main`.
///
/// Failures of `SetDllDirectoryW`/`SetDefaultDllDirectories` are ignored
/// (the default search order then stays in effect).
///
/// This runs after the loader has resolved the static imports. Those are
/// protected only by the linker's `/DEPENDENTLOADFLAG:0x800`, which
/// `.cargo/config.toml` sets for MSVC targets (the loader honours it on
/// Windows 10 1607 and later); every release is built for an MSVC target
/// and CI rejects binaries without the flag. A build for a
/// `windows-gnu` target lacks it and loads non-KnownDLL imports (such as
/// `dwmapi.dll` or `uxtheme.dll`) from its own folder first, so such a
/// build must never be run elevated from a folder other users can write.
#[cfg(windows)]
pub fn harden_dll_search() {
    use windows_sys::Win32::System::LibraryLoader::{
        SetDefaultDllDirectories, SetDllDirectoryW, LOAD_LIBRARY_SEARCH_SYSTEM32,
    };
    let empty = [0u16];
    // SAFETY: both calls only change process-wide loader settings; the
    // string is NUL-terminated and outlives the call. Failure leaves the
    // default search order, which is not worse than before.
    unsafe {
        SetDllDirectoryW(empty.as_ptr());
        SetDefaultDllDirectories(LOAD_LIBRARY_SEARCH_SYSTEM32);
    }
}
pub use models::{DriverVariant, Model, DRIVER_VARIANTS, MODELS};
