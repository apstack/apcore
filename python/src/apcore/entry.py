"""Per-entry trust binding, EntryScope compilation, and BoundEntry (APCore 0.35).

Implements the exact 600-case entry assembly matrix from application.md and
integration.md, shared identically by Core and Kit App/transports.
"""

from __future__ import annotations

import uuid
from collections.abc import AsyncGenerator
from contextlib import AsyncExitStack
from dataclasses import dataclass, field, replace
from types import MappingProxyType
from typing import Any, Literal, Mapping

from apcore.errors import ModuleError

__all__ = [
    "EntryAccessMode",
    "AuditDeclaration",
    "EffectiveAuditMode",
    "EffectiveAccessSource",
    "PublicOpenWorldGrant",
    "EntrySpec",
    "EntryScope",
    "AssemblyConfigError",
    "BoundEntry",
    "PublicEntryAuthorizer",
    "ScopedAuthorizer",
    "compile_entry_scope",
    "compile_bound_entry",
    "evaluate_assembly_matrix_case",
    "project_safe_outcome_for_model",
]

EntryAccessMode = Literal["local", "public", "host_managed", "authorized", "omitted"]
AuditDeclaration = Literal["omitted", "disabled", "required", "best_effort"]
EffectiveAuditMode = Literal["disabled", "required", "best_effort"]
EffectiveAccessSource = Literal["none", "provider", "acl", "root", "discovery", "public", "host"]


class AssemblyConfigError(ModuleError):
    """Raised when entry assembly configuration is invalid or conflicting (CONFIG_INVALID)."""

    def __init__(self, message: str, *, field_name: str | None = None) -> None:
        details: dict[str, Any] = {}
        if field_name is not None:
            details["field"] = field_name
        super().__init__(
            code="CONFIG_INVALID",
            message=message,
            details=details,
            retryable=False,
            user_fixable=True,
        )


@dataclass(frozen=True)
class PublicOpenWorldGrant:
    """Explicit per-(capability, version) external-resource permission for Public entries."""

    module_id: str
    module_version: str
    resource_scope: str


@dataclass(frozen=True)
class EntrySpec:
    """Declarative specification for compiling an immutable EntryScope."""

    mode: EntryAccessMode = "local"
    remote: bool = False
    multi_tenant: bool = False
    entry_id: str | None = None
    audit: AuditDeclaration = "omitted"
    sink_present: bool = False
    sink_discards: bool = False
    has_provider: bool = False
    provider_default_allow: bool = False
    has_acl: bool = False
    acl_root_state: Literal["none", "valid", "invalid"] = "none"
    discover: bool = False
    implicit_state: Literal["none", "valid", "invalid", "missing"] = "none"
    has_identity_source: bool = False
    has_host_verifier: bool = False
    has_partition_source: bool = False
    public_catalogue_state: Literal[
        "none", "exact_public_readonly", "wildcard", "write", "approval", "unclassified"
    ] = "none"
    public_open_world: bool | None = None
    public_allow_open_world: bool = False
    public_resource_scope: str | None = None
    allowed_targets: tuple[str, ...] | None = None
    open_world_grants: tuple[PublicOpenWorldGrant, ...] = ()
    policy_revision: str = "0"
    revocation_epoch: int = 0
    requires_pending_approval_coordination: bool = False
    has_approval_audit_coordinator: bool = False
    partition_revocation_epochs: Mapping[str, int] = field(default_factory=dict)


@dataclass(frozen=True)
class EntryScope:
    """Compiled, immutable trust scope attached to a BoundEntry."""

    entry_id: str
    mode: Literal["local", "public", "host_managed", "authorized"]
    remote: bool
    multi_tenant: bool
    access_source: EffectiveAccessSource
    audit_mode: EffectiveAuditMode
    allowed_targets: frozenset[str] | None
    open_world_grants: Mapping[tuple[str, str], str]
    policy_revision: str
    revocation_epoch: int
    local_instance_scope_id: str | None = None
    partition_revocation_epochs: Mapping[str, int] = field(default_factory=lambda: MappingProxyType({}))

    def to_assembly_result(self) -> dict[str, str]:
        return {"access_source": self.access_source, "audit": self.audit_mode}


def _resolve_audit(
    declaration: AuditDeclaration, *, sink_present: bool, sink_discards: bool
) -> EffectiveAuditMode:
    if sink_discards:
        raise AssemblyConfigError(
            "Discarding audit sinks (including NoopAuditSink) are not valid audit sinks",
            field_name="audit_sink",
        )
    if declaration == "omitted":
        return "required" if sink_present else "disabled"
    if declaration == "disabled":
        if sink_present:
            raise AssemblyConfigError(
                "audit='disabled' conflicts with an explicitly configured audit_sink",
                field_name="audit",
            )
        return "disabled"
    if declaration == "required":
        if not sink_present:
            raise AssemblyConfigError(
                "audit='required' requires a real (non-discarding) audit_sink",
                field_name="audit_sink",
            )
        return "required"
    if declaration == "best_effort":
        if not sink_present:
            raise AssemblyConfigError(
                "audit='best_effort' requires a real (non-discarding) audit_sink",
                field_name="audit_sink",
            )
        return "best_effort"
    raise AssemblyConfigError(f"Unknown audit declaration: {declaration!r}", field_name="audit")


def compile_entry_scope(spec: EntrySpec) -> EntryScope:
    """Validate and compile *spec* into an immutable EntryScope or raise AssemblyConfigError."""
    # 1. Audit truth table
    effective_audit = _resolve_audit(
        spec.audit, sink_present=spec.sink_present, sink_discards=spec.sink_discards
    )

    is_remote = spec.remote or spec.mode != "local"
    if spec.mode == "omitted":
        raise AssemblyConfigError("Remote entries must explicitly declare an access mode", field_name="mode")

    # 2. Remote audit constraint (all remote modes require real sink; only Public allows best_effort)
    if is_remote:
        if effective_audit != "required" and not (
            spec.mode == "public" and effective_audit == "best_effort"
        ):
            raise AssemblyConfigError(
                f"Remote mode '{spec.mode}' does not permit audit='{effective_audit}'",
                field_name="audit",
            )

    # 3. Pending approval audit coordination check
    if (
        spec.requires_pending_approval_coordination
        and effective_audit == "required"
        and not spec.has_approval_audit_coordinator
    ):
        raise AssemblyConfigError(
            "Required audit with pending approvals requires an ApprovalAuditCoordinator or atomic store",
            field_name="approval_audit_coordinator",
        )

    # 4. Mode-specific access source resolution
    explicit_sources: list[EffectiveAccessSource] = []
    if spec.has_provider:
        explicit_sources.append("provider")
    if spec.has_acl:
        explicit_sources.append("acl")
    if spec.acl_root_state != "none":
        if spec.acl_root_state == "invalid":
            raise AssemblyConfigError("Explicit acl.root path is invalid or missing", field_name="acl.root")
        explicit_sources.append("root")
    if spec.discover:
        if spec.implicit_state != "valid":
            raise AssemblyConfigError(
                "Explicit ACL discovery enabled but no valid policy found at ./acl",
                field_name="discover",
            )
        explicit_sources.append("discovery")

    access_source: EffectiveAccessSource

    if spec.mode == "local":
        if spec.remote:
            raise AssemblyConfigError("Local mode cannot be bound to a remote surface", field_name="mode")
        if spec.multi_tenant:
            raise AssemblyConfigError("Local mode cannot be multi-tenant", field_name="multi_tenant")
        if len(explicit_sources) > 1:
            raise AssemblyConfigError(
                f"Conflicting authorization sources: {', '.join(explicit_sources)}",
                field_name="authorizer",
            )
        access_source = explicit_sources[0] if explicit_sources else "none"

    elif spec.mode == "public":
        if spec.multi_tenant:
            raise AssemblyConfigError("Public mode is strictly single-tenant", field_name="multi_tenant")
        if explicit_sources:
            raise AssemblyConfigError(
                "Public mode does not accept additional provider, ACL, acl.root, or discovery sources",
                field_name="authorizer",
            )
        if spec.public_catalogue_state != "exact_public_readonly":
            raise AssemblyConfigError(
                f"Public mode requires an exact readonly public catalogue, got '{spec.public_catalogue_state}'",
                field_name="catalogue",
            )
        # open_world defaults to True when omitted
        effective_open_world = True if spec.public_open_world is None else spec.public_open_world
        if effective_open_world:
            if not spec.public_allow_open_world or not spec.public_resource_scope:
                raise AssemblyConfigError(
                    "Public capability with open_world=true requires explicit allowOpenWorld=true and bounded resource_scope",
                    field_name="open_world",
                )
        access_source = "public"

    elif spec.mode == "host_managed":
        if explicit_sources:
            raise AssemblyConfigError(
                "HostManaged mode does not accept separate provider, ACL, acl.root, or discovery sources",
                field_name="authorizer",
            )
        if not spec.has_identity_source or not spec.has_host_verifier:
            raise AssemblyConfigError(
                "HostManaged mode requires both a trusted identity source and a per-operation verifier",
                field_name="verifier",
            )
        if spec.multi_tenant and not spec.has_partition_source:
            raise AssemblyConfigError(
                "Multi-tenant HostManaged mode requires a trusted partition_source",
                field_name="partition_source",
            )
        access_source = "host"

    elif spec.mode == "authorized":
        if not spec.has_identity_source:
            raise AssemblyConfigError(
                "Authorized mode requires a trusted identity source",
                field_name="identity",
            )
        if spec.provider_default_allow:
            raise AssemblyConfigError(
                "Authorized mode rejects default-allow / AllowAll authorizers",
                field_name="authorizer",
            )
        if len(explicit_sources) != 1:
            raise AssemblyConfigError(
                f"Authorized mode requires exactly one authorization source, got {len(explicit_sources)}",
                field_name="authorizer",
            )
        if spec.multi_tenant and not spec.has_partition_source:
            raise AssemblyConfigError(
                "Multi-tenant Authorized mode requires a trusted partition_source",
                field_name="partition_source",
            )
        access_source = explicit_sources[0]

    else:
        raise AssemblyConfigError(f"Unsupported entry mode: {spec.mode!r}", field_name="mode")

    entry_id = spec.entry_id or f"{spec.mode}:{uuid.uuid4().hex}"
    local_scope_id = uuid.uuid4().hex if spec.mode == "local" else None
    grants_map = MappingProxyType(
        {(g.module_id, g.module_version): g.resource_scope for g in spec.open_world_grants}
    )
    partition_epochs = dict(spec.partition_revocation_epochs)
    if any(
        type(epoch) is not int or not 0 <= epoch <= (1 << 53) - 1
        for epoch in (spec.revocation_epoch, *partition_epochs.values())
    ) or any(not isinstance(key, str) or not key for key in partition_epochs):
        raise AssemblyConfigError("Invalid approval revocation epoch configuration", field_name="revocation_epoch")

    return EntryScope(
        entry_id=entry_id,
        mode=spec.mode,
        remote=is_remote,
        multi_tenant=spec.multi_tenant,
        access_source=access_source,
        audit_mode=effective_audit,
        allowed_targets=frozenset(spec.allowed_targets) if spec.allowed_targets is not None else None,
        open_world_grants=grants_map,
        policy_revision=spec.policy_revision,
        revocation_epoch=spec.revocation_epoch,
        local_instance_scope_id=local_scope_id,
        partition_revocation_epochs=MappingProxyType(partition_epochs),
    )


def evaluate_assembly_matrix_case(inp: Mapping[str, Any]) -> dict[str, str]:
    """Drive compile_entry_scope from a check-assembly.py fixture input dict."""
    sink_raw = inp.get("sink", False)
    sink_discards = sink_raw == "noop"
    sink_present = sink_raw is True

    root_raw = inp.get("root")
    acl_root_state: Literal["none", "valid", "invalid"] = (
        "valid" if root_raw == "valid" else "invalid" if root_raw == "invalid" else "none"
    )
    implicit_raw = inp.get("implicit")
    implicit_state: Literal["none", "valid", "invalid", "missing"] = (
        implicit_raw if implicit_raw in {"valid", "invalid", "missing"} else "none"
    )
    cat_raw = inp.get("catalogue")
    catalogue_state: Any = (
        cat_raw
        if cat_raw in {"exact_public_readonly", "wildcard", "write", "approval", "unclassified"}
        else "none"
    )

    spec = EntrySpec(
        mode=inp.get("mode", "local"),
        remote=bool(inp.get("remote", False)),
        multi_tenant=bool(inp.get("multi_tenant", False)),
        audit=inp.get("audit", "omitted"),
        sink_present=sink_present,
        sink_discards=sink_discards,
        has_provider=bool(inp.get("provider", False)),
        provider_default_allow=bool(inp.get("default_allow", False)),
        has_acl=bool(inp.get("acl", False)),
        acl_root_state=acl_root_state,
        discover=bool(inp.get("discover", False)),
        implicit_state=implicit_state,
        has_identity_source=bool(inp.get("identity", False)),
        has_host_verifier=bool(inp.get("verifier", False)),
        has_partition_source=bool(inp.get("partition_source", False)),
        public_catalogue_state=catalogue_state,
        public_open_world=inp.get("open_world", None),
        public_allow_open_world=bool(inp.get("allow_open_world", False)),
        public_resource_scope=inp.get("resource_scope", None),
    )
    try:
        scope = compile_entry_scope(spec)
        return scope.to_assembly_result()
    except AssemblyConfigError as exc:
        return {"error": exc.code}


_MODEL_SAFE_MESSAGES: dict[str, str] = {
    "ACL_DENIED": "Access denied",
    "POLICY_DENIED": "Policy denied",
    "APPROVAL_DENIED": "Approval denied",
    "APPROVAL_PENDING": "Approval required",
    "APPROVAL_TIMEOUT": "Approval timed out",
    "SCHEMA_VALIDATION_ERROR": "Validation failed",
    "GENERAL_INVALID_INPUT": "Invalid input",
    "MODULE_NOT_FOUND": "Capability not found",
    "MODULE_DISABLED": "Capability is disabled",
    "MODULE_TIMEOUT": "Execution timed out",
    "EXECUTION_CANCELLED": "Execution cancelled",
    "MODULE_EXECUTE_ERROR": "Execution failed",
    "RESOURCE_ACQUISITION_FAILED": "Resource unavailable",
    "TRANSACTION_BEGIN_FAILED": "Transaction failed to start",
    "TRANSACTION_COMMIT_FAILED": "Transaction commit failed",
    "TRANSACTION_COMMIT_UNKNOWN": "Transaction outcome uncertain; reconcile required",
    "TRANSACTION_ROLLBACK_FAILED": "Transaction rollback uncertain; reconcile required",
    "AUDIT_RESERVATION_FAILED": "Audit reservation failed",
    "AUDIT_PRE_DISPATCH_FAILED": "Audit confirmation failed",
    "AUDIT_POST_COMMIT_FAILED": "Audit recording failed; reconcile required",
}


def project_safe_outcome_for_model(outcome: Any) -> dict[str, Any]:
    """Pure in-memory safe projection for untrusted model/transport surfaces.

    Never exposes raw approval credentials, full AuditRecord objects, internal stack
    traces, raw exception text, or unauthorized tool names (IV-18).
    """
    if outcome.status == "succeeded":
        return {
            "status": "succeeded",
            "output": outcome.output if isinstance(outcome.output, dict) else {},
        }
    projected: dict[str, Any] = {
        "status": outcome.status,
        "execution_state": outcome.execution_state,
        "retryable": outcome.retryable,
    }
    if outcome.error is not None:
        code = outcome.error.code
        projected["error"] = {
            "code": code,
            "message": _MODEL_SAFE_MESSAGES.get(code, "Execution failed"),
        }
    if outcome.recovery is not None:
        projected["recovery"] = {"action": outcome.recovery.action}
    if outcome.status == "pending_approval" and outcome.approval is not None:
        projected["approval"] = {
            "status": outcome.approval.status,
            "approval_correlation_id": outcome.approval.approval_correlation_id,
        }
    return projected


def _public_target_allowed(
    scope: EntryScope,
    module_id: str,
    annotations: Any,
    module_version: str | None,
) -> bool:
    """Check whether an already-resolved target is allowed by *scope*.

    Consumes the version-resolved, OR-merged annotations computed by the
    governed PEP / discovery path rather than re-deriving governance flags.
    """
    if scope.allowed_targets is not None and module_id not in scope.allowed_targets:
        return False
    if scope.mode != "public":
        return True
    ann = annotations
    if ann is None:
        return False
    if not getattr(ann, "readonly", False) or getattr(ann, "destructive", False):
        return False
    if getattr(ann, "requires_approval", False):
        return False
    open_world = getattr(ann, "open_world", True)
    if open_world:
        version = module_version
        if not version:
            return False
        if (module_id, version) not in scope.open_world_grants:
            return False
    return True


def _merge_public_annotations(live: Any, declared: Any) -> Any:
    from apcore.schema.annotations import governance_union

    live_annotations = governance_union(live, None)
    declared_annotations = governance_union(declared, None)
    merged = governance_union(live_annotations, declared_annotations)
    if merged is None or live_annotations is None or declared_annotations is None:
        return merged
    return replace(
        merged,
        readonly=live_annotations.readonly and declared_annotations.readonly,
        open_world=live_annotations.open_world or declared_annotations.open_world,
    )


def _resolve_effective_annotations(
    registry: Any, module_id: str, version_hint: str | None = None
) -> tuple[Any, str] | None:
    from apcore.module import ModuleAnnotations

    try:
        module, desc, handle = registry.resolve_slot_snapshot(module_id, version_hint=version_hint)
    except Exception:
        return None
    declared = getattr(desc, "annotations", None) if desc is not None else None
    merged = _merge_public_annotations(getattr(module, "annotations", None), declared)
    if not isinstance(merged, ModuleAnnotations):
        merged = ModuleAnnotations()
    version = (
        getattr(desc, "version", None)
        if desc is not None and getattr(desc, "version", None)
        else getattr(handle, "version_slot", None) or "1.0.0"
    )
    return merged, str(version)


def _merge_live_annotations(
    registry: Any,
    module_id: str,
    annotations: Any,
    version: str | None,
) -> tuple[Any, str | None]:
    resolved = _resolve_effective_annotations(registry, module_id, version)
    if resolved is None:
        return None, version
    live_ann, resolved_version = resolved
    return _merge_public_annotations(live_ann, annotations), resolved_version


def _target_allowed_by_scope(
    registry: Any,
    scope: EntryScope,
    module_id: str,
    *,
    version_hint: str | None = None,
) -> bool:
    if scope.allowed_targets is not None and module_id not in scope.allowed_targets:
        return False
    if scope.mode != "public":
        return True
    resolved = _resolve_effective_annotations(registry, module_id, version_hint)
    if resolved is None:
        return False
    ann, version = resolved
    return _public_target_allowed(scope, module_id, ann, version)


class PublicEntryAuthorizer:
    """Live two-phase Authorizer compiled for a validated Public EntryScope.

    Dynamically re-checks Registry annotations on every visibility and authorize
    call so hot-swapping a public readonly module to write (PG-08) immediately
    tightens access without relying on stale catalogue caches.
    """

    def __init__(self, registry: Any, scope: EntryScope) -> None:
        self._registry = registry
        self._scope = scope

    async def authorize(self, request: Any) -> Any:
        from apcore.authorizer import AccessDecision

        annotations, version = _merge_live_annotations(
            self._registry, request.module_id, request.annotations, request.module_version
        )
        if _public_target_allowed(self._scope, request.module_id, annotations, version):
            return AccessDecision(verdict="allow", rule_id=f"public:{self._scope.entry_id}")
        return AccessDecision(
            verdict="deny",
            reason=f"Target '{request.module_id}' is outside public entry scope '{self._scope.entry_id}'",
            rule_id=f"scope:{self._scope.entry_id}",
        )

    def check_visibility(self, module_id: str, descriptor: Any, context: Any) -> Any:
        from apcore.authorizer import VisibilityDecision

        annotations = getattr(descriptor, "annotations", None) if descriptor is not None else None
        version = getattr(descriptor, "version", None) if descriptor is not None else None
        annotations, version = _merge_live_annotations(self._registry, module_id, annotations, version)
        if _public_target_allowed(self._scope, module_id, annotations, version):
            return VisibilityDecision(visible=True, access_hint="allowed")
        return VisibilityDecision(
            visible=False,
            access_hint="denied",
            reason=f"Target '{module_id}' is outside public entry scope '{self._scope.entry_id}'",
        )


class ScopedAuthorizer:
    """Two-phase Authorizer enforcing EntryScope target boundaries before delegating."""

    def __init__(self, registry: Any, inner: Any | None, scope: EntryScope) -> None:
        self._registry = registry
        self._inner = inner
        self._scope = scope

    async def authorize(self, request: Any) -> Any:
        import inspect
        from apcore.authorizer import AccessDecision

        if self._scope.mode == "public":
            annotations, version = _merge_live_annotations(
                self._registry, request.module_id, request.annotations, request.module_version
            )
        else:
            annotations, version = request.annotations, request.module_version
        if not _public_target_allowed(self._scope, request.module_id, annotations, version):
            return AccessDecision(
                verdict="deny",
                reason=f"Target '{request.module_id}' is outside entry scope '{self._scope.entry_id}'",
                rule_id=f"scope:{self._scope.entry_id}",
            )
        if self._inner is None:
            return AccessDecision(verdict="allow", rule_id=f"scope:{self._scope.entry_id}")
        decision = self._inner.authorize(request)
        if inspect.isawaitable(decision):
            return await decision
        return decision

    def check_visibility(self, module_id: str, descriptor: Any, context: Any) -> Any:
        from apcore.authorizer import VisibilityDecision

        annotations = getattr(descriptor, "annotations", None) if descriptor is not None else None
        version = getattr(descriptor, "version", None) if descriptor is not None else None
        if self._scope.mode == "public":
            annotations, version = _merge_live_annotations(self._registry, module_id, annotations, version)
        if not _public_target_allowed(self._scope, module_id, annotations, version):
            return VisibilityDecision(
                visible=False,
                access_hint="denied",
                reason=f"Target '{module_id}' is outside entry scope '{self._scope.entry_id}'",
            )
        if self._inner is None:
            return VisibilityDecision(visible=True, access_hint="allowed")
        return self._inner.check_visibility(module_id, descriptor, context)


def compile_bound_entry(
    registry: Any,
    spec: EntrySpec,
    *,
    audit_sink: Any | None = None,
    authorizer: Any | None = None,
    host_verifier: Any | None = None,
    identity_source: Any | None = None,
    approval_handler: Any | None = None,
    policy: Any | None = None,
    approval_audit_coordinator: Any | None = None,
    normalizers: Any | None = None,
    admission_guards: Any | None = None,
    resource_factories: Any | None = None,
    unit_of_work_factory: Any | None = None,
    outcome_observers: Any | None = None,
    clock: Any | None = None,
    settings_provider: Any | None = None,
) -> BoundEntry:
    """Validate real runtime components against *spec*, compile EntryScope, and build BoundEntry.

    Never trusts caller-supplied boolean claims (`sink_present`, `has_provider`,
    `has_host_verifier`, `has_approval_audit_coordinator`) when the corresponding
    real runtime component is absent, discarding, or permissive.
    """
    from dataclasses import replace

    from apcore.audit import is_discarding_audit_sink
    from apcore.authorizer import AllowAllAuthorizer
    from apcore.executor import Executor

    # 1. Reconcile real audit sink against declarative flags
    actual_sink_present = audit_sink is not None
    actual_sink_discards = is_discarding_audit_sink(audit_sink)
    if spec.sink_present and not actual_sink_present:
        raise AssemblyConfigError(
            "EntrySpec declares sink_present=True, but no real audit_sink was supplied",
            field_name="audit_sink",
        )
    if actual_sink_discards:
        raise AssemblyConfigError(
            "Discarding audit sinks (including NoopAuditSink) are not valid audit sinks",
            field_name="audit_sink",
        )

    # 2. Reconcile real authorization / verification components against mode
    effective_verifier = host_verifier if host_verifier is not None else authorizer
    is_permissive_auth = isinstance(effective_verifier, AllowAllAuthorizer)

    if spec.mode == "public":
        if authorizer is not None or host_verifier is not None:
            raise AssemblyConfigError(
                "Public mode does not accept an external Authorizer or host verifier",
                field_name="authorizer",
            )
    elif spec.mode == "host_managed":
        if effective_verifier is None or is_permissive_auth:
            raise AssemblyConfigError(
                "HostManaged mode requires a real, non-permissive host verifier / Authorizer component",
                field_name="verifier",
            )
    elif spec.mode == "authorized":
        if authorizer is None:
            raise AssemblyConfigError(
                "Authorized mode requires a real Authorizer component",
                field_name="authorizer",
            )
        if isinstance(authorizer, AllowAllAuthorizer):
            raise AssemblyConfigError(
                "Authorized mode rejects default-allow / AllowAll authorizers",
                field_name="authorizer",
            )
    elif spec.mode == "local":
        if spec.has_provider and authorizer is None:
            raise AssemblyConfigError(
                "EntrySpec declares has_provider=True, but no Authorizer component was supplied",
                field_name="authorizer",
            )

    # 3. Reconcile approval audit coordinator
    actual_coordinator = approval_audit_coordinator is not None
    if spec.has_approval_audit_coordinator and not actual_coordinator:
        raise AssemblyConfigError(
            "EntrySpec declares has_approval_audit_coordinator=True, but no coordinator was supplied",
            field_name="approval_audit_coordinator",
        )

    reconciled_spec = replace(
        spec,
        sink_present=actual_sink_present,
        sink_discards=actual_sink_discards,
        has_provider=(
            spec.has_provider
            or (
                spec.mode in ("authorized", "local")
                and authorizer is not None
                and not spec.has_acl
                and spec.acl_root_state == "none"
                and not spec.discover
            )
        ),
        provider_default_allow=spec.provider_default_allow or is_permissive_auth,
        has_host_verifier=(spec.has_host_verifier and effective_verifier is not None) or (host_verifier is not None),
        has_identity_source=spec.has_identity_source or (identity_source is not None),
        has_approval_audit_coordinator=actual_coordinator,
    )
    scope = compile_entry_scope(reconciled_spec)

    # 4. Build the real runtime Authorizer bound to the compiled EntryScope
    compiled_authorizer: Any | None
    local_zero_config = False
    if scope.mode == "public":
        compiled_authorizer = PublicEntryAuthorizer(registry, scope)
    elif scope.mode == "local":
        if authorizer is None and scope.allowed_targets is None:
            compiled_authorizer = None
            local_zero_config = True
        elif scope.allowed_targets is not None:
            compiled_authorizer = ScopedAuthorizer(registry, authorizer, scope)
        else:
            compiled_authorizer = authorizer
    elif scope.mode == "host_managed":
        compiled_authorizer = (
            ScopedAuthorizer(registry, effective_verifier, scope)
            if scope.allowed_targets is not None
            else effective_verifier
        )
    else:  # authorized
        compiled_authorizer = (
            ScopedAuthorizer(registry, authorizer, scope)
            if scope.allowed_targets is not None
            else authorizer
        )

    ex = Executor(
        registry,
        authorizer=compiled_authorizer,
        audit_sink=audit_sink,
        audit_failure_policy="fail_closed" if scope.audit_mode == "required" else "fail_open",
        audit_disabled=(scope.audit_mode == "disabled"),
        local_zero_config=local_zero_config,
        approval_handler=approval_handler,
        policy=policy,
        approval_audit_coordinator=approval_audit_coordinator,
        normalizers=list(normalizers) if normalizers else None,
        admission_guards=list(admission_guards) if admission_guards else None,
        resource_factories=list(resource_factories) if resource_factories else None,
        unit_of_work_factory=unit_of_work_factory,
        outcome_observers=list(outcome_observers) if outcome_observers else None,
        clock=clock,
        settings_provider=settings_provider,
        entry_scope=scope,
    )
    ex.seal_execution_extensions()
    return BoundEntry(registry=registry, executor=ex, scope=scope)


class BoundEntry:
    """Narrowed runtime entry handle bound to an immutable EntryScope (APCore 0.35).

    Consumed directly by Kit transports (`mcp`, `a2a`, `cli`) and host adapters so
    discovery, preflight, invocation, and streaming all share one immutable scope.
    """

    def __init__(self, *, registry: Any, executor: Any, scope: EntryScope) -> None:
        self._registry = registry
        self._executor = executor
        self._scope = scope
        self._closed = False

    @property
    def scope(self) -> EntryScope:
        return self._scope

    @property
    def registry(self) -> Any:
        return self._registry

    @property
    def executor(self) -> Any:
        return self._executor

    @property
    def is_closed(self) -> bool:
        return self._closed

    @property
    def remote_governance_ready(self) -> bool:
        """Whether this live entry is enforced by a matching remote Core runtime."""
        from apcore.executor import Executor

        return (
            not self._closed
            and self._scope.remote
            and isinstance(self._executor, Executor)
            and self._executor.registry is self._registry
            and self._executor_enforces_scope()
            and self._executor.remote_governance_ready
        )

    def allows_target(self, module_id: str, *, version_hint: str | None = None) -> bool:
        """Check entry target restrictions for a host operation such as trace dispatch."""
        self._ensure_open()
        return self._target_allowed_by_scope(module_id, version_hint=version_hint)

    def _ensure_open(self) -> None:
        if self._closed:
            raise ModuleError(
                code="EXECUTION_CANCELLED",
                message=f"BoundEntry '{self._scope.entry_id}' is closed",
                retryable=False,
            )

    def _target_allowed_by_scope(self, module_id: str, *, version_hint: str | None = None) -> bool:
        return _target_allowed_by_scope(self._registry, self._scope, module_id, version_hint=version_hint)

    def _executor_enforces_scope(self) -> bool:
        gov_cfg = getattr(self._executor, "_governed_config", None)
        return gov_cfg is not None and getattr(gov_cfg, "entry_scope", None) is self._scope

    def _entry_clock(self, context: Any = None) -> Any:
        from apcore.clock import SystemClock

        context_clock = getattr(context, "clock", None) if context is not None else None
        if context_clock is not None:
            return context_clock
        gov_cfg = getattr(self._executor, "_governed_config", None)
        cfg_clock = getattr(gov_cfg, "clock", None) if gov_cfg is not None else None
        return cfg_clock if cfg_clock is not None else SystemClock()

    async def _emit_scope_denial_audit(
        self,
        *,
        module_id: str,
        context: Any,
        attempt_id: str,
        trace_id: str,
        audit_id: str,
    ) -> Any:
        failure_status: Any = (
            "dropped_fail_open" if self._scope.audit_mode == "best_effort" else "pre_dispatch_outcome_failed"
        )
        gov_cfg = getattr(self._executor, "_governed_config", None)
        if gov_cfg is None or getattr(gov_cfg, "audit_disabled", False):
            return failure_status
        sink = getattr(gov_cfg, "audit_sink", None)
        if sink is None:
            return failure_status
        from apcore.audit import AuditRecord, _safe_audit_rule_id, is_discarding_audit_sink

        if is_discarding_audit_sink(sink):
            return failure_status
        clock = self._entry_clock(context)
        try:
            rec = AuditRecord(
                audit_id=audit_id,
                attempt_id=attempt_id,
                phase="outcome",
                trace_id=trace_id,
                module_id=module_id,
                module_version=None,
                version_slot=None,
                registration_generation=None,
                caller_id=getattr(context, "caller_id", None),
                identity=None,
                idempotency_key=getattr(context, "idempotency_key", None),
                canonical_args_digest=None,
                redacted_inputs=None,
                redacted_output=None,
                auth_verdict="deny",
                auth_rule_id=_safe_audit_rule_id(f"scope:{self._scope.entry_id}"),
                approval_status="not_required",
                approval_correlation_id=None,
                execution_state="not_executed",
                outcome="denied",
                error_code="ACL_DENIED",
                duration_ms=0,
                monotonic_ms=clock.monotonic_ms(),
                wall_utc_ms=clock.wall_utc_ms(),
                auth_phase="pre_execute",
                commit_state="not_applicable",
            )
            ack = await sink.record(rec)
        except Exception:
            return failure_status
        return "recorded" if getattr(ack, "acknowledged", False) is True else failure_status

    def discover(self, context: Any = None, **options: Any) -> Any:
        self._ensure_open()
        page = self._executor.list_callable(context=context, **options)
        if self._scope.allowed_targets is None and self._scope.mode != "public":
            return page
        filtered = tuple(
            item for item in page.items
            if self._target_allowed_by_scope(item.module_id, version_hint=item.version)
        )
        return type(page)(items=filtered, next_cursor=page.next_cursor)

    async def preflight(
        self,
        module_id: str,
        inputs: dict[str, Any] | None = None,
        context: Any = None,
        *,
        version_hint: str | None = None,
    ) -> Any:
        self._ensure_open()
        if not self._target_allowed_by_scope(module_id, version_hint=version_hint):
            from apcore.module import PreflightCheckResult, PreflightResult

            return PreflightResult(
                valid=False,
                checks=[
                    PreflightCheckResult(
                        check="entry_scope",
                        passed=False,
                        error={"code": "ACL_DENIED", "message": f"Target '{module_id}' not allowed in entry scope"},
                    )
                ],
            )
        return await self._executor.validate_async(module_id, inputs, context, version_hint=version_hint)

    async def invoke(
        self,
        module_id: str,
        inputs: dict[str, Any] | None = None,
        context: Any = None,
        *,
        version_hint: str | None = None,
        invocation_id: str | None = None,
    ) -> Any:
        from apcore.outcome import resolve_invocation_outcome

        self._ensure_open()
        if self._executor_enforces_scope() or self._target_allowed_by_scope(
            module_id, version_hint=version_hint
        ):
            if invocation_id is None:
                return await self._executor.invoke(module_id, inputs, context=context, version_hint=version_hint)
            return await self._executor.invoke(
                module_id, inputs, context=context, version_hint=version_hint, invocation_id=invocation_id,
            )

        # Fallback for manually constructed BoundEntry whose Executor was not wrapped:
        # Never fabricate audit_status='recorded' without a verified sink ACK.
        attempt_id = f"att-{uuid.uuid4().hex}"
        invocation_id = invocation_id or f"inv-{uuid.uuid4().hex}"
        trace_id = getattr(context, "trace_id", None) or uuid.uuid4().hex
        idempotency_key = getattr(context, "idempotency_key", None)
        error_message = f"Target '{module_id}' is outside entry scope '{self._scope.entry_id}'"

        if self._scope.audit_mode == "disabled":
            return resolve_invocation_outcome(
                invocation_id=invocation_id,
                attempt_id=attempt_id,
                trace_id=trace_id,
                idempotency_key=idempotency_key,
                audit_id=None,
                execution_state="not_executed",
                module_outcome="unknown",
                commit_state="not_applicable",
                audit_status="disabled",
                error_code="ACL_DENIED",
                error_message=error_message,
            )

        audit_id = f"aud-{uuid.uuid4().hex}"
        audit_status = await self._emit_scope_denial_audit(
            module_id=module_id,
            context=context,
            attempt_id=attempt_id,
            trace_id=trace_id,
            audit_id=audit_id,
        )
        return resolve_invocation_outcome(
            invocation_id=invocation_id,
            attempt_id=attempt_id,
            trace_id=trace_id,
            idempotency_key=idempotency_key,
            audit_id=audit_id,
            execution_state="not_executed",
            module_outcome="unknown",
            commit_state="not_applicable",
            audit_status=audit_status,
            error_code="ACL_DENIED",
            error_message=error_message,
        )

    async def call(
        self,
        module_id: str,
        inputs: dict[str, Any] | None = None,
        context: Any = None,
        *,
        version_hint: str | None = None,
    ) -> dict[str, Any]:
        self._ensure_open()
        if self._executor_enforces_scope() or self._target_allowed_by_scope(
            module_id, version_hint=version_hint
        ):
            output: dict[str, Any] = await self._executor.call_async(
                module_id, inputs, context=context, version_hint=version_hint
            )
            return output
        if self._scope.audit_mode != "disabled":
            await self._emit_scope_denial_audit(
                module_id=module_id,
                context=context,
                attempt_id=f"att-{uuid.uuid4().hex}",
                trace_id=getattr(context, "trace_id", None) or uuid.uuid4().hex,
                audit_id=f"aud-{uuid.uuid4().hex}",
            )
        from apcore.errors import ACLDeniedError

        raise ACLDeniedError(caller_id=getattr(context, "caller_id", None), target_id=module_id)

    async def _denied_stream(self, module_id: str, context: Any) -> AsyncGenerator[dict[str, Any], None]:
        if self._scope.audit_mode != "disabled":
            await self._emit_scope_denial_audit(
                module_id=module_id,
                context=context,
                attempt_id=f"att-{uuid.uuid4().hex}",
                trace_id=getattr(context, "trace_id", None) or uuid.uuid4().hex,
                audit_id=f"aud-{uuid.uuid4().hex}",
            )
        from apcore.errors import ACLDeniedError

        raise ACLDeniedError(caller_id=getattr(context, "caller_id", None), target_id=module_id)
        yield {}  # pragma: no cover

    def stream(
        self,
        module_id: str,
        inputs: dict[str, Any] | None = None,
        context: Any = None,
        *,
        version_hint: str | None = None,
    ) -> Any:
        self._ensure_open()
        if self._executor_enforces_scope() or self._target_allowed_by_scope(
            module_id, version_hint=version_hint
        ):
            return self._executor.stream(module_id, inputs, context=context, version_hint=version_hint)
        return self._denied_stream(module_id, context)

    def stream_with_completion(
        self,
        module_id: str,
        inputs: dict[str, Any] | None = None,
        context: Any = None,
        *,
        version_hint: str | None = None,
    ) -> Any:
        self._ensure_open()
        if self._executor_enforces_scope() or self._target_allowed_by_scope(
            module_id, version_hint=version_hint
        ):
            return self._executor.stream_with_completion(
                module_id, inputs, context=context, version_hint=version_hint
            )
        from apcore.streaming import StreamExecution, _StreamObservation

        def source(_observation: _StreamObservation, _scope: AsyncExitStack) -> AsyncGenerator[dict[str, Any], None]:
            return self._denied_stream(module_id, context)

        return StreamExecution(
            source,
            ["output_validation", "middleware_after"],
            captures_completion=True,
            await_cleanup_on_close=True,
        )

    async def close(self) -> None:
        self._closed = True
