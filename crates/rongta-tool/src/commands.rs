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

pub(crate) fn run(cli: &Cli) -> Result<(), String> {
    match &cli.command {
        Command::List => printers::list(),
        Command::Info => printers::info(cli),
        Command::Id => printers::id(cli),
        Command::Ports { action } => match action {
            None | Some(PortsAction::List) => printers::ports_command(),
        },
        Command::Status => device::status(cli),
        Command::Test => device::test(cli),
        Command::Init => device::init(cli),
        Command::Cut { feed, mode } => device::cut(cli, *feed, (*mode).into()),
        Command::Send { hex, text } => device::send_data(cli, hex.as_deref(), text.as_deref()),
        Command::Monitor { action } => uninstall::monitor_command(action),
        Command::Gui { demo } => gui::launch_gui(*demo),
        Command::Install {
            include_id,
            ui_plugin,
            check_only,
        } => {
            let options = install::driver_add_options(*ui_plugin);
            if *check_only {
                install::check_only_command(include_id, options)
            } else {
                install::install_command(include_id, options)
            }
        }
        Command::UsbIds { action } => usb_ids::usb_ids_command(action.as_ref()),
        Command::Identify { queue } => identify::identify_command(queue),
        Command::SerialFlag { action } => usb_ids::serial_flag_command(action),
        Command::Uninstall { monitor } => uninstall::uninstall_command(*monitor),
        Command::Queues => queue_settings::queues_command(),
        Command::QueueSettings {
            queue,
            set,
            all_users,
        } => queue_settings::queue_settings_command(queue, set, *all_users),
        Command::Settings { action } => settings::settings_command(cli, action),
        Command::Driver { action } => driver::driver_command(action),
    }
}
