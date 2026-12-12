use std::sync::Arc;

use apcore::client::GovernedClientOptions;
use apcore::{APCore, AllowAllAuthorizer, GovernedConfig, NoopAuditSink};

/// Assemble an in-process governed client for tests that supply their own modules.
pub fn governed_client() -> APCore {
    let mut governed_config = GovernedConfig::default();
    governed_config.authorizer = Some(Arc::new(AllowAllAuthorizer));
    governed_config.audit_sink = Some(Arc::new(NoopAuditSink));
    APCore::in_memory_governed(GovernedClientOptions {
        governed_config,
        ..GovernedClientOptions::default()
    })
}
