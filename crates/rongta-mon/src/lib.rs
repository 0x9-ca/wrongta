//! Rongta USB port monitor.
//!
//! Replacement for the original `RongtaUSBMon.dll` (x86/x64/ARM64). It is a
//! user-mode port monitor that exposes one port per physical USB printer and
//! talks to the printer through `usbprint.sys`.
//!
//! # What changed with respect to the original
//!
//! * Ports are keyed by a stable device identity (serial number, or USB
//!   instance path when the device has no serial). The original mapped a port
//!   index to the first device with a matching VID/PID, so two identical
//!   printers always resolved to the same physical unit.
//! * Every open port owns its own device handle. There is no process-wide
//!   "current printer".
//! * Writes are completed fully (short writes are retried) and overlapped I/O
//!   waits on the operation event instead of the file handle.
//! * Enumeration is dynamic: every connected printer appears as a port, so a
//!   queue can be created for each one without manually adding ports first.
//!
//! This crate only contains code for Windows. On other platforms it compiles
//! to an empty library so the workspace can still be tested.

#[cfg(windows)]
mod monitor;
#[cfg(windows)]
mod port;
#[cfg(windows)]
pub mod registry;

#[cfg(windows)]
pub use monitor::InitializePrintMonitor2;
