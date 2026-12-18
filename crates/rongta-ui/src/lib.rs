//! `rongta-ui.dll` - UniDrv OEM user-interface plug-in.
//!
//! Windows loads this DLL from the printer driver's OEM configuration file
//! (`[OEMFiles] OEMConfigFile1=rongta_ui.dll`) and asks it for extra pages on
//! the printer property sheet. The page lists every setting from
//! [`rongta_settings`], reads the current value from the port monitor's
//! per-port registry key (through [`rongta_monreg::registry`]) and writes
//! validated changes back there. Only a queue on exactly one registered
//! RongtaUSB port can be edited; pooled, foreign and remote ports are shown
//! read-only. Secret settings are never shown or stored.
//!
//! The Win32/COM glue is Windows-only. The dialog template and the setting
//! list are platform independent so they can be tested on the host.

pub mod model;
pub mod policy;
#[cfg_attr(not(windows), allow(dead_code))]
mod state;
pub mod template;

#[cfg(windows)]
mod oemui;

#[cfg(windows)]
pub use oemui::{DllCanUnloadNow, DllGetClassObject};
