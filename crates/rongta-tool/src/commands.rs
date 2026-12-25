//! The commands, one module per group.

mod device;
mod driver;
mod gui;
mod identify;
mod install;
mod printers;
mod queue_settings;
mod settings;
mod uninstall;
mod usb_ids;

use crate::cli::{Cli, Command, PortsAction};
use crate::error::Outcome;
use crate::target::Target;

/// Run the command, which the user typed as `name`. The result is the exit
/// status.
pub(crate) fn run(cli: &Cli, name: &str) -> Outcome<u8> {
    let target = Target::from_cli(cli, name, cli.command.accepts())?;
    dispatch(cli, &target).map(|()| 0)
}

fn dispatch(cli: &Cli, target: &Target) -> Outcome {
    match &cli.command {
        Command::List => printers::list(target),
        Command::Info => printers::info(target),
        Command::Id => printers::id(target),
        Command::Ports { action } => match action {
            None | Some(PortsAction::List) => printers::ports(target),
        },
        Command::Status => device::status(cli, target),
        Command::Test => device::test(cli, target),
        Command::Init => device::init(cli, target),
        Command::Cut { feed, mode } => device::cut(cli, target, *feed, (*mode).into()),
        Command::Send { hex, text, yes } => {
            device::send_raw(cli, target, hex.as_deref(), text.as_deref(), *yes)
        }
        Command::Monitor { action } => uninstall::monitor(action),
        Command::Gui { demo } => gui::launch(target, *demo),
        Command::Install(args) => install::install(args),
        Command::UsbIds { action } => usb_ids::usb_ids(action.as_ref()),
        Command::Identify { choice, yes } => identify::identify(choice, *yes),
        Command::SerialFlag { action } => usb_ids::serial_flag(action),
        Command::Uninstall { monitor, yes } => uninstall::uninstall(*monitor, *yes),
        Command::Queues => queue_settings::queues(),
        Command::QueueSettings(args) => queue_settings::queue_settings(args),
        Command::Settings(args) => settings::settings(cli, target, args),
        Command::Driver { action } => driver::driver_command(action),
    }
}
