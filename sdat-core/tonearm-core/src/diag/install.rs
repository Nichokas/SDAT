use std::backtrace::Backtrace;
use std::io::Write;
use std::sync::atomic::{AtomicBool, Ordering};

use log::{LevelFilter, Log, Metadata, Record};

use super::{Level, Via, ingest, redact};

/// Crates whose debug and trace output verbose mode keeps; the rest (hyper, rustls, iroh) would flood the buffer.
const OWN_CRATES: [&str; 3] = ["tonearm_core", "tonearm_ffi", "sdat_desktop"];

fn own(target: &str) -> bool {
    OWN_CRATES.iter().any(|c| target.strip_prefix(c).is_some_and(|rest| rest.is_empty() || rest.starts_with("::")))
}

fn accepts(level: log::Level, target: &str, max: LevelFilter) -> bool {
    level <= max && (level <= log::Level::Info || own(target))
}

/// A dependency's error (rustls failing a certificate, say) comes back to our code as the error it then
/// reports itself: as an error it would reach the sink twice for one failure.
fn level(level: log::Level, target: &str) -> Level {
    if level == log::Level::Error && !own(target) { Level::Warn } else { level.into() }
}

struct Logger;

static LOGGER: Logger = Logger;

impl Log for Logger {
    fn enabled(&self, metadata: &Metadata) -> bool {
        accepts(metadata.level(), metadata.target(), log::max_level())
    }

    fn log(&self, record: &Record) {
        if self.enabled(record.metadata()) {
            ingest(level(record.level(), record.target()), record.target(), &record.args().to_string(), None, Via::Logger);
        }
    }

    fn flush(&self) {}
}

/// Records panics, backtrace included, and prints them to stderr in place of the default hook, which would
/// print the message unredacted. `GLib` callbacks abort on a panic (it cannot unwind through C), so the
/// event is already written when the process dies.
fn install_panic_hook() {
    std::panic::set_hook(Box::new(|info| {
        let message = info.to_string();
        let _ = writeln!(std::io::stderr(), "{}", redact::redact(&message));
        ingest(Level::Error, "panic", &message, Some(Backtrace::force_capture().to_string()), Via::PanicHook);
    }));
}

static OWNS_LOGGER: AtomicBool = AtomicBool::new(false);

/// Whether `log` records reach diagnostics; only then is the `log` max level ours to change.
pub(super) fn owns_logger() -> bool {
    OWNS_LOGGER.load(Ordering::Relaxed)
}

/// Another logger installed first keeps its place and its level; panics and `record` still work.
pub(super) fn install() {
    if log::set_logger(&LOGGER).is_ok() {
        OWNS_LOGGER.store(true, Ordering::Relaxed);
        log::set_max_level(LevelFilter::Info);
    }
    install_panic_hook();
}

#[cfg(test)]
mod tests {
    use log::{Level, LevelFilter};

    use super::{accepts, level};

    #[test]
    fn verbose_keeps_debug_from_own_crates_only() {
        assert!(accepts(Level::Debug, "tonearm_core::api::client", LevelFilter::Debug));
        assert!(accepts(Level::Debug, "sdat_desktop", LevelFilter::Debug));
        assert!(!accepts(Level::Debug, "hyper_util::client", LevelFilter::Debug));
        assert!(!accepts(Level::Debug, "tonearm_corex", LevelFilter::Debug));
        assert!(accepts(Level::Info, "iroh::magicsock", LevelFilter::Debug));
        assert!(!accepts(Level::Debug, "tonearm_core", LevelFilter::Info));
    }

    #[test]
    fn errors_of_dependencies_are_warnings() {
        assert_eq!(level(Level::Error, "rustls_platform_verifier::verification::others"), super::Level::Warn);
        assert_eq!(level(Level::Error, "sdat_desktop::router"), super::Level::Error);
        assert_eq!(level(Level::Warn, "iroh::magicsock"), super::Level::Warn);
    }
}
