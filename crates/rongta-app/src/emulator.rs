//! A virtual network receipt printer.
//!
//! [`Emulator`] listens on a TCP port (loopback and 9100 unless told
//! otherwise), hands every received byte to a callback and answers
//! `DLE EOT`, `GS r` and `GS I` for a chosen [`SimState`]. The command line
//! tool uses it to show what a program prints without paper, and tests use
//! it as the other end of [`net`](crate::net).
//!
//! It is a protocol stand-in, not a model of an RP332. It has no receive
//! buffer that fills up, takes no time to print, and answers `GS r` and
//! `GS I` at once even while it reports paper out. A real printer handles
//! those two in the order of its print data.

use std::io::{self, Read, Write};
use std::net::{IpAddr, Ipv4Addr, SocketAddr, TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use crate::net::{self, DEFAULT_PORT};
use crate::sim::SimState;

// ---------------------------------------------------------------------------
// Finding requests in a print stream
// ---------------------------------------------------------------------------

/// A command that a printer answers.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Request {
    /// `DLE EOT n`, n from 1 to 4.
    Status(u8),
    /// `GS r 1`: paper sensors.
    Paper,
    /// `GS r 2`: drawer connector.
    Drawer,
    /// `GS I n`: printer information.
    Info(u8),
    /// Rongta's cutter count query (`1F 1B 1F 19 00 02`).
    CutterCounter,
}

/// Finds the [`Request`]s in a stream of print data.
///
/// Images, barcodes and logos can contain any byte, including `10 04 01`.
/// The scanner knows the length of the commands that carry such data and
/// skips it, and it keeps its place when a command is split over several
/// calls of [`feed`](RequestScanner::feed). Commands it does not know are
/// read as text. User-defined characters (`ESC &`) are not skipped.
#[derive(Debug, Default)]
pub struct RequestScanner {
    /// The start of a command that is not complete yet.
    head: Vec<u8>,
    /// Data bytes still to skip.
    skip: u64,
    /// Data continues up to the next NUL.
    until_nul: bool,
    /// Images of an `FS q` command still to come.
    logos: u8,
}

/// What the bytes collected so far mean.
enum Step {
    More,
    /// This many bytes are done and carry no request.
    Done(usize),
    Request(Request),
    /// The command is complete and this many data bytes follow.
    Data(u64),
    UntilNul,
    Logos(u8),
}

impl RequestScanner {
    pub fn new() -> Self {
        Self::default()
    }

    /// Read `data` and call `found` for each request that is complete.
    pub fn feed(&mut self, data: &[u8], mut found: impl FnMut(Request)) {
        let mut rest = data;
        while !rest.is_empty() {
            if self.skip > 0 {
                let n = usize::try_from(self.skip).map_or(rest.len(), |n| n.min(rest.len()));
                self.skip -= n as u64;
                rest = &rest[n..];
                continue;
            }
            if self.until_nul {
                let end = rest.iter().position(|&b| b == 0);
                self.until_nul = end.is_none();
                rest = end.map_or(&[], |at| &rest[at + 1..]);
                continue;
            }
            self.head.push(rest[0]);
            rest = &rest[1..];
            self.advance(&mut found);
        }
    }

    fn advance(&mut self, found: &mut impl FnMut(Request)) {
        while !self.head.is_empty() {
            if self.logos > 0 {
                let [xl, xh, yl, yh] = self.head[..] else {
                    return;
                };
                self.logos -= 1;
                self.skip = u64::from(word(xl, xh)) * u64::from(word(yl, yh)) * 8;
                self.head.clear();
                return;
            }
            match step(&self.head) {
                Step::More => return,
                Step::Done(n) => {
                    // The rest can start a command of its own.
                    self.head.drain(..n);
                    continue;
                }
                Step::Request(request) => found(request),
                Step::Data(n) => self.skip = n,
                Step::UntilNul => self.until_nul = true,
                Step::Logos(n) => self.logos = n,
            }
            self.head.clear();
        }
    }
}

fn word(low: u8, high: u8) -> u16 {
    u16::from_le_bytes([low, high])
}

fn step(head: &[u8]) -> Step {
    match head {
        [0x10] | [0x10, 0x04] => Step::More,
        [0x10, 0x04, n @ 1..=4] => Step::Request(Request::Status(*n)),
        [0x1B] | [0x1C] | [0x1D] => Step::More,
        [0x1B, rest @ ..] => esc_step(rest),
        [0x1C, rest @ ..] => fs_step(rest),
        [0x1D, rest @ ..] => gs_step(rest),
        [0x1F, ..] => {
            let query = rongta_escpos::rp332::cutter_counter_query();
            if head == query {
                Step::Request(Request::CutterCounter)
            } else if query.starts_with(head) {
                Step::More
            } else {
                Step::Done(1)
            }
        }
        _ => Step::Done(1),
    }
}

/// A command with `count` parameter bytes and no data. `rest` starts with
/// the byte after the prefix.
fn parameters(rest: &[u8], count: usize) -> Step {
    if rest.len() < 1 + count {
        Step::More
    } else {
        Step::Done(rest.len() + 1)
    }
}

fn esc_step(rest: &[u8]) -> Step {
    match rest {
        [b'*'] | [b'*', _] | [b'*', _, _] => Step::More,
        [b'*', mode, low, high, ..] => {
            let columns = u64::from(word(*low, *high));
            Step::Data(if *mode >= 32 { columns * 3 } else { columns })
        }
        [b'D', ..] => Step::UntilNul,
        [b'W', ..] => parameters(rest, 8),
        [b'p', ..] => parameters(rest, 3),
        [b'$' | b'\\' | b'B' | b'c', ..] => parameters(rest, 2),
        [b' ' | b'!' | b'-' | b'3' | b'=' | b'E' | b'G' | b'J' | b'K' | b'M' | b'R' | b'T'
        | b'U' | b'V' | b'a' | b'd' | b'e' | b'r' | b't' | b'{', ..] => parameters(rest, 1),
        [b'2' | b'@' | b'i' | b'm' | b'L' | b'S', ..] => Step::Done(2),
        _ => Step::Done(1),
    }
}

fn fs_step(rest: &[u8]) -> Step {
    match rest {
        [b'q'] => Step::More,
        [b'q', count, ..] => Step::Logos(*count),
        // A user-defined character: its code and 24 x 24 dots.
        [b'2', ..] => Step::Data(74),
        [b'S' | b'p', ..] => parameters(rest, 2),
        [b'!' | b'-' | b'C' | b'W', ..] => parameters(rest, 1),
        [b'&' | b'.', ..] => Step::Done(2),
        _ => Step::Done(1),
    }
}

fn gs_step(rest: &[u8]) -> Step {
    match rest {
        [b'r'] | [b'I'] => Step::More,
        [b'r', 1 | 49, ..] => Step::Request(Request::Paper),
        [b'r', 2 | 50, ..] => Step::Request(Request::Drawer),
        [b'r', ..] => Step::Done(3),
        [b'I', n, ..] => Step::Request(Request::Info(*n)),
        // Raster image: m, width in bytes, height in rows.
        [b'v', 0x30, _, xl, xh, yl, yh, ..] => {
            Step::Data(u64::from(word(*xl, *xh)) * u64::from(word(*yl, *yh)))
        }
        [b'v'] => Step::More,
        [b'v', 0x30, ..] => Step::More,
        [b'*', x, y, ..] => Step::Data(u64::from(*x) * u64::from(*y) * 8),
        [b'*', ..] => Step::More,
        [b'k'] => Step::More,
        [b'k', 0..=6, ..] => Step::UntilNul,
        [b'k', 65..=79] => Step::More,
        [b'k', 65..=79, length, ..] => Step::Data(u64::from(*length)),
        [b'(', _, low, high, ..] => Step::Data(u64::from(word(*low, *high))),
        [b'(', ..] => Step::More,
        [b'8'] => Step::More,
        [b'8', b'L', a, b, c, d, ..] => Step::Data(u64::from(u32::from_le_bytes([*a, *b, *c, *d]))),
        [b'8', b'L', ..] => Step::More,
        [b'V'] => Step::More,
        [b'V', 65 | 66 | 97 | 98 | 103 | 104, ..] => parameters(rest, 2),
        [b'V', ..] => Step::Done(3),
        [b'^', ..] => parameters(rest, 3),
        [b'$' | b'L' | b'P' | b'W' | b'\\', ..] => parameters(rest, 2),
        [b'!' | b'/' | b'B' | b'E' | b'H' | b'T' | b'a' | b'b' | b'f' | b'h' | b'j' | b'w', ..] => {
            parameters(rest, 1)
        }
        _ => Step::Done(1),
    }
}

// ---------------------------------------------------------------------------
// Server
// ---------------------------------------------------------------------------

/// How often the threads look at the stop flag.
const POLL: Duration = Duration::from_millis(50);
/// How often a connection looks for new data.
const READ_PAUSE: Duration = Duration::from_millis(5);

/// How an [`Emulator`] behaves.
#[derive(Debug, Clone)]
pub struct EmulatorOptions {
    /// Where to listen. Port 0 picks a free port. An address other than
    /// loopback lets every computer on the network send data here, so a
    /// front end should warn about it (see [`EmulatorOptions::is_loopback`]).
    pub listen: SocketAddr,
    pub state: SimState,
    /// Connections served at the same time. More are closed at once. Many
    /// real printers serve only one.
    pub max_connections: usize,
    /// Bytes accepted on one connection before it is closed.
    pub max_bytes: u64,
    /// A connection without data for this long is closed.
    pub idle_timeout: Duration,
}

impl Default for EmulatorOptions {
    fn default() -> Self {
        EmulatorOptions {
            listen: SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), DEFAULT_PORT),
            state: SimState::Ok,
            max_connections: 8,
            max_bytes: 16 * 1024 * 1024,
            idle_timeout: Duration::from_secs(300),
        }
    }
}

impl EmulatorOptions {
    /// True when only programs on this computer can connect.
    pub fn is_loopback(&self) -> bool {
        self.listen.ip().is_loopback()
    }
}

/// Why a connection ended.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CloseReason {
    /// The sender closed it. This is the normal end of a document.
    Sender,
    Idle,
    TooMuchData,
    /// The emulator was stopped.
    Stopped,
    Failed(String),
}

/// What an [`Emulator`] reports to its callback. `connection` counts up
/// from 1.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EmulatorEvent<'a> {
    Connected {
        connection: u64,
        peer: SocketAddr,
    },
    /// Closed at once because `max_connections` are open.
    Refused {
        peer: SocketAddr,
    },
    /// Bytes as they arrived. A document usually comes in several pieces.
    Data {
        connection: u64,
        bytes: &'a [u8],
    },
    Answered {
        connection: u64,
        request: Request,
        answer: &'a [u8],
    },
    Closed {
        connection: u64,
        /// Bytes received in total.
        received: u64,
        reason: CloseReason,
    },
}

type Handler = Box<dyn FnMut(EmulatorEvent<'_>) + Send>;

struct Server {
    options: EmulatorOptions,
    state: Mutex<SimState>,
    handler: Mutex<Handler>,
    stop: AtomicBool,
    open: AtomicUsize,
}

impl Server {
    fn emit(&self, event: EmulatorEvent<'_>) {
        // A callback that panicked once must not end the other connections.
        let mut handler = self.handler.lock().unwrap_or_else(PoisonError::into_inner);
        handler(event);
    }

    fn state(&self) -> SimState {
        *self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn stopping(&self) -> bool {
        self.stop.load(Ordering::Acquire)
    }
}

/// A running virtual printer. Dropping it stops the server.
pub struct Emulator {
    server: Arc<Server>,
    address: SocketAddr,
    thread: Option<JoinHandle<()>>,
}

impl Emulator {
    /// Listen and serve on background threads. `handler` gets the events of
    /// all connections one at a time. It must not stop or drop the emulator.
    pub fn start(
        options: EmulatorOptions,
        handler: impl FnMut(EmulatorEvent<'_>) + Send + 'static,
    ) -> io::Result<Emulator> {
        let listener = TcpListener::bind(options.listen)?;
        // The accept loop has to notice the stop flag, and a blocking accept
        // cannot be woken portably.
        listener.set_nonblocking(true)?;
        let address = listener.local_addr()?;
        let server = Arc::new(Server {
            state: Mutex::new(options.state),
            options,
            handler: Mutex::new(Box::new(handler)),
            stop: AtomicBool::new(false),
            open: AtomicUsize::new(0),
        });
        let thread = std::thread::Builder::new().name("emulator".into()).spawn({
            let server = server.clone();
            move || accept(&listener, &server)
        })?;
        Ok(Emulator {
            server,
            address,
            thread: Some(thread),
        })
    }

    /// The address in use, with the real port when port 0 was asked for.
    pub fn local_addr(&self) -> SocketAddr {
        self.address
    }

    pub fn state(&self) -> SimState {
        self.server.state()
    }

    /// Change the reported state, also for open connections.
    pub fn set_state(&self, state: SimState) {
        *self
            .server
            .state
            .lock()
            .unwrap_or_else(PoisonError::into_inner) = state;
    }

    /// Close every connection and wait until the last event was delivered.
    pub fn stop(mut self) {
        self.shut_down();
    }

    fn shut_down(&mut self) {
        self.server.stop.store(true, Ordering::Release);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

impl Drop for Emulator {
    fn drop(&mut self) {
        self.shut_down();
    }
}

fn accept(listener: &TcpListener, server: &Arc<Server>) {
    let mut threads: Vec<JoinHandle<()>> = Vec::new();
    let mut connection = 0u64;
    while !server.stopping() {
        let (stream, peer) = match listener.accept() {
            Ok(accepted) => accepted,
            // Nobody is waiting, or a client gave up before it was served.
            Err(_) => {
                std::thread::sleep(POLL);
                continue;
            }
        };
        threads.retain(|t| !t.is_finished());
        if server.open.load(Ordering::Acquire) >= server.options.max_connections {
            drop(stream);
            server.emit(EmulatorEvent::Refused { peer });
            continue;
        }
        connection += 1;
        server.open.fetch_add(1, Ordering::AcqRel);
        let spawned = std::thread::Builder::new()
            .name("emulator-connection".into())
            .spawn({
                let server = server.clone();
                move || {
                    // Give the place back even if the callback panics.
                    let _place = Place(&server.open);
                    serve(stream, peer, connection, &server);
                }
            });
        match spawned {
            Ok(thread) => threads.push(thread),
            Err(_) => {
                server.open.fetch_sub(1, Ordering::AcqRel);
                server.emit(EmulatorEvent::Refused { peer });
            }
        }
    }
    for thread in threads {
        let _ = thread.join();
    }
}

struct Place<'a>(&'a AtomicUsize);

impl Drop for Place<'_> {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::AcqRel);
    }
}

fn serve(mut stream: TcpStream, peer: SocketAddr, connection: u64, server: &Server) {
    server.emit(EmulatorEvent::Connected { connection, peer });
    let mut received = 0;
    let reason = match prepare(&stream) {
        Ok(()) => receive(&mut stream, connection, server, &mut received),
        Err(e) => CloseReason::Failed(e.to_string()),
    };
    server.emit(EmulatorEvent::Closed {
        connection,
        received,
        reason,
    });
}

fn prepare(stream: &TcpStream) -> io::Result<()> {
    // Reads wait with `net::wait`, which says why. On Windows an accepted
    // socket already has the listener's mode, on other systems it does not.
    stream.set_nonblocking(true)?;
    stream.set_write_timeout(Some(Duration::from_secs(5)))?;
    stream.set_nodelay(true)
}

/// Send one answer. An error, also a timeout, ends the connection.
fn send(stream: &mut TcpStream, answer: &[u8]) -> io::Result<()> {
    stream.set_nonblocking(false)?;
    stream.write_all(answer)?;
    stream.set_nonblocking(true)
}

fn receive(
    stream: &mut TcpStream,
    connection: u64,
    server: &Server,
    received: &mut u64,
) -> CloseReason {
    let mut scanner = RequestScanner::new();
    let mut buf = vec![0u8; 16 * 1024];
    let mut last = Instant::now();
    loop {
        if server.stopping() {
            return CloseReason::Stopped;
        }
        let n = match net::wait(POLL, READ_PAUSE, || stream.read(&mut buf)) {
            Ok(Some(0)) => return CloseReason::Sender,
            Ok(Some(n)) => n,
            Ok(None) if last.elapsed() >= server.options.idle_timeout => {
                return CloseReason::Idle;
            }
            Ok(None) => continue,
            Err(e) => return CloseReason::Failed(e.to_string()),
        };
        last = Instant::now();
        let left = server.options.max_bytes.saturating_sub(*received);
        let kept = usize::try_from(left).map_or(n, |left| left.min(n));
        *received += kept as u64;
        let bytes = &buf[..kept];
        if !bytes.is_empty() {
            server.emit(EmulatorEvent::Data { connection, bytes });
        }
        let mut requests = Vec::new();
        scanner.feed(bytes, |request| requests.push(request));
        for request in requests {
            let Some(answer) = server.state().answer(request) else {
                continue;
            };
            if let Err(e) = send(stream, &answer) {
                return CloseReason::Failed(e.to_string());
            }
            server.emit(EmulatorEvent::Answered {
                connection,
                request,
                answer: &answer,
            });
        }
        if kept < n {
            return CloseReason::TooMuchData;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rongta_escpos::{
        nv_logo_define, Align, BarcodeKind, CutMode, EscPos, NvLogo, QrErrorCorrection,
    };
    use std::sync::mpsc;

    /// The requests in `data`, fed in pieces of `piece` bytes.
    fn requests(data: &[u8], piece: usize) -> Vec<Request> {
        let mut scanner = RequestScanner::new();
        let mut found = Vec::new();
        for part in data.chunks(piece) {
            scanner.feed(part, |r| found.push(r));
        }
        found
    }

    #[test]
    fn requests_are_found_in_any_split() {
        let mut data = b"Hello\n".to_vec();
        for n in 1..=4 {
            data.extend([0x10, 0x04, n]);
        }
        data.extend(b"\x1Dr\x01text\x1Dr2\x1DI\x42");
        data.extend(rongta_escpos::rp332::cutter_counter_query());
        for piece in 1..=data.len() {
            assert_eq!(
                requests(&data, piece),
                [
                    Request::Status(1),
                    Request::Status(2),
                    Request::Status(3),
                    Request::Status(4),
                    Request::Paper,
                    Request::Drawer,
                    Request::Info(0x42),
                    Request::CutterCounter,
                ],
                "pieces of {piece}"
            );
        }
    }

    #[test]
    fn data_that_looks_like_a_request_is_skipped() {
        // Every payload is full of DLE EOT 1.
        let evil: Vec<u8> = [0x10, 0x04, 0x01].repeat(64);
        let mut esc = EscPos::new();
        esc.init().align(Align::Center).bold(true).size(2, 2);
        esc.raw(&[0x1D, b'v', 0x30, 0, 48, 0, 4, 0]).raw(&evil);
        esc.raw(&[0x1D, b'8', b'L', 192, 0, 0, 0]).raw(&evil);
        esc.raw(&[0x1D, b'(', b'k', 192, 0]).raw(&evil);
        esc.raw(&[0x1B, b'*', 33, 64, 0]).raw(&evil);
        esc.raw(&[0x1D, b'*', 8, 3]).raw(&evil);
        esc.raw(&[0x1D, b'k', 73, 192]).raw(&evil);
        esc.raw(&[0x1B, b'D', 0x10, 0x04, 0x01, 0]);
        esc.raw(&[0x1C, b'q', 2, 1, 0, 24, 0]).raw(&evil);
        esc.raw(&[8, 0, 3, 0]).raw(&evil);
        esc.cut(CutMode::Partial).status_request(2);
        for piece in [1, 2, 3, 7, 64, 10_000] {
            assert_eq!(
                requests(esc.as_bytes(), piece),
                [Request::Status(2)],
                "pieces of {piece}"
            );
        }
    }

    #[test]
    fn the_builders_of_this_project_contain_no_hidden_request() {
        let logo = NvLogo::from_raster(3, &[0x10, 0x04, 0x01].repeat(16)).unwrap();
        let mut esc = EscPos::new();
        esc.init();
        esc.barcode(BarcodeKind::Code39, b"12345", 60, 2).unwrap();
        esc.qr(&[0x10, 0x04, 0x01], 4, QrErrorCorrection::Medium)
            .unwrap();
        esc.raw(&nv_logo_define(&[logo.clone(), logo]).unwrap());
        esc.raw(&rongta_settings::PrinterSettings::default().to_escpos());
        esc.line("done");
        esc.status_request(4);
        assert_eq!(requests(esc.as_bytes(), 5), [Request::Status(4)]);
    }

    #[test]
    fn a_parameter_that_starts_like_a_request_does_not_hide_the_next_command() {
        // ESC ! 10 (double height), then a status request.
        assert_eq!(
            requests(&[0x1B, b'!', 0x10, 0x10, 0x04, 1], 1),
            [Request::Status(1)]
        );
        // A stray DLE before a command.
        assert_eq!(requests(&[0x10, 0x10, 0x04, 1], 1), [Request::Status(1)]);
        assert_eq!(
            requests(&[0x10, 0x04, 9, 0x10, 0x04, 3], 1),
            [Request::Status(3)]
        );
    }

    enum Seen {
        Data(Vec<u8>),
        Closed(u64, CloseReason),
        Refused,
        Other,
    }

    fn emulator(options: EmulatorOptions) -> (Emulator, mpsc::Receiver<Seen>) {
        let (sender, receiver) = mpsc::channel();
        let emulator = Emulator::start(options, move |event| {
            let seen = match event {
                EmulatorEvent::Data { bytes, .. } => Seen::Data(bytes.to_vec()),
                EmulatorEvent::Closed {
                    received, reason, ..
                } => Seen::Closed(received, reason),
                EmulatorEvent::Refused { .. } => Seen::Refused,
                _ => Seen::Other,
            };
            let _ = sender.send(seen);
        })
        .unwrap();
        (emulator, receiver)
    }

    fn local() -> EmulatorOptions {
        EmulatorOptions {
            listen: (Ipv4Addr::LOCALHOST, 0).into(),
            ..EmulatorOptions::default()
        }
    }

    /// Everything received until the connection closed.
    fn document(seen: &mpsc::Receiver<Seen>) -> (Vec<u8>, u64, CloseReason) {
        let mut data = Vec::new();
        loop {
            match seen.recv_timeout(Duration::from_secs(20)).unwrap() {
                Seen::Data(bytes) => data.extend(bytes),
                Seen::Closed(received, reason) => return (data, received, reason),
                Seen::Refused | Seen::Other => {}
            }
        }
    }

    fn ask(stream: &mut TcpStream, request: &[u8]) -> u8 {
        stream
            .set_read_timeout(Some(Duration::from_secs(20)))
            .unwrap();
        stream.write_all(request).unwrap();
        let mut answer = [0];
        stream.read_exact(&mut answer).unwrap();
        answer[0]
    }

    #[test]
    fn the_default_address_is_loopback_only() {
        let options = EmulatorOptions::default();
        assert_eq!(options.listen.to_string(), "127.0.0.1:9100");
        assert!(options.is_loopback());
        let open = EmulatorOptions {
            listen: ([0, 0, 0, 0], 9100).into(),
            ..options
        };
        assert!(!open.is_loopback());
    }

    #[test]
    fn a_document_reaches_the_callback_and_the_state_can_change() {
        let (emulator, seen) = emulator(local());
        let mut stream = TcpStream::connect(emulator.local_addr()).unwrap();
        stream.write_all(b"Receipt\n").unwrap();
        assert_eq!(ask(&mut stream, &[0x10, 4, 1]), 0x12);
        emulator.set_state(SimState::PaperOut);
        assert_eq!(emulator.state(), SimState::PaperOut);
        assert_eq!(ask(&mut stream, &[0x10, 4, 1]), 0x1A);
        drop(stream);
        let (data, received, reason) = document(&seen);
        assert_eq!(data, b"Receipt\n\x10\x04\x01\x10\x04\x01");
        assert_eq!(received, data.len() as u64);
        assert_eq!(reason, CloseReason::Sender);
        emulator.stop();
    }

    #[test]
    fn the_size_limit_closes_the_connection() {
        let (emulator, seen) = emulator(EmulatorOptions {
            max_bytes: 10,
            ..local()
        });
        let mut stream = TcpStream::connect(emulator.local_addr()).unwrap();
        stream.write_all(b"0123456789abc").unwrap();
        let (data, received, reason) = document(&seen);
        assert_eq!(data, b"0123456789");
        assert_eq!((received, reason), (10, CloseReason::TooMuchData));
    }

    #[test]
    fn idle_connections_are_closed() {
        let (emulator, seen) = emulator(EmulatorOptions {
            idle_timeout: Duration::from_millis(1),
            ..local()
        });
        let _stream = TcpStream::connect(emulator.local_addr()).unwrap();
        assert_eq!(document(&seen).2, CloseReason::Idle);
    }

    #[test]
    fn stopping_ends_open_connections() {
        let (emulator, seen) = emulator(local());
        let mut stream = TcpStream::connect(emulator.local_addr()).unwrap();
        // The answer shows that the connection is being served.
        ask(&mut stream, &[0x10, 4, 1]);
        emulator.stop();
        assert_eq!(document(&seen).2, CloseReason::Stopped);
    }

    #[test]
    fn extra_connections_are_refused_until_one_ends() {
        let (emulator, seen) = emulator(EmulatorOptions {
            max_connections: 1,
            ..local()
        });
        let mut first = TcpStream::connect(emulator.local_addr()).unwrap();
        ask(&mut first, &[0x10, 4, 1]);
        let second = TcpStream::connect(emulator.local_addr()).unwrap();
        while !matches!(
            seen.recv_timeout(Duration::from_secs(20)).unwrap(),
            Seen::Refused
        ) {}
        drop(second);
        drop(first);
        assert_eq!(document(&seen).2, CloseReason::Sender);
        // The place is given back just after the event.
        let deadline = Instant::now() + Duration::from_secs(20);
        while emulator.server.open.load(Ordering::Acquire) > 0 {
            assert!(Instant::now() < deadline);
            std::thread::sleep(Duration::from_millis(1));
        }
        let mut third = TcpStream::connect(emulator.local_addr()).unwrap();
        assert_eq!(ask(&mut third, &[0x10, 4, 1]), 0x12);
    }
}
