//! Everything the process logs, at every level, through `tracing` (the crates
//! of this workspace) and through `log` (russh and tungstenite), in one place.

use std::fmt::{self, Write as _};
use std::sync::{Mutex, OnceLock};

use tracing::field::{Field, Visit};
use tracing::span::{Attributes, Id, Record};
use tracing::{Event, Metadata, Subscriber};

static LINES: Mutex<Vec<Line>> = Mutex::new(Vec::new());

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

/// What has been captured so far, from every test of this process.
pub fn lines() -> Vec<Line> {
    LINES.lock().unwrap().clone()
}

fn push(target: &str, level: &str, text: String) {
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
