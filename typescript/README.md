<div align="center">
  <img src="https://raw.githubusercontent.com/apstack/apcore/main/apcore-logo.svg" alt="apcore logo" width="200"/>
</div>

# apcore

[![TypeScript](https://img.shields.io/badge/TypeScript-Node_20+-blue.svg)](https://github.com/apstack/apcore/tree/main/typescript)
[![License](https://img.shields.io/badge/license-Apache%202.0-green.svg)](https://opensource.org/licenses/Apache-2.0)
[![OpenSSF Best Practices](https://www.bestpractices.dev/projects/12294/badge)](https://www.bestpractices.dev/projects/12294)

**AI-Perceivable Core**

> **Define once. Govern every call.**
>
> An embeddable, cross-language standard library for application capabilities that agents and code can call.

**MCP tells an agent what it *can* call. apcore decides whether *this* call — with these arguments, by this identity — should run at all, and leaves evidence that it did.**

Think of `apcore-js` as a shared safety and validation checkpoint between callers (AI agents, Express/NestJS/Hono routes, CLIs, browser or Node code) and the real actions inside your TypeScript app:

- **SaaS & support copilots** — Validate inputs/outputs with TypeBox or Standard Schema and block `destructive` / `requiresApproval` actions until approved.
- **Existing TypeScript backends → MCP / CLI / A2A** — Register existing functions or use zero-code YAML bindings so HTTP, MCP, CLI, and direct code share identical ACL, approval, and trace rules.
- **Portable Core + Kit host assembly** — Run the default in-memory runtime in Node, browsers, and edge runtimes. Use `apcore-kit` for YAML configuration, directory discovery, and `system.*` modules.

```bash
npm install apcore-js @sinclair/typebox
```

```typescript
import { Type } from '@sinclair/typebox';
import { APCore, AllowAllAuthorizer, NoopAuditSink, createAnnotations } from 'apcore-js';

// Use an explicit local authorizer and audit sink for this example.
const client = new APCore({ authorizer: new AllowAllAuthorizer(), auditSink: new NoopAuditSink() });

const refund = client.module({
  id: 'billing.refund',
  description: 'Issue a refund for an order',
  annotations: createAnnotations({ destructive: true }),
  inputSchema: Type.Object({ order_id: Type.String(), amount_cents: Type.Integer({ minimum: 1 }) }),
  outputSchema: Type.Object({ refunded: Type.String(), amount_cents: Type.Integer() }),
  execute: (inputs) => ({ refunded: inputs.order_id as string, amount_cents: inputs.amount_cents as number }),
});

await refund.registration;
// Fails closed with ApprovalDeniedError until a governed approval handler is configured.
await client.call('billing.refund', { order_id: 'ord-1', amount_cents: 2500 });
```

## Highlights

- **Enforced contracts** — TypeBox / JSON Schema Draft 2020-12 runtime validation, `client.module()`, directory auto-discovery, and zero-code YAML bindings.
- **Runtime governance** — Behavioral annotations (`readonly`, `destructive`, `requiresApproval`, `idempotent`, `cacheable`, `paginated`), default-deny pattern ACLs, fail-closed sync/async approval gates, and call-depth / cycle guards.
- **Middleware & observability** — Onion-model middleware and W3C Trace Context. Kit provides event delivery, Prometheus metrics, and `system.*` controls.
- **Streaming and host services** — Core supports in-memory streaming. Kit supplies background tasks and namespaced configuration with environment overrides.

See the [TypeScript changelog](./CHANGELOG.md) for release history.

## Documentation

For full documentation, including Quick Start guides and API reference, visit:
**[https://apcore.apstack.org/getting-started/](https://apcore.apstack.org/getting-started/)**

## Requirements

- Node.js >= 20.0.0
- TypeScript >= 5.5

## Installation

```bash
npm install apcore-js
```

> **Note:** The npm package is published as `apcore-js` (the `apcore` name is reserved on npm). Python uses `apcore`, Rust uses the `apcore` crate.

## Runtime profiles

- `apcore-js/core` exposes the portable runtime with an in-memory registry and explicit plugin assembly.
- `apcore-kit/ops` exports the metrics collectors, contextual logger, and Prometheus text renderer.

The package root and `apcore-js/core` expose the same portable runtime. Use `apcore-kit/config` for configuration and `apcore-kit/toolkit` for filesystem discovery and compile-time schema inference.

```typescript
import { createApp } from "apcore-kit/app";
import { Config } from "apcore-kit/config";
import { createDiscoveryRegistry } from "apcore-kit/toolkit";

const config = Config.discover();
const registry = await createDiscoveryRegistry(undefined, { config });
const app = await createApp({ config, registry });
```

The portable lifecycle tracks synchronous callback scopes. Kit creates Node registries that retain callback ownership across an `await`.

## Browser support

The root takes the same portable path in Node and browser builds. It supports
in-memory registration and invocation, pluggable authorization, approval, and
schema validation. Use Kit for configuration files, filesystem discovery, and
system modules.

## Canonicalizing a bare name

Use `canonicalizeName()` for one CLI command, operation name, or label. It is
available from both Node and browser entry points and returns a structured result
for every string, without throwing. Non-ASCII input is rejected before trimming;
ASCII edge punctuation is trimmed, camel/Pascal case becomes snake case, and each
internal punctuation run becomes one underscore. Existing underscores remain.

```typescript
import { canonicalizeName, type CanonicalNameResult } from 'apcore-js';

const valid: CanonicalNameResult = canonicalizeName('  GetHTTPResponse!  ');
console.log(valid);
// { originalName: '  GetHTTPResponse!  ', canonicalName: 'get_http_response', error: null }

const invalid: CanonicalNameResult = canonicalizeName('7z');
console.log(invalid);
// { originalName: '7z', canonicalName: null, error: 'invalid_start' }

if (invalid.error !== null) {
  console.log(`Choose a different operation name: ${invalid.error}`);
}
```

Diagnostics are `empty_name`, `non_ascii`, `invalid_start`, and `name_too_long`.
A canonical segment starts with an ASCII lowercase letter and is at most 192
characters after conversion. The helper never invents a prefix or truncates a
name. Reservation and collisions are checked during registration; `system` alone
is a valid segment. This is not full module-ID normalization:
`normalizeToCanonicalId(localId, language)` retains its strict Algorithm A02
behavior and language-specific path separators.

## Quick Start

### Simplified Client (Recommended)

The `APCore` client provides a unified entry point that manages Registry and Executor for you:

```typescript
import { Type } from '@sinclair/typebox';
import { APCore } from 'apcore-js';

const client = new APCore();

// Register a module
const addition = client.module({
  id: 'math.add',
  description: 'Add two numbers',
  inputSchema: Type.Object({ a: Type.Number(), b: Type.Number() }),
  outputSchema: Type.Object({ sum: Type.Number() }),
  execute: (inputs) => ({ sum: (inputs.a as number) + (inputs.b as number) }),
});
await addition.registration;

// Call, validate, stream — all from one client
const result = await client.call('math.add', { a: 10, b: 5 });
// => { sum: 15 }

const preflight = await client.validate('math.add', { a: 10, b: 5 });
// => { valid: true, checks: [...], requiresApproval: false, errors: [] }
```

### Observe and change Registry state

A host can enable or disable a registered module directly through its Registry.
Each transition advances the slot generation and notifies local observers.

```typescript
client.registry.addObserver((event) => {
  console.log(event.eventType, event.moduleId, event.payload.generation);
});
client.registry.disable('math.add');
client.registry.enable('math.add');
```

Use `apcore-kit/ops` to expose governed system control modules and
`apcore-kit/runtime` for the host event bus.

### Advanced: Manual Registry + Executor

```typescript
import { Type } from '@sinclair/typebox';
import { FunctionModule, Registry, Executor } from 'apcore-js';

const greet = new FunctionModule({
  execute: (inputs) => ({ greeting: `Hello, ${inputs.name}!` }),
  moduleId: 'example.greet',
  inputSchema: Type.Object({ name: Type.String() }),
  outputSchema: Type.Object({ greeting: Type.String() }),
  description: 'Greet a user',
});

const registry = new Registry();
registry.register('example.greet', greet);

const executor = new Executor({ registry });
const result = await executor.call('example.greet', { name: 'World' });
// => { greeting: 'Hello, World!' }
```

## API Overview

| Class | Description |
|-------|-------------|
| `APCore` | High-level client for registering, calling, streaming, validating, listing, and describing modules |
| `Registry` | Module registration, lookup, listing, and lifecycle |
| `Executor` | Execution engine — call with middleware pipeline, ACL, approval |
| `Context` | Request context — trace ID, identity, call chain, cancel token |
| `Config` from `apcore-kit/config` | YAML and environment configuration with namespace registration |
| `ACL` from `apcore-kit/config` | Caller and target rules that plug into Core through `ACLAuthorizer` |
| `ExecutionPolicy` / `PolicyRule` | Execution-time governance overrides (#76) — force/exempt approval by ID pattern, `gateDestructive`, `strict` fail-closed |
| `Middleware` | Pipeline hooks — before/after/onError interception |
| `CircuitBreakerMiddleware` from `apcore-kit/runtime` | Per-module and caller circuit breaker with a configurable threshold and recovery window |
| `Observer` | In-memory registry and executor notifications. Use `EventEmitter` from `apcore-kit/runtime` for event delivery. |
| `AsyncTaskManager` from `apcore-kit/runtime` | Background tasks with asynchronous storage, retry with backoff, and opt-in retention cleanup |
| `renderPrometheusMetrics` from `apcore-kit/ops` | Prometheus text output from metrics and optional usage data |
| `InMemoryAuditStore` from `apcore-kit/ops` | Audit log for control calls with actor, action, and before/after values |

## Configuration

### Config Bus

`apcore-kit/config` loads YAML and environment overrides. Host packages can register namespaces with a prefix and defaults.

```typescript
import { Config } from 'apcore-kit/config';

// Register a namespace (class-level, shared across all Config instances).
// registerNamespace takes a single options object; `name` is a field on it.
Config.registerNamespace({
  name: 'myPlugin',
  envPrefix: 'MY_PLUGIN',
  defaults: { timeout: 5000, retries: 3 },
});

const config = Config.load('apcore.yaml');

// Dot-path access with namespace resolution
const timeout = config.get<number>('myPlugin.timeout');

// Full namespace subtree
const pluginConfig = config.namespace('myPlugin');

// Introspect registered namespaces
// => Array<{ name: string; envPrefix: string | null; hasSchema: boolean }>
const namespaces = Config.registeredNamespaces();
```

### Environment Variable Overrides

Merge priority (highest wins): **environment variables > config file > namespace defaults**.

Two prefix conventions are supported:

| Convention | Applies to | Example |
|------------|------------|---------|
| `APCORE_` + `KEY_PATH` | Legacy flat keys | `APCORE_EXECUTOR_DEFAULT__TIMEOUT=5000` |
| `APCORE_` + namespace prefix | apcore sub-package namespaces | `APCORE_OBS_REDACTION_REPLACEMENT='[hidden]'` |

Within the suffix, a single `_` maps to `.` (a path separator) and `__` maps to a
literal `_`. So `APCORE_EXECUTOR_DEFAULT__TIMEOUT` sets `executor.default_timeout`
— writing `APCORE_EXECUTOR_DEFAULT_TIMEOUT` would instead target the key
`executor.default.timeout`, which does not exist. This matches apcore-python and
apcore-rust.

Legacy `APCORE_*` overrides apply in namespace mode too: they are merged into the
`apcore` namespace (PROTOCOL_SPEC §9.6.2), so the example above also resolves via
`config.get('apcore.executor.default_timeout')`.

apcore pre-registers the following namespaces and env prefixes:

| Namespace | Env prefix | Wraps |
|-----------|-----------|-------|
| `observability` | `APCORE_OBSERVABILITY` | `observability.*` — tracing, metrics, logging, error_history, platform_notify |
| `obs` | `APCORE_OBS` | `obs.redaction.*` — `sensitive_keys`, `regex_patterns`, `replacement` |
| `sys_modules` | `APCORE_SYS` | `sys_modules.*` — health, manifest, usage, control, events |

> Namespace names are **snake_case**, matching apcore-python and the YAML config
> keys: use `config.namespace('sys_modules')`, not `'sysModules'`.

Sub-packages use their own `APCORE_` prefixed name (e.g. `APCORE_MCP` for apcore-mcp). The longest-prefix-match dispatch algorithm disambiguates correctly (`APCORE_OBS_*` vs `APCORE_OBSERVABILITY_*`).

### Hot Reload

`config.reload()` re-reads the source YAML, re-detects legacy/namespace mode, re-applies all namespace defaults and env overrides, re-validates, and re-reads any mounted files.

```typescript
const config = Config.load('apcore.yaml');
// ... runtime config change on disk ...
config.reload(); // picks up all changes
```

### YAML File Format

Configuration files support two modes. **Legacy mode** (no `apcore:` key) is fully backward compatible. **Namespace mode** is activated when an `apcore:` top-level key is present; each namespace occupies its own top-level section. The `_config` reserved namespace controls validation behavior.

```yaml
# Namespace mode
apcore:
  version: "1.0.0"

_config:
  strict: true

obs:
  redaction:
    sensitive_keys: ["*password*", "*token*"]
    replacement: "***REDACTED***"

myPlugin:
  timeout: 10000
  retries: 5
```

### Configuration keys that do nothing

Several deprecated keys remain accepted in `apcore.yaml` for compatibility (see `conformance/config_key_consumers.json` for the authoritative list) and emit deprecation warnings without taking effect:

```yaml
# None of the following keys in apcore.yaml has any effect.
logging:
  level: "info"              # inert — configure your host application's logger
  format: "json"             # inert

observability:
  metrics:
    enabled: true            # inert — construct MetricsCollector / MetricsMiddleware directly
    exporter: "prometheus"   # inert — use renderPrometheusMetrics + createPrometheusServer from apcore-kit

acl:
  default_effect: "deny"     # inert in apcore.yaml — declare default_effect in the ACL YAML file
  audit:
    enabled: true            # inert in apcore.yaml — configure audit in the ACL YAML file (spec §6.3.2)
    include_denied: true     # inert in apcore.yaml
    log_level: "info"        # inert in apcore.yaml
```

Tracing (`observability.tracing.*` — `enabled`, `strategy`, `sampling_rate`, `exporter`, `otlp_endpoint`) **is** live from `apcore.yaml` (PROTOCOL_SPEC §10.1.1), and ACL audit configuration **is** live in the `audit:` block of the ACL YAML file (PROTOCOL_SPEC §6.3.2). See [PROTOCOL_SPEC §9.2.4](https://apcore.apstack.org/spec/protocol-spec/#924-deprecated-configuration-keys).

There is a second, opposite trap. These keys are **not declared anywhere and read by nothing**,
so a configuration carrying them is *rejected* under `_config.strict: true` rather than merely
ignored:

| Not a key | Notes |
|-----------|-------|
| `observability.prometheus.*` | Configure HTTP listener options with `createPrometheusServer` from `apcore-kit`. |
| `observability.health.*` | Toolkit's Prometheus listener serves `/healthz` and `/readyz`. |
| `observability.redaction.*` | The **legacy** spelling. This SDK still reads `field_patterns` / `value_patterns` / `replacement` under it as a fallback, with a deprecation warning — but the key is undeclared, so strict mode rejects the document before the fallback can run. Write the canonical `obs.redaction.sensitive_keys` / `regex_patterns` / `replacement` instead; apcore-python does not honour the legacy spelling at all. |

### System Modules

`registerSysModules()` auto-registers the built-in `system.*` modules that let AI agents query, monitor, and control the apcore runtime. Enable them via `sys_modules.enabled: true` in config, and pass the optional hardening options for production use:

```typescript
import { InMemoryAuditStore, registerSysModules } from 'apcore-kit/ops';

const auditStore = new InMemoryAuditStore();

await registerSysModules(registry, { config, auditStore, failOnError: true });

// Available system modules:
// system.health.summary / system.health.module     — health status + error rates
// system.manifest.module / system.manifest.full    — module introspection
// system.usage.summary / system.usage.module       — call counts + latency trends
// system.control.update_config                     — hot-patch config values
// system.control.toggle_feature                    — disable/enable modules at runtime

// Query the audit log after control calls:
const entries = auditStore.query({ moduleId: 'system.control.update_config' });
// entries[0] = { timestamp, action, targetModuleId, actorId, actorType, traceId, change }
```

**Prometheus usage metrics** — use the Kit renderer for text output or `createPrometheusServer` from `apcore-kit/toolkit` for HTTP metrics and health endpoints.

```typescript
import { MetricsCollector, UsageCollector, renderPrometheusMetrics } from 'apcore-kit/ops';

const collector = new MetricsCollector();
const usageCollector = new UsageCollector();
const prometheusText = renderPrometheusMetrics(collector, usageCollector);
```

An app can subscribe directly to its Kit event emitter. A2A subscribers use `createA2AEventSubscriber` from `apcore-kit/a2a`.

### Bindings

`BindingLoader` registers modules from a YAML file instead of code — the
no-code integration path.

```yaml
# format-date.binding.yaml
spec_version: "1.0"
bindings:
  - module_id: "utils.format_date"
    # "<module path>:<exported symbol>". The module path goes to Node's
    # `import()` verbatim, so it must be a package specifier or an absolute
    # path — a bare relative name is NOT resolved against the YAML file.
    target: "/abs/path/to/format-date.ts:formatDateString"
    description: "Format a date string into a specified format"
    version: "1.0.0"
    auto_schema: true
```

```typescript
import { Executor, Registry } from 'apcore-js';
import { BindingLoader } from 'apcore-kit/toolkit';

const registry = new Registry();
const loader = new BindingLoader();
await loader.loadBindings('./format-date.binding.yaml', registry);
// Or every *.binding.yaml in a directory:
// await loader.loadBindingDir('./bindings', registry);

const executor = new Executor({ registry });
await executor.call('utils.format_date', {
  dateString: '2024-01-15',
  outputFormat: '%B %d, %Y',
});
```

The target is invoked as `func(inputs, context)`. Schemas come from one of four
mutually exclusive modes: inline `input_schema` / `output_schema`, an external
`schema_ref`, `auto_schema` (infers from the target module's exported
`inputSchema` / `outputSchema`), or — with none specified — a permissive
fallback. Pass `new BindingLoader({ trustedPackagePrefixes: [...] })` to refuse
importing any target outside an allowlist.

See [the Kit format-date example](https://github.com/apstack/apcore-kit/tree/main/typescript/examples/bindings/format-date) for a
runnable end-to-end binding.

### Execution policy

`ExecutionPolicy` (with `PolicyRule`) applies governance to **already-registered**
modules at execution time, without touching their code or annotations. It is
consulted by the approval gate (pipeline step 5).

```typescript
import { APCore, ExecutionPolicy, PolicyRule } from 'apcore-js';

const policy = new ExecutionPolicy(
  [
    new PolicyRule('orders.delete_*', {
      requiresApproval: true,
      reason: 'destructive order ops need human sign-off',
    }),
    // A rule can also exempt: requiresApproval: false.
    new PolicyRule('orders.read_*', { requiresApproval: false }),
  ],
  {
    // Defaults to true: any module annotated destructive: true needs approval.
    gateDestructive: true,
    // Defaults to true: fails CLOSED (ApprovalDeniedError) when approval is
    // required and no ApprovalHandler is configured. Set false to opt out.
    strict: true,
  },
);

const client = new APCore({ policy, approvalHandler });
// Runtime swap: executor.setPolicy(otherPolicy)
```

Pattern matching reuses the ACL wildcard semantics (Algorithm A08) and
specificity scoring (A10): the most specific matching rule wins, and on a tie the
more restrictive rule does.

An operator-authored YAML/JSON governance document loads via
`ExecutionPolicy.fromObject(parsed)`:

```yaml
gate_destructive: true
strict: true
rules:
  - pattern: "orders.delete_*"
    requires_approval: true
    reason: "destructive order operations need human sign-off"
```

Parsing is **strict**: unknown keys throw, and `gate_destructive` / `strict` must
be real booleans — a typo or a `"false"` string cannot silently disable a
control.

See [`examples/execution-policy.ts`](./examples/execution-policy.ts) for a
runnable end-to-end demo of all three behaviours.

### Error Codes

New error codes added in v0.15.0:

| Code | Description |
|------|-------------|
| `CONFIG_NAMESPACE_DUPLICATE` | `Config.registerNamespace()` called with an already-registered name |
| `CONFIG_NAMESPACE_RESERVED` | `Config.registerNamespace()` called with a reserved name (e.g. `_config`) |
| `CONFIG_ENV_PREFIX_CONFLICT` | Two namespaces declare the same `envPrefix` |
| `CONFIG_MOUNT_ERROR` | `config.mount()` cannot read or parse the external source |
| `CONFIG_BIND_ERROR` | `config.bind<T>()` or `config.getTyped<T>()` type guard fails |
| `ERROR_FORMATTER_DUPLICATE` | `ErrorFormatterRegistry.register()` called for an already-registered surface |

New error codes added in v0.20.0:

| Code | Description |
|------|-------------|
| `CIRCUIT_BREAKER_OPEN` | `CircuitBreakerMiddleware` short-circuited a call because the circuit is OPEN |
| `MODULE_RELOAD_CONFLICT` | Both `module_id` and `path_filter` supplied to `system.control.reload_module` |
| `SYS_MODULE_REGISTRATION_FAILED` | `registerSysModules()` with `failOnError: true` and a module failed to register |
| `MODULE_ID_CONFLICT` | Two classes in the same file produce the same module ID segment (`discoverMultiClass`) |
| `INVALID_SEGMENT` | A derived class segment does not match `^[a-z][a-z0-9_]*$` |
| `ID_TOO_LONG` | A derived module ID exceeds 192 characters |

### Event Type Canonical Names

apcore 0.15.0 resolved two event-type collisions in favor of dot-namespaced canonical
names. The legacy short-form aliases (`module_health_changed`, `config_changed`) were
emitted during the 0.15.x transition and have been removed as of 0.18.0.

| Event name | Meaning |
|------------|---------|
| `"apcore.module.toggled"` | Module enabled/disabled toggle |
| `"apcore.health.recovered"` | Error-rate recovery after spike |
| `"apcore.config.updated"` | Config key updated at runtime |
| `"apcore.module.reloaded"` | Module reloaded from disk |

Naming convention: `apcore.*` is reserved for core events. Adapter packages use their own prefix (`apcore-mcp.*`, `apcore-a2a.*`, `apcore-cli.*`).

---

## Examples

The `examples/` directory contains runnable demos:

---

### `simple-client` — APCore client with module registration and calls

Initializes an `APCore` client, registers modules inline, and calls them.

```typescript
import { Type } from '@sinclair/typebox';
import { APCore } from 'apcore-js';

const client = new APCore();

const addition = client.module({
  id: 'math.add',
  description: 'Add two integers',
  inputSchema: Type.Object({ a: Type.Number(), b: Type.Number() }),
  outputSchema: Type.Object({ sum: Type.Number() }),
  execute: (inputs) => ({ sum: (inputs.a as number) + (inputs.b as number) }),
});

const greeting = client.module({
  id: 'greet',
  description: 'Greet a user by name',
  inputSchema: Type.Object({
    name: Type.String(),
    greeting: Type.Optional(Type.String()),
  }),
  outputSchema: Type.Object({ message: Type.String() }),
  execute: (inputs) => ({
    message: `${(inputs.greeting as string) || 'Hello'}, ${inputs.name}!`,
  }),
});

await Promise.all([addition.registration, greeting.registration]);
const result = await client.call('math.add', { a: 10, b: 5 });
console.log(result); // { sum: 15 }

const greetResult = await client.call('greet', { name: 'Alice' });
console.log(greetResult); // { message: 'Hello, Alice!' }
```

---

### `greet` — Minimal FunctionModule

Demonstrates the core `FunctionModule` structure with TypeBox schemas.

```typescript
import { Type } from '@sinclair/typebox';
import { FunctionModule } from 'apcore-js';

export const greetModule = new FunctionModule({
  moduleId: 'greet',
  description: 'Greet a user by name',
  inputSchema: Type.Object({ name: Type.String() }),
  outputSchema: Type.Object({ message: Type.String() }),
  execute: (inputs) => ({ message: `Hello, ${inputs.name}!` }),
});
```

---

### `get-user` — Readonly + idempotent annotations

Shows behavioral annotations and simulated database lookup.

```typescript
import { Type } from '@sinclair/typebox';
import { FunctionModule, createAnnotations } from 'apcore-js';

const users: Record<string, { id: string; name: string; email: string }> = {
  'user-1': { id: 'user-1', name: 'Alice', email: 'alice@example.com' },
  'user-2': { id: 'user-2', name: 'Bob', email: 'bob@example.com' },
};

export const getUserModule = new FunctionModule({
  moduleId: 'user.get',
  description: 'Get user details by ID',
  inputSchema: Type.Object({ userId: Type.String() }),
  outputSchema: Type.Object({
    id: Type.String(),
    name: Type.String(),
    email: Type.String(),
  }),
  // `ModuleAnnotations` is a total interface — `createAnnotations()` fills the
  // rest (cacheable, cacheTtl, cacheKeyFields, paginated, paginationStyle,
  // extra) from `DEFAULT_ANNOTATIONS`. A partial object literal will not
  // compile.
  annotations: createAnnotations({
    readonly: true,
    destructive: false,
    idempotent: true,
    requiresApproval: false,
    openWorld: true,
    streaming: false,
  }),
  execute: (inputs) => {
    const user = users[inputs.userId as string];
    if (!user) {
      return { id: inputs.userId as string, name: 'Unknown', email: 'unknown@example.com' };
    }
    return { ...user };
  },
});
```

---

### `send-email` — Annotations, examples, and metadata

This module uses destructive annotations, `ModuleExample` for AI-perceivable documentation, and a schema marker for secret input redaction.

```typescript
import { Type } from '@sinclair/typebox';
import { FunctionModule, createAnnotations } from 'apcore-js';

export const sendEmailModule = new FunctionModule({
  moduleId: 'email.send',
  description: 'Send an email message',
  inputSchema: Type.Object({
    to: Type.String(),
    subject: Type.String(),
    body: Type.String(),
    // `x-sensitive: true` (or a `_secret_` field-name prefix) is what makes the
    // executor redact the value in captured inputs/outputs and logs.
    apiKey: Type.String({ 'x-sensitive': true }),
  }),
  outputSchema: Type.Object({
    status: Type.String(),
    messageId: Type.String(),
  }),
  tags: ['email', 'communication', 'external'],
  version: '1.2.0',
  metadata: { provider: 'example-smtp', maxRetries: 3 },
  annotations: createAnnotations({
    readonly: false,
    destructive: true,
    idempotent: false,
    requiresApproval: false,
    openWorld: true,
    streaming: false,
  }),
  examples: [
    {
      title: 'Send a welcome email',
      inputs: { to: 'user@example.com', subject: 'Welcome!', body: '...', apiKey: 'sk-xxx' },
      output: { status: 'sent', messageId: 'msg-12345' },
      description: 'Sends a welcome email to a new user.',
    },
  ],
  execute: (inputs) => {
    const hash = Math.abs(
      (inputs.to as string).split('').reduce((a, c) => a + c.charCodeAt(0), 0) % 100000,
    );
    const messageId = `msg-${String(hash).padStart(5, '0')}`;
    return { status: 'sent', messageId };
  },
});
```

---

### `decorated-add` — `module()` function for creating modules

```typescript
import { Type } from '@sinclair/typebox';
import { module } from 'apcore-js';

export const addModule = module({
  id: 'math.add',
  description: 'Add two integers',
  inputSchema: Type.Object({ a: Type.Number(), b: Type.Number() }),
  outputSchema: Type.Object({ sum: Type.Number() }),
  execute: (inputs) => ({ sum: (inputs.a as number) + (inputs.b as number) }),
});
```

## Development

```bash
# Install dependencies
npm install

# Type check
npm run typecheck

# Run tests
npm test

# Run tests in watch mode
npm run test:watch

# Build
npm run build
```

## Testing

- Core executor pipeline
- Schema validation (strict mode, type coercion)
- Middleware chain (ordering, transforms, error recovery, circuit breaker)
- ACL enforcement (patterns, conditions, identity types)
- Registry system (scanner, metadata, entry points, dependencies, multi-class discovery)
- Binding loader (YAML loading, target resolution, schema modes)
- Observability (tracing, BatchSpanProcessor, metrics, Prometheus export, structured logging with redaction)
- Sensitive-field redaction resolves local JSON Schema `$ref` pointers, anchors,
  and in-document embedded `$id` resources with scoped anchors, including recursive
  object/array schemas, positional items, declared legacy tuples and
  combinator branches. It preserves sibling `x-sensitive` markers, never fetches
  external schemas or files, and leaves the original values and schema unchanged.
- Event system (circuit breaker wrapper, subscriber types, filter/file/stdout)
- System modules (health, manifest, usage, control, audit trail, overrides persistence, Prometheus usage metrics)
- Async tasks (pluggable store, retry backoff, reaper)
- Cross-language conformance suite (`tests/conformance.test.ts`) — canonical JSON fixtures from `apcore/conformance/fixtures/` run identically across Python, TypeScript, and Rust SDKs

## Links

- **Documentation:** [https://apcore.apstack.org/getting-started/](https://apcore.apstack.org/getting-started/)
- **Specification:** [https://github.com/apstack/apcore](https://github.com/apstack/apcore)
- **GitHub:** [TypeScript SDK source](https://github.com/apstack/apcore/tree/main/typescript)
- **npm:** [https://www.npmjs.com/package/apcore-js](https://www.npmjs.com/package/apcore-js)
- **Issues:** [GitHub Issues](https://github.com/apstack/apcore/issues)

## License

Apache-2.0

### Cancellation and execution cleanup

`CancelToken.cancel()` and executor timeouts interrupt the caller promptly. A
module's asynchronous `finally` block can still be running after that interruption.
Lifecycle owners can `await token.drain()` after stopping new work to join actual
module execution and finalizers, including child scopes. Call `drain()` from the
owner, never from a module tracked by the same token. A module that ignores
cancellation can keep graceful drain pending.

The Kit runtime's `AsyncTaskManager.shutdown()` joins its workers even when their records are already
cancelled or reclaimed, retains concurrency capacity until physical execution
finishes, and joins an in-flight reaper sweep. Store errors are reported after
owned work settles. This cleanup capability is additive; ordinary cancellation and
execution deadlines retain their prompt response behavior.
