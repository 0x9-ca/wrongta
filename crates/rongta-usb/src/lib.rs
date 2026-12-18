//! USB receipt-printer discovery and I/O.
//!
//! This crate replaces the USB part of the device layer of the original
//! Rongta `ToolUseDll.dll` (`USBDevice`, `PrinterDevice`, `DeviceFactory`).
//! The serial, parallel and network transports (`ComDevice`, `LPTDevice`,
//! `ENetDevice`), the UDP printer search and firmware download were not
//! carried over: only `usbprint` devices whose VID/PID is in
//! [`usb_ids::KNOWN_USB_PRINTER_IDS`] are enumerated (that table, taken from
//! the original `ToolUseDll.dll` plus one ID from the original ARM64 port
//! monitor, also lists some IDs of other vendors). Its most important
//! difference is that devices are addressed by a stable identity instead of
//! "the first device with this VID/PID", so several identical printers can
//! be used at the same time.
//!
//! Every [`enumerate`] call queries the IEEE-1284 ID of every matching
//! device (bounded at 1.5 s, retried once), so a silent device can make one
//! enumeration take about 3 s longer.
//!
//! # Concurrency
//!
//! The usbprint device interface does not give one opener exclusive access:
//! the spooler (through the port monitor), the GUI and the CLI can all open
//! the same printer at once, so writes from different handles can
//! interleave (how usbprint.sys orders them has not been observed). Every party that talks to a device must
//! therefore hold a [`DeviceLock`] for that device around each logical
//! operation (the monitor from `StartDocPort` to `EndDocPort`). Nothing in
//! this crate assumes any other exclusivity.

pub mod identity;
pub mod usb_ids;

#[cfg(not(windows))]
mod stub;
#[cfg(windows)]
mod windows;

pub use identity::{
    instance_from_path, legacy_instance_port_name, legacy_token, vid_pid_from_path, DeviceId,
    Ieee1284Id, ParseDeviceIdError, MAX_INSTANCE_TOKEN_LEN, MAX_SERIAL_TOKEN_LEN, PORT_PREFIX,
};

use std::collections::HashMap;
use std::io;
use std::time::Duration;

/// Default timeout for a printer answer.
pub const DEFAULT_TIMEOUT: Duration = Duration::from_secs(3);

/// One discovered USB printer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UsbPrinter {
    /// Stable identity used to address this device.
    ///
    /// `DeviceId::Serial` when the firmware reports a serial number that no
    /// other connected device shares; `DeviceId::Instance` otherwise.
    pub id: DeviceId,
    /// Windows device interface path (`\\?\usb#vid_...`).
    pub path: String,
    /// USB instance path, unique per physical port.
    pub instance: String,
    pub vid: u16,
    pub pid: u16,
    pub manufacturer: Option<String>,
    pub model: Option<String>,
    /// Serial number reported by the firmware (control characters removed),
    /// even when it could not be used as the identity.
    pub serial: Option<String>,
    /// True when another connected device reports the same serial identity.
    /// Both devices then use their instance identity instead.
    pub serial_conflict: bool,
    /// Port name derived from `id` (`RongtaUSB PORT:<token>`).
    pub port_name: String,
}

impl UsbPrinter {
    /// Build a record from discovery data. `serial_conflict` starts false;
    /// [`enumerate`] resolves conflicts across all devices.
    pub fn new(
        path: String,
        instance: String,
        vid: u16,
        pid: u16,
        id1284: Option<&Ieee1284Id>,
    ) -> Self {
        let serial = id1284.and_then(|i| i.serial().map(str::to_string));
        let id = DeviceId::from_parts(serial.as_deref(), &instance);
        UsbPrinter {
            port_name: id.port_name(),
            id,
            path,
            instance,
            vid,
            pid,
            manufacturer: id1284.and_then(|i| i.manufacturer.clone()),
            model: id1284.and_then(|i| i.model.clone()),
            serial,
            serial_conflict: false,
        }
    }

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

    /// Serial identity of this device, if the firmware reports a serial
    /// (whether or not it is unique).
    pub fn serial_id(&self) -> Option<DeviceId> {
        self.serial
            .as_deref()
            .filter(|s| !s.trim().is_empty())
            .map(DeviceId::serial)
    }

    /// Instance identity of this device.
    pub fn instance_id(&self) -> DeviceId {
        DeviceId::instance(&self.instance)
    }

    /// Port name that the tagged v0.2.0 release and earlier gave this device
    /// (see [`legacy_instance_port_name`]).
    pub fn legacy_port_name(&self) -> String {
        legacy_instance_port_name(&self.instance)
    }

    /// True when `port_name` is the name an earlier version gave this device
    /// and differs from its current one. Compared case-insensitively, like
    /// the registry keys and USB instance paths involved.
    pub fn is_legacy_port_name(&self, port_name: &str) -> bool {
        port_name != self.port_name && self.legacy_port_name().eq_ignore_ascii_case(port_name)
    }

    /// True when `id` addresses this device: its instance identity, or its
    /// serial identity when that serial is unique among connected devices.
    /// Comparison is exact on the sanitized form.
    pub fn matches_identity(&self, id: &DeviceId) -> bool {
        let id = id.normalized();
        match &id {
            DeviceId::Instance(_) => self.instance_id() == id,
            DeviceId::Serial(_) => !self.serial_conflict && self.serial_id().as_ref() == Some(&id),
        }
    }
}

/// Key under which two serial identities count as the same device: the
/// ASCII-lowercased port name. Port names become registry key names under
/// the monitor's `Ports` key (and per-port file names on NTFS), which are
/// compared case-insensitively, so serials that differ only in letter case
/// must not get separate ports.
fn serial_conflict_key(sid: &DeviceId) -> String {
    sid.port_name().to_ascii_lowercase()
}

/// Mark devices that share a serial identity and switch them to their
/// instance identity, so no two devices ever share a port name, not even
/// one that differs only in letter case.
pub(crate) fn resolve_serial_conflicts(printers: &mut [UsbPrinter]) {
    let mut counts: HashMap<String, usize> = HashMap::new();
    for p in printers.iter() {
        if let Some(sid) = p.serial_id() {
            *counts.entry(serial_conflict_key(&sid)).or_default() += 1;
        }
    }
    for p in printers.iter_mut() {
        let conflict = p
            .serial_id()
            .is_some_and(|sid| counts.get(&serial_conflict_key(&sid)).copied().unwrap_or(0) > 1);
        p.serial_conflict = conflict;
        p.id = if conflict {
            p.instance_id()
        } else {
            DeviceId::from_parts(p.serial.as_deref(), &p.instance)
        };
        p.port_name = p.id.port_name();
    }
}

/// Convert an I/O timeout to the millisecond value passed to
/// `WaitForSingleObject`.
///
/// Saturates instead of truncating and clamps to `[1, INFINITE - 1]`: a zero
/// or sub-millisecond timeout becomes 1 ms (never an accidental 0) and a huge
/// one never becomes `INFINITE`.
pub fn timeout_to_ms(timeout: Duration) -> u32 {
    const MAX: u32 = u32::MAX - 1; // INFINITE - 1
    let ms = timeout.as_millis();
    let ms = if ms == 0 && !timeout.is_zero() { 1 } else { ms };
    u32::try_from(ms).unwrap_or(MAX).clamp(1, MAX)
}

/// Normalized key for a device interface path: ASCII-lowercased (interface
/// paths are case-insensitive), surrounding whitespace removed and the
/// `\\.\` prefix spelled `\\?\`.
pub fn normalize_device_key(path: &str) -> String {
    let lower = path.trim().to_ascii_lowercase();
    match lower.strip_prefix(r"\\.\") {
        Some(rest) => format!(r"\\?\{rest}"),
        None => lower,
    }
}

/// Name of the cross-process lock object for a device.
pub fn device_lock_name(device_path_or_identity: &str) -> String {
    let key = normalize_device_key(device_path_or_identity);
    format!(
        r"Global\RongtaUSB-Device-{:016x}",
        identity::fnv1a64(key.as_bytes())
    )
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

/// Cross-process exclusive access to one printer.
///
/// All users of a device (port monitor, GUI, CLI) hold this lock around each
/// logical operation so their output is never interleaved. Key it with the
/// device interface path ([`UsbPrinter::path`] or
/// [`Connection::device_path`]); every party must use the same key.
///
/// On Windows this is a named mutex in the `Global\` namespace whose name is
/// a hash of the normalized path ([`device_lock_name`]). It is created with a
/// DACL granting SYSTEM and Administrators full access and Interactive and
/// Authenticated users `SYNCHRONIZE | MUTEX_MODIFY_STATE`. A mutex abandoned
/// by a crashed holder counts as acquired. The mutex is owned by a private
/// helper thread, so the guard may be dropped on any thread (the spooler
/// does not promise to call `StartDocPort` and `EndDocPort` on the same one).
///
/// Elsewhere this is a no-op.
#[derive(Debug)]
#[must_use = "the lock is released when the guard is dropped"]
pub struct DeviceLock {
    _inner: platform::DeviceLock,
}

impl DeviceLock {
    /// Acquire the lock, waiting at most `timeout`.
    ///
    /// `Duration::ZERO` tries once without waiting. Times are saturated at
    /// `INFINITE - 1` ms, so this never waits forever. Returns an error of
    /// kind [`io::ErrorKind::TimedOut`] when another holder keeps the device
    /// busy for the whole timeout.
    pub fn acquire(device_path_or_identity: &str, timeout: Duration) -> io::Result<DeviceLock> {
        Ok(DeviceLock {
            _inner: platform::DeviceLock::acquire(
                &device_lock_name(device_path_or_identity),
                timeout,
            )?,
        })
    }

    /// Acquire the lock for an enumerated printer (keyed by its path).
    pub fn for_printer(printer: &UsbPrinter, timeout: Duration) -> io::Result<DeviceLock> {
        Self::acquire(&printer.path, timeout)
    }
}

/// An open printer connection.
///
/// Opening a connection does not give exclusive access; hold a
/// [`DeviceLock`] for the device while using it.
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

    /// Set the I/O timeout used for writes (see [`timeout_to_ms`]).
    pub fn set_timeout(&mut self, timeout: Duration) {
        self.inner.set_timeout(timeout);
    }

    /// Issue one write request.
    ///
    /// Returns the number of bytes the device accepted. When the request
    /// transferred some bytes and then timed out or failed, this returns
    /// `Ok(n)` with `n > 0` and the error is dropped (it is not stored): a
    /// next call issues a new request, which fails only if the device is
    /// still stuck. `Err` is returned only when nothing was transferred.
    pub fn write(&mut self, data: &[u8]) -> io::Result<usize> {
        if data.is_empty() {
            return Ok(0);
        }
        match self.inner.write_request(data) {
            (n, _) if n > 0 => Ok(n),
            (_, Err(e)) => Err(e),
            (_, Ok(())) => Err(io::Error::new(
                io::ErrorKind::WriteZero,
                "printer accepted 0 bytes",
            )),
        }
    }

    /// Write every byte, retrying short writes.
    ///
    /// Returns the number of bytes actually transferred together with the
    /// result, so a caller (such as the port monitor's `WritePort`) can
    /// report progress even when the write failed part-way. Stops at the
    /// first failed request instead of waiting for another timeout.
    pub fn write_all_counted(&mut self, mut data: &[u8]) -> (usize, io::Result<()>) {
        let mut total = 0usize;
        while !data.is_empty() {
            let (n, result) = self.inner.write_request(data);
            let n = n.min(data.len());
            total += n;
            data = &data[n..];
            if let Err(e) = result {
                return (total, Err(e));
            }
            if n == 0 {
                return (
                    total,
                    Err(io::Error::new(
                        io::ErrorKind::WriteZero,
                        "printer accepted 0 bytes",
                    )),
                );
            }
        }
        (total, Ok(()))
    }
}

impl Transport for Connection {
    fn write_all(&mut self, data: &[u8]) -> io::Result<()> {
        self.write_all_counted(data).1
    }

    /// Issue one read request. Bytes received before a timeout are returned
    /// as `Ok(n)`; `Err` means nothing arrived.
    fn read(&mut self, buf: &mut [u8], timeout: Duration) -> io::Result<usize> {
        if buf.is_empty() {
            return Ok(0);
        }
        match self.inner.read_request(buf, timeout) {
            (n, _) if n > 0 => Ok(n),
            (_, Err(e)) => Err(e),
            (_, Ok(())) => Ok(0),
        }
    }
}

/// Enumerate every connected USB printer.
///
/// Unlike the original `getAllRongTaUSBPrinter`/`getUSBPrinterByPidVid`
/// combination this returns all devices, each with its own identity. No two
/// returned devices share an identity or a port name: devices reporting the
/// same serial number fall back to their instance identity and are marked
/// with [`UsbPrinter::serial_conflict`].
pub fn enumerate() -> io::Result<Vec<UsbPrinter>> {
    let mut printers = platform::enumerate()?;
    resolve_serial_conflicts(&mut printers);
    Ok(printers)
}

/// Find one device by identity (exact comparison on the sanitized form).
pub fn find_by_id(id: &DeviceId) -> io::Result<Option<UsbPrinter>> {
    let id = id.normalized();
    Ok(enumerate()?.into_iter().find(|p| p.id == id))
}

/// Find one device by port name (exact, case-sensitive comparison).
pub fn find_by_port(port_name: &str) -> io::Result<Option<UsbPrinter>> {
    Ok(enumerate()?.into_iter().find(|p| p.port_name == port_name))
}

#[cfg(not(windows))]
use stub as platform;
#[cfg(windows)]
use windows as platform;

#[cfg(test)]
mod tests {
    use super::*;

    fn printer(serial: Option<&str>, instance: &str) -> UsbPrinter {
        let id = serial.map(|s| Ieee1284Id::parse(&format!("MFG:Rongta;SN:{s};")));
        UsbPrinter::new(
            format!(
                r"\\?\usb#vid_0dd4&pid_0285#{instance}#{{28d78fad-5a12-11d1-ae5b-0000f803a8c2}}"
            ),
            instance.to_string(),
            0x0dd4,
            0x0285,
            id.as_ref(),
        )
    }

    #[test]
    fn duplicate_serials_fall_back_to_instance() {
        let mut list = vec![
            printer(Some("00000000"), "5&1&0&1"),
            printer(Some("00000000"), "5&1&0&2"),
            printer(Some("UNIQUE"), "5&1&0&3"),
            printer(None, "5&1&0&4"),
        ];
        resolve_serial_conflicts(&mut list);
        assert!(list[0].serial_conflict && list[1].serial_conflict);
        assert_eq!(list[0].id, DeviceId::instance("5&1&0&1"));
        assert_eq!(list[1].id, DeviceId::instance("5&1&0&2"));
        assert_eq!(list[0].serial.as_deref(), Some("00000000"));
        assert!(!list[2].serial_conflict);
        assert_eq!(list[2].id, DeviceId::serial("UNIQUE"));
        assert_eq!(list[3].id, DeviceId::instance("5&1&0&4"));
        let mut names: Vec<_> = list.iter().map(|p| p.port_name.clone()).collect();
        names.sort();
        names.dedup();
        assert_eq!(names.len(), list.len());

        // A conflicting serial no longer addresses either device.
        let sid = DeviceId::serial("00000000");
        assert!(!list[0].matches_identity(&sid));
        assert!(list[0].matches_identity(&DeviceId::instance("5&1&0&1")));
        assert!(list[2].matches_identity(&DeviceId::serial("UNIQUE")));
        assert!(list[2].matches_identity(&DeviceId::instance("5&1&0&3")));
    }

    #[test]
    fn conflict_clears_when_device_leaves() {
        let mut list = vec![printer(Some("X"), "a"), printer(Some("X"), "b")];
        resolve_serial_conflicts(&mut list);
        assert!(list[0].serial_conflict);
        list.pop();
        resolve_serial_conflicts(&mut list);
        assert!(!list[0].serial_conflict);
        assert_eq!(list[0].id, DeviceId::serial("X"));
    }

    #[test]
    fn serials_differing_only_in_case_conflict() {
        // "SN-ab12" and "SN-AB12" would share one case-insensitive registry
        // key, so both devices must fall back to their instance identity.
        let mut list = vec![
            printer(Some("ab12"), "5&1&0&1"),
            printer(Some("AB12"), "5&1&0&2"),
        ];
        resolve_serial_conflicts(&mut list);
        assert!(list[0].serial_conflict && list[1].serial_conflict);
        assert_eq!(list[0].id, DeviceId::instance("5&1&0&1"));
        assert_eq!(list[1].id, DeviceId::instance("5&1&0&2"));
        assert_ne!(
            list[0].port_name.to_ascii_lowercase(),
            list[1].port_name.to_ascii_lowercase()
        );
        assert!(!list[0].matches_identity(&DeviceId::serial("ab12")));
        assert!(!list[1].matches_identity(&DeviceId::serial("AB12")));
    }

    #[test]
    fn serials_differing_only_in_sanitized_chars_do_not_conflict() {
        let mut list = vec![printer(Some("A/1"), "a"), printer(Some("A 1"), "b")];
        resolve_serial_conflicts(&mut list);
        assert!(!list[0].serial_conflict && !list[1].serial_conflict);
        assert_ne!(list[0].port_name, list[1].port_name);
    }

    #[test]
    fn timeout_conversion_saturates_and_clamps() {
        assert_eq!(timeout_to_ms(Duration::ZERO), 1);
        assert_eq!(timeout_to_ms(Duration::from_micros(10)), 1);
        assert_eq!(timeout_to_ms(Duration::from_millis(3000)), 3000);
        assert_eq!(
            timeout_to_ms(Duration::from_millis(u64::from(u32::MAX))),
            u32::MAX - 1
        );
        assert_eq!(
            timeout_to_ms(Duration::from_millis(u64::from(u32::MAX) + 5)),
            u32::MAX - 1
        );
        assert_eq!(timeout_to_ms(Duration::MAX), u32::MAX - 1);
    }

    #[test]
    fn lock_name_is_normalized_and_namespaced() {
        let a = device_lock_name(
            r"\\?\USB#VID_0DD4&PID_0285#5&1#{28d78fad-5a12-11d1-ae5b-0000f803a8c2}",
        );
        let b = device_lock_name(
            r"\\.\usb#vid_0dd4&pid_0285#5&1#{28d78fad-5a12-11d1-ae5b-0000f803a8c2}",
        );
        assert_eq!(a, b);
        assert!(a.starts_with(r"Global\RongtaUSB-Device-"));
        assert!(!a[7..].contains('\\'));
        assert_ne!(a, device_lock_name(r"\\?\usb#vid_0dd4&pid_0285#5&2#{x}"));
    }

    #[cfg(not(windows))]
    #[test]
    fn device_lock_stub_is_a_no_op() {
        let a = DeviceLock::acquire("dev", Duration::ZERO).unwrap();
        let b = DeviceLock::acquire("dev", Duration::ZERO).unwrap();
        drop((a, b));
    }
}
