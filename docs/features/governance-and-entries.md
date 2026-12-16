---
description: "Core 0.35 governance primitives: two-phase Authorizer, two-phase AuditSink, EntrySpec/BoundEntry trust binding, five-dimension InvocationOutcome, CallBudget, and durable InputResume."
---

# Governance, Entries & Outcomes

<!-- preamble-tier-doc -->
> **Type:** Reference. **Normative spec:** [0.35 Core Contracts](../spec/0.35-core-contracts.md) §2–§3 and [Invocation Outcome Schema](https://github.com/apstack/apcore/blob/main/schemas/invocation-outcome.schema.json).

Core `0.35` separates the **Policy Enforcement Point (PEP)** in `apcore` from host-owned policy engines, storage, and transports in `apcore-kit` or your application. Every governed invocation relies on five pure-memory contracts:

| Contract | Pipeline Stage | Role |
|---|---|---|
| [`Authorizer`](#1-two-phase-authorizer) | Steps 3 & 6 (+ discovery) | Two-phase access control (`pre_execute` before input disclosure, `post_validation` against frozen inputs) |
| [`AuditSink`](#2-two-phase-auditsink) | Steps 8 & 11 | Pre-dispatch `intent` reservation and post-dispatch `outcome` settlement with `AuditAck` |
| [`EntrySpec` / `EntryScope` / `BoundEntry`](#3-entry-trust-binding-entryspec--boundentry) | Host entry boundary | Compiles an explicit access mode (`local`, `public`, `host_managed`, `authorized`) and audit posture |
| [`InvocationOutcome`](#4-five-dimension-invocationoutcome) | Step 11 (settlement) | Authoritative execution state, audit status, retryability, and `RecoveryAction` for callers and AI agents |
| [`CallBudget` & `InputResume`](#5-callbudget-and-durable-inputresume) | Steps 1–6 | Per-tree call budgets and snapshot verification on resumption after `InputRequiredError` |

---

## 1. Two-Phase `Authorizer`

Core invokes the configured `Authorizer` twice per call:

1. **Phase 1 (`pre_execute`, Step 3)** — Receives caller identity, `caller_id`, target `module_id`, version, and annotations (`inputs` is `None`/`null`). Runs **before** input validation or disabled-module disclosure. Returning `allow_conditional` allows progression to Steps 4–6 only and still requires Phase 2.
2. **Phase 2 (`post_validation`, Step 6)** — Receives the validated, frozen `InvocationSnapshot` inputs and lossless `apcore-canon-v1` `canonical_args_digest`. Returning `allow_conditional` in Phase 2 fails closed with `POLICY_EVALUATION_ERROR`.
3. **Capability discovery (`check_visibility`)** — Synchronous visibility check returning `VisibilityDecision` (`visible` + `access_hint`: `allowed` | `requires_approval` | `conditional` | `denied` | `unknown`).

### Built-in Pure-Memory Stubs

Core ships four zero-I/O implementations. For YAML ACL rules (`default_effect: deny`, conditions, hot-reload), wire `apcore-kit/config`'s ACL engine as your `Authorizer` (see [ACL Configuration Guide](../guides/acl-configuration.md)).

| Stub | Behavior | Typical use |
|---|---|---|
| `DenyAllAuthorizer` | Denies every call and hides all modules | Fail-closed baseline / negative tests |
| `StaticAllowlistAuthorizer` | Permits only listed target module IDs | Embedded CLI, browser, or narrow single-purpose hosts |
| `CallbackAuthorizer` | Delegates to a host-supplied function | Custom in-process policy or external PDP bridge (OPA, Cedar, OpenFGA) |
| `AllowAllAuthorizer` | Permits every call | Local demos and unit tests only |

=== "Python"

    ```python
    from apcore import (
        APCore,
        APCoreOptions,
        InMemoryAuditSink,
        ModuleAnnotations,
        StaticAllowlistAuthorizer,
    )

    # Allow top-level callers (caller_id=None) to invoke "orders.lookup".
    authorizer = StaticAllowlistAuthorizer([(None, "orders.lookup")])
    audit_sink = InMemoryAuditSink()
    client = APCore(options=APCoreOptions(authorizer=authorizer, audit_sink=audit_sink))


    @client.module(
        id="orders.lookup",
        description="Look up an order by ID",
        annotations=ModuleAnnotations(readonly=True),
    )
    def lookup(order_id: str) -> dict[str, str]:
        return {"order_id": order_id, "status": "shipped"}


    result = client.call("orders.lookup", {"order_id": "ord-42"})
    assert result["status"] == "shipped"
    ```

=== "TypeScript"

    ```typescript
    import {
      APCore,
      InMemoryAuditSink,
      StaticAllowlistAuthorizer,
      createAnnotations,
    } from 'apcore-js';

    // Allow top-level callers (callerId=null) to invoke "orders.lookup".
    const authorizer = new StaticAllowlistAuthorizer([[null, 'orders.lookup']]);
    const auditSink = new InMemoryAuditSink();
    const client = new APCore({ authorizer, auditSink });

    await client.register('orders.lookup', {
      description: 'Look up an order by ID',
      annotations: createAnnotations({ readonly: true }),
      inputSchema: {
        type: 'object',
        properties: { order_id: { type: 'string' } },
        required: ['order_id'],
      },
      outputSchema: {
        type: 'object',
        properties: {
          order_id: { type: 'string' },
          status: { type: 'string' },
        },
        required: ['order_id', 'status'],
      },
      execute: (inputs: Record<string, unknown>) => ({
        order_id: inputs.order_id as string,
        status: 'shipped',
      }),
    });

    const result = await client.call('orders.lookup', { order_id: 'ord-42' });
    ```

=== "Rust"

    ```rust
    use std::sync::Arc;
    use apcore::{
        APCore, GovernedClientOptions, GovernedConfig, InMemoryAuditSink,
        StaticAllowlistAuthorizer,
    };

    fn build_client() -> APCore {
        let authorizer = Arc::new(StaticAllowlistAuthorizer::new([(
            None,
            "orders.lookup".to_string(),
        )]));
        let audit_sink = Arc::new(InMemoryAuditSink::default());
        let mut cfg = GovernedConfig::default();
        cfg.authorizer = Some(authorizer);
        cfg.audit_sink = Some(audit_sink);
        APCore::in_memory_governed(GovernedClientOptions {
            governed_config: cfg,
            ..GovernedClientOptions::default()
        })
    }
    ```

---

## 2. Two-Phase `AuditSink`

With audit disabled, Core performs no audit I/O. With audit enabled, a real sink receives two kinds of records.

- **Step 8 (`intent`)** reserves audit evidence before dispatch. Required audit fails closed. A missing or negative acknowledgment blocks dispatch with `AUDIT_RESERVATION_FAILED` and `execution_state="not_executed"`.
- **Step 11 (`outcome`)** settles the attempt, including failures after reservation that prevented dispatch. The record carries `outcome`, `execution_state` and `commit_state`. Correlate it with the intent by `attempt_id`.

Read `audit_status` and `module_outcome` from the settled `InvocationOutcome` after Core processes the acknowledgment. If required audit fails after dispatch, Core surfaces `AUDIT_POST_COMMIT_FAILED`. Best-effort audit preserves the module result and reports a `dropped_fail_open` diagnostic. Either failure disables automatic retries.

Remote `authorized` and `host_managed` entries require audit. A remote `public` entry defaults to required audit and may explicitly select `best_effort` with a real sink.

`InMemoryAuditSink` is built into Core for local runs and unit tests. Production hosts attach a durable sink (database, append-only log, or `apcore-kit/ops` sink) implementing `AuditSink`. Discarding/no-op sinks are rejected for entries that require audit.

=== "Python"

    ```python
    from apcore import AuditFailurePolicy, InMemoryAuditSink

    sink = InMemoryAuditSink()
    policy: AuditFailurePolicy = "fail_closed"
    ```

=== "TypeScript"

    ```typescript
    import { InMemoryAuditSink } from 'apcore-js';

    const sink = new InMemoryAuditSink();
    // Inspect recorded intent and outcome entries in tests:
    const records = sink.records;
    ```

=== "Rust"

    ```rust
    use apcore::{AuditFailurePolicy, InMemoryAuditSink};

    let sink = InMemoryAuditSink::default();
    let _policy = AuditFailurePolicy::FailClosed;
    ```

---

## 3. Entry Trust Binding (`EntrySpec` / `BoundEntry`)

When a host exposes capabilities over an entry point (local CLI, public read-only endpoint, host-managed HTTP route, or multi-tenant authorized surface), it compiles an `EntrySpec` into an immutable `EntryScope` via `compile_entry_scope` / `compileEntryScope`.

| Access Mode | Purpose | Required Posture |
|---|---|---|
| `local` | In-process or local developer calls | Explicit local scope; optional audit |
| `public` | Public read-only catalogue without caller auth | Exact read-only target allowlist; no write/approval capabilities; explicit `PublicOpenWorldGrant` required for `open_world` targets |
| `host_managed` | Host authenticates and authorizes before/alongside Core | Requires a real, non-permissive host verifier (`AllowAllAuthorizer` rejected) |
| `authorized` | Governed internal or remote multi-tenant entry | Requires a real `Authorizer` and non-discarding `AuditSink` |

Invalid or contradictory combinations (for example, `remote=True` with `AllowAllAuthorizer`, or required audit with a discarding sink) fail fast at assembly time with `CONFIG_INVALID` (`AssemblyConfigError`).

For agent-facing surfaces, call `project_safe_outcome_for_model` / `projectSafeOutcomeForModel` to strip host-internal diagnostics before returning an `InvocationOutcome` to an LLM.

=== "Python"

    ```python
    from apcore import EntrySpec, compile_entry_scope

    scope = compile_entry_scope(
        EntrySpec(
            mode="authorized",
            remote=True,
            has_provider=True,
            has_identity_source=True,
            audit="required",
            sink_present=True,
        )
    )
    assert scope.access_source == "provider"
    assert scope.audit_mode == "required"
    ```

=== "TypeScript"

    ```typescript
    import { compileEntryScope } from 'apcore-js';

    const scope = compileEntryScope({
      mode: 'authorized',
      remote: true,
      hasProvider: true,
      hasIdentitySource: true,
      audit: 'required',
      sinkPresent: true,
    });
    ```

=== "Rust"

    ```rust
    use apcore::{compile_entry_scope, AuditDeclaration, EntryAccessMode, EntrySpec};

    let mut spec = EntrySpec::default();
    spec.mode = EntryAccessMode::Authorized;
    spec.remote = true;
    spec.has_provider = true;
    spec.has_identity_source = true;
    spec.audit = AuditDeclaration::Required;
    spec.sink_present = true;

    let scope = compile_entry_scope(&spec).expect("valid authorized entry");
    ```

---

## 4. Five-Dimension `InvocationOutcome`

`InvocationOutcome` (defined by [schemas/invocation-outcome.schema.json](https://github.com/apstack/apcore/blob/main/schemas/invocation-outcome.schema.json)) gives hosts and AI agents an unambiguous summary of every attempt across five orthogonal dimensions:

| Dimension | Values | Why it matters |
|---|---|---|
| `status` | `succeeded` \| `failed` \| `denied` \| `pending_approval` \| `cancelled` \| `timed_out` | High-level attempt result |
| `execution_state` | `not_executed` \| `unknown` \| `executed` | Whether business code may have run |
| `commit_state` | `not_applicable` \| `not_started` \| `committed` \| `rolled_back` \| `unknown` | Outcome of any Step 9–10 `UnitOfWork` |
| `audit_status` | `disabled` \| `recorded` \| `reservation_failed` \| `pre_dispatch_outcome_failed` \| `post_commit_failed` \| `dropped_fail_open` | Whether audit evidence was recorded or failed |
| `recovery.action` | `fix_input` \| `request_access` \| `await_approval` \| `discover_alternative` \| `retry` \| `reconcile` \| `stop` | Deterministic next step for callers, retry drivers, and AI agents |

Retry automatically only when the top-level `retryable` is true **and** `recovery.action` is `retry`. A `not_executed` state alone is insufficient. Never automatically retry an `executed` or `unknown` attempt, even for an idempotent module. Reconcile an unknown outcome against authoritative domain state first.

Use `resolve_invocation_outcome` / `resolveInvocationOutcome` when building custom surface adapters or host retry drivers.

---

## 5. `CallBudget` and Durable `InputResume`

### `CallBudget`

`CallBudget` caps the total number of invocations allowed within a call tree or agent turn, raising `CallBudgetExceededError` (`CALL_BUDGET_EXCEEDED`) once exhausted. Attach a `CallBudget` to `Context` at the entry boundary so nested calls share the same remaining budget.

### Durable `InputResume`

After `InputRequiredError`, the host persists the pending record and collects the answer. The host protects stored arguments from tampering, enforces expiry and prevents replay. `prepare_input_resume` / `prepareInputResume` checks the caller, owner and expiry, then computes a fresh digest over the stored arguments extended with `input_request_id` and `answer`.

Submit the prepared arguments as a fresh call through all 11 steps. At final policy, use `resume.matches(policy_request, now_ms)` to verify the request against the prepared snapshot. This check cannot detect changes to the stored record made before preparation.

=== "Python"

    ```python
    from apcore import CallBudget, InputResume, prepare_input_resume

    budget = CallBudget(max_calls=10)
    snap = budget.snapshot()
    assert snap.calls_used == 0 and snap.calls_reserved == 0
    ```

=== "TypeScript"

    ```typescript
    import { CallBudget, prepareInputResume } from 'apcore-js';

    const budget = new CallBudget({ maxCalls: 10 });
    const snap = budget.snapshot();
    // snap.callsUsed === 0 && snap.callsReserved === 0
    ```

=== "Rust"

    ```rust
    use std::collections::HashMap;
    use apcore::{CallBudget, InputResume, prepare_input_resume};

    let budget = CallBudget::new(Some(10), None, HashMap::new()).expect("valid budget");
    let snap = budget.snapshot();
    assert_eq!(snap.calls_used, 0);
    ```

---

## Related Documentation

- [Execution Pipeline](./execution-pipeline.md) — Fixed 11-step PEP sequence
- [Typed Execution Hooks](./middleware-system.md) — `Normalizer`, `AdmissionGuard`, `ResourceFactory`, `UnitOfWorkFactory`, and `Observer`
- [Approval System](./approval-system.md) — `ApprovalHandler` and single-use snapshot-bound resume
- [0.35 Core Contracts](../spec/0.35-core-contracts.md) — Full normative specification
