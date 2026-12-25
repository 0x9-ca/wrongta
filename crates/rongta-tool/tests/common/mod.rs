//! Runs the built program with a settings folder of its own.
//!
//! Every test uses `--simulate`, or a command that stops before it looks at
//! the printers and queues of this PC. The tests also run on Windows PCs that
//! have real ones.

// Each test file uses its own part of this.
#![allow(dead_code)]

use std::io::Write;
use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc::{channel, Receiver};
use std::time::Duration;

use rongta_app::emulator::{Emulator, EmulatorEvent, EmulatorOptions};

pub struct Tool {
    dir: PathBuf,
}

/// What a run printed, and its exit status.
#[derive(Debug)]
pub struct Run {
    pub code: i32,
    pub out: String,
    pub err: String,
}

impl Tool {
    pub fn new() -> Self {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let dir = std::env::temp_dir().join(format!(
            "wrongta-tool-test-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        Tool { dir }
    }

    /// A file of the test, outside the settings folder.
    pub fn file(&self, name: &str) -> PathBuf {
        self.dir.join(name)
    }

    /// The settings folder of the program.
    pub fn settings(&self) -> PathBuf {
        self.dir
            .join("config")
            .join(if cfg!(windows) { "Wrongta" } else { "wrongta" })
    }

    pub fn command(&self, args: &[&str]) -> Command {
        let mut command = Command::new(env!("CARGO_BIN_EXE_wrongta-tool"));
        command.args(args).stdin(Stdio::null());
        // The real settings must stay out of reach, whatever the system.
        for name in ["APPDATA", "XDG_CONFIG_HOME", "HOME"] {
            command.env(name, self.dir.join("config"));
        }
        command
    }

    pub fn run(&self, args: &[&str]) -> Run {
        Run::from(self.command(args).output().unwrap())
    }

    /// Run a command that has to succeed and return its stdout.
    pub fn ok(&self, args: &[&str]) -> String {
        let run = self.run(args);
        assert_eq!(run.code, 0, "{args:?}: {run:?}");
        run.out
    }

    /// Run a command that has to succeed and return the bytes on its stdout.
    pub fn bytes(&self, args: &[&str]) -> Vec<u8> {
        let output = self.command(args).output().unwrap();
        assert!(output.status.success(), "{args:?}: {output:?}");
        output.stdout
    }

    /// Run a command with `input` on stdin.
    pub fn run_with(&self, args: &[&str], input: &[u8]) -> Run {
        let mut child = self
            .command(args)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        // A program that stops before it reads everything closes the pipe.
        let _ = child.stdin.take().unwrap().write_all(input);
        Run::from(child.wait_with_output().unwrap())
    }

    /// Run a command that has to fail with `code`, print nothing on stdout,
    /// and say `text` on stderr.
    pub fn fails(&self, args: &[&str], code: i32, text: &str) -> Run {
        let run = self.run(args);
        assert_eq!(run.code, code, "{args:?}: {run:?}");
        assert!(run.err.contains(text), "{args:?}: {run:?}");
        assert!(run.out.is_empty(), "{args:?}: {run:?}");
        run
    }

    /// Run with `--json` and return the document.
    pub fn json(&self, args: &[&str]) -> (i32, Value) {
        let run = self.run(&[&["--json"], args].concat());
        assert!(run.out.is_ascii(), "{run:?}");
        assert_eq!(run.out.lines().count(), 1, "{run:?}");
        let document = Value::parse(&run.out);
        assert_eq!(document.get("schema").number(), 1);
        (run.code, document)
    }
}

impl Drop for Tool {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

/// A virtual printer on the network that keeps what it is sent.
pub struct Printer {
    emulator: Emulator,
    documents: Receiver<Vec<u8>>,
}

impl Printer {
    pub fn new() -> Self {
        let (sender, documents) = channel();
        let mut open = std::collections::HashMap::new();
        let options = EmulatorOptions {
            listen: "127.0.0.1:0".parse().unwrap(),
            ..EmulatorOptions::default()
        };
        let emulator = Emulator::start(options, move |event| match event {
            EmulatorEvent::Data { connection, bytes } => {
                let document: &mut Vec<u8> = open.entry(connection).or_default();
                document.extend_from_slice(bytes);
            }
            EmulatorEvent::Closed { connection, .. } => {
                let document = open.remove(&connection).unwrap_or_default();
                let _ = sender.send(document);
            }
            _ => {}
        });
        Printer {
            emulator: emulator.unwrap(),
            documents,
        }
    }

    /// The value for `--host`.
    pub fn host(&self) -> String {
        self.emulator.local_addr().to_string()
    }

    /// The next document.
    pub fn document(&self) -> Vec<u8> {
        self.documents
            .recv_timeout(Duration::from_secs(10))
            .expect("nothing was printed")
    }

    /// Whether everything that was printed has been looked at.
    pub fn is_done(&self) -> bool {
        self.documents.try_recv().is_err()
    }
}

/// An address that notices when a program connects to it.
pub struct Untouched(TcpListener);

impl Untouched {
    pub fn new() -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        listener.set_nonblocking(true).unwrap();
        Untouched(listener)
    }

    pub fn host(&self) -> String {
        self.0.local_addr().unwrap().to_string()
    }

    /// Fail if a connection was made. The system accepts it without help of
    /// the listener, so it is still there after the other program ended.
    pub fn check(&self, args: &[&str]) {
        assert!(self.0.accept().is_err(), "{args:?} opened a connection");
    }
}

impl From<Output> for Run {
    fn from(output: Output) -> Self {
        Run {
            code: output.status.code().expect("ended by a signal"),
            out: String::from_utf8(output.stdout).unwrap(),
            err: String::from_utf8(output.stderr).unwrap(),
        }
    }
}

pub fn text(path: &Path) -> String {
    std::fs::read_to_string(path).unwrap_or_else(|e| panic!("{}: {e}", path.display()))
}

/// A parsed JSON value. Strict, because it checks the program's own writer.
#[derive(Debug, Clone, PartialEq)]
pub enum Value {
    Null,
    Bool(bool),
    Number(i64),
    Text(String),
    List(Vec<Value>),
    Object(Vec<(String, Value)>),
}

impl Value {
    pub fn parse(text: &str) -> Value {
        let mut rest = text.trim_end();
        let value = Self::next(&mut rest);
        assert!(rest.is_empty(), "text after the document: {rest:?}");
        value
    }

    fn eat(rest: &mut &str, token: &str) -> bool {
        match rest.strip_prefix(token) {
            Some(after) => {
                *rest = after;
                true
            }
            None => false,
        }
    }

    fn next(rest: &mut &str) -> Value {
        if Self::eat(rest, "null") {
            Value::Null
        } else if Self::eat(rest, "true") {
            Value::Bool(true)
        } else if Self::eat(rest, "false") {
            Value::Bool(false)
        } else if rest.starts_with('"') {
            Value::Text(Self::string(rest))
        } else if Self::eat(rest, "[") {
            let mut list = Vec::new();
            while !Self::eat(rest, "]") {
                assert!(list.is_empty() || Self::eat(rest, ","), "{rest:?}");
                list.push(Self::next(rest));
            }
            Value::List(list)
        } else if Self::eat(rest, "{") {
            let mut fields: Vec<(String, Value)> = Vec::new();
            while !Self::eat(rest, "}") {
                assert!(fields.is_empty() || Self::eat(rest, ","), "{rest:?}");
                let name = Self::string(rest);
                assert!(fields.iter().all(|(n, _)| *n != name), "{name} twice");
                assert!(Self::eat(rest, ":"), "{rest:?}");
                fields.push((name, Self::next(rest)));
            }
            Value::Object(fields)
        } else {
            let end = rest
                .find(|c: char| c != '-' && !c.is_ascii_digit())
                .unwrap_or(rest.len());
            let (number, after) = rest.split_at(end);
            *rest = after;
            Value::Number(number.parse().unwrap())
        }
    }

    fn string(rest: &mut &str) -> String {
        assert!(Self::eat(rest, "\""), "{rest:?}");
        let mut units: Vec<u16> = Vec::new();
        loop {
            let c = rest.chars().next().expect("an open string");
            *rest = &rest[c.len_utf8()..];
            match c {
                '"' => return String::from_utf16(&units).unwrap(),
                '\\' => {
                    let escape = rest.chars().next().unwrap();
                    *rest = &rest[1..];
                    units.push(match escape {
                        'n' => 10,
                        'r' => 13,
                        't' => 9,
                        'u' => {
                            let (hex, after) = rest.split_at(4);
                            *rest = after;
                            u16::from_str_radix(hex, 16).unwrap()
                        }
                        '"' | '\\' => escape as u16,
                        _ => panic!("escape {escape:?}"),
                    });
                }
                c => {
                    assert!(!c.is_control());
                    units.extend(c.encode_utf16(&mut [0; 2]).iter());
                }
            }
        }
    }

    pub fn get(&self, name: &str) -> &Value {
        match self {
            Value::Object(fields) => fields
                .iter()
                .find(|(n, _)| n == name)
                .map_or_else(|| panic!("no field {name} in {self:?}"), |(_, v)| v),
            _ => panic!("{self:?} is no object"),
        }
    }

    pub fn list(&self) -> &[Value] {
        match self {
            Value::List(list) => list,
            _ => panic!("{self:?} is no list"),
        }
    }

    pub fn str(&self) -> &str {
        match self {
            Value::Text(text) => text,
            _ => panic!("{self:?} is no text"),
        }
    }

    pub fn number(&self) -> i64 {
        match self {
            Value::Number(number) => *number,
            _ => panic!("{self:?} is no number"),
        }
    }

    pub fn is_true(&self) -> bool {
        *self == Value::Bool(true)
    }
}
