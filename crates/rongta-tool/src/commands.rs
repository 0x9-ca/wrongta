//! The commands, one module per group.

mod actions;
mod device;
mod driver;
mod emulate;
mod gui;
mod health;
mod identify;
mod inspect;
mod install;
mod jobs;
mod layout;
mod logos;
mod print;
mod printers;
mod queue_settings;
mod settings;
mod sheets;
mod uninstall;
mod usb_ids;

use crate::cli::{Cli, Command, PortsAction};
use crate::error::{Failure, Outcome};
use crate::output;
use crate::target::Target;

/// Largest file with printer data that is read. The longest receipt that this
/// program makes is as large.
const MAX_DATA: u64 = 16 << 20;

/// Run the command, which the user typed as `name`. The result is the exit
/// status.
pub(crate) fn run(cli: &Cli, name: &str) -> Outcome<u8> {
    if let Command::Check(args) = &cli.command {
        return health::check(cli, name, args);
    }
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
        Command::Print(args) => print::print(cli, target, args),
        Command::Examples { folder } => print::examples(folder),
        Command::Text(args) => layout::text(cli, target, args),
        Command::Barcode(args) => layout::barcode(cli, target, args),
        Command::Qr(args) => layout::qr(cli, target, args),
        Command::Pdf417(args) => layout::pdf417(cli, target, args),
        Command::Image(args) => layout::image(cli, target, args),
        Command::Test(args) => sheets::test(cli, target, args),
        Command::NameSlip(args) => sheets::name_slip(cli, target, args),
        Command::Init(options) => actions::init(cli, target, options),
        Command::Cut(args) => actions::cut(cli, target, args),
        Command::Feed(args) => actions::feed(cli, target, args),
        Command::Drawer(args) => actions::drawer(cli, target, args),
        Command::Beep(args) => actions::beep(cli, target, args),
        Command::Send(args) => actions::send(cli, target, args),
        Command::Query(args) => device::query(cli, target, args),
        Command::Logos { action } => logos::logos(cli, target, action),
        Command::Decode(source) => inspect::decode(source),
        Command::Render(args) => inspect::render(args),
        Command::Emulate(args) => emulate::emulate(args),
        Command::Monitor { action } => uninstall::monitor(action),
        Command::Gui { demo } => gui::launch(target, *demo),
        Command::Install(args) => install::install(args),
        Command::UsbIds { action } => usb_ids::usb_ids(action.as_ref()),
        Command::Identify { choice, yes } => identify::identify(choice, *yes),
        Command::SerialFlag { action } => usb_ids::serial_flag(action),
        Command::Uninstall { monitor, yes } => uninstall::uninstall(*monitor, *yes),
        Command::Queues => queue_settings::queues(),
        Command::QueueSettings(args) => queue_settings::queue_settings(args),
        Command::Backup(args) => settings::backup(cli, target, args),
        Command::Restore(args) => settings::restore(cli, target, args),
        Command::Jobs { action } => jobs::jobs(action.as_ref()),
        Command::Check(_) => unreachable!("run() handles it, because its exit status differs"),
        Command::Doctor => health::doctor(cli, target),
        Command::SupportReport { output } => health::support_report(cli, target, output.as_deref()),
        Command::Completions { shell } => completions(*shell),
        Command::Settings(args) => settings::settings(cli, target, args),
        Command::Driver { action } => driver::driver_command(action),
    }
}

fn completions(shell: clap_complete::Shell) -> Outcome {
    if output::json() {
        return Err(Failure::usage("--json cannot be used here: the output is a script"));
    }
    let mut command = <Cli as clap::CommandFactory>::command();
    // Written at the end, because clap_complete panics on a closed pipe.
    let mut script = Vec::new();
    clap_complete::generate(shell, &mut command, "wrongta-tool", &mut script);
    output::raw(&script);
    Ok(())
}
