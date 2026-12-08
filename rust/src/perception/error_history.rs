// Pure-memory bounded ErrorHistory (0.35 Core Contracts §2.7).

use std::collections::VecDeque;
use std::fmt::Write as _;
use std::sync::{Arc, LazyLock, Mutex};

use async_trait::async_trait;
use regex::Regex;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};

use crate::clock::{Clock, SystemClock};
use crate::context::Context;
use crate::errors::ModuleError;
use crate::middleware::Middleware;

static UUID_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}")
        .expect("valid uuid regex")
});
static TIMESTAMP_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"\d{4}-\d{2}-\d{2}(?:[T ]\d{2}:\d{2}:\d{2}(?:\.\d+)?(?:Z|[+-]\d{2}:?\d{2})?)?")
        .expect("valid timestamp regex")
});
static NUMERIC_ID_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\b\d{4,}\b").expect("valid numeric id regex"));

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ErrorHistoryEntry {
    pub error_code: String,
    pub module_id: String,
    pub message: String,
    pub fingerprint: String,
    pub count: u64,
    pub first_seen_ms: i64,
    pub last_seen_ms: i64,
}

#[derive(Debug)]
pub struct ErrorHistory {
    max_entries: usize,
    clock: Arc<dyn Clock>,
    entries: Mutex<VecDeque<ErrorHistoryEntry>>,
}

fn normalize_message(message: &str) -> String {
    let step1 = UUID_RE.replace_all(message, "<UUID>");
    let step2 = TIMESTAMP_RE.replace_all(&step1, "<TIMESTAMP>");
    let step3 = NUMERIC_ID_RE.replace_all(&step2, "<ID>");
    step3.trim().to_lowercase()
}

/// Compute the canonical SHA-256 error fingerprint matching Python and TypeScript.
#[must_use]
pub fn compute_error_fingerprint(error_code: &str, module_id: &str, message: &str) -> String {
    let normalized = normalize_message(message);
    let payload = format!("{error_code}:{module_id}:{normalized}");
    let digest = Sha256::digest(payload.as_bytes());
    let mut hex = String::with_capacity(64);
    for byte in digest {
        let _ = write!(hex, "{byte:02x}");
    }
    hex
}

impl ErrorHistory {
    #[must_use]
    pub fn new(max_entries: usize, clock: Option<Arc<dyn Clock>>) -> Self {
        assert!(max_entries > 0, "max_entries must be positive");
        Self {
            max_entries,
            clock: clock.unwrap_or_else(|| Arc::new(SystemClock::new())),
            entries: Mutex::new(VecDeque::new()),
        }
    }

    pub fn record(
        &self,
        error_code: impl Into<String>,
        module_id: impl Into<String>,
        message: impl Into<String>,
        fingerprint: Option<String>,
    ) -> ErrorHistoryEntry {
        let error_code = error_code.into();
        let module_id = module_id.into();
        let message = message.into();
        let fp = fingerprint
            .unwrap_or_else(|| compute_error_fingerprint(&error_code, &module_id, &message));
        let now_ms = self.clock.monotonic_ms();

        let mut guard = self
            .entries
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(existing) = guard.iter_mut().find(|e| e.fingerprint == fp) {
            existing.count += 1;
            existing.last_seen_ms = now_ms;
            return existing.clone();
        }
        while guard.len() >= self.max_entries {
            guard.pop_front();
        }
        let entry = ErrorHistoryEntry {
            error_code,
            module_id,
            message,
            fingerprint: fp,
            count: 1,
            first_seen_ms: now_ms,
            last_seen_ms: now_ms,
        };
        guard.push_back(entry.clone());
        entry
    }

    #[must_use]
    pub fn list_entries(&self, module_id: Option<&str>) -> Vec<ErrorHistoryEntry> {
        let guard = self
            .entries
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        match module_id {
            None => guard.iter().cloned().collect(),
            Some(mid) => guard
                .iter()
                .filter(|e| e.module_id == mid)
                .cloned()
                .collect(),
        }
    }

    pub fn clear(&self) {
        self.entries
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clear();
    }

    #[must_use]
    pub fn len(&self) -> usize {
        self.entries
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .len()
    }

    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

#[derive(Debug)]
pub struct ErrorHistoryPerceptionMiddleware {
    history: Arc<ErrorHistory>,
}

impl ErrorHistoryPerceptionMiddleware {
    #[must_use]
    pub fn new(history: Arc<ErrorHistory>) -> Self {
        Self { history }
    }
}

#[async_trait]
impl Middleware for ErrorHistoryPerceptionMiddleware {
    fn name(&self) -> &'static str {
        "perception.error_history"
    }

    async fn before(
        &self,
        _module_id: &str,
        _inputs: Value,
        _ctx: &Context<Value>,
    ) -> Result<Option<Value>, ModuleError> {
        Ok(None)
    }

    async fn after(
        &self,
        _module_id: &str,
        _inputs: Value,
        _output: Value,
        _ctx: &Context<Value>,
    ) -> Result<Option<Value>, ModuleError> {
        Ok(None)
    }

    async fn on_error(
        &self,
        module_id: &str,
        _inputs: Value,
        error: &ModuleError,
        _ctx: &Context<Value>,
    ) -> Result<Option<Value>, ModuleError> {
        self.history.record(
            error.wire_code().into_owned(),
            module_id,
            &error.message,
            None,
        );
        Ok(None)
    }
}
