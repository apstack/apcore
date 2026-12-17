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

```bash
npm install apcore-js
```

## Quick start

Register a refund capability, check that it requires approval, then run it with
an in-memory approval handler. The final call verifies that validation rejects
a zero amount. Use automatic approval only for local demonstrations.

<!-- executable-example: quick-start -->

```typescript
import assert from 'node:assert/strict';
import {
  APCore,
  AllowAllAuthorizer,
  ApprovalDeniedError,
  InMemoryApprovalHandler,
  InMemoryAuditSink,
  SchemaValidationError,
  createAnnotations,
} from 'apcore-js';

const authorizer = new AllowAllAuthorizer();
const auditSink = new InMemoryAuditSink();
const client = new APCore({ authorizer, auditSink });

await client.register('billing.refund', {
  description: 'Issue a refund for an order',
  annotations: createAnnotations({ destructive: true }),
  inputSchema: {
    type: 'object',
    properties: {
      order_id: { type: 'string' },
      amount_cents: { type: 'integer', minimum: 1 },
    },
    required: ['order_id', 'amount_cents'],
  },
  outputSchema: {
    type: 'object',
    properties: {
      refunded: { type: 'string' },
      amount_cents: { type: 'integer' },
    },
    required: ['refunded', 'amount_cents'],
  },
  execute: (inputs: Record<string, unknown>) => ({
    refunded: inputs.order_id as string,
    amount_cents: inputs.amount_cents as number,
  }),
});

// 1. Destructive modules fail closed until an approval handler is attached.
await assert.rejects(
  () => client.call('billing.refund', { order_id: 'ord-1', amount_cents: 2500 }),
  ApprovalDeniedError,
);

// 2. Configure approval for calls through the same registry.
const reviewed = new APCore({
  registry: client.registry,
  authorizer,
  auditSink,
  approvalHandler: new InMemoryApprovalHandler('approved'),
});

// 3. Valid calls run and return validated output.
const result = await reviewed.call('billing.refund', { order_id: 'ord-1', amount_cents: 2500 });
assert.deepEqual(result, { refunded: 'ord-1', amount_cents: 2500 });
console.log(result);

// 4. Invalid inputs are rejected before your function ever executes.
await assert.rejects(
  () => reviewed.call('billing.refund', { order_id: 'ord-1', amount_cents: 0 }),
  SchemaValidationError,
);
```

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

## More examples

### Typed schemas

Install `@sinclair/typebox` for the following TypeBox examples.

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

## Governance

### Execution policy

`ExecutionPolicy` (with `PolicyRule`) applies governance to **already-registered**
modules at execution time, without touching their code or annotations. It is
consulted by the approval gate (pipeline step 7).

```typescript
import { APCore, ExecutionPolicy, PolicyRule } from 'apcore-js';

const policy = new ExecutionPolicy(
  [
    new PolicyRule('orders.delete_*', {
      requiresApproval: true,
      reason: 'destructive order ops need human sign-off',
    }),
    // This rule adds no approval requirement of its own.
    new PolicyRule('orders.read_*', { requiresApproval: false }),
  ],
  {
    // Defaults to true: any module annotated destructive: true needs approval.
    gateDestructive: true,
    // Defaults to true: fails CLOSED (ApprovalDeniedError) when approval is
    // required and no ApprovalHandler is configured.
    strict: true,
  },
);

const client = new APCore({ policy });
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

### Versioned calls and streams

Pass the same fourth argument to `entry.preflight(moduleId, inputs, context, version)`
and `entry.call(moduleId, inputs, context, version)` to check and execute the
same version. Execution evaluates authorization again. A bound entry created
with the Core `Executor` also supports `streamWithCompletion`. Read its
`chunks` iterator and await `completion` for the terminal outcome.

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
- Authorization, approval, audit and cancellation
- Registry generation changes, version selection and active leases
- Sensitive-field redaction resolves local JSON Schema `$ref` pointers, anchors,
  and in-document embedded `$id` resources with scoped anchors, including recursive
  object/array schemas, positional items, declared legacy tuples and
  combinator branches. It preserves sibling `x-sensitive` markers, never fetches
  external schemas or files, and leaves the original values and schema unchanged.
- Cross-language conformance against shared fixtures in `conformance/fixtures/`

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
