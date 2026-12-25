//! Tests of the overlapped I/O and of the device lock against real Win32
//! objects. A named pipe stands in for the printer, so they need no device.
//! They check waits only for a lower bound, because a busy machine can make
//! any of them take longer.

use std::fs::File;
use std::io::{ErrorKind, Read, Write};
use std::os::windows::io::FromRawHandle;
use std::sync::atomic::{AtomicU32, Ordering};

use windows_sys::Win32::Storage::FileSystem::PIPE_ACCESS_DUPLEX;
use windows_sys::Win32::System::Pipes::{
    CreateNamedPipeW, PIPE_READMODE_BYTE, PIPE_TYPE_BYTE, PIPE_TYPE_MESSAGE,
};

use super::*;

const SHORT: Duration = Duration::from_millis(100);
const LONG: Duration = Duration::from_secs(20);

/// A name no other test or test run uses.
fn unique(what: &str) -> String {
    static NEXT: AtomicU32 = AtomicU32::new(0);
    let n = NEXT.fetch_add(1, Ordering::Relaxed);
    format!("wrongta-test-{}-{what}-{n}", std::process::id())
}

/// The printer's end of a new pipe and a connection to it.
fn printer(pipe_type: u32) -> (File, Connection) {
    let path = format!(r"\\.\pipe\{}", unique("printer"));
    let path_w = wide(&path);
    // SAFETY: NUL-terminated name and default security attributes.
    let handle = unsafe {
        CreateNamedPipeW(
            path_w.as_ptr(),
            PIPE_ACCESS_DUPLEX,
            pipe_type | PIPE_READMODE_BYTE,
            1,
            512,
            512,
            0,
            null(),
        )
    };
    assert_ne!(handle, INVALID_HANDLE_VALUE, "{}", last_error());
    // SAFETY: a new handle that nothing else owns.
    let device = unsafe { File::from_raw_handle(handle.cast()) };
    let mut connection = Connection::open(&path).unwrap();
    connection.set_timeout(LONG);
    (device, connection)
}

#[test]
fn data_goes_both_ways() {
    let (mut device, mut conn) = printer(PIPE_TYPE_BYTE);
    let (n, result) = conn.write_request(b"\x10\x04\x01");
    result.unwrap();
    assert_eq!(n, 3);
    let mut got = [0; 3];
    device.read_exact(&mut got).unwrap();
    assert_eq!(&got, b"\x10\x04\x01");

    // An answer that is there before the read, and one that comes later.
    device.write_all(&[0x12]).unwrap();
    let mut buf = [0; 16];
    let (n, result) = conn.read_request(&mut buf, LONG);
    result.unwrap();
    assert_eq!((n, buf[0]), (1, 0x12));
    let late = std::thread::spawn(move || {
        std::thread::sleep(SHORT);
        device.write_all(b"late").unwrap();
        device
    });
    let (n, result) = conn.read_request(&mut buf, LONG);
    result.unwrap();
    assert_eq!(&buf[..n], b"late");
    drop(late.join().unwrap());
}

#[test]
fn a_read_that_times_out_loses_no_later_data() {
    let (mut device, mut conn) = printer(PIPE_TYPE_BYTE);
    let mut buf = [0xEE; 16];
    for _ in 0..2 {
        let start = Instant::now();
        let (n, result) = conn.read_request(&mut buf, SHORT);
        assert_eq!((n, result.unwrap_err().kind()), (0, ErrorKind::TimedOut));
        // Timers may fire a little early against another clock.
        assert!(start.elapsed() >= SHORT / 2);
    }
    // The cancelled reads must not take the answer to the next one.
    device.write_all(b"answer").unwrap();
    assert_eq!(buf, [0xEE; 16]);
    let (n, result) = conn.read_request(&mut buf, LONG);
    result.unwrap();
    assert_eq!(&buf[..n], b"answer");
}

#[test]
fn a_write_to_a_full_device_times_out_and_the_next_one_works() {
    let (mut device, mut conn) = printer(PIPE_TYPE_BYTE);
    let data = vec![0x55; 1 << 20];
    conn.set_timeout(SHORT);
    let (n, result) = conn.write_request(&data);
    assert_eq!(result.unwrap_err().kind(), ErrorKind::TimedOut);
    assert!(n < data.len());

    // The device takes data again.
    conn.set_timeout(LONG);
    let reader = std::thread::spawn(move || {
        let mut got = Vec::new();
        let mut buf = [0; 4096];
        while !got.ends_with(b"end") {
            let n = device.read(&mut buf).unwrap();
            got.extend_from_slice(&buf[..n]);
        }
        got.len()
    });
    let (n, result) = conn.write_request(b"end");
    result.unwrap();
    assert_eq!(n, 3);
    assert!(reader.join().unwrap() < data.len());
}

#[test]
fn a_device_that_is_gone_is_an_error_and_not_a_timeout() {
    let (device, mut conn) = printer(PIPE_TYPE_BYTE);
    let gone = std::thread::spawn(move || {
        std::thread::sleep(SHORT);
        drop(device);
    });
    let mut buf = [0; 16];
    let (n, result) = conn.read_request(&mut buf, LONG);
    assert_eq!(n, 0);
    assert_ne!(result.unwrap_err().kind(), ErrorKind::TimedOut);
    gone.join().unwrap();
    let (n, result) = conn.write_request(b"x");
    assert_eq!(n, 0);
    assert_ne!(result.unwrap_err().kind(), ErrorKind::TimedOut);
}

#[test]
fn an_empty_packet_is_not_the_answer() {
    use crate::Transport;
    // An empty message completes a read with 0 bytes, like an empty packet.
    let (mut device, conn) = printer(PIPE_TYPE_MESSAGE);
    let mut conn = crate::Connection { inner: conn };
    let answer = std::thread::spawn(move || {
        assert_eq!(device.write(&[]).unwrap(), 0);
        std::thread::sleep(SHORT);
        device.write_all(&[0x12]).unwrap();
        device
    });
    let mut buf = [0; 16];
    assert_eq!(conn.read(&mut buf, LONG).unwrap(), 1);
    assert_eq!(buf[0], 0x12);
    drop(answer.join().unwrap());
}

#[test]
fn a_missing_device_cannot_be_opened() {
    let path = format!(r"\\.\pipe\{}", unique("missing"));
    let error = Connection::open(&path).map(|_| ()).unwrap_err();
    assert_eq!(error.kind(), ErrorKind::NotFound);
}

fn lock_name() -> String {
    format!(r"Local\{}", unique("lock"))
}

#[test]
fn a_device_lock_has_one_holder() {
    let name = lock_name();
    let first = DeviceLock::acquire(&name, LONG).unwrap();
    assert!(!first.was_abandoned());
    for timeout in [Duration::ZERO, SHORT] {
        // Also within one thread: each guard owns the mutex by its own.
        let error = DeviceLock::acquire(&name, timeout).unwrap_err();
        assert_eq!(error.kind(), ErrorKind::TimedOut);
    }
    // Another device is not affected.
    drop(DeviceLock::acquire(&lock_name(), Duration::ZERO).unwrap());

    // The guard may be dropped on another thread, and a waiting program gets
    // the lock then.
    let releasing = std::thread::spawn(move || {
        std::thread::sleep(SHORT);
        drop(first);
    });
    let second = DeviceLock::acquire(&name, LONG).unwrap();
    assert!(!second.was_abandoned());
    releasing.join().unwrap();
    drop(second);
    assert!(!DeviceLock::acquire(&name, Duration::ZERO)
        .unwrap()
        .was_abandoned());
}

/// A handle to the lock `name`, created when it does not exist.
fn open_mutex(name: &str) -> OwnedHandle {
    let name_w = wide(name);
    // SAFETY: default security attributes and a NUL-terminated name.
    OwnedHandle::from_object(unsafe {
        CreateMutexExW(
            null(),
            name_w.as_ptr(),
            0,
            SYNCHRONIZATION_SYNCHRONIZE | MUTEX_MODIFY_STATE,
        )
    })
    .unwrap()
}

/// Leave the lock `name` as a program does that dies while it holds it: the
/// thread that owns the mutex ends, and its handle is closed.
fn die_with_lock(name: &str) {
    let mutex = open_mutex(name);
    std::thread::spawn(move || {
        let mutex = mutex;
        // SAFETY: a valid mutex handle.
        assert_eq!(unsafe { WaitForSingleObject(mutex.0, 0) }, WAIT_OBJECT_0);
    })
    .join()
    .unwrap();
}

#[test]
fn a_lock_whose_holder_died_is_acquired_and_says_so_when_it_can() {
    let name = lock_name();
    // Stands for the handle of a program that waits for the lock.
    let waiting = open_mutex(&name);
    die_with_lock(&name);
    let lock = DeviceLock::acquire(&name, LONG).unwrap();
    assert!(lock.was_abandoned());
    drop(lock);
    // The next holder starts clean.
    assert!(!DeviceLock::acquire(&name, LONG).unwrap().was_abandoned());
    drop(waiting);

    // Nobody waits: Windows deletes the mutex with its last handle, so the
    // lock is free and nothing tells of the crash.
    die_with_lock(&name);
    let lock = DeviceLock::acquire(&name, Duration::ZERO).unwrap();
    assert!(!lock.was_abandoned());
}

#[test]
fn a_usb_port_base_name_is_assumed_only_when_it_is_missing() {
    let text = |s: &str| -> Vec<u8> { s.encode_utf16().flat_map(u16::to_le_bytes).collect() };
    assert_eq!(base_name(Ok(None)).as_deref(), Some("USB"));
    assert_eq!(
        base_name(Ok(Some((REG_SZ, &text("DOT4\0"))))).as_deref(),
        Some("DOT4")
    );
    assert_eq!(
        base_name(Ok(Some((REG_SZ, &text("USB"))))).as_deref(),
        Some("USB")
    );
    assert_eq!(base_name(Ok(Some((REG_DWORD, &[1, 0, 0, 0])))), None);
    assert_eq!(base_name(Ok(Some((REG_SZ, &[0x00, 0xD8])))), None);
    assert_eq!(base_name(Err(ERROR_MORE_DATA)), None);
}

#[test]
fn listing_printers_that_are_not_allowed_needs_no_device() {
    for printer in not_allowed_printers().unwrap() {
        assert!(crate::usb_ids::is_known_printer(printer.vid, printer.pid));
    }
}
