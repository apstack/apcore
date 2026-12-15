//! Test driver for the Core compatibility pipeline's retry signal.

use std::sync::Mutex;

use apcore::middleware::{OnErrorOutcome, RetrySignal};
use apcore::{Context, Middleware, ModuleError};
use async_trait::async_trait;
use serde_json::Value;

#[derive(Debug)]
pub struct LegacyRetry(Mutex<usize>);

impl LegacyRetry {
    pub fn new(retries: usize) -> Self {
        Self(Mutex::new(retries))
    }
}

#[async_trait]
impl Middleware for LegacyRetry {
    fn name(&self) -> &str {
        "test-legacy-retry"
    }

    async fn before(
        &self,
        _: &str,
        _: Value,
        _: &Context<Value>,
    ) -> Result<Option<Value>, ModuleError> {
        Ok(None)
    }

    async fn after(
        &self,
        _: &str,
        _: Value,
        _: Value,
        _: &Context<Value>,
    ) -> Result<Option<Value>, ModuleError> {
        Ok(None)
    }

    async fn on_error(
        &self,
        _: &str,
        _: Value,
        _: &ModuleError,
        _: &Context<Value>,
    ) -> Result<Option<Value>, ModuleError> {
        Ok(None)
    }

    async fn on_error_outcome(
        &self,
        _: &str,
        inputs: Value,
        _: &ModuleError,
        _: &Context<Value>,
    ) -> Result<Option<OnErrorOutcome>, ModuleError> {
        let mut remaining = self.0.lock().unwrap();
        if *remaining == 0 {
            return Ok(None);
        }
        *remaining -= 1;
        Ok(Some(OnErrorOutcome::Retry(RetrySignal::new(inputs))))
    }
}
