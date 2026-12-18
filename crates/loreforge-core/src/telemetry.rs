//! Logging setup shared by every LoreForge binary.
//!
//! Logs go through the [`tracing`] facade (similar to Python's `logging` module, but with
//! structured key/value fields). Any field whose name suggests a secret or personal data is
//! written as [`REDACTED`], so a careless `tracing::info!(password = %pw)` cannot leak the value.
//!
//! The log level comes from the [`LOG_FILTER_ENV`] environment variable using `EnvFilter`
//! syntax (for example `LOREFORGE_LOG=debug` or `LOREFORGE_LOG=loreforge_core=trace`).

use std::fmt;
use std::io;
use std::sync::LazyLock;

use aho_corasick::{AhoCorasick, AhoCorasickKind, MatchKind};
use thiserror::Error;
use tracing::Subscriber;
use tracing::field::Field;
use tracing::level_filters::LevelFilter;
use tracing_subscriber::EnvFilter;
use tracing_subscriber::field::MakeExt;
use tracing_subscriber::filter::FromEnvError;
use tracing_subscriber::fmt::MakeWriter;
use tracing_subscriber::fmt::format::{Writer, debug_fn};

/// Environment variable that overrides the log filter.
pub const LOG_FILTER_ENV: &str = "LOREFORGE_LOG";

/// Text written in place of a sensitive field's value.
pub const REDACTED: &str = "[REDACTED]";

/// Substrings (matched case-insensitively) that mark a field name as sensitive.
///
/// `"author"` is deliberately not covered: book authors are library data, not personal data.
const SENSITIVE_FIELD_MARKERS: [&str; 12] = [
    "password",
    "passwd",
    "secret",
    "token",
    "api_key",
    "apikey",
    "authorization",
    "cookie",
    "credential",
    "email",
    "session",
    "phone",
];

/// Matcher that finds any [`SENSITIVE_FIELD_MARKERS`] entry in one pass over a field name.
///
/// `LazyLock` builds it on first use and then shares it between threads (like a module-level
/// cached value in Python). A DFA trades a few KB of memory for the fastest per-byte matching.
static SENSITIVE_FIELD_MATCHER: LazyLock<AhoCorasick> = LazyLock::new(|| {
    AhoCorasick::builder()
        .ascii_case_insensitive(true)
        .match_kind(MatchKind::LeftmostFirst)
        .kind(Some(AhoCorasickKind::DFA))
        .build(SENSITIVE_FIELD_MARKERS)
        .expect("sensitive field markers are short literals and always build")
});

/// Errors raised while installing the global logger.
#[derive(Debug, Error)]
pub enum TelemetryError {
    /// The [`LOG_FILTER_ENV`] variable holds a filter that cannot be parsed.
    #[error("invalid log filter in {LOG_FILTER_ENV}")]
    InvalidFilter(#[from] FromEnvError),
    /// Another global logger was installed first (logging can only be set up once per process).
    #[error("a global logger is already installed")]
    AlreadyInitialized(#[from] tracing::subscriber::SetGlobalDefaultError),
}

/// Report whether a log field name refers to a secret or personal data.
///
/// The check is a case-insensitive substring match against a fixed list of markers. It scans the
/// name once and never allocates, because it runs for every field of every log event.
///
/// # Arguments
///
/// * `name` - The field name as written at the log call site, e.g. `user_email`.
///
/// # Returns
///
/// `true` when the value of this field must not be written to the log.
///
/// # Examples
///
/// ```
/// use loreforge_core::telemetry::is_sensitive_field;
///
/// assert!(is_sensitive_field("smtp_Password"));
/// assert!(!is_sensitive_field("author"));
/// ```
#[must_use]
pub fn is_sensitive_field(name: &str) -> bool {
    SENSITIVE_FIELD_MATCHER.is_match(name)
}

/// Write one log field, replacing the value of sensitive fields with [`REDACTED`].
///
/// `message` is the implicit field that holds the event's text, so it is written without a key,
/// matching the default `tracing` output.
fn write_field(writer: &mut Writer<'_>, field: &Field, value: &dyn fmt::Debug) -> fmt::Result {
    match field.name() {
        "message" => write!(writer, "{value:?}"),
        name if is_sensitive_field(name) => write!(writer, "{name}={REDACTED}"),
        name => write!(writer, "{name}={value:?}"),
    }
}

/// Build a log subscriber that filters with `filter`, redacts sensitive fields, and writes to
/// `writer`.
///
/// [`init`] uses this with standard error; tests and benchmarks pass their own writer.
///
/// # Arguments
///
/// * `filter` - Which events to keep, e.g. `EnvFilter::new("info")`.
/// * `writer` - Where formatted lines go. Any [`MakeWriter`] works, including `std::io::stderr`
///   and `std::io::sink`.
///
/// # Returns
///
/// A subscriber ready for [`tracing::subscriber::set_global_default`] or
/// [`tracing::subscriber::with_default`].
///
/// # Examples
///
/// ```
/// use loreforge_core::telemetry::subscriber;
/// use tracing_subscriber::EnvFilter;
///
/// let quiet = subscriber(EnvFilter::new("warn"), std::io::sink);
/// tracing::subscriber::with_default(quiet, || tracing::warn!(token = "abc", "hidden"));
/// ```
pub fn subscriber<W>(filter: EnvFilter, writer: W) -> impl Subscriber + Send + Sync + 'static
where
    // `for<'w>` (a "higher-ranked" bound) means: usable with a borrow of any lifetime.
    W: for<'w> MakeWriter<'w> + Send + Sync + 'static,
{
    tracing_subscriber::fmt()
        .with_env_filter(filter)
        .with_writer(writer)
        .fmt_fields(debug_fn(write_field).delimited(" "))
        .finish()
}

/// Install the process-wide logger, writing redacted log lines to standard error.
///
/// Call once at the start of `main`. The [`LOG_FILTER_ENV`] variable, when set, overrides
/// `default_level`.
///
/// # Arguments
///
/// * `default_level` - Level used when [`LOG_FILTER_ENV`] is unset, e.g. `LevelFilter::INFO`.
///
/// # Errors
///
/// Returns [`TelemetryError::InvalidFilter`] if [`LOG_FILTER_ENV`] cannot be parsed, and
/// [`TelemetryError::AlreadyInitialized`] if a global logger was already installed.
///
/// # Examples
///
/// ```no_run
/// use tracing::level_filters::LevelFilter;
///
/// loreforge_core::telemetry::init(LevelFilter::INFO)?;
/// # Ok::<(), loreforge_core::telemetry::TelemetryError>(())
/// ```
pub fn init(default_level: LevelFilter) -> Result<(), TelemetryError> {
    let filter = EnvFilter::builder()
        .with_default_directive(default_level.into())
        .with_env_var(LOG_FILTER_ENV)
        .from_env()?;
    tracing::subscriber::set_global_default(subscriber(filter, io::stderr))?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::sync::{Arc, Mutex, PoisonError};

    use super::*;

    /// In-memory log sink so tests can read what was written.
    #[derive(Clone, Default)]
    struct CapturedLog(Arc<Mutex<Vec<u8>>>);

    impl CapturedLog {
        fn contents(&self) -> String {
            let bytes = self.0.lock().unwrap_or_else(PoisonError::into_inner);
            String::from_utf8_lossy(&bytes).into_owned()
        }
    }

    impl io::Write for CapturedLog {
        fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
            self.0
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .extend_from_slice(buf);
            Ok(buf.len())
        }

        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    impl<'w> MakeWriter<'w> for CapturedLog {
        type Writer = Self;

        fn make_writer(&'w self) -> Self::Writer {
            self.clone()
        }
    }

    fn capture(filter: &str, log: impl FnOnce()) -> String {
        let sink = CapturedLog::default();
        let subscriber = subscriber(EnvFilter::new(filter), sink.clone());
        tracing::subscriber::with_default(subscriber, log);
        sink.contents()
    }

    #[test]
    fn sensitive_names_match_case_insensitively_and_as_substrings() {
        for name in [
            "password",
            "SMTP_PASSWORD",
            "user_email",
            "api_key",
            "session_id",
        ] {
            assert!(is_sensitive_field(name), "{name} should be sensitive");
        }
    }

    #[test]
    fn library_fields_are_not_sensitive() {
        for name in [
            "author", "title", "series", "isbn", "narrator", "path", "", "pass",
        ] {
            assert!(!is_sensitive_field(name), "{name} should not be sensitive");
        }
    }

    #[test]
    fn sensitive_values_are_redacted() {
        let output = capture("info", || {
            tracing::info!(password = "hunter2", user_email = "a@b.c", "signed in");
        });

        assert!(!output.contains("hunter2"), "{output}");
        assert!(!output.contains("a@b.c"), "{output}");
        assert!(output.contains(&format!("password={REDACTED}")), "{output}");
        assert!(output.contains("signed in"), "{output}");
    }

    #[test]
    fn ordinary_values_are_kept() {
        let output = capture("info", || {
            tracing::info!(title = "Dune", count = 3, "imported");
        });

        assert!(output.contains(r#"title="Dune" count=3"#), "{output}");
        assert!(output.contains("imported"), "{output}");
    }

    #[test]
    fn events_below_the_filter_are_dropped() {
        let output = capture("warn", || tracing::info!("not shown"));

        assert!(output.is_empty(), "{output}");
    }

    #[test]
    fn second_init_reports_already_initialized() {
        let first = init(LevelFilter::OFF);
        let second = init(LevelFilter::OFF);

        assert!(first.is_ok());
        assert!(matches!(second, Err(TelemetryError::AlreadyInitialized(_))));
    }
}
