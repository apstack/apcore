---
description: "Create apcore modules from simplest to most flexible: function registration, wrapping existing methods, zero-code YAML bindings, and class-based directory discovery."
---

# Creating Modules Guide

> Start with a plain function in 5 lines — scale up to zero-code YAML bindings or directory-discovered classes only when your project needs them.

<span id="class-based-modules-vs-module"></span>

## Choose Your Integration Path

Pick the lightest option that fits your codebase:

| Approach | Best for | Changes to existing code | Jump to |
|---|---|---|---|
| **1. `module()` on a function** *(recommended to start)* | New or small capabilities you own | One decorator (Python) or one `client.module()` call (TypeScript, Rust) | [Register a Function](#1-register-a-function-module) |
| **2. Wrap an existing method** | Services you import and do not want to edit | One registration call beside the original code | [Wrap Existing Code](#2-wrap-existing-code-without-editing-it) |
| **3. External Schema Binding (YAML)** | Legacy or shared code you cannot modify | None — a YAML file maps a module ID to a callable | [External Schema Binding (YAML)](#external-schema-binding-yaml) |
| **4. Class-based module + auto-discovery** | Larger services needing lifecycle hooks (`on_load`/`on_unload`), `preflight()`, or folder-based discovery | Implement the `Module` interface | [Class-Based Modules](#4-class-based-modules-auto-discovery) |

---

<span id="quick-start"></span> <span id="2-write-the-module"></span> <span id="4-call-the-module"></span> <span id="module-registration"></span> <span id="registering-a-function"></span>

## 1. Register a Function (`module()`)

The fastest way to build a module is to register an ordinary function. Python infers input and output schemas from type hints; TypeScript and Rust accept schemas explicitly. See [protocol-spec §5.11](../spec/protocol-spec.md#511-function-based-module-definition-function-based-module-definition) for the contract.

=== "Python"

    ```python
    from apcore import APCore

    client = APCore()


    @client.module(id="email.send", tags=["email", "notification"])
    def send_email(to: str, subject: str, body: str) -> dict:
        """Send an email."""
        return {"success": True, "message_id": "msg_123"}


    print(client.call("email.send", {"to": "user@example.com", "subject": "Hi", "body": "Hello"}))
    ```

    The input schema comes from parameter types, the output schema from the return type, and the description from the first line of the docstring. For quick scripts, `@apcore.module(...)` uses a process-wide default client.

=== "TypeScript"

    ```typescript
    import { Type } from '@sinclair/typebox';
    import { APCore } from 'apcore-js';

    const client = new APCore();

    const sendEmail = client.module({
      id: 'email.send',
      description: 'Send an email',
      tags: ['email', 'notification'],
      inputSchema: Type.Object({
        to: Type.String({ description: 'Recipient email address' }),
        subject: Type.String({ description: 'Email subject' }),
        body: Type.String({ description: 'Email body' }),
      }),
      outputSchema: Type.Object({
        success: Type.Boolean({ description: 'Whether the email was accepted' }),
        message_id: Type.String({ description: 'Provider message ID' }),
      }),
      execute: () => ({ success: true, message_id: 'msg_123' }),
    });

    await sendEmail.registration;
    console.log(await client.call('email.send', { to: 'user@example.com', subject: 'Hi', body: 'Hello' }));
    ```

=== "Rust"

    ```rust
    use apcore::errors::ModuleError;
    use apcore::APCore;
    use serde_json::json;

    pub fn register(client: &mut APCore) -> Result<(), ModuleError> {
        client.module(
            "email.send",
            "Send an email",
            json!({
                "type": "object",
                "properties": {
                    "to":      { "type": "string", "description": "Recipient email address" },
                    "subject": { "type": "string", "description": "Email subject" },
                    "body":    { "type": "string", "description": "Email body" }
                },
                "required": ["to", "subject", "body"]
            }),
            json!({
                "type": "object",
                "properties": {
                    "success":    { "type": "boolean", "description": "Whether the email was accepted" },
                    "message_id": { "type": "string", "description": "Provider message ID" }
                },
                "required": ["success", "message_id"]
            }),
            None,                                        // documentation
            vec!["email".into(), "notification".into()], // tags
            None,                                        // version (default "1.0.0")
            None,                                        // metadata
            vec![],                                      // examples
            None,                                        // display
            |_inputs, _ctx| Box::pin(async move { Ok(json!({ "success": true, "message_id": "msg_123" })) }),
        )?;
        Ok(())
    }
    ```

<span id="advanced-usage"></span> <span id="using-context"></span> <span id="async-modules"></span> <span id="annotations-context-and-async"></span>

### Adding Annotations, Context, and Async

Add behavioral flags (`readonly`, `destructive`, `requires_approval`, `open_world`, `idempotent`) and accept the call `Context` when you need `trace_id`, caller `identity`, or nested module calls:

=== "Python"

    ```python
    from typing import Annotated

    from pydantic import Field

    from apcore import APCore, Context

    client = APCore()


    @client.module(
        id="email.send",
        annotations={"open_world": True, "idempotent": False},
        tags=["email"],
    )
    async def send_email(
        to: Annotated[str, Field(description="Recipient email", pattern=r"^[\w\.-]+@[\w\.-]+\.\w+$")],
        subject: Annotated[str, Field(description="Email subject", max_length=200)],
        body: Annotated[str, Field(description="Email body")],
        context: Context,
        cc: Annotated[list[str] | None, Field(description="CC list")] = None,
    ) -> dict:
        """Send an email over SMTP."""
        print(f"trace_id: {context.trace_id}")
        return {"success": True, "message_id": "msg_123"}
    ```

    A parameter annotated strictly as `Context` (not `Context | None`) receives the call context and is excluded from the input schema. `async def` functions are awaited automatically.

=== "TypeScript"

    ```typescript
    import { Type } from '@sinclair/typebox';
    import { APCore, createAnnotations, type Context } from 'apcore-js';

    const client = new APCore();

    client.module({
      id: 'email.send',
      description: 'Send an email over SMTP',
      tags: ['email'],
      annotations: createAnnotations({ openWorld: true, idempotent: false }),
      inputSchema: Type.Object({
        to: Type.String({ description: 'Recipient email', pattern: '^[\\w\\.-]+@[\\w\\.-]+\\.\\w+$' }),
        subject: Type.String({ description: 'Email subject', maxLength: 200 }),
        body: Type.String({ description: 'Email body' }),
        cc: Type.Optional(Type.Array(Type.String(), { description: 'CC list' })),
      }),
      outputSchema: Type.Object({
        success: Type.Boolean({ description: 'Whether the email was accepted' }),
        message_id: Type.String({ description: 'Provider message ID' }),
      }),
      execute: async (_inputs, context: Context) => {
        console.log(`trace_id: ${context.traceId}`);
        return { success: true, message_id: 'msg_123' };
      },
    });
    ```

=== "Rust"

    ```rust
    use std::collections::HashMap;

    use apcore::errors::ModuleError;
    use apcore::{APCore, FunctionModule, ModuleAnnotations};
    use serde_json::json;

    // `client.module()` uses default annotations; build a `FunctionModule` when setting custom ones.
    pub fn register(client: &APCore) -> Result<(), ModuleError> {
        let annotations = ModuleAnnotations {
            open_world: true,
            idempotent: false,
            ..Default::default()
        };

        let module = FunctionModule::with_description(
            annotations,
            json!({
                "type": "object",
                "properties": {
                    "to":      { "type": "string", "description": "Recipient email", "pattern": r"^[\w\.-]+@[\w\.-]+\.\w+$" },
                    "subject": { "type": "string", "description": "Email subject", "maxLength": 200 },
                    "body":    { "type": "string", "description": "Email body" },
                    "cc":      { "type": "array", "items": { "type": "string" }, "description": "CC list" }
                },
                "required": ["to", "subject", "body"]
            }),
            json!({
                "type": "object",
                "properties": {
                    "success":    { "type": "boolean", "description": "Whether the email was accepted" },
                    "message_id": { "type": "string", "description": "Provider message ID" }
                },
                "required": ["success", "message_id"]
            }),
            "Send an email over SMTP",
            None,                 // documentation
            vec!["email".into()], // tags
            "1.0.0",              // version
            HashMap::new(),       // metadata
            vec![],               // examples
            |_inputs, ctx| {
                let trace_id = ctx.trace_id.clone();
                Box::pin(async move {
                    println!("trace_id: {trace_id}");
                    Ok(json!({ "success": true, "message_id": "msg_123" }))
                })
            },
        );
        client.register("email.send", Box::new(module))
    }
    ```

---

<span id="wrapping-existing-methods"></span>

## 2. Wrap Existing Code Without Editing It

Already have a service class or legacy helper? Register it beside the existing code without modifying the source:

=== "Python"

    ```python
    from apcore import APCore
    from apcore.decorator import module


    class EmailService:
        def send(self, to: str, subject: str, body: str) -> dict:
            """Send an email."""
            return {"success": True}


    service = EmailService()
    client = APCore()

    # Use the function form for bound methods (no source change to EmailService).
    client.register("email.send", module(service.send, id="email.send"))
    ```

=== "TypeScript"

    ```typescript
    import { Type } from '@sinclair/typebox';
    import { APCore } from 'apcore-js';

    class EmailService {
      send(to: string, subject: string, body: string) {
        return { success: true };
      }
    }

    const service = new EmailService();
    const client = new APCore();

    client.module({
      id: 'email.send',
      description: 'Send an email',
      inputSchema: Type.Object({
        to: Type.String({ description: 'Recipient email address' }),
        subject: Type.String({ description: 'Email subject' }),
        body: Type.String({ description: 'Email body' }),
      }),
      outputSchema: Type.Object({ success: Type.Boolean({ description: 'Whether the email was accepted' }) }),
      execute: (inputs) => service.send(inputs.to as string, inputs.subject as string, inputs.body as string),
    });
    ```

=== "Rust"

    ```rust
    use std::sync::Arc;

    use apcore::errors::ModuleError;
    use apcore::APCore;
    use serde_json::{json, Value};

    pub struct EmailService;

    impl EmailService {
        pub fn send(&self, _to: &str, _subject: &str, _body: &str) -> Value {
            json!({ "success": true })
        }
    }

    pub fn register(client: &mut APCore, service: Arc<EmailService>) -> Result<(), ModuleError> {
        client.module(
            "email.send",
            "Send an email",
            json!({
                "type": "object",
                "properties": {
                    "to":      { "type": "string", "description": "Recipient email address" },
                    "subject": { "type": "string", "description": "Email subject" },
                    "body":    { "type": "string", "description": "Email body" }
                },
                "required": ["to", "subject", "body"]
            }),
            json!({
                "type": "object",
                "properties": { "success": { "type": "boolean", "description": "Whether the email was accepted" } }
            }),
            None,
            vec![],
            None,
            None,
            vec![],
            None,
            move |inputs, _ctx| {
                let service = Arc::clone(&service);
                Box::pin(async move {
                    Ok(service.send(
                        inputs["to"].as_str().unwrap_or_default(),
                        inputs["subject"].as_str().unwrap_or_default(),
                        inputs["body"].as_str().unwrap_or_default(),
                    ))
                })
            },
        )?;
        Ok(())
    }
    ```

---

## External Schema Binding (YAML)

When you cannot modify application source code at all (or want schemas managed in versioned YAML alongside legacy modules), declare a binding file. See [protocol-spec §5.12](../spec/protocol-spec.md#512-external-schema-binding-external-schema-binding) and [Decorator & YAML Bindings](../features/decorator-bindings.md).

### Binding File

```yaml
# bindings/email.binding.yaml
spec_version: "1.0"
bindings:
  - module_id: "email.send"
    target: "myapp.services.email:send_email"
    description: "Send an email"
    tags: ["email", "notification"]
    annotations:
      open_world: true
      idempotent: false
    input_schema:
      type: object
      properties:
        to:
          type: string
          description: "Recipient email"
        subject:
          type: string
          description: "Email subject"
        body:
          type: string
          description: "Email body"
      required: [to, subject, body]
    output_schema:
      type: object
      properties:
        success:
          type: boolean
          description: "Whether the email was accepted"
        message_id:
          type: string
          description: "Provider message ID"
      required: [success]

  - module_id: "email.send_template"
    target: "myapp.services.email:EmailService.send_template"
    description: "Send an email rendered from a template"
    schema_ref: "../schemas/email/send_template.schema.yaml"
```

`target` uses `<module path>:<callable>` (a Python import path or TypeScript module specifier; in Rust, it is the handler lookup key). Each binding supplies schemas in one of three ways:

<span id="where-the-schemas-come-from"></span>

| Mode | Configuration | Notes |
|---|---|---|
| **Inline** | `input_schema` + `output_schema` | Both required together |
| **Shared file** | `schema_ref: <relative path>` | Reuses a cross-language YAML schema file |
| **Inferred** | `auto_schema: true` (or omitted) | Python reads type hints; TypeScript reads exported schemas; Rust requires explicit schemas |

### Loading Binding Files

Point `bindings.dir` (default `./bindings`) and `bindings.pattern` (default `*.binding.yaml`) in `apcore.yaml`, then load them with `BindingLoader`:

=== "Python"

    ```python
    from apcore_kit.app import create_app
    from apcore_kit.config import Config
    from apcore_kit.toolkit import BindingLoader

    config = Config.load("apcore.yaml")
    client = create_app(config=config)
    BindingLoader().load_binding_dir(registry=client.registry, config=config)
    ```

=== "TypeScript"

    ```typescript
    import { APCore, BindingLoader, Config } from 'apcore-js/full';

    const config = Config.load('apcore.yaml');
    const client = new APCore({ config });
    await new BindingLoader().loadBindingDir(undefined, client.registry, undefined, config);
    ```

=== "Rust"

    ```rust
    use std::collections::HashMap;
    use std::path::Path;

    use apcore::{APCore, ModuleError};
    use apcore_kit::{config::Config, toolkit::{typed_handler, BindingLoader}};
    use serde_json::{json, Value};

    pub fn load_bindings() -> Result<APCore, ModuleError> {
        let config = Config::load_from_path(Some(Path::new("apcore.yaml")), None)?;
        let loader = BindingLoader::with_config(&config)?;
        let handlers = HashMap::from([
            (
                "myapp.services.email:send_email".to_string(),
                typed_handler(|_: Value| Ok(json!({"success": true, "message_id": "msg_123"}))),
            ),
            (
                "myapp.services.email:EmailService.send_template".to_string(),
                typed_handler(|_: Value| Ok(json!({"success": true}))),
            ),
        ]);

        let client = APCore::new();
        loader.register_directory(None, client.registry(), &handlers, false, None)?;
        Ok(client)
    }
    ```

---

<span id="detailed-steps"></span> <span id="step-2-implement-the-module"></span>

## 4. Class-Based Modules & Auto-Discovery

As a project grows — or when a module needs lifecycle hooks (`on_load` / `on_unload`), `preflight()` / `preview()`, or directory-based auto-discovery — implement a class-based module under `extensions/`.

<span id="1-project-layout"></span> <span id="3-the-module-id-comes-from-the-path"></span>

### Directory Layout (Path = Module ID)

```text
my-project/
├── apcore.yaml
└── extensions/
    └── executor/
        └── email/
            ├── send_email.py    # Discovered as: executor.email.send_email
            └── send_email.ts    # Discovered as: executor.email.send_email
```

Name files in `snake_case` (camelCase filenames like `sendEmail.ts` are skipped by discovery). Rust modules are compiled into your binary and registered explicitly with `client.register()`.

=== "Python"

    ```python
    # extensions/executor/email/send_email.py
    from pydantic import BaseModel, Field

    from apcore import Context, Module


    class SendEmailInput(BaseModel):
        to: str = Field(..., description="Recipient email address")
        subject: str = Field(..., description="Email subject")
        body: str = Field(..., description="Email body")


    class SendEmailOutput(BaseModel):
        success: bool = Field(..., description="Whether the email was accepted for delivery")
        message_id: str | None = Field(None, description="Provider message ID")


    class SendEmailModule(Module):
        description = "Send an email to one recipient"
        input_schema = SendEmailInput
        output_schema = SendEmailOutput

        def execute(self, inputs: dict, context: Context) -> dict:
            return {"success": True, "message_id": "msg_123"}
    ```

    Discover and call it in a local example with `apcore-kit[app]`:

    ```python
    from apcore import AllowAllAuthorizer, InMemoryAuditSink
    from apcore_kit.app import create_app
    from apcore_kit.config import Config
    from apcore_kit.toolkit import create_discovery_registry

    config = Config.load("apcore.yaml")
    client = create_app(
        config=config,
        registry=create_discovery_registry(config=config),
        authorizer=AllowAllAuthorizer(),
        audit_sink=InMemoryAuditSink(),
    )
    result = client.call("executor.email.send_email", {"to": "a@b.com", "subject": "Hi", "body": "Hello"})
    ```

=== "TypeScript"

    ```typescript
    // extensions/executor/email/send_email.ts
    import { Type } from '@sinclair/typebox';
    import { FunctionModule } from 'apcore-js';

    export default new FunctionModule({
      moduleId: 'executor.email.send_email',
      description: 'Send an email to one recipient',
      inputSchema: Type.Object({
        to: Type.String({ description: 'Recipient email address' }),
        subject: Type.String({ description: 'Email subject' }),
        body: Type.String({ description: 'Email body' }),
      }),
      outputSchema: Type.Object({
        success: Type.Boolean({ description: 'Whether the email was accepted for delivery' }),
        message_id: Type.Optional(Type.String({ description: 'Provider message ID' })),
      }),
      execute: async () => ({ success: true, message_id: 'msg_123' }),
    });
    ```

    In the ESM project from [Getting Started](../getting-started.md#1-installation), save this runner as `discover.ts` at the project root. It sets the discovery root to the compiled modules directory.

    ```typescript
    import { APCore, Config } from 'apcore-js/full';

    const config = Config.fromDefaults();
    config.set('extensions.root', './dist/extensions');
    const client = new APCore({ config });
    await client.discover();
    const result = await client.call('executor.email.send_email', { to: 'a@b.com', subject: 'Hi', body: 'Hello' });
    console.log(result);
    ```

    Compile both files from the project root. Node.js can then import the generated JavaScript, including on Node.js 20.

    ```bash
    npx tsc --strict --module NodeNext --target ES2022 --rootDir . --outDir dist discover.ts extensions/executor/email/send_email.ts
    node dist/discover.js
    ```

=== "Rust"

    ```rust
    // src/modules/send_email.rs
    use apcore::errors::{ErrorCode, ModuleError};
    use apcore::{Context, Module};
    use async_trait::async_trait;
    use serde::Deserialize;
    use serde_json::{json, Value};

    #[derive(Deserialize)]
    struct SendEmailInput {
        to: String,
        subject: String,
        body: String,
    }

    pub struct SendEmailModule;

    #[async_trait]
    impl Module for SendEmailModule {
        fn description(&self) -> &str {
            "Send an email to one recipient"
        }

        fn input_schema(&self) -> Value {
            json!({
                "type": "object",
                "properties": {
                    "to":      { "type": "string", "description": "Recipient email address" },
                    "subject": { "type": "string", "description": "Email subject" },
                    "body":    { "type": "string", "description": "Email body" }
                },
                "required": ["to", "subject", "body"],
                "additionalProperties": false
            })
        }

        fn output_schema(&self) -> Value {
            json!({
                "type": "object",
                "properties": {
                    "success":    { "type": "boolean", "description": "Whether the email was accepted for delivery" },
                    "message_id": { "type": ["string", "null"], "description": "Provider message ID" }
                },
                "required": ["success"]
            })
        }

        async fn execute(&self, inputs: Value, _ctx: &Context<Value>) -> Result<Value, ModuleError> {
            let input: SendEmailInput = serde_json::from_value(inputs)
                .map_err(|e| ModuleError::new(ErrorCode::GeneralInvalidInput, e.to_string()))?;
            let _ = (input.to, input.subject, input.body);
            Ok(json!({ "success": true, "message_id": "msg_123" }))
        }
    }
    ```

<span id="calling-other-modules"></span> <span id="resource-management"></span>

### Calling Other Modules & Lifecycle Hooks

- **Calling another module**: Use `context.child(target_id)` / `context.executor` so the child call inherits `trace_id`, extends `call_chain`, and is checked by ACL. See [Context Object](../features/context-object.md).
- **Lifecycle hooks (`on_load`, `on_unload`, `preflight`, `preview`)**: Manage connection pools, dry-run validation, or change previews on class-based modules. See [Module Interface](../features/module-interface.md).

---

<span id="designing-for-the-ai-lifecycle"></span> <span id="best-practices"></span>

## Designing Agent-Friendly Modules

Good metadata helps both humans and AI agents pick the right module and recover cleanly from failures:

| Stage | Field | Tip |
|---|---|---|
| **1. Discovery** | `description` | Describe the *intent*, not SQL or HTTP internals (e.g., `"Find a user profile by email address"`). |
| **2. Strategy** | `metadata` (`x-when-to-use`, `x-common-mistakes`) | Tell agents *when* to choose this module over similar ones. |
| **3. Governance** | `annotations` (`destructive`, `requires_approval`, `readonly`) | Mark side effects honestly so the runtime and callers enforce the right gates. |
| **4. Recovery** | `ModuleError` (`ai_guidance`, `retryable`, `user_fixable`, `suggestion`) | Tell callers what to do next instead of returning a generic error message. |

<span id="common-patterns"></span>

### Error Handling

Return expected business outcomes (a declined card, an empty search) as normal output. Raise a `ModuleError` with `ai_guidance` when the call cannot succeed as asked — unhandled exceptions are wrapped as `MODULE_EXECUTE_ERROR` with no recovery hint:

=== "Python"

    ```python
    from apcore import APCore
    from apcore.errors import ModuleError

    client = APCore()


    @client.module(id="user.find_by_email", description="Find a user by email address")
    def find_user(email: str) -> dict:
        if "@" not in email:
            raise ModuleError(
                code="USER_EMAIL_INVALID",
                message=f"'{email}' is not an email address",
                ai_guidance="Ask the user for an email address like user@domain.com, then retry.",
                user_fixable=True,
            )
        return {"user_id": "user_123"}
    ```

=== "TypeScript"

    ```typescript
    import { Type } from '@sinclair/typebox';
    import { APCore, ModuleError } from 'apcore-js';

    const client = new APCore();

    client.module({
      id: 'user.find_by_email',
      description: 'Find a user by email address',
      inputSchema: Type.Object({ email: Type.String({ description: 'Email address of the user to find' }) }),
      outputSchema: Type.Object({ user_id: Type.String({ description: 'Matching user ID' }) }),
      execute: (inputs) => {
        const email = inputs.email as string;
        if (!email.includes('@')) {
          throw new ModuleError(
            'USER_EMAIL_INVALID',
            `'${email}' is not an email address`,
            {},
            undefined,
            undefined,
            false,
            'Ask the user for an email address like user@domain.com, then retry.',
            true,
          );
        }
        return { user_id: 'user_123' };
      },
    });
    ```

=== "Rust"

    ```rust
    use apcore::errors::{ErrorCode, ModuleError};
    use apcore::{Context, Module};
    use async_trait::async_trait;
    use serde_json::{json, Value};

    pub struct FindUserModule;

    #[async_trait]
    impl Module for FindUserModule {
        fn description(&self) -> &str {
            "Find a user by email address"
        }

        fn input_schema(&self) -> Value {
            json!({
                "type": "object",
                "properties": { "email": { "type": "string", "description": "Email address of the user to find" } },
                "required": ["email"]
            })
        }

        fn output_schema(&self) -> Value {
            json!({
                "type": "object",
                "properties": { "user_id": { "type": "string", "description": "Matching user ID" } },
                "required": ["user_id"]
            })
        }

        async fn execute(&self, inputs: Value, _ctx: &Context<Value>) -> Result<Value, ModuleError> {
            let email = inputs["email"].as_str().unwrap_or_default();
            if !email.contains('@') {
                return Err(ModuleError::new(
                    ErrorCode::GeneralInvalidInput,
                    format!("'{email}' is not an email address"),
                )
                .with_ai_guidance("Ask the user for an email address like user@domain.com, then retry.")
                .with_user_fixable(true));
            }
            Ok(json!({ "user_id": "user_123" }))
        }
    }
    ```

### Single Responsibility

Give each module one clear job — validate an email, render a template, send a message — and compose them in an `orchestrator.*` module. Small modules are easier for agents to pick accurately, easier to govern with ACL rules, and easier to test.

---

## Approach Selection Comparison

| Consideration | `module()` on a function | Wrap existing callable | External binding (YAML) | Class-based module |
|---|---|---|---|---|
| **Quick start / small modules** | Recommended | Usable | Overkill | Usable |
| **Existing code you cannot modify** | Not possible | Recommended | Recommended | Not possible |
| **Lifecycle hooks (`on_load` / `preflight`)** | Not supported | Not supported | Not supported | Supported |
| **Directory auto-discovery** | No | No | Scans `bindings/` | Scans `extensions/` |
| **Shared cross-language YAML schema** | No | No | Via `schema_ref` | Via `SchemaLoader` |

---

## Next Steps

- [Schema Definition Guide](./schema-definition.md){ #schema-design } <span id="step-1-design-the-schema"></span> — Constraints, nested types, `x-sensitive`, and AI-friendly schemas
- [Testing Modules Guide](./testing-modules.md){ #testing } — Unit, schema, approval, and ACL tests
- [Cookbook — Approval Flow](./cookbook-approval-flow.md) — Wire human or policy review for sensitive modules
- [ACL Configuration Guide](./acl-configuration.md) — Control which callers can run which modules
- [Module Interface Reference](../features/module-interface.md) — Full lifecycle, `preflight()`, and `preview()`
- [Module naming and descriptions](../features/decorator-bindings.md){ #how-ids-and-descriptions-are-chosen } · [Business layers](../architecture.md#12-suggested-business-layers-horizontal){ #step-3-organize-by-layer }
- [Modules that call external APIs](./integrating-existing-projects.md#map-existing-routes-with-core){ #pattern-1-external-api-call } · [Retry guidance](../features/error-system.md){ #pattern-2-retrying-a-flaky-dependency }
- [Troubleshooting](./troubleshooting.md){ #debugging-tips } · [Pipeline profiling](../features/execution-pipeline.md#preset-strategies){ #performance-tips } contract
