// APCore Protocol — Dependency-free Core observation callback seam (0.35 Core Decoupling)

use std::sync::Arc;

use parking_lot::Mutex;
use serde_json::Value;

use crate::clock::{Clock, SystemClock};

/// Lightweight in-memory observation event emitted by Core primitives.
#[derive(Debug, Clone)]
pub struct ObservationEvent {
    pub event_type: String,
    pub module_id: Option<String>,
    pub payload: Value,
    pub monotonic_ms: i64,
    /// Optional severity for host delivery.
    pub severity: Option<String>,
}

impl ObservationEvent {
    #[must_use]
    pub fn new(event_type: impl Into<String>, module_id: Option<String>, payload: Value) -> Self {
        let now_ms = SystemClock::new().monotonic_ms();
        Self {
            event_type: event_type.into(),
            module_id,
            payload,
            monotonic_ms: now_ms,
            severity: None,
        }
    }

    /// Set the event severity for observers that forward the observation.
    #[must_use]
    pub fn with_severity(mut self, severity: impl Into<String>) -> Self {
        self.severity = Some(severity.into());
        self
    }
}

/// Callback type for dependency-free Core observations.
pub type Observer = Arc<dyn Fn(&ObservationEvent) + Send + Sync>;

/// Thread-safe, fail-safe collection of synchronous Core observers.
#[derive(Default, Clone)]
pub struct ObserverRegistry {
    observers: Arc<Mutex<Vec<(u64, Observer)>>>,
    next_id: Arc<Mutex<u64>>,
}

impl std::fmt::Debug for ObserverRegistry {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ObserverRegistry")
            .field("count", &self.observers.lock().len())
            .finish_non_exhaustive()
    }
}

impl ObserverRegistry {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Register an observer and return its opaque handle ID for removal.
    pub fn add(&self, observer: Observer) -> u64 {
        let mut id_guard = self.next_id.lock();
        *id_guard += 1;
        let id = *id_guard;
        drop(id_guard);
        self.observers.lock().push((id, observer));
        id
    }

    /// Remove a previously registered observer by handle ID.
    ///
    /// Drops any removed observer outside the lock so a custom `Drop` implementation
    /// capturing an `ObserverRegistry` handle cannot deadlock on re-entry.
    pub fn remove(&self, id: u64) -> bool {
        let removed: Vec<Observer> = {
            let mut guard = self.observers.lock();
            let mut extracted = Vec::new();
            let mut idx = 0;
            while idx < guard.len() {
                if guard[idx].0 == id {
                    extracted.push(guard.remove(idx).1);
                } else {
                    idx += 1;
                }
            }
            extracted
        };
        let found = !removed.is_empty();
        drop(removed);
        found
    }

    /// Remove all observers (dropping callbacks outside the lock).
    pub fn clear(&self) {
        let removed = {
            let mut guard = self.observers.lock();
            std::mem::take(&mut *guard)
        };
        drop(removed);
    }

    /// Return the number of active observers.
    #[must_use]
    pub fn count(&self) -> usize {
        self.observers.lock().len()
    }

    /// Deliver `event` to all active observers, catching panics so telemetry
    /// failures never disrupt Core execution or registry transitions.
    pub fn notify(&self, event: &ObservationEvent) {
        let snapshot: Vec<Observer> = self
            .observers
            .lock()
            .iter()
            .map(|(_, obs)| Arc::clone(obs))
            .collect();
        for observer in snapshot {
            let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                observer(event);
            }));
        }
    }
}

#[cfg(test)]
mod clock_tests {
    use super::*;

    #[test]
    fn event_timestamp_uses_system_monotonic_origin() {
        let clock = SystemClock::new();
        while clock.monotonic_ms() < 2 {
            std::thread::yield_now();
        }
        let before = clock.monotonic_ms();
        let event = ObservationEvent::new("test", None, Value::Null);
        let after = clock.monotonic_ms();
        assert!((before..=after).contains(&event.monotonic_ms));
    }
}
