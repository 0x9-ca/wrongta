//! `backup` and `restore`: everything Wrongta knows about a printer in one
//! file, that is its settings profile and the settings of its print queue.

use rongta_app::backup::{changed_groups, Addresses, Bundle, QueueBackup, QueuePlan};
use rongta_app::jobs::{self, Queue};
use rongta_app::queue::Scope;

use super::files::{left_out_secrets, read_backup};
use super::{changes_json, print_changes, OtherName, Profile, Whose};
use crate::ask::consent;
use crate::cli::{group_name, BackupArgs, Cli, PrinterQueue, RestoreArgs};
use crate::commands::queue_settings::{
    apply_plan, plan_json, print_plan, read_plan, scope, QueueResult,
};
use crate::error::{admin_hint, Failure, Outcome};
use crate::files;
use crate::json::object;
use crate::output::{self, note, out, warning};
use crate::queues::{find_queue, rongta_queues};
use crate::target::Target;

/// Save the setup of a printer to a file.
pub(crate) fn backup(cli: &Cli, target: &Target, args: &BackupArgs) -> Outcome {
    files::check(&args.file)?;
    let profile = Profile::load(cli, target, Whose::Printer)?;
    if let Some(other) = OtherName::find(&profile.device.app) {
        // The file would hold defaults and look complete.
        return Err(format!(
            "nothing was saved: {}. If they are not, run `wrongta-tool settings save {}` first, \
             which saves the default values for this printer",
            other.notice, other.printer
        )
        .into());
    }
    let mut bundle = Bundle::from_app(&profile.device.app);
    if let Some(queue) = printer_queue(&profile, target, &args.queue)? {
        // Without them the file would be incomplete, and nobody would see it
        // before the day it is needed.
        bundle.queue = Some(
            QueueBackup::read(&queue, scope(args.all_users)).map_err(|e| {
                format!(
                "nothing was saved: the settings of the print queue {:?} could not be read: {e}. \
                 --no-queue saves the settings of the printer alone",
                queue.name
            )
            })?,
        );
    } else if !args.queue.no_queue {
        warning!("{}", no_queue_text(target));
    }
    let text = bundle.to_text(args.with_secrets);
    files::write_to(&args.file, text.as_bytes(), args.with_secrets)?;
    let left_out = left_out_secrets(&profile.device.app.settings, args.with_secrets);
    profile.document();
    output::document(object! {
        "file" => &args.file,
        "queue" => bundle.queue.as_ref().map(|q| &q.name),
        "left_out" => left_out,
    });
    Ok(())
}

fn no_queue_text(target: &Target) -> &'static str {
    match target {
        Target::Usb(_) => {
            "no Rongta print queue is on the port of this printer, so the backup has no queue settings"
        }
        Target::Simulated(..) => {
            "a simulated printer has no print queue, so the backup has no queue settings"
        }
        Target::Host(_) | Target::Queue(_) => {
            "the backup has no queue settings: name the print queue of a network printer with \
             --print-queue"
        }
    }
}

/// The print queue that belongs to the printer. `None` when it has none.
fn printer_queue(
    profile: &Profile,
    target: &Target,
    choice: &PrinterQueue,
) -> Outcome<Option<Queue>> {
    if choice.no_queue {
        return Ok(None);
    }
    let name = if let Some(name) = &choice.print_queue {
        if target.is_simulated() {
            return Err(Failure::usage(
                "--print-queue cannot be used with --simulate, which leaves the queues of this PC \
                 alone. Nothing was done",
            ));
        }
        find_queue(&rongta_queues()?, name)?.name.clone()
    } else {
        let queues = target.queues()?;
        let printer = profile.device.app.require_printer()?;
        let Some(port) = printer.usb_port.as_deref() else {
            return Ok(None);
        };
        let ours: Vec<&str> = queues
            .iter()
            .filter(|q| q.rongta && q.uses_port(port))
            .map(|q| q.name.as_str())
            .collect();
        match ours[..] {
            [] => return Ok(None),
            [name] => name.to_string(),
            _ => {
                let names: Vec<String> = ours.iter().map(|name| format!("{name:?}")).collect();
                return Err(Failure::usage(format!(
                    "nothing was done: this printer has {} print queues. Choose one with \
                     --print-queue: {}",
                    ours.len(),
                    names.join(", ")
                )));
            }
        }
    };
    let queue = jobs::queues()?.into_iter().find(|q| q.name == name);
    Ok(Some(queue.ok_or_else(|| {
        format!("the print queue {name:?} was removed at this moment")
    })?))
}

/// Bring a printer's profile and print queue to the state in a file. The
/// printer itself is not changed.
pub(crate) fn restore(cli: &Cli, target: &Target, args: &RestoreArgs) -> Outcome {
    let bundle = read_backup(&args.file)?;
    let mut profile = Profile::open(cli, target, Whose::Printer)?;
    let printer = profile.device.app.require_printer()?.clone();
    let queue = match &bundle.queue {
        Some(saved) if !args.queue.no_queue => {
            match printer_queue(&profile, target, &args.queue)? {
                Some(queue) => Some((saved, queue)),
                // Scripts can be tried with a complete backup.
                None if target.is_simulated() => {
                    note!(
                        "a simulated printer has no print queue: the queue settings are left out"
                    );
                    None
                }
                None => {
                    return Err(
                        "nothing was changed: the backup has settings for a print queue, and no \
                            Rongta print queue of this printer was found. Run `wrongta-tool \
                            install` first, or name the queue with --print-queue. --no-queue \
                            restores the settings of the printer alone"
                            .into(),
                    );
                }
            }
        }
        _ => None,
    };
    let scope = scope(args.all_users);
    let queue = queue
        .map(|(saved, queue)| read_plan(&queue.name, saved, scope).map(|plan| (queue.name, plan)))
        .transpose()
        .map_err(|e| format!("nothing was changed: {e}"))?;

    let same_printer = bundle.printer == printer.port_name;
    let from = if bundle.printer.is_empty() {
        "an unnamed printer"
    } else {
        &bundle.printer
    };
    out!("backup of {from} -> {}", printer.port_name);
    if let Some(model) = bundle.other_model(&printer) {
        warning!(
            "the backup is from the model {}, and this printer is the model {model}. Check the \
             paper width",
            bundle.model
        );
    }
    let addresses = if same_printer || args.with_addresses {
        Addresses::Restore
    } else {
        Addresses::Keep
    };
    let before = profile.device.app.settings.clone();
    let keeps_addresses = addresses == Addresses::Keep
        && bundle.merged_into(&before, Addresses::Restore)
            != bundle.merged_into(&before, Addresses::Keep);
    let changes = bundle.load_into(profile.app(), addresses);
    if bundle.has_profile() {
        out!("settings of the printer:");
        print_changes(&changes);
    }
    if keeps_addresses {
        note!(
            "the printer keeps its own network addresses, because two printers must not have the \
             same. Add --with-addresses when it replaces the other printer"
        );
    }
    if let Some((name, plan)) = &queue {
        out!("settings of the print queue {name:?}:");
        print_plan(plan);
        if scope == Scope::CurrentUser && bundle.queue.as_ref().is_some_and(|q| q.scope != scope) {
            note!(
                "the backup has the queue's default for every user. Without --all-users it becomes \
                 your own settings only"
            );
        }
    }
    // The printer keeps these values itself, so the file alone changes
    // nothing for them.
    let groups: Vec<String> = changed_groups(&changes).map(group_name).collect();
    let nothing = changes.is_empty() && queue.as_ref().is_none_or(|(_, plan)| plan.is_empty());
    output::document(object! {
        "file" => &args.file,
        "backup_of" => &bundle.printer,
        "same_printer" => same_printer,
        "keeps_own_addresses" => keeps_addresses,
        "changes" => changes_json(&changes),
        "queue" => queue.as_ref().map(|(name, plan)| plan_json(name, plan)),
        "send_groups" => groups.clone(),
        "dry_run" => args.dry_run,
    });
    if args.dry_run {
        profile.document();
        note!("nothing was changed (--dry-run)");
        return Ok(());
    }
    if !nothing {
        consent("Restore these settings? [y/N] ", args.yes)?;
    }

    // Every part is tried, and an error in one does not hide the other.
    let restored = queue.as_ref().map_or(Ok(()), |(name, plan)| apply_queue(name, plan));
    let changed_queue = queue.filter(|(_, plan)| !plan.is_empty()).map(|(name, _)| name);
    if let (Ok(()), Some(name)) = (&restored, &changed_queue) {
        note!("restored the settings of the print queue {name:?}");
    }
    if changes.is_empty() {
        profile.document();
    } else {
        profile
            .save()
            .map_err(|failure| not_saved(failure, &restored, changed_queue.as_deref()))?;
    }
    if !groups.is_empty() && matches!(target, Target::Host(_)) {
        note!(
            "The printer itself was not changed. It keeps the values of these groups, which cannot \
             be sent over the network: {}. Connect it by USB once to send them",
            groups.join(", ")
        );
    } else if !groups.is_empty() {
        note!("The printer itself was not changed. To write the values that it keeps, run:");
        for group in &groups {
            note!("  wrongta-tool settings send-group {group}");
        }
    }
    restored
}

/// `failure`, because of which the settings of the printer were not saved,
/// together with what became of the print queue before that.
fn not_saved(failure: Failure, restored: &Outcome, changed_queue: Option<&str>) -> Failure {
    match (restored, changed_queue) {
        (Err(e), _) => failure.with_hint(&e.message),
        (Ok(()), Some(name)) => failure.with_hint(&format!(
            "The print queue {name:?} already has the settings of the backup. Only the settings \
             of the printer were not saved. Run the command again when the problem is solved"
        )),
        (Ok(()), None) => failure,
    }
}

fn apply_queue(name: &str, plan: &QueuePlan) -> Outcome {
    apply_plan(name, plan, &mut QueueResult::default()).map_err(|e| {
        let failure = format!("the print queue {name:?} was not restored completely: {e}").into();
        if plan.scope == Scope::AllUsers {
            admin_hint(failure)
        } else {
            failure
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_failed_save_does_not_hide_what_became_of_the_queue() {
        let message = |restored: Outcome, queue| {
            let failure = "cannot write till.ini: the disk is full".into();
            not_saved(failure, &restored, queue).message
        };
        let alone = message(Ok(()), None);
        assert_eq!(alone, "cannot write till.ini: the disk is full");
        let changed = message(Ok(()), Some("Till 1"));
        assert!(changed.starts_with(&alone), "{changed}");
        assert!(changed.contains("\"Till 1\" already has the settings"), "{changed}");
        let both = message(Err("the queue is gone".into()), Some("Till 1"));
        assert_eq!(both, format!("{alone}\nthe queue is gone"));
    }
}
