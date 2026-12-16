"""APCore 0.35 Runtime Assembly Surface (`apcore.runtime`)."""

from __future__ import annotations

from apcore.approval import InMemoryApprovalHandler
from apcore.approval_scope import ScopedApprovalStore
from apcore.audit import InMemoryAuditSink
from apcore.authorizer import (
    AllowAllAuthorizer,
    CallbackAuthorizer,
    DenyAllAuthorizer,
    StaticAllowlistAuthorizer,
    safe_check_visibility,
)
from apcore.client import APCore, APCoreOptions
from apcore.clock import FakeClock, SystemClock
from apcore.entry import (
    AssemblyConfigError,
    AuditDeclaration,
    EffectiveAccessSource,
    EffectiveAuditMode,
    BoundEntry,
    EntryAccessMode,
    EntryScope,
    EntrySpec,
    PublicEntryAuthorizer,
    PublicOpenWorldGrant,
    ScopedAuthorizer,
    compile_bound_entry,
    compile_entry_scope,
    evaluate_assembly_matrix_case,
    project_safe_outcome_for_model,
)
from apcore.executor import Executor, ExecutorSettings
from apcore.pipeline import GovernanceState
from apcore.governed import GovernedConfig, InvocationSnapshot
from apcore.lifecycle import (
    DrainAbortedContext,
    DrainContext,
    LifecycleError,
    LifecycleModuleReport,
    LifecycleOperation,
    LifecycleReport,
    ModuleReloader,
    ReloadOptions,
    ShutdownOptions,
    UnregisterOptions,
)
from apcore.outcome import resolve_invocation_outcome
from apcore.policy import ExecutionPolicy, PolicyRule
from apcore.registry import GenerationHandle, Registry, ReloadReservation

__all__ = [
    "APCore",
    "APCoreOptions",
    "Registry",
    "GenerationHandle",
    "ReloadReservation",
    "Executor",
    "ExecutorSettings",
    "GovernedConfig",
    "InvocationSnapshot",
    "ExecutionPolicy",
    "PolicyRule",
    "EntryAccessMode",
    "EntryScope",
    "EntrySpec",
    "PublicOpenWorldGrant",
    "AssemblyConfigError",
    "AuditDeclaration",
    "EffectiveAccessSource",
    "EffectiveAuditMode",
    "GovernanceState",
    "PublicEntryAuthorizer",
    "ScopedAuthorizer",
    "compile_bound_entry",
    "evaluate_assembly_matrix_case",
    "BoundEntry",
    "compile_entry_scope",
    "project_safe_outcome_for_model",
    "resolve_invocation_outcome",
    "InMemoryApprovalHandler",
    "ScopedApprovalStore",
    "InMemoryAuditSink",
    "AllowAllAuthorizer",
    "DenyAllAuthorizer",
    "CallbackAuthorizer",
    "StaticAllowlistAuthorizer",
    "safe_check_visibility",
    "FakeClock",
    "SystemClock",
    "LifecycleOperation",
    "LifecycleReport",
    "ModuleReloader",
    "ReloadOptions",
    "LifecycleModuleReport",
    "LifecycleError",
    "ShutdownOptions",
    "UnregisterOptions",
    "DrainContext",
    "DrainAbortedContext",
]
