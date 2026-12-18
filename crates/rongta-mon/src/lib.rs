//! Rongta USB port monitor (`rongta_mon.dll`).
//!
//! Replacement for the original `RongtaUSBMon.dll` (x86/x64/ARM64). It is a
//! user-mode port monitor that exposes one port per physical USB printer and
//! talks to the printer through `usbprint.sys`.
//!
//! This crate is built only as a `cdylib`; its single export is
//! `InitializePrintMonitor2`. The registry layout and helpers that other
//! programs share with the monitor live in `rongta-monreg`.
//!
//! # What changed with respect to the original
//!
//! * Ports are keyed by a stable device identity (serial number, or USB
//!   instance path when the device has no unique serial). The original
//!   mapped a port index to the first device with a matching VID/PID, so two
//!   identical printers always resolved to the same physical unit.
//! * Every open port owns its own device handle and holds the cross-process
//!   device lock from `StartDocPort` to `EndDocPort`, so the GUI or the CLI
//!   cannot interleave output with a job. The lock is cooperative (any local
//!   user can open it), so it can only delay printing: when it cannot be
//!   opened, or two consecutive waits for it time out, the job is printed
//!   without it.
//! * Spooler calls (`OpenPrinter`, `SetJob`, `ClosePrinter`) go to the router
//!   in `spoolss.dll`, never through the RPC client in `winspool.drv`.
//! * Writes report exactly how many bytes reached the printer, so the
//!   spooler never resends data after a partial write.
//! * Enumeration is dynamic: every connected printer appears as a port, so a
//!   queue can be created for each one without manually adding ports first.
//! * Every entry point contains panics and validates its handles; XcvData
//!   changes require `SERVER_ACCESS_ADMINISTER`.
//!
//! On other platforms only the platform-independent logic is compiled (and
//! unit-tested).

// On non-Windows hosts only the tests use the portable logic.
#[cfg_attr(not(windows), allow(dead_code))]
mod logic;

#[cfg(windows)]
mod monitor;
#[cfg(windows)]
mod port;
