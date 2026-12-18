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

pub mod gpd;
pub mod models;

#[cfg(windows)]
pub mod install;

pub use gpd::{generate_gpd, GpdConfig};
pub use models::{DriverVariant, Model, DRIVER_VARIANTS, MODELS};
