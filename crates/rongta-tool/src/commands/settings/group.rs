//! `settings send-group`: write a group of values into the printer's own
//! configuration.
//!
//! The printer keeps these values and cannot report them back, so a group is
//! only sent after the user has seen the exact bytes and named the group.

use rongta_settings::ConfigGroup;

use super::{visible, Profile};
use crate::ask::consent_by_name;
use crate::cli::{group_name, SendOptions};
use crate::error::{Failure, Outcome};
use crate::json::{object, Json};
use crate::output::{self, note, out, warning};

/// A confirmation on the command line has to name the same group.
pub(super) fn check_confirmation(group: ConfigGroup, confirm: Option<ConfigGroup>) -> Outcome {
    if confirm.is_some_and(|confirm| confirm != group) {
        return Err(Failure::usage(format!(
            "nothing was sent: --confirm has to repeat the name of the group, {}",
            group_name(group)
        )));
    }
    Ok(())
}

pub(super) fn send(
    profile: &mut Profile,
    group: ConfigGroup,
    confirmed: bool,
    options: &SendOptions,
) -> Outcome {
    let app = &profile.device.app;
    let frames = app.settings.group_frames(group)?;
    if options.diverts() {
        return profile.divert(options, &frames.concat());
    }
    let printer = app.require_printer()?.port_name.clone();
    let values: Vec<Json> = group
        .ids()
        .iter()
        .map(|id| object! { "id" => *id, "text" => app.settings.display(id) })
        .collect();

    out!("{} values for {printer}:", group.label());
    for id in group.ids() {
        out!("  {:<28} {}", id, visible(&app.settings.display(id)));
    }
    out!("bytes:");
    for frame in &frames {
        out!("  {}", rongta_app::hex_text(frame));
    }
    out!("The bytes are the ones Rongta's PrinterTool sends.");
    match group.confirmed() {
        Some(confirmed) => out!(
            "{confirmed} Not tested: whether the value stays after the printer is switched off."
        ),
        None => out!("They are not yet confirmed on the RP332."),
    }
    out!(
        "The printer cannot report these values back, so note the old values (self-test page) first."
    );
    warning!("{}", group.warning());
    for hint in app.settings.group_hints(group) {
        warning!("{hint}");
    }
    profile.document();
    output::document(object! {
        "group" => group_name(group),
        "values" => values,
        "bytes" => frames.iter().map(|f| rongta_app::hex_text(f)).collect::<Vec<_>>(),
    });

    if !confirmed {
        consent_by_name(&group_name(group))?;
    }
    profile
        .device
        .run(|app, backend| app.apply_group(backend, group))?;
    note!("The {} values were sent to {printer}.", group.label());
    Ok(())
}
