//! Pure foundation types of reachshell: no I/O, no async, no clock.
#![forbid(unsafe_code)]

pub mod code;
pub mod exec;
pub mod ids;
pub mod invite;
pub mod limits;
pub mod relay;
pub mod transfer;

/// TEMPORARY.
pub static DIAG_BEGAN: std::sync::OnceLock<std::time::Instant> = std::sync::OnceLock::new();
/// TEMPORARY: a line with the test's clock and the real one.
#[macro_export]
macro_rules! diag {
    ($($t:tt)*) => {{
        let real = std::time::Instant::now();
        let base = *$crate::DIAG_BEGAN.get_or_init(|| real);
        let clock = tokio::time::Instant::now().into_std().saturating_duration_since(base);
        eprintln!("DIAG clock={:.3} real={:.4} {}", clock.as_secs_f64(), real.saturating_duration_since(base).as_secs_f64(), format!($($t)*));
    }};
}
