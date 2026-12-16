---
description: "Plain-language introduction to apcore's core building blocks: modules, schemas, annotations, context, governance (ACL and approval), and the execution pipeline."
---

<span id="apcore-ai-perceivable-core-concepts"></span>

# Core Concepts

> Everything you need to understand how apcore works — explained from the ground up, with links to deep references when you need them.

<span id="1-design-philosophy"></span> <span id="11-the-concept-cognitive-interface"></span> <span id="13-why-do-we-need-apcore"></span>

## 1. Why apcore Exists

Traditional software has two interfaces: a **UI** for humans and an **API** for code. When AI agents enter the picture, plain functions and HTTP endpoints are not enough on their own — an agent needs to know *what* a capability does and *what parameters it accepts*, and your application needs a reliable place to enforce *who may run it*, *whether a human must approve it*, and *what happened afterward*.

Define each capability once as a **Module**. Callers in code, HTTP, CLI, MCP, or A2A can go through the same Executor to share validation, access rules, and approval policy.

```python
# Without apcore: callable from Python, but no contract, no safety gate, no audit trail
def issue_refund(order_id, amount_cents):
    ...

# With apcore: machine-readable contract + automatic validation + destructive-call protection
from typing import Annotated

from apcore import APCore
from pydantic import Field

client = APCore()

@client.module(
    id="billing.refund",
    description="Issue a refund for a customer order",
    destructive=True,
)
def issue_refund(order_id: str, amount_cents: Annotated[int, Field(ge=1)]) -> dict:
    return {"refunded": order_id, "amount_cents": amount_cents}
```

You do not have to rewrite existing business code to adopt apcore. You can register functions with a decorator, wrap existing service methods without editing them, or bind them externally with YAML files (see [Creating Modules](./guides/creating-modules.md#external-schema-binding-yaml)).

---

<span id="2-core-concepts"></span> <span id="31-formal-concept-definitions"></span>

## 2. The Six Building Blocks

<span id="26-module-id"></span>

### 2.1 Module

A **Module** is a single callable capability — such as `email.send`, `billing.refund`, or `users.lookup`. Every module has four required pieces:

| Part | Purpose |
|---|---|
| **Module ID** | A unique dot-separated name (for example `billing.refund` or `executor.email.send_email`). When using directory discovery, the file path *is* the ID so Python, TypeScript, and Rust produce identical IDs from the same folder layout. |
| **`description`** | Plain text (≤ 200 chars) explaining *what* the capability does so humans and agents can match it to an intent. |
| **`input_schema` & `output_schema`** | JSON Schema Draft 2020-12 contracts for the arguments and the module’s return value. |
| **`execute()`** | Your actual business logic (sync, async, or streaming). |

Deep dive: [Module Interface](./features/module-interface.md) · [Creating Modules](./guides/creating-modules.md) · [Cross-language module IDs](./guides/multi-language.md){ #27-ids-across-languages }

### 2.2 Schema

A **Schema** defines the exact shape and constraints of inputs and outputs (types, required fields, ranges, enums, patterns).

In the fixed governed execution pipeline:

- **Inputs** are validated in Step 5 (after pure `Normalizer` hooks in Step 4) and frozen into an immutable `InvocationSnapshot` before post-validation authorization and dispatch. Invalid inputs raise `SCHEMA_VALIDATION_ERROR`.
- **Module outputs** are validated in Step 10 before any active `UnitOfWork` commits and before the settled `InvocationOutcome` is published.
- **AI-friendly hints** can be added with `x-*` extension fields (such as `x-sensitive: true` to redact secrets/PII from logs and traces, or `x-when-to-use` for agent guidance).

Deep dive: [Schema Definition Guide](./guides/schema-definition.md) · [Schema System](./features/schema-system.md)

<span id="23-annotations-behavior-annotations"></span>

### 2.3 Behavioral Annotations

Schemas describe *data*; **annotations** describe *side effects and risk*. Both agents and the apcore runtime read them:

| Annotation | Meaning |
|---|---|
| `readonly` | Does not modify state (safe to retry or explore). |
| `destructive` | Performs an irreversible or high-impact change. Under the default `ExecutionPolicy`, destructive modules fail closed until an `ApprovalHandler` approves the call. |
| `requires_approval` | Always requires explicit approval before running. |
| `idempotent` | Calling repeatedly with the same inputs produces the same effect. |
| `open_world` | Interacts with external systems (email, webhooks, public APIs). |
| `streaming` / `cacheable` / `paginated` | Signals incremental output, caching eligibility, or paginated results. |

Deep dive: [Module annotations](./features/module-interface.md) · [Usage examples](./guides/schema-definition.md#52-x-examples){ #24-examples-usage-examples } · [Extension metadata](./guides/schema-definition.md#5-llm-extension-fields){ #25-metadata-extension-metadata }

<span id="210-context"></span>

### 2.4 Context

Every invocation gets a **`Context`** object that travels down the entire call chain — including nested module-to-module calls:

- **`trace_id`** — W3C-compatible 32-char hex ID linking every nested call and log line into one trace.
- **`caller_id` & `call_chain`** — Who initiated the call (`@external` or another module ID) and the active call stack used to stop infinite loops and excessive depth.
- **`identity`** — Caller identity (`id`, `type`, `roles`, `attrs`) used by ACL rules and audit logs.
- **`data`** — A request-scoped map shared across parent and child calls (never store unredacted secrets without `x-sensitive`).
- **`cancel_token`** — Cooperative cancellation signal for long-running work.

Deep dive: [Context Object](./features/context-object.md) · [Identity System](./features/identity-system.md)

<span id="211-acl-access-control"></span>

### 2.5 Governance: Two-Phase Authorization, Approval & Audit

The Executor enforces access, approval, and audit before and after your code runs.

1. **Two-Phase Authorization ("May this caller run this module with these inputs?")** — Core calls the configured `Authorizer` twice: **Phase 1 (`pre_execute`, Step 3)** checks caller and target before revealing input validation or disabled state; **Phase 2 (`post_validation`, Step 6)** evaluates policies that depend on the validated, frozen `InvocationSnapshot` and its canonical argument digest. Core ships in-memory stubs (`AllowAllAuthorizer`, `DenyAllAuthorizer`, `StaticAllowlistAuthorizer`, `CallbackAuthorizer`), while `apcore-kit/config` provides the official YAML ACL rule engine (`default_effect: deny`).
2. **Approval ("Should *this specific call* proceed right now?")** — In Step 7, the approval gate merges requirements from module annotations (`requires_approval`, `destructive` under the default `ExecutionPolicy`), registry metadata, and both authorization phases. An `ApprovalHandler` can approve immediately or return `pending` so a human can approve later and resume with a single-use, snapshot-bound `_approval_token` (consumed atomically at Step 8). With no handler configured, the gate fails closed (`APPROVAL_DENIED`).
3. **Two-Phase Audit ("What was attempted and what actually happened?")** — An `AuditSink` records pre-dispatch `intent` at Step 8 (blocking dispatch under `fail_closed` if unacknowledged) and settles the final `outcome` at Step 11.

Deep dive: [Governance & Entry Binding](./features/governance-and-entries.md) · [ACL Configuration Guide](./guides/acl-configuration.md) · [Cookbook — Approval Flow](./guides/cookbook-approval-flow.md)

### 2.6 Registry, Executor, Typed Hooks & Observability

- <span id="28-registry"></span>**Registry** — The pure in-memory catalog of registered modules, version slots, and monotonic registration generations.
- <span id="29-executor"></span>**Executor** — Runs every invocation through the fixed 11-step governed PEP pipeline (no editable strategies or bypassable steps).
- <span id="212-middleware"></span>**Typed Execution Hooks** — Replaces legacy onion middleware with explicit, stage-bound contracts: pure `Normalizer` (Step 4), reversible in-memory `AdmissionGuard` (Step 8), `ResourceFactory` and `UnitOfWorkFactory` (Steps 9–10), and read-only `Observer`s (Step 11).
- **Structured Errors & `InvocationOutcome`** — `ModuleError` carries a machine-readable `code`, `retryable`, `user_fixable`, `suggestion`, and `ai_guidance`; `InvocationOutcome` normalizes settled execution state, audit status, and recovery actions for callers and agents.
- **`APCore` Client** — The high-level facade that wires `Registry`, `Executor`, `Authorizer`, `ApprovalHandler`, `AuditSink`, and typed hooks together in memory.

Deep dive: [APCore Client](./features/apcore-client.md) · [Execution Pipeline](./features/execution-pipeline.md) · [Typed Execution Hooks](./features/middleware-system.md) · [Error System](./features/error-system.md) · [Observability](./features/observability.md){ #213-observability }

[Tracing](./features/observability.md#tracing){ #tracing } · [Logging](./features/observability.md#logging){ #logging } · [Metrics](./features/metrics-and-usage.md){ #metrics }

---

<span id="3-concept-relationship-diagram"></span> <span id="32-concept-relationship-matrix"></span>

## 3. How the Pieces Fit Together

The fixed 11-step governed pipeline runs in this order across Python, TypeScript, and Rust:

```text
Caller (direct code · HTTP · CLI · MCP · A2A)
                    │
                    ▼
┌────────────────────────────────────────────────────────────────────┐
│ APCore Client / Executor (Fixed 11-Step PEP Pipeline)              │
│                                                                    │
│  1. Context Creation        (trace_id, identity, call-chain guard) │
│  2. Module Lookup           (version slot, generation, annotations)│
│  3. Pre-Execute Authz       (Authorizer Phase 1: caller + target)  │
│  4. Input Normalization     (pure Normalizer hooks, detached copy) │
│  5. Input Validation        (JSON Schema + frozen snapshot/digest) │
│  6. Post-Validation Authz   (Authorizer Phase 2: validated inputs) │
│  7. Approval Verification   (OR-merged gate; read-only verify)     │
│  8. Dispatch Admission      (AdmissionGuard, intent audit, consume)│
│  9. Execution               (ResourceFactory, UnitOfWork, execute) │
│ 10. Output Validation       (output_schema, redact, commit/rollback│
│ 11. Settlement              (outcome audit, Observers, cleanup)    │
└────────────────────────────────────────────────────────────────────┘
                    │
                    ▼
   Return validated output (or typed ModuleError / InvocationOutcome)
```

---

<span id="14-core-design-principles"></span> <span id="33-system-invariant-declarations"></span>

## 4. Core Design Principles

| Principle | What it means in practice |
|---|---|
| **Schema mandatory** | Every module has an explicit input/output contract — callers never guess parameter shapes. |
| **Governance** | Two-phase `Authorizer` checks caller and validated inputs, `ApprovalHandler` fails closed when approval is required with no handler configured, and `AuditSink` records pre-dispatch intent and terminal outcomes. |
| **Pure-memory Core, modular Kit** | Start in memory with `APCore()` and zero I/O; add `apcore-kit` when you need `apcore.yaml`, YAML ACL files, filesystem discovery, `system.*` ops, or MCP/A2A/CLI adapters. |
| **Protocol-neutral** | Direct code, HTTP, CLI, MCP, and A2A can use the same Executor for shared runtime governance. |
| **Cross-language consistency** | Python, TypeScript, and Rust follow one specification and shared conformance fixtures. |

---

<span id="4-typical-usage-flow"></span>

## Next Steps

- **Ready to run code?** Follow the [5-minute Getting Started guide](./getting-started.md).
- **Building your first real modules?** Read [Creating Modules](./guides/creating-modules.md#designing-agent-friendly-modules){ #12-the-ai-collaboration-lifecycle } and [Schema Definition](./guides/schema-definition.md).
- **Want the deep technical design?** Read [Architecture](./architecture.md) or browse the [Feature Reference](./features/index.md).
