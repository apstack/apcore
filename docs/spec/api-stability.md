---
description: "Normative stability and compatibility policy for apcore and apcore-kit: Stable / Experimental / Internal tiers, audience dependencies, SemVer and deprecation windows, and the 1.0 behavior-freeze criteria."
---

# API Stability & Compatibility Policy

> **Status:** Normative for the `0.35.x` / `0.3.x` candidate line and the `1.0.0` freeze.
> **Scope:** public API, wire-visible behavior, error semantics, audit/generation
> invariants, and the Core/Kit dependency direction.
> **Purpose:** state what a module author, governance provider, and host may rely on,
> and how each tier may change.

RFC 2119 keywords apply.

## 1. Tiers

Every public symbol and every documented behavior belongs to exactly one tier.

| Tier | Promise | Who may depend on it | Change rule |
|---|---|---|---|
| **Stable** | Backward compatible within the major version | Module authors, governance providers, hosts, third-party libraries | Breaking change requires a major version |
| **Experimental** | No compatibility promise; may change or be removed | Early adopters, internal pilots | Must be labelled; removal needs no major |
| **Internal** | No promise | Same package only | May change at any time |

A symbol that must be implemented by foreign code is **public API**, even if it is
de-emphasized in documentation. Its visibility and naming follow
[API Surface & Naming Conventions](./api-surface-conventions.md).

## 2. Audience Contract

| Audience | Depends on | Must not depend on |
|---|---|---|
| **Module author** | `Module`, schemas, `Context`, `CancelToken`, `ModuleError`, `Preview`/`Preflight`, annotations | Kit internals, concrete `Authorizer`/`AuditSink` implementations |
| **Governance provider** | `Authorizer`, `ApprovalHandler`, `AuditSink`, `ExecutionPolicy`, decision/visibility types | `Executor` internals, Kit config/discovery |
| **Host / surface adapter** | `Executor`, `Registry`, lifecycle/generation APIs, `governance_state()`, error wire codes | Undocumented private fields |
| **Kit layer** | Core Stable APIs only | Core Internal APIs |

The Core contract is defined in [0.35 Core Contracts](./0.35-core-contracts.md); the
protocol behavior is defined in [Protocol Specification](./protocol-spec.md).

## 3. What “Behavior” Includes

Stability covers more than signatures. The following are part of the observable
contract when documented:

- accepted and rejected inputs, and the error code returned;
- authorization and approval ordering, including `allow_conditional` and post-validation;
- approval binding (`canonical_args_digest`, `InvocationSnapshot`) and single-use semantics;
- audit phase/outcome, `execution_state`, and retry suppression;
- generation/lease behavior, drain/cancel interaction, and disable masking;
- `x-sensitive` redaction and protected correlation fields;
- `governance_state()` field meanings and the derived flag;
- public error codes and their retryability.

An implementation **MUST NOT** change one of these silently. A change requires the
process in §6.

## 4. Core and Kit Versioning

- **Core** follows SemVer. `0.x` may break; `1.0` freezes the Stable tier.
- **Kit** is versioned independently and may move faster. It declares the Core range
  it supports in package metadata.
- **Dependency direction is one-way:** Kit → Core. Core never depends on Kit.
- **Core Stable** symbols are the only Core surface Kit may use. Kit MUST NOT reach
  into Core Internal APIs.

The paired release line is `apcore 0.35.x` + `apcore-kit 0.3.x` during the candidate
period; `1.0.0` follows the paired-candidate gates in the
[0.35 Migration Ledger](./0.35-migration-ledger.md#9-100-freeze-acceptance-gates).

## 5. Current 0.35 Classification

| Surface | Tier | Notes |
|---|---|---|
| `Module`, `ModuleAnnotations`, `ModuleDescriptor` | Stable candidate | Tier becomes Stable at 1.0 |
| `Context`, `Identity`, `CancelToken`/`CancelReason`, `Clock` | Stable candidate | |
| JSON Schema validation, `to_strict_schema`, `x-sensitive` redaction | Stable candidate | |
| `Registry` registration, lookup, enable/disable, generation/lease APIs | Stable candidate | Narrowing is usage-driven |
| `Executor.call` / `stream` / `validate` / `preview` | Stable candidate | Behavior frozen at 1.0 |
| `Authorizer` / `AuthorizationRequest` / `AccessDecision` | Stable candidate | PDP interface |
| `ApprovalHandler` / `GovernedApprovalHandler` / approval binding | Stable candidate | |
| `AuditSink` / `AuditRecord` / `AuditAck` / `AuditRecoveryPayload` | Stable candidate | |
| `ExecutionPolicy` / `PolicyRule` | Stable candidate | |
| `Middleware` / `MiddlewareManager` | Stable candidate | Extension model still being converged |
| `perception/` trio | **Experimental / provisional** | Projection frozen after Core Gate C-5 |
| `governance_state()` | Stable candidate | Field semantics are normative |
| Wire Envelope / `KernelCapabilities` | **Experimental** | Non-normative in 0.35 |
| `ResourceRequirements` / `SandboxEnforcer` / `concurrency: exclusive` / `stream_backpressure` | **Experimental** | Non-normative in 0.35 |
| `AuditSigner` | **Experimental** | Application extension |
| Underscore-prefixed modules and `pub(crate)` items | **Internal** | No external use |

“Stable candidate” means “intended to be Stable at 1.0; may still change during
0.35.x with a migration note.” It is not a 1.0 promise yet.

## 6. Change Process

For a **Stable candidate** or **Stable** behavior change:

1. Record the reason and alternatives in an ADR or decision record.
2. Update the normative contract/protocol and the relevant conformance fixture.
3. Add or update the three-language tests; the fixture is the evidence, not prose.
4. Provide a migration note and a deprecation window.
5. Keep the old behavior working for at least one minor release unless it is a
   security fix.

For **Experimental**:

- label it in docs and, where the language supports it, in the API;
- keep it out of the Stable dependency path;
- removal requires a migration note but no major version.

For **Internal**:

- no notice required; do not export it.

## 7. Deprecation Window

- Deprecated symbols/behaviors MUST emit a clear migration path.
- The default window is **one minor release** for Kit and **one minor release** for
  Core during `0.x`; after `1.0`, removal requires a major version.
- A security fix may shorten the window; it must be documented.
- A deprecation notice MUST name the replacement; “do not use” is not sufficient.

## 8. 1.0 Behavior Freeze

The Stable tier freezes only after:

1. two paired `0.35.x` / `0.3.x` candidate cycles pass the Ledger gates;
2. clean install, four host archetypes, rollback, and audit-failure checks pass;
3. the p95/p99, memory, and streaming baselines are recorded;
4. stable API symbols have named conformance tests and migration notes;
5. no Stable behavior depends on an Experimental or Internal symbol.

The freeze covers **observable behavior**, not internal structure. `Executor` and
`Registry` may be split internally after 1.0 without breaking the Stable surface, as
long as the documented behavior and wire codes remain.

## 9. Non-Goals

This policy does not freeze:

- internal file/module layout or private types;
- source-line counts or performance forecasts;
- experimental edge/sandbox/wire APIs;
- Kit layer composition details that are not part of the Core contract.

## 10. Related Documents

- [API Surface & Naming Conventions](./api-surface-conventions.md)
- [0.35 Core Contracts](./0.35-core-contracts.md)
- [0.35 Migration Ledger](./0.35-migration-ledger.md#9-100-freeze-acceptance-gates)
- [Protocol Specification](./protocol-spec.md)
- [Conformance](./conformance.md)
- [Security Considerations](./security-considerations.md)
