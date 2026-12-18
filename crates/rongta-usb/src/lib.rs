//! USB receipt-printer discovery and I/O.
//!
//! This crate replaces the device layer of the original Rongta `ToolUseDll.dll`
//! (`USBDevice`, `ComDevice`, `LPTDevice`, `ENetDevice`, `PrinterDevice` and
//! `DeviceFactory`). Its most important difference is that devices are
//! addressed by a stable identity instead of "the first device with this
//! VID/PID", so several identical printers can be used at the same time.

pub mod identity;
pub mod usb_ids;

#[cfg(windows)]
mod windows;
#[cfg(not(windows))]
mod stub;

pub use identity::{instance_from_path, vid_pid_from_path, DeviceId, Ieee1284Id, PORT_PREFIX};

use std::io;
use std::time::Duration;

/// Default timeout for a printer answer.
pub const DEFAULT_TIMEOUT: Duration = Duration::from_secs(3);

/// One discovered USB printer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UsbPrinter {
    /// Stable identity used to address this device.
    pub id: DeviceId,
    /// Windows device interface path (`\\?\usb#vid_...`).
    pub path: String,
    /// USB instance path, unique per physical port.
    pub instance: String,
    pub vid: u16,
    pub pid: u16,
    pub manufacturer: Option<String>,
    pub model: Option<String>,
    pub serial: Option<String>,
    /// Port name derived from `id` (`RongtaUSB PORT:<token>`).
    pub port_name: String,
}

impl UsbPrinter {
    /// Human-readable label for listings.
    pub fn label(&self) -> String {
        let name = self
            .model
            .clone()
            .or_else(|| self.manufacturer.clone())
            .unwrap_or_else(|| "Unknown printer".to_string());
        format!(
            "{name} [{:04X}:{:04X}] {}",
            self.vid, self.pid, self.port_name
        )
    }
}

/// Byte transport to a printer.
///
/// Implemented by [`Connection`] for real devices and by mocks in tests.
pub trait Transport {
    /// Write every byte, retrying short writes.
    fn write_all(&mut self, data: &[u8]) -> io::Result<()>;

    /// Read an answer, waiting at most `timeout`.
    fn read(&mut self, buf: &mut [u8], timeout: Duration) -> io::Result<usize>;

    /// Write a command and read its answer.
    fn query(&mut self, cmd: &[u8], buf: &mut [u8], timeout: Duration) -> io::Result<usize> {
        self.write_all(cmd)?;
        self.read(buf, timeout)
    }
}

/// An open printer connection.
pub struct Connection {
    inner: platform::Connection,
}

impl Connection {
    /// Open the device with the given stable identity.
    pub fn open(id: &DeviceId) -> io::Result<Self> {
        let printer = find_by_id(id)?.ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::NotFound,
                format!("no USB printer with identity {id}"),
            )
        })?;
        Self::open_printer(&printer)
    }

    /// Open the device behind a port name (`RongtaUSB PORT:<token>`).
    pub fn open_port(port_name: &str) -> io::Result<Self> {
        let printer = find_by_port(port_name)?.ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::NotFound,
                format!("no USB printer for port {port_name}"),
            )
        })?;
        Self::open_printer(&printer)
    }

    /// Open an enumerated printer.
    pub fn open_printer(printer: &UsbPrinter) -> io::Result<Self> {
        Ok(Connection {
            inner: platform::Connection::open(&printer.path)?,
        })
    }

    /// Path of the underlying device.
    pub fn device_path(&self) -> &str {
        self.inner.device_path()
    }

    /// Set the I/O timeout used for writes and reads.
    pub fn set_timeout(&mut self, timeout: Duration) {
        self.inner.set_timeout(timeout);
    }
}

impl Transport for Connection {
    fn write_all(&mut self, data: &[u8]) -> io::Result<()> {
        self.inner.write_all(data)
    }

    fn read(&mut self, buf: &mut [u8], timeout: Duration) -> io::Result<usize> {
        self.inner.read(buf, timeout)
    }
}

/// Enumerate every connected USB printer.
///
/// Unlike the original `getAllRongTaUSBPrinter`/`getUSBPrinterByPidVid`
/// combination this returns all devices, each with its own identity.
pub fn enumerate() -> io::Result<Vec<UsbPrinter>> {
    platform::enumerate()
}

/// Find one device by identity.
pub fn find_by_id(id: &DeviceId) -> io::Result<Option<UsbPrinter>> {
    Ok(enumerate()?.into_iter().find(|p| &p.id == id))
}

/// Find one device by port name.
pub fn find_by_port(port_name: &str) -> io::Result<Option<UsbPrinter>> {
    Ok(enumerate()?
        .into_iter()
        .find(|p| p.port_name.eq_ignore_ascii_case(port_name)))
}

#[cfg(windows)]
use windows as platform;
#[cfg(not(windows))]
use stub as platform;
