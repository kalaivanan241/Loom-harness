//! Limits for one runtime and one invocation, and the CPU budget the
//! interrupt handler enforces.

use std::future::Future;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

const MB: usize = 1024 * 1024;

/// Limits that hold for a runtime's whole life.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RuntimeLimits {
    pub memory: usize,
    pub stack: usize,
}

impl Default for RuntimeLimits {
    fn default() -> Self {
        Self {
            memory: 64 * MB,
            stack: MB,
        }
    }
}

/// Limits for one invocation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InvocationLimits {
    /// Time spent running JS. Time waiting for host calls does not count.
    pub cpu: Duration,
    /// Time for the whole invocation, host calls included.
    pub wall: Duration,
    pub host_calls: u32,
}

impl InvocationLimits {
    /// `before_*`, `after_save`, `on_submit`, `on_cancel`: these hold the
    /// document's row locks, so they get the shortest wall clock.
    pub const IN_TRANSACTION: Self = Self {
        cpu: Duration::from_secs(2),
        wall: Duration::from_secs(5),
        host_calls: 500,
    };
    /// Routes, service calls and `after_commit` hooks.
    pub const INTERACTIVE: Self = Self {
        cpu: Duration::from_secs(2),
        wall: Duration::from_secs(10),
        host_calls: 500,
    };
    /// Jobs, schedules and migrations.
    pub const BACKGROUND: Self = Self {
        cpu: Duration::from_secs(60),
        wall: Duration::from_secs(300),
        host_calls: 500,
    };
    /// `setup(ctx)`, run once per runtime.
    pub const SETUP: Self = Self {
        cpu: Duration::from_secs(2),
        wall: Duration::from_secs(10),
        host_calls: 1000,
    };
}

/// Why the interrupt handler stopped JS.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Stop {
    Cpu,
    Cancelled,
    HostCalls,
}

/// CPU time used by one invocation. It counts only while the runtime is being
/// polled, which is the only time QuickJS runs, so waiting on a host call
/// costs nothing however many calls are pending.
#[derive(Default)]
pub(crate) struct Budget {
    state: Mutex<BudgetState>,
}

#[derive(Default)]
struct BudgetState {
    limit: Duration,
    used: Duration,
    since: Option<Instant>,
    cancel: Option<Arc<AtomicBool>>,
    stop: Option<Stop>,
}

impl Budget {
    pub fn start(&self, limit: Duration, cancel: Option<Arc<AtomicBool>>) {
        *self.lock() = BudgetState {
            limit,
            cancel,
            ..BudgetState::default()
        };
    }

    /// Called by the interrupt handler: true stops JS.
    pub fn check(&self) -> bool {
        let mut s = self.lock();
        if s.stop.is_some() {
            return true;
        }
        if s.cancel.as_ref().is_some_and(|c| c.load(Ordering::Relaxed)) {
            s.stop = Some(Stop::Cancelled);
            return true;
        }
        let used = s.used + s.since.map(|t| t.elapsed()).unwrap_or_default();
        if used > s.limit {
            s.stop = Some(Stop::Cpu);
            return true;
        }
        false
    }

    pub fn halt(&self, why: Stop) {
        self.lock().stop.get_or_insert(why);
    }

    pub fn stopped(&self) -> Option<Stop> {
        self.lock().stop
    }

    pub fn limit(&self) -> Duration {
        self.lock().limit
    }

    #[cfg(test)]
    pub fn used(&self) -> Duration {
        self.lock().used
    }

    /// Poll `fut`, counting the time spent inside each poll.
    pub fn timed<'a, F: Future + 'a>(&'a self, fut: F) -> impl Future<Output = F::Output> + 'a {
        let mut fut = Box::pin(fut);
        std::future::poll_fn(move |cx| {
            self.lock().since = Some(Instant::now());
            let out = fut.as_mut().poll(cx);
            let mut s = self.lock();
            if let Some(t) = s.since.take() {
                s.used += t.elapsed();
            }
            out
        })
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, BudgetState> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn time_between_polls_is_not_counted() {
        let b = Budget::default();
        b.start(Duration::from_millis(50), None);
        b.timed(tokio::time::sleep(Duration::from_millis(120)))
            .await;
        assert!(b.used() < Duration::from_millis(20), "{:?}", b.used());
        assert!(!b.check());
    }

    #[test]
    fn a_cancel_flag_stops_js() {
        let b = Budget::default();
        let cancel = Arc::new(AtomicBool::new(false));
        b.start(Duration::from_secs(10), Some(cancel.clone()));
        assert!(!b.check());
        cancel.store(true, Ordering::Relaxed);
        assert!(b.check());
        assert_eq!(b.stopped(), Some(Stop::Cancelled));
    }
}
