---
description: "Core Executor running the fixed 11-step governed pipeline: context creation, module lookup, two-phase Authorizer, normalization, snapshot validation, approval verification, atomic admission, execution, output validation, and outcome audit."
---

# Core Execution Engine

!!! info "0.35 Architecture Transition"
    Core `0.35.0` runs **Governed Assembly** only: `Executor` owns one fixed, unbypassable 11-step PEP pipeline ([0.35 Core Contracts §2.3](../spec/0.35-core-contracts.md#23-normative-pep-execution-sequence)). The editable `ExecutionStrategy` / `PipelineEngine` / `Step` engine, preset strategies, `StepMiddleware`, and `builtin_steps` are removed. Host-side pipeline configuration belongs to **`apcore-kit/config`**, and host middleware-style concerns map to Step 8 `AdmissionGuard`, Step 9 `ResourceFactory` / `UnitOfWorkFactory`, and Step 11 `OutcomeObserver`. See [0.35 Migration Ledger](../spec/0.35-migration-ledger.md).

<!-- preamble-tier-doc -->
> **Type:** Implementation guide. **Normative spec:** [PROTOCOL_SPEC](../spec/protocol-spec.md) §12 SDK Implementation Guide and [0.35 Core Contracts](../spec/0.35-core-contracts.md).


## Overview

The Executor is the central orchestration component of apcore. Every module call runs through Core's fixed, ordered 11-step governed pipeline — context creation and credential stripping, module lookup, pre-execute authorization, input normalization, schema validation and snapshot freeze, post-validation authorization, approval verification, dispatch admission, tracked execution, output validation and transaction settlement, and outcome audit. The pipeline is not configurable: its step order is a structural invariant, and Core runs no editable strategy or middleware engine. See [0.35 Core Contracts §2.3](../spec/0.35-core-contracts.md#23-normative-pep-execution-sequence).

## Requirements

- Orchestrate module calls through the fixed 11-step PEP sequence with clear separation of concerns at each step.
- Enforce call-chain safety — depth limit, circular-call detection and self-recursion bound — before any module code runs.
- Look up modules from the Registry and enforce two-phase `Authorizer` decisions and the approval gate before dispatch.
- Validate inputs and outputs against the module schemas, and expose redacted copies (fields marked `x-sensitive`) for logging.
- Run only explicitly declared pure `Normalizer` hooks before validation; support reversible `AdmissionGuard` permits, `ResourceFactory` leases, one `UnitOfWork`, and read-only `OutcomeObserver`s at their pipeline boundaries.
- Enforce a per-module timeout and a global deadline for the whole call tree.
- Surface every failure to the caller as its original typed error, carrying the unified execution-state, audit-status, and retryability contract.

## Technical Design

### Execution Pipeline

The Executor runs the fixed governed pipeline: eleven steps, in this order in all three SDKs.

1. **`context_creation`** — Derives the Context for this call (a child of the caller's Context, or a fresh top-level one), sets the global deadline, and strips and validates the resume credential before any downstream step. Call-chain depth, circular-call, and repeat guards run at invocation entry.

2. **`module_lookup`** — Atomically resolves the target `(module, descriptor, generation handle)` from the Registry, including `version_hint` selection and the OR-merged live/registry governance annotations. Disabled status is held back so unauthorized callers cannot learn it.

3. **`pre_execute_authorization`** — Phase 1 pre-admission `Authorizer.authorize(phase="pre_execute", inputs=None, canonical_args_digest=None)` evaluation. Failures fail closed (`ACL_DENIED` / `POLICY_EVALUATION_ERROR`). `allow_conditional` permits only guarded progression to Steps 4–6 and still requires Phase 2. `require_approval` records an approval requirement; `deny` is terminal.

4. **`input_normalization`** — Runs the explicitly declared pure `Normalizer` hooks on a detached, credential-free copy of the inputs. Normalizers MUST have zero business or external side effects.

5. **`input_validation`** — Validates the normalized inputs against the module's `input_schema` (`SCHEMA_VALIDATION_ERROR`), freezes the detached immutable `InvocationSnapshot`, computes the lossless `apcore-canon-v1` `canonical_args_digest`, and records `redacted_inputs`.

6. **`post_validation_authorization`** — Mandatory Phase 2 `Authorizer.authorize(phase="post_validation", ...)` against the frozen snapshot's validated inputs and digest. Returning `allow_conditional` here fails closed with `POLICY_EVALUATION_ERROR`. A disabled target surfaces `MODULE_DISABLED` only after admission succeeds.

7. **`approval_verification`** — Evaluates the merged approval requirement (live OR registry annotations, `ExecutionPolicy`, and both Authorizer phases) and, when a credential was supplied, performs strictly read-only `ApprovalHandler.verify_approval(...)` even if the Authorizer allowed the call. A pending decision creates a non-redeemable grant under required audit and ends this attempt with `APPROVAL_PENDING`. See [Approval System](./approval-system.md).

8. **`dispatch_admission`** — Acquires reversible pure-memory `AdmissionGuard` permits, reserves the pre-dispatch `intent` audit entry (under `fail_closed`, a missing or unacknowledged `AuditAck` blocks dispatch with `AUDIT_RESERVATION_FAILED`), then atomically re-checks admission state and calls `ApprovalHandler.consume_approval(...)` (single-use) while acquiring the generation-scoped execution lease.

9. **`execute`** — The runtime-owned tracked execution boundary: transitions `execution_state` to `unknown`, opens `ResourceFactory` leases in dependency order, optionally begins one `UnitOfWork`, and dispatches the module body once with the frozen snapshot inputs and scoped business views under the per-module timeout, clamped to the remaining global deadline (see [Timeouts](#timeouts)).

10. **`output_validation`** — Validates the output against the module's `output_schema` (`SCHEMA_VALIDATION_ERROR`), freezes and redacts the output, then commits the `UnitOfWork` only after validation passes or rolls it back before commit starts.

11. **`audit_outcome`** — Settles the final `outcome` audit record (verifying `AuditAck`) before observers run, releases resources, permits, and the generation lease exactly once in reverse order, and publishes the `InvocationOutcome`.

The step order is structural and cannot be removed, reordered, or replaced by presets or custom strategies ([0.35 Core Contracts §2.5.C.4](../spec/0.35-core-contracts.md#c-strict-mutation-recovery-rules-unbypassable-engine-mandate)). The pipeline describes itself as `governed` with these eleven step names; see [Fixed Governed Pipeline Introspection](#strategies-and-step-level-extension).

### Key Types

- **Executor** — Runs the fixed governed pipeline; owns the governed configuration: `Authorizer`, `AuditSink`, `ApprovalHandler`, `ExecutionPolicy`, `Clock`, `Normalizer`s, `AdmissionGuard`s, `ResourceFactory`s, an optional `UnitOfWorkFactory`, read-only `OutcomeObserver`s, and `ExecutorSettings`.
- **Context** — Per-call state: `trace_id`, `caller_id`, `call_chain`, `identity`, `idempotency_key`, the shared `data` map and the redacted copies. See [Context Object](./context-object.md).
- **Identity** — The caller identity the `Authorizer` evaluates. See [Identity System](./identity-system.md).
- **ExecutorSettings** — Typed in-memory limits and redaction: `default_timeout_ms`, `global_timeout_ms`, `max_stream_merge_depth`, `max_call_depth`, `max_module_repeat`, and `audit_redaction`. Host configuration is assembled in `apcore-kit` and translated into these Core settings.

### Sync/Async Bridge

Python exposes both `call()` (blocking) and `call_async()` (coroutine). The blocking form runs the async pipeline on a cached event loop, or on a background thread when it is called from inside a running loop. Synchronous module functions called from the async pipeline run in a worker thread so they do not block the loop. TypeScript and Rust have a single async `call()`.

### Sensitive Field Redaction

`redacted_inputs` / `redacted_output` are copies of the payload with fields marked `x-sensitive: true` — and keys matching the configured `obs.redaction.*` rules — replaced by `***REDACTED***`. The module always receives the real values. Redaction rules are described in [Redaction](./redaction.md).

### Error Propagation (Algorithm A11)

Every execution path (sync, async, stream) propagates exceptions via `propagate_error()`, so callers receive a `ModuleError` carrying the trace context. The governed pipeline surfaces the underlying typed cause rather than an internal step wrapper (see [Fail-Fast Error Handling](#fail-fast-error-handling)).

### Deep Merge for Streaming

Streamed chunks are accumulated with a recursive deep merge, capped at `stream.max_merge_depth` (default 32), so chunks can contribute to different levels of the output tree. See [Streaming](./streaming.md).

### Validation (Preflight)

`validate()` runs governed Steps 1–6 (context creation, module lookup, pre-execute authorization, input normalization, input validation, and post-validation authorization) and computes the Step 7 effective approval requirement. It never dispatches the module body, prompts for approval, consumes an approval credential, or emits approval/policy decision events. `PreflightResult.requires_approval` reports the governance-effective requirement without invoking an `ApprovalHandler`. A failed authorization suppresses the optional module `preflight()` and `preview()` hooks. See [PROTOCOL_SPEC §12.8](../spec/protocol-spec.md#128-executorvalidate-cross-language-implementation-guide) and [Contract: APCore.validate](./apcore-client.md#contract-apcorevalidate).

In Python, `Executor.validate_async()` runs the same checks and module hooks on the calling event loop. Both Python entry points accept `version_hint` as a keyword and use the same module lookup as `call()`.

### Execution State Machine

```text
context_creation -> module_lookup -> pre_execute_authorization -> input_normalization
  -> input_validation -> post_validation_authorization -> approval_verification
  -> dispatch_admission -> execute -> output_validation -> audit_outcome
```

- **Before Step 9**: every failure terminates the attempt with `execution_state: "not_executed"` and `executed: false`; a Phase 1 `deny` returns `ACL_DENIED`/`POLICY_DENIED`, an `ApprovalHandler` rejection returns `APPROVAL_DENIED`, a timeout returns `APPROVAL_TIMEOUT`, and a pending decision returns `APPROVAL_PENDING` (`status: "pending_approval"`).
- **Inside Step 9**: the attempt transitions to `execution_state: "unknown"` before the first side-effecting action, then to `"executed"` on definite completion or definite module error. A failure after that point never claims `not_executed` and is never retryable.
- **Step 10–11**: output validation failure, transaction commit/rollback ambiguity, or fail-closed outcome-audit failure surfaces the unified execution-state contract (`audit_status`, `commit_state`, `module_outcome`, `module_error_code`, `retryable: false`) and emits the authoritative `InvocationOutcome`.

Cancellation is cooperative and sticky: a cancelled `cancel_token` before dispatch terminates with `EXECUTION_CANCELLED` and `execution_state: "not_executed"`, while cancellation after Step 9 starts surfaces `EXECUTION_CANCELLED` with `execution_state: "unknown"` or `"executed"` and is non-retryable (see [Cancellation Short-Circuit](#cancellation-short-circuit)).

### Timeouts

| Setting | Default | Source |
|---------|---------|--------|
| Per-module timeout | 30 000 ms | The module's `resources.timeout`, else `executor.default_timeout` |
| Global deadline | 60 000 ms | `executor.global_timeout`, set on the root Context at Step 1 and inherited by child calls |

The per-module timeout applies to Step 8 and is clamped to the time left before the global deadline, so a nested call tree cannot outlive its root's budget. `0` disables the per-module limit (the global deadline still applies); a negative timeout raises `GENERAL_INVALID_INPUT`.

Python's synchronous `call()`, `validate()`, and `call_with_trace()` use a worker thread when the calling thread has an active event loop or another sync caller is using the cached loop. The worker wait defaults to the time remaining on the supplied Context deadline or the Executor's `ExecutorSettings.global_timeout_ms`, plus one second of grace. Without a known deadline, the worker waits for the pipeline to finish. The governed pipeline applies its own execution timeouts in either case. TypeScript and Rust call APIs are async and use the pipeline deadlines directly.

To change the Python worker wait, use per-call `timeout_ms`, `Executor(sync_bridge_timeout_ms=...)`, or `apcore-python.executor.sync_bridge_timeout` in Config Bus namespace mode, in that order. The environment override is `APCORE_PYTHON_EXECUTOR_SYNC__BRIDGE__TIMEOUT`. All three use milliseconds. Set the value to `0` for an unbounded worker wait.

**On timeout** the Executor cancels the call's own `cancel_token` and raises `MODULE_TIMEOUT` immediately, without waiting for module cleanup. Each call has a child token linked to its caller's token, so the timeout signals cancellation to work beneath that call, never to its caller. There is no forced termination or guarantee that a remote request stops; module code handles cancellation cooperatively ([Cancellation](./cancellation.md#integration-with-executor-timeout)).

A module that wants to stop early on caller-driven cancellation checks its cancel token ([Cancellation](./cancellation.md)):

=== "Python"
    ```python
    import asyncio

    from apcore import APCore, Context

    client = APCore()

    @client.module(id="batch.process", description="Process items until cancelled")
    async def process(items: list[str], context: Context) -> dict:
        done = 0
        for _item in items:
            if context.cancel_token is not None and context.cancel_token.is_cancelled:
                return {"partial": True, "processed": done}
            await asyncio.sleep(0.01)
            done += 1
        return {"partial": False, "processed": done}

    print(client.call("batch.process", {"items": ["a", "b", "c"]}))
    ```
=== "TypeScript"
    ```typescript
    import { Type } from "@sinclair/typebox";
    import { APCore } from "apcore-js";

    const client = new APCore();

    client.module({
        id: "batch.process",
        description: "Process items until cancelled",
        inputSchema: Type.Object({ items: Type.Array(Type.String()) }),
        outputSchema: Type.Object({ partial: Type.Boolean(), processed: Type.Number() }),
        execute: async (inputs, context) => {
            let done = 0;
            for (const _item of inputs.items as string[]) {
                if (context.cancelToken?.isCancelled) {
                    return { partial: true, processed: done };
                }
                await new Promise((resolve) => setTimeout(resolve, 10));
                done += 1;
            }
            return { partial: false, processed: done };
        },
    });

    console.log(await client.call("batch.process", { items: ["a", "b", "c"] }));
    ```
=== "Rust"
    ```rust
    use apcore::context::Context;
    use apcore::errors::ModuleError;
    use apcore::module::Module;
    use apcore::APCore;
    use async_trait::async_trait;
    use serde_json::{json, Value};

    struct BatchProcess;

    #[async_trait]
    impl Module for BatchProcess {
        fn description(&self) -> &str { "Process items until cancelled" }
        fn input_schema(&self) -> Value {
            json!({"type": "object", "properties": {"items": {"type": "array", "items": {"type": "string"}}}})
        }
        fn output_schema(&self) -> Value { json!({"type": "object"}) }
        async fn execute(&self, inputs: Value, ctx: &Context<Value>) -> Result<Value, ModuleError> {
            let items = inputs["items"].as_array().cloned().unwrap_or_default();
            let mut done = 0;
            for _item in items {
                if ctx.cancel_token.as_ref().is_some_and(|t| t.is_cancelled()) {
                    return Ok(json!({"partial": true, "processed": done}));
                }
                tokio::time::sleep(std::time::Duration::from_millis(10)).await;
                done += 1;
            }
            Ok(json!({"partial": false, "processed": done}))
        }
    }

    #[tokio::main]
    async fn main() -> Result<(), ModuleError> {
        let client = APCore::new();
        client.register("batch.process", Box::new(BatchProcess))?;
        let out = client.call("batch.process", json!({"items": ["a", "b", "c"]}), None, None).await?;
        println!("{out}");
        Ok(())
    }
    ```

### Concurrent Execution Semantics

- A single Executor instance MUST tolerate concurrent calls from multiple threads/coroutines.
- Each call MUST receive its own derived Context (independent `call_chain` and `caller_id`).
- `context.data` is shared by reference along a call tree; concurrent calls SHOULD use distinct top-level Contexts when isolation matters.
- Concurrent `call_async()` calls MAY complete in any order.

See [PROTOCOL_SPEC §12.7 Concurrency Model Specification](../spec/protocol-spec.md#127-concurrency-model-specification).

### Edge Cases

| Scenario | Behavior |
|----------|----------|
| `module_id` is empty, malformed or over-length | `INVALID_MODULE_ID`, before the pipeline starts |
| `inputs` is null/absent | Treated as `{}` |
| `context` is null/absent | A new top-level Context is created |
| Declared timeout is `0` | No per-module limit; the global deadline still applies |
| Declared timeout is negative | `GENERAL_INVALID_INPUT` |
| `call()` while the module is being unregistered | A call that has passed lookup completes; a later call raises `MODULE_NOT_FOUND` |
| `call_chain` longer than `max_call_depth` | `CALL_DEPTH_EXCEEDED` |
| One Context shared by concurrent calls | `data` is shared; synchronize externally |

### Fail-Fast Error Handling

Governed pipeline steps fail fast: an error in any step immediately terminates that attempt and surfaces the typed `ModuleError` (for example `SchemaValidationError` / `SCHEMA_VALIDATION_ERROR`, `ACL_DENIED`, `APPROVAL_DENIED`, `AUDIT_RESERVATION_FAILED`). The fixed governed pipeline has no per-step `ignore_errors` switch, no user-removable steps, and no error-recovery hook chain; declarative pipeline configuration and custom step behavior belong to `apcore-kit/config` and run outside the governed Executor. Callers catch the original typed cause rather than an internal bookkeeping wrapper. Normative text: [PROTOCOL_SPEC §5.16](../spec/protocol-spec.md#516-pipeline-control-flow-requirements) and [0.35 Core Contracts §2.3](../spec/0.35-core-contracts.md#23-normative-pep-execution-sequence).

### Strategies and Step-Level Extension

The Executor always runs the fixed governed pipeline and accepts no strategy, preset, or strategy-name argument. The `pipeline` modules keep only the trace and introspection vocabulary: `PipelineTrace`, `StepTrace`, `StepResult`, `StrategyInfo`, and `GovernanceState`. Introspection lives on the Executor:

| Surface | Description |
|---------|-------------|
| `executor.list_strategies()` | Returns a single `StrategyInfo` for the fixed governed pipeline |
| `executor.describe_pipeline()` | Returns `StrategyInfo` (`name: "governed"`, `step_count: 11`, the eleven governed `step_names`, and description `"Fixed governed execution pipeline"`) |
| `executor.is_governed` | Python property / TypeScript getter `isGoverned`: `true` for every Executor |

`call_with_trace()` / `callWithTrace()` returns the result with a `PipelineTrace` for the same governed run. Host-side declarative `pipeline:` configuration and custom step compilation belong to `apcore-kit/config`; see [0.35 Migration Ledger §3](../spec/0.35-migration-ledger.md#3-three-language-source-file-disposition).

## Contract: Executor.governance_state

In Core `0.35` Governed Assembly the fixed pipeline always runs its authorization gate (Step 3/6) and approval gate (Step 7), so `acl != null` no longer means "maybe unenforced by a removed strategy step". `governance_state()` still separates what is configured from what is wired and engaged, and reports the derived protection posture as a **pure read** that never enforces, warns, throws or mutates. Normative specification: [PROTOCOL_SPEC §6.6.5](../spec/protocol-spec.md#665-governance-state-query).

### Governance State API

`GovernanceState` exposes ten fields: eight observation booleans, the derived `unprotected_control_surface`, and `governed_assembly`.

| Field | Answers |
|---|---|
| `control_modules_registered` | Is at least one `system.control.*` module in the registry? |
| `read_modules_registered` | Is at least one read-only `system.*` module (`system.health.*`, `system.usage.*`, or `system.manifest.*`) registered? |
| `acl_configured` | Is an `Authorizer` attached to the governed configuration? |
| `builtin_acl_gate_wired` | Is the built-in authorization gate wired into the fixed governed pipeline? Always `true` in Core `0.35` |
| `approval_handler_configured` | Is an `ApprovalHandler` attached? |
| `builtin_approval_gate_wired` | Is the built-in approval gate wired into the fixed governed pipeline? Always `true` in Core `0.35` |
| `policy_strict` | Does the effective policy enforce strict approval? Always `true` in Governed Assembly |
| `all_control_modules_require_approval` | Does **every** registered `system.control.*` module declare `requires_approval`? (`false` when no control module is registered) |
| `unprotected_control_surface` | Derived: control modules are registered, no `Authorizer` is attached, and not every control module declares `requires_approval`. |
| `governed_assembly` | `true` when running in Core `0.35` Governed Assembly Mode; always `true` in Core `0.35` and retained for callers that read the field. |

**The two gates are not symmetric.** The authorization gate evaluates every call, so "configured + wired" means the gate stands in front of `system.control.*`. The approval gate resolves per module and returns immediately when the module does not need approval — so a wired gate with a handler attached, or with `strict=true`, gates nothing for a control module that never declares `requires_approval`. That is why `all_control_modules_require_approval` is a separate observation and a required conjunct of the derived flag ([§6.6.5.1.1](../spec/protocol-spec.md#66511-why-the-two-gates-are-not-symmetric)).

=== "Python"
    ```python
    from apcore_kit.app import create_app

    client = create_app()
    state = client.executor.governance_state()

    # An attached ACL that no step consults.
    if state.acl_configured and not state.builtin_acl_gate_wired:
        print("Authorizer attached but the built-in authorization gate is not wired")

    # An approval handler the gate never reaches, because a control module
    # does not declare requires_approval.
    if state.approval_handler_configured and not state.all_control_modules_require_approval:
        print("approval handler attached but some system.control.* module is ungated")

    if state.unprotected_control_surface:
        print("system.control.* is registered with no recognised gate in front of it")
    ```

=== "TypeScript"
    ```typescript
    import { APCore } from "apcore-js";

    const client = new APCore();
    const state = client.executor.governanceState();

    if (state.aclConfigured && !state.builtinAclGateWired) {
        console.warn("Authorizer attached but the built-in authorization gate is not wired");
    }

    if (state.unprotectedControlSurface) {
        console.warn("system.control.* is registered with no recognised gate in front of it");
    }
    ```

=== "Rust"
    ```rust
    use apcore::APCore;

    fn main() {
        let client = APCore::new();
        let state = client.executor().governance_state();

        if state.acl_configured && !state.builtin_acl_gate_wired {
            eprintln!("Authorizer attached but the built-in authorization gate is not wired");
        }

        if state.unprotected_control_surface {
            eprintln!("system.control.* is registered with no recognised gate in front of it");
        }
    }
    ```

**What `unprotected_control_surface` does not say.** It reports the *absence of a gate*, never the presence of protection: a wired authorizer that permits every call still yields `false`. And `true` does not mean the call will succeed — a deployment might enforce through host-level policy or an upstream gateway, neither of which this accessor can see. Do not surface it as a security verdict, and do not add an `is_secure`-shaped inverse. Adapters that warn at startup about an unprotected control surface SHOULD call this accessor rather than re-derive it from `describe_pipeline()`, which reports step names only and cannot tell a built-in gate from a look-alike.

### Inputs
- No inputs

### Errors
- None — `governance_state()` MUST NOT enforce, warn, throw, or mutate ([§6.6.5.3](../spec/protocol-spec.md#6653-constraints), constraint 1)

### Returns
- `GovernanceState` — the ten fields listed in [Governance State API](#governance-state-api): the eight observation booleans, the derived `unprotected_control_surface`, and `governed_assembly`. MUST NOT expose the authorizer object, the `ApprovalHandler`, the `ExecutionPolicy`, or any rule content ([§6.6.5.3](../spec/protocol-spec.md#6653-constraints), constraint 2).

### Properties
- async: false
- thread_safe: true
- pure: true — a live read of current executor state, never cached ([§6.6.5.3](../spec/protocol-spec.md#6653-constraints), constraint 4)
- idempotent: true

## Contract: Executor.call

Normative behavioral contract. All SDK implementations MUST satisfy these guarantees.

### Inputs

- `module_id`: string, required. Validated at method entry — empty, malformed and over-length IDs are rejected before the pipeline context is constructed. Reserved first segments ([§2.5](../spec/protocol-spec.md#25-reserved-words)) are not rejected here, which is what makes `system.*` modules callable.
- `inputs`: object, optional. Payload conforming to the module's input schema; absent is `{}`.
- `context`: Context, optional. Created when absent.
- `version_hint`: string, optional. Python uses it to select a version. TypeScript and Rust warn once per module ID per registry instance when a hint is supplied and use the current registered module.

### Preconditions

- Entry guard: `module_id` MUST be validated before constructing a pipeline context. Implementations MUST NOT defer this check to downstream steps.

### Side Effects (ordered)

1. Validate `module_id`; reject with `InvalidInputError(code=INVALID_MODULE_ID)`.
2. Bind the Executor to the Context ([Contract: Executor binding to Context](#contract-executor-binding-to-context)).
3. Run the fixed governed pipeline (see [Execution Pipeline](#execution-pipeline)) through dispatch, transaction settlement, and outcome audit.
4. Notify observers and emit the structured `InvocationOutcome` per configured governance.

### Errors

- `InvalidInputError(code=INVALID_MODULE_ID)` — `module_id` fails the entry guard.
- `ModuleNotFoundError(code=MODULE_NOT_FOUND)` — `module_id` not present in the registry.
- `ModuleDisabledError(code=MODULE_DISABLED)` — the module has been disabled at runtime.
- `CallDepthExceededError`, `CircularCallError`, `CallFrequencyExceededError`, `ACLDeniedError`, `ApprovalDeniedError`, `ApprovalTimeoutError`, `ApprovalPendingError`, `SchemaValidationError`, `ModuleTimeoutError`, `ExecutionCancelledError`, `AuditReservationError`, `AuditPostCommitError`, `ContextBindingError`, and errors raised by the module or injected governance components — propagated as their original typed error ([Error Unwrap Rule](#error-unwrap-rule)).

### Returns

- On success: validated output conforming to the module's output schema (committed and redacted per Step 10).
- On failure: raises (Python/TypeScript) / returns `Err` (Rust).

### Properties

- `async`: synchronous in Python (`call_async` is the coroutine); asynchronous in TypeScript and Rust.
- `thread_safe`: `true`.
- `pure`: `false` — pipeline steps may emit events, mutate observability state, and transitively invoke other modules.

### Trace Variants (`call_with_trace` / `callWithTrace`)

SDKs MAY expose a trace-returning variant — `call_with_trace` in Python and Rust, `callWithTrace` in TypeScript — that returns the result together with a `PipelineTrace` (per-step timings and outcomes). When implemented, it MUST share **identical error semantics** with `call()` (D-19):

- **MUST** run the same fixed governed pipeline; an error that propagates in `call()` propagates here unchanged.
- **MUST** apply the [Cancellation Short-Circuit](#cancellation-short-circuit).
- **MUST** apply the [Error Unwrap Rule](#error-unwrap-rule).
- **MUST** populate the returned `PipelineTrace` with the governed steps that ran up to completion or failure.

It differs from `call()` only in its return shape; events, metrics and audit records MUST be identical.

### Cancellation Short-Circuit

When an execution is cancelled (`ExecutionCancelledError` from the `CancelToken`), the Executor MUST surface it directly as `EXECUTION_CANCELLED` — cancellation is a caller-driven request to stop, not a recoverable failure, and no hook is permitted to swallow or restart it. Post-Step-9 cancellation never downgrades `execution_state` back to `not_executed` and is non-retryable (D-20).

### Cancel Token Mid-Pipeline Check

The governed pipeline MUST observe `cancel_token` cancellation at these points, in addition to the module's own checks and the Step 8 atomic admission re-check (D-21):

1. **Step 1 (`context_creation`)** — before module lookup, validation, or authorization work.
2. **Step 9 (`execute`)** — immediately before invoking the module and again within the timed wait.

### Error Unwrap Rule

Internal bookkeeping MUST NOT replace the **original typed cause**: when a governance component or module raises a typed error such as `ApprovalDeniedError`, the Executor surfaces that error unchanged rather than a generic wrapper such as `ModuleExecuteError`. Callers — MCP/A2A bridges in particular — dispatch on the wire error code (D-22).

## Contract: Context.create

Normative behavioral contract for the factory that produces a new top-level call context.

### Inputs

Across all SDKs the factory accepts **exactly** these six caller-supplied fields, in this order (snake_case in Python/Rust, camelCase in TypeScript; positional in TypeScript and Rust):

| # | Name | Type | Default | Notes |
|---|------|------|---------|-------|
| 1 | `identity` | Identity \| null | null | Stays null when absent. `@external` is the caller-side ACL sentinel for a null `caller_id`; an implementation MUST NOT synthesize an `Identity` for a call that supplied none (D-103). |
| 2 | `trace_parent` | TraceParent \| null | null | W3C Trace Context entry; `tracestate` travels inside the `TraceParent`, not as a separate parameter. Invalid values (non-32-hex, all-zero, all-f) MUST log WARN and be replaced with a fresh `trace_id`. |
| 3 | `cancel_token` | CancelToken \| null | null | External cooperative-cancellation source. |
| 4 | `data` | Mapping<string, Any> \| null | empty | Initial shared state, carried through the call tree by reference. |
| 5 | `services` | T \| null | null | Caller-supplied DI container. MUST NOT carry framework-owned fields. Rust takes it as a positional `T` (e.g. `Value::Null`), not an `Option`. |
| 6 | `global_deadline` | epoch seconds \| null | null | Bounds total execution time for the call tree rooted here. Local-only (see [`global_deadline`](#global_deadline-representation-and-lifetime)). |

These Context fields are **not** caller inputs:

- `trace_id` — derived from a valid `trace_parent`, otherwise a fresh 32-char lowercase hex value.
- `caller_id` — always null at top level; managed by `Context.child()`.
- `call_chain` — empty at top level; managed by the Executor.
- `executor` — bound by the Executor at pipeline entry ([Contract: Executor binding to Context](#contract-executor-binding-to-context)).
- `redacted_inputs` — set at Step 5 (`input_validation`) from the detached snapshot; `redacted_output` — set at Step 10 (`output_validation`).

### Preconditions

- `trace_parent` (if present) is validated; invalid values trigger regeneration with a WARN log, not rejection.

### Errors

None under normal operation.

### Returns

A fresh `Context` with a 32-character lowercase hex `trace_id`; `executor`, `caller_id` unset and `call_chain` empty; the caller-supplied fields as provided; `redacted_inputs` / `redacted_output` unset.

### Properties

- `async`: `false`.
- `thread_safe`: `true`.
- `pure`: `false` — a new `trace_id` is generated for each call.
- `idempotent`: `false`.

## Contract: Executor binding to Context

A Context whose `executor` field is null can come from local construction (`Context.create()`), cross-process deserialization (`executor` never serializes — §5.7), or restoration from persistence after a restart. The Executor treats all three the same:

1. **Bind** — When the Executor receives a Context whose `executor` is null, it MUST bind itself **before** pipeline Step 1.
2. **Stability** — Once bound, `context.executor` MUST NOT change for the remainder of the call chain.
3. **Same-executor idempotency** — If `context.executor` is the **same** Executor instance (identity comparison), the rebind is a no-op; the Executor MUST NOT raise. This covers reusing one Context across several top-level calls.
4. **Cross-executor conflict** — If `context.executor` is a **different** Executor instance, the Executor MUST raise `CONTEXT_BINDING_ERROR` ([PROTOCOL_SPEC §12.2](../spec/protocol-spec.md#122-core-component-interface-contracts)).
5. **Propagation** — `Context.child()` MUST propagate the bound `executor` unchanged.

The mechanism is language-idiomatic: in-place assignment in Python and Rust, copy-on-write returning a new instance for TypeScript's `readonly` fields. See [Context Object §Serialization](./context-object.md#serialization).

The binding method is a cross-boundary contract member — the Executor calls it, and a bridge's duck-typed `Context` MUST implement it — so it MUST be public in every SDK. See [API Surface & Naming Conventions](../spec/api-surface-conventions.md).

### Inputs
- `executor` (Executor instance, required) — passed to the Context's binding method (`bind_executor` in Python/Rust, `withExecutor` in TypeScript — see [API Surface & Naming Conventions §5](../spec/api-surface-conventions.md#5-worked-example-executor-binding-to-context))

### Preconditions
- Invoked by the Executor itself before pipeline Step 1

### Errors
- `CONTEXT_BINDING_ERROR` — the Context is already bound to a different Executor instance (Rule 4). `validate()` reports this as a failed `executor_binding` check instead of raising.

### Returns
- Python / Rust (`bind_executor`): nothing — `context.executor` is set in place
- TypeScript (`withExecutor`): a new `Context` with `executor` populated; the original is unchanged

### Properties
- async: false
- thread_safe: not separately specified; once bound, `context.executor` does not change (Rule 2)
- pure: false
- idempotent: true for the same Executor instance (Rule 3); not across distinct instances (Rule 4)

## Distributed Cancellation Semantics

`cancel_token` is runtime-only and MUST NOT serialize (§5.7). On the receiving node of a deserialized Context:

- The Executor MUST synthesize a fresh local `CancelToken` at pipeline entry. The remote node never observes the originating node's token.
- Distributed cancellation MUST go through **out-of-band channels** (an `AsyncTaskManager` task-ID lookup, a remote cancel signal, a control-plane RPC). It MUST NOT ride the in-context `cancel_token` across process boundaries.

The `cancel_token` parameter of `Context.create()` exists for **in-process cooperation** — for example binding an HTTP request's abort signal to the call tree it spawns.

## `global_deadline` Representation and Lifetime

- **Epoch seconds.** `global_deadline` is an absolute deadline in epoch seconds (`float` / `number` / `f64`). An implementation MUST NOT use a monotonic clock or milliseconds, because callers write it as `time.time() + budget` (D-99).
- **A first-class field.** It is stored in `Context.global_deadline`, never under a `context.data` key (D-100).
- **Owned by the call tree.** It is computed onto the Context the pipeline derives for the call and MUST NOT be written onto a caller-supplied Context that outlives the call, so reusing a Context does not inherit a previous call's remaining budget (D-101).
- **Recomputed when absent.** A deserialized Context carries no deadline, so the receiving Executor recomputes it from its own `executor.global_timeout`, whatever the length of `call_chain`; a caller's explicit deadline is kept (D-102).

## `global_deadline` Distributed Semantics

`global_deadline` is runtime-only and MUST NOT serialize. The originating node's deadline is intentionally not propagated; the receiving Executor applies its local `executor.global_timeout`.

Callers that need a wall-clock deadline to cross process boundaries SHOULD store the absolute timestamp in `context.data` under a serializable key of their own (any key not starting with `_`, which serialization drops — e.g. `ext.myapp.deadline`). The receiving side can translate it back into a local deadline.

## Usage

=== "Python"
    ```python
    import asyncio

    from apcore import APCore, APCoreOptions, AllowAllAuthorizer, InMemoryAuditSink

    client = APCore(options=APCoreOptions(
        authorizer=AllowAllAuthorizer(),
        audit_sink=InMemoryAuditSink(),
    ))

    @client.module(id="math.add", description="Add two numbers")
    def add(a: int, b: int) -> dict:
        return {"sum": a + b}

    # Synchronous call
    print(client.call("math.add", {"a": 1, "b": 2}))  # {"sum": 3}

    # Asynchronous call
    async def main() -> None:
        result = await client.call_async("math.add", {"a": 10, "b": 20})
        print(result)  # {"sum": 30}

    asyncio.run(main())
    ```

=== "TypeScript"
    ```typescript
    import { Type } from "@sinclair/typebox";
    import { APCore } from "apcore-js";

    const client = new APCore();

    client.module({
        id: "math.add",
        description: "Add two numbers",
        inputSchema: Type.Object({ a: Type.Number(), b: Type.Number() }),
        outputSchema: Type.Object({ sum: Type.Number() }),
        execute: (inputs) => ({ sum: (inputs.a as number) + (inputs.b as number) }),
    });

    const result = await client.call("math.add", { a: 1, b: 2 });
    console.log(result); // { sum: 3 }
    ```

=== "Rust"
    ```rust
    use apcore::context::Context;
    use apcore::errors::ModuleError;
    use apcore::module::Module;
    use apcore::APCore;
    use async_trait::async_trait;
    use serde_json::{json, Value};

    struct AddModule;

    #[async_trait]
    impl Module for AddModule {
        fn input_schema(&self) -> Value {
            json!({"type": "object", "properties": {"a": {"type": "number"}, "b": {"type": "number"}}, "required": ["a", "b"]})
        }
        fn output_schema(&self) -> Value {
            json!({"type": "object", "properties": {"sum": {"type": "number"}}})
        }
        fn description(&self) -> &str { "Add two numbers" }
        async fn execute(&self, input: Value, _ctx: &Context<Value>) -> Result<Value, ModuleError> {
            let a = input["a"].as_f64().unwrap_or(0.0);
            let b = input["b"].as_f64().unwrap_or(0.0);
            Ok(json!({"sum": a + b}))
        }
    }

    #[tokio::main]
    async fn main() -> Result<(), ModuleError> {
        let client = APCore::new();
        client.register("math.add", Box::new(AddModule))?;

        let result = client.call("math.add", json!({"a": 1.0, "b": 2.0}), None, None).await?;
        println!("{result}"); // {"sum":3.0}
        Ok(())
    }
    ```

## Dependencies

- **Registry** — Module lookup (Step 2).
- **Schema System** — Input and output validation (Steps 5 and 10).
- **Authorizer** — Two-phase pre-execute and post-validation authorization (Steps 3 and 6).
- **Approval System** — Merged approval gate and read-only verification (Step 7); atomic single-use consumption (Step 8).
- **Audit System** — Pre-dispatch intent reservation (Step 8) and outcome audit settlement (Step 11).
- **Resources, Admission Guards & Unit of Work** — Reversible permits (Step 8), resource leases, transaction begin/commit/rollback (Steps 9–10).

??? info "Python SDK reference"
    Not a protocol requirement — the Python SDK's source layout for users of `apcore-python`.

    | File | Purpose |
    |------|---------|
    | `executor.py` | `Executor`: public entry points, preflight, governed assembly, introspection |
    | `governed.py` | Fixed 11-step governed PEP engine: snapshot, two-phase authorization, approval, audit, resources/transactions, settlement |
    | `pipeline.py` | Trace and introspection types only: `PipelineTrace`, `StepTrace`, `StepResult`, `StrategyInfo`, `GovernanceState` |
    | `context.py` | `Context`, `Identity` |

    Runtime dependency: `pydantic>=2.0` for schema validation.

## Testing Strategy

- **Pipeline tests** cover the ordered governed steps and their failure outcomes across success and failure paths.
- **Timeout tests** verify per-module and global-deadline enforcement for sync and async modules.
- **Call-chain tests** exercise depth limits, circular detection and self-recursion bounds.
- **Redaction tests** confirm that `x-sensitive` fields are masked in `redacted_inputs` / `redacted_output` while the module receives the real values.
- **Error tests** confirm that callers receive the typed cause, not an internal wrapper, and that cancellation is never retried.
- **Integration tests** run full governed pipelines through the Executor with real Registry and schema instances.
