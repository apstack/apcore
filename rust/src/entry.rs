// APCore 0.35 — Per-entry trust binding, EntryScope compilation, and 600-case assembly matrix.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use uuid::Uuid;

use crate::clock::{Clock, SystemClock};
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

// The independent flags describe caller configuration and capabilities.
#[allow(clippy::struct_excessive_bools)]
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
    pub allowed_targets: Option<Vec<String>>,
    pub policy_revision: String,
    pub revocation_epoch: u64,
    pub partition_revocation_epochs: HashMap<String, u64>,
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
            allowed_targets: None,
            policy_revision: "0".to_string(),
            revocation_epoch: 0,
            partition_revocation_epochs: HashMap::new(),
            requires_pending_approval_coordination: false,
            has_approval_audit_coordinator: false,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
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
    pub partition_revocation_epochs: HashMap<String, u64>,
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
            if sink_present {
                Ok(EffectiveAuditMode::Required)
            } else {
                Err(config_invalid(
                    "audit='required' requires a real (non-discarding) audit_sink",
                    "audit_sink",
                ))
            }
        }
        AuditDeclaration::BestEffort => {
            if sink_present {
                Ok(EffectiveAuditMode::BestEffort)
            } else {
                Err(config_invalid(
                    "audit='best_effort' requires a real (non-discarding) audit_sink",
                    "audit_sink",
                ))
            }
        }
    }
}

// Keep assembly checks in the order that determines which configuration error is returned.
#[allow(clippy::too_many_lines)]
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

    let max_epoch = crate::approval_scope::MAX_REVOCATION_EPOCH;
    if spec.revocation_epoch > max_epoch
        || spec
            .partition_revocation_epochs
            .iter()
            .any(|(partition, epoch)| partition.is_empty() || *epoch > max_epoch)
    {
        return Err(config_invalid(
            "Invalid approval revocation epoch configuration",
            "revocation_epoch",
        ));
    }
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
        allowed_targets: spec
            .allowed_targets
            .as_ref()
            .map(|targets| targets.iter().cloned().collect()),
        policy_revision: spec.policy_revision.clone(),
        revocation_epoch: spec.revocation_epoch,
        partition_revocation_epochs: spec.partition_revocation_epochs.clone(),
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
    let mut spec = EntrySpec {
        mode: match inp.get("mode").and_then(Value::as_str).unwrap_or("local") {
            "local" => EntryAccessMode::Local,
            "public" => EntryAccessMode::Public,
            "host_managed" => EntryAccessMode::HostManaged,
            "authorized" => EntryAccessMode::Authorized,
            _ => EntryAccessMode::Omitted,
        },
        ..EntrySpec::default()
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
        "GENERAL_INVALID_INPUT" | "INVALID_MODULE_ID" | "INVALID_INPUT" => "Invalid input",
        "MODULE_NOT_FOUND" => "Capability not found",
        "MODULE_DISABLED" => "Capability is disabled",
        "MODULE_TIMEOUT" => "Execution timed out",
        "EXECUTION_CANCELLED" => "Execution cancelled",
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

/// Shared Public-scope capability gate. Enforces the exact allowlist, the
/// OR-merged live + descriptor governance annotations, and version-qualified
/// `open_world` grants for the resolved version slot.
fn public_target_allowed(
    scope: &EntryScope,
    open_world_grants: &HashMap<(String, String), String>,
    module_id: &str,
    module_version: &str,
    live: Option<&crate::module::ModuleAnnotations>,
    descriptor: Option<&crate::module::ModuleAnnotations>,
    request: Option<&crate::module::ModuleAnnotations>,
) -> bool {
    if scope
        .allowed_targets
        .as_ref()
        .is_some_and(|allowed| !allowed.contains(module_id))
    {
        return false;
    }
    if scope.mode != EntryAccessMode::Public {
        return true;
    }
    let Some(live_ann) = live else {
        return false;
    };
    let merged = crate::module::ModuleAnnotations::governance_union(Some(live_ann), descriptor);
    let requires_approval = merged.as_ref().is_some_and(|a| a.requires_approval)
        || request.is_some_and(|a| a.requires_approval);
    let destructive =
        merged.as_ref().is_some_and(|a| a.destructive) || request.is_some_and(|a| a.destructive);
    let readonly = live_ann.readonly
        && descriptor.is_none_or(|a| a.readonly)
        && request.is_none_or(|a| a.readonly);
    let open_world = live_ann.open_world
        || descriptor.is_some_and(|a| a.open_world)
        || request.is_some_and(|a| a.open_world);
    if !readonly || destructive || requires_approval {
        return false;
    }
    if open_world
        && !open_world_grants.contains_key(&(module_id.to_string(), module_version.to_string()))
    {
        return false;
    }
    true
}

fn request_allowed_by_scope(
    registry: &crate::registry::Registry,
    scope: &EntryScope,
    open_world_grants: &HashMap<(String, String), String>,
    request: &crate::authorizer::AuthorizationRequest,
) -> bool {
    if scope.mode != EntryAccessMode::Public {
        return public_target_allowed(
            scope,
            open_world_grants,
            &request.module_id,
            &request.module_version,
            None,
            None,
            None,
        );
    }
    let requested_version =
        (!request.module_version.is_empty()).then_some(request.module_version.as_str());
    let Ok((module, descriptor, handle)) =
        registry.resolve_slot_snapshot(&request.module_id, requested_version)
    else {
        return false;
    };
    let live_ann = module.annotations();
    public_target_allowed(
        scope,
        open_world_grants,
        &request.module_id,
        &handle.version_slot,
        Some(&live_ann),
        descriptor.annotations.as_ref(),
        Some(&request.annotations),
    )
}

fn descriptor_allowed_by_scope(
    registry: &crate::registry::Registry,
    scope: &EntryScope,
    open_world_grants: &HashMap<(String, String), String>,
    module_id: &str,
    descriptor: &crate::registry::ModuleDescriptor,
) -> bool {
    if scope.mode != EntryAccessMode::Public {
        return public_target_allowed(
            scope,
            open_world_grants,
            module_id,
            &descriptor.version,
            None,
            None,
            None,
        );
    }
    let requested_version = (!descriptor.version.is_empty()).then_some(descriptor.version.as_str());
    let Ok((module, registry_descriptor, handle)) =
        registry.resolve_slot_snapshot(module_id, requested_version)
    else {
        return false;
    };
    let live_ann = module.annotations();
    public_target_allowed(
        scope,
        open_world_grants,
        module_id,
        &handle.version_slot,
        Some(&live_ann),
        registry_descriptor.annotations.as_ref(),
        descriptor.annotations.as_ref(),
    )
}

fn target_allowed_by_scope(
    registry: &crate::registry::Registry,
    scope: &EntryScope,
    open_world_grants: &HashMap<(String, String), String>,
    module_id: &str,
    version_hint: Option<&str>,
) -> bool {
    if let Some(allowed) = &scope.allowed_targets {
        if !allowed.contains(module_id) {
            return false;
        }
    }
    if scope.mode == EntryAccessMode::Public {
        let Ok((module, descriptor, handle)) =
            registry.resolve_slot_snapshot(module_id, version_hint)
        else {
            return false;
        };
        let live_ann = module.annotations();
        return public_target_allowed(
            scope,
            open_world_grants,
            module_id,
            &handle.version_slot,
            Some(&live_ann),
            descriptor.annotations.as_ref(),
            None,
        );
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
        if request_allowed_by_scope(
            &self.registry,
            &self.scope,
            &self.open_world_grants,
            request,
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
        descriptor: &crate::registry::ModuleDescriptor,
        _context: &crate::context::Context<Value>,
    ) -> Result<crate::authorizer::VisibilityDecision, ModuleError> {
        if descriptor_allowed_by_scope(
            &self.registry,
            &self.scope,
            &self.open_world_grants,
            module_id,
            descriptor,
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
        if !request_allowed_by_scope(
            &self.registry,
            &self.scope,
            &self.open_world_grants,
            request,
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
        if !descriptor_allowed_by_scope(
            &self.registry,
            &self.scope,
            &self.open_world_grants,
            module_id,
            descriptor,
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
// Match the owned grant map accepted by BoundEntry.
#[allow(clippy::implicit_hasher)]
pub fn compile_bound_entry(
    registry: std::sync::Arc<crate::registry::Registry>,
    spec: &EntrySpec,
    authorizer: Option<std::sync::Arc<dyn crate::authorizer::Authorizer>>,
    audit_sink: Option<std::sync::Arc<dyn crate::audit::AuditSink>>,
    open_world_grants: HashMap<(String, String), String>,
) -> Result<BoundEntry, ModuleError> {
    compile_bound_entry_with_approval(
        registry,
        spec,
        authorizer,
        audit_sink,
        None,
        None,
        open_world_grants,
    )
}

/// Compile a verified entry and attach the real approval components used by its executor.
// Match BoundEntry's owned grant map and keep runtime component validation ordered.
#[allow(clippy::implicit_hasher, clippy::too_many_lines)]
pub fn compile_bound_entry_with_approval(
    registry: Arc<crate::registry::Registry>,
    spec: &EntrySpec,
    authorizer: Option<Arc<dyn crate::authorizer::Authorizer>>,
    audit_sink: Option<Arc<dyn crate::audit::AuditSink>>,
    approval_handler: Option<Arc<dyn crate::approval::ApprovalHandler>>,
    approval_audit_coordinator: Option<Arc<dyn crate::approval_scope::ApprovalAuditCoordinator>>,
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

    let actual_coordinator_present = approval_audit_coordinator.is_some();
    if spec.has_approval_audit_coordinator && !actual_coordinator_present {
        return Err(config_invalid(
            "EntrySpec declares an ApprovalAuditCoordinator, but no coordinator was supplied",
            "approval_audit_coordinator",
        ));
    }
    if spec.requires_pending_approval_coordination && approval_handler.is_none() {
        return Err(config_invalid(
            "Pending approval coordination requires an ApprovalHandler",
            "approval_handler",
        ));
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
    reconciled.has_approval_audit_coordinator = actual_coordinator_present;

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
    gov.approval_handler = approval_handler;
    gov.approval_audit_coordinator = approval_audit_coordinator;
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

    /// Whether this live entry is enforced by a matching remote Core runtime.
    #[must_use]
    pub fn remote_governance_ready(&self) -> bool {
        !self.is_closed()
            && self.scope.remote
            && self.executor_enforces_scope()
            && self.executor.remote_governance_ready()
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

    fn target_allowed_by_scope(&self, module_id: &str, version_hint: Option<&str>) -> bool {
        target_allowed_by_scope(
            &self.registry,
            &self.scope,
            &self.open_world_grants,
            module_id,
            version_hint,
        )
    }

    fn executor_enforces_scope(&self) -> bool {
        std::ptr::eq(self.registry.as_ref(), self.executor.registry())
            && self
                .executor
                .governed_config()
                .and_then(|cfg| cfg.entry_scope.as_ref())
                .is_some_and(|scope| scope == &self.scope)
    }

    /// Emit the terminal outcome audit for a fallback scope denial.
    async fn record_scope_denial_audit(
        &self,
        module_id: &str,
        ctx: Option<&crate::context::Context<Value>>,
        attempt_id: &str,
        trace_id: &str,
        idempotency_key: Option<String>,
        audit_id: &str,
    ) -> crate::audit::AuditStatus {
        let clock: Arc<dyn Clock> = ctx
            .and_then(crate::context::Context::clock)
            .or_else(|| {
                self.executor
                    .governed_config()
                    .and_then(|cfg| cfg.clock.clone())
            })
            .unwrap_or_else(|| Arc::new(SystemClock::new()));
        let failure_status = if self.scope.audit_mode == EffectiveAuditMode::BestEffort {
            crate::audit::AuditStatus::DroppedFailOpen
        } else {
            crate::audit::AuditStatus::PreDispatchOutcomeFailed
        };
        let mut audit_status = failure_status;
        if let Some(sink) = self
            .executor
            .governed_config()
            .and_then(|cfg| cfg.audit_sink.as_ref())
        {
            if !sink.discards_records() {
                let identity = ctx.and_then(|c| c.identity.as_ref()).map(|ident| {
                    json!({
                        "id": ident.id(),
                        "type": ident.identity_type(),
                        "roles": ident.roles(),
                    })
                });
                let rec = crate::audit::AuditRecord {
                    audit_id: audit_id.to_string(),
                    attempt_id: attempt_id.to_string(),
                    phase: crate::audit::AuditPhase::Outcome,
                    trace_id: trace_id.to_string(),
                    module_id: module_id.to_string(),
                    module_version: None,
                    version_slot: None,
                    registration_generation: None,
                    caller_id: ctx.and_then(|c| c.caller_id.clone()),
                    identity,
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
                    monotonic_ms: clock.monotonic_ms(),
                    wall_utc_ms: clock.wall_utc_ms(),
                };
                let settlement_deadline =
                    crate::governed::audit_settlement_deadline(clock.as_ref());
                let ack = crate::governed::wait_for_audit_operation(
                    sink.record(rec),
                    clock.as_ref(),
                    Some(settlement_deadline),
                    None,
                )
                .await;
                if ack.is_some_and(|result| result.is_ok_and(|value| value.acknowledged)) {
                    audit_status = crate::audit::AuditStatus::Recorded;
                }
            }
        }
        audit_status
    }

    pub async fn invoke(
        &self,
        module_id: &str,
        inputs: Value,
        ctx: Option<&crate::context::Context<Value>>,
        version_hint: Option<&str>,
    ) -> Result<crate::outcome::InvocationOutcome<Value>, ModuleError> {
        self.ensure_open()?;
        if self.executor_enforces_scope() || self.target_allowed_by_scope(module_id, version_hint) {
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
        let audit_status = self
            .record_scope_denial_audit(
                module_id,
                ctx,
                &attempt_id,
                &trace_id,
                idempotency_key.clone(),
                &audit_id,
            )
            .await;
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
        if self.executor_enforces_scope() || self.target_allowed_by_scope(module_id, version_hint) {
            return self
                .executor
                .call(module_id, inputs, ctx, version_hint)
                .await;
        }
        if self.scope.audit_mode != EffectiveAuditMode::Disabled {
            let attempt_id = format!("att-{}", Uuid::new_v4());
            let trace_id = ctx.map_or_else(
                || Uuid::new_v4().simple().to_string(),
                |c| c.trace_id.clone(),
            );
            let idempotency_key = ctx.and_then(|c| c.idempotency_key().map(ToOwned::to_owned));
            let audit_id = format!("aud-{}", Uuid::new_v4());
            self.record_scope_denial_audit(
                module_id,
                ctx,
                &attempt_id,
                &trace_id,
                idempotency_key,
                &audit_id,
            )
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

    /// Discover capabilities allowed by this entry's immutable scope.
    pub fn discover(
        &self,
        context: Option<&crate::context::Context<Value>>,
        query: crate::capability::CapabilityQuery,
    ) -> Result<crate::capability::CapabilityPage, ModuleError> {
        self.ensure_open()?;
        let page = self.executor.list_callable(context, query)?;
        if self.scope.allowed_targets.is_none() && self.scope.mode != EntryAccessMode::Public {
            return Ok(page);
        }
        let items = page
            .items
            .into_iter()
            .filter(|item| self.target_allowed_by_scope(&item.module_id, Some(&item.version)))
            .collect();
        Ok(crate::capability::CapabilityPage {
            items,
            next_cursor: page.next_cursor,
        })
    }

    /// Run governed preflight after enforcing the entry scope.
    pub async fn preflight(
        &self,
        module_id: &str,
        inputs: Option<&Value>,
        ctx: Option<&crate::context::Context<Value>>,
        version_hint: Option<&str>,
    ) -> crate::module::PreflightResult {
        let scope_denied = |message: String| crate::module::PreflightResult {
            valid: false,
            checks: vec![crate::module::PreflightCheckResult {
                check: "entry_scope".to_string(),
                passed: false,
                error: Some(json!({"code": "ACL_DENIED", "message": message})),
                warnings: vec![],
            }],
            requires_approval: false,
            predicted_changes: vec![],
        };
        if let Err(err) = self.ensure_open() {
            return scope_denied(err.message);
        }
        if !self.executor_enforces_scope() && !self.target_allowed_by_scope(module_id, version_hint)
        {
            return scope_denied(format!("Target '{module_id}' not allowed in entry scope"));
        }
        let empty = json!({});
        let resolved_inputs = inputs.unwrap_or(&empty);
        match self
            .executor
            .validate_with_version_hint(module_id, resolved_inputs, ctx, version_hint)
            .await
        {
            Ok(result) => result,
            Err(err) => crate::module::PreflightResult {
                valid: false,
                checks: vec![crate::module::PreflightCheckResult {
                    check: "entry_scope".to_string(),
                    passed: false,
                    error: Some(err.to_dict()),
                    warnings: vec![],
                }],
                requires_approval: false,
                predicted_changes: vec![],
            },
        }
    }

    /// Stream a governed invocation after enforcing the entry scope.
    pub fn stream<'a>(
        &'a self,
        module_id: &str,
        inputs: Value,
        ctx: Option<&crate::context::Context<Value>>,
        version_hint: Option<&str>,
    ) -> std::pin::Pin<Box<dyn futures_core::Stream<Item = Result<Value, ModuleError>> + Send + 'a>>
    {
        if self.ensure_open().is_ok()
            && (self.executor_enforces_scope()
                || self.target_allowed_by_scope(module_id, version_hint))
        {
            return self.executor.stream(module_id, inputs, ctx, version_hint);
        }
        let module_id_owned = module_id.to_string();
        let ctx_owned = ctx.cloned();
        Box::pin(async_stream::stream! {
            if let Err(err) = self.ensure_open() {
                yield Err(err);
                return;
            }
            let attempt_id = format!("att-{}", Uuid::new_v4());
            let trace_id = ctx_owned.as_ref().map_or_else(
                || Uuid::new_v4().simple().to_string(),
                |c| c.trace_id.clone(),
            );
            let idempotency_key = ctx_owned
                .as_ref()
                .and_then(|c| c.idempotency_key().map(ToOwned::to_owned));
            if self.scope.audit_mode != EffectiveAuditMode::Disabled {
                let audit_id = format!("aud-{}", Uuid::new_v4());
                self.record_scope_denial_audit(
                    &module_id_owned,
                    ctx_owned.as_ref(),
                    &attempt_id,
                    &trace_id,
                    idempotency_key,
                    &audit_id,
                )
                .await;
            }
            yield Err(ModuleError::new(
                ErrorCode::ACLDenied,
                format!(
                    "Target '{module_id_owned}' is outside entry scope '{}'",
                    self.scope.entry_id
                ),
            ));
        })
    }

    /// Stream a governed invocation with a completion handle after enforcing the entry scope.
    pub fn stream_with_completion<'a>(
        &'a self,
        module_id: &str,
        inputs: Value,
        ctx: Option<&crate::context::Context<Value>>,
        version_hint: Option<&str>,
    ) -> (
        crate::stream_completion::StreamChunks<'a>,
        crate::stream_completion::StreamCompletionHandle,
    ) {
        if self.ensure_open().is_ok()
            && (self.executor_enforces_scope()
                || self.target_allowed_by_scope(module_id, version_hint))
        {
            return self
                .executor
                .stream_with_completion(module_id, inputs, ctx, version_hint);
        }
        let (recorder, completion) = crate::stream_completion::StreamRecorder::new(true, true);
        let source = self.stream(module_id, inputs, ctx, version_hint);
        let chunks = crate::stream_completion::StreamChunks::with_close_handler(
            source,
            recorder,
            crate::cancel::CancelToken::new(),
            Box::new(|rec, _tok| {
                rec.finish_with(
                    crate::stream_completion::StreamEndReason::ConsumerClosed,
                    None,
                );
            }),
        );
        (chunks, completion)
    }
}
