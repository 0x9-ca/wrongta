//! `logos`: the pictures in the memory of the printer.
//!
//! The printer cannot list them, so a copy of every upload is kept beside the
//! settings, in the place that `wrongta-gui` uses too.

use std::fs;
use std::io::ErrorKind;
use std::path::Path;

use rongta_app::{default_settings_dir, App, Backend, StoredLogoError};
use rongta_image::stored_logos::{self, Entry, LogoList};
use rongta_image::RasterWarning;
use rongta_usb::UsbPrinter;

use super::layout::image_options;
use crate::ask::consent;
use crate::cli::{Cli, LogosAction, SendOptions, UploadArgs};
use crate::delivery::{deliver, divert, record};
use crate::error::{Failure, Kind, Outcome};
use crate::files;
use crate::json::{object, Json};
use crate::output::{self, detail, note, out, warning};
use crate::target::Target;

pub(crate) fn logos(cli: &Cli, target: &Target, action: &LogosAction) -> Outcome {
    match action {
        LogosAction::Print { slot, options } => print(cli, target, *slot, options),
        LogosAction::Show => show(target),
        LogosAction::Export { folder } => export(target, folder),
        LogosAction::Upload(args) => upload(cli, target, args),
        LogosAction::Clear { yes, options } => clear(cli, target, *yes, options),
    }
}

/// The copies are created, renamed and deleted in the user's profile. With
/// administrator rights, a program that runs without them could redirect that
/// folder and have other files changed. A change of the logos without their
/// copies would leave an outdated list, so all of it is refused then.
fn check_rights() -> Outcome {
    #[cfg(windows)]
    let unsafe_here = rongta_app::elevate::shares_profile_with_unelevated().unwrap_or(true);
    #[cfg(not(windows))]
    let unsafe_here = false;
    if unsafe_here {
        return Err(
            "nothing was done: this terminal has administrator rights, and the copies of the \
             logos are in a folder that programs without these rights can change. Run the \
             command in a normal terminal"
                .into(),
        );
    }
    Ok(())
}

fn print(cli: &Cli, target: &Target, slot: u8, options: &SendOptions) -> Outcome {
    let data = record(|app, backend| app.print_stored_logo(backend, slot.into()))?;
    deliver(cli, target, options, &data, false)
}

/// The copies for a printer.
fn copies(printer: &UsbPrinter) -> Outcome<LogoList> {
    let folder = default_settings_dir();
    let list = stored_logos::load(&folder, &printer.port_name)?;
    if let Some(other) = stored_logos::other_identity_copies(&folder, printer) {
        warning!(
            "there are copies under another name of this printer, {}, in {}. They can belong to \
             another printer with the same serial number",
            other.port_name,
            other.folder.display()
        );
    }
    Ok(list)
}

fn show(target: &Target) -> Outcome {
    check_rights()?;
    let printer = target.printer()?;
    let list = copies(&printer)?;
    output::document(object! { "printer" => &printer.port_name });
    list_logos(&list, &[]);
    if list.entries().is_empty() {
        note!(
            "no logos were uploaded to {} from this PC by this user, or they were cleared",
            printer.port_name
        );
        return Ok(());
    }
    note!("Another program can have replaced them since. `logos print 1` shows the first one.");
    Ok(())
}

/// Print the number and the size of every logo. `files` are the names of an
/// upload; the copies do not keep them.
fn list_logos(list: &LogoList, files: &[String]) {
    let mut logos: Vec<Json> = Vec::new();
    for (index, entry) in list.entries().iter().enumerate() {
        let slot = index + 1;
        let width = usize::from(entry.width_bytes) * 8;
        let height = entry.rows.len() / usize::from(entry.width_bytes).max(1);
        let file = files.get(index);
        let name = file.map_or("", |file| file);
        out!(
            "{}",
            format!("{slot:>2}  {width} x {height} dots  {name}").trim_end()
        );
        logos.push(object! {
            "slot" => slot,
            "width_dots" => width,
            "height_dots" => height,
            "file" => file,
        });
    }
    output::document(object! { "logos" => logos });
}

fn export(target: &Target, folder: &str) -> Outcome {
    check_rights()?;
    let printer = target.printer()?;
    let list = copies(&printer)?;
    if list.entries().is_empty() {
        return Err(format!("there are no copies of logos for {}", printer.port_name).into());
    }
    // Among other pictures the numbers would mean nothing, and a second
    // export with fewer logos would leave some of the first.
    let path = Path::new(folder);
    match fs::create_dir(path) {
        Err(e) if e.kind() == ErrorKind::AlreadyExists => {
            let empty = fs::read_dir(path).map(|mut entries| entries.next().is_none());
            if !empty.map_err(|e| format!("cannot use {folder}: {e}"))? {
                return Err(format!("{folder} is not empty. Name a new folder").into());
            }
        }
        created => created.map_err(|e| format!("cannot create {folder}: {e}"))?,
    }
    let mut names = Vec::new();
    for (slot, entry) in (1..).zip(list.entries()) {
        let name = format!("logo-{slot:02}.png");
        files::replace(&path.join(&name), entry.to_raster()?.to_png()?)?;
        names.push(name);
    }
    note!("wrote {} logos to {folder}", names.len());
    output::document(object! {
        "printer" => &printer.port_name,
        "folder" => folder,
        "files" => names,
    });
    Ok(())
}

fn upload(cli: &Cli, target: &Target, args: &UploadArgs) -> Outcome {
    args.options.check()?;
    if !args.options.diverts() {
        check_rights()?;
    }
    let options = image_options(&args.dots, args.width, args.paper.width_dots())?;
    let mut list = LogoList::default();
    for file in &args.images {
        list.add_with(file, &options)?;
        let added = list.entries().last().map(Entry::to_raster).transpose()?;
        match added.and_then(|dots| dots.warning()) {
            Some(problem @ RasterWarning::Blank) => {
                return Err(format!("{file}: {problem}").into());
            }
            Some(problem) => warning!("{file}: {problem}"),
            None => {}
        }
    }
    let logos = list.to_nv_logos()?;
    if args.options.diverts() {
        let data = record(|app, backend| {
            app.define_stored_logos(backend, &logos)
                .map_err(|e| e.to_string())
        })?;
        return divert(&args.options, &data, |_| Ok(()));
    }
    list_logos(&list, &args.images);
    change(
        cli,
        target,
        args.yes,
        "Replace all logos in the printer?",
        Some(&list),
        |app, backend| app.define_stored_logos(backend, &logos),
    )
}

fn clear(cli: &Cli, target: &Target, yes: bool, options: &SendOptions) -> Outcome {
    options.check()?;
    if options.diverts() {
        let data =
            record(|app, backend| app.clear_stored_logos(backend).map_err(|e| e.to_string()))?;
        return divert(options, &data, |_| Ok(()));
    }
    check_rights()?;
    change(
        cli,
        target,
        yes,
        "Delete all logos in the printer?",
        None,
        App::clear_stored_logos,
    )
}

/// Ask, change the logos, and then bring the copies in line: `new`, or none.
fn change(
    cli: &Cli,
    target: &Target,
    yes: bool,
    question: &str,
    new: Option<&LogoList>,
    operation: impl FnOnce(&mut App, &mut dyn Backend) -> Result<(), StoredLogoError>,
) -> Outcome {
    let mut device = target.device(cli)?;
    let printer = device.app.require_printer()?.port_name.clone();
    if !yes {
        detail!(
            "This replaces every logo in {printer}, including those stored by other programs. \
             They cannot be saved first. Rongta recommends at most 10 changes a day. Keep the \
             printer switched on until the command ends."
        );
    }
    consent(&format!("{question} [y/N] "), yes)?;
    operation(&mut device.app, device.backend.as_mut()).map_err(|error| {
        let failure = Failure::new(Kind::NotReady, error.to_string());
        match error {
            StoredLogoError::NotSent(_) => failure.with_hint("The logos were not changed."),
            // The copies stay as they are: nobody knows what the printer has.
            StoredLogoError::MayHaveSent(_) | StoredLogoError::Unconfirmed(_) => {
                failure.with_hint("The saved copies were not changed and may be out of date.")
            }
        }
    })?;
    output::document(object! { "printer" => &printer });
    let folder = default_settings_dir();
    let kept = match new {
        Some(list) => stored_logos::save(&folder, &printer, list),
        None => stored_logos::remove(&folder, &printer),
    };
    kept.map_err(|e| {
        format!(
            "the printer took the change, but the saved copies could not be updated, so `logos \
             show` is out of date: {e}"
        )
    })?;
    if target.is_simulated() {
        note!("simulated: only the saved copies for {printer} were changed");
    } else {
        note!(
            "The printer accepted the data. It cannot confirm the result, so check it with \
             `wrongta-tool logos print 1`"
        );
    }
    Ok(())
}
