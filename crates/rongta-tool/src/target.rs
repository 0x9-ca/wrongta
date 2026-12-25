//! The printer a command acts on, ready to use.

use rongta_app::{default_settings_dir, App, UsbBackend};
use rongta_usb::{enumerate, UsbPrinter};

use crate::cli::Cli;
use crate::select::select_index;

pub(crate) fn enumerate_printers() -> Result<Vec<UsbPrinter>, String> {
    enumerate().map_err(|e| format!("cannot enumerate printers: {e}"))
}

/// The printer selected with `--port`/`--id` (or the only one connected).
pub(crate) fn select(cli: &Cli) -> Result<UsbPrinter, String> {
    let mut printers = enumerate_printers()?;
    let index = select_index(&printers, cli.selector()?)?;
    Ok(printers.swap_remove(index))
}

/// An [`App`] with the selected printer, for one device operation.
pub(crate) fn device_app(cli: &Cli) -> Result<(App, UsbBackend), String> {
    let printers = enumerate_printers()?;
    let index = select_index(&printers, cli.selector()?)?;
    let mut app = App::new(default_settings_dir());
    app.timeout = cli.timeout();
    app.printers = printers;
    // Set directly: the per-port settings are not needed here.
    app.selected = Some(index);
    Ok((app, UsbBackend))
}

/// Send `data` to the selected printer.
pub(crate) fn send(cli: &Cli, data: &[u8]) -> Result<(), String> {
    let (mut app, mut backend) = device_app(cli)?;
    app.write(&mut backend, data)
}
