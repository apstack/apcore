---
description: "Approval in the governed pipeline, with read-only verification, atomic single-use consumption, and approval bindings."
---

# Approval System

The approval gate decides whether an authorized invocation needs sign-off before dispatch. APCore 0.35 enforces approval inside the fixed [governed pipeline](./execution-pipeline.md). [Core Contracts §2.5](../spec/0.35-core-contracts.md#25-merged-approval-gate-single-use-credentials-and-mutation-integrity) defines the binding and lifecycle requirements.

## Approval Gate

Core normalizes and validates business arguments before it requests approval. It combines the module's effective `requires_approval` annotation, the execution policy, and the two authorization decisions. A requirement from any of these sources is sufficient. A missing handler fails the call closed when approval or credential verification is required.

1. Step 1 separates the caller's resume credential from business arguments.
2. Step 7 computes the approval requirement from the validated invocation. A new request goes to `request_approval`. A resumed invocation goes to `verify_approval` with the credential, binding, and current time. Verification is read-only.
3. Step 8 resolves the audit intent. The handler atomically compares and consumes a verified credential before Core dispatches the module.

Core verifies any supplied credential regardless of the current approval requirement. Invalid or already used credentials return `APPROVAL_DENIED` without issuing another approval request. A failed mandatory audit reservation leaves the credential unconsumed.

A preflight call reports the effective approval requirement without invoking the approval handler. At startup, `governance_state` also reports whether a handler is configured.

## ApprovalHandler Protocol

| Operation | Python and Rust | TypeScript |
|---|---|---|
| Request a new decision | `request_approval` | `requestApproval` |
| Verify an issued grant against the invocation | `verify_approval` | `verifyApproval` |
| Atomically consume a verified grant | `consume_approval` | `consumeApproval` |

All three operations are asynchronous. Verification and consumption receive the same credential and complete `ApprovalBinding`. Each check uses the current time. A durable store uses its own authoritative clock and shared revocation state. It must check scope, expiry, revocation, and consumption state during the atomic update, even after successful verification.

### Approval request

- `module_id` and `action` identify the resolved module. `caller_id` is absent for an external call.
- `arguments` holds a detached, redacted projection of validated input. The canonical digest binds the approval to the full validated input.
- `ApprovalBinding` binds the grant to the registry namespace, module and version, registration generation, caller, identity, arguments digest, and trusted scope. The scope includes the entry, partition, authority, approval requirement, and revocation epoch.
- `attempt_id` and `audit_required` let the store correlate required audit acknowledgement with the attempt that created the grant.

### Decisions

| Status | Outcome |
|---|---|
| `approved` | An immediate approval can proceed to admission. A resumed invocation must first consume the issued grant. |
| `rejected` | Core returns `APPROVAL_DENIED`. |
| `timeout` | Core returns `APPROVAL_TIMEOUT`. |
| `pending` | An external decision is outstanding. The trusted host handles correlation and later provides the credential to resume the invocation. |

When audit acknowledgement is required, a pending grant starts with an unconfirmed audit gate. An `ApprovalAuditCoordinator` confirms it against the acknowledged audit record before the host can redeem it. An approved decision, a confirmed audit gate, and an unused credential are separate requirements. Keep resume credentials within the trusted control path and use the correlation identifier in telemetry.

An approval provider failure blocks dispatch. Exceptions raised by the request or verification callback are mapped to a structured denial, with deadline and cancellation handled by the runtime.

### In-memory handlers

`InMemoryApprovalHandler` implements the three operations and stores grants in the process. The default decision is rejection. Pass an explicit decision to exercise approval, pending review, or timeout in tests. APCore Kit's protocol adapters can supply their own human approval providers. A service that issues grants across processes or needs to recover them after a restart requires a durable approval store.

## Execution Policy

An `ExecutionPolicy` selects module-level rules using the module ID. A `PolicyRule` can require approval or mark matching calls as destructive. `gate_destructive` defaults to true. Explicit module and registry approval declarations and authorization decisions can independently require approval.

Pass the policy as a typed assembly option. This example adds an approval requirement for matching modules and supplies an immediate approval handler for a local test.

=== "Python"

    ```python
    from apcore import (
        APCore, APCoreOptions, AllowAllAuthorizer, ExecutionPolicy,
        InMemoryApprovalHandler, InMemoryAuditSink, PolicyRule,
    )

    policy = ExecutionPolicy([
        PolicyRule("orders.delete_*", requires_approval=True, reason="human sign-off"),
    ])
    client = APCore(options=APCoreOptions(
        authorizer=AllowAllAuthorizer(),
        audit_sink=InMemoryAuditSink(),
        approval_handler=InMemoryApprovalHandler(default_decision="approved"),
        policy=policy,
    ))
    ```

=== "TypeScript"

    ```typescript
    import {
      APCore, AllowAllAuthorizer, ExecutionPolicy, InMemoryApprovalHandler,
      InMemoryAuditSink, PolicyRule,
    } from "apcore-js";

    const client = new APCore({
      authorizer: new AllowAllAuthorizer(),
      auditSink: new InMemoryAuditSink(),
      approvalHandler: new InMemoryApprovalHandler("approved"),
      policy: new ExecutionPolicy([
        new PolicyRule("orders.delete_*", { requiresApproval: true, reason: "human sign-off" }),
      ]),
    });
    ```

=== "Rust"

    ```rust
    use std::sync::Arc;

    use apcore::{
        APCore, APCoreOptions, AllowAllAuthorizer, ExecutionPolicy,
        InMemoryApprovalHandler, InMemoryAuditSink, ModuleError, PolicyRule,
    };

    fn main() -> Result<(), ModuleError> {
        let policy = ExecutionPolicy::new(vec![PolicyRule::new("orders.delete_*")?
            .with_requires_approval(true)
            .with_reason("human sign-off")]);
        let _client = APCore::from_options(APCoreOptions {
            authorizer: Some(Arc::new(AllowAllAuthorizer)),
            audit_sink: Some(Arc::new(InMemoryAuditSink::default())),
            approval_handler: Some(Arc::new(InMemoryApprovalHandler::new("approved"))),
            policy: Some(policy),
            ..Default::default()
        });
        Ok(())
    }
    ```

## Conformance

`approval_gate.json` checks approval status and dispatch. `final_snapshot_approval_binding.json` checks the live and registered annotation union, final binding, expiry and revocation before consumption, and concurrent resume. The [conformance inventory](../spec/conformance.md) records the published cases.
