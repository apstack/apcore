// Pure-memory ThresholdAlertMiddleware with hysteresis and callback hook (0.35 Core Contracts §2.7).

use std::collections::{HashMap, HashSet, VecDeque};
use std::fmt;
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::clock::{Clock, SystemClock};
use crate::context::Context;
use crate::errors::ModuleError;
use crate::middleware::Middleware;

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
const MAX_INFLIGHT_STARTS: usize = 10_000;

type AlertCallback = Arc<dyn Fn(AlertEvent) + Send + Sync>;

#[derive(Debug, Default)]
struct AlertSampleState {
    samples: HashMap<String, VecDeque<(bool, f64)>>,
    order: VecDeque<String>,
}

pub struct ThresholdAlertMiddleware {
    threshold: AlertThreshold,
    window_size: usize,
    max_modules: usize,
    clock: Arc<dyn Clock>,
    on_alert: Option<AlertCallback>,
    samples: Mutex<AlertSampleState>,
    firing: Mutex<HashSet<(String, &'static str)>>,
    starts: Mutex<HashMap<String, VecDeque<i64>>>,
}

impl fmt::Debug for ThresholdAlertMiddleware {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ThresholdAlertMiddleware")
            .field("threshold", &self.threshold)
            .field("window_size", &self.window_size)
            .finish_non_exhaustive()
    }
}

impl ThresholdAlertMiddleware {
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
            starts: Mutex::new(HashMap::new()),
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
                cb(ev);
            }
        }
    }

    fn pop_duration(&self, ctx: &Context<Value>) -> f64 {
        if let Some(dur) = ctx
            .data
            .read()
            .get("_apcore.governed.duration_ms")
            .and_then(Value::as_f64)
        {
            return dur.max(0.0);
        }
        let now = self.clock.monotonic_ms();
        let mut guard = self
            .starts
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let start = if let Some(queue) = guard.get_mut(&ctx.trace_id) {
            let val = queue.pop_front();
            if queue.is_empty() {
                guard.remove(&ctx.trace_id);
            }
            val.unwrap_or(now)
        } else {
            now
        };
        #[allow(clippy::cast_precision_loss)]
        let dur = (now - start).max(0) as f64;
        dur
    }
}

#[async_trait]
impl Middleware for ThresholdAlertMiddleware {
    fn name(&self) -> &'static str {
        "perception.threshold_alert"
    }

    async fn before(
        &self,
        _module_id: &str,
        _inputs: Value,
        ctx: &Context<Value>,
    ) -> Result<Option<Value>, ModuleError> {
        let mut guard = self
            .starts
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if guard.len() >= MAX_INFLIGHT_STARTS && !guard.contains_key(&ctx.trace_id) {
            if let Some(evict_key) = guard.keys().next().cloned() {
                guard.remove(&evict_key);
            }
        }
        let queue = guard.entry(ctx.trace_id.clone()).or_default();
        if queue.len() >= 64 {
            queue.pop_front();
        }
        queue.push_back(self.clock.monotonic_ms());
        Ok(None)
    }

    async fn after(
        &self,
        module_id: &str,
        _inputs: Value,
        _output: Value,
        ctx: &Context<Value>,
    ) -> Result<Option<Value>, ModuleError> {
        let dur = self.pop_duration(ctx);
        self.record_outcome(module_id, false, dur);
        Ok(None)
    }

    async fn on_error(
        &self,
        module_id: &str,
        _inputs: Value,
        _error: &ModuleError,
        ctx: &Context<Value>,
    ) -> Result<Option<Value>, ModuleError> {
        let dur = self.pop_duration(ctx);
        self.record_outcome(module_id, true, dur);
        Ok(None)
    }
}
