//! `emulate`: a network printer without paper.

use std::collections::HashMap;
use std::io::{self, ErrorKind, Write};
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{sync_channel, Receiver, SyncSender};

use rongta_app::emulator::{CloseReason, Emulator, EmulatorEvent, EmulatorOptions};
use rongta_app::user_files::{new_file, Readers};
use rongta_escpos::decode::{decode, Kind, RealTime};
use rongta_escpos::guard::inspect;
use rongta_escpos::qr_content::holds_password;

use crate::cli::EmulateArgs;
use crate::drawing::{draw_quietly, png};
use crate::error::{Failure, Outcome};
use crate::json::object;
use crate::listing::{findings_json, policy_name};
use crate::output::{self, detail, out, warning};

/// Documents that wait until the earlier ones are saved. The senders wait
/// after that, so that a fast one cannot fill the memory.
const MAX_WAITING: usize = 4;

/// What one connection sent.
struct Document {
    peer: SocketAddr,
    data: Vec<u8>,
    end: CloseReason,
}

pub(crate) fn emulate(args: &EmulateArgs) -> Outcome {
    let options = EmulatorOptions {
        listen: args.listen,
        state: args.state,
        ..EmulatorOptions::default()
    };
    if !options.is_loopback() {
        warning!(
            "other computers on the network can print to {} without a password",
            args.listen
        );
    }
    if let Some(folder) = &args.save_dir {
        std::fs::create_dir_all(folder).map_err(|e| format!("cannot create {folder}: {e}"))?;
    }
    let (sender, documents) = sync_channel(MAX_WAITING);
    let emulator = Emulator::start(options, collect(sender)).map_err(|e| {
        let failure = Failure::from(format!("cannot listen on {}: {e}", args.listen));
        match e.kind() {
            ErrorKind::AddrInUse => {
                failure.with_hint("Another program uses this port. Choose another with --listen.")
            }
            _ => failure,
        }
    })?;
    let address = emulator.local_addr();
    if output::json() {
        output::json_line(&object! {
            "event" => "listening",
            "address" => address.to_string(),
            "state" => args.state.name(),
        });
    } else {
        out!(
            "listening on {address}, state {}. Ctrl+C ends it",
            args.state.name()
        );
    }
    // `serve` takes the receiver with it, so no thread of the emulator waits
    // for room in the channel while `stop` waits for that thread.
    let result = serve(args, documents);
    emulator.stop();
    result
}

/// Put the pieces of every connection together.
fn collect(sender: SyncSender<Document>) -> impl FnMut(EmulatorEvent<'_>) + Send {
    let mut open: HashMap<u64, Document> = HashMap::new();
    move |event| match event {
        EmulatorEvent::Connected { connection, peer } => {
            let document = Document {
                peer,
                data: Vec::new(),
                end: CloseReason::Sender,
            };
            open.insert(connection, document);
        }
        EmulatorEvent::Data { connection, bytes } => {
            if let Some(document) = open.get_mut(&connection) {
                document.data.extend_from_slice(bytes);
            }
        }
        EmulatorEvent::Closed {
            connection, reason, ..
        } => {
            if let Some(mut document) = open.remove(&connection) {
                document.end = reason;
                // Fails only when the command is about to end.
                let _ = sender.send(document);
            }
        }
        EmulatorEvent::Refused { peer } => {
            detail!("warning: turned {peer} away, because too many connections are open");
        }
        EmulatorEvent::Answered { .. } => {}
    }
}

fn serve(args: &EmulateArgs, documents: Receiver<Document>) -> Outcome {
    let mut number = 0;
    let mut files = args.save_dir.as_ref().map(|folder| Files {
        folder: folder.into(),
        next: 1,
    });
    while output::has_reader() && args.count != Some(number) {
        let Ok(document) = documents.recv() else {
            break;
        };
        if asks_only(&document.data) {
            continue;
        }
        number += 1;
        receive(args, number, &document, files.as_mut())?;
    }
    Ok(())
}

/// Whether a program has only asked for the status, or closed the connection
/// again.
fn asks_only(data: &[u8]) -> bool {
    decode(data).all(|command| {
        matches!(
            command.kind,
            Kind::Query(_) | Kind::RealTime(RealTime::SendStatus)
        )
    })
}

fn receive(
    args: &EmulateArgs,
    number: u32,
    document: &Document,
    files: Option<&mut Files>,
) -> Outcome {
    let data = &document.data;
    let page = args
        .render
        .then(|| draw_quietly(data, args.paper.width_dots()))
        .transpose()
        .unwrap_or_else(|e| {
            detail!("warning: document {number}: {e}");
            None
        });
    let mut saved = None;
    let mut picture = None;
    if let Some(files) = files {
        let readers = Readers::with_secret(holds_password(data));
        let file = files.save(data, readers)?;
        // A document without a line of text has no picture.
        if let Some(png) = page.as_ref().and_then(|page| png(page).ok()) {
            let path = file.with_extension("png");
            write_new(&path, &png, readers).map_err(|e| cannot_save(&path, &e))?;
            picture = Some(path.display().to_string());
        }
        saved = Some(file.display().to_string());
    }
    let end = match &document.end {
        CloseReason::Sender => None,
        CloseReason::Idle => Some("the sender was silent for too long".to_string()),
        CloseReason::TooMuchData => Some("it was too large, the rest is missing".to_string()),
        CloseReason::Stopped => Some("the emulator was stopped".to_string()),
        CloseReason::Failed(e) => Some(format!("the connection failed: {e}")),
    };
    let text = page.as_ref().map(|page| page.text());
    let report = inspect(data);
    if output::json() {
        output::json_line(&object! {
            "event" => "document",
            "number" => number,
            "from" => document.peer.to_string(),
            "bytes" => data.len(),
            "policy" => policy_name(report.policy()),
            "findings" => findings_json(data),
            "ended_early" => end,
            "file" => saved,
            "picture" => picture,
            "text" => text,
        });
        return Ok(());
    }
    let place = saved
        .map(|file| format!(", saved as {file}"))
        .unwrap_or_default();
    out!(
        "document {number} from {}: {} bytes{place}",
        document.peer,
        data.len()
    );
    for line in text.unwrap_or_default().lines() {
        out!("  | {line}");
    }
    if let Some(end) = end {
        detail!("warning: document {number} is not complete: {end}");
    }
    for finding in report.findings() {
        detail!("warning: document {number}: {finding}");
    }
    Ok(())
}

/// The folder for the documents.
struct Files {
    folder: PathBuf,
    /// The first number that may be free.
    next: u32,
}

impl Files {
    /// Save `data` under the next free number.
    fn save(&mut self, data: &[u8], readers: Readers) -> Outcome<PathBuf> {
        loop {
            let path = self.folder.join(format!("print-{:04}.bin", self.next));
            self.next += 1;
            // A picture with this name belongs to an earlier document.
            if path.with_extension("png").exists() {
                continue;
            }
            match write_new(&path, data, readers) {
                Ok(()) => return Ok(path),
                Err(e) if e.kind() == ErrorKind::AlreadyExists => {}
                Err(e) => return Err(cannot_save(&path, &e)),
            }
        }
    }
}

fn write_new(path: &Path, data: &[u8], readers: Readers) -> io::Result<()> {
    new_file(readers).open(path)?.write_all(data)
}

fn cannot_save(path: &Path, error: &io::Error) -> Failure {
    format!("cannot save {}: {error}", path.display()).into()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_question_for_the_status_is_no_document() {
        for (data, only) in [
            (&b""[..], true),
            (b"\x10\x04\x01\x10\x04\x02", true),
            (b"\x1dI\x43", true),
            (b"\x1b@", false),
            (b"\x10\x04\x01Hello\n", false),
        ] {
            assert_eq!(asks_only(data), only, "{data:?}");
        }
    }
}
