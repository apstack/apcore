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
pub trait AclProvider: Send + Sync + std::fmt::Debug {
    /// Structured access decision for one call.
    fn check_access(
        &self,
        caller_id: Option<&str>,
        target_id: &str,
        context: Option<&Context<serde_json::Value>>,
        inputs: Option<&serde_json::Value>,
    ) -> AccessDecision;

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

impl AclProvider for ACL {
    fn as_any(&self) -> &dyn std::any::Any {
        self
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
