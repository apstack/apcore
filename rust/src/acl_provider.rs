//! Minimal ACL provider contract used by the Core pipeline.
//!
//! The rule engine itself lives in `apcore-kit/config`. Core only needs a
//! synchronous authorization/visibility projection so the PEP pipeline can
//! stay independent of any concrete rule language.

use std::sync::Arc;

use crate::acl::ACL;

pub use crate::acl::AccessDecision;
use crate::context::Context;

/// Provider used by the built-in ACL step and capability discovery.
#[async_trait::async_trait]
pub trait AclProvider: Send + Sync + std::fmt::Debug {
    /// Structured access decision for one call.
    fn check_access(
        &self,
        caller_id: Option<&str>,
        target_id: &str,
        context: Option<&Context<serde_json::Value>>,
        inputs: Option<&serde_json::Value>,
    ) -> AccessDecision;

    /// Async access decision used by the live pipeline.
    ///
    /// The default calls the synchronous method. A provider that supports
    /// async conditions overrides this.
    async fn check_access_async(
        &self,
        caller_id: Option<&str>,
        target_id: &str,
        context: Option<&Context<serde_json::Value>>,
        inputs: Option<&serde_json::Value>,
    ) -> AccessDecision {
        self.check_access(caller_id, target_id, context, inputs)
    }

    /// Downcast hook for host tooling that needs the concrete rule engine.
    fn as_any(&self) -> &dyn std::any::Any;

    /// Visibility proof used by discovery and preflight.
    fn evaluate_visibility(
        &self,
        caller_id: Option<&str>,
        target_id: &str,
        context: Option<&Context<serde_json::Value>>,
    ) -> Option<crate::capability::AccessHint>;
}

#[async_trait::async_trait]
impl AclProvider for ACL {
    fn as_any(&self) -> &dyn std::any::Any {
        self
    }

    async fn check_access_async(
        &self,
        caller_id: Option<&str>,
        target_id: &str,
        context: Option<&Context<serde_json::Value>>,
        inputs: Option<&serde_json::Value>,
    ) -> AccessDecision {
        let projection = inputs.map(crate::acl::GovernanceProjection::from_arguments);
        ACL::async_check_access(self, caller_id, target_id, context, projection.as_ref()).await
    }

    fn check_access(
        &self,
        caller_id: Option<&str>,
        target_id: &str,
        context: Option<&Context<serde_json::Value>>,
        inputs: Option<&serde_json::Value>,
    ) -> AccessDecision {
        let projection = inputs.map(crate::acl::GovernanceProjection::from_arguments);
        ACL::check_access(self, caller_id, target_id, context, projection.as_ref())
    }

    fn evaluate_visibility(
        &self,
        caller_id: Option<&str>,
        target_id: &str,
        context: Option<&Context<serde_json::Value>>,
    ) -> Option<crate::capability::AccessHint> {
        ACL::evaluate_visibility(self, caller_id, target_id, context)
    }
}

/// Shared provider handle.
pub type SharedAclProvider = Arc<dyn AclProvider>;
