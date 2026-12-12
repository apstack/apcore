// APCore Protocol — Unified two-phase PEP/PDP Authorizer contract (0.35 Core Contracts §2.2)

use std::collections::HashSet;
use std::fmt;
use std::future::Future;
use std::pin::Pin;

use async_trait::async_trait;
use serde::{Deserialize, Serialize};

use crate::context::Context;
use crate::errors::ModuleError;
use crate::module::ModuleAnnotations;
use crate::registry::ModuleDescriptor;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AuthorizationPhase {
    Visibility,
    PreExecute,
    PostValidation,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DecisionVerdict {
    Allow,
    AllowConditional,
    Deny,
    RequireApproval,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum VisibilityHint {
    Allowed,
    RequiresApproval,
    Conditional,
    Denied,
    Unknown,
}

impl VisibilityHint {
    #[must_use]
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Allowed => "allowed",
            Self::RequiresApproval => "requires_approval",
            Self::Conditional => "conditional",
            Self::Denied => "denied",
            Self::Unknown => "unknown",
        }
    }
}

#[derive(Debug, Clone)]
pub struct AuthorizationRequest {
    pub module_id: String,
    pub module_version: String,
    pub annotations: ModuleAnnotations,
    pub context: Context<serde_json::Value>,
    pub phase: AuthorizationPhase,
    pub inputs: Option<serde_json::Value>,
    pub canonical_args_digest: Option<String>,
    pub caller_id: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AccessDecision {
    pub verdict: DecisionVerdict,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rule_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub approval_metadata: Option<serde_json::Value>,
    #[serde(default)]
    pub approval_required: bool,
}

impl AccessDecision {
    #[must_use]
    pub fn new(verdict: DecisionVerdict) -> Self {
        Self {
            verdict,
            reason: None,
            rule_id: None,
            approval_metadata: None,
            approval_required: false,
        }
    }

    #[must_use]
    pub fn allow() -> Self {
        Self::new(DecisionVerdict::Allow)
    }

    #[must_use]
    pub fn deny(reason: impl Into<String>) -> Self {
        Self {
            verdict: DecisionVerdict::Deny,
            reason: Some(reason.into()),
            rule_id: None,
            approval_metadata: None,
            approval_required: false,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct VisibilityDecision {
    pub visible: bool,
    pub access_hint: VisibilityHint,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
}

impl VisibilityDecision {
    #[must_use]
    pub fn new(visible: bool, access_hint: VisibilityHint) -> Self {
        Self {
            visible,
            access_hint,
            reason: None,
        }
    }

    #[must_use]
    pub fn denied(reason: impl Into<String>) -> Self {
        Self {
            visible: false,
            access_hint: VisibilityHint::Denied,
            reason: Some(reason.into()),
        }
    }
}

#[async_trait]
pub trait Authorizer: Send + Sync + fmt::Debug {
    /// Whether this adapter is a permissive local-development stub.
    fn local_only(&self) -> bool {
        false
    }

    async fn authorize(
        &self,
        request: &AuthorizationRequest,
    ) -> Result<AccessDecision, ModuleError>;

    fn check_visibility(
        &self,
        module_id: &str,
        descriptor: &ModuleDescriptor,
        context: &Context<serde_json::Value>,
    ) -> Result<VisibilityDecision, ModuleError>;
}

/// Minimal pure-memory stub permitting all calls (local/testing only).
#[derive(Debug, Default, Clone)]
pub struct AllowAllAuthorizer;

#[async_trait]
impl Authorizer for AllowAllAuthorizer {
    fn local_only(&self) -> bool {
        true
    }

    async fn authorize(
        &self,
        _request: &AuthorizationRequest,
    ) -> Result<AccessDecision, ModuleError> {
        Ok(AccessDecision::allow())
    }

    fn check_visibility(
        &self,
        _module_id: &str,
        _descriptor: &ModuleDescriptor,
        _context: &Context<serde_json::Value>,
    ) -> Result<VisibilityDecision, ModuleError> {
        Ok(VisibilityDecision::new(true, VisibilityHint::Allowed))
    }
}

/// Minimal fail-closed stub denying all calls and hiding all modules.
#[derive(Debug, Clone)]
pub struct DenyAllAuthorizer {
    reason: String,
}

impl Default for DenyAllAuthorizer {
    fn default() -> Self {
        Self::new("Access denied by DenyAllAuthorizer")
    }
}

impl DenyAllAuthorizer {
    #[must_use]
    pub fn new(reason: impl Into<String>) -> Self {
        Self {
            reason: reason.into(),
        }
    }
}

#[async_trait]
impl Authorizer for DenyAllAuthorizer {
    async fn authorize(
        &self,
        _request: &AuthorizationRequest,
    ) -> Result<AccessDecision, ModuleError> {
        Ok(AccessDecision {
            verdict: DecisionVerdict::Deny,
            reason: Some(self.reason.clone()),
            rule_id: Some("deny_all".to_string()),
            approval_metadata: None,
            approval_required: false,
        })
    }

    fn check_visibility(
        &self,
        _module_id: &str,
        _descriptor: &ModuleDescriptor,
        _context: &Context<serde_json::Value>,
    ) -> Result<VisibilityDecision, ModuleError> {
        Ok(VisibilityDecision::denied(&self.reason))
    }
}

type AuthCallback = Box<
    dyn Fn(
            &AuthorizationRequest,
        ) -> Pin<Box<dyn Future<Output = Result<AccessDecision, ModuleError>> + Send>>
        + Send
        + Sync,
>;
type VisibilityCallback = Box<
    dyn Fn(
            &str,
            &ModuleDescriptor,
            &Context<serde_json::Value>,
        ) -> Result<VisibilityDecision, ModuleError>
        + Send
        + Sync,
>;

/// Pure-memory stub delegating authorize and optional check_visibility to closures.
pub struct CallbackAuthorizer {
    authorize_fn: AuthCallback,
    visibility_fn: Option<VisibilityCallback>,
}

impl fmt::Debug for CallbackAuthorizer {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("CallbackAuthorizer")
            .field("has_visibility_fn", &self.visibility_fn.is_some())
            .finish_non_exhaustive()
    }
}

impl CallbackAuthorizer {
    pub fn new<F, Fut>(authorize_fn: F) -> Self
    where
        F: Fn(&AuthorizationRequest) -> Fut + Send + Sync + 'static,
        Fut: Future<Output = Result<AccessDecision, ModuleError>> + Send + 'static,
    {
        Self {
            authorize_fn: Box::new(move |req| Box::pin(authorize_fn(req))),
            visibility_fn: None,
        }
    }

    #[must_use]
    pub fn with_visibility<V>(mut self, visibility_fn: V) -> Self
    where
        V: Fn(
                &str,
                &ModuleDescriptor,
                &Context<serde_json::Value>,
            ) -> Result<VisibilityDecision, ModuleError>
            + Send
            + Sync
            + 'static,
    {
        self.visibility_fn = Some(Box::new(visibility_fn));
        self
    }
}

#[async_trait]
impl Authorizer for CallbackAuthorizer {
    async fn authorize(
        &self,
        request: &AuthorizationRequest,
    ) -> Result<AccessDecision, ModuleError> {
        (self.authorize_fn)(request).await
    }

    fn check_visibility(
        &self,
        module_id: &str,
        descriptor: &ModuleDescriptor,
        context: &Context<serde_json::Value>,
    ) -> Result<VisibilityDecision, ModuleError> {
        match &self.visibility_fn {
            Some(f) => f(module_id, descriptor, context),
            None => Ok(VisibilityDecision::new(true, VisibilityHint::Unknown)),
        }
    }
}

/// Minimal allowlist stub matching exact `(caller_id, module_id)` pairs.
#[derive(Debug, Clone)]
pub struct StaticAllowlistAuthorizer {
    allowed: HashSet<(Option<String>, String)>,
}

impl StaticAllowlistAuthorizer {
    #[must_use]
    pub fn new(allowed: impl IntoIterator<Item = (Option<String>, String)>) -> Self {
        Self {
            allowed: allowed.into_iter().collect(),
        }
    }
}

#[async_trait]
impl Authorizer for StaticAllowlistAuthorizer {
    async fn authorize(
        &self,
        request: &AuthorizationRequest,
    ) -> Result<AccessDecision, ModuleError> {
        if self
            .allowed
            .contains(&(request.caller_id.clone(), request.module_id.clone()))
        {
            return Ok(AccessDecision {
                verdict: DecisionVerdict::Allow,
                reason: None,
                rule_id: Some("static_allowlist".to_string()),
                approval_metadata: None,
                approval_required: false,
            });
        }
        Ok(AccessDecision {
            verdict: DecisionVerdict::Deny,
            reason: Some(format!(
                "Caller {:?} not allowlisted for {:?}",
                request.caller_id, request.module_id
            )),
            rule_id: Some("static_allowlist_deny".to_string()),
            approval_metadata: None,
            approval_required: false,
        })
    }

    fn check_visibility(
        &self,
        module_id: &str,
        _descriptor: &ModuleDescriptor,
        context: &Context<serde_json::Value>,
    ) -> Result<VisibilityDecision, ModuleError> {
        if self
            .allowed
            .contains(&(context.caller_id.clone(), module_id.to_string()))
        {
            Ok(VisibilityDecision::new(true, VisibilityHint::Allowed))
        } else {
            Ok(VisibilityDecision::new(false, VisibilityHint::Denied))
        }
    }
}

/// Fail-closed wrapper around `Authorizer::check_visibility`.
#[must_use]
pub fn safe_check_visibility(
    authorizer: Option<&dyn Authorizer>,
    module_id: &str,
    descriptor: &ModuleDescriptor,
    context: &Context<serde_json::Value>,
) -> VisibilityDecision {
    let Some(auth) = authorizer else {
        return VisibilityDecision::denied("No Authorizer configured");
    };
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        auth.check_visibility(module_id, descriptor, context)
    }));
    match result {
        Ok(Ok(dec)) => dec,
        Ok(Err(_)) | Err(_) => VisibilityDecision::denied("Visibility check failed"),
    }
}
