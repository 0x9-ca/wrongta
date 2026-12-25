//! Print prepared bytes through a Windows print queue.
//!
//! [`send`] gives the bytes to the queue as one RAW document, which the
//! driver leaves as it is. Windows prints the documents of a queue one after
//! the other, so this needs neither the device lock nor the idle check of
//! [`UsbBackend`](crate::UsbBackend), and it also reaches printers that this
//! computer does not see on USB. [`QueueBackend`] offers the same to
//! [`App`](crate::App).
//!
//! What differs from a USB printer:
//!
//! * A queue gives no answers back, so nothing can be read from the printer.
//! * Success means that Windows took the document. It can still wait behind
//!   others, or stop because the paper is out (see [`jobs`](crate::jobs)).
//! * The calls to Windows have no time limit, so a window should not make
//!   them on its own thread.
//! * The queue can belong to any printer, so [`App`](crate::App) refuses
//!   everything that changes the settings or the logos stored in a printer.
//!
//! Not tested on Windows with an RP332 queue.

#[cfg(any(windows, test))]
use std::io;
use std::time::Duration;

use rongta_usb::{DeviceId, UsbPrinter};

use crate::{Backend, Connection};

/// Start of the port name and path of every printer record made here. USB and
/// network printers have other names (see
/// [`net::PORT_NAME_PREFIX`](crate::net::PORT_NAME_PREFIX)), so their profiles
/// can never meet.
const PORT_NAME_PREFIX: &str = "queue:";
/// Name of the documents that [`QueueBackend`] prints.
const DOCUMENT: &str = "Wrongta";
/// SetJobW's answer for a document that is not in the queue any more.
#[cfg(any(windows, test))]
const ERROR_INVALID_PARAMETER: i32 = 87;
/// Bytes per WritePrinter call.
#[cfg(any(windows, test))]
const CHUNK: usize = 64 * 1024;

/// Print `data` as one RAW document on the local queue `queue`, whose name
/// Windows compares without regard to case. `document` is the name shown in
/// the list of documents, so leave out what others should not read. Returns
/// Windows' number for the document ([`Job::id`](crate::jobs::Job::id)).
///
/// When Windows does not take all of it, the document is cancelled, because
/// half an image would leave the printer waiting for the rest. Windows can
/// start to print before it has the whole document, so the error does not
/// promise that nothing came out.
///
/// Data with `1F 77` as a command is refused, as in
/// [`App::write`](crate::App::write). Other commands are not looked for, also
/// not those that change what a printer has stored: a caller must follow
/// [`guard::Report::policy`](rongta_escpos::guard::Report::policy) itself.
pub fn send(queue: &str, document: &str, data: &[u8]) -> Result<u32, String> {
    crate::check_data(data)?;
    platform::send(queue, document, data)
}

/// True for the record of a [`QueueBackend`].
pub fn is_queue_printer(printer: &UsbPrinter) -> bool {
    printer.port_name.starts_with(PORT_NAME_PREFIX)
}

/// The queue that a record of a [`QueueBackend`] stands for.
pub fn queue_name(printer: &UsbPrinter) -> Option<&str> {
    queue_of_port(&printer.port_name)
}

/// [`queue_name`] for a [`UsbPrinter::port_name`].
pub(crate) fn queue_of_port(port_name: &str) -> Option<&str> {
    port_name.strip_prefix(PORT_NAME_PREFIX)
}

/// Why a queue cannot be asked for something.
fn no_answers(queue: &str) -> String {
    format!(
        "Windows only prints through the queue {queue}, so nothing can be read from its printer. \
         Choose the printer by its USB connection instead."
    )
}

/// [`Backend`] with one printer: a Windows queue. Every write is a document
/// of its own.
///
/// The queue is looked up when something is printed. Take its name from
/// [`jobs::queues`](crate::jobs::queues).
pub struct QueueBackend {
    queue: String,
    send: SendDocument,
}

/// [`send`], or its stand-in in tests.
type SendDocument = fn(&str, &str, &[u8]) -> Result<u32, String>;

impl QueueBackend {
    pub fn new(queue: String) -> Self {
        QueueBackend { queue, send }
    }
}

impl Backend for QueueBackend {
    fn printers(&mut self) -> Result<Vec<UsbPrinter>, String> {
        let name = format!("{PORT_NAME_PREFIX}{}", self.queue);
        let mut printer = UsbPrinter::new(name.clone(), name.clone(), 0, 0, None);
        printer.id = DeviceId::instance(&name);
        printer.port_name = name;
        printer.model = Some("Windows print queue".into());
        Ok(vec![printer])
    }

    fn open(&mut self, printer: &UsbPrinter) -> Result<Box<dyn Connection>, String> {
        // The record of another backend must not print here.
        let queue = queue_name(printer)
            .ok_or_else(|| format!("{} is not a Windows print queue", printer.port_name))?;
        Ok(Box::new(QueueConnection {
            path: printer.path.clone(),
            queue: queue.into(),
            send: self.send,
        }))
    }

    fn open_for_status(
        &mut self,
        _printer: &UsbPrinter,
        _timeout: Duration,
    ) -> Result<Box<dyn Connection>, String> {
        Err(no_answers(&self.queue))
    }
}

struct QueueConnection {
    path: String,
    queue: String,
    send: SendDocument,
}

impl Connection for QueueConnection {
    fn write_all(&mut self, data: &[u8]) -> Result<(), String> {
        (self.send)(&self.queue, DOCUMENT, data).map(drop)
    }

    /// Sends nothing.
    fn query(&mut self, _data: &[u8], _timeout: Duration) -> Result<Vec<u8>, String> {
        Err(no_answers(&self.queue))
    }

    fn device_path(&self) -> &str {
        &self.path
    }
}

/// The spooler calls for one document. [`print`] decides their order.
#[cfg(any(windows, test))]
trait Spooler {
    /// StartDocPrinterW. The number of the document.
    fn start_document(&mut self) -> io::Result<u32>;
    /// StartPagePrinter.
    fn start_page(&mut self) -> io::Result<()>;
    /// WritePrinter. The number of bytes it took.
    fn write(&mut self, data: &[u8]) -> io::Result<usize>;
    /// EndPagePrinter.
    fn end_page(&mut self) -> io::Result<()>;
    /// EndDocPrinter.
    fn end_document(&mut self) -> io::Result<()>;
    /// SetJobW with JOB_CONTROL_DELETE.
    fn delete(&mut self, id: u32) -> io::Result<()>;
    /// AbortPrinter.
    fn abort(&mut self) -> io::Result<()>;
}

/// Why a document was not printed.
#[cfg(any(windows, test))]
#[derive(Debug)]
struct Failure {
    cause: io::Error,
    /// The document that could not be cancelled either.
    left: Option<u32>,
}

/// Print one document, or cancel what Windows has of it.
#[cfg(any(windows, test))]
fn print(spooler: &mut dyn Spooler, data: &[u8]) -> Result<u32, Failure> {
    let id = spooler
        .start_document()
        .map_err(|cause| Failure { cause, left: None })?;
    let cause = match fill(spooler, data) {
        Ok(()) => return Ok(id),
        Err(cause) => cause,
    };
    // Deleted first, while the number is still valid: AbortPrinter does
    // nothing for a queue that prints directly to the printer. It then drops
    // what this process still holds. EndDocPrinter must not be called any
    // more, because it would release what is left for printing.
    let deleted = match spooler.delete(id) {
        Ok(()) => true,
        // Somebody cancelled it, which can also be why the call above failed.
        Err(e) => e.raw_os_error() == Some(ERROR_INVALID_PARAMETER),
    };
    let aborted = spooler.abort().is_ok();
    let left = (!deleted && !aborted).then_some(id);
    Err(Failure { cause, left })
}

#[cfg(any(windows, test))]
fn fill(spooler: &mut dyn Spooler, data: &[u8]) -> io::Result<()> {
    spooler.start_page()?;
    let mut rest = data;
    while !rest.is_empty() {
        let taken = spooler.write(&rest[..rest.len().min(CHUNK)])?;
        // A spooler that takes nothing would be asked forever.
        rest = rest
            .get(taken..)
            .filter(|_| taken > 0)
            .ok_or_else(|| io::Error::other("Windows stopped taking data"))?;
    }
    spooler.end_page()?;
    spooler.end_document()
}

/// `failure` for the user.
#[cfg(any(windows, test))]
fn describe(queue: &str, failure: &Failure) -> String {
    let cause = failure.cause.to_string();
    let cause = cause.trim_end_matches('.');
    match failure.left {
        None => format!(
            "Windows did not print the document on {queue}: {cause}. If a part of it came out, \
             switch the printer off and on before the next one."
        ),
        Some(id) => format!(
            "Windows did not take the whole document for {queue}: {cause}. It could not be \
             cancelled either. Open the queue in Windows and delete document {id} before you \
             print again."
        ),
    }
}

#[cfg(not(windows))]
mod platform {
    pub(super) fn send(_queue: &str, _document: &str, _data: &[u8]) -> Result<u32, String> {
        Err(crate::jobs::WINDOWS_ONLY.into())
    }
}

#[cfg(windows)]
mod platform {
    use std::io;
    use std::ptr::null_mut;

    use windows_sys::Win32::Graphics::Printing::{
        AbortPrinter, EndDocPrinter, EndPagePrinter, SetJobW, StartDocPrinterW, StartPagePrinter,
        WritePrinter, DOC_INFO_1W, JOB_CONTROL_DELETE,
    };

    use crate::jobs::{clean, Printer};

    fn wide(text: &str) -> Vec<u16> {
        text.encode_utf16().chain([0]).collect()
    }

    fn result(ok: i32) -> io::Result<()> {
        if ok == 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(())
    }

    struct Document {
        printer: Printer,
        /// Without control characters and with its end mark.
        name: Vec<u16>,
    }

    pub(super) fn send(queue: &str, document: &str, data: &[u8]) -> Result<u32, String> {
        let mut spooler = Document {
            printer: Printer::open(queue)?,
            name: wide(&clean(document)),
        };
        super::print(&mut spooler, data).map_err(|e| super::describe(queue, &e))
    }

    impl super::Spooler for Document {
        fn start_document(&mut self) -> io::Result<u32> {
            let mut raw = wide("RAW");
            let info = DOC_INFO_1W {
                pDocName: self.name.as_mut_ptr(),
                // No file: the document goes to the printer.
                pOutputFile: null_mut(),
                pDatatype: raw.as_mut_ptr(),
            };
            // SAFETY: The printer is open. Level 1 takes a DOC_INFO_1W, whose
            // strings are terminated and live until the call returns.
            match unsafe { StartDocPrinterW(self.printer.handle(), 1, &info) } {
                0 => Err(io::Error::last_os_error()),
                id => Ok(id),
            }
        }

        fn start_page(&mut self) -> io::Result<()> {
            // SAFETY: The printer is open.
            result(unsafe { StartPagePrinter(self.printer.handle()) })
        }

        fn write(&mut self, data: &[u8]) -> io::Result<usize> {
            let len = u32::try_from(data.len()).unwrap_or(u32::MAX);
            let mut taken = 0;
            // SAFETY: The printer is open, `data` is readable for `len` bytes
            // and `taken` is writable.
            result(unsafe {
                WritePrinter(self.printer.handle(), data.as_ptr().cast(), len, &mut taken)
            })?;
            Ok(taken as usize)
        }

        fn end_page(&mut self) -> io::Result<()> {
            // SAFETY: The printer is open.
            result(unsafe { EndPagePrinter(self.printer.handle()) })
        }

        fn end_document(&mut self) -> io::Result<()> {
            // SAFETY: The printer is open.
            result(unsafe { EndDocPrinter(self.printer.handle()) })
        }

        fn delete(&mut self, id: u32) -> io::Result<()> {
            // SAFETY: The printer is open. Level 0 takes no job structure.
            result(unsafe { SetJobW(self.printer.handle(), id, 0, null_mut(), JOB_CONTROL_DELETE) })
        }

        fn abort(&mut self) -> io::Result<()> {
            // SAFETY: The printer is open.
            result(unsafe { AbortPrinter(self.printer.handle()) })
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{App, StoredLogoError, TestPage};
    use rongta_settings::ConfigGroup;

    /// Records the calls and fails where a test says so.
    #[derive(Default)]
    struct Mock {
        calls: Vec<&'static str>,
        written: Vec<u8>,
        /// Calls that fail.
        failing: Vec<&'static str>,
        /// The most that one write takes.
        most: Option<usize>,
        /// Windows has no document with this number any more.
        gone: bool,
    }

    impl Mock {
        fn call(&mut self, name: &'static str) -> io::Result<()> {
            self.calls.push(name);
            if self.failing.contains(&name) {
                return Err(io::Error::other(format!("{name} failed.")));
            }
            Ok(())
        }
    }

    impl Spooler for Mock {
        fn start_document(&mut self) -> io::Result<u32> {
            self.call("start document").map(|()| 7)
        }
        fn start_page(&mut self) -> io::Result<()> {
            self.call("start page")
        }
        fn write(&mut self, data: &[u8]) -> io::Result<usize> {
            assert!(data.len() <= CHUNK);
            self.call("write")?;
            let n = data.len().min(self.most.unwrap_or(usize::MAX));
            self.written.extend(&data[..n]);
            Ok(n)
        }
        fn end_page(&mut self) -> io::Result<()> {
            self.call("end page")
        }
        fn end_document(&mut self) -> io::Result<()> {
            self.call("end document")
        }
        fn delete(&mut self, id: u32) -> io::Result<()> {
            assert_eq!(id, 7);
            self.call("delete")?;
            if self.gone {
                return Err(io::Error::from_raw_os_error(ERROR_INVALID_PARAMETER));
            }
            Ok(())
        }
        fn abort(&mut self) -> io::Result<()> {
            self.call("abort")
        }
    }

    #[test]
    fn a_document_is_written_whole() {
        let data: Vec<u8> = (0..CHUNK * 2 + 5).map(|i| i as u8).collect();
        let mut mock = Mock::default();
        assert_eq!(print(&mut mock, &data).unwrap(), 7);
        assert_eq!(mock.written, data);
        let mut calls = vec!["start document", "start page"];
        calls.extend(["write"; 3]);
        calls.extend(["end page", "end document"]);
        assert_eq!(mock.calls, calls);

        // A spooler that takes less than it was given.
        let mut mock = Mock {
            most: Some(2),
            ..Mock::default()
        };
        print(&mut mock, b"12345").unwrap();
        assert_eq!(mock.written, b"12345");
        assert_eq!(mock.calls.iter().filter(|c| **c == "write").count(), 3);
    }

    #[test]
    fn a_failed_document_is_cancelled_and_never_released() {
        for (call, before) in [
            ("start page", 2),
            ("write", 3),
            ("end page", 4),
            ("end document", 5),
        ] {
            let mut mock = Mock {
                failing: vec![call],
                ..Mock::default()
            };
            let failure = print(&mut mock, b"1").unwrap_err();
            assert_eq!(mock.calls[before - 1..], [call, "delete", "abort"]);
            assert_eq!(failure.left, None);
            let text = describe("Receipts", &failure);
            assert!(
                text.contains(&format!("Receipts: {call} failed. If")),
                "{text}"
            );
        }
        // Nothing was started, so there is nothing to cancel.
        let mut mock = Mock {
            failing: vec!["start document"],
            ..Mock::default()
        };
        print(&mut mock, b"1").unwrap_err();
        assert_eq!(mock.calls, ["start document"]);
        // It takes no more data, but reports no error.
        let mut mock = Mock {
            most: Some(0),
            ..Mock::default()
        };
        print(&mut mock, b"1").unwrap_err();
        assert_eq!(mock.calls[2..], ["write", "delete", "abort"]);
    }

    #[test]
    fn a_document_that_cannot_be_cancelled_is_named() {
        for (cancel, left) in [
            (&["delete"][..], None),
            (&["abort"], None),
            (&["delete", "abort"], Some(7)),
        ] {
            let mut mock = Mock {
                failing: [&["write"], cancel].concat(),
                ..Mock::default()
            };
            let failure = print(&mut mock, b"1").unwrap_err();
            assert_eq!(failure.left, left);
            let text = describe("Receipts", &failure);
            assert_eq!(text.contains("delete document 7"), left.is_some(), "{text}");
        }
        // Cancelled in the queue while it was written: nothing is left there.
        let mut mock = Mock {
            failing: vec!["write", "abort"],
            gone: true,
            ..Mock::default()
        };
        assert_eq!(print(&mut mock, b"1").unwrap_err().left, None);
    }

    thread_local! {
        static SENT: std::cell::RefCell<Vec<Vec<u8>>> = const { std::cell::RefCell::new(Vec::new()) };
    }

    fn app(queue: &str) -> (App, QueueBackend) {
        let mut backend = QueueBackend {
            queue: queue.into(),
            send: |queue, document, data| {
                assert_eq!((queue, document), ("Receipts", DOCUMENT));
                SENT.with_borrow_mut(|sent| sent.push(data.to_vec()));
                Ok(1)
            },
        };
        let mut app = App::new(std::env::temp_dir().join("wrongta-raw-queue-unused"));
        app.refresh(&mut backend).unwrap();
        app.select(0);
        (app, backend)
    }

    #[test]
    fn an_app_prints_through_a_queue_but_reads_and_configures_nothing() {
        let (mut app, mut backend) = app("Receipts");
        let printer = app.selected_printer().unwrap();
        assert!(is_queue_printer(printer));
        assert!(!crate::net::is_network_printer(printer));
        assert_eq!(queue_name(printer), Some("Receipts"));
        for other in crate::sim::demo_printers() {
            assert!(!is_queue_printer(&other));
        }
        app.print_test(&mut backend).unwrap();
        assert_eq!(SENT.take(), [TestPage::default().encode()]);

        let wait = Duration::from_millis(1);
        for err in [
            app.query_status(&mut backend).unwrap_err(),
            app.query_raw(&mut backend, b"\x10\x04\x01", wait)
                .unwrap_err(),
            app.query_cutter_counter(&mut backend).unwrap_err(),
        ] {
            assert!(err.contains("nothing can be read"), "{err}");
        }
        let err = app
            .apply_group(&mut backend, ConfigGroup::PaperSave)
            .unwrap_err();
        assert!(err.contains("Nothing was sent"), "{err}");
        assert!(matches!(
            app.clear_stored_logos(&mut backend),
            Err(StoredLogoError::NotSent(_))
        ));
        assert!(SENT.take().is_empty());
        // No connection was opened, so this is not a printer that is silent.
        app.query_status(&mut backend).unwrap_err();
        assert_eq!(app.status_raw, None);
    }

    #[test]
    fn a_long_document_that_failed_is_described_by_the_queue_alone() {
        let (mut app, mut backend) = app("Receipts");
        backend.send = |_, _, _| Err("The queue is gone.".into());
        let text = "Hello\n".repeat(10_000);
        let err = app.write(&mut backend, text.as_bytes()).unwrap_err();
        assert_eq!(err, "write failed: The queue is gone.");
    }

    #[test]
    fn a_printer_of_another_backend_is_not_printed_on_the_queue() {
        let (mut app, mut backend) = app("Receipts");
        app.refresh(&mut crate::sim::SimBackend::new(crate::sim::SimState::Ok))
            .unwrap();
        app.select(0);
        let err = app.initialize(&mut backend).unwrap_err();
        assert!(err.contains("not a Windows print queue"), "{err}");
        assert!(SENT.take().is_empty());
    }

    #[cfg(windows)]
    #[test]
    fn a_queue_that_does_not_exist_is_an_error() {
        let name = "Wrongta test queue that does not exist";
        let err = send(name, "test", b"test\n").unwrap_err();
        // Named, or the spooler of this computer is stopped.
        assert!(err.contains("print queue"), "{err}");
    }

    #[cfg(not(windows))]
    #[test]
    fn a_queue_needs_windows() {
        let mut backend = QueueBackend::new("Receipts".into());
        let mut app = App::new(std::env::temp_dir().join("wrongta-raw-queue-unused"));
        app.refresh(&mut backend).unwrap();
        app.select(0);
        let err = app.initialize(&mut backend).unwrap_err();
        assert!(err.contains("only on Windows"), "{err}");
        assert!(send("Receipts", "a", b"").unwrap_err().contains("nothing"));
        assert!(send("Receipts", "a", b"\x1F\x77\x01").is_err());
    }
}
