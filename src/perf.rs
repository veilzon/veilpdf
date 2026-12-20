//! Opt-in performance tracing (`VEILPDF_PERF=1`) with monotonic timestamps.
//!
//! Diagnostics are written to stderr and are completely silent unless the
//! environment variable is set.

use std::sync::OnceLock;
use std::time::Instant;

static START: OnceLock<Instant> = OnceLock::new();

pub fn init() {
    let _ = START.get_or_init(Instant::now);
}

pub fn enabled() -> bool {
    matches!(
        std::env::var("VEILPDF_PERF").ok().as_deref(),
        Some("1") | Some("true") | Some("yes")
    )
}

pub fn mark(label: &str) {
    if !enabled() {
        return;
    }
    let start = START.get_or_init(Instant::now);
    let ms = start.elapsed().as_secs_f64() * 1000.0;
    eprintln!("[perf] {ms:8.1} ms  {label}");
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn init_is_idempotent_and_marks_do_not_panic() {
        init();
        init();
        mark("test");
    }
}
