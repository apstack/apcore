---
description: "Build a FastAPI, Express or Axum adapter that selects capabilities, preserves module IDs, and carries request context."
---

# Adapter Development Guide

> Build an apcore adapter for a third-party web framework.

An adapter turns selected framework operations into apcore modules. This guide uses illustrative
FastAPI (Python), Express (TypeScript) and Axum (Rust) adapters. Consult each published adapter's
documentation for its API.

## 1. Adapter Positioning

The apcore core stays framework-agnostic. Framework adapters map selected routes to modules and
provide the request context when calls enter through HTTP.

```text
┌─────────────────────────────────────────────────────────────┐
│                  apcore (Core Framework)                     │
│  module() / External Binding / Registry / Executor           │
└─────────────────────────────────────────────────────────────┘
                           ↑ Built on core mechanisms
      ┌──────────┬──────────┬──────────┬──────────┐
      │          │          │          │          │
   flask-     django-   fastapi-   express-     ...
   apcore     apcore    apcore     apcore
```

## 2. Adapter Responsibilities

An adapter:

1. **Selects** the capabilities to register at runtime or export to binding YAML. An explicit
   list works for a host that serves both domain capabilities and page-specific routes. A scanning
   adapter can collect route information first, then select from those results.
2. **Maps** framework types to JSON Schema.
3. **Builds the request `Context`** with the trace parent, correlation ID, and caller identity
   (section 6).
4. **Publishes an approved output representation.** Project results to the fields the caller may see, validate that representation, and redact sensitive values before forwarding responses or streaming chunks. See [Publishing module output](../spec/security-considerations.md#publishing-module-output).

An adapter does not:

- Change apcore core behaviour.
- Re-implement the Registry, Executor or schema validation.
- Tie itself to an AI protocol (MCP, A2A, …) — those are separate layers on top of apcore.

## 3. Naming Conventions

Repository and package name: `{framework}-apcore`.

```bash
pip install {framework}-apcore
npm install {framework}-apcore
cargo add {framework}-apcore
```

Keep the HTTP method and path template, the OpenAPI `operationId`, and the apcore `module_id`
as separate fields. The method and path identify an HTTP route. The Canonical ID, such as
`api.get_user`, is the registry key used by execution and governance. Each segment starts with a
lowercase ASCII letter. The registry also checks the reserved first segments and the total length.
CLI, MCP and A2A can set a [surface alias](../spec/protocol-spec.md#5133-display-section-schema)
without rekeying the module. See the [Canonical ID grammar](../spec/protocol-spec.md#27-id-formal-grammar).

### Explicit mapping with Core

Map selected routes by method and path template and register their modules explicitly with the Core
SDK. Keep the route's existing OpenAPI `operationId` in the HTTP contract. For example,
`GET /users/{user_id}` can retain `getUser` and map to `api.get_user` using only the Core SDK.
When multiple routes represent the same capability, register one module and let
each route invoke it through the Executor. `id_map.overrides` applies to filesystem discovery.

### Optional OpenAPI import with Toolkit

Use Toolkit when the adapter should read an OpenAPI document and automate operation selection,
ID derivation, and [HTTP proxy registration or binding export](./integrating-existing-projects.md#when-to-use-toolkit).
For imported operations, supply a `derive_module_id` hook (`deriveModuleId` in TypeScript) to pin
IDs used by callers or policy. Include an API or service namespace when scanning several APIs.
Scanner filters match normalized module IDs. For example, `getUser` and `get-user` can both derive
`get_user`. The scanner reports the collision and adds a numeric suffix. Assign stable IDs
explicitly before exposing modules referenced by callers or policy. Configure access and approval
according to the capability's behavior.

## 4. Adapter Interface

A scanning adapter can use the following interface to select operations and register modules or generate bindings.

=== "Python"

    ```python
    from typing import Any, Protocol, TypedDict

    from apcore import APCore


    class EndpointInfo(TypedDict):
        path: str
        methods: list[str]
        name: str
        summary: str | None


    class FrameworkAdapter(Protocol):
        def scan(self, app: Any) -> list[EndpointInfo]:
            """Extract endpoint information from a framework application."""
            ...

        def register(self, app: Any, client: APCore) -> None:
            """Register selected endpoints as apcore modules."""
            ...

        def generate_bindings(self, app: Any) -> dict[str, Any]:
            """Return the content of a .binding.yaml file for the endpoints."""
            ...
    ```

=== "TypeScript"

    ```typescript
    import type { APCore } from 'apcore-js';

    export interface EndpointInfo {
      path: string;
      methods: string[];
      name: string;
      summary?: string;
    }

    export interface FrameworkAdapter<App> {
      /** Extract endpoint information from a framework application. */
      scan(app: App): EndpointInfo[];

      /** Register selected endpoints as apcore modules. */
      register(app: App, client: APCore): void;
    }
    ```

=== "Rust"

    ```rust
    use apcore::{APCore, ModuleError};
    use serde_json::Value;

    #[derive(Debug, Clone)]
    pub struct EndpointInfo {
        pub path: String,
        pub methods: Vec<String>,
        pub name: String,
        pub summary: Option<String>,
    }

    /// `App` is the framework's application or router type.
    pub trait FrameworkAdapter<App> {
        /// Extract endpoint information from a framework application.
        fn scan(&self, app: &App) -> Vec<EndpointInfo>;

        /// Register selected endpoints as apcore modules.
        fn register(&self, app: &App, client: &mut APCore) -> Result<(), ModuleError>;

        /// Return the content of a .binding.yaml file for the endpoints.
        fn generate_bindings(&self, app: &App) -> Value;
    }
    ```

## 5. Example: A Minimal Adapter

Each example selects the routes to register and assigns their Canonical IDs explicitly. The
Python and Rust examples demonstrate registration and binding export. The [Express HTTP example](#express-http-usage)
also routes requests through the Executor. Use standalone business callables for modules invoked
outside HTTP, where application middleware, dependency injection, and router hooks are unavailable.

A binding `target` has the form `module_path:callable` ([protocol-spec §5.12.3](../spec/protocol-spec.md#5123-target-resolution-algorithm)):

- **Python** — an importable dotted module path and a function or `Class.method` in it: `myapp.routes:get_user`.
- **TypeScript** — an ESM specifier the host can `import()` and an export name: `@my-org/billing:refund`. Express handlers take `(req, res, next)`, not module inputs, so they cannot be binding targets; the Express adapter below registers at runtime only.
- **Rust** — an opaque key into the handler map you pass to the binding loader: `routes:get_user`.

=== "Python"

    ```python
    # my_fastapi_adapter.py — your adapter
    from collections.abc import Iterator, Mapping
    from typing import Any

    from fastapi import FastAPI
    from fastapi.routing import APIRoute

    from apcore import APCore


    def selected_routes(
        app: FastAPI, module_ids: Mapping[tuple[str, str], str]
    ) -> Iterator[tuple[APIRoute, str, str]]:
        for route in app.routes:
            if isinstance(route, APIRoute):
                for method in sorted(route.methods or ()):
                    module_id = module_ids.get((method, route.path))
                    if module_id is not None:
                        yield route, method, module_id


    def register_fastapi(
        app: FastAPI, client: APCore, module_ids: Mapping[tuple[str, str], str]
    ) -> None:
        for route, _, module_id in selected_routes(app, module_ids):
            client.module(
                id=module_id,
                description=route.summary or f"API endpoint: {route.path}",
                tags=[str(tag) for tag in route.tags] or None,
            )(route.endpoint)


    def generate_bindings(
        app: FastAPI, module_ids: Mapping[tuple[str, str], str]
    ) -> dict[str, Any]:
        """Content for a .binding.yaml file. Endpoints must be module-level functions of an importable module."""
        bindings = []
        for route, method, module_id in selected_routes(app, module_ids):
            endpoint = route.endpoint
            bindings.append(
                {
                    "module_id": module_id,
                    "target": f"{endpoint.__module__}:{endpoint.__qualname__}",
                    "description": route.summary or f"API endpoint: {route.path}",
                    "auto_schema": True,
                    "tags": [str(tag) for tag in route.tags],
                    "metadata": {"http_path": route.path, "http_methods": [method]},
                }
            )
        return {"bindings": bindings}
    ```

=== "TypeScript"

    ```typescript
    // express-adapter.ts — your adapter
    import type { APCore } from 'apcore-js';
    import type { Express } from 'express';

    interface ExpressEndpoint {
      path: string;
      method: string;
    }

    interface Capability {
      moduleId: string;
      inputSchema: Record<string, unknown>;
      outputSchema: Record<string, unknown>;
      execute: (inputs: Record<string, unknown>) => Record<string, unknown>;
    }

    /** Read routes from the router stack (an Express internal: app.router in v5, app._router in v4). */
    export function scanExpress(app: Express): ExpressEndpoint[] {
      const internal = app as unknown as { _router?: { stack: unknown[] }; router?: { stack: unknown[] } };
      const stack = (internal._router ?? internal.router)?.stack ?? [];
      const endpoints: ExpressEndpoint[] = [];
      for (const layer of stack as Array<{ route?: { path: unknown; methods: Record<string, boolean> } }>) {
        if (typeof layer.route?.path !== 'string') continue;
        for (const [method, enabled] of Object.entries(layer.route.methods)) {
          if (enabled) endpoints.push({ path: layer.route.path, method: method.toUpperCase() });
        }
      }
      return endpoints;
    }

    export async function registerExpress(
      app: Express,
      client: APCore,
      capabilities: ReadonlyMap<string, Capability>,
    ): Promise<void> {
      for (const ep of scanExpress(app)) {
        const key = `${ep.method} ${ep.path}`;
        const capability = capabilities.get(key);
        if (capability === undefined) continue;
        const { moduleId, ...contract } = capability;
        await client.register(moduleId, {
          description: key,
          tags: ['http', ep.method.toLowerCase()],
          ...contract,
        });
      }
    }
    ```

=== "Rust"

    ```rust
    // src/adapter.rs — your adapter
    use apcore::{APCore, Context, ModuleError};
    use serde_json::{json, Value};

    /// One Axum route. Axum does not expose its route table, so the adapter
    /// takes the list you build alongside the router.
    #[derive(Debug, Clone)]
    pub struct AxumEndpoint {
        pub path: String,
        pub methods: Vec<String>,
        pub module_id: String,
        pub name: String, // handler-map key suffix
        pub summary: String,
        pub input_schema: Value,
        pub output_schema: Value,
        pub handler: fn(Value) -> Result<Value, ModuleError>,
    }

    fn tags(ep: &AxumEndpoint) -> Vec<String> {
        let mut tags = vec!["http".to_string()];
        tags.extend(ep.methods.iter().map(|m| m.to_lowercase()));
        tags
    }

    /// Register the explicitly selected endpoints.
    pub fn register_axum(endpoints: &[AxumEndpoint], client: &mut APCore) -> Result<(), ModuleError> {
        for ep in endpoints {
            let handler = ep.handler;
            client.module(
                &ep.module_id,
                &ep.summary,
                ep.input_schema.clone(),
                ep.output_schema.clone(),
                None,     // documentation
                tags(ep), // tags
                None,     // version
                None,     // metadata
                vec![],   // examples
                None,     // display
                move |inputs: Value, _ctx: &Context<Value>| Box::pin(async move { handler(inputs) }),
            )?;
        }
        Ok(())
    }

    /// Content for a .binding.yaml file. Each `target` is a handler-map key
    /// ("routes:<name>"); load the file with a handler map that uses the same keys.
    pub fn generate_bindings(endpoints: &[AxumEndpoint]) -> Value {
        let bindings: Vec<Value> = endpoints
            .iter()
            .map(|ep| {
                json!({
                    "module_id": ep.module_id,
                    "target": format!("routes:{}", ep.name),
                    "description": ep.summary,
                    "input_schema": ep.input_schema,
                    "output_schema": ep.output_schema,
                    "tags": tags(ep),
                    "metadata": {"http_path": ep.path, "http_methods": ep.methods}
                })
            })
            .collect();
        json!({ "bindings": bindings })
    }
    ```

### Usage { #express-http-usage }

Select TypeScript for the complete Express HTTP example.

=== "Python"

    ```python
    from fastapi import FastAPI

    from apcore import APCore, APCoreOptions, InMemoryAuditSink
    from apcore_kit.config import ACL, ACLAuthorizer, ACLRule
    from my_fastapi_adapter import register_fastapi

    app = FastAPI()
    policy = ACL(
        [ACLRule(callers=["@external"], targets=["api.get_user"], effect="allow")],
        default_effect="deny",
    )
    client = APCore(options=APCoreOptions(
        authorizer=ACLAuthorizer(policy),
        audit_sink=InMemoryAuditSink(),
    ))


    @app.get("/users/{user_id}", summary="Get user information")
    def get_user(user_id: int) -> dict:
        return {"id": user_id, "name": "Alice"}


    @app.get("/ui/summary")
    def workbench_summary() -> dict:
        return {"heading": "Users"}


    register_fastapi(app, client, {("GET", "/users/{user_id}"): "api.get_user"})

    print(client.call("api.get_user", {"user_id": 42}))  # {'id': 42, 'name': 'Alice'}
    ```

=== "TypeScript"

    Save the Express adapter above as `express-adapter.ts`. The following server routes a public
    lookup through the Executor and keeps its workbench route in Express. Install `apcore-kit`,
    `express`, and `@types/express` in the [TypeScript quick-start project](../getting-started.md#1-installation).

    ```typescript
    import express from 'express';
    import type { NextFunction, Request, Response } from 'express';
    import { Type } from '@sinclair/typebox';
    import { ACLDeniedError, APCore, Context, InMemoryAuditSink, TraceContext } from 'apcore-js';
    import { ACL, ACLAuthorizer } from 'apcore-kit/config';
    import { registerExpress } from './express-adapter.js';

    const app = express();
    const policy = new ACL([
      {
        callers: ['@external'],
        targets: ['api.get_user'],
        effect: 'allow',
        description: 'Allow the public demo lookup',
      },
    ], 'deny');
    const client = new APCore({
      authorizer: new ACLAuthorizer(policy),
      auditSink: new InMemoryAuditSink(),
    });

    function findUser(id: number) {
      return { id, name: 'Alice' };
    }

    async function getUser(req: Request, res: Response, next: NextFunction): Promise<void> {
      const id = Number(req.params.user_id);
      if (!Number.isSafeInteger(id) || id < 0) {
        res.status(400).json({ error: 'Invalid user ID' });
        return;
      }

      const requestId = req.get('X-Request-ID');
      const context = Context.create(
        null,
        TraceContext.extract(req.headers),
        null,
        requestId ? { 'x-correlation-id': requestId } : undefined,
      );

      try {
        const result = await client.call('api.get_user', { user_id: id }, context);
        res.json(result);
      } catch (error) {
        if (error instanceof ACLDeniedError) {
          res.status(403).json({ error: 'Access denied' });
          return;
        }
        next(error);
      }
    }

    function workbenchSummary(_req: Request, res: Response): void {
      res.json({ heading: 'Users' });
    }

    app.get('/users/:user_id', getUser);
    app.get('/ui/summary', workbenchSummary);

    await registerExpress(app, client, new Map([
      ['GET /users/:user_id', {
        moduleId: 'api.get_user',
        inputSchema: Type.Object({ user_id: Type.Integer({ minimum: 0 }) }, { additionalProperties: false }),
        outputSchema: Type.Object({ id: Type.Integer(), name: Type.String() }),
        execute: (inputs: Record<string, unknown>) => findUser(inputs.user_id as number),
      }],
    ]));

    app.listen(3000, '127.0.0.1');
    ```

    Save this server as `example.ts`, then compile and run it.

    ```bash
    npx tsc --strict --module NodeNext --target ES2022 --outDir dist example.ts
    node dist/example.js
    ```

    Request `http://127.0.0.1:3000/users/42` to invoke the module or
    `http://127.0.0.1:3000/ui/summary` to call the workbench route directly. For a protected
    route, supply the identity verified by the application's authentication middleware and
    configure the ACL for that identity. See [Express request context](./integrating-existing-projects.md#framework-examples).

=== "Rust"

    ```rust
    // src/main.rs — Cargo.toml: apcore, axum, serde_json, tokio
    mod adapter; // the adapter code above, in src/adapter.rs

    use adapter::{register_axum, AxumEndpoint};
    use apcore::{APCore, ModuleError};
    use axum::{extract::Path, routing::get, Json, Router};
    use serde_json::{json, Value};

    fn find_user(id: u64) -> Value {
        json!({"id": id, "name": "Alice"})
    }

    async fn get_user(Path(id): Path<u64>) -> Json<Value> {
        Json(find_user(id))
    }

    fn get_user_module(inputs: Value) -> Result<Value, ModuleError> {
        let id = inputs["user_id"]
            .as_u64()
            .ok_or_else(|| ModuleError::invalid_input("Invalid user ID"))?;
        Ok(find_user(id))
    }

    async fn workbench_summary() -> &'static str {
        "Users"
    }

    #[tokio::main]
    async fn main() -> Result<(), Box<dyn std::error::Error>> {
        // 1. Build the Axum router as usual.
        let _router: Router = Router::new()
            .route("/users/{user_id}", get(get_user))
            .route("/ui/summary", get(workbench_summary));

        // 2. Describe the endpoint selected for module registration.
        let endpoints = vec![
            AxumEndpoint {
                path: "/users/{user_id}".into(),
                methods: vec!["GET".into()],
                module_id: "api.get_user".into(),
                name: "get_user".into(),
                summary: "Get user information".into(),
                input_schema: json!({
                    "type": "object",
                    "properties": {"user_id": {"type": "integer", "minimum": 0}},
                    "required": ["user_id"],
                    "additionalProperties": false
                }),
                output_schema: json!({
                    "type": "object",
                    "properties": {"id": {"type": "integer"}, "name": {"type": "string"}},
                    "required": ["id", "name"]
                }),
                handler: get_user_module,
            },
        ];

        // 3. Register the selected endpoint as a module.
        let mut client = APCore::new();
        register_axum(&endpoints, &mut client)?;

        // 4. Invoke the registered capability.
        let out = client
            .call("api.get_user", json!({"user_id": 42}), None, None)
            .await?;
        println!("{out}");
        Ok(())
    }
    ```

## 6. Request Context

When the adapter also serves HTTP requests through apcore, build one `Context` per request: the W3C `traceparent` header becomes the trace parent, the project's existing correlation header goes into `context.data["x-correlation-id"]`, and the authenticated user becomes the `Identity`. Pass that context to `client.call()`. [Integrating Existing Projects](./integrating-existing-projects.md) has the Django, Express and Axum versions; [features/identity-system.md](../features/identity-system.md) covers `Identity` and `ContextFactory`.

## 7. Interaction with apcore Core

Adapters use only these parts of apcore:

| Interaction | Use |
|---------|------|
| `module()` / `register()` | Register handlers as modules at runtime |
| Binding YAML | Generate binding files for the binding loader |
| `Registry` API | Query registered modules |
| `Context.create` | Build the per-request context |

Adapters do not reach into apcore internals such as the schema loader or the executor's pipeline.

## 8. Testing Recommendations

Test at least:

- The selected routes produce the expected module IDs. HTTP-only routes stay out of the registry.
- Framework types map to the expected JSON Schema.
- Generated module IDs are valid Canonical IDs. Renaming a route or changing scan order preserves
  IDs fixed by the adapter mapping. Ambiguous mappings are caught before exposure.
- Generated binding files validate against `https://github.com/apstack/apcore-kit/blob/main/schemas/binding.schema.json` and load with the SDK's binding loader.
- Each configured surface exposes the intended modules. Allowed, denied and approval-required
  calls exercise the expected executor controls.

## Next Steps

- [Creating Modules Guide](./creating-modules.md) — module definition styles
- [Module Interface](../features/module-interface.md) — the module contract
- [features/decorator-bindings.md](../features/decorator-bindings.md) — `module()` and binding files
- [protocol-spec §5.12](../spec/protocol-spec.md#512-external-schema-binding-external-schema-binding) — binding YAML format and target resolution
