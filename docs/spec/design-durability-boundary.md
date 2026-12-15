---
description: "apcore's boundary with durable execution: the hooks retry/replay/workflow layers may rely on, what apcore deliberately leaves to them, and how they integrate."
---

# Durability Boundary

apcore governs **single module calls**. **Durable execution** — retry across crashes, replay after restart, deduplication of logically-equivalent invocations, long-running pause/resume, persistent task queues — is a runtime concern layered above it. AI agent runtimes and workflow systems routinely need it; apcore does not implement it.

This page states:

1. **What apcore guarantees** — the stable hooks any retry/replay/workflow layer above apcore MAY rely on.
2. **What apcore deliberately does not do** — so integrators know which concerns they own.
3. **How a downstream layer integrates** — vendor-neutral patterns built only from existing apcore primitives.
4. **Gap watchlist** — decisions deferred until real usage provides evidence.

[0.35 Core Contracts](./0.35-core-contracts.md) define the refocused execution and audit contracts. [The protocol specification](./protocol-spec.md) defines the remaining protocol rules.

---

## 1. Position

apcore defines how modules are described, validated, governed, observed, and invoked through an 11-step execution pipeline. It is intentionally:

- **Single-call scoped.** The pipeline operates on one module invocation at a time. apcore has no concept of a "workflow" spanning multiple module calls.
- **Stateless across invocations.** No `PipelineContext` state is preserved between calls. Each call starts a fresh pipeline.
- **Interfaces plus reference implementations.** apcore ships interfaces and in-memory reference behaviour. Production backends (persistent task stores, distributed approval handlers, replay engines) belong to applications, framework adapters, or community packages.

Workflow orchestration — sagas, fan-out/fan-in, multi-step compensation, cross-call state machines, durable pause/resume of arbitrary execution — is outside apcore's scope. See [`POSITIONING.md`](../POSITIONING.md).

---

## 2. Stable hooks (downstream layers MAY rely on these)

The following primitives are part of apcore's normative surface and are stable within a major version under [protocol-spec §13.5](./protocol-spec.md#135-backwardforward-compatibility-matrix).

### 2.1 Context serialization

`Context` serializes to a JSON-compatible object and back (`Context.serialize()` / `Context.deserialize()`); the rules are normative in [protocol-spec §5.7](./protocol-spec.md#57-context-parameter-specification). Key guarantees:

- `trace_id`, `caller_id`, `call_chain`, `identity` round-trip losslessly.
- `data` round-trips for all serializable values; non-serializable values (functions, sockets, connections) are skipped with a logged warning, and keys starting with `_` are never serialized.
- `executor`, `cancel_token`, `services` are runtime injects and **MUST NOT** be serialized.

This is what lets a Context cross a queue, a job board, or a persistent task store and be rehydrated later — the foundation of any cross-process retry/replay layer.

### 2.2 The `_approval_token` pause/resume contract (Approval Phase B)

Step 7 of the fixed pipeline decides whether approval is required. When a
host handler returns pending, the public outcome can carry an
`approval_correlation_id`. The host uses that identifier to locate the
approval flow and delivers any redeemable credential through a trusted
channel. A public error or audit record never delivers the credential.

The host stores the original request or its equivalent and permits resumption
only from a valid decision. Submit the credential as invocation metadata or
through the SDK's `_approval_token` carrier. Core strips the credential before
normalization, starts a fresh traversal from Step 1, checks the current
authorization and validated binding, then verifies in Step 7 and consumes
in Step 8 after the audit reservation. Required audit also needs durable
confirmation of the earlier pending record.

For restart or replica continuity, the host supplies a durable store and reuses
a registry namespace only when the bound registrations and generations are
continuous. See [Core Contracts §2.4–2.5](./0.35-core-contracts.md).

### 2.3 The `TaskStore` interface

APCore Kit owns the optional `AsyncTaskManager` and `TaskStore`. The host
supplies persistent storage, decides how to handle tasks left by a failed
worker and reconciles uncertain side effects before resubmission. See the
[Kit runtime contract](https://apcore-kit.apstack.org/spec/runtime/).

### 2.4 Built-in extension points

Core owns the typed extension slots in [the governed pipeline](./0.35-core-contracts.md#23-normative-pep-execution-sequence).
Use the Authorizer for policy, the ApprovalHandler for approval, ResourceFactory
and UnitOfWorkFactory for managed resources and transactions, and AuditSink or
read-only OutcomeObservers for outcome reporting. Retry, replay and persistent
task scheduling are host operations performed around fresh invocations.

### 2.5 Module annotations relevant to retry safety

The following annotations are inputs to retry/replay decisions (see [`schema-system.md`](../features/schema-system.md)):

- `idempotent: bool` — repeated calls with identical arguments are safe.
- `readonly: bool` — the module performs no observable mutation; trivially retry-safe.
- `destructive: bool` — the module performs irreversible mutation; warrants caution before retry.
- `requires_approval: bool` — the module requires explicit approval; engages the Phase B contract above.

Annotations are **declarative metadata**. apcore does not make retry decisions from them — that is a runtime decision — but they are part of the module's published contract, so downstream layers can rely on them.

### 2.6 `context.data` for runtime state

`context.data` is the carrier for state that threads through a call without becoming part of apcore's normative schema. Its key space is partitioned ([Context Object](../features/context-object.md#data-key-convention)):

| Prefix | Owner |
|---|---|
| `_apcore.` | The framework (reserved; never serialized) |
| `ext.<vendor>.` | Reusable third-party code — retry/replay runtimes, adapters, integrations |
| no prefix | The application's own modules and entry point; `x-correlation-id` is the well-known key for an external correlation ID ([protocol-spec §5.7](./protocol-spec.md#57-context-parameter-specification)) |

Strings, numbers, booleans, lists and JSON-serializable objects in `context.data` round-trip through `Context.serialize()` / `Context.deserialize()`. This makes it the place to carry idempotency keys, replay flags, attempt counters, deadlines, runtime correlation IDs and other non-normative per-call state. A downstream runtime keeps its own keys under `ext.<vendor>.`; apcore defines no dedup behaviour of its own.

### 2.7 Opt-in durable input recovery

When a host needs to pause before an effectful call to collect additional user input across process restarts — without checkpointing a running pipeline — the Core SDKs provide an opt-in helper surface (`InputRequiredError`, `InputResume`, `prepare_input_resume` / `prepareInputResume`, wire codes `INPUT_REQUIRED` and `INPUT_RESUME_UNAVAILABLE`):

1. **Persist before signaling.** The host persists a closed JSON input record (`request_id`, `expires_at_ms`, `module_id`, `module_version`, `caller_id`, direct `owner` `{issuer, type, id}`, and canonical `arguments`) and returns `InputRequiredError(request_id, expires_at_ms)` (`INPUT_REQUIRED`, non-retryable). Business arguments, identities, and approval tokens are never exposed in this error.
2. **Prepare a fresh call.** When the answer arrives, the host calls `prepare_input_resume(record, answer, identity, caller_id, now_ms)` (`prepareInputResume` in TypeScript) with a newly authenticated direct `Identity` and trusted UTC clock. Unknown, malformed, expired (`now_ms >= expires_at_ms`), or unauthorized records fail closed with `INPUT_RESUME_UNAVAILABLE`.
3. **Bind at final policy.** The host starts a fresh ordinary Core call using `resume.arguments` and composes `resume.matches(policy_request, now_ms)` into its `PolicyEvaluator`. ACL, current approval policy, schema validation, and the host's own transactional expiry/dedup check all run on the live call.

See the runnable multi-process SQLite example in `examples/python/durable-input/` and the shared conformance fixture `conformance/fixtures/durable_input.json`.

---

## 3. Explicit non-goals

apcore deliberately does **not** ship the following. They are runtime concerns.

### 3.1 Mid-pipeline checkpointing of `PipelineContext`

The pipeline is stateless across invocations. There is no `CheckpointStore`, no per-step persistence, no resume from Step 6. Pending approval and host-managed durable input recovery start a fresh invocation from Step 1.

Mid-pipeline checkpointing would break the pipeline's stateless invariant and require every SDK to carry a generic state-machine engine. Downstream layers that need it implement it externally, typically by wrapping module calls in their own state machine and using `Context.serialize()` to persist input snapshots.

### 3.2 Multi-call workflow orchestration

apcore has no notion of a "workflow", "saga", "compensation chain", "fan-out/fan-in", or "DAG". A workflow coordinates multiple module calls, which is the runtime layer above apcore; its concerns (step-level retry, compensation on failure, parallel branching, durable timers, signal handling) are out of scope here.

### 3.3 Cost governance, budget limits, rate-shaping

Modules can carry `x-cost-per-call`, `x-sla` and similar metadata as informational hints. Core enforces an optional in-memory call-tree budget. Hosts own persistent quotas, cross-invocation rate enforcement and any policy that interprets this metadata.

### 3.4 Cross-call state machines

apcore does not model state shared across multiple module calls. Each call is independent; there is no "session", "conversation context" or "agent memory" at the protocol level. Such state lives in `context.data` (per call chain) or in a downstream runtime that owns its lifecycle.

### 3.5 First-class Context fields for application-level concerns

apcore does not promote application-level metadata to first-class `Context` fields when apcore itself does not consume it. Examples:

- **Idempotency keys** — application semantics; `context.data["x-correlation-id"]` or an `ext.<vendor>.` key.
- **Replay-mode hints** (`is_replay`, `attempt_number`) — runtime semantics; an `ext.<vendor>.` key.
- **Compensation pointers / saga step IDs** — workflow semantics; they live in the workflow runtime.
- **Budgets, retry policies** — same reasoning. (The call-chain deadline is the exception: apcore consumes it, so it is a Context field.)

Promoting any of these to a normative field would widen apcore's surface without adding apcore-level behaviour. A future revision may revisit this if real usage shows the `data` convention is insufficient.

---

## 4. Integration patterns for downstream layers

Recommended, vendor-neutral recipes for a retry/replay/workflow layer on top of apcore. They use only the stable hooks in §2, and none needs new spec surface.

### 4.1 Pattern A — Transient retry (no durability)

Have the host inspect the structured invocation outcome. Submit another
invocation only when the outcome permits retry and the domain allows it.
Each retry re-enters the full governance pipeline. Kit's runtime layer
provides optional retry drivers.

### 4.2 Pattern B — Crash-durable single-call retry

For "submit a call, survive a process restart, retry on failure with backoff":

1. Use `AsyncTaskManager` with a custom `TaskStore` backed by your persistence layer.
2. Pass a `RetryConfig` (`max_retries`, `retry_delay_ms`, `backoff_multiplier`, `max_retry_delay_ms`) on submission.
3. On process startup, the application enumerates `pending` and `running` records from its `TaskStore` and re-submits or fails them as it sees fit. apcore does **not** resume tasks across process boundaries: the store makes the state durable, and the resumption policy is the application's.

`AsyncTaskManager` handles the lifecycle, retry scheduling and backoff within one process.

### 4.3 Pattern C — Long-running pause for external decisions

Persist the approval request in the host and let an authorized reviewer
record the decision. The host delivers the private resume credential only
through its trusted channel. A new invocation reuses the original business
arguments and carries the credential using the supported resume carrier.
Apply the namespace continuity, audit gate and compare-and-consume rules in
§2.2.

### 4.4 Pattern D — Cross-process invocation

For invoking modules from a worker process, a queue consumer, or a remote service:

1. The originator builds the `Context` (trace ID, identity, any application or `ext.<vendor>.` keys in `data`) and calls `Context.serialize()`.
2. The serialized Context, `module_id` and `inputs` go onto a queue, RPC channel or task store.
3. The worker calls `Context.deserialize()`, attaches its own `executor` / `services` / `cancel_token`, and invokes the module through its executor.

The round-trip is conformance-tested (`context_serialization` fixture).

### 4.5 Pattern E — Logical-call deduplication / replay short-circuit

Use a host-owned durable receipt or application transaction to coordinate
deduplication. The Core `idempotency_key` carries an opaque correlation
value. The host owns its caller scope, parameter matching, retention and
external side-effect guarantees. See
[Core Contracts §5.3](./0.35-core-contracts.md).

---

## 5. Gap watchlist

These items were considered and **deliberately deferred**. They are listed so integrators know which gaps are intentional and where to prototype today.

| Deferred item | Today's workaround | Why deferred |
|---|---|---|
| Explicit `is_replay` hint on Context | An `ext.<vendor>.is_replay` key | No concrete consumer yet; promoting it before usage evidence risks getting the semantics wrong (does it apply mid-call-chain? does it propagate to children?). |
| Explicit `attempt_number` field | An `ext.<vendor>.attempt` key | Same. Runtimes count attempts differently (per call vs. per workflow). |
| `compensatable: bool` annotation | Application-level convention | Compensation is a workflow concept; apcore has no notion of paired forward/reverse modules. |
| `deterministic: bool` annotation | `idempotent` is the closest existing primitive | Determinism (same input → same output) is stricter than idempotency and harder to verify. |
| Domain idempotency | Store a submission receipt keyed by `idempotency_key` in the host. | Core carries the correlation value and the host owns domain effects. |
| Mid-pipeline `CheckpointStore` extension point | Wrap calls externally with a state machine + `Context.serialize()` | Would break the executor's stateless invariant. |
| Durable cross-call cost enforcement | Use a host budget or quota service. | Core call-tree accounting is in-memory. |

Each item can become a spec proposal once a concrete downstream runtime makes a sustained, evidence-backed case.

---

## 6. Versioning

This page is part of apcore's spec surface and follows the compatibility rules of protocol-spec §13.5.

- Stable hooks in §2 evolve only in additive, backward-compatible ways within a major version.
- Non-goals in §3 may become goals in a future major version, with community discussion and evidence.
- The gap watchlist (§5) is non-normative; entries move to §2 (adopted) or §3 (rejected) over time.

---

## 7. References

- [protocol-spec.md](./protocol-spec.md) — full normative specification
    - §4.6 — module extension metadata (`x-` keys)
    - §5.7 — Context structure and serialization
    - §7 — Approval System (including `_approval_token` Phase B)
    - §11 — Extension mechanism
    - §13.5 — Versioning and compatibility
- [`POSITIONING.md`](../POSITIONING.md) — apcore's place in the AI stack
- [Async Tasks](../features/async-tasks.md) — `AsyncTaskManager` and the `TaskStore` interface
- [Approval System](../features/approval-system.md) — approval handler protocol
- [Context Object](../features/context-object.md) — `context.data` key convention
