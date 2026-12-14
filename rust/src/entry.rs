// APCore 0.35 — Per-entry trust binding, EntryScope compilation, and 600-case assembly matrix.

use std::collections::{HashMap, HashSet};

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use uuid::Uuid;

use crate::errors::{ErrorCode, ModuleError};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EntryAccessMode {
    Local,
    Public,
    HostManaged,
    Authorized,
    Omitted,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AuditDeclaration {
    Omitted,
    Disabled,
    Required,
    BestEffort,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EffectiveAuditMode {
    Disabled,
    Required,
    BestEffort,
}

impl EffectiveAuditMode {
    #[must_use]
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Disabled => "disabled",
            Self::Required => "required",
            Self::BestEffort => "best_effort",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EffectiveAccessSource {
    None,
    Provider,
    Acl,
    Root,
    Discovery,
    Public,
    Host,
}

impl EffectiveAccessSource {
    #[must_use]
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::None => "none",
            Self::Provider => "provider",
            Self::Acl => "acl",
            Self::Root => "root",
            Self::Discovery => "discovery",
            Self::Public => "public",
            Self::Host => "host",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AclRootState {
    None,
    Valid,
    Invalid,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ImplicitAclState {
    None,
    Valid,
    Invalid,
    Missing,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PublicCatalogueState {
    None,
    ExactPublicReadonly,
    Wildcard,
    Write,
    Approval,
    Unclassified,
}

#[derive(Debug, Clone)]
pub struct EntrySpec {
    pub mode: EntryAccessMode,
    pub remote: bool,
    pub multi_tenant: bool,
    pub entry_id: Option<String>,
    pub audit: AuditDeclaration,
    pub sink_present: bool,
    pub sink_discards: bool,
    pub has_provider: bool,
    pub provider_default_allow: bool,
    pub has_acl: bool,
    pub acl_root_state: AclRootState,
    pub discover: bool,
    pub implicit_state: ImplicitAclState,
    pub has_identity_source: bool,
    pub has_host_verifier: bool,
    pub has_partition_source: bool,
    pub public_catalogue_state: PublicCatalogueState,
    pub public_open_world: Option<bool>,
    pub public_allow_open_world: bool,
    pub public_resource_scope: Option<String>,
    pub allowed_targets: Vec<String>,
    pub policy_revision: String,
    pub revocation_epoch: u64,
    pub requires_pending_approval_coordination: bool,
    pub has_approval_audit_coordinator: bool,
}

impl Default for EntrySpec {
    fn default() -> Self {
        Self {
            mode: EntryAccessMode::Local,
            remote: false,
            multi_tenant: false,
            entry_id: None,
            audit: AuditDeclaration::Omitted,
            sink_present: false,
            sink_discards: false,
            has_provider: false,
            provider_default_allow: false,
            has_acl: false,
            acl_root_state: AclRootState::None,
            discover: false,
            implicit_state: ImplicitAclState::None,
            has_identity_source: false,
            has_host_verifier: false,
            has_partition_source: false,
            public_catalogue_state: PublicCatalogueState::None,
            public_open_world: None,
            public_allow_open_world: false,
            public_resource_scope: None,
            allowed_targets: Vec::new(),
            policy_revision: "0".to_string(),
            revocation_epoch: 0,
            requires_pending_approval_coordination: false,
            has_approval_audit_coordinator: false,
        }
    }
}

#[derive(Debug, Clone)]
pub struct EntryScope {
    pub entry_id: String,
    pub mode: EntryAccessMode,
    pub remote: bool,
    pub multi_tenant: bool,
    pub access_source: EffectiveAccessSource,
    pub audit_mode: EffectiveAuditMode,
    pub allowed_targets: Option<HashSet<String>>,
    pub policy_revision: String,
    pub revocation_epoch: u64,
    pub local_instance_scope_id: Option<String>,
}

fn config_invalid(message: impl Into<String>, field: &str) -> ModuleError {
    let mut details = HashMap::new();
    details.insert("field".to_string(), json!(field));
    ModuleError::new(ErrorCode::Official("CONFIG_INVALID"), message.into())
        .with_details(details)
        .with_retryable(false)
        .with_user_fixable(true)
}

fn resolve_audit(
    decl: AuditDeclaration,
    sink_present: bool,
    sink_discards: bool,
) -> Result<EffectiveAuditMode, ModuleError> {
    if sink_discards {
        return Err(config_invalid(
            "Discarding audit sinks (including NoopAuditSink) are not valid audit sinks",
            "audit_sink",
        ));
    }
    match decl {
        AuditDeclaration::Omitted => Ok(if sink_present {
            EffectiveAuditMode::Required
        } else {
            EffectiveAuditMode::Disabled
        }),
        AuditDeclaration::Disabled => {
            if sink_present {
                Err(config_invalid(
                    "audit='disabled' conflicts with an explicitly configured audit_sink",
                    "audit",
                ))
            } else {
                Ok(EffectiveAuditMode::Disabled)
            }
        }
        AuditDeclaration::Required => {
            if !sink_present {
                Err(config_invalid(
                    "audit='required' requires a real (non-discarding) audit_sink",
                    "audit_sink",
                ))
            } else {
                Ok(EffectiveAuditMode::Required)
            }
        }
        AuditDeclaration::BestEffort => {
            if !sink_present {
                Err(config_invalid(
                    "audit='best_effort' requires a real (non-discarding) audit_sink",
                    "audit_sink",
                ))
            } else {
                Ok(EffectiveAuditMode::BestEffort)
            }
        }
    }
}

pub fn compile_entry_scope(spec: &EntrySpec) -> Result<EntryScope, ModuleError> {
    let effective_audit = resolve_audit(spec.audit, spec.sink_present, spec.sink_discards)?;
    let is_remote = spec.remote || spec.mode != EntryAccessMode::Local;

    if spec.mode == EntryAccessMode::Omitted {
        return Err(config_invalid(
            "Remote entries must explicitly declare an access mode",
            "mode",
        ));
    }

    if is_remote
        && effective_audit != EffectiveAuditMode::Required
        && !(spec.mode == EntryAccessMode::Public
            && effective_audit == EffectiveAuditMode::BestEffort)
    {
        return Err(config_invalid(
            format!(
                "Remote mode {:?} does not permit audit '{}'",
                spec.mode,
                effective_audit.as_str()
            ),
            "audit",
        ));
    }

    if spec.requires_pending_approval_coordination
        && effective_audit == EffectiveAuditMode::Required
        && !spec.has_approval_audit_coordinator
    {
        return Err(config_invalid(
            "Required audit with pending approvals requires an ApprovalAuditCoordinator or atomic store",
            "approval_audit_coordinator",
        ));
    }

    let mut explicit_sources: Vec<EffectiveAccessSource> = Vec::new();
    if spec.has_provider {
        explicit_sources.push(EffectiveAccessSource::Provider);
    }
    if spec.has_acl {
        explicit_sources.push(EffectiveAccessSource::Acl);
    }
    match spec.acl_root_state {
        AclRootState::None => {}
        AclRootState::Valid => explicit_sources.push(EffectiveAccessSource::Root),
        AclRootState::Invalid => {
            return Err(config_invalid(
                "Explicit acl.root path is invalid or missing",
                "acl.root",
            ));
        }
    }
    if spec.discover {
        if spec.implicit_state != ImplicitAclState::Valid {
            return Err(config_invalid(
                "Explicit ACL discovery enabled but no valid policy found at ./acl",
                "discover",
            ));
        }
        explicit_sources.push(EffectiveAccessSource::Discovery);
    }

    let access_source = match spec.mode {
        EntryAccessMode::Local => {
            if spec.remote {
                return Err(config_invalid(
                    "Local mode cannot be bound to a remote surface",
                    "mode",
                ));
            }
            if spec.multi_tenant {
                return Err(config_invalid(
                    "Local mode cannot be multi-tenant",
                    "multi_tenant",
                ));
            }
            if explicit_sources.len() > 1 {
                return Err(config_invalid(
                    "Conflicting authorization sources",
                    "authorizer",
                ));
            }
            explicit_sources
                .first()
                .copied()
                .unwrap_or(EffectiveAccessSource::None)
        }
        EntryAccessMode::Public => {
            if spec.multi_tenant {
                return Err(config_invalid(
                    "Public mode is strictly single-tenant",
                    "multi_tenant",
                ));
            }
            if !explicit_sources.is_empty() {
                return Err(config_invalid(
                    "Public mode does not accept additional provider, ACL, acl.root, or discovery sources",
                    "authorizer",
                ));
            }
            if spec.public_catalogue_state != PublicCatalogueState::ExactPublicReadonly {
                return Err(config_invalid(
                    "Public mode requires an exact readonly public catalogue",
                    "catalogue",
                ));
            }
            let effective_open_world = spec.public_open_world.unwrap_or(true);
            if effective_open_world
                && (!spec.public_allow_open_world
                    || spec
                        .public_resource_scope
                        .as_deref()
                        .unwrap_or("")
                        .is_empty())
            {
                return Err(config_invalid(
                    "Public capability with open_world=true requires explicit allowOpenWorld=true and bounded resource_scope",
                    "open_world",
                ));
            }
            EffectiveAccessSource::Public
        }
        EntryAccessMode::HostManaged => {
            if !explicit_sources.is_empty() {
                return Err(config_invalid(
                    "HostManaged mode does not accept separate provider, ACL, acl.root, or discovery sources",
                    "authorizer",
                ));
            }
            if !spec.has_identity_source || !spec.has_host_verifier {
                return Err(config_invalid(
                    "HostManaged mode requires both a trusted identity source and a per-operation verifier",
                    "verifier",
                ));
            }
            if spec.multi_tenant && !spec.has_partition_source {
                return Err(config_invalid(
                    "Multi-tenant HostManaged mode requires a trusted partition_source",
                    "partition_source",
                ));
            }
            EffectiveAccessSource::Host
        }
        EntryAccessMode::Authorized => {
            if !spec.has_identity_source {
                return Err(config_invalid(
                    "Authorized mode requires a trusted identity source",
                    "identity",
                ));
            }
            if spec.provider_default_allow {
                return Err(config_invalid(
                    "Authorized mode rejects default-allow / AllowAll authorizers",
                    "authorizer",
                ));
            }
            if explicit_sources.len() != 1 {
                return Err(config_invalid(
                    "Authorized mode requires exactly one authorization source",
                    "authorizer",
                ));
            }
            if spec.multi_tenant && !spec.has_partition_source {
                return Err(config_invalid(
                    "Multi-tenant Authorized mode requires a trusted partition_source",
                    "partition_source",
                ));
            }
            explicit_sources[0]
        }
        EntryAccessMode::Omitted => unreachable!(),
    };

    let mode_label = match spec.mode {
        EntryAccessMode::Local => "local",
        EntryAccessMode::Public => "public",
        EntryAccessMode::HostManaged => "host_managed",
        EntryAccessMode::Authorized => "authorized",
        EntryAccessMode::Omitted => "omitted",
    };

    Ok(EntryScope {
        entry_id: spec
            .entry_id
            .clone()
            .unwrap_or_else(|| format!("{mode_label}:{}", Uuid::new_v4())),
        mode: spec.mode,
        remote: is_remote,
        multi_tenant: spec.multi_tenant,
        access_source,
        audit_mode: effective_audit,
        allowed_targets: if spec.allowed_targets.is_empty() {
            None
        } else {
            Some(spec.allowed_targets.iter().cloned().collect())
        },
        policy_revision: spec.policy_revision.clone(),
        revocation_epoch: spec.revocation_epoch,
        local_instance_scope_id: if spec.mode == EntryAccessMode::Local {
            Some(Uuid::new_v4().to_string())
        } else {
            None
        },
    })
}

/// Drive `compile_entry_scope` from a `check-assembly.py` fixture input JSON object.
#[must_use]
pub fn evaluate_assembly_matrix_case(inp: &Value) -> Value {
    let mut spec = EntrySpec::default();
    spec.mode = match inp.get("mode").and_then(Value::as_str).unwrap_or("local") {
        "local" => EntryAccessMode::Local,
        "public" => EntryAccessMode::Public,
        "host_managed" => EntryAccessMode::HostManaged,
        "authorized" => EntryAccessMode::Authorized,
        _ => EntryAccessMode::Omitted,
    };
    spec.remote = inp.get("remote").and_then(Value::as_bool).unwrap_or(false);
    spec.multi_tenant = inp
        .get("multi_tenant")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    spec.audit = match inp
        .get("audit")
        .and_then(Value::as_str)
        .unwrap_or("omitted")
    {
        "disabled" => AuditDeclaration::Disabled,
        "required" => AuditDeclaration::Required,
        "best_effort" => AuditDeclaration::BestEffort,
        _ => AuditDeclaration::Omitted,
    };
    if let Some(s) = inp.get("sink") {
        if s.as_str() == Some("noop") {
            spec.sink_discards = true;
        } else if s.as_bool() == Some(true) {
            spec.sink_present = true;
        }
    }
    spec.has_provider = inp
        .get("provider")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    spec.provider_default_allow = inp
        .get("default_allow")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    spec.has_acl = inp.get("acl").and_then(Value::as_bool).unwrap_or(false);
    spec.acl_root_state = match inp.get("root").and_then(Value::as_str) {
        Some("valid") => AclRootState::Valid,
        Some("invalid") => AclRootState::Invalid,
        _ => AclRootState::None,
    };
    spec.discover = inp
        .get("discover")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    spec.implicit_state = match inp.get("implicit").and_then(Value::as_str) {
        Some("valid") => ImplicitAclState::Valid,
        Some("invalid") => ImplicitAclState::Invalid,
        Some("missing") => ImplicitAclState::Missing,
        _ => ImplicitAclState::None,
    };
    spec.has_identity_source = inp
        .get("identity")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    spec.has_host_verifier = inp
        .get("verifier")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    spec.has_partition_source = inp
        .get("partition_source")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    spec.public_catalogue_state = match inp.get("catalogue").and_then(Value::as_str) {
        Some("exact_public_readonly") => PublicCatalogueState::ExactPublicReadonly,
        Some("wildcard") => PublicCatalogueState::Wildcard,
        Some("write") => PublicCatalogueState::Write,
        Some("approval") => PublicCatalogueState::Approval,
        Some("unclassified") => PublicCatalogueState::Unclassified,
        _ => PublicCatalogueState::None,
    };
    spec.public_open_world = inp.get("open_world").and_then(Value::as_bool);
    spec.public_allow_open_world = inp
        .get("allow_open_world")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    spec.public_resource_scope = inp
        .get("resource_scope")
        .and_then(Value::as_str)
        .map(ToOwned::to_owned);

    match compile_entry_scope(&spec) {
        Ok(scope) => json!({
            "access_source": scope.access_source.as_str(),
            "audit": scope.audit_mode.as_str(),
        }),
        Err(err) => json!({ "error": err.code.as_str() }),
    }
}

/// Pure in-memory safe projection for untrusted model/transport surfaces (APCore 0.35).
#[must_use]
fn safe_model_error_message(code: &str) -> &'static str {
    match code {
        "ACL_DENIED" => "Access denied",
        "POLICY_DENIED" => "Policy denied",
        "APPROVAL_DENIED" => "Approval denied",
        "APPROVAL_PENDING" => "Approval required",
        "APPROVAL_TIMEOUT" => "Approval timed out",
        "SCHEMA_VALIDATION_ERROR" => "Validation failed",
        "INVALID_INPUT" => "Invalid input",
        "MODULE_NOT_FOUND" => "Capability not found",
        "MODULE_DISABLED" => "Capability is disabled",
        "MODULE_TIMEOUT" => "Execution timed out",
        "EXECUTION_CANCELLED" => "Execution cancelled",
        "MODULE_EXECUTE_ERROR" => "Execution failed",
        "RESOURCE_ACQUISITION_FAILED" => "Resource unavailable",
        "TRANSACTION_BEGIN_FAILED" => "Transaction failed to start",
        "TRANSACTION_COMMIT_FAILED" => "Transaction commit failed",
        "TRANSACTION_COMMIT_UNKNOWN" => "Transaction outcome uncertain; reconcile required",
        "TRANSACTION_ROLLBACK_FAILED" => "Transaction rollback uncertain; reconcile required",
        "AUDIT_RESERVATION_FAILED" => "Audit reservation failed",
        "AUDIT_PRE_DISPATCH_FAILED" => "Audit confirmation failed",
        "AUDIT_POST_COMMIT_FAILED" => "Audit recording failed; reconcile required",
        _ => "Execution failed",
    }
}

pub fn project_safe_outcome_for_model(outcome: &crate::outcome::InvocationOutcome<Value>) -> Value {
    if outcome.status == crate::outcome::InvocationStatus::Succeeded {
        let out = match &outcome.output {
            Some(Value::Object(m)) => Value::Object(m.clone()),
            _ => json!({}),
        };
        return json!({
            "status": "succeeded",
            "output": out,
        });
    }
    let mut obj = serde_json::Map::new();
    obj.insert("status".into(), json!(outcome.status));
    obj.insert("execution_state".into(), json!(outcome.execution_state));
    obj.insert("retryable".into(), json!(outcome.retryable));
    if let Some(err) = &outcome.error {
        obj.insert(
            "error".into(),
            json!({ "code": err.code, "message": safe_model_error_message(&err.code) }),
        );
    }
    if let Some(rec) = &outcome.recovery {
        obj.insert("recovery".into(), json!({ "action": rec.action }));
    }
    if outcome.status == crate::outcome::InvocationStatus::PendingApproval {
        if let Some(app) = &outcome.approval {
            obj.insert(
                "approval".into(),
                json!({
                    "status": app.status,
                    "approval_correlation_id": app.approval_correlation_id,
                }),
            );
        }
    }
    Value::Object(obj)
}

fn target_allowed_by_scope(
    registry: &crate::registry::Registry,
    scope: &EntryScope,
    open_world_grants: &HashMap<(String, String), String>,
    module_id: &str,
) -> bool {
    if let Some(allowed) = &scope.allowed_targets {
        if !allowed.contains(module_id) {
            return false;
        }
    }
    if scope.mode == EntryAccessMode::Public {
        let Ok(Some(desc)) = registry.get_definition(module_id) else {
            return false;
        };
        let Some(ann) = desc.annotations.as_ref() else {
            return false;
        };
        if !ann.readonly || ann.destructive || ann.requires_approval {
            return false;
        }
        if ann.open_world
            && !open_world_grants.contains_key(&(module_id.to_string(), desc.version.clone()))
        {
            return false;
        }
    }
    true
}

/// Live two-phase Authorizer compiled for a validated Public [`EntryScope`].
#[derive(Debug)]
pub struct PublicEntryAuthorizer {
    registry: std::sync::Arc<crate::registry::Registry>,
    scope: EntryScope,
    open_world_grants: HashMap<(String, String), String>,
}

impl PublicEntryAuthorizer {
    #[must_use]
    pub fn new(
        registry: std::sync::Arc<crate::registry::Registry>,
        scope: EntryScope,
        open_world_grants: HashMap<(String, String), String>,
    ) -> Self {
        Self {
            registry,
            scope,
            open_world_grants,
        }
    }
}

#[async_trait::async_trait]
impl crate::authorizer::Authorizer for PublicEntryAuthorizer {
    async fn authorize(
        &self,
        request: &crate::authorizer::AuthorizationRequest,
    ) -> Result<crate::authorizer::AccessDecision, ModuleError> {
        if target_allowed_by_scope(
            &self.registry,
            &self.scope,
            &self.open_world_grants,
            &request.module_id,
        ) {
            Ok(crate::authorizer::AccessDecision {
                verdict: crate::authorizer::DecisionVerdict::Allow,
                reason: None,
                rule_id: Some(format!("public:{}", self.scope.entry_id)),
                approval_metadata: None,
                approval_required: false,
            })
        } else {
            Ok(crate::authorizer::AccessDecision {
                verdict: crate::authorizer::DecisionVerdict::Deny,
                reason: Some(format!(
                    "Target '{}' is outside public entry scope '{}'",
                    request.module_id, self.scope.entry_id
                )),
                rule_id: Some(format!("scope:{}", self.scope.entry_id)),
                approval_metadata: None,
                approval_required: false,
            })
        }
    }

    fn check_visibility(
        &self,
        module_id: &str,
        _descriptor: &crate::registry::ModuleDescriptor,
        _context: &crate::context::Context<Value>,
    ) -> Result<crate::authorizer::VisibilityDecision, ModuleError> {
        if target_allowed_by_scope(
            &self.registry,
            &self.scope,
            &self.open_world_grants,
            module_id,
        ) {
            Ok(crate::authorizer::VisibilityDecision::new(
                true,
                crate::authorizer::VisibilityHint::Allowed,
            ))
        } else {
            Ok(crate::authorizer::VisibilityDecision::denied(format!(
                "Target '{module_id}' is outside public entry scope '{}'",
                self.scope.entry_id
            )))
        }
    }
}

/// Two-phase Authorizer enforcing [`EntryScope`] target boundaries before delegating.
#[derive(Debug)]
pub struct ScopedAuthorizer {
    registry: std::sync::Arc<crate::registry::Registry>,
    inner: Option<std::sync::Arc<dyn crate::authorizer::Authorizer>>,
    scope: EntryScope,
    open_world_grants: HashMap<(String, String), String>,
}

impl ScopedAuthorizer {
    #[must_use]
    pub fn new(
        registry: std::sync::Arc<crate::registry::Registry>,
        inner: Option<std::sync::Arc<dyn crate::authorizer::Authorizer>>,
        scope: EntryScope,
        open_world_grants: HashMap<(String, String), String>,
    ) -> Self {
        Self {
            registry,
            inner,
            scope,
            open_world_grants,
        }
    }
}

#[async_trait::async_trait]
impl crate::authorizer::Authorizer for ScopedAuthorizer {
    fn local_only(&self) -> bool {
        self.inner.as_ref().is_some_and(|a| a.local_only())
    }

    async fn authorize(
        &self,
        request: &crate::authorizer::AuthorizationRequest,
    ) -> Result<crate::authorizer::AccessDecision, ModuleError> {
        if !target_allowed_by_scope(
            &self.registry,
            &self.scope,
            &self.open_world_grants,
            &request.module_id,
        ) {
            return Ok(crate::authorizer::AccessDecision {
                verdict: crate::authorizer::DecisionVerdict::Deny,
                reason: Some(format!(
                    "Target '{}' is outside entry scope '{}'",
                    request.module_id, self.scope.entry_id
                )),
                rule_id: Some(format!("scope:{}", self.scope.entry_id)),
                approval_metadata: None,
                approval_required: false,
            });
        }
        match &self.inner {
            Some(inner) => inner.authorize(request).await,
            None => Ok(crate::authorizer::AccessDecision {
                verdict: crate::authorizer::DecisionVerdict::Allow,
                reason: None,
                rule_id: Some(format!("scope:{}", self.scope.entry_id)),
                approval_metadata: None,
                approval_required: false,
            }),
        }
    }

    fn check_visibility(
        &self,
        module_id: &str,
        descriptor: &crate::registry::ModuleDescriptor,
        context: &crate::context::Context<Value>,
    ) -> Result<crate::authorizer::VisibilityDecision, ModuleError> {
        if !target_allowed_by_scope(
            &self.registry,
            &self.scope,
            &self.open_world_grants,
            module_id,
        ) {
            return Ok(crate::authorizer::VisibilityDecision::denied(format!(
                "Target '{module_id}' is outside entry scope '{}'",
                self.scope.entry_id
            )));
        }
        match &self.inner {
            Some(inner) => inner.check_visibility(module_id, descriptor, context),
            None => Ok(crate::authorizer::VisibilityDecision::new(
                true,
                crate::authorizer::VisibilityHint::Allowed,
            )),
        }
    }
}

/// Validate real runtime components against `spec`, compile [`EntryScope`], and build a [`BoundEntry`].
pub fn compile_bound_entry(
    registry: std::sync::Arc<crate::registry::Registry>,
    spec: &EntrySpec,
    authorizer: Option<std::sync::Arc<dyn crate::authorizer::Authorizer>>,
    audit_sink: Option<std::sync::Arc<dyn crate::audit::AuditSink>>,
    open_world_grants: HashMap<(String, String), String>,
) -> Result<BoundEntry, ModuleError> {
    let actual_sink_present = audit_sink.is_some();
    let actual_sink_discards = audit_sink.as_ref().is_some_and(|s| s.discards_records());
    if spec.sink_present && !actual_sink_present {
        return Err(config_invalid(
            "EntrySpec declares sink_present=true, but no real audit_sink was supplied",
            "audit_sink",
        ));
    }
    if actual_sink_discards {
        return Err(config_invalid(
            "Discarding audit sinks (including NoopAuditSink) are not valid audit sinks",
            "audit_sink",
        ));
    }

    let is_permissive_auth = authorizer.as_ref().is_some_and(|a| a.local_only());
    match spec.mode {
        EntryAccessMode::Public => {
            if authorizer.is_some() {
                return Err(config_invalid(
                    "Public mode does not accept an external Authorizer",
                    "authorizer",
                ));
            }
        }
        EntryAccessMode::HostManaged => {
            if authorizer.is_none() || is_permissive_auth {
                return Err(config_invalid(
                    "HostManaged mode requires a real, non-permissive host verifier / Authorizer",
                    "verifier",
                ));
            }
        }
        EntryAccessMode::Authorized => {
            if authorizer.is_none() {
                return Err(config_invalid(
                    "Authorized mode requires a real Authorizer component",
                    "authorizer",
                ));
            }
            if is_permissive_auth {
                return Err(config_invalid(
                    "Authorized mode rejects default-allow / AllowAll authorizers",
                    "authorizer",
                ));
            }
        }
        EntryAccessMode::Local => {
            if spec.has_provider && authorizer.is_none() {
                return Err(config_invalid(
                    "EntrySpec declares has_provider=true, but no Authorizer component was supplied",
                    "authorizer",
                ));
            }
        }
        EntryAccessMode::Omitted => {}
    }

    let mut reconciled = spec.clone();
    reconciled.sink_present = actual_sink_present;
    reconciled.sink_discards = actual_sink_discards;
    reconciled.provider_default_allow = spec.provider_default_allow || is_permissive_auth;
    reconciled.has_provider = spec.has_provider
        || (spec.mode == EntryAccessMode::Authorized
            && authorizer.is_some()
            && !spec.has_acl
            && spec.acl_root_state == AclRootState::None
            && !spec.discover);
    reconciled.has_host_verifier = spec.has_host_verifier && authorizer.is_some();

    let scope = compile_entry_scope(&reconciled)?;

    let mut gov = crate::governed::GovernedConfig::default();
    let compiled_auth: Option<std::sync::Arc<dyn crate::authorizer::Authorizer>> = match scope.mode
    {
        EntryAccessMode::Public => Some(std::sync::Arc::new(PublicEntryAuthorizer::new(
            std::sync::Arc::clone(&registry),
            scope.clone(),
            open_world_grants.clone(),
        ))),
        EntryAccessMode::Local => {
            if authorizer.is_none() && scope.allowed_targets.is_none() {
                gov.local_zero_config = true;
                None
            } else if scope.allowed_targets.is_some() {
                Some(std::sync::Arc::new(ScopedAuthorizer::new(
                    std::sync::Arc::clone(&registry),
                    authorizer,
                    scope.clone(),
                    open_world_grants.clone(),
                )))
            } else {
                authorizer
            }
        }
        _ => {
            if scope.allowed_targets.is_some() {
                Some(std::sync::Arc::new(ScopedAuthorizer::new(
                    std::sync::Arc::clone(&registry),
                    authorizer,
                    scope.clone(),
                    open_world_grants.clone(),
                )))
            } else {
                authorizer
            }
        }
    };
    gov.authorizer = compiled_auth;
    gov.audit_sink = audit_sink;
    gov.audit_failure_policy = if scope.audit_mode == EffectiveAuditMode::Required {
        crate::audit::AuditFailurePolicy::FailClosed
    } else {
        crate::audit::AuditFailurePolicy::FailOpen
    };
    gov.audit_disabled = scope.audit_mode == EffectiveAuditMode::Disabled;
    gov.entry_scope = Some(scope.clone());

    let ex = std::sync::Arc::new(crate::executor::Executor::in_memory_governed(
        std::sync::Arc::clone(&registry),
        gov,
    ));
    Ok(BoundEntry::new(registry, ex, scope, open_world_grants))
}

/// Narrowed runtime entry handle bound to an immutable [`EntryScope`] (APCore 0.35).
pub struct BoundEntry {
    registry: std::sync::Arc<crate::registry::Registry>,
    executor: std::sync::Arc<crate::executor::Executor>,
    scope: EntryScope,
    open_world_grants: HashMap<(String, String), String>,
    closed: std::sync::atomic::AtomicBool,
}

impl BoundEntry {
    #[must_use]
    pub fn new(
        registry: std::sync::Arc<crate::registry::Registry>,
        executor: std::sync::Arc<crate::executor::Executor>,
        scope: EntryScope,
        open_world_grants: HashMap<(String, String), String>,
    ) -> Self {
        Self {
            registry,
            executor,
            scope,
            open_world_grants,
            closed: std::sync::atomic::AtomicBool::new(false),
        }
    }

    #[must_use]
    pub fn scope(&self) -> &EntryScope {
        &self.scope
    }

    #[must_use]
    pub fn registry(&self) -> &std::sync::Arc<crate::registry::Registry> {
        &self.registry
    }

    #[must_use]
    pub fn executor(&self) -> &std::sync::Arc<crate::executor::Executor> {
        &self.executor
    }

    #[must_use]
    pub fn is_closed(&self) -> bool {
        self.closed.load(std::sync::atomic::Ordering::SeqCst)
    }

    pub fn close(&self) {
        self.closed.store(true, std::sync::atomic::Ordering::SeqCst);
    }

    fn ensure_open(&self) -> Result<(), ModuleError> {
        if self.is_closed() {
            return Err(ModuleError::new(
                ErrorCode::ExecutionCancelled,
                format!("BoundEntry '{}' is closed", self.scope.entry_id),
            ));
        }
        Ok(())
    }

    fn target_allowed_by_scope(&self, module_id: &str) -> bool {
        target_allowed_by_scope(
            &self.registry,
            &self.scope,
            &self.open_world_grants,
            module_id,
        )
    }

    fn executor_enforces_scope(&self) -> bool {
        self.executor
            .governed_config()
            .and_then(|cfg| cfg.entry_scope.as_ref())
            .is_some_and(|s| s.entry_id == self.scope.entry_id)
    }

    pub async fn invoke(
        &self,
        module_id: &str,
        inputs: Value,
        ctx: Option<&crate::context::Context<Value>>,
        version_hint: Option<&str>,
    ) -> Result<crate::outcome::InvocationOutcome<Value>, ModuleError> {
        self.ensure_open()?;
        if self.executor_enforces_scope() || self.target_allowed_by_scope(module_id) {
            return Ok(self
                .executor
                .invoke(module_id, inputs, ctx, version_hint)
                .await);
        }
        let invocation_id = format!("inv-{}", Uuid::new_v4());
        let attempt_id = format!("att-{}", Uuid::new_v4());
        let trace_id = ctx.map_or_else(
            || Uuid::new_v4().simple().to_string(),
            |c| c.trace_id.clone(),
        );
        let idempotency_key = ctx.and_then(|c| c.idempotency_key().map(ToOwned::to_owned));
        let error_message = format!(
            "Target '{module_id}' is outside entry scope '{}'",
            self.scope.entry_id
        );
        if self.scope.audit_mode == EffectiveAuditMode::Disabled {
            return Ok(crate::outcome::resolve_invocation_outcome(
                crate::outcome::ResolveOutcomeInput {
                    invocation_id,
                    attempt_id,
                    trace_id,
                    idempotency_key,
                    audit_id: None,
                    execution_state: crate::audit::ExecutionState::NotExecuted,
                    module_outcome: crate::audit::ModuleOutcome::Unknown,
                    commit_state: crate::audit::CommitState::NotApplicable,
                    audit_status: crate::audit::AuditStatus::Disabled,
                    output: None,
                    module_error_code: None,
                    error_code: Some("ACL_DENIED".to_string()),
                    error_message: Some(error_message),
                    approval: None,
                    transient_retryable: false,
                    pending_audit_activation_failed: false,
                    diagnostics: vec![],
                },
            ));
        }
        let audit_id = format!("aud-{}", Uuid::new_v4());
        let mut audit_status = crate::audit::AuditStatus::PreDispatchOutcomeFailed;
        if let Some(sink) = self
            .executor
            .governed_config()
            .and_then(|cfg| cfg.audit_sink.as_ref())
        {
            if !sink.discards_records() {
                let rec = crate::audit::AuditRecord {
                    audit_id: audit_id.clone(),
                    attempt_id: attempt_id.clone(),
                    phase: crate::audit::AuditPhase::Outcome,
                    trace_id: trace_id.clone(),
                    module_id: module_id.to_string(),
                    module_version: None,
                    version_slot: None,
                    registration_generation: None,
                    caller_id: ctx.and_then(|c| c.caller_id.clone()),
                    identity: None,
                    idempotency_key: idempotency_key.clone(),
                    canonical_args_digest: None,
                    redacted_inputs: None,
                    redacted_output: None,
                    auth_verdict: Some(crate::authorizer::DecisionVerdict::Deny),
                    auth_rule_id: Some(format!("scope:{}", self.scope.entry_id)),
                    auth_phase: Some(crate::authorizer::AuthorizationPhase::PreExecute),
                    approval_status: crate::audit::AuditApprovalStatus::NotRequired,
                    approval_correlation_id: None,
                    execution_state: crate::audit::ExecutionState::NotExecuted,
                    commit_state: crate::audit::CommitState::NotApplicable,
                    outcome: crate::audit::AuditOutcome::Denied,
                    error_code: Some("ACL_DENIED".to_string()),
                    duration_ms: 0,
                    monotonic_ms: 0,
                    wall_utc_ms: None,
                };
                if let Ok(ack) = sink.record(rec).await {
                    if ack.acknowledged {
                        audit_status = crate::audit::AuditStatus::Recorded;
                    }
                }
            }
        }
        Ok(crate::outcome::resolve_invocation_outcome(
            crate::outcome::ResolveOutcomeInput {
                invocation_id,
                attempt_id,
                trace_id,
                idempotency_key,
                audit_id: Some(audit_id),
                execution_state: crate::audit::ExecutionState::NotExecuted,
                module_outcome: crate::audit::ModuleOutcome::Unknown,
                commit_state: crate::audit::CommitState::NotApplicable,
                audit_status,
                output: None,
                module_error_code: None,
                error_code: Some("ACL_DENIED".to_string()),
                error_message: Some(error_message),
                approval: None,
                transient_retryable: false,
                pending_audit_activation_failed: false,
                diagnostics: vec![],
            },
        ))
    }

    pub async fn call(
        &self,
        module_id: &str,
        inputs: Value,
        ctx: Option<&crate::context::Context<Value>>,
        version_hint: Option<&str>,
    ) -> Result<Value, ModuleError> {
        self.ensure_open()?;
        if self.executor_enforces_scope() || self.target_allowed_by_scope(module_id) {
            return self
                .executor
                .call(module_id, inputs, ctx, version_hint)
                .await;
        }
        Err(ModuleError::new(
            ErrorCode::ACLDenied,
            format!(
                "Target '{module_id}' is outside entry scope '{}'",
                self.scope.entry_id
            ),
        ))
    }
}
