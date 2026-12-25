//! When a device is asked for its IEEE-1284 ID, how often, and which answers
//! are kept. Free of Win32 calls, so the rules are unit-tested on the host;
//! `windows.rs` supplies the request itself.

use std::collections::BTreeMap;
use std::io;
use std::sync::{Mutex, MutexGuard};
use std::time::{Duration, Instant};

use crate::identity::{declared_len, starts_with_key, Ieee1284Id};

/// First buffer size for an ID request. Release 0.4.0 used it with the RP332.
const BUFFER_LEN: usize = 4096;

/// Buffer size for a second request after a failed first one. The size goes
/// into the USB request itself, and Microsoft's page on
/// `IOCTL_USBPRINT_GET_1284_ID` says that a large one makes the request fail
/// with some printers.
const RETRY_BUFFER_LEN: usize = 1024;

/// How long [`IdCache`] remembers that a device gave no complete answer.
const FAILURE_MEMORY: Duration = Duration::from_secs(30);

/// True when a response ends in the middle of a field: its length says that
/// the device had more to send, in either byte order, and its last field has
/// no closing `;`. The last value, often the serial number, can then be cut
/// short. A response that only declares too much but ends with `;` is
/// complete for this purpose.
fn is_cut(response: &[u8]) -> bool {
    let end = response
        .iter()
        .rposition(|&b| b != 0 && !b.is_ascii_whitespace());
    declared_len(response).is_none()
        && !starts_with_key(response)
        && end.is_some_and(|last| response[last] != b';')
}

/// A device's answer to the ID request.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Answer {
    id: Ieee1284Id,
    /// False when the response was cut short, so the device has to be asked
    /// again.
    complete: bool,
    /// Length of the raw response.
    len: usize,
}

/// One request with a buffer of `buffer` bytes. `None` when it failed or
/// the response holds no ID.
fn parse(response: &[u8], buffer: usize) -> Option<Answer> {
    Some(Answer {
        id: Ieee1284Id::from_device_response(response)?,
        // A response that fills the smaller retry buffer may go on.
        complete: !is_cut(response) && (buffer == BUFFER_LEN || response.len() < buffer),
        len: response.len(),
    })
}

/// Ask a device for its ID with `request`, which gets the buffer size and
/// returns the raw response, and once more when that failed, gave no ID or
/// was cut short. A complete response is preferred, then the longer one, so
/// a device that always answers in the same way keeps its identity.
fn ask(request: &mut impl FnMut(usize) -> io::Result<Vec<u8>>) -> Option<Answer> {
    let (first, retry_len) = match request(BUFFER_LEN) {
        Ok(response) => (parse(&response, BUFFER_LEN), BUFFER_LEN),
        Err(_) => (None, RETRY_BUFFER_LEN),
    };
    if first.as_ref().is_some_and(|answer| answer.complete) {
        return first;
    }
    let second = request(retry_len)
        .ok()
        .and_then(|response| parse(&response, retry_len));
    match (first, second) {
        (Some(a), Some(b)) => Some(if b.complete || b.len > a.len { b } else { a }),
        (a, b) => a.or(b),
    }
}

/// What is known about a device since it arrived.
#[derive(Debug, Clone)]
enum Known {
    /// Its complete answer.
    Id(Ieee1284Id),
    /// Only an answer that was cut short, or none, last at this time.
    Unsure(Option<Ieee1284Id>, Instant),
}

impl Known {
    fn id(&self) -> Option<Ieee1284Id> {
        match self {
            Known::Id(id) => Some(id.clone()),
            Known::Unsure(id, _) => id.clone(),
        }
    }
}

/// IDs that devices reported, by normalized interface path and tagged with
/// the arrival time Windows reports for the device. A re-plugged or
/// power-cycled device arrives anew and is asked again.
///
/// An entry proves only that Windows has reported no new arrival at this
/// path. It does not prove that the device would answer in the same way now.
#[derive(Debug)]
pub(crate) struct IdCache(Mutex<BTreeMap<String, (u64, Known)>>);

impl IdCache {
    pub(crate) const fn new() -> Self {
        IdCache(Mutex::new(BTreeMap::new()))
    }

    fn entries(&self) -> MutexGuard<'_, BTreeMap<String, (u64, Known)>> {
        self.0.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Forget every device whose key `connected` does not know.
    pub(crate) fn retain(&self, connected: impl Fn(&str) -> bool) {
        self.entries().retain(|key, _| connected(key));
    }

    /// The ID of the device at `key`, or `None` when it gives no usable
    /// answer.
    ///
    /// A complete ID is used without device I/O while `arrival` matches, so a
    /// port listing does not touch known printers, also not one that is busy
    /// with a job. Every other device is asked with `request`. A device
    /// without an arrival time is asked every time.
    ///
    /// With `skip_failed`, a device that was asked within the last
    /// [`FAILURE_MEMORY`] is not asked again, and what it answered then is
    /// returned, cut short or not at all.
    pub(crate) fn device_id(
        &self,
        key: &str,
        arrival: Option<u64>,
        skip_failed: bool,
        now: impl Fn() -> Instant,
        mut request: impl FnMut(usize) -> io::Result<Vec<u8>>,
    ) -> Option<Ieee1284Id> {
        let known = self
            .entries()
            .get(key)
            .filter(|(cached, _)| Some(*cached) == arrival)
            .map(|(_, known)| known.clone());
        match known {
            Some(Known::Id(id)) => return Some(id),
            Some(Known::Unsure(id, at))
                if skip_failed && now().saturating_duration_since(at) < FAILURE_MEMORY =>
            {
                return id;
            }
            _ => {}
        }
        // The lock is not held during the request, which can take seconds.
        let new = match ask(&mut request) {
            Some(answer) if answer.complete => Known::Id(answer.id),
            answer => Known::Unsure(answer.map(|answer| answer.id), now()),
        };
        let Some(arrival) = arrival else {
            return new.id();
        };
        let mut entries = self.entries();
        // It is still the same device, so a worse answer than an earlier one,
        // or than one another thread got meanwhile, does not replace it.
        let best = match entries.remove(key).filter(|(cached, _)| *cached == arrival) {
            Some((_, Known::Id(id))) => Known::Id(id),
            Some((_, Known::Unsure(Some(id), _))) if new.id().is_none() => {
                Known::Unsure(Some(id), now())
            }
            _ => new,
        };
        let id = best.id();
        entries.insert(key.to_string(), (arrival, best));
        id
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;

    const SERIAL: &str = "GD100000000000001";

    /// A response as usbprint.sys returns it, cut to `len` bytes.
    fn response(serial: &str, len: usize) -> Vec<u8> {
        let body = format!("MFG:RONGTA;CMD:ESC/POS;MDL:80Series2;CLS:PRINTER;SN:{serial}");
        let mut out = ((body.len() + 2) as u16).to_be_bytes().to_vec();
        out.extend_from_slice(body.as_bytes());
        out.truncate(len);
        out
    }

    fn silent() -> io::Result<Vec<u8>> {
        Err(io::ErrorKind::TimedOut.into())
    }

    /// Run `ask` on prepared responses. Returns the answer and the buffer
    /// sizes of the requests.
    fn run(responses: Vec<io::Result<Vec<u8>>>) -> (Option<Answer>, Vec<usize>) {
        let mut responses = responses.into_iter();
        let mut sizes = Vec::new();
        let answer = ask(&mut |size| {
            sizes.push(size);
            responses.next().expect("no more than two requests")
        });
        (answer, sizes)
    }

    #[test]
    fn a_complete_answer_takes_one_request() {
        let (answer, sizes) = run(vec![Ok(response(SERIAL, 500))]);
        let answer = answer.unwrap();
        assert_eq!(answer.id.serial(), Some(SERIAL));
        assert!(answer.complete);
        assert_eq!(sizes, [4096]);
    }

    #[test]
    fn a_failed_request_is_repeated_with_a_smaller_buffer() {
        let (answer, sizes) = run(vec![silent(), Ok(response(SERIAL, 500))]);
        assert!(answer.unwrap().complete);
        assert_eq!(sizes, [4096, 1024]);
        assert_eq!(run(vec![silent(), silent()]).0, None);
    }

    #[test]
    fn a_cut_answer_is_asked_for_again() {
        let cut = response(SERIAL, 64);
        assert!(is_cut(&cut));
        let short = Ieee1284Id::from_device_response(&cut).unwrap();
        assert_ne!(short.serial(), Some(SERIAL));
        assert!(SERIAL.starts_with(short.serial().unwrap()));

        // The whole answer wins, in either order of arrival.
        let (answer, sizes) = run(vec![Ok(cut.clone()), Ok(response(SERIAL, 500))]);
        assert_eq!(answer.unwrap().id.serial(), Some(SERIAL));
        assert_eq!(sizes, [4096, 4096]);
        let (answer, _) = run(vec![Ok(response(SERIAL, 60)), Ok(cut.clone())]);
        let answer = answer.unwrap();
        assert_eq!((answer.len, answer.complete), (64, false));
        let (answer, _) = run(vec![Ok(cut.clone()), Ok(response(SERIAL, 60))]);
        assert_eq!(answer.unwrap().len, 64);
        // The cut answer is still better than none: a device that always
        // answers like this keeps the identity it had.
        let (answer, _) = run(vec![Ok(cut.clone()), silent()]);
        let answer = answer.unwrap();
        assert_eq!((answer.id, answer.complete), (short, false));
    }

    #[test]
    fn a_device_that_declares_too_much_is_complete_when_its_last_field_ends() {
        let mut whole = response("X1;", 500);
        whole[1] += 5;
        let (answer, sizes) = run(vec![Ok(whole.clone())]);
        assert!(answer.unwrap().complete);
        assert_eq!(sizes.len(), 1);
        // Padding after the last field changes nothing.
        whole.extend_from_slice(b"\0\0 ");
        whole[1] += 3;
        assert!(!is_cut(&whole));
        // No length prefix at all: nothing says that more was meant to come.
        assert!(!is_cut(b"MFG:Rongta;SN:Z9"));
        assert!(!is_cut(b""));
    }

    #[test]
    fn junk_is_no_answer() {
        let (answer, sizes) = run(vec![
            Ok(b"\x00\x06junk".to_vec()),
            Ok(response(SERIAL, 500)),
        ]);
        assert_eq!(answer.unwrap().id.serial(), Some(SERIAL));
        assert_eq!(sizes, [4096, 4096]);
        assert_eq!(run(vec![Ok(Vec::new()), Ok(vec![0; 40])]).0, None);
    }

    #[test]
    fn an_answer_that_fills_the_retry_buffer_is_not_complete() {
        let mut long = response(&"S".repeat(3000), 1024);
        *long.last_mut().unwrap() = b';';
        let (answer, _) = run(vec![silent(), Ok(long)]);
        assert!(!answer.unwrap().complete);
    }

    /// A cache with a clock and a device that counts its requests.
    struct Bench {
        cache: IdCache,
        start: Instant,
        seconds: RefCell<u64>,
        requests: RefCell<usize>,
    }

    impl Bench {
        fn new() -> Self {
            Bench {
                cache: IdCache::new(),
                start: Instant::now(),
                seconds: RefCell::new(0),
                requests: RefCell::new(0),
            }
        }

        fn get(
            &self,
            arrival: Option<u64>,
            skip_failed: bool,
            answer: Option<&[u8]>,
        ) -> (Option<String>, usize) {
            *self.requests.borrow_mut() = 0;
            let id = self.cache.device_id(
                "dev",
                arrival,
                skip_failed,
                || self.start + Duration::from_secs(*self.seconds.borrow()),
                |_| {
                    *self.requests.borrow_mut() += 1;
                    answer
                        .map(<[u8]>::to_vec)
                        .ok_or(io::ErrorKind::TimedOut.into())
                },
            );
            let serial = id.and_then(|id| id.serial().map(str::to_string));
            (serial, *self.requests.borrow())
        }
    }

    #[test]
    fn an_id_is_kept_until_the_device_arrives_again() {
        let bench = Bench::new();
        let (a, b) = (response("A", 500), response("B", 500));
        assert_eq!(bench.get(Some(1), false, Some(&a)), (Some("A".into()), 1));
        assert_eq!(bench.get(Some(1), false, Some(&b)), (Some("A".into()), 0));
        assert_eq!(bench.get(Some(1), true, None), (Some("A".into()), 0));
        assert_eq!(bench.get(Some(2), false, Some(&b)), (Some("B".into()), 1));
        // Without an arrival time the device is asked every time.
        assert_eq!(bench.get(None, false, Some(&a)), (Some("A".into()), 1));
        assert_eq!(bench.get(None, false, Some(&a)), (Some("A".into()), 1));
        bench.cache.retain(|key| key != "dev");
        assert_eq!(bench.get(Some(2), false, Some(&a)), (Some("A".into()), 1));
    }

    #[test]
    fn a_cut_answer_is_used_and_not_kept() {
        let bench = Bench::new();
        let cut = response(SERIAL, 64);
        let (serial, requests) = bench.get(Some(1), false, Some(&cut));
        assert!(serial.is_some_and(|s| SERIAL.starts_with(&s)));
        assert_eq!(requests, 2);
        let whole = response(SERIAL, 500);
        assert_eq!(
            bench.get(Some(1), false, Some(&whole)),
            (Some(SERIAL.into()), 1)
        );
    }

    #[test]
    fn a_check_does_not_ask_again_for_a_cut_answer() {
        // A printer whose answers are always cut would otherwise be asked
        // twice before every command.
        let bench = Bench::new();
        let cut = response(SERIAL, 64);
        let (listed, requests) = bench.get(Some(1), false, Some(&cut));
        assert_eq!(requests, 2);
        assert_eq!(bench.get(Some(1), true, Some(&cut)), (listed.clone(), 0));
        // Also when it is silent now, for example because it prints. It is
        // the same device, so its name must not change.
        assert_eq!(bench.get(Some(1), true, None), (listed.clone(), 0));
        *bench.seconds.borrow_mut() = 30;
        assert_eq!(bench.get(Some(1), true, None), (listed, 2));
    }

    #[test]
    fn a_worse_answer_does_not_replace_the_id_another_thread_got() {
        let whole = response(SERIAL, 500);
        for worse in [None, Some(response(SERIAL, 64))] {
            let cache = IdCache::new();
            let ask = |request: &mut dyn FnMut() -> io::Result<Vec<u8>>| {
                cache
                    .device_id("dev", Some(1), false, Instant::now, |_| request())
                    .and_then(|id| id.serial().map(str::to_string))
            };
            // While this request runs, another thread gets the whole ID.
            let slow = ask(&mut || {
                ask(&mut || Ok(whole.clone()));
                worse.clone().ok_or(io::ErrorKind::TimedOut.into())
            });
            assert_eq!(slow.as_deref(), Some(SERIAL));
            let kept = ask(&mut || panic!("the ID is known"));
            assert_eq!(kept.as_deref(), Some(SERIAL));
        }
    }

    #[test]
    fn a_silent_device_is_skipped_only_on_request_and_only_for_a_while() {
        let bench = Bench::new();
        assert_eq!(
            bench.get(Some(1), true, None),
            (None, 2),
            "nothing known yet"
        );
        assert_eq!(bench.get(Some(1), true, None), (None, 0));
        // An ordinary enumeration always asks, so Refresh finds a printer
        // that was still starting.
        assert_eq!(bench.get(Some(1), false, None), (None, 2));
        *bench.seconds.borrow_mut() = 29;
        assert_eq!(bench.get(Some(1), true, None), (None, 0));
        *bench.seconds.borrow_mut() = 30;
        assert_eq!(bench.get(Some(1), true, None), (None, 2));
        // A device that arrived again is asked.
        assert_eq!(bench.get(Some(2), true, None), (None, 2));
        assert_eq!(bench.get(None, true, None), (None, 2));
        assert_eq!(bench.get(None, true, None), (None, 2));
        let a = response("A", 500);
        assert_eq!(bench.get(Some(2), false, Some(&a)), (Some("A".into()), 1));
        assert_eq!(bench.get(Some(2), true, None), (Some("A".into()), 0));
    }
}
