//! USB receipt-printer discovery and I/O.
//!
//! This crate replaces the USB part of the device layer of the original
//! Rongta `ToolUseDll.dll` (`USBDevice`, `PrinterDevice`, `DeviceFactory`).
//! The serial, parallel and network transports (`ComDevice`, `LPTDevice`,
//! `ENetDevice`), the UDP printer search and firmware download were not
//! carried over: only `usbprint` devices with Rongta's own VID/PID
//! ([`usb_ids::RONGTA_USB_PRINTER_IDS`]) are enumerated, plus IDs from
//! [`usb_ids::KNOWN_USB_PRINTER_IDS`] that an administrator allowed (that
//! table, taken from the original `ToolUseDll.dll` plus one ID from the
//! original ARM64 port monitor, also lists some IDs of other vendors). A
//! connected device whose known ID is not allowed is never opened or
//! returned by [`enumerate`]; [`not_allowed_printers`] names it, so that a
//! program can say how to allow it.
//!
//! The most important difference to the original is that devices are
//! addressed by a stable identity instead of "the first device with this
//! VID/PID", so several identical printers can be used at the same time.
//!
//! [`enumerate`] queries the IEEE-1284 ID of a matching device once per
//! device arrival (bounded at 1.5 s, retried once) and reuses that answer
//! until the device arrives again. A silent device can make an enumeration
//! take about 3 s longer each time until it answers. Such a device is
//! marked with [`UsbPrinter::id_query_failed`]. [`enumerate_for_check`]
//! does not ask it again for a while.
//!
//! # Concurrency
//!
//! The usbprint device interface does not give one opener exclusive access:
//! the spooler, the GUI and the CLI can all open the same printer at once, so
//! writes from different handles can interleave (how usbprint.sys orders them
//! has not been observed). The GUI and the CLI hold a [`DeviceLock`] for the
//! device around each logical operation. Windows' USB port monitor does not
//! take this lock, so a caller also has to check for queued print jobs before
//! it opens the printer. Nothing in this crate assumes any other exclusivity.

#[cfg_attr(not(windows), allow(dead_code))]
mod id_query;
pub mod identity;
pub mod trust;
pub mod usb_ids;

#[cfg(not(windows))]
mod stub;
#[cfg(windows)]
mod windows;

pub use identity::{
    instance_from_path, legacy_instance_port_name, legacy_token, vid_pid_from_path, DeviceId,
    Ieee1284Id, ParseDeviceIdError, MAX_INSTANCE_TOKEN_LEN, MAX_SERIAL_TOKEN_LEN, PORT_PREFIX,
};
pub use usb_ids::OptInError;

use std::collections::HashMap;
use std::io;
use std::time::{Duration, Instant};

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
    /// True when a connected printer of another USB ID has the same USB
    /// instance. Windows keeps instances unique only within one USB ID, and
    /// two models with the same USB serial number share one. The instance
    /// identity ([`UsbPrinter::instance_id`]) then includes the USB ID.
    /// `instance` itself stays as Windows reports it.
    pub instance_conflict: bool,
    /// True when the device gave no usable answer to its IEEE-1284 ID
    /// request, so whether it has a serial number is unknown. `id` is then
    /// the instance identity, even if the printer normally has a serial
    /// identity, and a serial number it shares with another printer goes
    /// unnoticed ([`UsbPrinter::unanswered_twin`]).
    pub id_query_failed: bool,
    /// Port name derived from `id` (`RongtaUSB PORT:<token>`). With no
    /// custom port monitor this is the key the printer's settings are
    /// stored under, and no longer a spooler port.
    pub port_name: String,
    /// The port Windows' own USB port monitor shows for this printer
    /// (`USB001`, ...), when Windows has assigned one. Print queues use it.
    pub usb_port: Option<String>,
    /// `bcdDevice` from the device's USB hardware ID (`REV_xxxx`), when
    /// Windows reported it.
    pub revision: Option<u16>,
}

/// The only `Base Name` this project accepts for a port of Windows' USB
/// port monitor. Other base names (`DOT4_`, `TS`, ...) belong to other
/// port classes and are never used for a print queue here.
pub const USB_PORT_BASE: &str = "USB";

/// Highest `Port Number` accepted ([`usb_port_name`] and
/// [`is_valid_usb_port`] use the same range, 1 to 9999).
pub const MAX_USB_PORT_NUMBER: u32 = 9_999;

/// Name of the port Windows' USB port monitor shows for a printer
/// interface: its `Base Name`, which must be exactly [`USB_PORT_BASE`],
/// followed by its `Port Number` (1 to [`MAX_USB_PORT_NUMBER`]) as at least
/// three digits (`USB001`). `None` for any other base name or number.
///
/// This and [`is_valid_usb_port`] are one rule: a name is valid exactly
/// when this function produces it.
pub fn usb_port_name(base: &str, number: u32) -> Option<String> {
    (base == USB_PORT_BASE && (1..=MAX_USB_PORT_NUMBER).contains(&number))
        .then(|| format!("{USB_PORT_BASE}{number:03}"))
}

/// True when `name` is a port name [`usb_port_name`] can produce: `USB`
/// followed by the port number with at least three digits and no extra
/// leading zero (`USB001`, `USB1234`). Checked before such a name is
/// stored, compared or given to the spooler.
pub fn is_valid_usb_port(name: &str) -> bool {
    let Some(digits) = name.strip_prefix(USB_PORT_BASE) else {
        return false;
    };
    if digits.is_empty() || digits.len() > 4 || !digits.bytes().all(|b| b.is_ascii_digit()) {
        return false;
    }
    digits
        .parse::<u32>()
        .ok()
        .and_then(|n| usb_port_name(USB_PORT_BASE, n))
        .is_some_and(|canonical| canonical == name)
}

/// The `bcdDevice` revision in a USB hardware ID such as
/// `USB\VID_0FE6&PID_811E&REV_0100`.
pub fn revision_from_hardware_id(id: &str) -> Option<u16> {
    let upper = id.trim().to_ascii_uppercase();
    let rest = upper.strip_prefix("USB\\")?;
    let rev = rest.split('&').find_map(|part| part.strip_prefix("REV_"))?;
    if rev.len() != 4 {
        return None;
    }
    u16::from_str_radix(rev, 16).ok()
}

/// The USB serial number Windows used as the device's instance segment, or
/// `None` when Windows built the segment from the USB socket instead. Such
/// a segment contains `&` (`5&2a5d1e1&0&2`), as for a device without a
/// serial number or one whose serial number Windows ignores.
pub fn usb_serial_from_instance(instance: &str) -> Option<&str> {
    let instance = instance.trim();
    (!instance.is_empty() && !instance.contains('&')).then_some(instance)
}

#[cfg(test)]
mod usb_port_tests {
    use super::*;

    #[test]
    fn usb_port_names_follow_usbmon() {
        assert_eq!(usb_port_name("USB", 1).as_deref(), Some("USB001"));
        assert_eq!(usb_port_name("USB", 3).as_deref(), Some("USB003"));
        assert_eq!(usb_port_name("USB", 1234).as_deref(), Some("USB1234"));
        assert_eq!(usb_port_name("USB", 0), None);
        assert_eq!(usb_port_name("", 1), None);
        assert_eq!(usb_port_name("US B", 1), None);
        assert_eq!(usb_port_name("USB\\..", 1), None);
        // One rule with is_valid_usb_port: only the base name "USB".
        assert_eq!(usb_port_name("DOT4", 1), None);
        assert_eq!(usb_port_name("usb", 1), None);
        assert_eq!(usb_port_name("USB", 9_999).as_deref(), Some("USB9999"));
        assert_eq!(usb_port_name("USB", 10_000), None);
    }

    #[test]
    fn usb_port_rule_is_one_rule() {
        // Every name the builder produces is valid, and nothing else is.
        for n in [1, 2, 9, 10, 99, 100, 999, 1_000, 9_999] {
            let name = usb_port_name("USB", n).unwrap();
            assert!(is_valid_usb_port(&name), "{name}");
        }
        for bad in [
            "", "USB", "USB0", "USB01", "USB000", "USB0001", "USB00001", "USB10000",
            "USB12345", "usb001", "Usb001", "USB001:", " USB001", "USB001 ", "USB+01",
            "USB-01", "DOT4001", "LPT1:", "RongtaUSB PORT:SN-1", "USB\u{0660}01",
            "USB\u{FF11}23",
        ] {
            assert!(!is_valid_usb_port(bad), "{bad:?}");
        }
        assert!(is_valid_usb_port("USB001"));
        assert!(is_valid_usb_port("USB1234"));
    }

    #[test]
    fn revision_is_read_from_the_hardware_id() {
        assert_eq!(
            revision_from_hardware_id(r"USB\VID_0FE6&PID_811E&REV_0100"),
            Some(0x0100)
        );
        assert_eq!(
            revision_from_hardware_id(r"usb\vid_0fe6&pid_811e&rev_01a0"),
            Some(0x01A0)
        );
        assert_eq!(revision_from_hardware_id(r"USB\VID_0FE6&PID_811E"), None);
        assert_eq!(revision_from_hardware_id(r"USB\VID_0FE6&PID_811E&REV_1"), None);
        assert_eq!(revision_from_hardware_id(r"USBPRINT\80Series248CB"), None);
    }

    #[test]
    fn location_based_instances_have_no_serial() {
        assert_eq!(
            usb_serial_from_instance("GD100000000000001"),
            Some("GD100000000000001")
        );
        assert_eq!(usb_serial_from_instance("5&2a5d1e1&0&2"), None);
        assert_eq!(usb_serial_from_instance(""), None);
    }
}

impl UsbPrinter {
    /// Build a record from discovery data. The conflict flags start false;
    /// [`resolve_identities`] sets them across all devices.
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
            instance_conflict: false,
            id_query_failed: false,
            usb_port: None,
            revision: None,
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

    /// Instance identity of this device: its USB instance, together with its
    /// USB ID when [`UsbPrinter::instance_conflict`] is set.
    pub fn instance_id(&self) -> DeviceId {
        if self.instance_conflict {
            DeviceId::instance(&format!(
                "VID_{:04X}&PID_{:04X}&{}",
                self.vid, self.pid, self.instance
            ))
        } else {
            DeviceId::instance(&self.instance)
        }
    }

    /// Another printer in `printers` of the same USB ID that gave no usable
    /// answer to its ID request, when this printer is addressed by its
    /// serial number. Clones often share one serial number, and with such a
    /// silent twin nobody can tell whether the serial number names only this
    /// printer. A program that lets the user pick a printer by serial number
    /// should refuse and offer [`UsbPrinter::instance_id`] instead.
    pub fn unanswered_twin<'a>(&self, printers: &'a [UsbPrinter]) -> Option<&'a UsbPrinter> {
        matches!(self.id, DeviceId::Serial(_)).then_some(())?;
        printers.iter().find(|p| {
            p.id_query_failed && (p.vid, p.pid) == (self.vid, self.pid) && p.path != self.path
        })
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

/// Key under which two identities count as the same device: the
/// ASCII-lowercased port name. Profile file names are derived from port names
/// and NTFS compares them without regard to case, so serials that differ only
/// in letter case must not get separate ports.
fn conflict_key(id: &DeviceId) -> String {
    id.port_name().to_ascii_lowercase()
}

/// Give every printer of one list an identity and a port name of its own,
/// as [`enumerate`] does, so no two devices ever share a port name, not even
/// one that differs only in letter case:
///
/// * printers that share a serial identity are marked with
///   [`UsbPrinter::serial_conflict`] and switch to their instance identity;
/// * printers whose instance identities are equal, which needs two USB IDs,
///   are marked with [`UsbPrinter::instance_conflict`]. If only one of them
///   is addressed by its instance, that one keeps its name.
///
/// A printer without a conflict keeps the name it has on its own, because
/// its settings profile is stored under that name.
pub fn resolve_identities(printers: &mut [UsbPrinter]) {
    for p in printers.iter_mut() {
        p.instance_conflict = false;
    }
    resolve_serial_conflicts(printers);
    resolve_instance_conflicts(printers);
}

fn resolve_serial_conflicts(printers: &mut [UsbPrinter]) {
    let mut counts: HashMap<String, usize> = HashMap::new();
    for p in printers.iter() {
        if let Some(sid) = p.serial_id() {
            *counts.entry(conflict_key(&sid)).or_default() += 1;
        }
    }
    for p in printers.iter_mut() {
        let conflict = p
            .serial_id()
            .is_some_and(|sid| counts.get(&conflict_key(&sid)).copied().unwrap_or(0) > 1);
        p.serial_conflict = conflict;
        p.id = if conflict {
            p.instance_id()
        } else {
            DeviceId::from_parts(p.serial.as_deref(), &p.instance)
        };
        p.port_name = p.id.port_name();
    }
}

fn resolve_instance_conflicts(printers: &mut [UsbPrinter]) {
    let by_instance = |p: &UsbPrinter| matches!(p.id, DeviceId::Instance(_));
    // A second round is needed only when an instance looks like a name built
    // here for another printer. Each round marks at least one more printer,
    // so this ends.
    loop {
        // Printers with this instance identity, and how many of them need it:
        // as their name, or because they were given it here.
        let mut counts: HashMap<String, (usize, usize)> = HashMap::new();
        for p in printers.iter() {
            let (all, needing) = counts.entry(conflict_key(&p.instance_id())).or_default();
            *all += 1;
            *needing += usize::from(by_instance(p) || p.instance_conflict);
        }
        let mut changed = false;
        for p in printers.iter_mut().filter(|p| !p.instance_conflict) {
            let (all, needing) = counts[&conflict_key(&p.instance_id())];
            if all < 2 || (needing == 1 && by_instance(p)) {
                continue;
            }
            p.instance_conflict = true;
            changed = true;
            if by_instance(p) {
                p.id = p.instance_id();
                p.port_name = p.id.port_name();
            }
        }
        if !changed {
            return;
        }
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
/// The GUI and the CLI hold this lock around each logical operation so that
/// their output does not interleave. Windows print jobs do not take it. Key
/// it with the device interface path ([`UsbPrinter::path`] or
/// [`Connection::device_path`]); every party must use the same key.
///
/// On Windows this is a named mutex in the `Global\` namespace whose name is
/// a hash of the normalized path ([`device_lock_name`]). It is created with a
/// DACL granting SYSTEM and Administrators full access and Interactive and
/// Authenticated users `SYNCHRONIZE | MUTEX_MODIFY_STATE`. When its holder
/// crashes, the lock is free ([`DeviceLock::was_abandoned`]).
/// The mutex is owned by a private helper thread, so the guard may be
/// dropped on any thread.
///
/// Elsewhere this is a no-op.
#[derive(Debug)]
#[must_use = "the lock is released when the guard is dropped"]
pub struct DeviceLock {
    inner: platform::DeviceLock,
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
            inner: platform::DeviceLock::acquire(
                &device_lock_name(device_path_or_identity),
                timeout,
            )?,
        })
    }

    /// Acquire the lock for an enumerated printer (keyed by its path).
    pub fn for_printer(printer: &UsbPrinter, timeout: Duration) -> io::Result<DeviceLock> {
        Self::acquire(&printer.path, timeout)
    }

    /// True when the program that held the lock crashed or was closed by force
    /// while this one was already waiting for it. The printer may then still
    /// wait for the rest of an image or logo and take the next command for
    /// image data. Nothing can be asked to find out, because the request
    /// itself could be taken for image data, so the program should tell the
    /// user to switch the printer off and on if its output is wrong.
    ///
    /// False does not mean that the previous holder ended properly: Windows
    /// deletes the mutex together with its last handle, so when nobody was
    /// waiting, nothing is left that tells of the crash. Always false outside
    /// Windows.
    pub fn was_abandoned(&self) -> bool {
        self.inner.was_abandoned()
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
    ///
    /// The timeout covers one write request, however large its data is, and
    /// a printer with a full buffer takes data only as fast as it prints.
    /// The caller has to allow for that before a long image: a request that
    /// times out is cancelled and leaves the printer waiting for the rest.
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
    /// result, so a caller can report progress even when the write failed
    /// part-way. Stops at the first failed request instead of waiting for
    /// another timeout.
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

    /// Read until data arrives, with one read request in the normal case.
    /// Bytes received before a timeout are returned as `Ok(n)`; `Err` means
    /// nothing arrived. `Ok(0)` means that the printer sent only empty
    /// packets until the timeout.
    fn read(&mut self, buf: &mut [u8], timeout: Duration) -> io::Result<usize> {
        if buf.is_empty() {
            return Ok(0);
        }
        read_until_data(timeout, EMPTY_READ_PAUSE, |left| {
            self.inner.read_request(buf, left)
        })
    }
}

/// Pause after a read request that completed without data.
const EMPTY_READ_PAUSE: Duration = Duration::from_millis(5);

/// Issue `request` with the time that is left until it returns data or an
/// error, or until `timeout` is over.
///
/// A USB device may send an empty packet, which completes a read with 0
/// bytes. That is not the end of its input: an answer, or a late one that
/// has to be discarded, can follow. A request that returns data or times out
/// is never repeated.
fn read_until_data(
    timeout: Duration,
    pause: Duration,
    mut request: impl FnMut(Duration) -> (usize, io::Result<()>),
) -> io::Result<usize> {
    let start = Instant::now();
    let mut left = timeout;
    let mut empty = false;
    loop {
        match request(left) {
            (n, _) if n > 0 => return Ok(n),
            // The last request of a series: the empty packets were all.
            (_, Err(e)) if empty && e.kind() == io::ErrorKind::TimedOut => return Ok(0),
            (_, Err(e)) => return Err(e),
            (_, Ok(())) => empty = true,
        }
        std::thread::sleep(pause.min(timeout.saturating_sub(start.elapsed())));
        left = timeout.saturating_sub(start.elapsed());
        if left.is_zero() {
            return Ok(0);
        }
    }
}

/// Enumerate every connected USB printer.
///
/// Unlike the original `getAllRongTaUSBPrinter`/`getUSBPrinterByPidVid`
/// combination this returns all devices, each with its own identity. No two
/// returned devices share an identity or a port name (see
/// [`resolve_identities`]).
///
/// Every device that gave no complete answer to an earlier ID request is asked
/// again, which can take about 3 s for each.
pub fn enumerate() -> io::Result<Vec<UsbPrinter>> {
    enumerate_with(false)
}

/// [`enumerate`] for checking which printer an open handle belongs to.
///
/// A device that was asked for its ID within the last 30 s and gave no
/// complete answer is not asked again. It is returned as it was then, with
/// [`UsbPrinter::id_query_failed`] when it gave none. The check runs before
/// every command and holds the device lock of the selected printer, so
/// another printer that does not answer would otherwise delay each command by
/// about 3 s.
pub fn enumerate_for_check() -> io::Result<Vec<UsbPrinter>> {
    enumerate_with(true)
}

fn enumerate_with(skip_failed: bool) -> io::Result<Vec<UsbPrinter>> {
    let mut printers = platform::enumerate(skip_failed)?;
    resolve_identities(&mut printers);
    Ok(printers)
}

/// A connected USB printer that [`enumerate`] leaves out, because its ID is
/// in [`usb_ids::KNOWN_USB_PRINTER_IDS`] and no administrator allowed it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NotAllowedPrinter {
    pub vid: u16,
    pub pid: u16,
    /// The product name the device gave Windows when it was connected,
    /// cleaned like the fields of [`Ieee1284Id`].
    pub name: Option<String>,
    /// USB instance path, unique per USB ID.
    pub instance: String,
    /// The port Windows' own USB port monitor shows for it (`USB001`, ...).
    pub usb_port: Option<String>,
}

impl NotAllowedPrinter {
    /// The USB ID as `usb-ids add` takes it, for example `0FE6:8800`.
    pub fn usb_id(&self) -> String {
        usb_ids::format_usb_id((self.vid, self.pid))
    }

    /// One line that names the device and says how to allow it.
    pub fn hint(&self) -> String {
        let id = self.usb_id();
        let name = self.name.as_deref().map(|n| format!(" ({n})"));
        let port = self.usb_port.as_deref().map(|p| format!(" on {p}"));
        format!(
            "The USB device {id}{}{} is not allowed yet. If it is the receipt printer you want \
             to use, an administrator can allow it with: wrongta-tool usb-ids add {id}",
            name.unwrap_or_default(),
            port.unwrap_or_default()
        )
    }
}

/// The connected printers with a known USB ID that no administrator allowed
/// yet, for a hint to the user.
///
/// They are recognised by the ID in the path Windows reports, and `name` and
/// `usb_port` come from Windows' own records. No device is opened or
/// queried. Printers with an ID outside the known table are not returned,
/// because they cannot be allowed.
pub fn not_allowed_printers() -> io::Result<Vec<NotAllowedPrinter>> {
    platform::not_allowed_printers()
}

/// The extra USB IDs an administrator allowed (see [`usb_ids`]). Empty
/// when none are stored and when the stored list is not used, for which
/// [`read_opted_in_usb_ids`] gives the reason.
pub fn opted_in_usb_ids() -> Vec<(u16, u16)> {
    read_opted_in_usb_ids().unwrap_or_default()
}

/// The extra USB IDs an administrator allowed, or why the stored list is not
/// used. `Ok` and empty when nothing is stored.
///
/// The list is not used when anyone other than SYSTEM, Administrators or
/// TrustedInstaller can write its registry key.
pub fn read_opted_in_usb_ids() -> Result<Vec<(u16, u16)>, OptInError> {
    platform::read_opted_in_ids()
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
        resolve_identities(&mut list);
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
        resolve_identities(&mut list);
        assert!(list[0].serial_conflict);
        list.pop();
        resolve_identities(&mut list);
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
        resolve_identities(&mut list);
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
        resolve_identities(&mut list);
        assert!(!list[0].serial_conflict && !list[1].serial_conflict);
        assert_ne!(list[0].port_name, list[1].port_name);
    }

    /// A printer of `model` whose USB serial number Windows uses as instance.
    fn of_model((vid, pid): (u16, u16), serial: Option<&str>, instance: &str) -> UsbPrinter {
        let id = serial.map(|s| Ieee1284Id::parse(&format!("SN:{s};")));
        let path = format!(r"\\?\usb#vid_{vid:04x}&pid_{pid:04x}#{instance}#{{x}}");
        UsbPrinter::new(path, instance.to_string(), vid, pid, id.as_ref())
    }

    const RP332: (u16, u16) = (0x0FE6, 0x811E);
    const OTHER: (u16, u16) = (0x0DD4, 0x0285);

    #[test]
    fn two_models_with_one_usb_serial_get_their_own_names() {
        // Neither has a 1284 serial, or both report the same one.
        for serial in [None, Some("00000001")] {
            let mut list = vec![
                of_model(RP332, serial, "00000001"),
                of_model(OTHER, serial, "00000001"),
                of_model(OTHER, None, "00000002"),
            ];
            resolve_identities(&mut list);
            assert_eq!(list[0].port_name, "RongtaUSB PORT:ID-VID_0FE6&PID_811E&00000001");
            assert_eq!(list[1].port_name, "RongtaUSB PORT:ID-VID_0DD4&PID_0285&00000001");
            assert!(list[0].instance_conflict && list[1].instance_conflict);
            // What Windows reports stays as it is.
            assert_eq!(list[0].instance, "00000001");
            assert_eq!(list[0].legacy_port_name(), "RongtaUSB PORT:ID-00000001");
            // Each identity addresses one device, the shared one none.
            for (i, p) in list.iter().enumerate() {
                assert_eq!(p.id, p.instance_id());
                let id: DeviceId = p.id.to_string().parse().unwrap();
                let matching: Vec<_> = list.iter().map(|q| q.matches_identity(&id)).collect();
                assert_eq!(matching.iter().filter(|m| **m).count(), 1);
                assert!(matching[i]);
            }
            let shared = DeviceId::instance("00000001");
            assert!(list.iter().all(|p| !p.matches_identity(&shared)));
            // A printer without a conflict keeps its name.
            assert_eq!(list[2].port_name, "RongtaUSB PORT:ID-00000002");
            assert!(!list[2].instance_conflict);

            // The name on its own comes back when the other printer leaves.
            list.remove(1);
            resolve_identities(&mut list);
            assert!(!list[0].instance_conflict);
            assert!(list[0].matches_identity(&shared));
        }
    }

    #[test]
    fn a_printer_with_a_serial_does_not_rename_the_other_model() {
        let mut list = vec![
            of_model(RP332, Some("GD1"), "abc"),
            of_model(OTHER, None, "ABC"),
        ];
        resolve_identities(&mut list);
        assert_eq!(list[0].id, DeviceId::serial("GD1"));
        assert_eq!(list[1].port_name, "RongtaUSB PORT:ID-ABC");
        assert!(list[0].instance_conflict && !list[1].instance_conflict);
        assert!(!list[0].matches_identity(&DeviceId::instance("ABC")));
        assert!(list[1].matches_identity(&DeviceId::instance("ABC")));
    }

    #[test]
    fn an_instance_that_looks_like_a_built_name_stays_distinct() {
        let mut list = vec![
            of_model(RP332, None, "1"),
            of_model(OTHER, None, "1"),
            of_model((0x04B8, 0x0202), None, "vid_0fe6&pid_811e&1"),
        ];
        resolve_identities(&mut list);
        let mut names: Vec<_> = list
            .iter()
            .map(|p| p.port_name.to_ascii_lowercase())
            .collect();
        names.sort();
        names.dedup();
        assert_eq!(names.len(), 3, "{names:?}");

        // Also when the printer with the built name is addressed by its
        // serial number: each instance identity still names one device.
        list[0] = of_model(RP332, Some("GD1"), "1");
        list[2] = of_model((0x04B8, 0x0202), None, "VID_0FE6&PID_811E&1");
        resolve_identities(&mut list);
        assert_eq!(list[0].id, DeviceId::serial("GD1"));
        for p in &list {
            let id = p.instance_id();
            let matching = list.iter().filter(|q| q.matches_identity(&id));
            assert_eq!(matching.count(), 1, "{id}");
        }
    }

    #[test]
    fn a_silent_twin_is_found_for_a_serial_identity_only() {
        let mut list = vec![
            of_model(RP332, Some("00000000"), "5&1&0&1"),
            of_model(RP332, None, "5&1&0&2"),
            of_model(OTHER, None, "5&1&0&3"),
        ];
        list[2].id_query_failed = true;
        resolve_identities(&mut list);
        assert_eq!(list[0].unanswered_twin(&list), None, "another model");
        list[1].id_query_failed = true;
        assert_eq!(list[0].unanswered_twin(&list), Some(&list[1]));
        // Not for the silent printer itself, which its instance names.
        assert_eq!(list[1].unanswered_twin(&list), None);
        // Both share the serial and answered: the conflict flag says so.
        list[1] = of_model(RP332, Some("00000000"), "5&1&0&2");
        list[2].id_query_failed = false;
        resolve_identities(&mut list);
        assert!(list[0].serial_conflict);
        assert_eq!(list[0].unanswered_twin(&list), None);
    }

    #[test]
    fn a_device_that_is_not_allowed_is_named_with_the_command() {
        let mut p = NotAllowedPrinter {
            vid: 0x0FE6,
            pid: 0x8800,
            name: Some("USB Receipt Printer".into()),
            instance: "5&1&0&1".into(),
            usb_port: Some("USB002".into()),
        };
        assert_eq!(
            p.hint(),
            "The USB device 0FE6:8800 (USB Receipt Printer) on USB002 is not allowed yet. If it \
             is the receipt printer you want to use, an administrator can allow it with: \
             wrongta-tool usb-ids add 0FE6:8800"
        );
        (p.name, p.usb_port) = (None, None);
        assert!(p.hint().starts_with("The USB device 0FE6:8800 is not allowed yet. "));
        // The command accepts the ID it names.
        assert_eq!(usb_ids::parse_opt_in(&p.usb_id()), Ok((0x0FE6, 0x8800)));
    }

    /// Run `read_until_data` on prepared results of the read requests.
    /// Returns the result and the number of requests.
    fn read_results(
        timeout_ms: u64,
        results: Vec<(usize, io::Result<()>)>,
    ) -> (io::Result<usize>, usize) {
        let mut results = results.into_iter();
        let mut requests = 0;
        let timeout = Duration::from_millis(timeout_ms);
        let read = read_until_data(timeout, Duration::from_millis(1), |left| {
            assert!(!left.is_zero() && left <= timeout);
            requests += 1;
            results.next().unwrap_or((0, Ok(())))
        });
        (read, requests)
    }

    fn timed_out() -> io::Result<()> {
        Err(io::ErrorKind::TimedOut.into())
    }

    #[test]
    fn a_read_ends_with_its_first_data_or_error() {
        assert!(matches!(read_results(1000, vec![(1, Ok(()))]), (Ok(1), 1)));
        // Data received before a timeout counts.
        assert!(matches!(read_results(1000, vec![(3, timed_out())]), (Ok(3), 1)));
        let (read, requests) = read_results(1000, vec![(0, timed_out())]);
        assert_eq!((read.unwrap_err().kind(), requests), (io::ErrorKind::TimedOut, 1));
    }

    #[test]
    fn an_empty_packet_does_not_end_a_read() {
        let empty = || (0, Ok(()));
        let (read, requests) = read_results(10_000, vec![empty(), empty(), (1, Ok(()))]);
        assert_eq!((read.unwrap(), requests), (1, 3));
        // Only empty packets: no data, and not an error, so a caller treats
        // it like before as an answer without bytes.
        let (read, requests) = read_results(10_000, vec![empty(), (0, timed_out())]);
        assert_eq!((read.unwrap(), requests), (0, 2));
        let start = Instant::now();
        let (read, requests) = read_results(20, Vec::new());
        assert_eq!(read.unwrap(), 0);
        assert!(requests > 1 && start.elapsed() >= Duration::from_millis(20));
        // Another error is reported.
        let gone = (0, Err(io::ErrorKind::NotConnected.into()));
        let (read, _) = read_results(10_000, vec![empty(), gone]);
        assert_eq!(read.unwrap_err().kind(), io::ErrorKind::NotConnected);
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
        assert!(!a.was_abandoned());
        drop((a, b));
    }
}
