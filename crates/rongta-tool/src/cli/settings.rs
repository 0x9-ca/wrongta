//! Options of `settings`, `backup` and `restore`.

use clap::{Args, Subcommand};
use rongta_settings::ConfigGroup;

use super::queues::PrinterQueue;
use super::SendOptions;
use crate::target::Accepts;

#[derive(Args)]
pub(crate) struct SettingsArgs {
    /// Use the default profile, also when a printer is connected.
    #[arg(long = "default", id = "default_profile", global = true)]
    pub(crate) default_profile: bool,
    #[command(subcommand)]
    pub(crate) action: SettingsAction,
}

#[derive(Subcommand)]
pub(crate) enum SettingsAction {
    /// Show every setting and its current value, and the file they are in.
    List,
    /// Print the value of one setting in the form that `set` takes.
    Get {
        /// Setting name, e.g. "paper_width" (see `settings describe`).
        #[arg(value_name = "ID")]
        setting: String,
        /// Allow a secret setting (the Wi-Fi key).
        #[arg(long)]
        with_secrets: bool,
    },
    /// Explain a setting: what it does, which values it accepts, and what
    /// sends it to the printer. Without a name, all of them.
    Describe {
        /// Setting name, e.g. "paper_width".
        #[arg(value_name = "ID")]
        setting: Option<String>,
    },
    /// Save settings, or send a mode that the queue keeps once (--apply).
    ///
    /// Several settings are saved together: when one value is wrong, nothing
    /// is changed.
    Set {
        /// Setting names, each followed by its new value: a whole number
        /// without a unit ("12"), on/off/true/false/yes/no/1/0 for switches,
        /// or the number or name of a choice. `settings describe ID` lists
        /// what a setting accepts.
        #[arg(
            value_names = ["ID", "VALUE"],
            num_args = 2..,
            required = true,
            allow_negative_numbers = true
        )]
        pairs: Vec<String>,
        /// Also send the profile's mode settings to the printer. A mode that
        /// belongs to the queue is sent too, without saving it. Only modes
        /// with an ESC/POS command support this option. With --output or
        /// --dry-run nothing is saved either.
        #[arg(long)]
        apply: bool,
        #[command(flatten)]
        options: SendOptions,
    },
    /// Send the profile's mode settings to the printer. They last until the
    /// next job or until the printer is switched off.
    ///
    /// Saved settings belong to a printer. With --output or --dry-run the
    /// connected printers are still listed to find them, unless --default is
    /// given.
    Apply(SendOptions),
    /// Send one group of values into the printer's own configuration.
    ///
    /// Shows the values, the exact bytes and a warning first, and then asks
    /// for the name of the group. The printer keeps the values and cannot
    /// report them back. Not available for network printers.
    SendGroup {
        /// black-mark, paper-save, print-width-mode, ethernet-address,
        /// ethernet-mac-address or sound-and-light-alarm.
        #[arg(value_parser = parse_group)]
        group: ConfigGroup,
        /// Confirm without a question, for scripts: repeat the name of the
        /// group.
        #[arg(long, value_name = "GROUP", value_parser = parse_group)]
        confirm: Option<ConfigGroup>,
        #[command(flatten)]
        options: SendOptions,
    },
    /// Show what differs from the built-in defaults, from a file, or from
    /// the settings of another printer.
    Diff {
        /// Settings file or backup to compare with. Settings it does not
        /// have are not compared.
        #[arg(long, conflicts_with = "printer")]
        file: Option<String>,
        /// Identity of the other printer, as `list` shows it. It has to be
        /// connected or to have saved settings.
        #[arg(long, value_name = "IDENTITY")]
        printer: Option<String>,
    },
    /// Check a settings file or a backup without using it. The exit status
    /// is 1 when a line cannot be used.
    Validate {
        /// File to check.
        file: String,
    },
    /// Take the values of a settings file into the profile.
    ///
    /// Settings that the file does not have keep their value. A file with a
    /// line that cannot be used changes nothing. Settings that Windows keeps
    /// in the print queue are skipped and reported.
    Import {
        /// File to read (as written by `settings export`).
        #[arg(long)]
        file: String,
    },
    /// Write the settings to a file, without the Wi-Fi key unless
    /// --with-secrets is given.
    Export {
        /// File to write (overwritten), or "-" for stdout.
        #[arg(long)]
        file: String,
        /// Include the Wi-Fi key in plain text.
        #[arg(long)]
        with_secrets: bool,
    },
    /// Copy the settings to another printer's file on this PC. That printer
    /// keeps its own network addresses, and nothing is sent to it.
    Copy {
        /// Identity of the other printer, as `list` shows it. It has to be
        /// connected or to have saved settings.
        #[arg(long, value_name = "IDENTITY")]
        to: String,
    },
    /// Store the settings for the selected printer (or the default profile),
    /// so that it has a file of its own.
    Save,
    /// Like `list`, but only for a connected printer.
    Load,
    /// Restore and store the defaults for the selected printer (or the
    /// default profile).
    Reset,
}

impl SettingsAction {
    pub(super) fn accepts(&self) -> Accepts {
        match self {
            // They only read a table or a file.
            SettingsAction::Describe { .. } | SettingsAction::Validate { .. } => Accepts::NONE,
            // The printer's own configuration is never written over the
            // network, where a wrong address could not be repaired.
            SettingsAction::SendGroup { .. } => Accepts::PRINTER,
            SettingsAction::List
            | SettingsAction::Get { .. }
            | SettingsAction::Set { .. }
            | SettingsAction::Apply(_)
            | SettingsAction::Diff { .. }
            | SettingsAction::Import { .. }
            | SettingsAction::Export { .. }
            | SettingsAction::Copy { .. }
            | SettingsAction::Save
            | SettingsAction::Load
            | SettingsAction::Reset => Accepts::ANSWERS,
        }
    }
}

/// The name of a configuration group on the command line, e.g. `black-mark`.
pub(crate) fn group_name(group: ConfigGroup) -> String {
    group.label().to_lowercase().replace(' ', "-")
}

fn parse_group(name: &str) -> Result<ConfigGroup, String> {
    ConfigGroup::ALL
        .into_iter()
        .find(|group| group_name(*group) == name)
        .ok_or_else(|| {
            format!(
                "choose one of {}",
                ConfigGroup::ALL.map(group_name).join(", ")
            )
        })
}

#[derive(Args)]
pub(crate) struct BackupArgs {
    /// File to write (overwritten), or `-` for stdout.
    pub(crate) file: String,
    /// Also write the Wi-Fi key, in plain text. Everybody who can read the
    /// file can then use the network.
    #[arg(long)]
    pub(crate) with_secrets: bool,
    #[command(flatten)]
    pub(crate) queue: PrinterQueue,
    /// The queue's default for every user instead of your own settings.
    #[arg(long)]
    pub(crate) all_users: bool,
}

#[derive(Args)]
pub(crate) struct RestoreArgs {
    /// A file that `backup` or `queue-settings --export` made.
    pub(crate) file: String,
    /// Show what would change, and change nothing.
    #[arg(long)]
    pub(crate) dry_run: bool,
    /// Restore without asking first.
    #[arg(long)]
    pub(crate) yes: bool,
    /// Also take the network addresses (IP, mask, gateway, MAC) from the
    /// backup of another printer. Right when this printer replaces that one,
    /// because two printers with the same address disturb each other.
    #[arg(long)]
    pub(crate) with_addresses: bool,
    #[command(flatten)]
    pub(crate) queue: PrinterQueue,
    /// Change the queue's default for every user instead of your own
    /// settings (run elevated). The cash drawer and the panel buttons can
    /// only be restored this way.
    #[arg(long)]
    pub(crate) all_users: bool,
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cli::{parse, Cli, Command};

    #[test]
    fn a_group_is_sent_and_confirmed_by_name() {
        let group = |args: &[&str]| match parse(&[&["settings", "send-group"], args].concat()) {
            Ok(Cli {
                command:
                    Command::Settings(SettingsArgs {
                        action: SettingsAction::SendGroup { group, confirm, .. },
                        ..
                    }),
                ..
            }) => Some((group, confirm)),
            _ => None,
        };
        let help = <Cli as clap::CommandFactory>::command()
            .find_subcommand_mut("settings")
            .and_then(|c| c.find_subcommand_mut("send-group"))
            .map(|c| c.render_long_help().to_string())
            .unwrap();
        for wanted in ConfigGroup::ALL {
            let name = group_name(wanted);
            assert!(
                name.bytes().all(|b| b.is_ascii_lowercase() || b == b'-'),
                "{name}"
            );
            assert!(help.contains(&name), "{name}");
            assert_eq!(group(&[&name]), Some((wanted, None)));
            assert_eq!(
                group(&[&name, "--confirm", &name]),
                Some((wanted, Some(wanted)))
            );
        }
        assert_eq!(group(&["black mark"]), None);
        assert_eq!(group(&["black-mark", "--confirm", "yes"]), None);
        assert_eq!(group(&["black-mark", "--confirm", ""]), None);
    }
}
