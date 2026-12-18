//! `rongta-ui.dll` - UniDrv OEM user-interface plug-in.
//!
//! Windows loads this DLL from the printer driver's OEM configuration file
//! (`[OEMFiles] OEMConfigFile1=rongta_ui.dll`) and asks it for extra pages on
//! the printer property sheet. The page lists every setting from
//! [`rongta_settings`], reads the current value from the port monitor's
//! registry key and writes changes back there.
//!
//! The Win32/COM glue is Windows-only. The dialog template and the setting
//! list are platform independent so they can be tested on the host.

pub mod model;
pub mod template;

#[cfg(windows)]
mod oemui;

#[cfg(windows)]
pub use oemui::{DllCanUnloadNow, DllGetClassObject};
