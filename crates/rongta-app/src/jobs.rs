//! Print queues and the documents waiting in them.
//!
//! [`queues`] and [`list`] only read. [`cancel`], [`pause`], [`resume`] and
//! [`restart`] change one document each, with the rights of the user who
//! runs the program: Windows lets users change their own documents and
//! refuses those of others without the Manage Documents right. Nothing here
//! asks for administrator rights, sends data to the printer or empties a
//! whole queue.
//!
//! [`JobState`] uses the same rules as the idle check in
//! [`spooler`](crate::spooler), so a document shown as finished never blocks
//! a command and one shown as printing always does.

use std::time::Duration;

// JOB_STATUS flags from Winspool.h, also needed on test hosts.
pub(crate) const PAUSED: u32 = 0x0001;
pub(crate) const ERROR: u32 = 0x0002;
pub(crate) const DELETING: u32 = 0x0004;
pub(crate) const SPOOLING: u32 = 0x0008;
pub(crate) const PRINTING: u32 = 0x0010;
pub(crate) const OFFLINE: u32 = 0x0020;
pub(crate) const PAPEROUT: u32 = 0x0040;
pub(crate) const PRINTED: u32 = 0x0080;
pub(crate) const DELETED: u32 = 0x0100;
pub(crate) const BLOCKED_DEVQ: u32 = 0x0200;
pub(crate) const USER_INTERVENTION: u32 = 0x0400;
pub(crate) const RESTART: u32 = 0x0800;
pub(crate) const COMPLETE: u32 = 0x1000;
pub(crate) const RETAINED: u32 = 0x2000;
/// Every flag Windows documents.
const KNOWN: u32 = 0x7FFF;

/// Problems Windows can report for a document.
const CAUSES: [(u32, &str); 5] = [
    (PAPEROUT, "the printer is out of paper"),
    (OFFLINE, "the printer is offline"),
    (USER_INTERVENTION, "user action is needed"),
    (ERROR, "a printer error has occurred"),
    (
        BLOCKED_DEVQ,
        "the printer driver cannot print the document with these settings",
    ),
];

/// What Windows is doing with a document.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum JobState {
    /// Printed or cancelled. It stays listed only because the queue keeps
    /// printed documents or Windows has not removed it yet.
    Finished,
    /// The document or its queue is paused.
    Paused,
    Waiting,
    /// Stopped by a problem that Windows reports (see [`Job::problems`]).
    Stopped,
    /// Windows is sending it. After an RP332 ran out of paper, Windows
    /// showed this state for minutes without reporting a problem.
    Printing,
    /// A program is still writing the document to the queue.
    Spooling,
    Restarting,
    /// Being cancelled.
    Deleting,
    /// Kept in the queue. Windows does not say whether it was printed.
    Kept,
    /// A status this program does not know. Treated as active.
    Other,
}

impl JobState {
    pub fn new(status: u32, queue_paused: bool) -> Self {
        if status & !KNOWN != 0 {
            JobState::Other
        } else if status & PRINTING != 0 {
            JobState::Printing
        } else if status & (DELETED | PRINTED | COMPLETE) != 0 && status & (SPOOLING | RESTART) == 0
        {
            JobState::Finished
        } else if queue_paused || status & PAUSED != 0 {
            JobState::Paused
        } else if status == 0 {
            JobState::Waiting
        } else if CAUSES.iter().any(|&(flag, _)| status & flag != 0) {
            JobState::Stopped
        } else if status & DELETING != 0 {
            JobState::Deleting
        } else if status & SPOOLING != 0 {
            JobState::Spooling
        } else if status & RESTART != 0 {
            JobState::Restarting
        } else if status & RETAINED != 0 {
            JobState::Kept
        } else {
            JobState::Other
        }
    }

    pub fn words(self) -> &'static str {
        match self {
            JobState::Finished => "finished",
            JobState::Paused => "paused",
            JobState::Waiting => "waiting",
            JobState::Stopped => "stopped",
            JobState::Printing => "printing",
            JobState::Spooling => "being added to the queue",
            JobState::Restarting => "being restarted",
            JobState::Deleting => "being cancelled",
            JobState::Kept => "kept in the queue",
            JobState::Other => "in an unknown state",
        }
    }
}

/// One document in a queue.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Job {
    /// Windows' number for the document, unique within the queue.
    pub id: u32,
    /// Name of the document, without control characters. It can say what
    /// was printed, so support reports leave it out.
    pub document: String,
    pub user: String,
    /// When the document was sent to the queue, in seconds since 1970 UTC.
    pub submitted: Option<i64>,
    /// Place in the queue, from 1.
    pub position: u32,
    /// Pages in total, or 0 when Windows does not know.
    pub pages: u32,
    pub pages_printed: u32,
    /// JOB_STATUS flags.
    pub status: u32,
    /// Status text of the driver or port, which Windows shows instead of
    /// the flags.
    pub status_text: Option<String>,
}

impl Job {
    pub fn state(&self, queue_paused: bool) -> JobState {
        JobState::new(self.status, queue_paused)
    }

    /// True when Windows was told to cancel the document and still lists it.
    pub fn is_being_cancelled(&self) -> bool {
        self.status & DELETING != 0
    }

    /// Time since the document was sent to the queue. It includes the time
    /// spent waiting behind other documents. Zero when the clock was set
    /// back in the meantime.
    pub fn age(&self, now: i64) -> Option<Duration> {
        let seconds = now.saturating_sub(self.submitted?);
        Some(Duration::from_secs(u64::try_from(seconds).unwrap_or(0)))
    }

    /// The problems Windows reports for the document, in plain words.
    pub fn problems(&self) -> Vec<&'static str> {
        CAUSES
            .iter()
            .filter(|&&(flag, _)| self.status & flag != 0)
            .map(|&(_, text)| text)
            .collect()
    }

    /// State and problems in one line, for example "printing, the printer
    /// is out of paper".
    pub fn describe(&self, queue_paused: bool) -> String {
        let state = self.state(queue_paused);
        let mut parts = vec![
            if self.status & DELETED != 0 && state == JobState::Finished {
                "cancelled"
            } else {
                state.words()
            },
        ];
        if self.is_being_cancelled() && state != JobState::Deleting && state != JobState::Finished
        {
            parts.push(JobState::Deleting.words());
        }
        if state != JobState::Finished {
            parts.extend(self.problems());
        }
        parts.join(", ")
    }

    /// What to tell the user after this document was cancelled. An image
    /// that ends in the middle can leave the printer waiting for the rest,
    /// and it then takes the start of the next receipt for image data. This
    /// follows from the image command and was not seen on a printer.
    pub fn cancel_note(&self) -> Option<&'static str> {
        (self.status & PRINTING != 0).then_some(
            "Windows had already started to print this document. Switch the printer off and on \
             before the next one, because it may still be waiting for the rest of an image.",
        )
    }
}

/// A local print queue.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Queue {
    pub name: String,
    pub driver: String,
    /// More than one port for a printer pool.
    pub ports: Vec<String>,
    /// Number of documents Windows reports.
    pub jobs: u32,
    /// PRINTER_STATUS flags.
    pub status: u32,
    /// PRINTER_ATTRIBUTE flags.
    pub attributes: u32,
}

impl Queue {
    pub fn is_paused(&self) -> bool {
        const PRINTER_STATUS_PAUSED: u32 = 0x1;
        self.status & PRINTER_STATUS_PAUSED != 0
    }

    /// True when "Use Printer Offline" is on, by the user or because
    /// Windows found the printer missing.
    pub fn is_offline(&self) -> bool {
        const PRINTER_ATTRIBUTE_WORK_OFFLINE: u32 = 0x400;
        const PRINTER_STATUS_OFFLINE: u32 = 0x80;
        self.attributes & PRINTER_ATTRIBUTE_WORK_OFFLINE != 0
            || self.status & PRINTER_STATUS_OFFLINE != 0
    }

    /// The faults Windows reports for the printer itself, in plain words.
    /// With an RP332 it reported none when the paper ran out.
    pub fn problems(&self) -> Vec<&'static str> {
        // PRINTER_STATUS flags from Winspool.h.
        const FAULTS: [(u32, &str); 7] = [
            (0x10, "the printer is out of paper"),
            (0x40_0000, "the printer's cover is open"),
            (0x8, "paper is jammed"),
            (0x40, "there is a problem with the paper"),
            (0x10_0000, "user action is needed"),
            (0x1000, "the printer is not available"),
            (0x2, "a printer error has occurred"),
        ];
        FAULTS
            .iter()
            .filter(|&&(flag, _)| self.status & flag != 0)
            .map(|&(_, text)| text)
            .collect()
    }

    /// True when the queue prints to `port` (`USB001`).
    pub fn uses_port(&self, port: &str) -> bool {
        self.ports.iter().any(|p| p.eq_ignore_ascii_case(port))
    }
}

/// Seconds since 1970 UTC of a calendar time, or `None` for a time that
/// does not exist.
#[cfg(any(windows, test))]
fn unix_seconds([year, month, day]: [u16; 3], [hour, minute, second]: [u16; 3]) -> Option<i64> {
    let (year, month, day) = (i64::from(year), i64::from(month), i64::from(day));
    let leap = year % 4 == 0 && (year % 100 != 0 || year % 400 == 0);
    let length = match month {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 if leap => 29,
        2 => 28,
        _ => return None,
    };
    // SYSTEMTIME starts in 1601.
    if year < 1601 || !(1..=length).contains(&day) || hour > 23 || minute > 59 || second > 59 {
        return None;
    }
    // Days of a calendar whose year starts in March, so that the leap day
    // comes last. 719468 is the day number of 1970-01-01.
    let y = if month <= 2 { year - 1 } else { year };
    let day_of_year = (153 * ((month + 9) % 12) + 2) / 5 + day - 1;
    let days = 365 * y + y / 4 - y / 100 + y / 400 + day_of_year - 719_468;
    Some(days * 86_400 + i64::from(hour) * 3_600 + i64::from(minute) * 60 + i64::from(second))
}

/// Now, in the same unit as [`Job::submitted`].
pub fn now() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .ok()
        .and_then(|d| i64::try_from(d.as_secs()).ok())
        .unwrap_or(0)
}

/// A change to one document.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Action {
    Cancel,
    Pause,
    Resume,
    Restart,
}

/// Error text for a change that Windows refused with `code`.
#[cfg(any(windows, test))]
fn action_error(action: Action, queue: &str, id: u32, code: u32) -> String {
    const ERROR_ACCESS_DENIED: u32 = 5;
    const ERROR_INVALID_PARAMETER: u32 = 87;
    let verb = match action {
        Action::Cancel => "cancel",
        Action::Pause => "pause",
        Action::Resume => "resume",
        Action::Restart => "restart",
    };
    match code {
        ERROR_ACCESS_DENIED => format!(
            "Windows did not allow you to {verb} document {id} in {queue}. It may belong to \
             another user. Ask that user, or do it as an administrator."
        ),
        // SetJob's answer for a job ID that is not in the queue.
        ERROR_INVALID_PARAMETER => {
            format!("Document {id} is no longer in {queue}, or Windows cannot {verb} it now.")
        }
        _ => format!(
            "Cannot {verb} document {id} in {queue}. {}",
            std::io::Error::from_raw_os_error(code as i32)
        ),
    }
}

// ---------------------------------------------------------------------------
// Spooler lists
// ---------------------------------------------------------------------------

/// Reads the lists of the spooler functions that need two calls: one for
/// the size and one for the data.
#[cfg(any(windows, test))]
mod buffer {
    /// Upper bound for one list.
    const MAX_BYTES: u32 = 16 * 1024 * 1024;
    /// Calls before giving up on a list that keeps growing.
    const ATTEMPTS: usize = 8;
    pub(super) const ERROR_INSUFFICIENT_BUFFER: u32 = 122;

    #[derive(Debug, PartialEq, Eq)]
    pub(super) enum ListError {
        /// The function failed with this Windows error code.
        Os(u32),
        Invalid(&'static str),
    }

    impl std::fmt::Display for ListError {
        fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            match self {
                ListError::Os(code) => std::io::Error::from_raw_os_error(*code as i32).fmt(f),
                ListError::Invalid(text) => f.write_str(text),
            }
        }
    }

    /// The entries of one list and the strings they point to.
    #[derive(Debug)]
    pub(super) struct List {
        /// `u64` gives the alignment that every spooler structure needs.
        words: Vec<u64>,
        count: usize,
    }

    /// Call `read(buffer, size, needed, returned)` until the list fits.
    /// `read` returns the Windows error code. Another program can add a
    /// document or a queue between two calls, so "buffer too small" is
    /// answered with a larger buffer and not with an error.
    pub(super) fn read<T>(
        mut read: impl FnMut(*mut u8, u32, &mut u32, &mut u32) -> Result<(), u32>,
    ) -> Result<List, ListError> {
        const { assert!(align_of::<T>() <= align_of::<u64>()) };
        let mut words: Vec<u64> = Vec::new();
        for _ in 0..ATTEMPTS {
            // At most MAX_BYTES, so it fits.
            let size = (words.len() * 8) as u32;
            let data = if words.is_empty() {
                std::ptr::null_mut()
            } else {
                words.as_mut_ptr().cast()
            };
            let (mut needed, mut returned) = (0, 0);
            match read(data, size, &mut needed, &mut returned) {
                Ok(()) => {
                    let count = returned as usize;
                    let fits = count
                        .checked_mul(size_of::<T>())
                        .is_some_and(|bytes| bytes <= size as usize);
                    return if fits {
                        Ok(List { words, count })
                    } else {
                        Err(ListError::Invalid(
                            "The spooler returned a list that does not fit its buffer.",
                        ))
                    };
                }
                Err(ERROR_INSUFFICIENT_BUFFER) if needed > size => {
                    if needed > MAX_BYTES {
                        return Err(ListError::Invalid("The spooler list is too large."));
                    }
                    words = vec![0; (needed as usize).div_ceil(8)];
                }
                Err(code) => return Err(ListError::Os(code)),
            }
        }
        Err(ListError::Invalid("The spooler list keeps changing."))
    }

    impl List {
        pub(super) fn len(&self) -> usize {
            self.count
        }

        fn bytes(&self) -> &[u8] {
            // SAFETY: The vector owns this many initialised bytes, and u8
            // has no alignment requirement.
            unsafe { std::slice::from_raw_parts(self.words.as_ptr().cast(), self.words.len() * 8) }
        }

        /// Entry `index` of the list.
        ///
        /// # Safety
        ///
        /// `T` is the C structure this list was read as. Every bit pattern
        /// is a valid `T` (integers and raw pointers only).
        pub(super) unsafe fn entry<T: Copy>(&self, index: usize) -> Option<T> {
            if index >= self.count {
                return None;
            }
            let start = index.checked_mul(size_of::<T>())?;
            let bytes = self
                .bytes()
                .get(start..start.checked_add(size_of::<T>())?)?;
            // SAFETY: `bytes` is exactly as long as `T`, the read needs no
            // alignment, and the caller vouches for the bit pattern.
            Some(unsafe { std::ptr::read_unaligned(bytes.as_ptr().cast()) })
        }

        /// The string an entry points to. `None` when the pointer is null
        /// or the string is not completely inside the buffer. Broken UTF-16
        /// is replaced so that one odd name does not hide a whole list.
        pub(super) fn text(&self, string: *const u16) -> Option<String> {
            let bytes = self.bytes();
            let start = (string as usize).checked_sub(bytes.as_ptr() as usize)?;
            let units: Vec<u16> = bytes
                .get(start..)?
                .as_chunks::<2>()
                .0
                .iter()
                .map(|&pair| u16::from_ne_bytes(pair))
                .take_while(|&unit| unit != 0)
                .collect();
            // The terminating NUL has to be there too.
            (start + units.len() * 2 + 2 <= bytes.len()).then(|| String::from_utf16_lossy(&units))
        }
    }
}

/// Text from another program, safe to show in a terminal and in one line.
#[cfg(any(windows, test))]
pub(crate) fn clean(text: &str) -> String {
    const MAX_CHARS: usize = 256;
    let clean: String = text
        .chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .take(MAX_CHARS)
        .collect();
    clean.trim().to_string()
}

#[cfg(windows)]
pub use win::{default_printer, list, queues, usb_ports};

#[cfg(windows)]
pub(crate) use win::Printer;

#[cfg(windows)]
use win::change;

#[cfg(not(windows))]
pub(crate) const WINDOWS_ONLY: &str = "print queues exist only on Windows";

/// Print queues need Windows.
#[cfg(not(windows))]
pub fn queues() -> Result<Vec<Queue>, String> {
    Err(WINDOWS_ONLY.into())
}

/// Print queues need Windows.
#[cfg(not(windows))]
pub fn list(_queue: &str) -> Result<Vec<Job>, String> {
    Err(WINDOWS_ONLY.into())
}

/// Print queues need Windows.
#[cfg(not(windows))]
pub fn usb_ports() -> Result<Vec<String>, String> {
    Err(WINDOWS_ONLY.into())
}

/// Print queues need Windows.
#[cfg(not(windows))]
pub fn default_printer() -> Option<String> {
    None
}

#[cfg(not(windows))]
fn change(_queue: &str, _id: u32, _action: Action) -> Result<(), String> {
    Err(WINDOWS_ONLY.into())
}

/// Cancel one document. Show [`Job::cancel_note`] afterwards. Windows can
/// keep a document that is being printed in the queue until the printer
/// accepts data again.
pub fn cancel(queue: &str, id: u32) -> Result<(), String> {
    change(queue, id, Action::Cancel)
}

/// Stop one document from printing. The documents behind it go on.
pub fn pause(queue: &str, id: u32) -> Result<(), String> {
    change(queue, id, Action::Pause)
}

/// Let a paused document print.
pub fn resume(queue: &str, id: u32) -> Result<(), String> {
    change(queue, id, Action::Resume)
}

/// Print one document again from its beginning. What was already printed
/// comes out a second time.
pub fn restart(queue: &str, id: u32) -> Result<(), String> {
    change(queue, id, Action::Restart)
}

#[cfg(windows)]
mod win {
    use super::buffer::{self, List, ListError};
    use super::{action_error, clean, unix_seconds, Action, Job, Queue};
    use std::ptr::{null, null_mut};

    use windows_sys::Win32::Foundation::GetLastError;
    use windows_sys::Win32::Graphics::Printing::{
        ClosePrinter, EnumJobsW, EnumPortsW, EnumPrintersW, GetDefaultPrinterW, OpenPrinterW,
        SetJobW, JOB_CONTROL_DELETE, JOB_CONTROL_PAUSE, JOB_CONTROL_RESTART, JOB_CONTROL_RESUME,
        JOB_INFO_1W, PORT_INFO_1W, PRINTER_ENUM_LOCAL, PRINTER_HANDLE, PRINTER_INFO_2W,
    };

    fn result(ok: i32) -> Result<(), u32> {
        if ok != 0 {
            Ok(())
        } else {
            // SAFETY: Reads the calling thread's last error.
            Err(unsafe { GetLastError() })
        }
    }

    fn entries<T: Copy>(list: &List) -> impl Iterator<Item = T> + '_ {
        // SAFETY: Private to this module, which uses it only for the spooler
        // structure that the list was read as. Those hold integers and raw
        // pointers.
        (0..list.len()).filter_map(|i| unsafe { list.entry::<T>(i) })
    }

    /// The local print queues.
    pub fn queues() -> Result<Vec<Queue>, String> {
        let list = buffer::read::<PRINTER_INFO_2W>(|data, size, needed, returned| {
            // SAFETY: `data` is writable for `size` bytes, or null with size 0.
            result(unsafe {
                EnumPrintersW(PRINTER_ENUM_LOCAL, null(), 2, data, size, needed, returned)
            })
        })
        .map_err(|e| format!("cannot read the print queues: {e}"))?;
        let queues = entries::<PRINTER_INFO_2W>(&list)
            .filter_map(|info| {
                Some(Queue {
                    // Kept exactly, because OpenPrinterW gets it again.
                    name: list.text(info.pPrinterName).filter(|n| !n.is_empty())?,
                    driver: clean(&list.text(info.pDriverName).unwrap_or_default()),
                    ports: list
                        .text(info.pPortName)
                        .unwrap_or_default()
                        .split(',')
                        .map(clean)
                        .filter(|p| !p.is_empty())
                        .collect(),
                    jobs: info.cJobs,
                    status: info.Status,
                    attributes: info.Attributes,
                })
            })
            .collect();
        Ok(queues)
    }

    /// The names of Windows' USB printer ports (`USB001`), also of ports
    /// whose printer is not connected.
    pub fn usb_ports() -> Result<Vec<String>, String> {
        let list = buffer::read::<PORT_INFO_1W>(|data, size, needed, returned| {
            // SAFETY: `data` is writable for `size` bytes, or null with size 0.
            result(unsafe { EnumPortsW(null(), 1, data, size, needed, returned) })
        })
        .map_err(|e| format!("cannot read the printer ports: {e}"))?;
        Ok(entries::<PORT_INFO_1W>(&list)
            .filter_map(|port| list.text(port.pName))
            .filter(|name| rongta_usb::is_valid_usb_port(name))
            .collect())
    }

    /// The current user's default printer.
    pub fn default_printer() -> Option<String> {
        // MAX_PATH for the name and as much for a server.
        let mut name = [0u16; 520];
        let mut len = name.len() as u32;
        // SAFETY: The buffer is writable for `len` characters.
        if unsafe { GetDefaultPrinterW(name.as_mut_ptr(), &mut len) } == 0 {
            return None;
        }
        let end = name.iter().position(|&unit| unit == 0)?;
        Some(String::from_utf16_lossy(&name[..end]))
    }

    /// An open queue.
    pub(crate) struct Printer(PRINTER_HANDLE);

    impl Printer {
        pub(crate) fn handle(&self) -> PRINTER_HANDLE {
            self.0
        }

        /// Open a local queue with the rights the user has.
        pub(crate) fn open(queue: &str) -> Result<Self, String> {
            // OpenPrinterW also understands server names and suffixes such
            // as ",XcvPort". Only a name from the list of queues is opened.
            let name = queues()?
                .into_iter()
                .map(|q| q.name)
                .find(|name| name.eq_ignore_ascii_case(queue))
                .ok_or_else(|| format!("there is no print queue named {queue:?}"))?;
            let wide: Vec<u16> = name.encode_utf16().chain([0]).collect();
            let mut handle = PRINTER_HANDLE::default();
            // SAFETY: The name is terminated and the handle is writable.
            result(unsafe { OpenPrinterW(wide.as_ptr(), &mut handle, null()) })
                .map_err(|code| format!("cannot open {name}: {}", ListError::Os(code)))?;
            Ok(Printer(handle))
        }
    }

    impl Drop for Printer {
        fn drop(&mut self) {
            // SAFETY: Opened by OpenPrinterW and closed once.
            unsafe { ClosePrinter(self.0) };
        }
    }

    /// The documents in a local queue, in queue order.
    pub fn list(queue: &str) -> Result<Vec<Job>, String> {
        let printer = Printer::open(queue)?;
        let list = buffer::read::<JOB_INFO_1W>(|data, size, needed, returned| {
            // SAFETY: The printer is open. `data` is writable for `size`
            // bytes, or null with size 0.
            result(unsafe { EnumJobsW(printer.0, 0, u32::MAX, 1, data, size, needed, returned) })
        })
        .map_err(|e| format!("cannot read the documents in {queue}: {e}"))?;
        let text = |string| clean(&list.text(string).unwrap_or_default());
        Ok(entries::<JOB_INFO_1W>(&list)
            .map(|info| {
                let t = info.Submitted;
                Job {
                    id: info.JobId,
                    document: text(info.pDocument),
                    user: text(info.pUserName),
                    submitted: unix_seconds(
                        [t.wYear, t.wMonth, t.wDay],
                        [t.wHour, t.wMinute, t.wSecond],
                    ),
                    position: info.Position,
                    pages: info.TotalPages,
                    pages_printed: info.PagesPrinted,
                    status: info.Status,
                    status_text: Some(text(info.pStatus)).filter(|s| !s.is_empty()),
                }
            })
            .collect())
    }

    pub(super) fn change(queue: &str, id: u32, action: Action) -> Result<(), String> {
        let command = match action {
            // Microsoft says to use DELETE and not the older CANCEL.
            Action::Cancel => JOB_CONTROL_DELETE,
            Action::Pause => JOB_CONTROL_PAUSE,
            Action::Resume => JOB_CONTROL_RESUME,
            Action::Restart => JOB_CONTROL_RESTART,
        };
        let printer = Printer::open(queue)?;
        // SAFETY: The printer is open. Level 0 takes no job structure.
        result(unsafe { SetJobW(printer.0, id, 0, null_mut(), command) })
            .map_err(|code| action_error(action, queue, id, code))
    }
}

#[cfg(test)]
mod tests {
    use super::buffer::{ListError, ERROR_INSUFFICIENT_BUFFER};
    use super::*;
    use crate::spooler::{classify, JobClass};

    #[test]
    fn states_agree_with_the_idle_check() {
        // Every combination of known flags, and some with an unknown one.
        for status in (0..=0x7FFF).chain(0x8000..0x8100) {
            for paused in [false, true] {
                let state = JobState::new(status, paused);
                let class = match state {
                    JobState::Finished => JobClass::Finished,
                    JobState::Paused => JobClass::Paused,
                    JobState::Waiting => JobClass::Waiting,
                    JobState::Stopped => JobClass::Stopped,
                    JobState::Printing
                    | JobState::Spooling
                    | JobState::Restarting
                    | JobState::Deleting
                    | JobState::Kept
                    | JobState::Other => JobClass::Active,
                };
                assert_eq!(class, classify(status, paused), "{status:#x} {paused}");
            }
        }
    }

    fn job(status: u32) -> Job {
        Job {
            status,
            ..Job::default()
        }
    }

    #[test]
    fn documents_are_described_in_plain_words() {
        for (status, paused, text) in [
            (0, false, "waiting"),
            (0, true, "paused"),
            (PRINTING, false, "printing"),
            (
                PRINTING | PAPEROUT,
                false,
                "printing, the printer is out of paper",
            ),
            (
                PAPEROUT | OFFLINE,
                false,
                "stopped, the printer is out of paper, the printer is offline",
            ),
            (PRINTING | DELETING, false, "printing, being cancelled"),
            (DELETING, false, "being cancelled"),
            (DELETED | DELETING, false, "cancelled"),
            (PRINTED | RETAINED, false, "finished"),
            (RETAINED, false, "kept in the queue"),
            (SPOOLING, false, "being added to the queue"),
            (0x8000, false, "in an unknown state"),
        ] {
            assert_eq!(job(status).describe(paused), text, "{status:#x}");
        }
    }

    #[test]
    fn only_a_document_that_was_printing_needs_the_power_cycle_note() {
        assert!(job(PRINTING).cancel_note().unwrap().contains("off and on"));
        assert_eq!(job(0).cancel_note(), None);
        assert_eq!(job(PAUSED).cancel_note(), None);
    }

    #[test]
    fn queue_flags() {
        let mut queue = Queue {
            ports: vec!["LPT1:".into(), "usb001".into()],
            ..Queue::default()
        };
        assert!(!queue.is_paused() && !queue.is_offline());
        assert!(queue.uses_port("USB001"));
        assert!(!queue.uses_port("USB002"));
        queue.status = 0x1;
        assert!(queue.is_paused());
        queue.attributes = 0x400;
        assert!(queue.is_offline());
        queue.attributes = 0;
        queue.status = 0x80;
        assert!(queue.is_offline() && !queue.is_paused());
    }

    #[test]
    fn calendar_times_become_unix_seconds() {
        for (date, time, seconds) in [
            ([1970, 1, 1], [0, 0, 0], 0),
            ([1969, 12, 31], [23, 59, 59], -1),
            ([2000, 2, 29], [12, 0, 0], 951_825_600),
            ([2000, 3, 1], [0, 0, 0], 951_868_800),
            ([2024, 12, 31], [23, 59, 59], 1_735_689_599),
            ([2026, 1, 1], [0, 0, 0], 1_767_225_600),
        ] {
            assert_eq!(unix_seconds(date, time), Some(seconds), "{date:?}");
        }
        for (date, time) in [
            ([0, 0, 0], [0, 0, 0]),
            ([2025, 2, 29], [0, 0, 0]),
            ([1900, 2, 29], [0, 0, 0]),
            ([2025, 13, 1], [0, 0, 0]),
            ([2025, 4, 31], [0, 0, 0]),
            ([2025, 1, 1], [24, 0, 0]),
            ([2025, 1, 1], [0, 60, 0]),
        ] {
            assert_eq!(unix_seconds(date, time), None, "{date:?} {time:?}");
        }
    }

    #[test]
    fn age_survives_a_changed_clock() {
        let mut job = job(0);
        assert_eq!(job.age(100), None);
        job.submitted = Some(40);
        assert_eq!(job.age(100), Some(Duration::from_secs(60)));
        assert_eq!(job.age(10), Some(Duration::ZERO));
        job.submitted = Some(i64::MIN);
        assert!(job.age(i64::MAX).is_some());
    }

    #[test]
    fn refused_changes_say_what_to_do() {
        let denied = action_error(Action::Cancel, "Till", 7, 5);
        assert!(denied.contains("another user"), "{denied}");
        let gone = action_error(Action::Pause, "Till", 7, 87);
        assert!(gone.contains("no longer in Till"), "{gone}");
        let other = action_error(Action::Resume, "Till", 7, 1722);
        assert!(other.starts_with("Cannot resume document 7"), "{other}");
        assert!(action_error(Action::Restart, "Till", 7, 5).contains("restart"));
    }

    #[test]
    fn text_from_other_programs_stays_on_one_line() {
        assert_eq!(clean(" a\r\nb\u{1b}[31m "), "a  b [31m");
        assert_eq!(clean(&"x".repeat(1000)).len(), 256);
    }

    /// Laid out like the spooler structures: numbers and a string pointer.
    #[derive(Clone, Copy)]
    #[repr(C)]
    struct Entry {
        id: u32,
        name: *const u16,
    }

    /// A spooler function that lists `names`, like Windows with the
    /// entries at the start of the buffer and the strings at its end.
    fn spooler(
        names: &[&str],
        data: *mut u8,
        size: u32,
        needed: &mut u32,
        returned: &mut u32,
    ) -> Result<(), u32> {
        let strings: Vec<Vec<u16>> = names
            .iter()
            .map(|n| n.encode_utf16().chain([0]).collect())
            .collect();
        let text: usize = strings.iter().map(|s| s.len() * 2).sum();
        *needed = (names.len() * size_of::<Entry>() + text) as u32;
        *returned = 0;
        if *needed > size {
            return Err(ERROR_INSUFFICIENT_BUFFER);
        }
        let mut end = size as usize;
        for (i, string) in strings.iter().enumerate() {
            end -= string.len() * 2;
            // SAFETY: The size check above covers all entries and strings.
            unsafe {
                let at = data.add(end);
                std::ptr::copy_nonoverlapping(string.as_ptr().cast(), at, string.len() * 2);
                let entry = Entry {
                    id: i as u32 + 1,
                    name: at.cast(),
                };
                data.cast::<Entry>().add(i).write_unaligned(entry);
            }
        }
        *returned = names.len() as u32;
        Ok(())
    }

    fn names(list: &buffer::List) -> Vec<(u32, String)> {
        (0..list.len())
            .map(|i| {
                // SAFETY: The list was read as `Entry`.
                let entry: Entry = unsafe { list.entry(i) }.unwrap();
                (entry.id, list.text(entry.name).unwrap())
            })
            .collect()
    }

    #[test]
    fn a_list_that_grows_between_calls_is_read_again() {
        let lists: [&[&str]; 4] = [
            &["one"],
            &["one", "two"],
            &["one", "two", "a longer name"],
            &["one", "two", "a longer name"],
        ];
        let mut calls = 0;
        let list = buffer::read::<Entry>(|data, size, needed, returned| {
            calls += 1;
            spooler(lists[calls - 1], data, size, needed, returned)
        })
        .unwrap();
        assert_eq!(calls, 4);
        assert_eq!(
            names(&list),
            [
                (1, "one".to_string()),
                (2, "two".into()),
                (3, "a longer name".into())
            ]
        );
        // SAFETY: As above, and past the end.
        assert!(unsafe { list.entry::<Entry>(3) }.is_none());
    }

    #[test]
    fn a_list_that_shrinks_or_is_empty_is_read() {
        let lists: [&[&str]; 2] = [&["one", "two"], &["one"]];
        let mut calls = 0;
        let list = buffer::read::<Entry>(|data, size, needed, returned| {
            calls += 1;
            spooler(lists[calls - 1], data, size, needed, returned)
        })
        .unwrap();
        assert_eq!(names(&list), [(1, "one".to_string())]);
        let list = buffer::read::<Entry>(|d, s, n, r| spooler(&[], d, s, n, r)).unwrap();
        assert_eq!(list.len(), 0);
    }

    #[test]
    fn spooler_errors_and_impossible_lists_are_reported() {
        let mut calls = 0;
        let error = buffer::read::<Entry>(|_, size, needed, _| {
            calls += 1;
            *needed = size + 8;
            Err(ERROR_INSUFFICIENT_BUFFER)
        })
        .unwrap_err();
        assert_eq!(calls, 8);
        assert!(error.to_string().contains("keeps changing"));

        let error = buffer::read::<Entry>(|_, _, _, _| Err(1722)).unwrap_err();
        assert_eq!(error, ListError::Os(1722));
        // Too small, but no larger size: never loop on it.
        let error = buffer::read::<Entry>(|_, _, _, _| Err(ERROR_INSUFFICIENT_BUFFER)).unwrap_err();
        assert_eq!(error, ListError::Os(ERROR_INSUFFICIENT_BUFFER));
        let error = buffer::read::<Entry>(|_, _, needed, _| {
            *needed = u32::MAX;
            Err(ERROR_INSUFFICIENT_BUFFER)
        })
        .unwrap_err();
        assert!(error.to_string().contains("too large"));
        // More entries than the buffer holds.
        let error = buffer::read::<Entry>(|_, _, _, returned| {
            *returned = 1;
            Ok(())
        })
        .unwrap_err();
        assert!(error.to_string().contains("does not fit"));
    }

    #[test]
    fn strings_outside_the_buffer_are_refused() {
        let mut inside: *const u16 = std::ptr::null();
        let list = buffer::read::<Entry>(|data, size, needed, returned| {
            let result = spooler(&["ab"], data, size, needed, returned);
            inside = data.cast();
            result
        })
        .unwrap();
        assert_eq!(list.text(std::ptr::null()), None);
        let outside = [0x41u16, 0];
        assert_eq!(list.text(outside.as_ptr()), None);
        // One entry and "ab" with its NUL fill three words.
        assert_eq!(list.text(inside.wrapping_byte_add(24)), None);

        // A string without its NUL.
        let list = buffer::read::<Entry>(|data, size, needed, returned| {
            *needed = 16;
            *returned = 0;
            if size < 16 {
                return Err(ERROR_INSUFFICIENT_BUFFER);
            }
            // SAFETY: The buffer holds at least 16 bytes.
            unsafe { std::ptr::write_bytes(data, 0x41, 16) };
            inside = data.cast();
            Ok(())
        })
        .unwrap();
        assert_eq!(list.text(inside), None);
    }
}
