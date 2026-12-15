// APCore 0.35 — Typed Step 4/8/9/11 extension contracts.
// Replaces arbitrary onion-model Middleware and never exposes ExecutionWrapper,
// Next, or CheckedHandle. Runtime exclusively owns Step 9 business dispatch.

use std::any::Any;
use std::collections::{HashMap, HashSet};
use std::marker::PhantomData;
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use tokio::sync::Notify;

use crate::audit::{AuditStatus, CommitState, ExecutionState, ModuleOutcome};
use crate::cancel::CancelToken;
use crate::errors::ModuleError;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CloseReason {
    Completed,
    Error,
    Cancelled,
    Timeout,
    AcquisitionFailed,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CommitResultState {
    Committed,
    RolledBack,
    Unknown,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RollbackResultState {
    RolledBack,
    Unknown,
}

#[derive(Debug, Clone)]
pub struct AdmissionView {
    pub partition_id: String,
    pub module_id: String,
    pub caller_id: Option<String>,
    pub attempt_id: String,
    pub generation: u64,
    pub remaining_ms: Option<i64>,
}

#[derive(Debug, Clone)]
pub struct PermitOutcomeFacts {
    pub dispatched: bool,
    pub execution_state: ExecutionState,
    pub module_outcome: ModuleOutcome,
    pub commit_state: CommitState,
    pub audit_status: AuditStatus,
    pub error_code: Option<String>,
    pub timed_out: bool,
    pub cancelled: bool,
}

pub trait AdmissionPermit: Send + Sync + std::fmt::Debug {
    fn record_outcome(&self, facts: &PermitOutcomeFacts);
    fn release_capacity(&self);
}

pub trait AdmissionGuard: Send + Sync + std::fmt::Debug {
    fn acquire(&self, view: &AdmissionView) -> Result<Box<dyn AdmissionPermit>, ModuleError>;
}

pub trait Normalizer: Send + Sync + std::fmt::Debug {
    fn normalize(&self, module_id: &str, detached_inputs: Value) -> Result<Value, ModuleError>;
}

pub trait OutcomeObserver: Send + Sync + std::fmt::Debug {
    fn observe(&self, redacted_outcome: &Value);
}

/// Typed dependency injection key for Step 9 managed resources and UnitOfWork views.
#[derive(Debug)]
pub struct InjectKey<T: Send + Sync + 'static> {
    name: String,
    _marker: PhantomData<fn() -> T>,
}

impl<T: Send + Sync + 'static> Clone for InjectKey<T> {
    fn clone(&self) -> Self {
        Self {
            name: self.name.clone(),
            _marker: PhantomData,
        }
    }
}

impl<T: Send + Sync + 'static> InjectKey<T> {
    #[must_use]
    pub fn new(name: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            _marker: PhantomData,
        }
    }

    #[must_use]
    pub fn name(&self) -> &str {
        &self.name
    }
}

#[derive(Debug, Clone)]
pub struct ResourceScope {
    pub partition_id: String,
    pub module_id: String,
    pub caller_id: Option<String>,
    pub attempt_id: String,
    pub generation: u64,
    pub deadline_ms: Option<i64>,
    pub cancel_token: CancelToken,
}

#[derive(Debug, Default)]
pub struct ReadonlyResourceMap {
    values: HashMap<String, Arc<dyn Any + Send + Sync>>,
}

impl ReadonlyResourceMap {
    #[must_use]
    pub fn from_filtered(
        all: &HashMap<String, Arc<dyn Any + Send + Sync>>,
        allowed: &[String],
    ) -> Self {
        let allow_set: HashSet<&str> = allowed.iter().map(String::as_str).collect();
        let mut values = HashMap::new();
        for (k, v) in all {
            if allow_set.contains(k.as_str()) {
                values.insert(k.clone(), Arc::clone(v));
            }
        }
        Self { values }
    }

    #[must_use]
    pub fn get<T: Send + Sync + 'static>(&self, key: &InjectKey<T>) -> Option<Arc<T>> {
        self.values
            .get(key.name())
            .and_then(|v| Arc::clone(v).downcast::<T>().ok())
    }

    #[must_use]
    pub fn contains_key(&self, key_name: &str) -> bool {
        self.values.contains_key(key_name)
    }
}

#[async_trait]
pub trait ResourceLease: Send + Sync + std::fmt::Debug {
    fn value(&self) -> Arc<dyn Any + Send + Sync>;
    async fn close(self: Box<Self>, reason: CloseReason) -> Result<(), ModuleError>;
}

#[async_trait]
pub trait ResourceFactory: Send + Sync + std::fmt::Debug {
    fn inject_key_name(&self) -> &str;
    fn depends_on(&self) -> &[String] {
        &[]
    }
    async fn open(
        &self,
        scope: &ResourceScope,
        resources: &ReadonlyResourceMap,
    ) -> Result<Box<dyn ResourceLease>, ModuleError>;
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CommitResult {
    pub state: CommitResultState,
    pub diagnostic: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RollbackResult {
    pub state: RollbackResultState,
    pub diagnostic: Option<String>,
}

/// Single-owner Step 9/10 transaction handle owned exclusively by the runtime.
///
/// Both `commit` and `rollback` consume `Box<Self>` by value, statically proving
/// mutual exclusivity and single-finalization at compile time in Rust.
#[async_trait]
pub trait UnitOfWork: Send + Sync + std::fmt::Debug {
    /// Returns ONLY a scoped business view (never a commit/rollback/close control handle).
    fn value(&self) -> Arc<dyn Any + Send + Sync>;
    /// The guard used by the business view for operations that may outlive the module body.
    /// Return none only when the view cannot have outstanding scoped operations.
    fn borrow_guard(&self) -> Option<&ScopedBorrowGuard> {
        None
    }
    async fn commit(self: Box<Self>) -> CommitResult;
    async fn rollback(self: Box<Self>) -> RollbackResult;
}

#[async_trait]
pub trait UnitOfWorkFactory: Send + Sync + std::fmt::Debug {
    fn inject_key_name(&self) -> &str;
    fn depends_on(&self) -> &[String] {
        &[]
    }
    async fn begin(
        &self,
        scope: &ResourceScope,
        resources: &ReadonlyResourceMap,
    ) -> Result<Box<dyn UnitOfWork>, ModuleError>;
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScopedViewClosedError;

impl std::fmt::Display for ScopedViewClosedError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "Scoped business view is sealed/closed and cannot be accessed"
        )
    }
}

impl std::error::Error for ScopedViewClosedError {}

#[derive(Debug)]
struct BorrowState {
    sealed: bool,
    active: usize,
}

/// Async borrow guard proving that all scoped business-view borrows drain before
/// the runtime uniquely takes the `UnitOfWork` for `commit()` or `rollback()`.
#[derive(Debug, Clone)]
pub struct ScopedBorrowGuard {
    state: Arc<Mutex<BorrowState>>,
    zero_notify: Arc<Notify>,
}

impl Default for ScopedBorrowGuard {
    fn default() -> Self {
        Self::new()
    }
}

impl ScopedBorrowGuard {
    #[must_use]
    pub fn new() -> Self {
        Self {
            state: Arc::new(Mutex::new(BorrowState {
                sealed: false,
                active: 0,
            })),
            zero_notify: Arc::new(Notify::new()),
        }
    }

    pub fn try_borrow(&self) -> Result<ScopedBorrowToken, ScopedViewClosedError> {
        let mut st = self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if st.sealed {
            return Err(ScopedViewClosedError);
        }
        st.active += 1;
        Ok(ScopedBorrowToken {
            state: Arc::clone(&self.state),
            zero_notify: Arc::clone(&self.zero_notify),
        })
    }

    #[must_use]
    pub fn is_sealed(&self) -> bool {
        self.state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .sealed
    }

    #[must_use]
    pub fn active_borrows(&self) -> usize {
        self.state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .active
    }

    /// Prevent new borrows while existing operations finish.
    pub fn seal(&self) {
        self.state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .sealed = true;
    }

    /// Seal against any new borrows and asynchronously wait until all active borrows drop.
    pub async fn seal_and_wait(&self) {
        self.seal();
        loop {
            let notified = self.zero_notify.notified();
            tokio::pin!(notified);
            notified.as_mut().enable();
            if self.active_borrows() == 0 {
                return;
            }
            notified.await;
        }
    }
}

/// RAII borrow token held while an async business operation uses the scoped view.
#[derive(Debug)]
pub struct ScopedBorrowToken {
    state: Arc<Mutex<BorrowState>>,
    zero_notify: Arc<Notify>,
}

impl Drop for ScopedBorrowToken {
    fn drop(&mut self) {
        let mut st = self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if st.active > 0 {
            st.active -= 1;
            if st.active == 0 {
                self.zero_notify.notify_waiters();
            }
        }
    }
}
