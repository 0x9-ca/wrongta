//! Do not talk to a printer while Windows is printing on it.
//!
//! Print queues send their jobs through Windows' own USB port monitor
//! (`USB001`, ...). That monitor does not take this project's device lock
//! ([`rongta_usb::DeviceLock`]), and usbprint.sys gives no exclusive
//! access. Active jobs block all device access because commands could
//! interleave with print data. The spooler resumes stopped jobs as soon
//! as the printer recovers, so only real-time status queries can proceed
//! while those jobs wait, provided Windows has cleared the printing flag.
//! Finished and paused jobs leave the port free.
//!
//! If the spooler cannot be reached, the service manager must confirm
//! that it has stopped. A job can still start or resume after the check.

#[cfg(any(windows, test))]
mod policy {
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub(super) enum Job {
        Finished,
        Paused,
        Stopped,
        Active,
    }

    // These JOB_STATUS flags from Winspool.h are also needed on test hosts.
    const PRINTING: u32 = 0x0010;
    const PAPEROUT: u32 = 0x0040;
    const OFFLINE: u32 = 0x0020;
    const USER_INTERVENTION: u32 = 0x0400;
    const ERROR: u32 = 0x0002;
    const BLOCKED_DEVQ: u32 = 0x0200;
    const CAUSES: [(u32, &str); 4] = [
        (PAPEROUT, "the printer is out of paper"),
        (OFFLINE, "the printer is offline"),
        (USER_INTERVENTION, "user action is needed"),
        (ERROR | BLOCKED_DEVQ, "a printer error has occurred"),
    ];

    pub(super) fn classify(status: u32, queue_paused: bool) -> Job {
        const PAUSED: u32 = 0x0001;
        const SPOOLING: u32 = 0x0008;
        const PRINTED: u32 = 0x0080;
        const DELETED: u32 = 0x0100;
        const RESTART: u32 = 0x0800;
        const COMPLETE: u32 = 0x1000;
        const RETAINED: u32 = 0x2000;
        const KNOWN: u32 = 0x7fff;

        // Windows may have sent part of the job before printing stopped.
        // Even a status query could insert bytes into the job's raster data.
        if status & (!KNOWN | PRINTING) != 0 {
            Job::Active
        } else if status & (DELETED | PRINTED | COMPLETE | RETAINED) != 0
            && status & (SPOOLING | RESTART) == 0
        {
            Job::Finished
        } else if queue_paused || status & PAUSED != 0 {
            Job::Paused
        } else if CAUSES.iter().any(|&(mask, _)| status & mask != 0) {
            Job::Stopped
        } else {
            Job::Active
        }
    }

    impl Job {
        pub(super) fn blocks(self, status_only: bool) -> bool {
            self == Self::Active || (self == Self::Stopped && !status_only)
        }
    }

    pub(super) fn refusal(
        status: u32,
        queue_paused: bool,
        status_only: bool,
        port: &str,
        queue: &str,
        jobs: u32,
    ) -> Option<String> {
        let job = classify(status, queue_paused);
        if !job.blocks(status_only) {
            return None;
        }
        if job == Job::Stopped || status & PRINTING != 0 {
            let causes: Vec<_> = CAUSES
                .iter()
                .filter_map(|&(mask, text)| (status & mask != 0).then_some(text))
                .collect();
            if let Some((last, rest)) = causes.split_last() {
                let report = match rest {
                    [] => last.to_string(),
                    [first] => format!("{first} and {last}"),
                    _ => format!("{}, and {last}", rest.join(", ")),
                };
                let guidance = if status & PRINTING != 0 {
                    "Once the problem is corrected, the job will resume or you can cancel it."
                } else {
                    "The job must finish or be cancelled before commands are sent because Windows \
                     resumes it automatically."
                };
                return Some(format!(
                    "A print job on {port} has stopped. Windows reports that {report}. {guidance}"
                ));
            }
        }
        Some(super::busy_message(port, &[(queue, jobs)]))
    }

    pub(super) const RPC_S_SERVER_UNAVAILABLE: i32 = 1722;

    pub(super) fn spooler_stopped(error: Option<i32>, state: Option<u32>) -> bool {
        const SERVICE_STOPPED: u32 = 1;
        error == Some(RPC_S_SERVER_UNAVAILABLE) && state == Some(SERVICE_STOPPED)
    }
}

#[cfg(any(windows, test))]
fn uses_port(ports: &str, usb_port: &str) -> bool {
    ports
        .split(',')
        .any(|p| p.trim().eq_ignore_ascii_case(usb_port))
}

/// Error text for a printer whose queues are busy.
pub fn busy_message(usb_port: &str, busy: &[(&str, u32)]) -> String {
    let list: Vec<String> = busy
        .iter()
        .map(|(name, jobs)| format!("{name} ({jobs} job(s))"))
        .collect();
    format!(
        "{usb_port} is busy: Windows is printing on it through {}. Try again when the jobs are done",
        list.join(", ")
    )
}

/// Check whether a job on the selected port could interfere with the operation.
#[cfg(windows)]
pub fn check_idle(printer: &rongta_usb::UsbPrinter, status_only: bool) -> Result<(), String> {
    let Some(port) = printer.usb_port.as_deref() else {
        return Ok(());
    };
    win::check_port(port, status_only)
}

/// Other hosts have no Windows print queues to check.
#[cfg(not(windows))]
pub fn check_idle(_printer: &rongta_usb::UsbPrinter, _status_only: bool) -> Result<(), String> {
    Ok(())
}

/// (name, comma separated port list, job count) of every local queue.
#[cfg(windows)]
pub use win::local_queues;

#[cfg(windows)]
mod win {
    use super::policy::{refusal, spooler_stopped, RPC_S_SERVER_UNAVAILABLE};
    use std::io;
    use std::ptr::null;

    use windows_sys::Win32::Foundation::{GetLastError, ERROR_INSUFFICIENT_BUFFER};
    use windows_sys::Win32::Graphics::Printing::{
        ClosePrinter, EnumJobsW, EnumPrintersW, OpenPrinterW, JOB_INFO_1W, PRINTER_ENUM_LOCAL,
        PRINTER_HANDLE, PRINTER_INFO_2W, PRINTER_STATUS_PAUSED,
    };
    use windows_sys::Win32::System::Services::{
        CloseServiceHandle, OpenSCManagerW, OpenServiceW, QueryServiceStatus, SC_MANAGER_CONNECT,
        SERVICE_QUERY_STATUS, SERVICE_STATUS,
    };

    /// Upper bound for the enumeration buffer.
    const MAX_BYTES: u32 = 16 * 1024 * 1024;

    /// The string at `ptr`, read only from inside `buf`.
    fn wide_in(buf: &[u64], bytes: usize, ptr: *const u16) -> Option<String> {
        let start = buf.as_ptr() as usize;
        let at = (ptr as usize).checked_sub(start)?;
        if at >= bytes || at % 2 != 0 {
            return None;
        }
        // SAFETY: `buf` holds `bytes` initialized bytes; reading u16 units
        // inside that range only.
        let units =
            unsafe { std::slice::from_raw_parts(buf.as_ptr().cast::<u8>().add(at), bytes - at) };
        let mut wide = Vec::new();
        for pair in units.chunks_exact(2) {
            let unit = u16::from_le_bytes([pair[0], pair[1]]);
            if unit == 0 {
                return String::from_utf16(&wide).ok();
            }
            wide.push(unit);
        }
        None
    }

    fn enumerate<T>(
        mut read: impl FnMut(*mut u8, u32, &mut u32, &mut u32) -> i32,
    ) -> io::Result<(Vec<u64>, usize, usize)> {
        let mut needed = 0;
        let mut returned = 0;
        if read(std::ptr::null_mut(), 0, &mut needed, &mut returned) == 0 {
            // SAFETY: GetLastError reads the calling thread's last error.
            let code = unsafe { GetLastError() };
            if code != ERROR_INSUFFICIENT_BUFFER || needed == 0 {
                return Err(io::Error::from_raw_os_error(code as i32));
            }
        } else if needed == 0 {
            if returned != 0 {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "The spooler reported entries in an empty buffer.",
                ));
            }
            return Ok((Vec::new(), 0, 0));
        }
        if needed > MAX_BYTES {
            return Err(io::Error::new(
                io::ErrorKind::OutOfMemory,
                "The spooler list is too large.",
            ));
        }
        let mut buf = vec![0u64; (needed as usize).div_ceil(8)];
        let size = needed;
        if read(buf.as_mut_ptr().cast(), size, &mut needed, &mut returned) == 0 {
            return Err(io::Error::last_os_error());
        }
        let count = returned as usize;
        let fits = count
            .checked_mul(std::mem::size_of::<T>())
            .is_some_and(|n| n <= needed as usize);
        if needed > size || !fits || std::mem::align_of::<T>() > std::mem::align_of::<u64>() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "The spooler returned a list that does not fit its buffer.",
            ));
        }
        // When the list shrinks, the spooler still packs strings at the end
        // of the supplied buffer, which can extend beyond the new byte count.
        Ok((buf, size as usize, count))
    }

    struct Queue {
        name: String,
        ports: String,
        jobs: u32,
        paused: bool,
    }

    pub fn local_queues() -> io::Result<Vec<(String, String, u32)>> {
        Ok(queues()?
            .into_iter()
            .map(|q| (q.name, q.ports, q.jobs))
            .collect())
    }

    fn queues() -> io::Result<Vec<Queue>> {
        let (buf, bytes, count) = enumerate::<PRINTER_INFO_2W>(|data, size, needed, returned| {
            // SAFETY: The buffer is writable for size bytes or null for the size query.
            unsafe { EnumPrintersW(PRINTER_ENUM_LOCAL, null(), 2, data, size, needed, returned) }
        })?;
        // SAFETY: The aligned buffer holds count level 2 entries checked by enumerate.
        let infos =
            unsafe { std::slice::from_raw_parts(buf.as_ptr().cast::<PRINTER_INFO_2W>(), count) };
        infos
            .iter()
            .map(|info| {
                let unreadable = || {
                    io::Error::new(
                        io::ErrorKind::InvalidData,
                        "The printer entry is unreadable.",
                    )
                };
                let name = wide_in(&buf, bytes, info.pPrinterName)
                    .filter(|name| !name.is_empty())
                    .ok_or_else(unreadable)?;
                let ports = wide_in(&buf, bytes, info.pPortName).ok_or_else(unreadable)?;
                Ok(Queue {
                    name,
                    ports,
                    jobs: info.cJobs,
                    paused: info.Status & PRINTER_STATUS_PAUSED != 0,
                })
            })
            .collect()
    }

    fn job_statuses(queue: &Queue) -> io::Result<Vec<u32>> {
        let name: Vec<u16> = queue.name.encode_utf16().chain([0]).collect();
        let mut handle = PRINTER_HANDLE::default();
        // SAFETY: The name is terminated and the handle output is writable.
        if unsafe { OpenPrinterW(name.as_ptr(), &mut handle, null()) } == 0 {
            return Err(io::Error::last_os_error());
        }
        let result = enumerate::<JOB_INFO_1W>(|data, size, needed, returned| {
            // SAFETY: The printer stays open for both calls. The buffer is
            // writable for size bytes or null for the size query.
            unsafe { EnumJobsW(handle, 0, u32::MAX, 1, data, size, needed, returned) }
        });
        // SAFETY: OpenPrinterW supplied this handle and enumeration has finished.
        unsafe { ClosePrinter(handle) };
        let (buf, _, count) = result?;
        // SAFETY: The aligned buffer holds count level 1 entries checked by enumerate.
        let infos =
            unsafe { std::slice::from_raw_parts(buf.as_ptr().cast::<JOB_INFO_1W>(), count) };
        Ok(infos.iter().map(|info| info.Status).collect())
    }

    fn service_state() -> Option<u32> {
        // SAFETY: Null names select the local service manager and its active database.
        let manager = unsafe { OpenSCManagerW(null(), null(), SC_MANAGER_CONNECT) };
        if manager.is_null() {
            return None;
        }
        // SAFETY: The manager is open and the service name is terminated.
        let service =
            unsafe { OpenServiceW(manager, windows_sys::w!("Spooler"), SERVICE_QUERY_STATUS) };
        // SAFETY: The service handle has its own lifetime.
        unsafe { CloseServiceHandle(manager) };
        if service.is_null() {
            return None;
        }
        let mut status = SERVICE_STATUS::default();
        // SAFETY: The service is open and status is writable for the entire call.
        let ok = unsafe { QueryServiceStatus(service, &mut status) };
        // SAFETY: The query has finished and the handle is still open.
        unsafe { CloseServiceHandle(service) };
        (ok != 0).then_some(status.dwCurrentState)
    }

    pub(super) fn check_port(port: &str, status_only: bool) -> Result<(), String> {
        let queues = match queues() {
            Ok(queues) => queues,
            Err(e) => {
                let code = e.raw_os_error();
                if code == Some(RPC_S_SERVER_UNAVAILABLE) && spooler_stopped(code, service_state())
                {
                    return Ok(());
                }
                return Err(format!("Cannot check the print queues of {port}. {e}"));
            }
        };
        for queue in queues {
            if queue.jobs == 0 || !super::uses_port(&queue.ports, port) {
                continue;
            }
            let statuses = job_statuses(&queue)
                .map_err(|e| format!("Cannot read the print jobs on {port}. {e}"))?;
            for status in statuses {
                if let Some(message) = refusal(
                    status,
                    queue.paused,
                    status_only,
                    port,
                    &queue.name,
                    queue.jobs,
                ) {
                    return Err(message);
                }
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::policy::{classify, spooler_stopped, Job};
    use super::*;

    #[test]
    fn pooled_ports_match_whole_names_without_regard_to_case_or_surrounding_spaces() {
        assert!(uses_port("LPT1:, usb001", "USB001"));
        assert!(!uses_port("LPT1:, usb001", "USB002"));
        assert!(!uses_port("USB0010", "USB001"));
    }

    #[test]
    fn finished_jobs_leave_the_port_free_until_work_resumes() {
        for flag in [0x100, 0x80, 0x1000, 0x2000] {
            assert_eq!(classify(flag, false), Job::Finished);
            for work in [0x10, 0x08, 0x800] {
                assert_eq!(classify(flag | work, false), Job::Active);
            }
        }
        assert!(!Job::Finished.blocks(false));
        assert!(!Job::Finished.blocks(true));
    }

    #[test]
    fn paused_jobs_and_queues_are_safe_unless_printing() {
        assert_eq!(classify(1, false), Job::Paused);
        assert_eq!(classify(0, true), Job::Paused);
        assert_eq!(classify(0x20, true), Job::Paused);
        assert_eq!(classify(0x11, false), Job::Active);
        assert_eq!(classify(0x10, true), Job::Active);
        assert!(!Job::Paused.blocks(false));
        assert!(!Job::Paused.blocks(true));
    }

    #[test]
    fn stopped_jobs_allow_only_status_requests() {
        for flag in [2, 0x20, 0x40, 0x200, 0x400] {
            let job = classify(flag, false);
            assert_eq!(job, Job::Stopped);
            assert!(job.blocks(false));
            assert!(!job.blocks(true));
            assert_eq!(classify(flag | 0x10, false), Job::Active);
        }
    }

    fn message(status: u32, status_only: bool) -> Option<String> {
        policy::refusal(status, false, status_only, "the port", "", 1)
    }

    #[test]
    fn paper_out_during_printing_explains_both_refusals() {
        for status_only in [false, true] {
            assert_eq!(
                message(0x10 | 0x40, status_only).as_deref(),
                Some("A print job on the port has stopped. Windows reports that the printer is out of \
                      paper. Once the problem is corrected, the job will resume or you can cancel it.")
            );
        }
    }

    #[test]
    fn stopped_jobs_report_each_cause_once() {
        for error in [0x02, 0x200, 0x202] {
            let status = 0x40 | 0x20 | 0x400 | error;
            let report =
                "Windows reports that the printer is out of paper, the printer is offline, \
                 user action is needed, and a printer error has occurred.";
            let waiting = message(status, false).unwrap();
            assert!(waiting.contains(report));
            assert!(waiting.contains("must finish or be cancelled before commands are sent"));
            assert_eq!(message(status, true), None);
            assert!(message(status | 0x10, true).unwrap().contains(report));
        }
    }

    #[test]
    fn printing_alone_keeps_the_busy_message() {
        for status_only in [false, true] {
            assert_eq!(
                message(0x10, status_only),
                Some(busy_message("the port", &[("", 1)]))
            );
        }
    }

    #[test]
    fn waiting_printing_and_unknown_states_block_all_access() {
        for status in [0, 0x10, 0x8000, 0x8001, 0x8080, 0x8000_0002] {
            let job = classify(status, false);
            assert_eq!(job, Job::Active);
            assert!(job.blocks(false));
            assert!(job.blocks(true));
        }
    }

    #[test]
    fn only_a_confirmed_stop_explains_an_unavailable_spooler() {
        assert!(spooler_stopped(Some(1722), Some(1)));
        for state in [
            None,
            Some(0),
            Some(2),
            Some(3),
            Some(4),
            Some(5),
            Some(6),
            Some(7),
        ] {
            assert!(!spooler_stopped(Some(1722), state));
        }
        assert!(!spooler_stopped(Some(5), Some(1)));
        assert!(!spooler_stopped(None, Some(1)));
    }

    #[test]
    fn busy_message_names_the_queues() {
        let text = busy_message("USB001", &[("Receipt", 2)]);
        assert!(text.contains("USB001"));
        assert!(text.contains("Receipt (2 job(s))"));
    }
}
