//! Everything the process logs, at every level, through `tracing` (the crates
//! of this workspace) and through `log` (russh and tungstenite), in one place.

use std::cell::Cell;
use std::fmt::{self, Write as _};
use std::sync::{Mutex, OnceLock};

use tracing::field::{Field, Visit};
use tracing::span::{Attributes, Id, Record};
use tracing::{Event, Metadata, Subscriber};

static LINES: Mutex<Vec<Line>> = Mutex::new(Vec::new());

thread_local! {
    static LEFT_OUT: Cell<bool> = const { Cell::new(false) };
}

/// While it lives, nothing is captured of its thread.
pub struct LeftOut(());

/// For a test that moves much data and does not look at the log: at trace level
/// the libraries write every byte on the connection, and a test beside it that
/// searches the log would search all of that. A `#[tokio::test]` runs its tasks
/// on its own thread, so no other test loses a line.
pub fn leave_out() -> LeftOut {
    LEFT_OUT.set(true);
    LeftOut(())
}

impl Drop for LeftOut {
    fn drop(&mut self) {
        LEFT_OUT.set(false);
    }
}

/// One event or span, whoever wrote it.
#[derive(Clone, Debug)]
pub struct Line {
    pub target: String,
    /// `TRACE` to `ERROR`; `SPAN` for what a span holds.
    pub level: String,
    pub text: String,
}

impl Line {
    /// Whether a crate of this workspace wrote it, and not a library.
    pub fn is_ours(&self) -> bool {
        self.target.starts_with("reach")
    }
}

/// Starts capturing, once for the whole test process.
pub fn capture() {
    static STARTED: OnceLock<()> = OnceLock::new();
    STARTED.get_or_init(|| {
        tracing::subscriber::set_global_default(Everything).unwrap();
        log::set_logger(&Everything).unwrap();
        log::set_max_level(log::LevelFilter::Trace);
    });
}

/// What has been captured so far, from every test of this process that is not
/// left out.
pub fn lines() -> Vec<Line> {
    LINES.lock().unwrap().clone()
}

fn push(target: &str, level: &str, text: String) {
    if LEFT_OUT.get() {
        return;
    }
    LINES.lock().unwrap().push(Line {
        target: target.to_owned(),
        level: level.to_owned(),
        text,
    });
}

struct Everything;

struct Fields(String);

impl Visit for Fields {
    fn record_debug(&mut self, field: &Field, value: &dyn fmt::Debug) {
        let _ = write!(self.0, " {}={value:?}", field.name());
    }
}

impl Subscriber for Everything {
    fn enabled(&self, _: &Metadata<'_>) -> bool {
        true
    }

    fn new_span(&self, attributes: &Attributes<'_>) -> Id {
        let mut fields = Fields("span".to_owned());
        attributes.record(&mut fields);
        push(attributes.metadata().target(), "SPAN", fields.0);
        Id::from_u64(1)
    }

    fn record(&self, _: &Id, values: &Record<'_>) {
        let mut fields = Fields("span".to_owned());
        values.record(&mut fields);
        push("reach (span values)", "SPAN", fields.0);
    }

    fn record_follows_from(&self, _: &Id, _: &Id) {}

    fn event(&self, event: &Event<'_>) {
        let mut fields = Fields(event.metadata().level().to_string());
        event.record(&mut fields);
        let level = event.metadata().level().to_string();
        push(event.metadata().target(), &level, fields.0);
    }

    fn enter(&self, _: &Id) {}

    fn exit(&self, _: &Id) {}
}

impl log::Log for Everything {
    fn enabled(&self, _: &log::Metadata<'_>) -> bool {
        true
    }

    fn log(&self, record: &log::Record<'_>) {
        let level = record.level().to_string();
        let text = format!("{level} {}", record.args());
        push(record.target(), &level, text);
    }

    fn flush(&self) {}
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_what_is_left_out_is_missing() {
        capture();
        tracing::info!("before");
        let left_out = leave_out();
        tracing::info!("during");
        std::thread::spawn(|| tracing::info!("elsewhere"))
            .join()
            .unwrap();
        drop(left_out);
        tracing::info!("after");
        let texts: Vec<_> = lines()
            .into_iter()
            .filter(|line| line.target.ends_with("logs::tests"))
            .map(|line| line.text)
            .collect();
        assert_eq!(texts.len(), 3, "{texts:?}");
        assert!(!texts.iter().any(|text| text.contains("during")));
    }
}
