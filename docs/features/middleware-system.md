---
description: "Typed hooks for input normalization, admission, attempt resources, and settled outcomes."
---

# Typed Execution Hooks

The [governed pipeline](./execution-pipeline.md) exposes hooks at specific steps. A host supplies these providers to the executor during assembly. Core controls when each provider runs and reads the results under that step's contract.

| Hook | What it can do | Boundary |
|---|---|---|
| Normalizer, Step 4 | Transform detached business inputs before schema validation. | Pure and credential-free. Argument-dependent authorization evaluates the validated result. |
| `AdmissionGuard`, Step 8 | Reject an attempt or reserve reversible in-memory capacity. | Receives an admission view without raw business inputs or credentials. |
| `ResourceFactory`, Step 9 | Open a lease and expose a scoped business view through an injection key. | Core opens dependencies in order and closes leases in reverse order once the attempt is safe to release. |
| `UnitOfWorkFactory`, Steps 9–10 | Open one transaction for a unary invocation. | Core owns commit and rollback. Modules receive a scoped business view. |
| Outcome observer, Step 11 | Collect telemetry from the settled, redacted outcome. | A synchronous observer must return promptly. Its return value and exceptions cannot change the invocation result. |

Authorization, approval, and audit each have a separate provider contract. See [Extension System](./extension-system.md) for assembly and [Core Contracts](../spec/0.35-core-contracts.md#25-merged-approval-gate-single-use-credentials-and-mutation-integrity) for the governing invariants.

## Outcome observers

The Python and TypeScript clients and executors expose `add_outcome_observer` / `addOutcomeObserver` and remove by object identity. Rust returns a registration ID from `add_outcome_observer`; pass that ID to `remove_outcome_observer`.

Outcome observers receive a redacted snapshot for telemetry. Use an [audit sink](../spec/0.35-core-contracts.md#31-auditrecord-and-auditsink-protocol) for audit intent and terminal audit acknowledgements. [Error History](./error-history.md) and [Metrics and Usage](./metrics-and-usage.md) show the built-in perception observers.

## Context namespacing

Application-owned values that must propagate to child calls can use [`Context.data`](./context-object.md#data-key-convention). Reusable integrations use `ext.<vendor>.` keys. Core reserves `_apcore.` keys. Use an attempt's scoped resource handle for attempt-owned resources.

<span id="onion-execution"></span>
<span id="registration-and-removal"></span>

## Migrating from middleware

Core 0.34 supported generic `Middleware` and `StepMiddleware`. In 0.35, input transformation belongs in a normalizer, admission control belongs in a guard, and read-only telemetry belongs in an outcome observer. Output transformations belong in the module before it returns. Host retry drivers observe the settled outcome and submit a fresh attempt when eligible. See the [migration guide](../guides/middleware.md) and the [v0.34.1 middleware reference](https://github.com/apstack/apcore/blob/v0.34.1/docs/features/middleware-system.md) for the earlier API.
