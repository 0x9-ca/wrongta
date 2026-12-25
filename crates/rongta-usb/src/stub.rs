//! Non-Windows placeholder.
//!
//! USB printing is only implemented on Windows because the shipped driver
//! stack talks to `usbprint.sys` through SetupAPI. On other platforms the
//! crate still compiles so the protocol and tooling crates can be tested.

use std::io;
use std::time::Duration;

use crate::{NotAllowedPrinter, OptInError, UsbPrinter};

fn unsupported() -> io::Error {
    io::Error::new(
        io::ErrorKind::Unsupported,
        "USB printer support is only implemented on Windows",
    )
}

pub fn enumerate(_skip_failed: bool) -> io::Result<Vec<UsbPrinter>> {
    Err(unsupported())
}

pub fn not_allowed_printers() -> io::Result<Vec<NotAllowedPrinter>> {
    Err(unsupported())
}

pub fn read_opted_in_ids() -> Result<Vec<(u16, u16)>, OptInError> {
    Ok(Vec::new())
}

/// No-op lock: there are no devices to share on this platform.
#[derive(Debug)]
pub struct DeviceLock;

impl DeviceLock {
    pub fn acquire(_name: &str, _timeout: Duration) -> io::Result<Self> {
        Ok(DeviceLock)
    }

    pub fn was_abandoned(&self) -> bool {
        false
    }
}

pub struct Connection;

impl Connection {
    pub fn open(_path: &str) -> io::Result<Self> {
        Err(unsupported())
    }

    pub fn device_path(&self) -> &str {
        ""
    }

    pub fn set_timeout(&mut self, _timeout: Duration) {}

    pub fn write_request(&mut self, _data: &[u8]) -> (usize, io::Result<()>) {
        (0, Err(unsupported()))
    }

    pub fn read_request(&mut self, _buf: &mut [u8], _timeout: Duration) -> (usize, io::Result<()>) {
        (0, Err(unsupported()))
    }
}
