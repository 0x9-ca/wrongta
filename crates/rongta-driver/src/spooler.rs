//! An accepted stop can finish after the installer has given up on restoring files.

use std::panic::{catch_unwind, resume_unwind, AssertUnwindSafe};

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum State {
    Stopped,
    Running,
    Pending,
}

pub trait Service {
    /// An already stopped service also needs to be started after the restore.
    /// Treat ERROR_SERVICE_REQUEST_TIMEOUT as an accepted stop because Windows
    /// can deliver the request before a busy service replies. The service can
    /// still report Running until it begins to stop, so keep the full stop wait.
    fn stop(&mut self) -> Result<(), String>;
    fn status(&mut self) -> Result<State, String>;
    fn start(&mut self) -> Result<(), String>;
    fn pause(&mut self);
}

const POLLS: usize = 120;
// Windows can take 30 seconds to refuse each start, so retrying on every poll
// could stall the installer for an hour.
const START_RETRIES: usize = 3;
const TIMEOUT: &str = "The Print Spooler did not reach the requested state within 60 seconds.";

fn wait_for_stop(service: &mut impl Service) -> Result<(), String> {
    for _ in 0..POLLS {
        if service.status()? == State::Stopped {
            return Ok(());
        }
        service.pause();
    }
    Err(TIMEOUT.into())
}

fn restart(service: &mut impl Service, mut saw_stop: bool) -> Result<(), String> {
    let mut last_error = service.start().err();
    let mut retries_left = START_RETRIES;
    for _ in 0..POLLS {
        match service.status() {
            // If both stop waits expired, Running can still precede a late stop.
            Ok(State::Running) if saw_stop => return Ok(()),
            Ok(State::Stopped) => {
                saw_stop = true;
                if retries_left > 0 {
                    retries_left -= 1;
                    if let Err(error) = service.start() {
                        last_error = Some(error);
                    }
                } else if let Some(error) = last_error {
                    return Err(error);
                }
            }
            Ok(State::Pending | State::Running) => {}
            Err(error) => return Err(last_error.unwrap_or(error)),
        }
        service.pause();
    }
    Err(last_error.unwrap_or_else(|| TIMEOUT.into()))
}

/// Stop the service, run `work` and start the service again. Returns what
/// `work` returned and, separately, why the service did not start again, so
/// that neither hides the other. An error means that `work` did not run.
pub fn with_stopped<T>(
    service: &mut impl Service,
    work: impl FnOnce() -> T,
) -> Result<(T, Option<String>), String> {
    service.stop()?;
    let mut saw_stop = false;
    // Resume any panic after the restart attempt so the caller sees the original failure.
    let result = catch_unwind(AssertUnwindSafe(|| {
        if let Err(error) = wait_for_stop(service) {
            // Windows can reject a start while the stop is pending. Allow one more
            // minute for the stop even if individual status queries fail.
            for _ in 0..POLLS {
                if service.status() == Ok(State::Stopped) {
                    saw_stop = true;
                    break;
                }
                service.pause();
            }
            return Err(error);
        }
        saw_stop = true;
        Ok(work())
    }));
    let restart = restart(service, saw_stop)
        .map_err(|e| format!("{e} Run `net start spooler` to restore printing."));
    match result {
        Ok(Ok(value)) => Ok((value, restart.err())),
        Ok(Err(error)) => match restart {
            Ok(()) => Err(error),
            Err(e) => Err(format!("{error} {e}")),
        },
        Err(payload) => {
            if let Err(e) = restart {
                use std::io::Write;
                let _ = writeln!(std::io::stderr(), "{e}");
            }
            resume_unwind(payload)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(Default)]
    struct Fake {
        stopped: bool,
        delay: usize,
        starts: usize,
        polls: usize,
        ignore_early_start: bool,
        report_running: bool,
        fail_start: bool,
        fail_query: bool,
    }

    impl Service for Fake {
        fn stop(&mut self) -> Result<(), String> {
            if !self.stopped && self.delay == 0 {
                self.stopped = true;
            }
            Ok(())
        }

        fn status(&mut self) -> Result<State, String> {
            self.polls += 1;
            if self.fail_query {
                Err("The status query failed.".into())
            } else if self.stopped {
                Ok(State::Stopped)
            } else if self.delay > 0 && !self.report_running {
                Ok(State::Pending)
            } else {
                Ok(State::Running)
            }
        }

        fn start(&mut self) -> Result<(), String> {
            self.starts += 1;
            if self.fail_start || (!self.stopped && !self.ignore_early_start) {
                return Err(format!("Start attempt {} failed.", self.starts));
            }
            self.stopped = false;
            Ok(())
        }

        fn pause(&mut self) {
            if self.delay > 0 {
                self.delay -= 1;
                self.stopped = self.delay == 0;
            }
        }
    }

    #[test]
    fn starts_after_work_even_if_already_stopped() {
        for stopped in [false, true] {
            let mut service = Fake {
                stopped,
                ..Fake::default()
            };
            assert_eq!(with_stopped(&mut service, || 42), Ok((42, None)));
            assert_eq!(service.starts, 1);
            assert!(!service.stopped);
        }
    }

    #[test]
    fn late_stop_skips_work_and_restarts() {
        let mut service = Fake {
            delay: POLLS + 3,
            ..Fake::default()
        };
        let error = with_stopped(&mut service, || panic!()).unwrap_err();
        assert!(error.contains("60 seconds"));
        assert_eq!(service.starts, 1);
        assert_eq!(service.delay, 0);
        assert!(!service.stopped);
    }

    #[test]
    fn retries_an_ineffective_start_after_a_late_stop() {
        let mut service = Fake {
            delay: 2 * POLLS + 3,
            ignore_early_start: true,
            report_running: true,
            ..Fake::default()
        };
        let error = with_stopped(&mut service, || panic!()).unwrap_err();
        assert_eq!(error, TIMEOUT);
        assert_eq!(service.starts, 2);
        assert_eq!(service.delay, 0);
        assert!(service.polls <= 3 * POLLS);
        assert!(matches!(service.status(), Ok(State::Running)));
    }

    #[test]
    fn retries_a_refused_start_after_a_late_stop() {
        let mut service = Fake {
            delay: 2 * POLLS + 3,
            ..Fake::default()
        };
        let error = with_stopped(&mut service, || panic!()).unwrap_err();
        assert_eq!(error, TIMEOUT);
        assert_eq!(service.starts, 2);
        assert!(matches!(service.status(), Ok(State::Running)));
    }

    #[test]
    fn running_before_the_stop_does_not_confirm_recovery() {
        let mut service = Fake {
            delay: 3 * POLLS,
            ignore_early_start: true,
            report_running: true,
            ..Fake::default()
        };
        let error = with_stopped(&mut service, || panic!()).unwrap_err();
        assert!(error.contains("net start spooler"));
        assert_eq!(service.polls, 3 * POLLS);
        assert!(service.stopped);
    }

    #[test]
    fn pending_stop_has_a_bounded_recovery_wait() {
        let mut service = Fake {
            delay: 4 * POLLS,
            ..Fake::default()
        };
        let error = with_stopped(&mut service, || panic!()).unwrap_err();
        assert!(error.contains("net start spooler"));
        assert_eq!(service.starts, 1);
        assert_eq!(service.delay, POLLS);
        assert_eq!(service.polls, 3 * POLLS);
        assert!(error.contains("Start attempt 1 failed."));
    }

    #[test]
    fn repeated_start_failures_return_the_last_error_and_recovery_command() {
        let mut service = Fake {
            fail_start: true,
            ..Fake::default()
        };
        // The work was done, so its result must survive the failed restart.
        let (work, error) = with_stopped(&mut service, || "UNIRES.DLL: disk full").unwrap();
        assert_eq!(work, "UNIRES.DLL: disk full");
        let error = error.unwrap();
        assert!(error.contains("net start spooler"));
        assert_eq!(service.starts, 4);
        assert_eq!(service.polls, 5);
        assert!(error.contains("Start attempt 4 failed."));
    }

    #[test]
    fn failed_query_skips_work_and_attempts_restart() {
        let mut service = Fake {
            fail_query: true,
            ..Fake::default()
        };
        let error = with_stopped(&mut service, || panic!()).unwrap_err();
        assert!(error.contains("net start spooler"));
        assert_eq!(service.starts, 1);
    }

    #[test]
    fn panic_propagates_after_restart() {
        let mut service = Fake::default();
        let result = catch_unwind(AssertUnwindSafe(|| with_stopped(&mut service, || panic!())));
        assert!(result.is_err());
        assert_eq!(service.starts, 1);
        assert!(!service.stopped);
    }
}
