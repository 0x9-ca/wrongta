//! Non-Windows placeholder.
//!
//! USB printing is only implemented on Windows because the shipped driver
//! stack talks to `usbprint.sys` through SetupAPI. On other platforms the
//! crate still compiles so the protocol and tooling crates can be tested.

use std::io;
use std::time::Duration;

use crate::UsbPrinter;

fn unsupported() -> io::Error {
    io::Error::new(
        io::ErrorKind::Unsupported,
        "USB printer support is only implemented on Windows",
    )
}

pub fn enumerate() -> io::Result<Vec<UsbPrinter>> {
    Err(unsupported())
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

    pub fn write_all(&mut self, _data: &[u8]) -> io::Result<()> {
        Err(unsupported())
    }

    pub fn read(&mut self, _buf: &mut [u8], _timeout: Duration) -> io::Result<usize> {
        Err(unsupported())
    }
}
