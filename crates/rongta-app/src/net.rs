//! Printers reached over the network (raw TCP, usually port 9100).
//!
//! [`NetBackend`] implements [`Backend`] for addresses the user entered, so
//! [`App`](crate::App) prints and reads the status as it does over USB.
//! Rongta's own tool also talks to its network printers over TCP and fills
//! in port 9100.
//!
//! **Not tested with an RP332 Ethernet interface.** The tests use a local
//! listener and the [`emulator`](crate::emulator). Whether a real printer
//! answers `DLE EOT` over the network, and whether it accepts a second
//! connection while one is open, is unknown.
//!
//! What differs from USB:
//!
//! * The device lock covers only Wrongta programs on this computer. Print
//!   jobs from Windows queues or from other computers are not detected, so a
//!   command can end up between two parts of someone else's receipt unless
//!   the printer serves one connection at a time.
//! * A successful write means that this computer accepted the data. The
//!   printer may still lose it, for example when it is switched off.
//! * There is no identity to check. Whatever answers at the address gets
//!   the data.
//! * Changing the settings or logos stored in a printer was never tried over
//!   a network, and new Ethernet settings can cut off the connection they
//!   arrive on. [`App`](crate::App) refuses both for a network printer, so
//!   front ends should offer them only for USB printers (see
//!   [`is_network_printer`]).

use std::fmt;
use std::io::{self, Read, Write};
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, Shutdown, SocketAddr, TcpStream, ToSocketAddrs};
use std::str::FromStr;
use std::sync::mpsc;
use std::time::{Duration, Instant};

use rongta_usb::{DeviceId, DeviceLock, UsbPrinter, DEFAULT_TIMEOUT};

use crate::{Backend, Connection};

/// The port of raw TCP printing.
pub const DEFAULT_PORT: u16 = 9100;

/// Start of the port name and path of every network printer. USB printers
/// use `RongtaUSB PORT:` names and `\\?\usb#` paths, so profiles and locks
/// of the two kinds can never meet.
pub const PORT_NAME_PREFIX: &str = "tcp:";

/// Bytes handed to the socket at once. Each piece has to be accepted within
/// the timeout, so a long document can take longer than one timeout as long
/// as the printer keeps reading.
const WRITE_CHUNK: usize = 4096;
/// Time between two attempts on a socket that is not ready.
const POLL: Duration = Duration::from_millis(1);
/// Longest answer read at once.
const ANSWER_LEN: usize = crate::ANSWER_BUFFER_LEN;
/// How long to wait for the rest of an answer that came in several pieces.
const ANSWER_GAP: Duration = Duration::from_millis(20);
/// How long to look for stale input, and how many times.
const DRAIN_TIMEOUT: Duration = Duration::from_millis(20);
const MAX_DRAIN_READS: usize = 32;
/// How long closing waits for the next answer, or for the printer to close
/// its side.
const CLOSE_WAIT: Duration = Duration::from_millis(250);

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
enum Host {
    Ip(IpAddr),
    /// Lower case, without a trailing dot.
    Name(String),
}

/// Address of a network printer: a host name or IP address and a port.
///
/// Parsed from `192.168.1.50`, `printer.local:9100`, `[fe80::1]:9100` or
/// `fe80::1`. Two spellings of one address compare equal and share a profile.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct NetAddress {
    host: Host,
    port: u16,
}

impl NetAddress {
    /// The name this printer has in place of a USB port name. The settings
    /// profile is stored under it.
    pub fn port_name(&self) -> String {
        format!("{PORT_NAME_PREFIX}{self}")
    }

    /// The address in a port name made by [`NetAddress::port_name`].
    pub fn from_port_name(name: &str) -> Option<Self> {
        name.strip_prefix(PORT_NAME_PREFIX)?.parse().ok()
    }

    /// The record that stands for this printer in [`App`](crate::App). It
    /// has no USB IDs, serial number or USB port.
    pub fn printer(&self) -> UsbPrinter {
        let name = self.port_name();
        let mut printer = UsbPrinter::new(name.clone(), name.clone(), 0, 0, None);
        printer.id = DeviceId::instance(&name);
        printer.port_name = name;
        printer.model = Some("Network printer".into());
        printer
    }
}

/// True for a record made by [`NetAddress::printer`].
pub fn is_network_printer(printer: &UsbPrinter) -> bool {
    printer.port_name.starts_with(PORT_NAME_PREFIX)
}

impl fmt::Display for NetAddress {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match &self.host {
            Host::Ip(ip) => SocketAddr::new(*ip, self.port).fmt(f),
            Host::Name(name) => write!(f, "{name}:{}", self.port),
        }
    }
}

impl FromStr for NetAddress {
    type Err = String;

    fn from_str(text: &str) -> Result<Self, String> {
        let text = text.trim();
        if text.is_empty() {
            return Err("enter the printer's IP address or host name".into());
        }
        if text.contains("//") {
            return Err(format!(
                "{text:?} is a web address; enter only the IP address or host name"
            ));
        }
        let (host, port) = if let Some(rest) = text.strip_prefix('[') {
            let (inside, after) = rest
                .split_once(']')
                .ok_or_else(|| format!("{text:?} has no closing bracket"))?;
            let port = match after {
                "" => None,
                _ => Some(after.strip_prefix(':').ok_or_else(|| {
                    format!("{text:?}: expected a colon and a port after the bracket")
                })?),
            };
            (Host::Ip(IpAddr::V6(parse_ipv6(inside)?)), port)
        } else if text.matches(':').count() > 1 {
            let ip = parse_ipv6(text).map_err(|e| {
                format!("{e}; write an IPv6 address with a port as [address]:{DEFAULT_PORT}")
            })?;
            (Host::Ip(IpAddr::V6(ip)), None)
        } else {
            let (host, port) = match text.split_once(':') {
                Some((host, port)) => (host, Some(port)),
                None => (text, None),
            };
            (parse_host(host)?, port)
        };
        let port = port.map_or(Ok(DEFAULT_PORT), parse_port)?;
        // `::ffff:192.168.1.50` is the same printer as 192.168.1.50.
        let host = match host {
            Host::Ip(ip) => Host::Ip(ip.to_canonical()),
            name => name,
        };
        if let Host::Ip(ip) = host {
            let broadcast = ip == IpAddr::V4(Ipv4Addr::BROADCAST);
            if ip.is_unspecified() || ip.is_multicast() || broadcast {
                return Err(format!("{ip} is not the address of one printer"));
            }
        }
        Ok(NetAddress { host, port })
    }
}

fn parse_port(text: &str) -> Result<u16, String> {
    // `parse` alone would also accept "+9100".
    text.parse()
        .ok()
        .filter(|&port| port != 0 && text.bytes().all(|b| b.is_ascii_digit()))
        .ok_or_else(|| format!("{text:?} is not a port number from 1 to 65535"))
}

fn parse_ipv6(text: &str) -> Result<Ipv6Addr, String> {
    if text.contains('%') {
        return Err(format!(
            "{text:?}: addresses with a network zone (%) are not supported"
        ));
    }
    text.parse()
        .map_err(|_| format!("{text:?} is not an IPv6 address"))
}

fn parse_host(text: &str) -> Result<Host, String> {
    if !text.is_empty() && text.bytes().all(|b| b.is_ascii_digit() || b == b'.') {
        // Digits and dots only: a mistyped address, never a host name.
        return text
            .parse()
            .map(|ip| Host::Ip(IpAddr::V4(ip)))
            .map_err(|_| format!("{text:?} is not an IPv4 address such as 192.168.1.50"));
    }
    let name = text.strip_suffix('.').unwrap_or(text);
    let label_ok = |label: &str| {
        (1..=63).contains(&label.len())
            && !label.starts_with('-')
            && !label.ends_with('-')
            && label
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
    };
    if name.len() > 253 || !name.split('.').all(label_ok) {
        return Err(format!("{text:?} is not a host name or IP address"));
    }
    Ok(Host::Name(name.to_ascii_lowercase()))
}

/// The socket addresses of `address`. A name lookup has no timeout of its
/// own, so it runs on a thread that is left behind when it takes too long.
fn resolve(address: &NetAddress, timeout: Duration) -> Result<Vec<SocketAddr>, String> {
    let name = match &address.host {
        Host::Ip(ip) => return Ok(vec![SocketAddr::new(*ip, address.port)]),
        Host::Name(name) => name.clone(),
    };
    let port = address.port;
    let (sender, receiver) = mpsc::channel();
    let lookup = {
        let name = name.clone();
        move || {
            let found = (name.as_str(), port)
                .to_socket_addrs()
                .map(|found| found.collect::<Vec<_>>());
            let _ = sender.send(found);
        }
    };
    std::thread::Builder::new()
        .name("printer-lookup".into())
        .spawn(lookup)
        .map_err(|e| format!("cannot look up {name}: {e}"))?;
    match receiver.recv_timeout(timeout) {
        Ok(Ok(found)) if !found.is_empty() => Ok(found),
        Ok(Ok(_)) => Err(format!("{name} has no address on this network")),
        Ok(Err(e)) => Err(format!(
            "cannot find {name} on the network: {e}. Check the name, or enter the IP address."
        )),
        Err(_) => Err(format!(
            "looking up {name} took too long. Check the network, or enter the IP address."
        )),
    }
}

/// Try `attempt` on a non-blocking socket until it succeeds. `Ok(None)`
/// means that nothing happened within `timeout`.
///
/// Socket timeouts would be shorter, but Windows documents that a connection
/// is in an indeterminate state and has to be closed once one of them has
/// elapsed. Here that is an everyday event: it is how a program notices that
/// there is no stale input or that an answer is complete.
pub(crate) fn wait<T>(
    timeout: Duration,
    pause: Duration,
    mut attempt: impl FnMut() -> io::Result<T>,
) -> io::Result<Option<T>> {
    let start = Instant::now();
    loop {
        match attempt() {
            Ok(value) => return Ok(Some(value)),
            Err(e)
                if matches!(
                    e.kind(),
                    io::ErrorKind::WouldBlock | io::ErrorKind::Interrupted
                ) => {}
            Err(e) => return Err(e),
        }
        let left = timeout.saturating_sub(start.elapsed());
        if left.is_zero() {
            return Ok(None);
        }
        std::thread::sleep(left.min(pause));
    }
}

fn connect(address: &NetAddress, timeout: Duration) -> Result<TcpStream, String> {
    let start = Instant::now();
    let targets = resolve(address, timeout)?;
    let mut last = None;
    for (i, target) in targets.iter().enumerate() {
        // Share the time that is left among the addresses still to try.
        let tries = u32::try_from(targets.len() - i).unwrap_or(u32::MAX);
        let share = timeout.saturating_sub(start.elapsed()) / tries;
        match TcpStream::connect_timeout(target, share.max(Duration::from_millis(1))) {
            Ok(stream) => return Ok(stream),
            Err(e) => last = Some(e),
        }
    }
    Err(match last {
        Some(e) if e.kind() == io::ErrorKind::ConnectionRefused => format!(
            "{address} refused the connection. Check the address and the port. The printer may \
             also be busy with another computer."
        ),
        Some(e) if e.kind() == io::ErrorKind::TimedOut => format!(
            "{address} did not answer. Check the address, the printer's power and the network \
             cable."
        ),
        Some(e) => format!("cannot connect to {address}: {e}"),
        None => format!("{address} has no address on this network"),
    })
}

/// [`Backend`] for printers at known network addresses.
///
/// [`Backend::printers`] lists the addresses without contacting them.
/// Nothing here searches the network.
#[derive(Debug, Clone, Default)]
pub struct NetBackend {
    addresses: Vec<NetAddress>,
}

impl NetBackend {
    /// Duplicate addresses are kept once.
    pub fn new(addresses: impl IntoIterator<Item = NetAddress>) -> Self {
        let mut unique: Vec<NetAddress> = Vec::new();
        for address in addresses {
            if !unique.contains(&address) {
                unique.push(address);
            }
        }
        NetBackend { addresses: unique }
    }
}

impl Backend for NetBackend {
    fn printers(&mut self) -> Result<Vec<UsbPrinter>, String> {
        Ok(self.addresses.iter().map(NetAddress::printer).collect())
    }

    fn open(&mut self, printer: &UsbPrinter) -> Result<Box<dyn Connection>, String> {
        self.open_with_timeout(printer, DEFAULT_TIMEOUT)
    }

    fn open_with_timeout(
        &mut self,
        printer: &UsbPrinter,
        timeout: Duration,
    ) -> Result<Box<dyn Connection>, String> {
        let address = NetAddress::from_port_name(&printer.port_name)
            .ok_or_else(|| format!("{} is not a network printer", printer.port_name))?;
        let port = &printer.port_name;
        let lock = DeviceLock::acquire(port, timeout).map_err(|e| {
            if e.kind() == io::ErrorKind::TimedOut {
                format!("{port} {BUSY}. Try again when it has finished.")
            } else {
                format!("cannot lock {port}: {e}")
            }
        })?;
        let stream = connect(&address, timeout)?;
        stream
            .set_nonblocking(true)
            .map_err(|e| format!("cannot use the connection to {address}: {e}"))?;
        // Without this the system can hold back the short status requests.
        let _ = stream.set_nodelay(true);
        Ok(Box::new(NetConnection {
            stream,
            path: printer.path.clone(),
            timeout,
            failed: false,
            lock,
        }))
    }
}

struct NetConnection {
    // Field order matters: the socket is closed before the lock is released.
    stream: TcpStream,
    path: String,
    timeout: Duration,
    /// After a failed write nobody knows how much the printer got.
    failed: bool,
    lock: DeviceLock,
}

/// Marks the one error of [`NetBackend::open_with_timeout`] that says
/// nothing about the network.
pub(crate) const BUSY: &str = "is busy because another Wrongta program is using it";
const CLOSED: &str = "the printer closed the connection";

impl NetConnection {
    /// One read of at most `buf.len()` bytes. `Ok(None)` is a timeout.
    fn read_once(&mut self, buf: &mut [u8], timeout: Duration) -> Result<Option<usize>, String> {
        let cause = match wait(timeout, POLL, || self.stream.read(buf)) {
            Ok(Some(0)) => CLOSED.to_string(),
            Ok(read) => return Ok(read),
            Err(e) => format!("the connection to the printer failed: {e}"),
        };
        self.failed = true;
        Err(cause)
    }
}

impl Connection for NetConnection {
    fn write_all(&mut self, data: &[u8]) -> Result<(), String> {
        if self.failed {
            return Err("the connection to the printer was lost".into());
        }
        let mut written = 0;
        while written < data.len() {
            let piece = &data[written..data.len().min(written + WRITE_CHUNK)];
            let cause = match wait(self.timeout, POLL, || self.stream.write(piece)) {
                Ok(Some(0)) => CLOSED.to_string(),
                Ok(Some(n)) => {
                    written += n;
                    continue;
                }
                Ok(None) => {
                    "the printer stopped accepting data; check its paper, cover and power".into()
                }
                Err(e) => format!("the connection to the printer failed: {e}"),
            };
            self.failed = true;
            return Err(if written > 0 {
                format!("{cause} (after {written} of {} bytes)", data.len())
            } else {
                cause
            });
        }
        Ok(())
    }

    fn query(&mut self, data: &[u8], timeout: Duration) -> Result<Vec<u8>, String> {
        self.write_all(data)?;
        let mut buf = [0u8; ANSWER_LEN];
        let mut len = self
            .read_once(&mut buf, timeout)?
            .ok_or("timed out reading from printer")?;
        // TCP can deliver one answer in several pieces.
        while len < buf.len() {
            match self.read_once(&mut buf[len..], ANSWER_GAP) {
                Ok(Some(n)) => len += n,
                // The answer itself is complete even if the printer hangs up.
                Ok(None) | Err(_) => break,
            }
        }
        Ok(buf[..len].to_vec())
    }

    fn notice(&self) -> Option<String> {
        self.lock
            .was_abandoned()
            .then(|| crate::abandoned_notice(&self.path))
    }

    fn read_more(&mut self, timeout: Duration) -> Result<Vec<u8>, String> {
        let mut buf = [0u8; ANSWER_LEN];
        match self.read_once(&mut buf, timeout) {
            Ok(read) => Ok(buf[..read.unwrap_or(0)].to_vec()),
            // Hanging up is one way to end an answer.
            Err(e) if e == CLOSED => Ok(Vec::new()),
            Err(e) => Err(e),
        }
    }

    fn device_path(&self) -> &str {
        &self.path
    }

    fn set_timeout(&mut self, timeout: Duration) {
        self.timeout = timeout;
    }

    fn drain_input(&mut self) -> Result<usize, String> {
        self.drain_input_with_timeout(Duration::MAX)
    }

    fn drain_input_with_timeout(&mut self, timeout: Duration) -> Result<usize, String> {
        let start = Instant::now();
        let mut buf = [0u8; ANSWER_LEN];
        let mut total = 0;
        for _ in 0..MAX_DRAIN_READS {
            if timeout.saturating_sub(start.elapsed()) < DRAIN_TIMEOUT {
                return Err("The printer did not clear pending input in time.".into());
            }
            match self.read_once(&mut buf, DRAIN_TIMEOUT) {
                Ok(Some(n)) => total += n,
                Ok(None) => break,
                Err(e) => return Err(format!("cannot clear pending input: {e}")),
            }
        }
        Ok(total)
    }
}

impl Drop for NetConnection {
    /// Closing a socket that still has unread input resets the connection,
    /// and the printer may then discard print data it has not read. So say
    /// that nothing more is coming and give the printer a moment to finish.
    /// While its answers keep coming it is still working through the data,
    /// so only a pause ends the wait early, and [`crate::App::timeout`] ends it in
    /// any case.
    fn drop(&mut self) {
        if self.failed || self.stream.shutdown(Shutdown::Write).is_err() {
            return;
        }
        let start = Instant::now();
        let mut buf = [0u8; ANSWER_LEN];
        loop {
            let left = self.timeout.saturating_sub(start.elapsed()).min(CLOSE_WAIT);
            if left.is_zero() || !matches!(self.read_once(&mut buf, left), Ok(Some(_))) {
                return;
            }
        }
    }
}

/// A backend and network printers in one list, for front ends that show
/// both. Network printers follow the printers of `local`.
pub struct WithNetwork<B> {
    pub local: B,
    pub network: NetBackend,
}

impl<B: Backend> WithNetwork<B> {
    fn backend_for(&mut self, printer: &UsbPrinter) -> &mut dyn Backend {
        if is_network_printer(printer) {
            &mut self.network
        } else {
            &mut self.local
        }
    }
}

impl<B: Backend> Backend for WithNetwork<B> {
    fn printers(&mut self) -> Result<Vec<UsbPrinter>, String> {
        let mut printers = self.local.printers()?;
        printers.extend(self.network.printers()?);
        Ok(printers)
    }

    fn open(&mut self, printer: &UsbPrinter) -> Result<Box<dyn Connection>, String> {
        self.backend_for(printer).open(printer)
    }

    fn open_with_timeout(
        &mut self,
        printer: &UsbPrinter,
        timeout: Duration,
    ) -> Result<Box<dyn Connection>, String> {
        self.backend_for(printer)
            .open_with_timeout(printer, timeout)
    }

    fn open_for_status(
        &mut self,
        printer: &UsbPrinter,
        timeout: Duration,
    ) -> Result<Box<dyn Connection>, String> {
        self.backend_for(printer).open_for_status(printer, timeout)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::emulator::{Emulator, EmulatorEvent, EmulatorOptions};
    use crate::sim::{SimBackend, SimState};
    use crate::{settings_file_name, App, StoredLogoError};
    use rongta_escpos::{nv_logo_define, NvLogo};
    use rongta_settings::ConfigGroup;
    use std::net::TcpListener;
    use std::sync::{Arc, Mutex};
    use std::thread::JoinHandle;

    fn address(text: &str) -> NetAddress {
        text.parse().unwrap()
    }

    #[test]
    fn a_long_answer_is_read_whole() {
        // Five texts of 19 bytes: more than one read returns.
        let request = [0x1D, b'I', 67].repeat(5);
        let expected = b"_Simulated printer\0".repeat(5);
        assert!(expected.len() > ANSWER_LEN);
        let options = EmulatorOptions {
            listen: "127.0.0.1:0".parse().unwrap(),
            ..Default::default()
        };
        let emulator = Emulator::start(options, |_| {}).unwrap();
        let network = NetBackend::new([address(&emulator.local_addr().to_string())]);
        for mut backend in [
            Box::new(network) as Box<dyn Backend>,
            Box::new(SimBackend::new(SimState::Ok)),
        ] {
            let mut app = App::new(std::env::temp_dir().join("wrongta-long-answer-unused"));
            app.refresh(backend.as_mut()).unwrap();
            app.select(0);
            let answer = app
                .query_raw(backend.as_mut(), &request, Duration::from_secs(2))
                .unwrap();
            assert_eq!(answer, expected);
            assert!(app.query_status(backend.as_mut()).unwrap().printer.online);
        }
        emulator.stop();

        // A printer that hangs up after its answer.
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let target = address(&listener.local_addr().unwrap().to_string());
        let server = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            stream.read_exact(&mut [0; 3]).unwrap();
            stream.write_all(&[7; ANSWER_LEN + 1]).unwrap();
        });
        let mut backend = NetBackend::new([target]);
        let mut app = App::new(std::env::temp_dir().join("wrongta-long-answer-unused"));
        app.refresh(&mut backend).unwrap();
        let answer = app
            .query_raw(&mut backend, &request[..3], Duration::from_secs(2))
            .unwrap();
        assert_eq!(answer, [7; ANSWER_LEN + 1]);
        assert!(!app.log.iter().any(|e| e.kind == crate::LogKind::Error));
        server.join().unwrap();
    }

    #[test]
    fn addresses_are_parsed_and_normalised() {
        for (text, shown) in [
            ("192.168.1.50", "192.168.1.50:9100"),
            (" 192.168.1.50:9101 ", "192.168.1.50:9101"),
            ("Kitchen", "kitchen:9100"),
            ("Kitchen.Local.:9100", "kitchen.local:9100"),
            ("printer_2", "printer_2:9100"),
            ("tcp:9100", "tcp:9100"),
            ("[FE80::1]", "[fe80::1]:9100"),
            ("[fe80:0::1]:9102", "[fe80::1]:9102"),
            ("fe80::1", "[fe80::1]:9100"),
            ("::1", "[::1]:9100"),
            ("[::ffff:192.168.1.50]:9101", "192.168.1.50:9101"),
        ] {
            let parsed = address(text);
            assert_eq!(parsed.to_string(), shown, "{text}");
            assert_eq!(address(shown), parsed, "{shown}");
            assert_eq!(
                NetAddress::from_port_name(&parsed.port_name()),
                Some(parsed)
            );
        }
    }

    #[test]
    fn mistyped_addresses_are_refused_with_a_reason() {
        for (text, reason) in [
            ("", "enter"),
            ("  ", "enter"),
            ("http://192.168.1.50", "web address"),
            ("192.168.1", "IPv4"),
            ("192.168.1.256", "IPv4"),
            ("192.168.1.50.", "IPv4"),
            ("192.168.1.50:", "port number"),
            ("192.168.1.50:0", "port number"),
            ("192.168.1.50:65536", "port number"),
            ("192.168.1.50:+9100", "port number"),
            ("192.168.1.50:lpt", "port number"),
            (":9100", "host name"),
            ("two words", "host name"),
            ("-dash", "host name"),
            ("a..b", "host name"),
            ("k\u{fc}che", "host name"),
            (r"\\server\printer", "host name"),
            ("[fe80::1", "bracket"),
            ("[fe80::1]9100", "colon"),
            ("[192.168.1.50]", "IPv6"),
            ("fe80::1:2:3:4:5:6:7:9100", "[address]:9100"),
            ("fe80::1%eth0", "zone"),
            ("0.0.0.0", "one printer"),
            ("255.255.255.255", "one printer"),
            ("224.0.0.1", "one printer"),
            ("::", "one printer"),
            ("::ffff:255.255.255.255", "one printer"),
        ] {
            let err = text.parse::<NetAddress>().unwrap_err();
            assert!(err.contains(reason), "{text:?}: {err}");
        }
    }

    #[test]
    fn network_profiles_and_locks_never_meet_usb_ones() {
        let printer = address("192.168.1.50").printer();
        assert!(is_network_printer(&printer));
        assert_eq!(printer.port_name, "tcp:192.168.1.50:9100");
        assert_eq!(printer.usb_port, None);
        assert_eq!(printer.serial, None);
        let file = settings_file_name(&printer.port_name);
        assert!(file.starts_with("tcp_192.168.1.50_9100~"), "{file}");
        // Every USB printer's file starts with this.
        for usb in crate::sim::demo_printers() {
            assert!(!is_network_printer(&usb));
            assert!(settings_file_name(&usb.port_name).starts_with("RongtaUSB_PORT_"));
        }
        // Names that differ only in characters a file name cannot hold.
        assert_ne!(
            settings_file_name(&address("a_b").port_name()),
            settings_file_name(&address("a-b").port_name())
        );
        assert_ne!(
            settings_file_name(&address("10.0.0.1:9100").port_name()),
            settings_file_name(&address("10.0.0.1:9101").port_name())
        );
    }

    /// An app with one network printer.
    fn app(target: SocketAddr, timeout: Duration) -> (App, NetBackend) {
        let mut backend = NetBackend::new([target.to_string().parse().unwrap()]);
        let mut app = App::new(std::env::temp_dir().join("wrongta-net-test-unused"));
        app.timeout = timeout;
        app.refresh(&mut backend).unwrap();
        assert_eq!(app.selected, Some(0));
        (app, backend)
    }

    const SHORT: Duration = Duration::from_millis(200);
    const LONG: Duration = Duration::from_secs(20);

    type Received = Arc<Mutex<Vec<u8>>>;

    fn emulated(state: SimState) -> (Emulator, Received) {
        let received = Received::default();
        let sink = received.clone();
        let options = EmulatorOptions {
            listen: (Ipv4Addr::LOCALHOST, 0).into(),
            state,
            ..EmulatorOptions::default()
        };
        let emulator = Emulator::start(options, move |event| {
            if let EmulatorEvent::Data { bytes, .. } = event {
                sink.lock().unwrap().extend_from_slice(bytes);
            }
        })
        .unwrap();
        (emulator, received)
    }

    /// Wait until the emulator has read `end`. Closing a connection does not
    /// wait for that on a loaded machine.
    fn wait_for(received: &Received, end: &[u8]) {
        let start = Instant::now();
        while !received.lock().unwrap().ends_with(end) {
            assert!(start.elapsed() < LONG, "the data did not arrive");
            std::thread::sleep(Duration::from_millis(1));
        }
    }

    #[test]
    fn status_and_data_work_against_the_emulator() {
        let (emulator, received) = emulated(SimState::NearEnd);
        let (mut app, mut backend) = app(emulator.local_addr(), LONG);
        let report = app.query_status(&mut backend).unwrap();
        assert!(report.printer.online && report.paper.near_end);
        emulator.set_state(SimState::PaperOut);
        let report = app.query_status(&mut backend).unwrap();
        assert_eq!(report.summary(), "offline, paper out");
        let image = [0x10, 0x04, 0x01].repeat(50_000);
        app.write(&mut backend, &image).unwrap();
        wait_for(&received, &image);
    }

    #[test]
    fn nothing_stored_in_the_printer_is_changed_over_the_network() {
        let (emulator, received) = emulated(SimState::Ok);
        let (mut app, mut backend) = app(emulator.local_addr(), LONG);
        let mut refused = Vec::new();
        let logo = NvLogo::from_raster(1, &[0x80]).unwrap();
        for group in ConfigGroup::ALL {
            refused.push(app.apply_group(&mut backend, group).unwrap_err());
        }
        let mut stored = vec![
            b"\x1D(E\x03\0\x01IN".to_vec(),
            [b"Hello\n", &nv_logo_define(std::slice::from_ref(&logo)).unwrap()[..]].concat(),
        ];
        let frames = app.settings.group_frames(ConfigGroup::PaperSave).unwrap();
        stored.push(frames.concat());
        for data in &stored {
            refused.push(app.write(&mut backend, data).unwrap_err());
            refused.push(app.query_raw(&mut backend, data, LONG).unwrap_err());
        }
        for result in [
            app.define_stored_logos(&mut backend, &[logo]),
            app.clear_stored_logos(&mut backend),
        ] {
            let Err(StoredLogoError::NotSent(err)) = result else {
                panic!("{result:?}");
            };
            refused.push(err);
        }
        for err in refused {
            assert!(err.contains("only be changed over USB"), "{err}");
        }
        // Printing and the modes of the profile still work, and they are all
        // that arrived.
        app.apply_settings(&mut backend).unwrap();
        app.print_test(&mut backend).unwrap();
        let mut expected = app.settings.to_escpos();
        expected.extend(app.test_page.encode());
        wait_for(&received, &expected);
        assert_eq!(*received.lock().unwrap(), expected);
    }

    #[test]
    fn closing_waits_for_a_printer_that_still_reads_and_answers() {
        const PIECE: usize = 64 * 1024;
        const PIECES: usize = 8;
        let listener = std::net::TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        let address = listener.local_addr().unwrap();
        // It needs twice CLOSE_WAIT and answers all the time, so its answers
        // are waiting unread when the program is done writing.
        let printer = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let mut piece = vec![0; PIECE];
            for _ in 0..PIECES {
                stream.read_exact(&mut piece)?;
                stream.write_all(&[0x12])?;
                std::thread::sleep(CLOSE_WAIT / 4);
            }
            io::Result::Ok(())
        });
        let (mut app, mut backend) = app(address, LONG);
        app.write(&mut backend, &vec![0; PIECE * PIECES]).unwrap();
        printer.join().unwrap().expect("the end of the data was lost");
    }

    #[test]
    fn a_long_document_does_not_extend_the_wait_for_a_printer_that_keeps_sending() {
        const LEN: usize = 20 * 16 * 1024;
        let (target, thread) = peer(|mut stream| {
            stream.read_exact(&mut vec![0; LEN]).unwrap();
            while stream.write_all(&[0x12]).is_ok() {
                std::thread::sleep(CLOSE_WAIT / 10);
            }
        });
        let (mut app, mut backend) = app(target, Duration::from_secs(1));
        let start = Instant::now();
        app.write(&mut backend, &[0; LEN]).unwrap();
        assert!(start.elapsed() < LONG / 2, "{:?}", start.elapsed());
        thread.join().unwrap();
    }

    #[test]
    fn invalid_answers_are_not_taken_for_a_status() {
        let (emulator, _) = emulated(SimState::Garbage);
        let (mut app, mut backend) = app(emulator.local_addr(), LONG);
        let err = app.query_status(&mut backend).unwrap_err();
        assert!(err.contains("invalid status answer"), "{err}");
    }

    /// Serve one connection with `work`.
    fn peer(work: impl FnOnce(TcpStream) + Send + 'static) -> (SocketAddr, JoinHandle<()>) {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        let address = listener.local_addr().unwrap();
        let thread = std::thread::spawn(move || work(listener.accept().unwrap().0));
        (address, thread)
    }

    fn open(target: SocketAddr, timeout: Duration) -> Box<dyn Connection> {
        let mut backend = NetBackend::new([target.to_string().parse().unwrap()]);
        let printer = backend.printers().unwrap().remove(0);
        backend.open_with_timeout(&printer, timeout).unwrap()
    }

    #[test]
    fn a_silent_printer_times_out() {
        let (emulator, _) = emulated(SimState::Silent);
        let mut conn = open(emulator.local_addr(), LONG);
        let start = Instant::now();
        let err = conn.query(&[0x10, 4, 1], SHORT).unwrap_err();
        assert!(err.contains("timed out"), "{err}");
        assert!(start.elapsed() >= SHORT);
        assert!(start.elapsed() < LONG / 2);
        // The connection itself is still good.
        conn.write_all(b"text").unwrap();
    }

    #[test]
    fn a_slow_answer_in_pieces_is_read_whole() {
        let (target, thread) = peer(|mut stream| {
            stream.set_nodelay(true).unwrap();
            let mut request = [0; 3];
            while stream.read_exact(&mut request).is_ok() {
                std::thread::sleep(Duration::from_millis(30));
                stream.write_all(b"_RP").unwrap();
                std::thread::sleep(Duration::from_millis(2));
                stream.write_all(b"332\0").unwrap();
            }
        });
        let mut conn = open(target, LONG);
        // On a loaded machine the pieces can be further apart than the
        // connection waits, so one whole answer in several is enough.
        let whole = (0..20).any(|_| {
            conn.drain_input().unwrap();
            conn.query(b"\x1DI\x43", LONG).unwrap() == b"_RP332\0"
        });
        assert!(whole);
        drop(conn);
        thread.join().unwrap();
    }

    #[test]
    fn waiting_ends_with_a_result_an_error_or_the_timeout() {
        let blocked = || io::Error::from(io::ErrorKind::WouldBlock);
        let mut calls = 0;
        let mut third = || {
            calls += 1;
            if calls < 3 {
                Err(blocked())
            } else {
                Ok(calls)
            }
        };
        assert_eq!(wait(LONG, POLL, &mut third).unwrap(), Some(3));
        let start = Instant::now();
        let never = wait(SHORT, POLL, || Err::<(), _>(blocked())).unwrap();
        assert_eq!(never, None);
        assert!(start.elapsed() >= SHORT);
        // Without any time there is still one attempt.
        assert_eq!(wait(Duration::ZERO, POLL, || Ok(1)).unwrap(), Some(1));
        let reset = || Err::<(), _>(io::Error::from(io::ErrorKind::ConnectionReset));
        let error = wait(LONG, POLL, reset).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::ConnectionReset);
    }

    #[test]
    fn a_late_answer_is_drained_before_the_next_request() {
        let (target, thread) = peer(|mut stream| {
            stream.write_all(&[0x12, 0x12]).unwrap();
            let mut request = [0; 3];
            stream.read_exact(&mut request).unwrap();
            stream.write_all(&[0x1A]).unwrap();
            let _ = stream.read(&mut request);
        });
        let mut conn = open(target, LONG);
        let start = Instant::now();
        let mut drained = 0;
        while drained < 2 && start.elapsed() < LONG {
            drained += conn.drain_input().unwrap();
        }
        assert_eq!(drained, 2);
        assert_eq!(conn.query(&[0x10, 4, 1], LONG).unwrap(), [0x1A]);
        drop(conn);
        thread.join().unwrap();
    }

    #[test]
    fn a_closed_connection_is_reported_and_stays_failed() {
        let (target, thread) = peer(drop);
        let mut conn = open(target, LONG);
        thread.join().unwrap();
        let err = conn.query(&[0x10, 4, 1], LONG).unwrap_err();
        assert!(
            err.contains("closed the connection") || err.contains("connection to the printer"),
            "{err}"
        );
        let err = conn.write_all(b"more").unwrap_err();
        assert!(err.contains("was lost"), "{err}");
    }

    #[test]
    fn closing_with_unread_input_loses_no_print_data() {
        let (target, thread) = peer(|mut stream| {
            // An automatic status message that nobody asked for.
            stream.write_all(&[0x14, 0, 0, 0x0F]).unwrap();
            // The printer is busy when the connection is closed.
            std::thread::sleep(Duration::from_millis(150));
            let mut data = Vec::new();
            stream.read_to_end(&mut data).unwrap();
            assert_eq!(data.len(), 50_000);
        });
        let mut conn = open(target, LONG);
        conn.write_all(&[b'x'; 50_000]).unwrap();
        // Time for the status message to arrive.
        std::thread::sleep(Duration::from_millis(50));
        drop(conn);
        thread.join().unwrap();
    }

    #[test]
    fn a_printer_that_stops_reading_fails_the_write() {
        let (sender, hold) = mpsc::channel::<()>();
        let (target, thread) = peer(move |stream| {
            // Accept and never read until the test is done.
            let _ = hold.recv();
            drop(stream);
        });
        let mut conn = open(target, SHORT);
        // Far more than the socket buffers of both sides hold.
        let err = conn.write_all(&vec![0u8; 64 << 20]).unwrap_err();
        assert!(err.contains("stopped accepting data"), "{err}");
        assert!(err.contains("of 67108864 bytes"), "{err}");
        drop(conn);
        drop(sender);
        thread.join().unwrap();
    }

    #[test]
    fn a_refused_connection_says_what_to_check() {
        // A port that was free a moment ago and has no listener now.
        let target = TcpListener::bind((Ipv4Addr::LOCALHOST, 0))
            .unwrap()
            .local_addr()
            .unwrap();
        let (mut app, mut backend) = app(target, LONG);
        let err = app.initialize(&mut backend).unwrap_err();
        assert!(err.contains("refused the connection"), "{err}");
        assert!(err.contains(&target.to_string()), "{err}");
    }

    #[test]
    fn a_host_name_is_looked_up() {
        let (emulator, _) = emulated(SimState::Ok);
        let name = format!("localhost:{}", emulator.local_addr().port());
        let mut backend = NetBackend::new([name.parse().unwrap()]);
        let printer = backend.printers().unwrap().remove(0);
        let mut conn = backend.open_with_timeout(&printer, LONG).unwrap();
        assert_eq!(conn.query(&[0x10, 4, 1], LONG).unwrap(), [0x12]);
    }

    #[test]
    fn network_and_local_printers_share_one_list() {
        let (emulator, received) = emulated(SimState::PaperOut);
        let target: NetAddress = emulator.local_addr().to_string().parse().unwrap();
        let mut backend = WithNetwork {
            local: SimBackend::new(SimState::Ok),
            network: NetBackend::new([target.clone(), target]),
        };
        let mut app = App::new(std::env::temp_dir().join("wrongta-net-test-unused"));
        app.timeout = LONG;
        app.refresh(&mut backend).unwrap();
        assert_eq!(app.printers.len(), 4);
        app.select(0);
        assert!(app.query_status(&mut backend).unwrap().printer.online);
        app.write(&mut backend, b"local").unwrap();
        app.select(3);
        assert!(!app.query_status(&mut backend).unwrap().printer.online);
        app.write(&mut backend, b"remote").unwrap();
        wait_for(&received, b"remote");
        let usb = &app.printers[0].port_name;
        assert_eq!(backend.local.sim().written(usb), b"local");
    }

    #[test]
    fn a_usb_printer_is_never_opened_over_the_network() {
        let mut backend = NetBackend::default();
        let usb = crate::sim::demo_printers().remove(0);
        assert!(backend.open(&usb).err().unwrap().contains("not a network"));
    }
}
