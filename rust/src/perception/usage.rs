// Pure-memory windowed UsageCollector (0.35 Core Contracts §2.7).

use std::collections::{HashMap, VecDeque};
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::clock::{Clock, SystemClock};
use crate::context::Context;
use crate::errors::ModuleError;
use crate::middleware::Middleware;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ModuleUsageStats {
    pub module_id: String,
    pub call_count: u64,
    pub error_count: u64,
    pub total_duration_ms: f64,
    pub avg_duration_ms: f64,
    pub error_rate: f64,
}

#[derive(Debug, Clone, Copy)]
struct UsageSample {
    timestamp_ms: i64,
    is_error: bool,
    duration_ms: f64,
}

const DEFAULT_MAX_SAMPLES_PER_MODULE: usize = 10_000;
const DEFAULT_MAX_MODULES: usize = 10_000;

#[derive(Debug, Default)]
struct UsageState {
    samples: HashMap<String, VecDeque<UsageSample>>,
    order: VecDeque<String>,
}

#[derive(Debug)]
pub struct UsageCollector {
    window_ms: i64,
    max_samples_per_module: usize,
    max_modules: usize,
    clock: Arc<dyn Clock>,
    state: Mutex<UsageState>,
}

impl UsageCollector {
    #[must_use]
    pub fn new(window_ms: i64, clock: Option<Arc<dyn Clock>>) -> Self {
        Self::with_limits(
            window_ms,
            clock,
            DEFAULT_MAX_SAMPLES_PER_MODULE,
            DEFAULT_MAX_MODULES,
        )
    }

    #[must_use]
    pub fn with_limits(
        window_ms: i64,
        clock: Option<Arc<dyn Clock>>,
        max_samples_per_module: usize,
        max_modules: usize,
    ) -> Self {
        assert!(window_ms > 0, "window_ms must be positive");
        Self {
            window_ms,
            max_samples_per_module: max_samples_per_module.max(1),
            max_modules: max_modules.max(1),
            clock: clock.unwrap_or_else(|| Arc::new(SystemClock::new())),
            state: Mutex::new(UsageState::default()),
        }
    }

    fn prune(bucket: &mut VecDeque<UsageSample>, now_ms: i64, window_ms: i64) {
        let cutoff = now_ms - window_ms;
        while let Some(front) = bucket.front() {
            if front.timestamp_ms < cutoff {
                bucket.pop_front();
            } else {
                break;
            }
        }
    }

    pub fn record_call(&self, module_id: &str, is_error: bool, duration_ms: f64) {
        let now_ms = self.clock.monotonic_ms();
        let mut guard = self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if !guard.samples.contains_key(module_id) {
            while guard.samples.len() >= self.max_modules {
                if let Some(oldest) = guard.order.pop_front() {
                    guard.samples.remove(&oldest);
                } else {
                    break;
                }
            }
            guard.order.push_back(module_id.to_string());
        }
        let bucket = guard.samples.entry(module_id.to_string()).or_default();
        bucket.push_back(UsageSample {
            timestamp_ms: now_ms,
            is_error,
            duration_ms,
        });
        Self::prune(bucket, now_ms, self.window_ms);
        while bucket.len() > self.max_samples_per_module {
            bucket.pop_front();
        }
    }

    #[must_use]
    pub fn get_stats(&self, module_id: &str) -> ModuleUsageStats {
        let now_ms = self.clock.monotonic_ms();
        let mut guard = self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let Some(bucket) = guard.samples.get_mut(module_id) else {
            return ModuleUsageStats {
                module_id: module_id.to_string(),
                call_count: 0,
                error_count: 0,
                total_duration_ms: 0.0,
                avg_duration_ms: 0.0,
                error_rate: 0.0,
            };
        };
        Self::prune(bucket, now_ms, self.window_ms);
        let total = bucket.len() as u64;
        if total == 0 {
            guard.samples.remove(module_id);
            guard.order.retain(|id| id != module_id);
            return ModuleUsageStats {
                module_id: module_id.to_string(),
                call_count: 0,
                error_count: 0,
                total_duration_ms: 0.0,
                avg_duration_ms: 0.0,
                error_rate: 0.0,
            };
        }
        let errors = bucket.iter().filter(|s| s.is_error).count() as u64;
        let total_dur: f64 = bucket.iter().map(|s| s.duration_ms).sum();
        #[allow(clippy::cast_precision_loss)]
        let (avg_duration_ms, error_rate) =
            (total_dur / (total as f64), (errors as f64) / (total as f64));
        ModuleUsageStats {
            module_id: module_id.to_string(),
            call_count: total,
            error_count: errors,
            total_duration_ms: total_dur,
            avg_duration_ms,
            error_rate,
        }
    }

    pub fn clear(&self) {
        let mut guard = self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        guard.samples.clear();
        guard.order.clear();
    }
}

const MAX_INFLIGHT_STARTS: usize = 10_000;

#[derive(Debug)]
pub struct UsageMiddleware {
    collector: Arc<UsageCollector>,
    clock: Arc<dyn Clock>,
    starts: Mutex<HashMap<String, VecDeque<i64>>>,
}

impl UsageMiddleware {
    #[must_use]
    pub fn new(collector: Arc<UsageCollector>, clock: Option<Arc<dyn Clock>>) -> Self {
        Self {
            collector,
            clock: clock.unwrap_or_else(|| Arc::new(SystemClock::new())),
            starts: Mutex::new(HashMap::new()),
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
impl Middleware for UsageMiddleware {
    fn name(&self) -> &'static str {
        "perception.usage"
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
        self.collector.record_call(module_id, false, dur);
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
        self.collector.record_call(module_id, true, dur);
        Ok(None)
    }
}
