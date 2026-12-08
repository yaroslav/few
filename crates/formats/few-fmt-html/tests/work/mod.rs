//! The work a test of hostile pages measures.

use std::time::Duration;

/// The CPU time this thread has run for: the work it has done. Other programs
/// keeping the machine busy hold a thread back, which stretches the time on
/// the clock and never this.
pub fn cpu_time() -> Duration {
    #[cfg(unix)]
    {
        let now =
            rustix::time::clock_gettime(rustix::time::ClockId::ThreadCPUTime);
        Duration::try_from(now).expect("a time since the thread started")
    }
    #[cfg(not(unix))]
    {
        // No clock of the thread's own here: the time since the first look.
        static FIRST: std::sync::OnceLock<std::time::Instant> =
            std::sync::OnceLock::new();
        FIRST.get_or_init(std::time::Instant::now).elapsed()
    }
}
