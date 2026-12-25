//! What an installation run is asked to do and what it did.
//!
//! Platform independent, so it is tested on the host.

use crate::driver_files::DriverAddOptions;

/// How to run an installation. The default is a plain install.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct InstallOptions {
    pub driver: DriverAddOptions,
    /// Never ask a question, not even at a terminal. Every question counts as
    /// answered with no. For the caller, because the library never asks: see
    /// [`InstallOptions::may_ask`].
    pub non_interactive: bool,
    /// The run fails when fewer printers than this have a queue at the end.
    /// What could be installed stays installed, so a deployment tool can
    /// simply run the installer again later.
    pub expected_printers: Option<usize>,
}

impl InstallOptions {
    /// Whether the caller may ask the user a question. `terminal` tells
    /// whether somebody can answer.
    pub fn may_ask(&self, terminal: bool) -> bool {
        terminal && !self.non_interactive
    }
}

/// Result of an installation run.
#[derive(Debug, Default, Clone)]
pub struct InstallReport {
    /// Drivers this run added.
    pub drivers: Vec<String>,
    /// Drivers that were already installed and stay as they are.
    pub kept_drivers: Vec<String>,
    /// Queues created or (already present for the printer's port) kept.
    pub queues: Vec<String>,
    /// The part of `queues` that was already present.
    pub kept_queues: Vec<String>,
    /// Things that worked, but differently than one might expect.
    pub warnings: Vec<String>,
    pub errors: Vec<String>,
    /// An installed driver stopped the run because this version cannot use
    /// it. The errors tell what to do.
    pub driver_refused: bool,
}

impl InstallReport {
    pub fn ok(&self) -> bool {
        self.errors.is_empty()
    }

    /// Add an error if fewer queues are ready than `options` expects. After
    /// another error the printers are probably not the reason, so the advice to
    /// check them is left out.
    pub fn check_expected_printers(&mut self, options: &InstallOptions) {
        let Some(expected) = options.expected_printers else {
            return;
        };
        // Two printers never share a port, so each has a queue of its own.
        let ready = self.queues.len();
        if ready < expected {
            let advice = if self.errors.is_empty() {
                " Check that every printer is connected and switched on, then run install again."
            } else {
                ""
            };
            self.errors.push(format!(
                "{ready} of {expected} expected printers have a queue.{advice}"
            ));
        }
    }

    pub fn summary(&self) -> String {
        let mut out = String::new();
        for driver in &self.drivers {
            out.push_str(&format!("driver: {driver}\n"));
        }
        for driver in &self.kept_drivers {
            out.push_str(&format!(
                "Driver {driver} was already installed and was kept.\n"
            ));
        }
        for queue in &self.queues {
            out.push_str(&format!("queue: {queue}\n"));
        }
        for warning in &self.warnings {
            out.push_str(&format!("warning: {warning}\n"));
        }
        for error in &self.errors {
            out.push_str(&format!("error: {error}\n"));
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::driver_files::DEFAULT_DRIVER_ADD;

    #[test]
    fn the_default_is_a_plain_install() {
        let options = InstallOptions::default();
        assert_eq!(options.driver, DEFAULT_DRIVER_ADD);
        assert!(options.may_ask(true) && !options.may_ask(false));
        let mut report = InstallReport::default();
        report.check_expected_printers(&options);
        assert!(report.ok());
    }

    #[test]
    fn an_unattended_run_never_asks() {
        let options = InstallOptions {
            non_interactive: true,
            ..InstallOptions::default()
        };
        assert!(!options.may_ask(true) && !options.may_ask(false));
    }

    #[test]
    fn missing_printers_fail_the_run_but_keep_its_results() {
        let options = InstallOptions {
            expected_printers: Some(2),
            ..InstallOptions::default()
        };
        let mut report = InstallReport {
            queues: vec!["Bar".into()],
            ..InstallReport::default()
        };
        report.check_expected_printers(&options);
        assert!(!report.ok());
        let summary = report.summary();
        assert!(
            summary.starts_with("queue: Bar\nerror: 1 of 2 expected"),
            "{summary}"
        );
        assert!(summary.contains("switched on"), "{summary}");
        // A run that stopped for another reason must not blame the printers.
        let mut stopped = InstallReport {
            errors: vec!["Another installation is running.".into()],
            ..InstallReport::default()
        };
        stopped.check_expected_printers(&options);
        assert_eq!(stopped.errors.len(), 2);
        assert!(stopped.errors[1].starts_with("0 of 2 expected"));
        assert!(!stopped.errors[1].contains("switched on"));
        // More printers than expected are fine.
        report.errors.clear();
        report.queues = vec!["Bar".into(), "Kitchen".into(), "Till".into()];
        report.check_expected_printers(&options);
        assert!(report.ok());
    }
}
