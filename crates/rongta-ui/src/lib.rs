//! `wrongta_ui.dll` - UniDrv OEM user-interface plug-in.
//!
//! Windows loads this DLL from the printer driver's OEM configuration file
//! (`[OEMFiles] OEMConfigFile1=wrongta_ui.dll`) and asks it for extra pages on
//! the printer property sheet. The page lists every setting from
//! [`rongta_settings`], reads the current value from the settings profile
//! of the user who opened the page (the INI files in `%APPDATA%\Wrongta`
//! the GUI and the tool use, through `rongta_app`) and writes validated
//! changes back there. The old port monitor's registry store
//! (`HKLM\SOFTWARE\wrongta\Ports`) is neither read nor written. Only a
//! queue on exactly one port of a connected Rongta printer can be edited;
//! pooled, foreign and remote ports are shown read-only. Secret settings
//! are never shown or stored.
//!
//! The Win32/COM glue is Windows-only. The dialog template and the setting
//! list are platform independent so they can be tested on the host, and so is
//! the access to the settings profile.

pub mod model;
pub mod policy;
pub mod profile;
#[cfg_attr(not(windows), allow(dead_code))]
mod state;
pub mod template;

#[cfg(windows)]
mod oemui;

#[cfg(windows)]
pub use oemui::{DllCanUnloadNow, DllGetClassObject};
