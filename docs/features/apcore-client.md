---
description: "APCore client assembly, module registration, governed invocation, preflight, streaming, and host shutdown."
---

# APCore Unified Client

!!! info "0.35 Architecture Transition"
    Core assembles a governed in-memory client from typed options. For host configuration, discovery, tracing, event delivery, and system modules, use Kit. See the [migration ledger](../spec/0.35-migration-ledger.md).

<!-- preamble-tier-doc -->
> **Type:** Implementation guide. **Normative spec:** [PROTOCOL_SPEC](../spec/protocol-spec.md) §12 SDK Implementation Guide.


## Overview

`APCore` owns an in-memory `Registry` and a governed `Executor`. Register modules explicitly. For a shared or externally reachable host, supply a host authorizer and an audit sink.

!!! tip "New to `APCore`?"
    See [Getting Started](../getting-started.md) for a 5-minute walkthrough or [Runtime Profiles](../guides/runtime-profiles.md) to choose between the default in-memory client and the full config-driven assembly.

<span id="requirements"></span> <span id="unified-facade"></span>

??? note "SDK Implementation Requirements (for SDK implementers)"

    **Unified Facade**

    - Provide a single client over a Registry and governed Executor. When the host supplies an Executor, the client uses its Registry and governance options.

    **Module Lifecycle**

    - Support function registration (`client.module()`) and direct registration (`client.register()`) through the in-memory Registry.
    - Support module listing with optional tag and prefix filtering.
    - Support module description generation (`client.describe()`) for AI/LLM tool discovery.
    - The client is ready after construction. Use `shutdown()` at the end of the host lifecycle to drain and unload the Registry. Python's reusable `close()` releases its cached synchronous event loop.

    **Execution**

    - Provide synchronous (`call()`, Python only), asynchronous (`call_async()` / `call()`), and streaming (`stream()`) execution that delegates to the Executor.
    - Provide a non-destructive preflight, `validate()`, that evaluates pure pipeline steps, reports the approval requirement, and runs permitted module preflight hooks ([PROTOCOL_SPEC §12.8](../spec/protocol-spec.md#128-executorvalidate-cross-language-implementation-guide)).


## Technical Design

### Initialization Modes

| Mode | Python | TypeScript | Rust |
|------|--------|------------|------|
| Empty in-memory client | `APCore()` | `new APCore()` | `APCore::new()` |
| Explicit governance | `APCore.in_memory(APCoreOptions(...))` | `APCore.inMemory(options)` | `APCore::in_memory_governed(GovernedClientOptions { ... })` |
| Prebuilt executor | `APCore(executor=executor)` | `new APCore({ executor })` | `APCore::with_executor(executor)` |

The empty client supports local single-principal invocation with audit disabled. Supply explicit authorization and audit options when assembling a host that accepts external identities.

### Construction with a Config

Kit owns file-backed host assembly, including configuration, authorization policies, managed observability, and system modules. See [Kit host assembly](https://github.com/apstack/apcore-kit/blob/main/docs/spec/0.3-layer-architecture.md#36-layer-app--host-composition) and [configuration](https://github.com/apstack/apcore-kit/blob/main/docs/spec/config.md).

### Method Summary

| Category | Method | Returns | Notes |
|----------|--------|---------|-------|
| **Registration** | `module(...)` | decorator (Python) / `FunctionModule` (TS) / `Result<&mut Self, ModuleError>` (Rust) | In TypeScript, await the returned module's `registration` before use |
| | `register(module_id, module)` | `None` (Python) / `Promise<void>` (TS) / `Result<(), ModuleError>` (Rust) | Await direct registration in TypeScript |
| | `register_many(entries)` / `registerMany(entries)` | Same as single registration | Register `(module_id, module)` pairs in input order |
| | `register_async(module_id, module)` / `register_many_async(entries)` (Python and Rust) | Awaited `None` (Python) / `Result<(), ModuleError>` (Rust) | Register modules with asynchronous lifecycle hooks |
| **Teardown** | `unregister_many(module_ids, *, timeout_ms=5000)` (Python) / `unregisterMany(moduleIds, timeoutMs?)` (TS) / `unregister_many(module_ids)` (Rust) | Async list of booleans, wrapped in `Result` in Rust | One result per ID in input order |
| | `shutdown()` (Python, Rust) / `shutdown(timeoutMs = 5000)` (TS) | Coroutine resolving to `None` (Python) / `Promise<void>` (TS) / async `Result<(), ModuleError>` (Rust) | Await final cleanup of the client's Registry |
| | `start_shutdown(options?)` / `startShutdown(options?)` | `LifecycleOperation`, wrapped in `Result` in Rust | Start or join shutdown and inspect progress |
| | `start_unregister_many(module_ids, options?)` / `startUnregisterMany(moduleIds, options?)` | `LifecycleOperation`, wrapped in `Result` in Rust | Start an ordered batch and get one detailed result per input |
| **Execution** | `call(module_id, inputs?, context?, version_hint?)` | output | Python: synchronous. TypeScript/Rust: async |
| | `call_async(...)` | output | Python coroutine; TypeScript `callAsync` is an alias of `call`; Rust has none (`call` is async) |
| | `stream(module_id, inputs?, context?, version_hint?)` | async iterator / `Stream` | Chunked output |
| | `stream_with_completion(module_id, inputs?, context?, version_hint?)` / `streamWithCompletion(...)` | Chunk iterator and completion handle | Observe the outcome of the same invocation after consuming or closing its chunks |
| | `validate(module_id, inputs?, context?)` | `PreflightResult` | Non-destructive preflight |
| | `validate_async(module_id, inputs?, context?, *, version_hint?)` | `PreflightResult` | Python coroutine for non-destructive preflight |
| **Inspection** | `list_modules(tags?, prefix?)` | sorted list of IDs | |
| | `describe(module_id)` | Markdown string | For AI/LLM tool discovery |
| **Properties** | `registry`, `executor` | | Rust: accessor methods |

!!! note "Sync/async"
    Python `call()` and `validate()` are synchronous. In `async def` code, use `call_async()` for calls, `validate_async()` for preflight, and `stream()` for chunked output. In TypeScript and Rust, the call and validation methods are async.

### Language-Specific Adaptations

**TypeScript:**

| Spec method | TypeScript | Notes |
|-------------|------------|-------|
| `call_async()` | `callAsync()` | Alias of `call()` |
| `list_modules(tags, prefix)` | `listModules({ tags, prefix })` | Options object |
| Constructor | `new APCore({ registry, authorizer, auditSink, approvalHandler, policy })` | Options object |

**Rust:**

| Spec method | Rust | Notes |
|-------------|------|-------|
| `stream()` | `stream()` | Returns `Pin<Box<dyn Stream<Item = Result<Value, ModuleError>>>>` — poll it with `StreamExt::next` |
| `validate()` | `validate()` | Returns `Result<PreflightResult, ModuleError>` |
| `module()` | `module(module_id, description, input_schema, output_schema, documentation, tags, version, metadata, examples, display, handler)` | Builds a `FunctionModule` from explicit metadata and a handler closure; `impl Module` + `register()` covers anything more |
| `policy` constructor input | `APCoreOptions::policy` | Applied to the Executor the client builds |
| `registry` / `executor` | `registry()` / `executor()` | Accessor methods |
| Constructors | `new()`, `from_options(options)`, `in_memory_governed(options)` | Local and explicitly governed assembly |

**Rust-only methods:**

| Method | Purpose |
|--------|---------|
| `typed_module(module_id, description, options, handler)` | Register an async function module with schemas derived from its Rust input and output types |
| `registry_arc()` / `executor_arc()` | Clone a shared `Arc` handle to the Registry or Executor |

## Usage

### Batch registration and host shutdown

Batch registration uses ordinary registration for each entry in input order. Each entry completes validation and its load hook before publication. The batch reports the first error, keeps the registrations that already succeeded, and skips the remaining entries.

Batch unregistration closes each ID to new calls when that entry begins, waits for its in-flight calls up to the drain deadline, and runs its unload hooks before proceeding to the next ID. It returns one boolean per input ID in the same order. A clean removal returns `true`. A missing ID or a forced removal after the deadline returns `false`, and the batch continues with the next ID. Use the positions of `false` results to identify the corresponding inputs.

For modules with dependencies, pass providers before their dependents at registration and reverse that order at removal.

During host exit, stop accepting external requests and shut down any background task managers owned by the host. Then await `client.shutdown()`. It closes Registry admission, then drains and unloads every registration. Call it only after every user of an injected Registry is ready to release it. Create a fresh client and Registry to start again.

Python's instance method `client.close()` releases its synchronous call loop and event delivery resources while keeping the client, subscriptions, and registrations available for reuse. The module-level `apcore.close()` ends the default client's lifecycle and clears the singleton. Other module-level calls create a fresh client on demand. From an active asyncio loop, the module-level function defers unloading registrations with in-flight calls until those calls finish.

=== "Python"

    ```python
    import asyncio

    from apcore import APCore, APCoreOptions, AllowAllAuthorizer, Context, InMemoryAuditSink
    from pydantic import BaseModel

    class Input(BaseModel):
        pass

    class Output(BaseModel):
        ok: bool

    class Ping:
        description = "Report that the module is ready"
        input_schema = Input
        output_schema = Output

        def execute(self, inputs: dict, context: Context) -> dict[str, bool]:
            return {"ok": True}

    async def main() -> None:
        client = APCore.in_memory(APCoreOptions(authorizer=AllowAllAuthorizer(), audit_sink=InMemoryAuditSink()))
        try:
            client.register_many([("host.ping", Ping()), ("host.status", Ping())])
            assert await client.call_async("host.ping", {}) == {"ok": True}
            assert await client.unregister_many(["host.ping"]) == [True]
        finally:
            await client.shutdown()

    asyncio.run(main())
    ```

=== "TypeScript"

    ```typescript
    import assert from "node:assert/strict";
    import { APCore, AllowAllAuthorizer, InMemoryAuditSink } from "apcore-js";

    const ping = {
      description: "Report that the module is ready",
      inputSchema: { type: "object" },
      outputSchema: {
        type: "object",
        properties: { ok: { type: "boolean" } },
        required: ["ok"],
      },
      execute: () => ({ ok: true }),
    };

    const client = APCore.inMemory({ authorizer: new AllowAllAuthorizer(), auditSink: new InMemoryAuditSink() });
    try {
      await client.registerMany([["host.ping", { ...ping }], ["host.status", { ...ping }]]);
      assert.deepEqual(await client.call("host.ping", {}), { ok: true });
      assert.deepEqual(await client.unregisterMany(["host.ping"]), [true]);
    } finally {
      await client.shutdown();
    }
    ```

=== "Rust"

    ```rust
    use apcore::errors::ModuleError;
    use apcore::{APCore, AllowAllAuthorizer, Context, GovernedClientOptions, GovernedConfig, InMemoryAuditSink, Module};
    use std::sync::Arc;
    use async_trait::async_trait;
    use serde_json::{json, Value};

    struct Ping;

    #[async_trait]
    impl Module for Ping {
        fn description(&self) -> &str {
            "Report that the module is ready"
        }

        fn input_schema(&self) -> Value {
            json!({"type": "object"})
        }

        fn output_schema(&self) -> Value {
            json!({"type": "object", "properties": {"ok": {"type": "boolean"}}, "required": ["ok"]})
        }

        async fn execute(&self, _inputs: Value, _ctx: &Context<Value>) -> Result<Value, ModuleError> {
            Ok(json!({"ok": true}))
        }
    }

    #[tokio::main]
    async fn main() -> Result<(), ModuleError> {
        let mut governance = GovernedConfig::default();
        governance.authorizer = Some(Arc::new(AllowAllAuthorizer));
        governance.audit_sink = Some(Arc::new(InMemoryAuditSink::default()));
        let client = APCore::in_memory_governed(GovernedClientOptions {
            governed_config: governance,
            ..Default::default()
        });
        let result: Result<(), ModuleError> = async {
            let entries: [(&str, Box<dyn Module>); 2] =
                [("host.ping", Box::new(Ping)), ("host.status", Box::new(Ping))];
            client.register_many(entries)?;
            let output = client.call("host.ping", json!({}), None, None).await?;
            assert_eq!(output, json!({"ok": true}));
            assert_eq!(client.unregister_many(["host.ping"]).await?, vec![true]);
            Ok(())
        }
        .await;
        let cleanup = client.shutdown().await;
        result.and(cleanup)
    }
    ```

### Quick Start

These examples use explicit local-development adapters. Use your authorization policy and audit sink for hosted calls.

=== "Python"
    ```python
    from apcore import APCore, APCoreOptions, AllowAllAuthorizer, InMemoryAuditSink

    client = APCore.in_memory(APCoreOptions(authorizer=AllowAllAuthorizer(), audit_sink=InMemoryAuditSink()))

    @client.module(id="math.add", description="Add two numbers")
    def add(a: int, b: int) -> dict:
        return {"sum": a + b}

    result = client.call("math.add", {"a": 10, "b": 5})
    print(result)  # {"sum": 15}
    ```
=== "TypeScript"
    ```typescript
    import { Type } from "@sinclair/typebox";
    import { APCore, AllowAllAuthorizer, InMemoryAuditSink } from "apcore-js";

    const client = APCore.inMemory({ authorizer: new AllowAllAuthorizer(), auditSink: new InMemoryAuditSink() });

    const addition = client.module({
        id: "math.add",
        description: "Add two numbers",
        inputSchema: Type.Object({ a: Type.Number(), b: Type.Number() }),
        outputSchema: Type.Object({ sum: Type.Number() }),
        execute: (inputs) => ({ sum: (inputs.a as number) + (inputs.b as number) }),
    });

    await addition.registration;
    const result = await client.call("math.add", { a: 10, b: 5 });
    console.log(result); // { sum: 15 }
    ```
=== "Rust"
    ```rust
    use apcore::context::Context;
    use apcore::errors::ModuleError;
    use apcore::module::Module;
    use apcore::{APCore, AllowAllAuthorizer, GovernedClientOptions, GovernedConfig, InMemoryAuditSink};
    use std::sync::Arc;
    use async_trait::async_trait;
    use serde_json::{json, Value};

    struct AddModule;

    #[async_trait]
    impl Module for AddModule {
        fn description(&self) -> &str { "Add two numbers" }
        fn input_schema(&self) -> Value {
            json!({"type": "object", "properties": {"a": {"type": "integer"}, "b": {"type": "integer"}}})
        }
        fn output_schema(&self) -> Value {
            json!({"type": "object", "properties": {"sum": {"type": "integer"}}})
        }
        async fn execute(&self, inputs: Value, _ctx: &Context<Value>) -> Result<Value, ModuleError> {
            let a = inputs["a"].as_i64().unwrap_or(0);
            let b = inputs["b"].as_i64().unwrap_or(0);
            Ok(json!({"sum": a + b}))
        }
    }

    #[tokio::main]
    async fn main() -> Result<(), ModuleError> {
        let mut governance = GovernedConfig::default();
        governance.authorizer = Some(Arc::new(AllowAllAuthorizer));
        governance.audit_sink = Some(Arc::new(InMemoryAuditSink::default()));
        let client = APCore::in_memory_governed(GovernedClientOptions {
            governed_config: governance,
            ..Default::default()
        });
        client.register("math.add", Box::new(AddModule))?;
        let result = client.call("math.add", json!({"a": 10, "b": 5}), None, None).await?;
        println!("{result}"); // {"sum":15}
        Ok(())
    }
    ```

### Production Setup

Assemble a production host through Kit when the application needs file-backed configuration, discovery, system modules, or event delivery. See the [Kit getting-started guide](https://github.com/apstack/apcore-kit/blob/main/docs/getting-started.md) and [Kit configuration](https://github.com/apstack/apcore-kit/blob/main/docs/spec/config.md). Provide an application authorizer and a durable audit sink.

## Dependencies

- **Registry** — Module registration and lookup.
- **Executor** — Governed authorization, validation, approval, and dispatch.
- **Host services** — Kit supplies file-backed configuration, discovery, event delivery, and system modules.

## Testing Strategy

- **Zero-config tests** verify that `APCore()` creates a working Registry and Executor.
- **Registration tests** verify that `client.module()` / `register()` make modules callable, and that a supplied Executor's Registry is the one the client writes to.
- **Execution tests** verify that `call()`, `call_async()`, `stream()` and `validate()` delegate to the Executor.

<span id="execution"></span>

## Contract: APCore.call

### Inputs
- `module_id` (str/string/&str, required) — target module ID; validated against `MODULE_ID_PATTERN` and the length limit before the pipeline starts
- `inputs` (dict/object/Value, optional) — validated against the module's `input_schema`; absent is treated as `{}`
- `context` (Context, optional) — execution context; created fresh when absent
- `version_hint` (str/string/&str, optional) — preferred version constraint. Python resolves it in module lookup; TypeScript and Rust accept it and resolve the latest registered version

### Errors
- `InvalidInputError(code=INVALID_MODULE_ID)` — `module_id` is empty, malformed or over-length
- `ModuleNotFoundError(code=MODULE_NOT_FOUND)` — no module registered under `module_id`
- `SchemaValidationError(code=SCHEMA_VALIDATION_ERROR)` — `inputs` fails the module's `input_schema`
- Pipeline errors (`ACL_DENIED`, `APPROVAL_*`, `CALL_DEPTH_EXCEEDED`, `MODULE_TIMEOUT`, …) and errors raised by the module propagate as their typed error — see [Contract: Executor.call](./core-executor.md#contract-executorcall)

### Returns
- On success: `dict`/`Record<string, unknown>`/`serde_json::Value` — the module's validated output

### Properties
- async: synchronous in Python (`call_async` is the coroutine form); async in TypeScript and Rust
- thread_safe: true
- pure: false (governed dispatch, audit, and outcome observation)
- idempotent: false (module `execute` is not guaranteed idempotent)

## Contract: APCore.call_async

### Inputs
- Identical to `APCore.call`.

### Errors
- Identical to `APCore.call`; this surface adds none of its own.

### Returns
- On success: the module's validated output, identical to `APCore.call`.

### Properties
- async: true
- thread_safe: true
- pure: false
- idempotent: false

Python `call_async()` is a coroutine distinct from the blocking `call()`. TypeScript `callAsync()` is an alias of `call()`. Rust has no `call_async` because `APCore::call` is already `async`. Implementations **MUST NOT** give `call_async` behaviour that differs from `call` beyond the calling convention.

<span id="event-system"></span>

## Contract: APCore.stream

### Inputs
- `module_id` (str/string/&str, required) — validated as for `call()`
- `inputs` (dict/object/Value, optional) — `None`/`null` is treated as `{}`
- `context` (Context, optional) — created when absent
- `version_hint` (str/string/&str, optional)

### Errors
- `InvalidInputError(code=INVALID_MODULE_ID)`, `ModuleNotFoundError`, `SchemaValidationError` — as for `call()`, raised before the first chunk
- `ExecutionCancelledError` — propagated if the context's cancel token fires mid-stream
- Errors raised by the module's `stream()` run the `on_error` chain; a recovery value is yielded as the last chunk (a `RetrySignal` is not honoured mid-stream)
- Output validation of the accumulated result runs after the last chunk. Chunks already delivered cannot be recalled, so a failure there is logged and published as `apcore.stream.post_validation_failed` instead of being raised (cancellation is still raised). See [Streaming](./streaming.md).

### Returns
- On success: an async iterator (Python async generator, TypeScript `AsyncGenerator`, Rust `Stream`) yielding output chunks. A module without `stream()` yields its `execute()` output as a single chunk.

### Properties
- async: true
- thread_safe: true
- pure: false
- idempotent: false

## Contract: APCore.stream_with_completion

### Inputs

The inputs are the same as for [APCore.stream](#contract-apcorestream).

### Returns

- Python and TypeScript return a `StreamExecution` containing the chunks and their completion handle. Rust returns `(StreamChunks, StreamCompletionHandle)`.
- The completion reports the outcome of that invocation, including failures discovered after the last chunk. Drain or close the chunks before awaiting completion. See [Streaming](./streaming.md) for the result fields and error behavior.

### Properties

- Handle creation is synchronous. Chunk iteration and completion are asynchronous.
- Each handle represents one invocation.

## Contract: APCore.validate

In Python, `await client.validate_async(...)` runs the same preflight on the calling event loop, including asynchronous `preview()` hooks that use resources bound to that loop.

### Inputs
- `module_id` (str/string/&str, required)
- `inputs` (dict/object/Value, optional) — `None`/`null` is treated as `{}`
- `context` (Context, optional) — used for call-chain and ACL checks; created when absent
- `version_hint` (Python, optional keyword) — resolved by the same lookup as `call()`. Pass the same hint to preflight and execution to check the intended module's schema and approval requirements. An unmatched hint is a failed `module_lookup` check.

### Errors
- None. Every failure — an empty or malformed `module_id` included — is reported in the returned `PreflightResult`. (`call()` raises `INVALID_MODULE_ID` for the same input; `validate()` reports it.) Rust returns `Result<PreflightResult, ModuleError>`, whose `Err` arm is not used for check failures.

### Returns
- `PreflightResult` with:
  - `valid: bool` — `true` only when every check passed
  - `checks: list[PreflightCheckResult]` — one entry per check that ran. `module_id` comes first. Pure pipeline steps contribute checks such as `context`, `call_chain`, `module_lookup`, `acl`, and `schema` (Steps 1–4 and 7 in the standard strategy). `module_preflight` and `module_preview` are appended when the module provides those hooks and ACL permits disclosure ([§12.8.5.1](../spec/protocol-spec.md#12851-module-level-preflight-check-7)).
  - `requires_approval: bool` — the governance-effective approval requirement the Step 7 gate would enforce; reported, never enforced (no `ApprovalHandler` is invoked)
  - `errors` — the failed checks' `error` values

### Properties
- async: Python `validate()` is synchronous and `validate_async()` is asynchronous. TypeScript and Rust `validate()` are asynchronous.
- thread_safe: true
- pure: false (runs module-authored `preflight()` / `preview()` hooks)
- idempotent: true (no state mutation)

<span id="module-control"></span>

## Contract: APCore.__init__

Pass the typed assembly options to configure a registry, authorizer, approval handler, audit sink, execution policy, and typed hooks. An existing governed Executor carries its own registry and governance configuration. Combine it only with assembly options permitted by the SDK.

The constructor returns a client ready to register and invoke modules.

## Contract: APCore.module

### Inputs
- `id` (str/string, optional in Python) — module ID; derived from the function when absent
- `description`, `documentation`, `annotations`, `tags`, `version` (default `"1.0.0"`), `metadata`, `display`, `examples` — descriptor fields
- `resources` (Python, keyword-only, optional) takes a mapping. Set `resources["timeout"]` to specify the module's execution budget in milliseconds.
- TypeScript additionally requires `inputSchema`, `outputSchema` (TypeBox) and `execute`; Rust takes explicit schemas and a handler closure

### Errors
- `InvalidInputError(code=INVALID_MODULE_ID)` — `id` is malformed, over-length or uses a reserved first segment
- `DUPLICATE_MODULE_ID` — `id` is already registered (`InvalidInputError` in Python, `DuplicateModuleIdError` in TypeScript, `ErrorCode::DuplicateModuleId` in Rust)

### Returns
- Python returns the decorated function, unchanged. TypeScript returns the `FunctionModule` synchronously. Await its `registration` promise to observe asynchronous validation and registration failures before calling the module. Validation errors raised synchronously still propagate from `module()`. Rust returns `Result<&mut Self, ModuleError>`.

### Properties
- async: false
- thread_safe: true
- pure: false (registers a module)
- idempotent: false (a second registration under the same ID fails)

## Contract: APCore.register

### Inputs
- `module_id` (str/string/&str, required) — must match `MODULE_ID_PATTERN`, be at most 192 characters, and not use a reserved first segment
- `module` (Module instance, required)

### Errors
- `InvalidInputError(code=INVALID_MODULE_ID)` — malformed, over-length or reserved `module_id`
- `DUPLICATE_MODULE_ID` — `module_id` is already registered (error class as for `APCore.module`)
- An exception raised by the module's `on_load()` propagates after the partial registration is rolled back

### Returns
- Python: `None`. TypeScript: `Promise<void>` that settles after an async `onLoad` has run (synchronous validation errors are still thrown synchronously). Rust: `Result<(), ModuleError>`.

Python and Rust offer `register_async` and `register_many_async` for asynchronous lifecycle hooks. Registration waits for the selected load hook before it makes the module visible. [Lifecycle hook interfaces](./module-interface.md#drain-and-recovery-hooks)

### Properties
- async: false in Python and Rust; TypeScript returns a promise (see Returns)
- thread_safe: true
- pure: false (mutates the registry, fires `register` callbacks)
- idempotent: false

<span id="module-lifecycle"></span>

## Contract: APCore.register_many

### Inputs

- `entries` is an iterable of `(module_id, module)` pairs accepted by [APCore.register](#contract-apcoreregister).

### Errors

- Reports the first registration error. Earlier registrations stay available and subsequent entries are skipped.

### Returns

- `None` in Python, `Promise<void>` in TypeScript, and `Result<(), ModuleError>` in Rust. Each registration completes before the next begins.

## Contract: APCore.unregister_many

### Inputs

- `module_ids` is an iterable of registered IDs in removal order.
- Python accepts the keyword argument `timeout_ms=5000` and TypeScript accepts an optional second argument `timeoutMs` with the same default. The deadline applies per ID. Rust uses a fixed 5,000 ms deadline per ID.

### Returns

- An awaited list of booleans in input order, wrapped in `Result` in Rust. `true` means the registration drained and was unloaded. `false` means the ID was absent or its removal exceeded the drain deadline.

## Contract: APCore.shutdown

### Inputs

- TypeScript accepts `timeoutMs`, defaulting to 5,000. It sets the Registry drain deadline and the event delivery wait. Python and Rust take no argument and use SDK defaults.

### Side Effects

- Closes Registry admission, stops watchers, waits for active executions up to the drain deadline, unloads registrations, and closes client-owned event delivery. Shutdown also closes an injected Registry, so coordinate any other users of that Registry first.

### Returns

- Await the Python coroutine to get `None`, the TypeScript promise to get `void`, or the Rust future to get `Result<(), ModuleError>`. Repeated successful shutdown calls have no further effect.

## Contract: APCore.start_shutdown and APCore.start_unregister_many

Call these methods when the host needs to observe progress or set separate budgets for waiting and cleanup. Python accepts options as a keyword argument. TypeScript uses camelCase. Rust accepts `Option<ShutdownOptions>` or `Option<UnregisterOptions>`. Start from an active asyncio loop in Python or a Tokio runtime in Rust. The Rust SDK runs the lifecycle timers on its own background runtime.

| Option | Applies to | Effect |
|---|---|---|
| `drain_timeout_ms` | Shutdown and batch | Per-registration threshold, default 5,000 ms. The report records any timeout. |
| `on_drain_timeout` | Shutdown and batch | `continue_waiting` (default) waits for leases to end after the threshold. `cancel_then_force` signals the retiring generation's active calls, then unloads once the cancellation grace expires or the leases end. |
| `cancel_grace_ms` | Shutdown and batch | Grace for cooperative cancellation after the drain deadline, default 1,000 ms. This option applies only to `cancel_then_force`. |
| `operation_timeout_ms` | Batch | Optional budget for dispatching the batch. At expiry, unstarted entries become `not_started`. Work already started stays tracked. |
| `event_flush_timeout_ms` | Shutdown | Budget for the client-owned event delivery stage, default 5,000 ms. Zero seals the emitter and immediately checks for outstanding work. |

The operation handle provides `snapshot()` and async `wait(wait_timeout_ms)` in SDK-native naming. Omit the wait timeout for a terminal report or pass zero for an immediate snapshot. Python accepts the timeout as a keyword argument, and Rust takes `Option<u32>`. An expired wait returns a snapshot. A host can cancel the Python wait task, drop the Rust wait future, or pass an `AbortSignal` as the second argument to TypeScript's `wait()`. The operation keeps running and can be joined again.

Clients sharing a Registry get the same shutdown operation ID and the same module cleanup outcomes. Each client reports an event flush status of `pending`, `completed`, `timeout`, or `not_applicable` when events are disabled. The first start sets the cleanup policy. Later starts join it and conflicting explicit options raise `GENERAL_INVALID_INPUT`.

The report status is `pending`, `completed`, or `failed`. A batch has one row per input. If its dispatch deadline leaves entries unstarted, its final status is `failed` with `stop_reason: operation_deadline`. A forced removal records any leases still active at unload and whether they are still settling. The coordinator waits for an active drain hook before unloading.

Use `snapshot()` inside a lifecycle callback to inspect its operation, and await the handle from the host outside that callback. In the default TypeScript entry, the reentry guard covers the synchronous part of a callback. After the callback yields, awaiting its own operation can leave both the callback and the operation waiting indefinitely. In Node, the full assembly or `createNodeLifecyclePlugin()` extends the guard across async callbacks.

=== "Python"

    ```python
    import asyncio

    from apcore import APCore, ShutdownOptions

    async def main() -> None:
        client = APCore()
        shutdown = client.start_shutdown(options=ShutdownOptions(drain_timeout_ms=1000))
        print(shutdown.snapshot().status)
        print((await shutdown.wait()).status)

    asyncio.run(main())
    ```

=== "TypeScript"

    ```typescript
    import { APCore } from "apcore-js";

    const client = new APCore();
    const shutdown = client.startShutdown({ drainTimeoutMs: 1000 });
    console.log(shutdown.snapshot().status);
    console.log((await shutdown.wait()).status);
    ```

=== "Rust"

    ```rust
    use apcore::{APCore, ModuleError, ShutdownOptions};

    #[tokio::main]
    async fn main() -> Result<(), ModuleError> {
        let client = APCore::new();
        let shutdown = client.start_shutdown(Some(ShutdownOptions {
            drain_timeout_ms: Some(1000),
            ..ShutdownOptions::default()
        }))?;
        println!("{:?}", shutdown.snapshot().status);
        println!("{:?}", shutdown.wait(None).await?.status);
        Ok(())
    }
    ```

## Contract: APCore.list_modules

### Inputs
- `tags` (list of strings, optional) — only modules carrying **all** listed tags
- `prefix` (string, optional) — only IDs starting with this prefix

### Errors
- None

### Returns
- Alphabetically sorted list of matching module IDs.

### Properties
- async: false
- thread_safe: true
- pure: true
- idempotent: true

## Contract: APCore.describe

### Inputs
- `module_id` (str/string/&str, required)

### Errors
- `ModuleNotFoundError(code=MODULE_NOT_FOUND)` — no module registered under `module_id`

### Returns
- A Markdown description: the module's own `describe()` output when it defines one, otherwise generated from its descriptor.

### Properties
- async: false
- thread_safe: true
- pure: true
- idempotent: true

<span id="middleware"></span><span id="contract-apcoreremove"></span>

## Extending governed execution

The 0.35 client assembles declared normalizers, admission guards, resource factories, units of work, and outcome observers through typed options. See [Governed extension points](./middleware-system.md) and the [migration ledger](../spec/0.35-migration-ledger.md) for middleware migration.
