---
description: "Single-page glossary of apcore terminology (ACL, annotations, canonical ID, context, approval, conformance levels) cross-referenced to authoritative PROTOCOL_SPEC sections."
---

# Glossary

> **Type:** Reference. **Normative spec:** [PROTOCOL_SPEC](./spec/protocol-spec.md) (terms appear in their respective normative sections).

A single-page reference for terminology used across the apcore protocol, the three SDKs, and the ecosystem. Where a definition is normative, the linked PROTOCOL_SPEC section is authoritative — this page exists to disambiguate quickly. Cross-language naming conventions (snake_case in Python/Rust, camelCase in TypeScript) are noted only when they differ in spelling.

## A

**ACL (Access Control List)** — A list of `callers → targets → effect` rules evaluated first-match-wins to determine whether one module is allowed to invoke another. Default effect is **always `deny`** in production. Conditions support identity types, roles, call depth, and the `$or` / `$not` compound operators. See [PROTOCOL_SPEC §6](./spec/protocol-spec.md#6-acl-specification) and [features/acl-system.md](./features/acl-system.md).

**Adapter** — A separate, independently versioned package that projects apcore modules onto a surface. *Surface adapters* (the MCP, A2A, and CLI adapters shipped in [APCore Kit](https://apcore-kit.apstack.org/)) expose modules as MCP tools, A2A skills or CLI commands; *framework integrations* (`fastapi-apcore`, `django-apcore`, `flask-apcore`, `nestjs-apcore`, `express-apcore`, `hono-apcore`, `axum-apcore`) bind HTTP endpoints to modules. See [Adapter Development](./guides/adapter-development.md).

**Annotations** — `ModuleAnnotations`: optional behavioral hints on a module — `readonly`, `destructive`, `idempotent`, `requires_approval`, `open_world`, `streaming`, `cacheable`, `cache_ttl`, `cache_key_fields`, `paginated`, `pagination_style`, `discoverable`, plus the open `extra` map. Distinct from the input/output schemas and from `tags`/`version`, which are module metadata. See [protocol-spec §4.4](./spec/protocol-spec.md#44-module-behavior-annotations-annotations) and [§4.4.1](./spec/protocol-spec.md#441-annotations-extension-field-extra-wire-format) for the `extra` wire format.

**APCore Client** — The user-facing client SDK class (`APCore` in all three SDKs) that wires together an in-memory `Registry`, `Executor`, `Authorizer`, `ApprovalHandler`, `AuditSink`, and typed execution hooks (`Normalizer`, `AdmissionGuard`, `ResourceFactory`, `UnitOfWorkFactory`, `Observer`). Decorator binding (`@client.module`) and `client.call()` / `client.stream()` / `client.validate()` are exposed here.

**APCore Kit** — The `apcore-kit` package in each language (PyPI, npm, crates.io). It ships the host layers (`config`/YAML ACL, `runtime`, `ops`, `toolkit`, `app`) and the MCP, A2A, and CLI adapters, and re-exports apcore as `core` (`apcore_kit.core` / `apcore-kit/core` / `apcore_kit::core`) so one dependency reaches both the runtime and the host suite. The re-export is the same Core, not a copy. See [APCore Kit documentation](https://apcore-kit.apstack.org/).

**Approval Gate** — Pipeline Step 7 (`approval_verification`) and Step 8 (`dispatch_admission`). Merges approval requirements from the module's `requires_approval` annotation, its registry metadata, the `Authorizer`, and the default `ExecutionPolicy` that gates destructive modules. Verifies any supplied `_approval_token` read-only at Step 7 and consumes it atomically once at Step 8 against the frozen `InvocationSnapshot`. With no handler configured the gate fails closed (`APPROVAL_DENIED`). See [Approval System](./features/approval-system.md).

**ApprovalHandler** — Pluggable interface that the executor calls to obtain an `ApprovalResult` (`approved` / `rejected` / `timeout` / `pending`), verify a resume token (`verify_approval`), and consume it once at admission (`consume_approval`). See [Approval System](./features/approval-system.md).

**AuditSink** — Unified Core audit interface invoked at Step 8 (pre-dispatch `intent` reservation) and Step 11 (post-dispatch `outcome` settlement), returning an `AuditAck`. Under `AuditFailurePolicy.fail_closed`, an unacknowledged `intent` blocks dispatch with `AUDIT_RESERVATION_FAILED`. See [Governance & Entries](./features/governance-and-entries.md).

**Authorizer** — Core's two-phase Policy Decision Point (PDP) interface evaluated at Step 3 (`pre_execute`, caller + target) and Step 6 (`post_validation`, frozen validated inputs and canonical argument digest), plus capability-discovery `visibility` checks. Core ships minimal in-memory stubs (`AllowAllAuthorizer`, `DenyAllAuthorizer`, `StaticAllowlistAuthorizer`, `CallbackAuthorizer`); `apcore-kit/config` provides the official YAML ACL engine implementing `Authorizer`. See [Governance & Entries](./features/governance-and-entries.md).

## B

**Binding** — A decorator declaration (`@client.module` / `@capability`) or external YAML binding (loaded via `apcore-kit/toolkit`) that maps a Canonical ID to an actual callable (Python function, TypeScript function, Rust async fn). See [PROTOCOL_SPEC §5.11–§5.12](./spec/protocol-spec.md#5-module-specification).

**BoundEntry** — A host-facing governed entry point compiled from an `EntrySpec` and `EntryScope` (`EntryAccessMode`) that binds an explicit access mode, authorizer, and audit posture before dispatching into Core. See [Governance & Entries](./features/governance-and-entries.md).

## C

**Caller / `caller_id`** — The Canonical ID of the module (or the literal `@external`) initiating an invocation. Always referred to as `caller_id` in normative text and conformance fixtures — never bare "caller".

**Call Chain** — The ordered list of `caller_id`s representing the active call stack, propagated via `Context.call_chain`. Used by the Call Chain Guard (Step 2) to detect circular invocations and enforce maximum call depth.

**Call Chain Guard** — Enforced at invocation entry (Step 1 `context_creation`). Checks `max_call_depth`, detects circular calls, and limits how often one module may repeat in a chain (`max_module_repeat`). Raises `CALL_DEPTH_EXCEEDED`, `CIRCULAR_CALL`, or `CALL_FREQUENCY_EXCEEDED`. See [Call Chain Guard](./features/call-chain-guard.md).

**Canonical ID** — The dotted-path identifier for a module derived from its filesystem path (e.g. `executor.email.send_email` from `<root>/executor/email/send_email.py`). Algorithm A01 in [PROTOCOL_SPEC §2.1](./spec/protocol-spec.md#2-naming-specification) is normative; A02 normalizes IDs across language casing conventions.

**Cancellation** — Cooperative termination of a running invocation, surfaced through the Context (`context.cancel_token` / `context.is_cancelled()`). Modules that participate must check the token between long operations. See [features/cancellation.md](./features/cancellation.md).

**Conformance Level** — One of `Level 0 (Core)`, `Level 1 (Standard)`, `Level 2 (Full)` defined by [docs/spec/conformance.md](./spec/conformance.md). An SDK declares the level it satisfies and lists known deviations.

**Context (`Context` object)** — Per-invocation state carrying `trace_id`, `caller_id`, `call_chain`, `executor`, `identity`, and a free-form `data` map. Spec'd in [PROTOCOL_SPEC §5.7](./spec/protocol-spec.md#5-module-specification); reference in [features/context-object.md](./features/context-object.md). Must be JSON-serializable for cross-language transport.

## D

**Config Bus** — The namespaced configuration system: one `apcore.yaml` (or project file) holds sections for apcore and for ecosystem packages, each registered as a namespace, with per-namespace environment-variable overrides. See [Config Bus](./features/config-bus.md) and [protocol-spec §9](./spec/protocol-spec.md#9-configuration-specification).

**Decision Register** — The index of every recorded design decision (`D-xx`) with its status and the spec version that carries it. Decision records explain *why* a rule exists; the specification defines *what* it is. See [Decision register](./spec/decision-register.md).

**Default Effect** — The fallback decision (`allow` / `deny`) an ACL file applies when no rule matches a `(caller_id, target_id)` pair. Set it in the ACL file; always use `deny` in production.

**Display Overlay** — The optional `display` section of a binding entry that gives a module a per-surface alias, description, guidance and tags (MCP, A2A, CLI) without changing its canonical ID. See [protocol-spec §5.13](./spec/protocol-spec.md#513-display-overlay-surface-facing-presentation).

## E

**Ephemeral Module** — A module registered at runtime under the reserved `ephemeral.*` namespace (for example, a tool synthesized by an agent). Such modules normally set `discoverable: false` so they are callable by ID but hidden from listings. See [protocol-spec §2.5](./spec/protocol-spec.md#25-reserved-words).

**Executor** — The component that runs every module invocation through Core's fixed 11-step governed PEP pipeline (`context_creation` → `module_lookup` → `pre_execute_authorization` → `input_normalization` → `input_validation` → `post_validation_authorization` → `approval_verification` → `dispatch_admission` → `execute` → `output_validation` → `audit_outcome`). See [Core Executor](./features/core-executor.md).

**Execution Pipeline** — The fixed, unbypassable 11-step Policy Enforcement Point (PEP) sequence owned by Core in `0.35`. Editable strategies and custom pipeline steps were retired in `0.35`; hosts extend execution via [Typed Execution Hooks](./features/middleware-system.md). See [Execution Pipeline](./features/execution-pipeline.md).

**Execution Policy** — `ExecutionPolicy`: executor-level governance settings — `strict` (fail closed when approval is required but no handler is configured), gating of destructive modules, and external policy overrides. See [protocol-spec §7.9](./spec/protocol-spec.md#79-execution-policy-v190-76).

**External Module / `@external`** — The literal caller pattern matching invocations that originated outside apcore (e.g., a public HTTP entry point). Used in ACL rules instead of a Canonical ID.

**Extension (`x-*`) Fields** — Schema and annotation fields prefixed with `x-` reserved for forward-compatible additions. Implementations **MUST** silently ignore unknown `x-*` keys. Notable examples: `x-llm-description`, `x-examples`, `x-sensitive`.

## I

**Identity** — Sub-object on `Context.identity` carrying `id`, `type` (`user` / `service` / `system` / etc.), `roles`, and `attrs`. Used by `Authorizer` / ACL rules and by audit logging.

**InvocationOutcome** — Normalized terminal outcome object carrying `status`, `execution_state`, `audit_status`, optional redacted `output` / `error` / `approval`, and structured `recovery` (`RecoveryAction`) so hosts and AI agents can decide whether retrying is safe. See [Governance & Entries](./features/governance-and-entries.md).

## M

**Manifest** — The runtime catalog of registered modules and their schemas, exposed by the Registry and via `apcore-kit/ops` `system.manifest.*` modules. Used by adapters to render UIs, OpenAPI specs, or LLM tool catalogs.

**MCP (Model Context Protocol)** — A separate transport protocol for LLM tool invocation. The MCP adapter in [APCore Kit](https://apcore-kit.apstack.org/mcp/) exposes apcore modules as MCP tools. apcore is the **module standard**; MCP is one of several **transport protocols** apcore can be exposed over — they are not synonyms.

**Middleware (Retired in 0.35)** — Legacy onion-model `before` / `after` / `on_error` hooks and `StepMiddleware` from `0.34.x`, retired in Core `0.35`. Replaced by stage-bound [Typed Execution Hooks](./features/middleware-system.md) (`Normalizer`, `AdmissionGuard`, `ResourceFactory`, `UnitOfWorkFactory`, `Observer`) and host-side resilience in `apcore-kit/runtime`. See [Migrate Middleware to Typed Hooks](./guides/middleware.md).

**Module** — A unit of executable behavior with an input schema, output schema, description, and an `execute()` callable. The smallest deployable artifact in apcore. See [PROTOCOL_SPEC §5](./spec/protocol-spec.md#5-module-specification).

## O

**Orchestrator** — A logical layer name (api → orchestrator → executor → common) used in the layered architecture diagrams. Modules at the `orchestrator.*` namespace coordinate cross-domain workflows; downward calls (`orchestrator → executor`) are allowed, upward calls are not. Not a separate SDK class — a naming convention.

## P

**Preview** — Optional `Module.preview()`: returns the changes a call would make without making them. Its result appears as `predicted_changes` in a `PreflightResult`; `preview()` runs only when the ACL check passes. See [Module Interface](./features/module-interface.md).

**PreflightResult** — The return type of `validate()`: per-check status for governed Steps 1–6 and computed Step 7 approval requirement (never dispatches the module or consumes approvals), a `requires_approval` flag, `predicted_changes` from an optional `Module.preview()`, and `.valid` / `.errors` summaries. See [protocol-spec §12.8](./spec/protocol-spec.md#128-executorvalidate-cross-language-implementation-guide).

## R

**Registry** — Pure in-memory catalog mapping Canonical ID → registered module, version slots, and monotonic `registration_generation`. Provides `register()`, `unregister()`, `get()`, `list()`, `enable()`, `disable()`, and conditional `commit_replace()`. Filesystem discovery lives in `apcore-kit/toolkit`.

**Reload (hot-reload)** — Replacing a registered module without restarting the host process via generation-scoped `ReloadReservation` and `commit_replace()` in Core, with managed draining in `apcore-kit/runtime`.

## S

**`x-sensitive`** — Schema-level annotation marking a property as containing sensitive data (PII, credentials, etc.). Core redaction (`redact_sensitive`) and the audit pipeline **MUST** redact fields tagged `x-sensitive: true` before emitting them. Combined with canonical default sensitive key patterns shipped in all 3 SDKs (see fixture `sensitive_keys_default`).

**Schema** — JSON Schema Draft 2020-12 document describing module input or output. Specified in [PROTOCOL_SPEC §4](./spec/protocol-spec.md#4-schema-specification). Three layers: **Core** (required: `input_schema`, `output_schema`, `description`), **Annotation** (optional behavioral hints), **Extension** (`x-*` open-ended).

**Stream / Streaming Module** — A module that implements `stream()` and yields partial outputs (chunks). The executor deep-merges the chunks (depth limit `stream.max_merge_depth`, default 32), validates the accumulated output against the output schema, and falls back to `execute()` for modules without `stream()`. See [Streaming](./features/streaming.md).

**System Modules (`system.*`)** — Reserved namespace for built-in introspection and control modules: `system.health.*`, `system.usage.*`, `system.manifest.*`, `system.control.*`. Registered when `sys_modules.enabled` is true (control modules additionally need `sys_modules.control.enabled`) and governed by the same ACL and approval rules as user modules. See [System Modules](./features/system-modules.md).

## T

**Trace ID (`trace_id`)** — 32-character lowercase hex string compatible with W3C Trace Context, generated at the entry to a call tree and propagated unchanged to all child invocations via `Context.trace_id`. Externally provided unvalidated values **MUST NOT** be accepted; either accept verbatim after validation or replace with a fresh value (see [PROTOCOL_SPEC §10.5](./spec/protocol-spec.md#10-observability-specification)).

**Target / `target_id`** — The Canonical ID of the module being invoked. Always `target_id` in normative text — never bare "target".

**Typed Execution Hooks** — Stage-bound Core 0.35 extension points replacing legacy onion middleware: `Normalizer` (Step 4), `AdmissionGuard` (Step 8), `ResourceFactory` and `UnitOfWorkFactory` (Steps 9–10), and read-only `Observer` (Step 11). See [Typed Execution Hooks](./features/middleware-system.md).

## See also

- [PROTOCOL_SPEC §1.6](./spec/protocol-spec.md#1-overview) — full normative terminology section.
- [Conformance](./spec/conformance.md) — conformance levels and the cross-language fixture suite.
- [Decision register](./spec/decision-register.md) — the recorded reason behind each normative rule.
