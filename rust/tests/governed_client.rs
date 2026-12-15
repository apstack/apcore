#![allow(dead_code)]

use std::sync::Arc;

use apcore::client::GovernedClientOptions;
use apcore::{
    APCore, AllowAllAuthorizer, Executor, ExecutorSettings, GovernedConfig, InMemoryAuditSink,
    Registry,
};

pub fn governed_config() -> GovernedConfig {
    let mut config = GovernedConfig::default();
    config.authorizer = Some(Arc::new(AllowAllAuthorizer));
    config.audit_sink = Some(Arc::new(InMemoryAuditSink::default()));
    config
}

pub fn governed_executor(registry: impl Into<Arc<Registry>>) -> Executor {
    Executor::in_memory_governed(registry, governed_config())
}

pub fn governed_executor_with_settings(
    registry: impl Into<Arc<Registry>>,
    settings: ExecutorSettings,
) -> Executor {
    Executor::in_memory_governed_with_settings(registry, governed_config(), settings)
}

/// Assemble an in-process governed client for tests that supply their own modules.
pub fn governed_client() -> APCore {
    APCore::in_memory_governed(GovernedClientOptions {
        governed_config: governed_config(),
        ..GovernedClientOptions::default()
    })
}
