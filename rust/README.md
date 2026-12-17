<div align="center">
  <img src="https://raw.githubusercontent.com/apstack/apcore/main/apcore-logo.svg" alt="apcore logo" width="200"/>
</div>

# apcore

![Rust](https://img.shields.io/badge/rust-1.86+-orange.svg)
![License](https://img.shields.io/badge/license-Apache%202.0-green.svg)
[![OpenSSF Best Practices](https://www.bestpractices.dev/projects/12294/badge)](https://www.bestpractices.dev/projects/12294)

> **Define once. Govern every call.**
>
> An embeddable, cross-language standard library for application capabilities that agents and code can call.

**MCP tells an agent what it *can* call. apcore decides whether *this* call — with these arguments, by this identity — should run at all, and leaves evidence that it did.**

```bash
cargo add apcore async-trait serde_json
cargo add tokio --features macros,rt-multi-thread
```

New to apcore? Follow the **[5-Minute Getting Started Guide](https://apcore.apstack.org/getting-started/)** or jump straight to [Quick Start](#quick-start) below.

## Core API

| Component | Responsibility |
|---|---|
| `APCore` | Register and invoke capabilities in an explicit application instance |
| `Registry` | Resolve module versions, replace registrations and track active generations |
| `Executor` | Validate inputs, authorize calls, enforce approval and settle outcomes |
| `Context` | Carry identity, cancellation, trace information and call scope |
| `Authorizer` | Evaluate access before and after input validation |
| `ApprovalHandler` | Request approval, verify a grant and consume it once |
| `AuditSink` | Acknowledge intent and outcome records |

Use [APCore Kit](https://github.com/apstack/apcore-kit) for configuration files,
discovery, ACL rules, background tasks and exporters. See the
[runtime profiles](https://apcore.apstack.org/guides/runtime-profiles/) for host assembly.

## Documentation

For full documentation, including Quick Start guides for Python and Rust, visit:
**[https://apcore.apstack.org/getting-started/](https://apcore.apstack.org/getting-started/)**

## Requirements

- Rust >= 1.86 (enforced by `rust-version` in `Cargo.toml`)
- Tokio async runtime

## Installation and feature profiles

[APCore::new](./src/client.rs) assembles an empty governed client in memory.
Supply an authorizer and audit sink to `APCore::in_memory_governed` to invoke modules.
Use `APCore::with_executor` to inject a prebuilt executor. The default
profile includes Tokio runtime, synchronization, and timers. The optional
`macros` feature adds typed module declarations. Configure YAML bindings
through APCore Kit. Destructive calls require approval by default.

Enable `macros` when declaring modules with `#[apcore::module]`. Use
`schemars` 0.8 to derive schemas for the input and output types and Serde to
serialize both types. The input type's serialized representation must include
the values the handler relies on. The registered module uses the normal
executor, including ACL and approval. See the
[typed module declarations](https://apcore.apstack.org/features/module-interface/#typed-module-declarations).

## Bare-name canonicalization

Use `canonicalize_name` for one external name, such as a CLI command or
operation name. It returns a canonical segment or a structured diagnostic,
always retaining the exact original input:

```rust
use apcore::{canonicalize_name, CanonicalNameError};

fn main() {
    let command = canonicalize_name("cat-file");
    assert_eq!(command.original_name, "cat-file");
    assert_eq!(command.canonical_name.as_deref(), Some("cat_file"));
    assert_eq!(command.error, None);

    let invalid = canonicalize_name("7z");
    assert_eq!(invalid.original_name, "7z");
    assert_eq!(invalid.canonical_name, None);
    assert_eq!(invalid.error, Some(CanonicalNameError::InvalidStart));
}
```

The function rejects non-ASCII input before trimming ASCII edge punctuation
and whitespace, applies ASCII case boundaries, and replaces each internal
separator run with one underscore. Existing underscores are preserved.
Diagnostics are `non_ascii`, `empty_name`, `invalid_start`, and `name_too_long`,
checked in that order. The candidate must start with an ASCII lowercase letter
and must not exceed 192 characters; names are never prefixed or truncated.
`CanonicalNameResult` and `CanonicalNameError` support serde and JSON Schema.

This API does not process a module ID hierarchy: `api.GetUser` becomes the
single segment `api_get_user`. Existing `normalize_to_canonical_id` remains
the strict, language-aware module ID API and still rejects hyphens.
`system` is a valid bare segment; reserved namespaces and collisions must be
checked when registering or scanning modules.

## Quick start

Register a refund capability, check that it requires approval, then run it with
an in-memory approval handler. The final call verifies that validation rejects
a zero amount. Use automatic approval only for local demonstrations.

<!-- executable-example: quick-start -->

```rust
use apcore::errors::ModuleError;
use apcore::{
    APCore, AllowAllAuthorizer, Context, ErrorCode, GovernedClientOptions,
    GovernedConfig, InMemoryApprovalHandler, InMemoryAuditSink, Module, ModuleAnnotations,
};
use async_trait::async_trait;
use serde_json::{json, Value};
use std::sync::Arc;

struct RefundModule;

// The module ID is supplied at registration, not by the trait.
#[async_trait]
impl Module for RefundModule {
    fn description(&self) -> &str {
        "Issue a refund for an order"
    }

    fn annotations(&self) -> ModuleAnnotations {
        ModuleAnnotations {
            destructive: true,
            ..Default::default()
        }
    }

    fn input_schema(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "order_id": {"type": "string"},
                "amount_cents": {"type": "integer", "minimum": 1}
            },
            "required": ["order_id", "amount_cents"]
        })
    }

    fn output_schema(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "refunded": {"type": "string"},
                "amount_cents": {"type": "integer"}
            },
            "required": ["refunded", "amount_cents"]
        })
    }

    async fn execute(&self, inputs: Value, _ctx: &Context<Value>) -> Result<Value, ModuleError> {
        let order_id = inputs["order_id"].as_str().unwrap_or_default();
        let amount_cents = inputs["amount_cents"].as_i64().unwrap_or(0);
        Ok(json!({"refunded": order_id, "amount_cents": amount_cents}))
    }
}

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    // 1. Destructive modules fail closed until an approval handler is configured.
    let mut governance = GovernedConfig::default();
    governance.authorizer = Some(Arc::new(AllowAllAuthorizer));
    governance.audit_sink = Some(Arc::new(InMemoryAuditSink::default()));
    let without_approval = APCore::in_memory_governed(GovernedClientOptions {
        governed_config: governance.clone(),
        ..Default::default()
    });
    without_approval.register("billing.refund", Box::new(RefundModule))?;
    let denied = without_approval
        .call(
            "billing.refund",
            json!({"order_id": "ord-1", "amount_cents": 2500}),
            None,
            None,
        )
        .await
        .unwrap_err();
    assert_eq!(denied.code, ErrorCode::ApprovalDenied);

    // 2. Configure a governed approval handler.
    governance.approval_handler = Some(Arc::new(InMemoryApprovalHandler::new("approved")));
    let client = APCore::in_memory_governed(GovernedClientOptions {
        governed_config: governance,
        ..Default::default()
    });
    client.register("billing.refund", Box::new(RefundModule))?;

    // 3. Valid calls run and return validated output.
    let result = client
        .call(
            "billing.refund",
            json!({"order_id": "ord-1", "amount_cents": 2500}),
            None,
            None,
        )
        .await?;
    assert_eq!(result, json!({"refunded": "ord-1", "amount_cents": 2500}));
    println!("{result}");

    // 4. Invalid inputs are rejected before your module ever executes.
    let invalid = client
        .call(
            "billing.refund",
            json!({"order_id": "ord-1", "amount_cents": 0}),
            None,
            None,
        )
        .await
        .unwrap_err();
    assert_eq!(invalid.code, ErrorCode::SchemaValidationError);
    Ok(())
}
```

## More examples

### With host configuration

```rust
use std::{path::Path, sync::Arc};

use apcore::ModuleError;
use apcore_kit::{app::{AppBuilder, APCoreApp}, config::Config};

fn create_host() -> Result<APCoreApp, ModuleError> {
    let config = Config::load_from_path(Some(Path::new("apcore.yaml")), None)?;
    AppBuilder::new().with_config(Arc::new(config)).build()
}
```

### Module with typed schemas

```rust
use apcore::module::{Module, ModuleAnnotations};
use apcore::context::Context;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

#[derive(Serialize, Deserialize)]
struct GetUserInput {
    user_id: String,
}

#[derive(Serialize, Deserialize)]
struct GetUserOutput {
    id: String,
    name: String,
    email: String,
}

struct GetUserModule;

#[async_trait::async_trait]
impl Module for GetUserModule {
    fn input_schema(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "user_id": { "type": "string" }
            },
            "required": ["user_id"]
        })
    }

    fn output_schema(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "id": { "type": "string" },
                "name": { "type": "string" },
                "email": { "type": "string" }
            }
        })
    }

    fn description(&self) -> &str { "Get user details by ID" }

    // Annotations (readonly, idempotent, etc.) are set on
    // ModuleDescriptor when registering the module with the registry.

    async fn execute(
        &self,
        input: Value,
        _ctx: &Context<Value>,
    ) -> Result<Value, apcore::errors::ModuleError> {
        let req: GetUserInput = serde_json::from_value(input)?;
        let user = match req.user_id.as_str() {
            "user-1" => GetUserOutput { id: "user-1".into(), name: "Alice".into(), email: "alice@example.com".into() },
            "user-2" => GetUserOutput { id: "user-2".into(), name: "Bob".into(),   email: "bob@example.com".into() },
            id       => GetUserOutput { id: id.into(),       name: "Unknown".into(), email: "unknown@example.com".into() },
        };
        Ok(serde_json::to_value(user)?)
    }
}
```

### Access control

`ACLRule` is `#[non_exhaustive]`, so a rule is built through `ACLRule::new` and
its optional fields assigned afterwards — the form that compiles from outside
the crate, and the one that stays source-compatible when the spec adds a field.

```rust
use apcore_kit::config::{ACLAuthorizer, ACLRule, ACL};

let mut admins = ACLRule::new(vec!["admin.*".into()], vec!["*".into()], "allow");
admins.description = Some("Admins can call anything".into());

let mut others = ACLRule::new(vec!["*".into()], vec!["admin.*".into()], "deny");
others.description = Some("Others cannot call admin modules".into());

let authorizer = ACLAuthorizer::new(ACL::new(vec![admins, others], "deny", None));
```

A call that arrives with no `caller_id` is matched as `apcore::EXTERNAL_CALLER`
(`"@external"`), an exact literal that no wildcard reaches — grant it explicitly
with `callers: ["@external"]`.

### Execution policy

Set `GovernedConfig.policy` before assembling the executor. A policy can add an
approval requirement. A matching rule cannot clear an approval requirement
set by the module, registry or authorizer. If approval is required and there
is no handler, the call fails with `APPROVAL_DENIED`.

See [the execution policy example](./examples/execution_policy.rs) for a
namespace rule with a more specific read-only exception.

## Examples

The `examples/` directory contains runnable demos. Run any example with:

```bash
cargo run --example simple_client
cargo run --example greet
cargo run --example get_user
cargo run --example send_email
cargo run --example cancel_token
cargo run --example execution_policy   # external governance overrides (#76)
```

---

### `simple_client` — Implement `Module` and execute directly

Defines two modules (`AddModule`, `GreetModule`), builds an `Identity` + `Context`, and calls them directly without a registry.

```rust
use apcore::context::{Context, Identity};
use apcore::errors::ModuleError;
use apcore::module::Module;
use async_trait::async_trait;
use serde_json::{json, Value};
use std::collections::HashMap;

struct AddModule;

#[async_trait]
impl Module for AddModule {
    fn input_schema(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "a": { "type": "integer" },
                "b": { "type": "integer" }
            },
            "required": ["a", "b"]
        })
    }
    fn output_schema(&self) -> Value {
        json!({ "type": "object", "properties": { "result": { "type": "integer" } } })
    }
    fn description(&self) -> &str { "Add two integers" }

    async fn execute(&self, input: Value, _ctx: &Context<Value>) -> Result<Value, ModuleError> {
        let a = input["a"].as_i64().unwrap_or(0);
        let b = input["b"].as_i64().unwrap_or(0);
        Ok(json!({ "result": a + b }))
    }
}

#[tokio::main]
async fn main() {
    let identity = Identity::new(
        "user-1".to_string(),
        "user".to_string(),
        vec!["user".to_string()],
        HashMap::new(),
    );
    let ctx: Context<Value> = Context::new(identity);
    let module = AddModule;

    let result = module.execute(json!({"a": 10, "b": 5}), &ctx).await.unwrap();
    println!("{result}"); // {"result":15}
}
```

---

### `greet` — Typed input/output with `serde` and default field values

Uses `#[serde(default)]` for optional fields and shows schema introspection and validation error handling.

```rust
use apcore::context::{Context, Identity};
use apcore::errors::ModuleError;
use apcore::module::Module;
use async_trait::async_trait;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::HashMap;

#[derive(Debug, Serialize, Deserialize)]
struct GreetInput {
    name: String,
    #[serde(default = "default_greeting")]
    greeting: String,
}
fn default_greeting() -> String { "Hello".to_string() }

#[derive(Debug, Serialize, Deserialize)]
struct GreetOutput { message: String }

struct GreetModule;

#[async_trait]
impl Module for GreetModule {
    fn input_schema(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "name":     { "type": "string", "description": "Name of the person to greet" },
                "greeting": { "type": "string", "description": "Custom greeting prefix", "default": "Hello" }
            },
            "required": ["name"]
        })
    }
    fn output_schema(&self) -> Value {
        json!({ "type": "object", "properties": { "message": { "type": "string" } }, "required": ["message"] })
    }
    fn description(&self) -> &str { "Greet a user by name" }

    async fn execute(&self, input: Value, _ctx: &Context<Value>) -> Result<Value, ModuleError> {
        let req: GreetInput = serde_json::from_value(input)
            .map_err(|e| ModuleError::new(apcore::errors::ErrorCode::GeneralInvalidInput, e.to_string()))?;
        Ok(serde_json::to_value(GreetOutput { message: format!("{}, {}!", req.greeting, req.name) }).unwrap())
    }
}

#[tokio::main]
async fn main() {
    let identity = Identity::new("agent-1".to_string(), "agent".to_string(), vec![], HashMap::new());
    let ctx: Context<Value> = Context::new(identity);
    let module = GreetModule;

    let out = module.execute(json!({"name": "Alice", "greeting": "Good morning"}), &ctx).await.unwrap();
    println!("{out}"); // {"message":"Good morning, Alice!"}

    let out = module.execute(json!({"name": "Bob"}), &ctx).await.unwrap();
    println!("{out}"); // {"message":"Hello, Bob!"}  ← default greeting applied

    // Schema introspection
    println!("{}", serde_json::to_string_pretty(&module.input_schema()).unwrap());

    // Missing required field → validation error
    let err = module.execute(json!({"greeting": "Hi"}), &ctx).await.unwrap_err();
    println!("Error: {err}");
}
```

---

### `get_user` — Readonly module with `ModuleAnnotations`

Demonstrates behavioral annotations (`readonly`, `idempotent`, `cacheable`), typed input/output schemas, and looking up records by ID.

```rust
use apcore::module::{Module, ModuleAnnotations};
// ...

fn get_user_annotations() -> ModuleAnnotations {
    ModuleAnnotations {
        readonly: true,
        idempotent: true,
        cacheable: true,
        cache_ttl: 60,
        ..Default::default()
    }
}
```

```
user-1: {"email":"alice@example.com","id":"user-1","name":"Alice"}
user-2: {"email":"bob@example.com","id":"user-2","name":"Bob"}
user-999: {"email":"unknown@example.com","id":"user-999","name":"Unknown"}
```

---

### `send_email` — Destructive module with sensitive fields

Schema-driven redaction follows local `$ref` definitions, escaped JSON Pointers,
anchors and references within scoped embedded `$id` resources, including recursive object and
array fields and composition branches. It uses a deep copy, retains configured
redaction and `_secret_` protection, and never retrieves external HTTP/file schemas.
Object roots retain their object shape; whole-value sensitivity applies to nested
fields. Schema indexing and positional array rules follow the declared dialect
(default 2020-12), so unknown keywords cannot shadow local sensitivity anchors.

Shows `x-sensitive: true` on schema fields (for log redaction), `ModuleAnnotations` with metadata, and behavioral annotation for destructive operations.

```rust
fn input_schema(&self) -> Value {
    json!({
        "type": "object",
        "properties": {
            "to":      { "type": "string" },
            "subject": { "type": "string" },
            "body":    { "type": "string" },
            "api_key": { "type": "string", "x-sensitive": true }  // redacted in logs
        },
        "required": ["to", "subject", "body", "api_key"]
    })
}
```

```rust
fn send_email_annotations() -> ModuleAnnotations {
    ModuleAnnotations {
        destructive: true,
        requires_approval: true,
        ..Default::default()
    }
}

fn send_email_examples() -> Vec<ModuleExample> {
    vec![ModuleExample {
        title: "Send a welcome email".to_string(),
        inputs: json!({ "to": "user@example.com", "subject": "Welcome!", "body": "...", "api_key": "sk-xxx" }),
        output: json!({ "status": "sent", "message_id": "msg-12345" }),
        description: None,
    }]
}
```

---

### `cancel_token` — Cooperative cancellation during long-running execution

`CancelToken::drain().await` waits for actual execution in that token's scope
and its descendants, including cleanup continuing after a timeout response.
It does not request cancellation or force termination. Call `cancel()` to
signal cooperative cancellation separately. `has_active_executions()` reports
whether the scope still owns execution; completed scopes retain no invocation
handles. A deadline continues to return `MODULE_TIMEOUT` immediately, while
successful active-task cancellation joins its owned background work, and
`AsyncTaskManager::shutdown` drains remaining local work. Cancelling an already
terminal task still returns `false` without interrupting its late cleanup.

`CancelToken` is a cloneable, shared cancellation signal. Modules poll `token.is_cancelled()` between steps to stop early.

```rust
use apcore::cancel::CancelToken;

// Attach a token to the context
let mut ctx: Context<Value> = Context::new(identity);
let token = CancelToken::new();
ctx.cancel_token = Some(token.clone());

// Cancel from another task after 80 ms
tokio::spawn(async move {
    tokio::time::sleep(Duration::from_millis(80)).await;
    token.cancel();
});

// Module checks the token between steps
async fn execute(&self, input: Value, ctx: &Context<Value>) -> Result<Value, ModuleError> {
    for i in 0..steps {
        if let Some(t) = &ctx.cancel_token {
            if t.is_cancelled() {
                return Err(ModuleError::new(ErrorCode::ExecutionCancelled, format!("cancelled at step {i}")));
            }
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    Ok(json!({ "completed_steps": steps }))
}
```

```
=== Run 1: normal execution ===
  [SlowModule] Executing step 0...
  [SlowModule] Executing step 1...
  [SlowModule] Executing step 2...
Result: {"completed_steps":3}

=== Run 2: cancelled mid-flight ===
  [SlowModule] Executing step 0...
  [SlowModule] Executing step 1...
  [main] Sending cancel signal…
  [SlowModule] Cancelled at step 2
Error (expected): Execution cancelled after 2 steps
```

## Tests

Run the full suite with `cargo test --locked --workspace --all-features`.
Run `cargo test --locked --no-default-features --lib --test core_profile`
to check the default in-memory runtime separately.

## Development

### Prerequisites

Install Rust via [rustup](https://rustup.rs):

```bash
curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs | sh
```

### Clone and build

```bash
git clone https://github.com/apstack/apcore.git
cd apcore/rust
cargo build
```

### Run tests

```bash
cargo test
```

### Run tests with output

```bash
cargo test -- --nocapture
```

### Run a specific test

```bash
cargo test test_cancel_token
```

### Lint and format

```bash
cargo fmt           # auto-format code
cargo clippy        # lint
```

### Build documentation

```bash
cargo doc --open
```

### Check without building

```bash
cargo check
```

## License

Apache-2.0

## Links

- **Documentation**: [https://apcore.apstack.org/](https://apcore.apstack.org/)
- **Website**: [apstack.org](https://apstack.org)
- **GitHub**: [Rust SDK source](https://github.com/apstack/apcore/tree/main/rust)
- **crates.io**: [apcore](https://crates.io/crates/apcore)
- **Issues**: [GitHub Issues](https://github.com/apstack/apcore/issues)
- **Discussions**: [GitHub Discussions](https://github.com/apstack/apcore/discussions)
