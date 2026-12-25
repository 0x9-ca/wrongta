//! `emulate` as the printer of the other commands.

mod common;

use std::io::{BufRead, BufReader, Read};
use std::process::{Child, ChildStdout, Stdio};

use common::{Tool, Value};

/// A running `emulate`.
struct Emulate {
    child: Child,
    out: BufReader<ChildStdout>,
}

impl Emulate {
    fn start(tool: &Tool, args: &[&str]) -> Self {
        let listen = ["emulate", "--listen", "127.0.0.1:0"];
        let mut child = tool
            .command(&[&listen, args].concat())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let out = BufReader::new(child.stdout.take().unwrap());
        Emulate { child, out }
    }

    fn line(&mut self) -> String {
        let mut line = String::new();
        self.out.read_line(&mut line).unwrap();
        line
    }

    /// Wait for the end and return what is left of stdout and stderr.
    fn end(mut self) -> (String, String) {
        let (mut out, mut err) = (String::new(), String::new());
        self.out.read_to_string(&mut out).unwrap();
        let mut stderr = self.child.stderr.take().unwrap();
        stderr.read_to_string(&mut err).unwrap();
        assert!(self.child.wait().unwrap().success(), "{out} {err}");
        (out, err)
    }
}

impl Drop for Emulate {
    /// A failed test must not leave the program behind.
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

#[test]
fn what_is_printed_is_saved_and_shown() {
    let tool = Tool::new();
    let folder = tool.file("prints");
    std::fs::create_dir(&folder).unwrap();
    // Left from an earlier run.
    std::fs::write(folder.join("print-0001.bin"), "old").unwrap();
    let dir = folder.to_str().unwrap();
    let args = ["--save-dir", dir, "--render", "--count", "2", "--json"];
    let mut printer = Emulate::start(&tool, &args);
    let first = Value::parse(&printer.line());
    assert_eq!(first.get("event").str(), "listening");
    let host = first.get("address").str().to_string();

    // A question for the status is answered and is no document.
    let status = tool.ok(&["status", "--host", &host]);
    assert!(status.contains("online"), "{status}");
    for args in [
        &["text", "Hello", "Caf\u{e9}"][..],
        &["qr", "url", "https://example.com/1"],
    ] {
        tool.ok(&[args, &["--host", &host]].concat());
        let document = Value::parse(&printer.line());
        assert_eq!(document.get("event").str(), "document");
        assert_eq!(document.get("policy").str(), "send");
        let saved = std::fs::read(document.get("file").str()).unwrap();
        assert_eq!(saved, tool.bytes(&[args, &["--output", "-"]].concat()));
        let picture = std::fs::read(document.get("picture").str()).unwrap();
        assert!(picture.starts_with(b"\x89PNG"));
        if args[0] == "text" {
            assert!(document.get("text").str().contains("Hello\nCaf\u{e9}\n"));
        }
    }
    let (rest, _) = printer.end();
    assert_eq!(rest, "");
    assert_eq!(
        std::fs::read(folder.join("print-0001.bin")).unwrap(),
        b"old"
    );
    assert!(folder.join("print-0003.png").exists());
}

#[test]
fn the_state_reaches_the_status_command() {
    let tool = Tool::new();
    let mut printer = Emulate::start(&tool, &["--state", "paper-out", "--render", "--count", "1"]);
    let line = printer.line();
    let host = line.split(['\u{20}', ',']).nth(2).unwrap().to_string();
    let (_, document) = tool.json(&["status", "--host", &host]);
    assert!(
        format!("{document:?}").contains("(\"paper_out\", Bool(true))"),
        "{document:?}"
    );
    // A mistake in the data is named.
    let mut other = std::net::TcpStream::connect(&host).unwrap();
    std::io::Write::write_all(&mut other, b"Hi\n\x1dk").unwrap();
    drop(other);
    let (out, err) = printer.end();
    assert!(out.contains("document 1 from 127.0.0.1:"), "{out}");
    assert!(out.contains("  | Hi\n"), "{out}");
    assert!(
        err.contains("document 1: incomplete command at byte 3"),
        "{err}"
    );
}

#[test]
fn problems_with_the_address_are_explained() {
    let tool = Tool::new();
    let taken = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let address = taken.local_addr().unwrap().to_string();
    tool.fails(&["emulate", "--listen", &address], 1, "cannot listen on");
    tool.fails(
        &["emulate", "--listen", "localhost"],
        2,
        "write an IP address",
    );
    tool.fails(&["emulate", "--host", "10.0.0.5"], 2, "cannot use --host");
}

#[test]
fn a_connection_too_many_is_mentioned() {
    let tool = Tool::new();
    let mut printer = Emulate::start(&tool, &["--count", "1", "--json"]);
    let host = Value::parse(&printer.line()).get("address").str().to_string();
    let connect = || std::net::TcpStream::connect(&host).unwrap();
    let mut open: Vec<_> = (0..8).map(|_| connect()).collect();
    // The program closes this one at once.
    assert_eq!(connect().read(&mut [0]).unwrap_or(0), 0);
    std::io::Write::write_all(&mut open[0], b"Hi\n").unwrap();
    drop(open);
    let (_, err) = printer.end();
    assert!(err.contains("too many connections"), "{err}");
}
