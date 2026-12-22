//! Do not talk to a printer while Windows is printing on it.
//!
//! Print queues send their jobs through Windows' own USB port monitor
//! (`USB001`, ...). That monitor does not take this project's device lock
//! ([`rongta_usb::DeviceLock`]), and usbprint.sys gives no exclusive
//! access, so the tool and the GUI could otherwise interleave their
//! commands with a running job. Before they open a printer they check
//! that no local queue printing to its USB port has jobs.
//!
//! A job that starts after the check can still interleave with a command
//! already being sent. That window is short and is not closed here.

/// Queues among `queues` (name, comma separated port list, job count)
/// that print to `usb_port` and have at least one job.
pub fn busy_queues<'a>(queues: &'a [(String, String, u32)], usb_port: &str) -> Vec<(&'a str, u32)> {
    queues
        .iter()
        .filter(|(_, ports, jobs)| {
            *jobs > 0
                && ports
                    .split(',')
                    .map(str::trim)
                    .any(|p| p.eq_ignore_ascii_case(usb_port))
        })
        .map(|(name, _, jobs)| (name.as_str(), *jobs))
        .collect()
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

/// Fail when a local queue on the printer's USB port has jobs.
#[cfg(windows)]
pub fn check_idle(printer: &rongta_usb::UsbPrinter) -> Result<(), String> {
    let Some(usb_port) = printer.usb_port.as_deref() else {
        return Ok(());
    };
    let queues = win::local_queues()
        .map_err(|e| format!("cannot check the print queues of {usb_port}: {e}"))?;
    let busy = busy_queues(&queues, usb_port);
    if busy.is_empty() {
        Ok(())
    } else {
        Err(busy_message(usb_port, &busy))
    }
}

/// No Windows print queues to check on other hosts.
#[cfg(not(windows))]
pub fn check_idle(_printer: &rongta_usb::UsbPrinter) -> Result<(), String> {
    Ok(())
}

/// (name, comma separated port list, job count) of every local queue.
#[cfg(windows)]
pub use win::local_queues;

#[cfg(windows)]
mod win {
    use std::io;
    use std::ptr::null;

    use windows_sys::Win32::Foundation::{GetLastError, ERROR_INSUFFICIENT_BUFFER};
    use windows_sys::Win32::Graphics::Printing::{
        EnumPrintersW, PRINTER_ENUM_LOCAL, PRINTER_INFO_2W,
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
        let units = unsafe {
            std::slice::from_raw_parts(buf.as_ptr().cast::<u8>().add(at), bytes - at)
        };
        let wide: Vec<u16> = units
            .chunks_exact(2)
            .map(|c| u16::from_le_bytes([c[0], c[1]]))
            .take_while(|&u| u != 0)
            .collect();
        Some(String::from_utf16_lossy(&wide))
    }

    /// (name, port list, job count) of every local queue.
    pub fn local_queues() -> io::Result<Vec<(String, String, u32)>> {
        let mut needed = 0u32;
        let mut returned = 0u32;
        // SAFETY: size query with a null buffer of size 0.
        let ok = unsafe {
            EnumPrintersW(
                PRINTER_ENUM_LOCAL,
                null(),
                2,
                std::ptr::null_mut(),
                0,
                &mut needed,
                &mut returned,
            )
        };
        if ok == 0 {
            // SAFETY: no preconditions.
            let code = unsafe { GetLastError() };
            if code != ERROR_INSUFFICIENT_BUFFER {
                return Err(io::Error::from_raw_os_error(code as i32));
            }
        }
        if needed == 0 {
            return Ok(Vec::new());
        }
        if needed > MAX_BYTES {
            return Err(io::Error::new(io::ErrorKind::OutOfMemory, "printer list too large"));
        }
        let mut buf = vec![0u64; (needed as usize).div_ceil(8)];
        let size = needed;
        // SAFETY: `buf` is writable for `size` bytes and 8-byte aligned.
        let ok = unsafe {
            EnumPrintersW(
                PRINTER_ENUM_LOCAL,
                null(),
                2,
                buf.as_mut_ptr().cast(),
                size,
                &mut needed,
                &mut returned,
            )
        };
        if ok == 0 {
            return Err(io::Error::last_os_error());
        }
        let bytes = size as usize;
        let count = returned as usize;
        let fits = count
            .checked_mul(std::mem::size_of::<PRINTER_INFO_2W>())
            .is_some_and(|n| n <= bytes);
        // Fail closed: a list that cannot be read must never look empty,
        // or the caller would treat a busy printer as idle.
        if !fits {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "the spooler returned a printer list that does not fit its size",
            ));
        }
        // SAFETY: level 2 wrote `count` PRINTER_INFO_2W at the start of the
        // 8-byte aligned buffer, checked to fit above.
        let infos = unsafe {
            std::slice::from_raw_parts(buf.as_ptr().cast::<PRINTER_INFO_2W>(), count)
        };
        // An entry whose port list cannot be read is an error too.
        infos
            .iter()
            .map(|info| {
                let unreadable =
                    || io::Error::new(io::ErrorKind::InvalidData, "unreadable printer entry");
                let name = wide_in(&buf, bytes, info.pPrinterName).unwrap_or_default();
                let ports = wide_in(&buf, bytes, info.pPortName).ok_or_else(unreadable)?;
                Ok((name, ports, info.cJobs))
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn q(name: &str, ports: &str, jobs: u32) -> (String, String, u32) {
        (name.to_string(), ports.to_string(), jobs)
    }

    #[test]
    fn only_queues_with_jobs_on_the_port_are_busy() {
        let queues = [
            q("Receipt", "USB001", 2),
            q("Idle", "USB001", 0),
            q("Other", "USB003", 5),
            q("Pool", "LPT1:, usb001", 1),
        ];
        assert_eq!(
            busy_queues(&queues, "USB001"),
            vec![("Receipt", 2), ("Pool", 1)]
        );
        assert!(busy_queues(&queues, "USB002").is_empty());
    }

    #[test]
    fn busy_message_names_the_queues() {
        let text = busy_message("USB001", &[("Receipt", 2)]);
        assert!(text.contains("USB001"));
        assert!(text.contains("Receipt (2 job(s))"));
    }
}
