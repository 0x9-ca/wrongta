//! Simulated printers for `--demo`.

use std::time::Duration;

use rongta_app::{Backend, Connection};
use rongta_usb::{Ieee1284Id, UsbPrinter};

pub(super) struct DemoBackend {
    pub(super) printers: Vec<UsbPrinter>,
}

impl DemoBackend {
    pub(super) fn new() -> Self {
        let make = |serial: &str, port: u8, model: &str, vid: u16, pid: u16| {
            let path = format!(
                r"\\?\usb#vid_{vid:04x}&pid_{pid:04x}#5&2a5d1e1&0&{port}#{{28d78fad-5a12-11d1-ae5b-0000f803a8c2}}"
            );
            let instance = format!(r"USB\VID_{vid:04X}&PID_{pid:04X}\5&2a5d1e1&0&{port}");
            let id1284 =
                Ieee1284Id::parse(&format!("MFG:Rongta;MDL:{model};CMD:ESC/POS;SN:{serial};"));
            UsbPrinter::new(path, instance, vid, pid, Some(&id1284))
        };
        let mut printers = vec![
            make("DEMO0001", 1, "RP80", 0x0dd4, 0x0285),
            // Two clones with the same serial number.
            make("CLONE", 2, "RP80", 0x0dd4, 0x0285),
            make("CLONE", 3, "RP58", 0x0fe6, 0x811e),
        ];
        // What rongta_usb::enumerate() does for shared serials.
        for printer in printers.iter_mut().skip(1) {
            printer.serial_conflict = true;
            printer.id = printer.instance_id();
            printer.port_name = printer.id.port_name();
        }
        DemoBackend { printers }
    }
}

impl Backend for DemoBackend {
    fn printers(&mut self) -> Result<Vec<UsbPrinter>, String> {
        Ok(self.printers.clone())
    }
    fn open(&mut self, printer: &UsbPrinter) -> Result<Box<dyn Connection>, String> {
        #[cfg(test)]
        if FAIL_DEMO_OPEN.replace(false) {
            return Err("The simulated printer could not be opened.".into());
        }
        Ok(Box::new(DemoConnection {
            path: printer.path.clone(),
        }))
    }
}

#[cfg(test)]
thread_local! {
    pub(super) static FAIL_DEMO_OPEN: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    pub(super) static FAIL_DEMO_WRITE: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    pub(super) static DEMO_WRITES: std::cell::RefCell<Vec<Vec<u8>>> = const { std::cell::RefCell::new(Vec::new()) };
}

struct DemoConnection {
    path: String,
}

impl Connection for DemoConnection {
    fn write_all(&mut self, _data: &[u8]) -> Result<(), String> {
        #[cfg(test)]
        if FAIL_DEMO_WRITE.replace(false) {
            return Err("The simulated write failed.".into());
        }
        #[cfg(test)]
        DEMO_WRITES.with_borrow_mut(|writes| writes.push(_data.to_vec()));
        Ok(())
    }
    fn query(&mut self, data: &[u8], _timeout: Duration) -> Result<Vec<u8>, String> {
        // Valid DLE EOT answers (fixed bits 0x12): online, no errors,
        // paper near end.
        let request = data.last().copied().unwrap_or(0);
        Ok(vec![match request {
            4 => 0x1E,
            _ => 0x12,
        }])
    }
    fn device_path(&self) -> &str {
        &self.path
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rongta_escpos::is_status_byte;

    #[test]
    fn demo_status_answers_are_valid() {
        let mut conn = DemoConnection {
            path: String::new(),
        };
        for request in 1..=4u8 {
            let answer = conn.query(&[0x10, 0x04, request], Duration::ZERO).unwrap();
            assert_eq!(answer.len(), 1);
            assert!(is_status_byte(answer[0]), "request {request}");
        }
    }
}
