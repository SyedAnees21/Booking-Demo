//! Console logging. Nothing is written to files.

use {
    std::{
        io::{self, IsTerminal},
        panic::{self, PanicHookInfo},
    },
    tracing::{Level, subscriber::SetGlobalDefaultError},
};

/// Starts logging to stdout for the whole process. Fails if it was already
/// started.
pub fn init(level: Level) -> Result<(), SetGlobalDefaultError> {
    let subscriber = tracing_subscriber::fmt()
        .with_max_level(level)
        .with_ansi(io::stdout().is_terminal())
        .with_writer(io::stdout)
        .finish();
    tracing::subscriber::set_global_default(subscriber)?;
    panic::set_hook(Box::new(log_panic));
    Ok(())
}

/// Replaces the standard message on stderr. It runs where the panic happened,
/// so the line has the ID of the request. The panic's own message is left out,
/// because it can contain what a user sent.
fn log_panic(info: &PanicHookInfo<'_>) {
    tracing::error!(
        location = info.location().map(tracing::field::display),
        "panic"
    );
}

#[cfg(test)]
mod tests {
    use {
        super::*,
        crate::test_support::{Logs, TestResult},
        std::thread,
    };

    // The hook is for the whole process, so this one leaves the panics of all
    // other tests to the previous hook.
    #[test]
    #[allow(clippy::panic)]
    fn a_panic_is_logged_with_its_place_but_not_its_message() -> TestResult {
        const THREAD: &str = "panics-on-purpose";
        let previous = panic::take_hook();
        panic::set_hook(Box::new(move |info| {
            if thread::current().name() == Some(THREAD) {
                log_panic(info);
            } else {
                previous(info);
            }
        }));

        let logs = Logs::default();
        let captured = logs.clone();
        let panicked = thread::Builder::new()
            .name(THREAD.to_owned())
            .spawn(move || {
                let _guard = captured.capture(Level::ERROR);
                panic!("{}", "marker-7f3a");
            })?
            .join();
        assert!(panicked.is_err());

        let logs = logs.text();
        assert_eq!(logs.lines().count(), 1, "{logs}");
        assert!(logs.contains("logging.rs:"), "{logs}");
        assert!(!logs.contains("marker-7f3a"), "{logs}");
        Ok(())
    }
}
