// Pure-memory ThresholdAlertObserver with hysteresis and callback hook (0.35 Core Contracts §2.7).

use std::collections::{HashMap, HashSet, VecDeque};
use std::fmt;
use std::sync::{Arc, Mutex};

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::clock::{Clock, SystemClock};
use crate::resources::OutcomeObserver;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AlertMetric {
    ErrorRate,
    LatencyMs,
}

impl AlertMetric {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::ErrorRate => "error_rate",
            Self::LatencyMs => "latency_ms",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AlertState {
    Firing,
    Recovered,
}

impl AlertState {
    #[must_use]
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Firing => "firing",
            Self::Recovered => "recovered",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AlertThreshold {
    pub error_rate_threshold: Option<f64>,
    pub clear_threshold: Option<f64>,
    pub latency_ms_threshold: Option<f64>,
    pub min_samples: usize,
    pub hysteresis_ratio: f64,
}

impl Default for AlertThreshold {
    fn default() -> Self {
        Self {
            error_rate_threshold: None,
            clear_threshold: None,
            latency_ms_threshold: None,
            min_samples: 1,
            hysteresis_ratio: 0.8,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AlertEvent {
    pub module_id: String,
    pub metric: AlertMetric,
    pub value: f64,
    pub threshold: f64,
    pub state: AlertState,
    pub monotonic_ms: i64,
}

const DEFAULT_MAX_MODULES: usize = 10_000;

type AlertCallback = Arc<dyn Fn(AlertEvent) + Send + Sync>;

#[derive(Debug, Default)]
struct AlertSampleState {
    samples: HashMap<String, VecDeque<(bool, f64)>>,
    order: VecDeque<String>,
}

pub struct ThresholdAlertObserver {
    threshold: AlertThreshold,
    window_size: usize,
    max_modules: usize,
    clock: Arc<dyn Clock>,
    on_alert: Option<AlertCallback>,
    samples: Mutex<AlertSampleState>,
    firing: Mutex<HashSet<(String, &'static str)>>,
}

impl fmt::Debug for ThresholdAlertObserver {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ThresholdAlertObserver")
            .field("threshold", &self.threshold)
            .field("window_size", &self.window_size)
            .finish_non_exhaustive()
    }
}

impl ThresholdAlertObserver {
    #[must_use]
    pub fn new(
        threshold: AlertThreshold,
        window_size: usize,
        clock: Option<Arc<dyn Clock>>,
        on_alert: Option<AlertCallback>,
    ) -> Self {
        Self::with_max_modules(threshold, window_size, clock, on_alert, DEFAULT_MAX_MODULES)
    }

    #[must_use]
    pub fn with_max_modules(
        threshold: AlertThreshold,
        window_size: usize,
        clock: Option<Arc<dyn Clock>>,
        on_alert: Option<AlertCallback>,
        max_modules: usize,
    ) -> Self {
        Self {
            threshold,
            window_size: window_size.max(1),
            max_modules: max_modules.max(1),
            clock: clock.unwrap_or_else(|| Arc::new(SystemClock::new())),
            on_alert,
            samples: Mutex::new(AlertSampleState::default()),
            firing: Mutex::new(HashSet::new()),
        }
    }

    pub fn record_outcome(&self, module_id: &str, is_error: bool, duration_ms: f64) {
        let now_ms = self.clock.monotonic_ms();
        let events = {
            let mut state = self
                .samples
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let mut firing = self
                .firing
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if !state.samples.contains_key(module_id) {
                while state.samples.len() >= self.max_modules {
                    if let Some(oldest) = state.order.pop_front() {
                        state.samples.remove(&oldest);
                        firing.retain(|(mid, _)| mid != &oldest);
                    } else {
                        break;
                    }
                }
                state.order.push_back(module_id.to_string());
            }
            let bucket = state.samples.entry(module_id.to_string()).or_default();
            bucket.push_back((is_error, duration_ms));
            while bucket.len() > self.window_size {
                bucket.pop_front();
            }
            if bucket.len() < self.threshold.min_samples {
                return;
            }
            #[allow(clippy::cast_precision_loss)]
            let total = bucket.len() as f64;
            #[allow(clippy::cast_precision_loss)]
            let errors = bucket.iter().filter(|(e, _)| *e).count() as f64;
            let avg_dur = bucket.iter().map(|(_, d)| *d).sum::<f64>() / total;
            let mut out = Vec::new();

            if let Some(err_thr) = self.threshold.error_rate_threshold {
                let rate = errors / total;
                let key = (module_id.to_string(), "error_rate");
                let recovery = self
                    .threshold
                    .clear_threshold
                    .unwrap_or(err_thr * self.threshold.hysteresis_ratio);
                if !firing.contains(&key) && rate >= err_thr {
                    firing.insert(key);
                    out.push(AlertEvent {
                        module_id: module_id.to_string(),
                        metric: AlertMetric::ErrorRate,
                        value: rate,
                        threshold: err_thr,
                        state: AlertState::Firing,
                        monotonic_ms: now_ms,
                    });
                } else if firing.contains(&key) && rate <= recovery {
                    firing.remove(&key);
                    out.push(AlertEvent {
                        module_id: module_id.to_string(),
                        metric: AlertMetric::ErrorRate,
                        value: rate,
                        threshold: err_thr,
                        state: AlertState::Recovered,
                        monotonic_ms: now_ms,
                    });
                }
            }

            if let Some(lat_thr) = self.threshold.latency_ms_threshold {
                let key = (module_id.to_string(), "latency_ms");
                let recovery = lat_thr * self.threshold.hysteresis_ratio;
                if !firing.contains(&key) && avg_dur >= lat_thr {
                    firing.insert(key);
                    out.push(AlertEvent {
                        module_id: module_id.to_string(),
                        metric: AlertMetric::LatencyMs,
                        value: avg_dur,
                        threshold: lat_thr,
                        state: AlertState::Firing,
                        monotonic_ms: now_ms,
                    });
                } else if firing.contains(&key) && avg_dur <= recovery {
                    firing.remove(&key);
                    out.push(AlertEvent {
                        module_id: module_id.to_string(),
                        metric: AlertMetric::LatencyMs,
                        value: avg_dur,
                        threshold: lat_thr,
                        state: AlertState::Recovered,
                        monotonic_ms: now_ms,
                    });
                }
            }
            out
        };

        if let Some(cb) = &self.on_alert {
            for ev in events {
                let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| cb(ev)));
            }
        }
    }
}

impl OutcomeObserver for ThresholdAlertObserver {
    fn observe(&self, redacted_outcome: &Value) {
        let Some(module_id) = redacted_outcome.get("module_id").and_then(Value::as_str) else {
            return;
        };
        let module_outcome = redacted_outcome
            .get("module_outcome")
            .and_then(Value::as_str);
        let is_error = module_outcome != Some("ok")
            || redacted_outcome
                .get("error_code")
                .and_then(Value::as_str)
                .is_some();
        let duration_ms = redacted_outcome
            .get("duration_ms")
            .and_then(Value::as_f64)
            .unwrap_or(0.0);
        self.record_outcome(module_id, is_error, duration_ms);
    }
}
