//! Simulated printers for demos, scripts and tests.
//!
//! [`SimBackend`] is a [`Backend`] without a device: it lists made-up
//! printers, answers status requests for a chosen [`SimState`], can fail
//! after a number of bytes and records everything that was written. The
//! [`emulator`](crate::emulator) gives the same answers over the network.
//!
//! The answers follow the bit layout in `rongta_escpos::status`, which comes
//! from the ESC/POS specification. An RP332 was seen reporting "online",
//! "offline, paper out" and, with the cover open, "offline" in its first
//! answer. Everything else shows what the specification describes and not
//! what an RP332 was observed to send.

use std::collections::{BTreeMap, VecDeque};
use std::fmt;
use std::str::FromStr;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use rongta_usb::{DeviceId, Ieee1284Id, UsbPrinter};

use crate::emulator::{Request, RequestScanner};
use crate::{Backend, Connection};

/// Recorded bytes kept at most. Older writes are dropped first, so a demo
/// that runs for days does not grow without limit.
const MAX_RECORDED: usize = 16 * 1024 * 1024;

/// What a simulated printer reports.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum SimState {
    #[default]
    Ok,
    NearEnd,
    PaperOut,
    CoverOpen,
    /// Offline without a reported cause.
    Offline,
    CutterError,
    /// Accepts data and never answers.
    Silent,
    /// Answers every request with bytes that are not a status answer.
    Garbage,
}

impl SimState {
    pub const ALL: [SimState; 8] = [
        SimState::Ok,
        SimState::NearEnd,
        SimState::PaperOut,
        SimState::CoverOpen,
        SimState::Offline,
        SimState::CutterError,
        SimState::Silent,
        SimState::Garbage,
    ];

    /// The name used on the command line and by [`SimState::from_str`].
    pub fn name(self) -> &'static str {
        match self {
            SimState::Ok => "ok",
            SimState::NearEnd => "near-end",
            SimState::PaperOut => "paper-out",
            SimState::CoverOpen => "cover-open",
            SimState::Offline => "offline",
            SimState::CutterError => "cutter-error",
            SimState::Silent => "silent",
            SimState::Garbage => "garbage",
        }
    }

    /// The answer to `request`, or `None` when the printer stays silent.
    pub fn answer(self, request: Request) -> Option<Vec<u8>> {
        match self {
            SimState::Silent => return None,
            // Bit 7 is always 0 in a status answer, so no reader can take
            // these bytes for one.
            SimState::Garbage => return Some(vec![0xFF, 0x80, 0xA5]),
            _ => {}
        }
        match request {
            Request::Status(n) => self.status_byte(n).map(|b| vec![b]),
            // Bits 0 and 1 stand for the near-end sensor, bits 2 and 3 for
            // the end sensor. The other bits are 0.
            Request::Paper => Some(vec![match self {
                SimState::NearEnd => 0x03,
                SimState::PaperOut => 0x0F,
                _ => 0x00,
            }]),
            Request::Drawer => Some(vec![0x00]),
            Request::Info(n) => info_answer(n),
            // The reply layout is unknown, so the simulation claims no count.
            Request::CutterCounter => Some(vec![0x00, 0x00]),
        }
    }

    /// The `DLE EOT n` answer, always with the fixed bits (0x12).
    fn status_byte(self, n: u8) -> Option<u8> {
        const IDLE: u8 = 0x12;
        const OFFLINE: u8 = 0x08;
        let flags = match (self, n) {
            (SimState::PaperOut | SimState::CoverOpen | SimState::CutterError, 1)
            | (SimState::Offline, 1) => OFFLINE,
            // Offline cause: cover open, paper end, error.
            (SimState::CoverOpen, 2) => 0x04,
            (SimState::PaperOut, 2) => 0x20,
            (SimState::CutterError, 2) => 0x40,
            (SimState::CutterError, 3) => 0x08,
            // Paper sensors: near end on bits 2 and 3, end on bits 5 and 6.
            (SimState::NearEnd, 4) => 0x0C,
            (SimState::PaperOut, 4) => 0x6C,
            (_, 1..=4) => 0,
            _ => return None,
        };
        Some(IDLE | flags)
    }
}

/// `GS I n`: one byte for the numeric IDs, `_`, text and NUL for the texts
/// (ESC/POS specification). The texts name the simulation, so nobody takes
/// them for a real printer's answer.
fn info_answer(n: u8) -> Option<Vec<u8>> {
    let text = match n {
        1 | 49 => return Some(vec![0x20]),
        // Bit 1: the printer has a cutter.
        2 | 50 => return Some(vec![0x02]),
        3 | 51 => return Some(vec![0x01]),
        65 => "SIM-1.0",
        66 => "Wrongta",
        67 => "Simulated printer",
        68 => "SIM00000001",
        _ => return None,
    };
    let mut out = vec![b'_'];
    out.extend_from_slice(text.as_bytes());
    out.push(0);
    Some(out)
}

impl fmt::Display for SimState {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.name())
    }
}

impl FromStr for SimState {
    type Err = String;

    fn from_str(text: &str) -> Result<Self, String> {
        let wanted = text.trim();
        SimState::ALL
            .into_iter()
            .find(|s| s.name().eq_ignore_ascii_case(wanted))
            .ok_or_else(|| {
                let names: Vec<_> = SimState::ALL.iter().map(|s| s.name()).collect();
                format!(
                    "unknown printer state {wanted:?}; use one of: {}",
                    names.join(", ")
                )
            })
    }
}

/// One transfer to a simulated printer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SimWrite {
    /// [`UsbPrinter::port_name`] of the printer.
    pub printer: String,
    /// The bytes the printer accepted. After a simulated failure this is
    /// only the part before it.
    pub data: Vec<u8>,
    /// True when the caller also waited for an answer.
    pub query: bool,
}

#[derive(Default)]
struct Shared {
    state: SimState,
    per_printer: BTreeMap<String, SimState>,
    fail_after: Option<usize>,
    fail_next_open: bool,
    writes: VecDeque<SimWrite>,
    recorded: usize,
}

/// The state and the record of the simulated printers.
///
/// Clones share both. A front end that creates a new backend for each
/// operation keeps one `Sim` and passes a clone to [`SimBackend::with`].
#[derive(Clone, Default)]
pub struct Sim {
    shared: Arc<Mutex<Shared>>,
}

impl Sim {
    /// Every printer reports `state`.
    pub fn new(state: SimState) -> Self {
        let sim = Sim::default();
        sim.set_state(state);
        sim
    }

    fn lock(&self) -> MutexGuard<'_, Shared> {
        // A panicking test thread leaves the data itself usable.
        self.shared.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Change the state of every printer without one of its own.
    pub fn set_state(&self, state: SimState) {
        self.lock().state = state;
    }

    /// Give one printer (by port name) its own state, or remove it again.
    pub fn set_printer_state(&self, port_name: &str, state: Option<SimState>) {
        let mut shared = self.lock();
        match state {
            Some(state) => shared.per_printer.insert(port_name.to_string(), state),
            None => shared.per_printer.remove(port_name),
        };
    }

    pub fn state_of(&self, port_name: &str) -> SimState {
        let shared = self.lock();
        shared
            .per_printer
            .get(port_name)
            .copied()
            .unwrap_or(shared.state)
    }

    /// Accept `bytes` more bytes in total, then fail every write, as if the
    /// cable was pulled. `Some(0)` fails the next write, `None` ends the fault.
    pub fn fail_after(&self, bytes: Option<usize>) {
        self.lock().fail_after = bytes;
    }

    /// Refuse the next attempt to open a printer.
    pub fn fail_next_open(&self) {
        self.lock().fail_next_open = true;
    }

    /// Every recorded transfer, oldest first.
    pub fn writes(&self) -> Vec<SimWrite> {
        self.lock().writes.iter().cloned().collect()
    }

    /// The data written to `port_name`, without the status queries.
    pub fn written(&self, port_name: &str) -> Vec<u8> {
        self.lock()
            .writes
            .iter()
            .filter(|w| !w.query && w.printer == port_name)
            .flat_map(|w| w.data.iter().copied())
            .collect()
    }

    pub fn clear_writes(&self) {
        let mut shared = self.lock();
        shared.writes.clear();
        shared.recorded = 0;
    }

    /// Take `data` for `printer` up to the simulated fault.
    fn accept(&self, printer: &str, data: &[u8], query: bool) -> Result<(), String> {
        let mut shared = self.lock();
        let taken = shared.fail_after.map_or(data.len(), |n| n.min(data.len()));
        if let Some(left) = shared.fail_after.as_mut() {
            *left -= taken;
        }
        if taken > 0 {
            shared.recorded += taken;
            shared.writes.push_back(SimWrite {
                printer: printer.to_string(),
                data: data[..taken].to_vec(),
                query,
            });
            while shared.recorded > MAX_RECORDED && shared.writes.len() > 1 {
                if let Some(old) = shared.writes.pop_front() {
                    shared.recorded -= old.data.len();
                }
            }
        }
        if taken < data.len() {
            return Err(if taken == 0 {
                "The simulated write failed.".into()
            } else {
                format!(
                    "The simulated write failed (after {taken} of {} bytes).",
                    data.len()
                )
            });
        }
        Ok(())
    }
}

/// Three made-up printers: one with a unique serial number and two that
/// share one, as cheap clones do. The shared serial shows how such printers
/// are told apart by their USB socket.
pub fn demo_printers() -> Vec<UsbPrinter> {
    let make = |serial: &str, socket: u8, model: &str, vid: u16, pid: u16| {
        let path = format!(
            r"\\?\usb#vid_{vid:04x}&pid_{pid:04x}#5&2a5d1e1&0&{socket}#{{28d78fad-5a12-11d1-ae5b-0000f803a8c2}}"
        );
        let instance = format!("5&2a5d1e1&0&{socket}");
        let id = Ieee1284Id::parse(&format!("MFG:Rongta;MDL:{model};CMD:ESC/POS;SN:{serial};"));
        UsbPrinter::new(path, instance, vid, pid, Some(&id))
    };
    let mut printers = vec![
        make("DEMO0001", 1, "RP80", 0x0DD4, 0x0285),
        make("CLONE", 2, "RP80", 0x0DD4, 0x0285),
        make("CLONE", 3, "RP58", 0x0FE6, 0x811E),
    ];
    // What rongta_usb::enumerate() does for shared serial numbers.
    for printer in printers.iter_mut().skip(1) {
        printer.serial_conflict = true;
        printer.id = DeviceId::instance(&printer.instance);
        printer.port_name = printer.id.port_name();
    }
    printers
}

/// [`Backend`] over simulated printers. Nothing is sent anywhere.
pub struct SimBackend {
    printers: Vec<UsbPrinter>,
    sim: Sim,
}

impl SimBackend {
    /// The [`demo_printers`], all in `state`.
    pub fn new(state: SimState) -> Self {
        Self::with(demo_printers(), Sim::new(state))
    }

    /// The given printers with a shared state and record.
    pub fn with(printers: Vec<UsbPrinter>, sim: Sim) -> Self {
        SimBackend { printers, sim }
    }

    /// The state and the record of these printers.
    pub fn sim(&self) -> &Sim {
        &self.sim
    }
}

impl Backend for SimBackend {
    fn printers(&mut self) -> Result<Vec<UsbPrinter>, String> {
        Ok(self.printers.clone())
    }

    fn open(&mut self, printer: &UsbPrinter) -> Result<Box<dyn Connection>, String> {
        crate::check_identity(printer, &self.printers)?;
        if std::mem::take(&mut self.sim.lock().fail_next_open) {
            return Err("The simulated printer could not be opened.".into());
        }
        Ok(Box::new(SimConnection {
            path: printer.path.clone(),
            port_name: printer.port_name.clone(),
            sim: self.sim.clone(),
            scanner: RequestScanner::new(),
            rest: Vec::new(),
        }))
    }
}

struct SimConnection {
    path: String,
    port_name: String,
    sim: Sim,
    scanner: RequestScanner,
    /// What one read did not return of the last answer.
    rest: Vec<u8>,
}

impl SimConnection {
    /// The next part of the answer, as long as a real connection reads at once.
    fn take_part(&mut self) -> Vec<u8> {
        let n = self.rest.len().min(crate::ANSWER_BUFFER_LEN);
        self.rest.drain(..n).collect()
    }
}

impl Connection for SimConnection {
    fn write_all(&mut self, data: &[u8]) -> Result<(), String> {
        self.sim.accept(&self.port_name, data, false)?;
        // The scanner has to see the data too: it tells image bytes that
        // look like a request from a real one.
        self.scanner.feed(data, |_| {});
        Ok(())
    }

    /// A silent printer fails at once instead of after `timeout`, so that
    /// tests and demos stay quick.
    fn query(&mut self, data: &[u8], _timeout: Duration) -> Result<Vec<u8>, String> {
        self.sim.accept(&self.port_name, data, true)?;
        let state = self.sim.state_of(&self.port_name);
        let answer = &mut self.rest;
        self.scanner.feed(data, |request| {
            answer.extend(state.answer(request).unwrap_or_default());
        });
        if answer.is_empty() {
            return Err("timed out reading from printer".into());
        }
        Ok(self.take_part())
    }

    fn read_more(&mut self, _timeout: Duration) -> Result<Vec<u8>, String> {
        Ok(self.take_part())
    }

    fn drain_input(&mut self) -> Result<usize, String> {
        Ok(std::mem::take(&mut self.rest).len())
    }

    fn device_path(&self) -> &str {
        &self.path
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::App;

    fn app(state: SimState) -> (App, SimBackend) {
        let mut backend = SimBackend::new(state);
        // The profile folder is never written by these tests.
        let mut app = App::new(std::env::temp_dir().join("wrongta-sim-test-unused"));
        app.refresh(&mut backend).unwrap();
        app.select(0);
        (app, backend)
    }

    #[test]
    fn every_state_has_a_name_that_parses_back() {
        for state in SimState::ALL {
            assert_eq!(state.to_string().parse(), Ok(state));
        }
        assert_eq!(" Paper-Out ".parse(), Ok(SimState::PaperOut));
        let err = "jammed".parse::<SimState>().unwrap_err();
        assert!(err.contains("cutter-error"), "{err}");
    }

    #[test]
    fn states_decode_to_the_expected_summary() {
        for (state, summary) in [
            (SimState::Ok, "online"),
            (SimState::NearEnd, "online, paper near end"),
            (SimState::PaperOut, "offline, paper out"),
            (SimState::CoverOpen, "offline, cover open"),
            (SimState::Offline, "offline"),
            (SimState::CutterError, "offline, cutter error"),
        ] {
            let (mut app, mut backend) = app(state);
            let report = app.query_status(&mut backend).unwrap();
            // A cutter error also sets the general error cause.
            let text = report.summary();
            assert!(text.starts_with(summary), "{state}: {text}");
        }
    }

    #[test]
    fn the_rest_of_a_long_answer_can_be_read_or_dropped() {
        let printers = demo_printers();
        let mut backend = SimBackend::new(SimState::Ok);
        let mut conn = backend.open(&printers[0]).unwrap();
        let wait = Duration::from_millis(1);
        let request = [0x1D, b'I', 67].repeat(5);
        let first = conn.query(&request, wait).unwrap();
        assert_eq!(first.len(), crate::ANSWER_BUFFER_LEN);
        assert_eq!(conn.drain_input().unwrap(), 5 * 19 - first.len());
        // The next answer does not start with what is left of this one.
        assert_eq!(conn.query(b"\x10\x04\x01", wait).unwrap().len(), 1);
        assert!(conn.read_more(wait).unwrap().is_empty());
    }

    #[test]
    fn silent_and_garbage_printers_fail_the_status_query() {
        let (mut app, mut backend) = app(SimState::Silent);
        let err = app.query_status(&mut backend).unwrap_err();
        assert!(err.contains("timed out"), "{err}");
        backend.sim().set_state(SimState::Garbage);
        let err = app.query_status(&mut backend).unwrap_err();
        assert!(err.contains("invalid status answer"), "{err}");
        assert!(app.status.is_none());
    }

    #[test]
    fn writes_are_recorded_per_printer_and_apart_from_queries() {
        let (mut app, mut backend) = app(SimState::Ok);
        app.send_text(&mut backend, "one").unwrap();
        app.query_status(&mut backend).unwrap();
        app.select(1);
        app.send_text(&mut backend, "two").unwrap();
        let sim = backend.sim();
        assert_eq!(sim.written(&app.printers[0].port_name), b"one");
        assert_eq!(sim.written(&app.printers[1].port_name), b"two");
        let writes = sim.writes();
        assert_eq!(writes.iter().filter(|w| w.query).count(), 4);
        sim.clear_writes();
        assert!(sim.writes().is_empty());
    }

    #[test]
    fn a_write_fails_after_the_chosen_number_of_bytes() {
        let (mut app, mut backend) = app(SimState::Ok);
        let sim = backend.sim().clone();
        let port = app.printers[0].port_name.clone();
        sim.fail_after(Some(5));
        app.send_text(&mut backend, "abc").unwrap();
        let err = app.send_text(&mut backend, "defg").unwrap_err();
        assert!(err.contains("after 2 of 4 bytes"), "{err}");
        assert_eq!(sim.written(&port), b"abcde");
        assert!(app.send_text(&mut backend, "h").is_err());
        assert!(app.query_status(&mut backend).is_err());
        sim.fail_after(None);
        app.send_text(&mut backend, "h").unwrap();
        assert_eq!(sim.written(&port), b"abcdeh");
    }

    #[test]
    fn an_open_failure_happens_once() {
        let (mut app, mut backend) = app(SimState::Ok);
        backend.sim().fail_next_open();
        assert!(app.initialize(&mut backend).is_err());
        assert!(backend.sim().writes().is_empty());
        app.initialize(&mut backend).unwrap();
    }

    #[test]
    fn one_printer_can_have_its_own_state() {
        let (mut app, mut backend) = app(SimState::Ok);
        let second = app.printers[1].port_name.clone();
        backend
            .sim()
            .set_printer_state(&second, Some(SimState::PaperOut));
        assert!(app.query_status(&mut backend).unwrap().printer.online);
        app.select(1);
        assert!(app.query_status(&mut backend).unwrap().paper.paper_end);
        backend.sim().set_printer_state(&second, None);
        assert!(app.query_status(&mut backend).unwrap().printer.online);
    }

    #[test]
    fn only_listed_printers_can_be_opened() {
        let mut backend = SimBackend::new(SimState::Ok);
        let mut other = demo_printers().remove(0);
        other.path.push('x');
        assert!(backend.open(&other).is_err());
    }

    #[test]
    fn demo_printers_have_distinct_names() {
        let printers = demo_printers();
        assert_eq!(printers.len(), 3);
        for (i, a) in printers.iter().enumerate() {
            for b in &printers[i + 1..] {
                assert_ne!(a.port_name, b.port_name);
                assert_ne!(a.path, b.path);
            }
        }
        assert!(!printers[0].serial_conflict);
        assert!(printers[1].serial_conflict && printers[2].serial_conflict);
    }

    #[test]
    fn printer_information_names_the_simulation() {
        assert_eq!(
            SimState::Ok.answer(Request::Info(66)).unwrap(),
            b"_Wrongta\0"
        );
        assert_eq!(SimState::Ok.answer(Request::Info(200)), None);
        assert_eq!(SimState::PaperOut.answer(Request::Paper), Some(vec![0x0F]));
    }

    #[test]
    fn the_record_is_bounded() {
        let sim = Sim::new(SimState::Ok);
        let block = vec![0u8; MAX_RECORDED / 2];
        for _ in 0..4 {
            sim.accept("p", &block, false).unwrap();
        }
        assert_eq!(sim.writes().len(), 2);
    }
}
