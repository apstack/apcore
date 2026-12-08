// APCore Protocol — Injectable Clock abstraction (0.35 Core Contracts §2.6)

use std::sync::atomic::{AtomicI64, Ordering};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use async_trait::async_trait;

static PROCESS_MONOTONIC_ORIGIN: OnceLock<Instant> = OnceLock::new();

fn process_origin() -> Instant {
    *PROCESS_MONOTONIC_ORIGIN.get_or_init(Instant::now)
}

/// Monotonic and optional wall-clock time source with deadline waits.
#[async_trait]
pub trait Clock: Send + Sync + std::fmt::Debug {
    /// Monotonically non-decreasing timestamp in milliseconds.
    fn monotonic_ms(&self) -> i64;
    /// Optional wall-clock UTC timestamp in milliseconds (audit metadata only).
    fn wall_utc_ms(&self) -> Option<i64>;
    /// Suspend until `monotonic_ms() >= deadline_ms`.
    async fn sleep_until_ms(&self, deadline_ms: i64);
}

/// Default production clock backed by `std::time::Instant` and `SystemTime`.
#[derive(Debug)]
pub struct SystemClock {
    origin: Instant,
}

impl Default for SystemClock {
    fn default() -> Self {
        Self::new()
    }
}

impl SystemClock {
    #[must_use]
    pub fn new() -> Self {
        Self {
            origin: process_origin(),
        }
    }
}

#[async_trait]
impl Clock for SystemClock {
    fn monotonic_ms(&self) -> i64 {
        i64::try_from(self.origin.elapsed().as_millis()).unwrap_or(i64::MAX)
    }

    fn wall_utc_ms(&self) -> Option<i64> {
        let dur = SystemTime::now().duration_since(UNIX_EPOCH).ok()?;
        i64::try_from(dur.as_millis()).ok()
    }

    async fn sleep_until_ms(&self, deadline_ms: i64) {
        let remaining = deadline_ms - self.monotonic_ms();
        if let Ok(ms) = u64::try_from(remaining) {
            if ms > 0 {
                tokio::time::sleep(Duration::from_millis(ms)).await;
            }
        }
    }
}

/// Deterministic injectable clock for tests and simulations.
#[derive(Debug)]
pub struct FakeClock {
    monotonic_ms: AtomicI64,
    wall_utc_ms: Mutex<Option<i64>>,
    notify: tokio::sync::Notify,
}

impl FakeClock {
    #[must_use]
    pub fn new(initial_monotonic_ms: i64, initial_wall_utc_ms: Option<i64>) -> Self {
        Self {
            monotonic_ms: AtomicI64::new(initial_monotonic_ms),
            wall_utc_ms: Mutex::new(initial_wall_utc_ms),
            notify: tokio::sync::Notify::new(),
        }
    }

    /// Advance monotonic (and wall clock if present) by non-negative `delta_ms`.
    pub fn advance(&self, delta_ms: i64) -> i64 {
        assert!(
            delta_ms >= 0,
            "FakeClock::advance requires non-negative delta_ms"
        );
        let next = self.monotonic_ms.fetch_add(delta_ms, Ordering::SeqCst) + delta_ms;
        {
            let mut wall = self
                .wall_utc_ms
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if let Some(w) = *wall {
                *wall = Some(w + delta_ms);
            }
        }
        self.notify.notify_waiters();
        next
    }

    pub fn set_wall_utc_ms(&self, wall_utc_ms: Option<i64>) {
        let mut wall = self
            .wall_utc_ms
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        *wall = wall_utc_ms;
    }
}

#[async_trait]
impl Clock for FakeClock {
    fn monotonic_ms(&self) -> i64 {
        self.monotonic_ms.load(Ordering::SeqCst)
    }

    fn wall_utc_ms(&self) -> Option<i64> {
        *self
            .wall_utc_ms
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    async fn sleep_until_ms(&self, deadline_ms: i64) {
        loop {
            let notified = self.notify.notified();
            if self.monotonic_ms() >= deadline_ms {
                return;
            }
            notified.await;
        }
    }
}
