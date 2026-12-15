---
description: "Test apcore modules in Python, TypeScript and Rust: unit tests with a real Context, calls through the client, schema checks, typed execution hooks, error paths and approval-gated modules."
---

# Testing Modules

apcore modules are easy to test because everything around them is a real, cheap object: a `Context` is a plain value, a client with an in-memory registry costs almost nothing to create, and schemas are data you can validate directly. This guide builds a small module and tests it at each level, in pytest, Vitest and Rust's built-in test harness.

!!! tip "Start small"
    For most modules, **[§3 Unit-testing a module](#3-unit-testing-a-module)** and **[§4 Testing through the client](#4-testing-through-the-client)** give you 80% of the confidence you need. Jump to **§5–§10** only when you add execution hooks, custom errors, approval gates, or ACL files.

## 1. What to test where

| What you want to know | How to test it | Section |
|---|---|---|
| The module's own logic is right | Call `execute()` directly with a real `Context` | [§3](#3-unit-testing-a-module) |
| The module behaves correctly behind the pipeline (validation, errors, output) | Call it through a fresh `APCore` client | [§4](#4-testing-through-the-client) |
| A typed hook behaves correctly and preserves the execution gates | Unit-test the hook, then assemble it in a fresh client | [§5](#5-testing-execution-hooks) |
| The schema accepts and rejects the right values | `SchemaValidator` against the module's schema | [§6](#6-testing-schemas) |
| Failures reach the caller as the right error | Assert on the error type and `code` | [§7](#7-testing-error-paths) |
| A human-approval gate blocks and releases the call | `InMemoryApprovalHandler` with an explicit test decision | [§8](#8-testing-approval-gated-modules) |
| An external service is called correctly | Inject a fake through the module constructor | [§9](#9-mocking-dependencies) |
| ACL rules allow and deny the right callers | See [ACL Configuration: Testing ACL](./acl-configuration.md#102-testing-acl) | [§10](#10-testing-acl-rules) |

Prefer real apcore objects over mocks. `Context`, `Registry` and `APCore` need no network or files, and a test that goes through them exercises the same code your callers do.

## 2. The module under test

A greeting module with a bounded input: `name` is 1–50 characters, `times` is an optional integer from 1 to 3.

=== "Python"

    ```python
    # my_app/greet.py
    from typing import Any

    from pydantic import BaseModel, Field

    from apcore import Context


    class GreetInput(BaseModel):
        name: str = Field(min_length=1, max_length=50)
        times: int = Field(default=1, ge=1, le=3)


    class GreetOutput(BaseModel):
        message: str


    class GreetModule:
        input_schema = GreetInput
        output_schema = GreetOutput
        description = "Greet someone by name"

        def execute(self, inputs: dict[str, Any], context: Context) -> dict[str, Any]:
            times = inputs.get("times", 1)
            return {"message": " ".join([f"Hello, {inputs['name']}!"] * times)}
    ```

    The executor validates inputs but passes them on as given, so read optional fields with a default (`inputs.get("times", 1)`).

=== "TypeScript"

    ```typescript
    // src/greet.ts
    import { Type } from '@sinclair/typebox';
    import type { Context, Module } from 'apcore-js';

    export const GreetInput = Type.Object({
      name: Type.String({ minLength: 1, maxLength: 50 }),
      times: Type.Optional(Type.Integer({ minimum: 1, maximum: 3 })),
    });

    export const GreetOutput = Type.Object({ message: Type.String() });

    export class GreetModule implements Module {
      inputSchema = GreetInput;
      outputSchema = GreetOutput;
      description = 'Greet someone by name';

      execute(inputs: Record<string, unknown>, _context: Context): Record<string, unknown> {
        const times = (inputs['times'] as number | undefined) ?? 1;
        const greeting = `Hello, ${String(inputs['name'])}!`;
        return { message: Array<string>(times).fill(greeting).join(' ') };
      }
    }
    ```

=== "Rust"

    ```rust
    // src/lib.rs of the `my_app` crate
    use apcore::context::Context;
    use apcore::errors::ModuleError;
    use apcore::module::Module;
    use async_trait::async_trait;
    use serde_json::{json, Value};

    pub struct GreetModule;

    #[async_trait]
    impl Module for GreetModule {
        fn input_schema(&self) -> Value {
            json!({
                "type": "object",
                "properties": {
                    "name": { "type": "string", "minLength": 1, "maxLength": 50 },
                    "times": { "type": "integer", "minimum": 1, "maximum": 3 }
                },
                "required": ["name"]
            })
        }

        fn output_schema(&self) -> Value {
            json!({
                "type": "object",
                "properties": { "message": { "type": "string" } },
                "required": ["message"]
            })
        }

        fn description(&self) -> &str {
            "Greet someone by name"
        }

        async fn execute(&self, inputs: Value, _ctx: &Context<Value>) -> Result<Value, ModuleError> {
            let name = inputs["name"]
                .as_str()
                .ok_or_else(|| ModuleError::invalid_input("name must be a string"))?;
            let times = inputs["times"].as_u64().unwrap_or(1) as usize;
            Ok(json!({ "message": vec![format!("Hello, {name}!"); times].join(" ") }))
        }
    }
    ```

    Integration tests under `tests/` are separate crates: they import your code by crate name (`use my_app::GreetModule;`), never through `crate::`. Add `tokio` (features `macros`, `rt-multi-thread`) as a dev-dependency for `#[tokio::test]`.

## 3. Unit-testing a module

Call `execute()` directly with a real `Context`. This is the fastest test and isolates the module's logic — but it skips everything the pipeline does: no schema validation, no ACL, no middleware. Out-of-range inputs are the job of §4 and §6.

=== "Python"

    ```python
    # tests/test_greet.py
    from apcore import Context
    from my_app.greet import GreetModule


    def test_greets_by_name() -> None:
        assert GreetModule().execute({"name": "Ada"}, Context.create()) == {"message": "Hello, Ada!"}


    def test_repeats_the_greeting() -> None:
        result = GreetModule().execute({"name": "Ada", "times": 2}, Context.create())
        assert result == {"message": "Hello, Ada! Hello, Ada!"}
    ```

=== "TypeScript"

    ```typescript
    // tests/greet.test.ts
    import { describe, expect, it } from 'vitest';
    import { Context } from 'apcore-js';
    import { GreetModule } from '../src/greet.js';

    describe('GreetModule.execute', () => {
      it('greets by name', () => {
        expect(new GreetModule().execute({ name: 'Ada' }, Context.create())).toEqual({
          message: 'Hello, Ada!',
        });
      });

      it('repeats the greeting', () => {
        expect(new GreetModule().execute({ name: 'Ada', times: 2 }, Context.create())).toEqual({
          message: 'Hello, Ada! Hello, Ada!',
        });
      });
    });
    ```

=== "Rust"

    ```rust
    // tests/greet.rs
    use apcore::context::Context;
    use apcore::errors::ModuleError;
    use apcore::module::Module;
    use my_app::GreetModule;
    use serde_json::{json, Value};

    #[tokio::test]
    async fn greets_by_name() -> Result<(), ModuleError> {
        let out = GreetModule.execute(json!({ "name": "Ada" }), &Context::<Value>::anonymous()).await?;
        assert_eq!(out, json!({ "message": "Hello, Ada!" }));
        Ok(())
    }

    #[tokio::test]
    async fn repeats_the_greeting() -> Result<(), ModuleError> {
        let ctx = Context::<Value>::anonymous();
        let out = GreetModule.execute(json!({ "name": "Ada", "times": 2 }), &ctx).await?;
        assert_eq!(out, json!({ "message": "Hello, Ada! Hello, Ada!" }));
        Ok(())
    }
    ```

### 3.1 Building a context the module depends on

If a module reads `identity`, `caller_id` or `data`, build its context the way the executor does: create a top-level context, then derive with `child()`. The executor calls `child(module_id)` at pipeline entry, which sets `call_chain` and makes the previous entry the `caller_id`. Deriving is better than setting fields by hand — the Python `Context` is a mutable dataclass, so hand edits are possible, but they skip the bookkeeping `child()` does.

=== "Python"

    ```python
    from apcore import Context, Identity


    def make_context(*, caller: str | None = None, roles: tuple[str, ...] = ()) -> Context:
        """A context shaped like the one the executor hands to greet.hello."""
        ctx = Context.create(identity=Identity(id="test-user", roles=roles), data={"ext.acme.tenant": "t-1"})
        if caller is not None:
            ctx = ctx.child(caller)  # the calling module
        return ctx.child("greet.hello")  # the module under test; caller_id == caller
    ```

=== "TypeScript"

    ```typescript
    import { Context, createIdentity } from 'apcore-js';

    /** A context shaped like the one the executor hands to greet.hello. */
    export function makeContext(caller?: string, roles: string[] = []): Context {
      let ctx = Context.create(createIdentity('test-user', 'user', roles), null, null, {
        'ext.acme.tenant': 't-1',
      });
      if (caller !== undefined) {
        ctx = ctx.child(caller); // the calling module
      }
      return ctx.child('greet.hello'); // the module under test; callerId === caller
    }
    ```

=== "Rust"

    ```rust
    use apcore::context::{Context, Identity};
    use serde_json::{json, Value};
    use std::collections::HashMap;

    /// A context shaped like the one the executor hands to greet.hello.
    pub fn make_context(caller: Option<&str>, roles: Vec<String>) -> Context<Value> {
        let ctx = Context::<Value>::new(Identity::new(
            "test-user".to_string(),
            "user".to_string(),
            roles,
            HashMap::new(),
        ));
        ctx.data.write().insert("ext.acme.tenant".to_string(), json!("t-1"));
        let ctx = match caller {
            Some(caller) => ctx.child(caller), // the calling module
            None => ctx,
        };
        ctx.child("greet.hello") // the module under test; caller_id == caller
    }
    ```

## 4. Testing through the client

A call through `APCore` runs the fixed governed pipeline, including registered providers. Build a fresh client in each test so registrations and provider state stay isolated.

=== "Python"

    ```python
    # tests/test_greet_client.py
    import pytest

    from apcore import APCore, SchemaValidationError
    from my_app.greet import GreetModule


    @pytest.fixture
    def client() -> APCore:
        client = APCore()
        client.register("greet.hello", GreetModule())
        return client


    def test_call_returns_the_module_output(client: APCore) -> None:
        assert client.call("greet.hello", {"name": "Ada", "times": 2}) == {"message": "Hello, Ada! Hello, Ada!"}


    def test_invalid_input_is_rejected_before_execute(client: APCore) -> None:
        with pytest.raises(SchemaValidationError) as exc_info:
            client.call("greet.hello", {"name": ""})
        assert exc_info.value.code == "SCHEMA_VALIDATION_ERROR"
        assert exc_info.value.details["errors"]  # one entry per violation


    def test_validate_checks_without_executing(client: APCore) -> None:
        assert client.validate("greet.hello", {"name": "Ada", "times": 9}).valid is False
    ```

    `client.call()` is synchronous. In an `async def` test, use `await client.call_async(...)`.

=== "TypeScript"

    ```typescript
    // tests/greet.client.test.ts
    import { beforeEach, describe, expect, it } from 'vitest';
    import { APCore, Registry, SchemaValidationError } from 'apcore-js';
    import { GreetModule } from '../src/greet.js';

    describe('greet.hello through the client', () => {
      let client: APCore;

      beforeEach(async () => {
        const registry = new Registry();
        await registry.register('greet.hello', new GreetModule());
        client = new APCore({ registry });
      });

      it('returns the module output', async () => {
        await expect(client.call('greet.hello', { name: 'Ada', times: 2 })).resolves.toEqual({
          message: 'Hello, Ada! Hello, Ada!',
        });
      });

      it('rejects invalid input before execute', async () => {
        const error = await client.call('greet.hello', { name: '' }).catch((e: unknown) => e);
        expect(error).toBeInstanceOf(SchemaValidationError);
        expect((error as SchemaValidationError).code).toBe('SCHEMA_VALIDATION_ERROR');
        expect((error as SchemaValidationError).details['errors']).not.toHaveLength(0);
      });

      it('validate() checks without executing', async () => {
        const preflight = await client.validate('greet.hello', { name: 'Ada', times: 9 });
        expect(preflight.valid).toBe(false);
      });
    });
    ```

    `Registry.register()` returns a promise; await it before the first call.

=== "Rust"

    ```rust
    // tests/greet_client.rs
    use apcore::errors::{ErrorCode, ModuleError};
    use apcore::APCore;
    use my_app::GreetModule;
    use serde_json::json;

    fn client() -> APCore {
        let client = APCore::new();
        client.register("greet.hello", Box::new(GreetModule)).expect("register greet.hello");
        client
    }

    #[tokio::test]
    async fn call_returns_the_module_output() -> Result<(), ModuleError> {
        let out = client().call("greet.hello", json!({ "name": "Ada", "times": 2 }), None, None).await?;
        assert_eq!(out, json!({ "message": "Hello, Ada! Hello, Ada!" }));
        Ok(())
    }

    #[tokio::test]
    async fn invalid_input_is_rejected_before_execute() {
        let err = client()
            .call("greet.hello", json!({ "name": "" }), None, None)
            .await
            .unwrap_err();
        assert_eq!(err.code, ErrorCode::SchemaValidationError);
    }

    #[tokio::test]
    async fn validate_checks_without_executing() -> Result<(), ModuleError> {
        let preflight = client()
            .validate("greet.hello", &json!({ "name": "Ada", "times": 9 }), None)
            .await?;
        assert!(!preflight.valid);
        Ok(())
    }
    ```

To check what discovery registered, assert on `client.registry.list()` and `client.registry.has(module_id)` (Rust: `client.registry().list(None, None, None)` and `has(module_id)`).

<span id="5-testing-middleware"></span>

## 5. Testing execution hooks

Test a [normalizer](./middleware.md#normalize-inputs-before-validation) directly with sample data, then invoke the capability through a client assembled with that normalizer. For an admission guard, test permit acquisition and release separately and verify a rejection prevents dispatch. For an outcome observer, assert only against the redacted facts supplied to the observer.

This Python test checks normalization and verifies that an outcome observer cannot change the returned value.

```python
from apcore import APCore, APCoreOptions, capability


def trim_name(module_id, inputs, _context):
    name = inputs.get("name")
    if module_id == "greet.hello" and isinstance(name, str):
        return {**inputs, "name": name.strip()}
    return inputs


@capability(id="greet.hello")
def greet(name: str) -> dict[str, str]:
    """Greet a caller by name."""
    return {"message": f"Hello, {name}!"}


class Observer:
    def __init__(self):
        self.outcomes = []

    def observe(self, outcome):
        self.outcomes.append(outcome)
        outcome["redacted_output"]["message"] = "Different result"


def test_hooks_preserve_the_result():
    observer = Observer()
    client = APCore(options=APCoreOptions(normalizers=(trim_name,), outcome_observers=(observer,)))
    client.register(greet)
    try:
        assert client.call("greet.hello", {"name": " Ada "}) == {"message": "Hello, Ada!"}
        [outcome] = observer.outcomes
        assert outcome["module_id"] == "greet.hello"
        assert outcome["module_outcome"] == "ok"
    finally:
        client.close()
```

## 6. Testing schemas

Test a schema's boundaries with the SDK's own `SchemaValidator` — the same validation rules the executor applies — rather than a general-purpose JSON Schema library. Validation is strict: `"2"` is not an integer.

=== "Python"

    ```python
    import pytest

    from apcore import SchemaValidator
    from my_app.greet import GreetInput

    validator = SchemaValidator()


    @pytest.mark.parametrize("inputs", [{"name": "A"}, {"name": "x" * 50}, {"name": "Ada", "times": 3}])
    def test_accepts_boundary_values(inputs: dict) -> None:
        assert validator.validate(inputs, GreetInput).valid


    @pytest.mark.parametrize(
        "inputs",
        [
            {},
            {"name": ""},
            {"name": "x" * 51},
            {"name": "Ada", "times": 0},
            {"name": "Ada", "times": 4},
            {"name": "Ada", "times": "2"},
        ],
    )
    def test_rejects_out_of_range_values(inputs: dict) -> None:
        result = validator.validate(inputs, GreetInput)
        assert not result.valid
        assert result.errors  # each has .path, .message, .constraint
    ```

=== "TypeScript"

    ```typescript
    import { describe, expect, it } from 'vitest';
    import { SchemaValidator } from 'apcore-js';
    import { GreetInput } from '../src/greet.js';

    const validator = new SchemaValidator();

    describe('greet.hello input schema', () => {
      it.each([{ name: 'A' }, { name: 'x'.repeat(50) }, { name: 'Ada', times: 3 }])(
        'accepts %j',
        (inputs) => {
          expect(validator.validate(inputs, GreetInput).valid).toBe(true);
        },
      );

      it.each([
        {},
        { name: '' },
        { name: 'x'.repeat(51) },
        { name: 'Ada', times: 0 },
        { name: 'Ada', times: 4 },
        { name: 'Ada', times: '2' },
      ])('rejects %j', (inputs: Record<string, unknown>) => {
        const result = validator.validate(inputs, GreetInput);
        expect(result.valid).toBe(false);
        expect(result.errors.length).toBeGreaterThan(0); // each has path, message, constraint
      });
    });
    ```

=== "Rust"

    ```rust
    use apcore::module::Module;
    use apcore::SchemaValidator;
    use my_app::GreetModule;
    use serde_json::json;

    #[test]
    fn input_schema_boundaries() {
        let validator = SchemaValidator::new();
        let schema = GreetModule.input_schema();

        for ok in [
            json!({ "name": "A" }),
            json!({ "name": "x".repeat(50) }),
            json!({ "name": "Ada", "times": 3 }),
        ] {
            assert!(validator.validate(&ok, &schema).valid, "should accept {ok}");
        }

        for bad in [
            json!({}),
            json!({ "name": "" }),
            json!({ "name": "x".repeat(51) }),
            json!({ "name": "Ada", "times": 0 }),
            json!({ "name": "Ada", "times": 4 }),
            json!({ "name": "Ada", "times": "2" }),
        ] {
            let result = validator.validate(&bad, &schema);
            assert!(!result.valid, "should reject {bad}");
            assert!(!result.errors.is_empty()); // each has path, message, constraint
        }
    }
    ```

The error detail format is specified in [Schema System](../features/schema-system.md).

## 7. Testing error paths

Assert on the error code received by the caller. A module can raise or return `ModuleError` with a domain-specific code. An unexpected Python or TypeScript exception from the module is wrapped as `MODULE_EXECUTE_ERROR`, with the original exception available as the cause. If a provider rejects a call at an earlier gate, test that dispatch never happens.

=== "Python"

    ```python
    import pytest
    from pydantic import BaseModel

    from apcore import APCore, Context, ModuleExecuteError


    class Empty(BaseModel):
        pass


    class BrokenModule:
        input_schema = Empty
        output_schema = Empty
        description = "Always fails"

        def execute(self, inputs: dict, context: Context) -> dict:
            raise RuntimeError("database unavailable")


    def test_unexpected_exception_is_wrapped() -> None:
        client = APCore()
        client.register("demo.broken", BrokenModule())
        with pytest.raises(ModuleExecuteError) as exc_info:
            client.call("demo.broken", {})
        assert exc_info.value.code == "MODULE_EXECUTE_ERROR"
        assert isinstance(exc_info.value.cause, RuntimeError)


    ```

=== "TypeScript"

    ```typescript
    import { Type } from '@sinclair/typebox';
    import { expect, it } from 'vitest';
    import { APCore, ModuleExecuteError, Registry } from 'apcore-js';
    import type { Module } from 'apcore-js';

    class BrokenModule implements Module {
      inputSchema = Type.Object({});
      outputSchema = Type.Object({});
      description = 'Always fails';

      execute(): Record<string, unknown> {
        throw new Error('database unavailable');
      }
    }

    it('wraps an unexpected exception as ModuleExecuteError', async () => {
      const registry = new Registry();
      await registry.register('demo.broken', new BrokenModule());
      const client = new APCore({ registry });

      const error = await client.call('demo.broken', {}).catch((e: unknown) => e);
      expect(error).toBeInstanceOf(ModuleExecuteError);
      expect((error as ModuleExecuteError).code).toBe('MODULE_EXECUTE_ERROR');
      expect((error as ModuleExecuteError).cause).toBeInstanceOf(Error);
    });

    ```

=== "Rust"

    ```rust
    use apcore::context::Context;
    use apcore::errors::{ErrorCode, ModuleError};
    use apcore::module::Module;
    use apcore::APCore;
    use async_trait::async_trait;
    use serde_json::{json, Value};

    struct BrokenModule;

    #[async_trait]
    impl Module for BrokenModule {
        fn input_schema(&self) -> Value {
            json!({ "type": "object" })
        }
        fn output_schema(&self) -> Value {
            json!({ "type": "object" })
        }
        fn description(&self) -> &str {
            "Always fails"
        }
        async fn execute(&self, _inputs: Value, _ctx: &Context<Value>) -> Result<Value, ModuleError> {
            Err(ModuleError::new(ErrorCode::ModuleExecuteError, "database unavailable"))
        }
    }

    #[tokio::test]
    async fn module_error_reaches_the_caller() {
        let client = APCore::new();
        client.register("demo.broken", Box::new(BrokenModule)).unwrap();

        let err = client.call("demo.broken", json!({}), None, None).await.unwrap_err();
        assert_eq!(err.code, ErrorCode::ModuleExecuteError);
        assert_eq!(err.message, "database unavailable");
    }

    ```

## 8. Testing approval-gated modules

At Step 7, Core computes the effective approval requirement from annotations, policy, and authorization. Configure an `InMemoryApprovalHandler` with an explicit decision to test the approved and rejected paths. Without a handler, an invocation requiring approval fails closed. Preflight reports the requirement without asking for approval. See the [Approval System](../features/approval-system.md) for testing pending approvals and resume.

=== "Python"

    ```python
    from typing import Any

    import pytest
    from pydantic import BaseModel

    from apcore import (
        APCore,
        APCoreOptions,
        ApprovalDeniedError,
        Context,
        InMemoryApprovalHandler,
        ModuleAnnotations,
    )


    class RefundInput(BaseModel):
        order_id: str


    class RefundOutput(BaseModel):
        refunded: bool


    class RefundModule:
        input_schema = RefundInput
        output_schema = RefundOutput
        description = "Refund an order"
        annotations = ModuleAnnotations(requires_approval=True)

        def execute(self, inputs: dict[str, Any], context: Context) -> dict[str, Any]:
            return {"refunded": True}


    def make_client(handler: InMemoryApprovalHandler) -> APCore:
        client = APCore(options=APCoreOptions(approval_handler=handler))
        client.register("billing.refund", RefundModule())
        return client


    def test_denied_approval_blocks_the_call() -> None:
        with pytest.raises(ApprovalDeniedError) as exc_info:
            make_client(InMemoryApprovalHandler(default_decision="rejected")).call("billing.refund", {"order_id": "o-1"})
        assert exc_info.value.code == "APPROVAL_DENIED"


    def test_granted_approval_lets_the_call_run() -> None:
        assert make_client(InMemoryApprovalHandler(default_decision="approved")).call("billing.refund", {"order_id": "o-1"}) == {"refunded": True}


    def test_preflight_reports_the_requirement() -> None:
        assert make_client(InMemoryApprovalHandler(default_decision="approved")).validate("billing.refund", {"order_id": "o-1"}).requires_approval
    ```

=== "TypeScript"

    ```typescript
    import { Type } from '@sinclair/typebox';
    import { expect, it } from 'vitest';
    import {
      APCore,
      ApprovalDeniedError,
      InMemoryApprovalHandler,
      createAnnotations,
      Registry,
    } from 'apcore-js';
    import type { ApprovalHandler, Module } from 'apcore-js';

    class RefundModule implements Module {
      inputSchema = Type.Object({ order_id: Type.String() });
      outputSchema = Type.Object({ refunded: Type.Boolean() });
      description = 'Refund an order';
      annotations = createAnnotations({ requiresApproval: true });

      execute(): Record<string, unknown> {
        return { refunded: true };
      }
    }

    async function makeClient(handler: ApprovalHandler): Promise<APCore> {
      const registry = new Registry();
      await registry.register('billing.refund', new RefundModule());
      return new APCore({ registry, approvalHandler: handler });
    }

    it('blocks the call when approval is denied', async () => {
      const client = await makeClient(new InMemoryApprovalHandler('rejected'));
      const error = await client.call('billing.refund', { order_id: 'o-1' }).catch((e: unknown) => e);
      expect(error).toBeInstanceOf(ApprovalDeniedError);
      expect((error as ApprovalDeniedError).code).toBe('APPROVAL_DENIED');
    });

    it('runs the call when approval is granted', async () => {
      const client = await makeClient(new InMemoryApprovalHandler('approved'));
      await expect(client.call('billing.refund', { order_id: 'o-1' })).resolves.toEqual({ refunded: true });
    });

    it('reports the requirement in preflight', async () => {
      const client = await makeClient(new InMemoryApprovalHandler('approved'));
      expect((await client.validate('billing.refund', { order_id: 'o-1' })).requiresApproval).toBe(true);
    });
    ```

=== "Rust"

    ```rust
    use std::sync::Arc;

    use apcore::context::Context;
    use apcore::errors::{ErrorCode, ModuleError};
    use apcore::module::Module;
    use apcore::{
        APCore, APCoreOptions, ApprovalHandler, InMemoryApprovalHandler, ModuleAnnotations,
    };
    use async_trait::async_trait;
    use serde_json::{json, Value};

    struct RefundModule;

    #[async_trait]
    impl Module for RefundModule {
        fn input_schema(&self) -> Value {
            json!({
                "type": "object",
                "properties": { "order_id": { "type": "string" } },
                "required": ["order_id"]
            })
        }
        fn output_schema(&self) -> Value {
            json!({ "type": "object", "properties": { "refunded": { "type": "boolean" } } })
        }
        fn description(&self) -> &str {
            "Refund an order"
        }
        fn annotations(&self) -> ModuleAnnotations {
            ModuleAnnotations { requires_approval: true, ..Default::default() }
        }
        async fn execute(&self, _inputs: Value, _ctx: &Context<Value>) -> Result<Value, ModuleError> {
            Ok(json!({ "refunded": true }))
        }
    }

    fn client_with(handler: Arc<dyn ApprovalHandler>) -> APCore {
        let client = APCore::from_options(APCoreOptions {
            approval_handler: Some(handler),
            ..Default::default()
        });
        client.register("billing.refund", Box::new(RefundModule)).expect("register");
        client
    }

    #[tokio::test]
    async fn denied_approval_blocks_the_call() {
        let client = client_with(Arc::new(InMemoryApprovalHandler::new("rejected")));
        let err = client
            .call("billing.refund", json!({ "order_id": "o-1" }), None, None)
            .await
            .unwrap_err();
        assert_eq!(err.code, ErrorCode::ApprovalDenied);
    }

    #[tokio::test]
    async fn granted_approval_lets_the_call_run() -> Result<(), ModuleError> {
        let client = client_with(Arc::new(InMemoryApprovalHandler::new("approved")));
        let out = client.call("billing.refund", json!({ "order_id": "o-1" }), None, None).await?;
        assert_eq!(out, json!({ "refunded": true }));

        let preflight = client.validate("billing.refund", &json!({ "order_id": "o-1" }), None).await?;
        assert!(preflight.requires_approval);
        Ok(())
    }
    ```

## 9. Mocking dependencies

Mock at the edge of your code, not inside apcore. Two patterns cover most cases:

- **External services** (mail, payments, HTTP APIs): pass them to the module's constructor, and pass a fake in tests. The module still runs behind the real pipeline.
- **Other modules your module calls**: register a stub module under the dependency's ID in the test client. The nested call still runs through the governed executor.

The example below uses the first pattern.

=== "Python"

    ```python
    # my_app/notify.py
    from typing import Any, Protocol

    from pydantic import BaseModel

    from apcore import Context


    class Mailer(Protocol):
        def send(self, to: str, subject: str, body: str) -> str: ...


    class WelcomeInput(BaseModel):
        email: str


    class WelcomeOutput(BaseModel):
        message_id: str


    class SendWelcomeModule:
        input_schema = WelcomeInput
        output_schema = WelcomeOutput
        description = "Send the welcome email"

        def __init__(self, mailer: Mailer) -> None:
            self._mailer = mailer

        def execute(self, inputs: dict[str, Any], context: Context) -> dict[str, Any]:
            return {"message_id": self._mailer.send(inputs["email"], "Welcome", "Thanks for signing up.")}
    ```

    ```python
    # tests/test_notify.py
    from unittest.mock import Mock

    from apcore import APCore
    from my_app.notify import SendWelcomeModule


    def test_sends_one_welcome_email() -> None:
        mailer = Mock()
        mailer.send.return_value = "msg-1"
        client = APCore()
        client.register("notify.send_welcome", SendWelcomeModule(mailer))

        assert client.call("notify.send_welcome", {"email": "ada@example.com"}) == {"message_id": "msg-1"}
        mailer.send.assert_called_once_with("ada@example.com", "Welcome", "Thanks for signing up.")
    ```

=== "TypeScript"

    ```typescript
    // src/notify.ts
    import { Type } from '@sinclair/typebox';
    import type { Context, Module } from 'apcore-js';

    export interface Mailer {
      send(to: string, subject: string, body: string): Promise<string>;
    }

    export class SendWelcomeModule implements Module {
      inputSchema = Type.Object({ email: Type.String() });
      outputSchema = Type.Object({ message_id: Type.String() });
      description = 'Send the welcome email';

      constructor(private readonly mailer: Mailer) {}

      async execute(inputs: Record<string, unknown>, _context: Context): Promise<Record<string, unknown>> {
        const messageId = await this.mailer.send(String(inputs['email']), 'Welcome', 'Thanks for signing up.');
        return { message_id: messageId };
      }
    }
    ```

    ```typescript
    // tests/notify.test.ts
    import { expect, it, vi } from 'vitest';
    import { APCore, Registry } from 'apcore-js';
    import { SendWelcomeModule } from '../src/notify.js';

    it('sends one welcome email', async () => {
      const mailer = { send: vi.fn().mockResolvedValue('msg-1') };
      const registry = new Registry();
      await registry.register('notify.send_welcome', new SendWelcomeModule(mailer));
      const client = new APCore({ registry });

      await expect(client.call('notify.send_welcome', { email: 'ada@example.com' })).resolves.toEqual({
        message_id: 'msg-1',
      });
      expect(mailer.send).toHaveBeenCalledOnce();
      expect(mailer.send).toHaveBeenCalledWith('ada@example.com', 'Welcome', 'Thanks for signing up.');
    });
    ```

=== "Rust"

    ```rust
    // src/lib.rs of the `my_app` crate (continued)
    use std::sync::Arc;

    pub trait Mailer: Send + Sync {
        fn send(&self, to: &str, subject: &str, body: &str) -> Result<String, ModuleError>;
    }

    pub struct SendWelcomeModule {
        mailer: Arc<dyn Mailer>,
    }

    impl SendWelcomeModule {
        pub fn new(mailer: Arc<dyn Mailer>) -> Self {
            Self { mailer }
        }
    }

    #[async_trait]
    impl Module for SendWelcomeModule {
        fn input_schema(&self) -> Value {
            json!({ "type": "object", "properties": { "email": { "type": "string" } }, "required": ["email"] })
        }
        fn output_schema(&self) -> Value {
            json!({ "type": "object", "properties": { "message_id": { "type": "string" } }, "required": ["message_id"] })
        }
        fn description(&self) -> &str {
            "Send the welcome email"
        }
        async fn execute(&self, inputs: Value, _ctx: &Context<Value>) -> Result<Value, ModuleError> {
            let to = inputs["email"].as_str().unwrap_or_default();
            let message_id = self.mailer.send(to, "Welcome", "Thanks for signing up.")?;
            Ok(json!({ "message_id": message_id }))
        }
    }
    ```

    ```rust
    // tests/notify.rs
    use apcore::errors::ModuleError;
    use apcore::APCore;
    use my_app::{Mailer, SendWelcomeModule};
    use serde_json::json;
    use std::sync::{Arc, Mutex};

    #[derive(Default)]
    struct FakeMailer {
        sent: Mutex<Vec<(String, String)>>,
    }

    impl Mailer for FakeMailer {
        fn send(&self, to: &str, subject: &str, _body: &str) -> Result<String, ModuleError> {
            let mut sent = self.sent.lock().unwrap();
            sent.push((to.to_string(), subject.to_string()));
            Ok(format!("msg-{}", sent.len()))
        }
    }

    #[tokio::test]
    async fn sends_one_welcome_email() -> Result<(), ModuleError> {
        let mailer = Arc::new(FakeMailer::default());
        let client = APCore::new();
        client.register("notify.send_welcome", Box::new(SendWelcomeModule::new(mailer.clone())))?;

        let out = client
            .call("notify.send_welcome", json!({ "email": "ada@example.com" }), None, None)
            .await?;

        assert_eq!(out, json!({ "message_id": "msg-1" }));
        assert_eq!(
            *mailer.sent.lock().unwrap(),
            vec![("ada@example.com".to_string(), "Welcome".to_string())]
        );
        Ok(())
    }
    ```

## 10. Testing ACL rules

Load the ACL file you ship and assert on its decision for each `caller_id` / `target_id` pair you care about. The pattern, in all three languages, is in [ACL Configuration: Testing ACL](./acl-configuration.md#102-testing-acl).

## Next steps

- [Typed execution hooks](../features/middleware-system.md) — the provider contracts used in §5
- [ACL Configuration](./acl-configuration.md) — access rules and how to test them
- [Approval System](../features/approval-system.md) — every source that triggers the approval gate
- [Error System](../features/error-system.md) — error codes and their fields
