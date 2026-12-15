"""Trace and introspection types for the fixed governed execution pipeline.

The editable ``ExecutionStrategy`` / ``PipelineEngine`` / ``Step`` machinery and
its per-step middleware hooks are retired in apcore 0.35. The governed engine in
:mod:`apcore.governed` owns the pipeline; this module keeps only the public
vocabulary it emits.
"""

from __future__ import annotations

from dataclasses import dataclass, field


@dataclass
class StepResult:
    """Result returned by a pipeline step execution."""

    action: str  # "continue", "skip_to", "abort"
    skip_to: str | None = None
    explanation: str | None = None
    confidence: float | None = None
    alternatives: list[str] | None = None


@dataclass
class StepTrace:
    """Records execution details for a single step."""

    name: str
    duration_ms: float
    result: StepResult
    skipped: bool = False
    decision_point: bool = False
    skip_reason: str | None = None


@dataclass
class PipelineTrace:
    """Records execution details for the entire pipeline run."""

    module_id: str
    strategy_name: str
    steps: list[StepTrace] = field(default_factory=list)
    total_duration_ms: float = 0.0
    success: bool = False


@dataclass
class StrategyInfo:
    """AI-introspectable description of an execution strategy."""

    name: str
    step_count: int
    step_names: list[str]
    description: str

    def __str__(self) -> str:
        return f"{self.step_count}-step pipeline: " + " → ".join(self.step_names)


@dataclass(frozen=True)
class GovernanceState:
    """What is actually gating an executor's registry (PROTOCOL_SPEC 6.6.5).

    Eight plain observations plus one derived flag. ``acl is not None`` is not
    the answer to "what is gating this registry": the ACL and approval gates are
    fixed pipeline steps, so an executor can hold an ACL that no step consults.

    Returned by :meth:`apcore.Executor.governance_state`. Pure data: reading it
    enforces nothing and changes nothing.
    """

    control_modules_registered: bool
    """At least one ``system.control.*`` module is in the registry."""

    read_modules_registered: bool
    """At least one read-only ``system.*`` module is in the registry."""

    acl_configured: bool
    """An ACL object is attached to the executor."""

    builtin_acl_gate_wired: bool
    """The fixed pipeline runs the built-in ACL gate, matched by TYPE."""

    approval_handler_configured: bool
    """An ``ApprovalHandler`` is attached."""

    builtin_approval_gate_wired: bool
    """The fixed pipeline runs the built-in approval gate, matched by TYPE."""

    policy_strict: bool
    """An ``ExecutionPolicy`` with ``strict=True`` is attached."""

    all_control_modules_require_approval: bool
    """Every registered ``system.control.*`` module declares ``requires_approval``.

    Required by the derived flag because the two gates are not symmetric
    (PROTOCOL_SPEC 6.6.5.1.1): ``acl_check`` evaluates every call, but
    ``approval_gate`` resolves per module and returns before consulting the
    handler when the module does not need approval. ``False`` when no control
    module is registered.
    """

    unprotected_control_surface: bool
    """Control modules are registered and no recognised built-in gate engages.

    Reports the **absence of a gate**, never the presence of protection: a wired
    ACL that permits every call still yields ``False``. And ``True`` does not
    mean the call will succeed -- an upstream gateway is invisible here by
    construction.
    """

    governed_assembly: bool = True
    """Always ``True`` in 0.35; retained so callers reading the field keep working."""
