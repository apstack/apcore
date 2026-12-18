---
name: apcore
description: >
  Build, integrate, or review Python, TypeScript, or Rust application capabilities
  with apcore 0.35, the pure-memory, zero-I/O Core SDK. Use when defining modules
  or JSON Schemas, wiring Registry, Executor, or APCore, implementing authorization,
  approvals, audit, typed execution hooks, errors, or migrating from retired 0.34
  APIs. Do not use for host assembly, YAML configuration, MCP, A2A, or CLI adapters;
  use the apcore-kit skill for those.
license: Apache-2.0
---

# APCore 0.35

`apcore` is the protocol-neutral, pure-memory capability core. It defines modules
and schemas, runs the fixed 11-step governed PEP pipeline, and provides two-phase
governance and typed execution hooks. Host layers (`config`, `runtime`, `ops`,
`toolkit`, `packs`, `app`) and protocol surfaces (`mcp`, `a2a`, `cli`) live in
`apcore-kit`.

## When to use this skill

- Define or review a Core module with `description`, `input_schema`, and
  `output_schema` (JSON Schema Draft 2020-12).
- Wire `Registry`, `Executor`, `APCore` / core clients, or `BoundEntry` /
  `EntryScope`.
- Implement or review governance: two-phase `Authorizer`, approval handlers,
  `AuditSink`, `CallBudget`, call-chain guards, redaction, or typed hooks.
- Diagnose Core errors, error codes, or `ai_guidance`.
- Migrate code that still imports retired `0.34` APIs or host layers moved to
  `apcore-kit`.

Use the `apcore-kit` skill instead for `Config`, YAML ACL, `AsyncTaskManager`,
`EventEmitter`, `system.*`, filesystem discovery, `create_app`, or protocol
adapters.

## Package and version facts

| Language | Install | Import |
| --- | --- | --- |
| Python | `pip install apcore` | `import apcore` |
| TypeScript | `npm install apcore-js` | `from "apcore-js"` |
| Rust | `cargo add apcore` (optional `features = ["macros"]`) | `apcore` |

- Current pairing: `apcore` **0.35.x** with `apcore-kit` **0.3.x**.
- Stable `apcore-kit 0.3.x` accepts `apcore>=0.35.0,<0.36`.
- TypeScript Core is browser/edge isomorphic with no `node:*` filesystem,
  network, or YAML dependencies.

## Non-negotiable Core rules

1. **Pure memory, zero I/O, zero network, zero global state.** Core MUST NOT read
   files, env vars, clocks beyond the injected `Clock` abstraction, sockets, or
   OS watchers. Host concerns belong in `apcore-kit` or the application.
2. **Fixed 11-step PEP pipeline is unbypassable.** Do not add middleware,
   execution strategies, or custom pipeline engines around it. Use the typed
   hooks: `Normalizer`, `AdmissionGuard`, `ResourceFactory`,
   `UnitOfWorkFactory`, and `Observer`.
3. **Strict PEP/PDP separation.** Core owns the PIP and a unified two-phase
   `Authorizer` interface; rule engines such as YAML ACL belong in
   `apcore-kit/config`.
4. **Contract-first Core.** Define minimal interfaces in Core; place heavy
   implementations in Kit or the host.
5. **Three-language parity.** Shared behavior changes must stay aligned across
   Python, TypeScript, and Rust and use the shared conformance fixtures.

## Retired or moved APIs — do not import from `apcore`

- **Moved to `apcore-kit`**: `Config` and YAML ACL (`apcore-kit/config`),
  `AsyncTaskManager` and `EventEmitter` (`apcore-kit/runtime`), `system.*`
  modules and `MetricsCollector` (`apcore-kit/ops`), `BindingLoader` and
  filesystem discovery (`apcore-kit/toolkit`), `create_app` (`apcore-kit/app`).
- **Retired with no Core replacement**: `Middleware`, `MiddlewareManager`,
  `StepMiddleware`, `ExtensionManager`, `ExtensionPoint`, `ExecutionStrategy`,
  `PipelineEngine`, `builtin_steps`, `FileWatcher`, `OverridesStore`.

## Core API map

- **Runtime and contracts**: `APCore`, `Registry`, `Executor`, `Context`,
  `Identity`, `TraceContext`, `CancelToken`, `CancelReason`, `Clock`.
- **Modules and schemas**: `Module`, `ModuleAnnotations`, `capability` /
  `@client.module`, `SchemaValidator`, `InMemoryRefResolver`, `to_strict_schema`,
  `SchemaExporter`, `ArtifactRef`, `redact_sensitive`.
- **Governance and outcomes**: `Authorizer` (`AllowAllAuthorizer`,
  `DenyAllAuthorizer`, `StaticAllowlistAuthorizer`, `CallbackAuthorizer`),
  `ApprovalHandler` (`InMemoryApprovalHandler`), `ExecutionPolicy`, `AuditSink`
  (`InMemoryAuditSink`, `AuditFailurePolicy`), `EntrySpec`, `EntryScope`,
  `BoundEntry`, `compile_entry_scope`, `InvocationOutcome`,
  `RecoveryAction`, `CallBudget`, `InputResume`, `prepare_input_resume`.
- **Typed execution hooks**: `Normalizer`, `AdmissionGuard`,
  `ResourceFactory`, `UnitOfWorkFactory`, `InjectKey`, `Observer`,
  `ObserverRegistry`.
- **Pure-memory perception observers**: `ErrorHistory`, `UsageCollector`,
  `ThresholdAlertObserver`.

## Workflow

1. Read [`references/index.md`](references/index.md) and load only the pages
   relevant to the task.
2. Define or update the module contract (`description`, JSON Schema Draft
   2020-12 input/output schemas, annotations).
3. Register modules in an in-memory `Registry` and execute through the
   runtime-owned `Executor` / `APCore` entry point.
4. Implement governance only through the supported two-phase interfaces and
   typed hooks; preserve `InvocationOutcome` and structured errors.
5. If behavior spans SDKs, update all three implementations and shared
   conformance fixtures together.
6. Verify with the language test suite and `mkdocs build --strict` when docs
   change; regenerate this skill's references if a referenced page changed.

## Common mistakes

- Adding filesystem discovery, YAML loading, telemetry exporters, or environment
  reads to Core code.
- Reintroducing retired middleware, extension, or execution-strategy APIs.
- Treating `apcore-kit` surfaces as a second governance layer; every call still
  goes through Core governance.
- Updating only one SDK when a shared contract changes.
- Editing generated reference snapshots by hand instead of `docs/` and running
  `scripts/gen_agent_assets.py`.

## References

- [Generated reference index](references/index.md) — offline snapshots of the
  selected canonical documentation pages.
- Canonical docs: <https://apcore.apstack.org/>
- Full LLM bundle: <https://apcore.apstack.org/llms-full.txt>
- Agent Skills discovery index:
  <https://apcore.apstack.org/.well-known/agent-skills/index.json>
