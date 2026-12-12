// APCore Protocol — Middleware module
// Spec reference: Middleware pipeline

pub mod adapters;
pub mod base;
pub mod manager;

pub use adapters::{AfterAdapter, AfterMiddleware, BeforeAdapter, BeforeMiddleware};
pub use base::{Middleware, OnErrorOutcome, RetrySignal};
pub use manager::{MiddlewareHandle, MiddlewareManager, MiddlewareRegistration};

use std::collections::HashMap;
use std::time::{Duration, Instant};

use parking_lot::Mutex;

use crate::context::Context;

/// Monotonic middleware timing owned by the invocation. Standalone hooks can
/// still record elapsed time when called with an unbound context.
#[derive(Debug, Default)]
pub struct CallTimer {
    standalone: Mutex<HashMap<(usize, String), Instant>>,
}

impl CallTimer {
    /// Start timing the middleware in this invocation.
    pub fn start(&self, module_id: &str, context: &Context<serde_json::Value>) {
        if let Some(token) = context.cancel_token.as_ref() {
            token.start_middleware_timing(std::ptr::from_ref(self) as usize);
        } else {
            self.standalone.lock().insert(
                (std::ptr::from_ref(context) as usize, module_id.to_owned()),
                Instant::now(),
            );
        }
    }

    /// Remove the timing entry and return its elapsed time.
    pub fn finish(
        &self,
        module_id: &str,
        context: &Context<serde_json::Value>,
    ) -> Option<Duration> {
        if let Some(token) = context.cancel_token.as_ref() {
            return token
                .take_middleware_timing(std::ptr::from_ref(self) as usize)
                .map(|start| start.elapsed());
        }
        Some(
            self.standalone
                .lock()
                .remove(&(std::ptr::from_ref(context) as usize, module_id.to_owned()))
                .map_or(Duration::ZERO, |start| start.elapsed()),
        )
    }
}
