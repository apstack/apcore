---
description: "Task-oriented apcore user guides arranged from beginner foundations to production governance, integration, cookbooks, and troubleshooting."
---

# User Guides

> Practical, task-oriented guides for Python, TypeScript, and Rust — arranged from getting your first modules working to production integration.

If you have not run your first module yet, start with [Getting Started](../getting-started.md) and [Core Concepts](../concepts.md).

<span id="foundations"></span> <span id="learning-path"></span>

## 1. Start Building (Foundations)

Read these first to build clean, well-typed, well-tested modules:

- [Creating Modules](./creating-modules.md) — Start with `@client.module` functions, wrap existing methods, use zero-code YAML bindings, or scale to class-based discovery
- [Schema Definition](./schema-definition.md) — Input/output constraints, nested models, `x-sensitive` redaction, and AI-friendly descriptions
- [Testing Modules](./testing-modules.md) — Unit, schema, approval, and integration testing

<span id="governance"></span>

## 2. Add Governance & Observability

Turn on safety guardrails and operational visibility before exposing modules to agents or external callers:

- [Cookbook — Approval Flow](./cookbook-approval-flow.md) — Gate destructive or sensitive modules behind a policy or human reviewer
- [ACL Configuration](./acl-configuration.md) — Default-deny `caller_id → target_id` rules (`apcore-kit/config`) wired into Core's two-phase `Authorizer`
- [Migrate Middleware to Typed Hooks](./middleware.md) — Move legacy `before` / `after` / `on_error` middleware to `Normalizer`, `AdmissionGuard`, `ResourceFactory`, `UnitOfWorkFactory`, and `Observer`
- [Cookbook — Observability](./cookbook-observability.md) — W3C tracing, structured logging, and `x-sensitive` field redaction

<span id="integration"></span>

## 3. Production & Existing Projects (Developers)

Integrate apcore into existing services, multi-language stacks, or custom protocol adapters:

- [Integrating Existing Projects](./integrating-existing-projects.md) — Adopt apcore alongside existing HTTP routes and correlate request IDs with `trace_id`
- [Runtime Profiles](./runtime-profiles.md) — Choose between pure-memory Core (`apcore`) and host assembly (`apcore-kit`)
- [Python Golden Path](https://github.com/apstack/apcore/tree/main/examples/python/golden-path) — End-to-end runnable example calling the same governed module from Python and MCP
- [Multi-Language](./multi-language.md) — Share YAML schemas and canonical module IDs across Python, TypeScript, and Rust
- [Adapter Development](./adapter-development.md) — Build a surface adapter or web-framework integration

<span id="cookbooks"></span>

## 4. Focused Cookbooks

Short, end-to-end recipes for specific runtime patterns (they link to [Feature Reference](../features/index.md) instead of repeating it):

| Recipe | What it covers |
|---|---|
| [Approval Flow](./cookbook-approval-flow.md) | Immediate policy approval (Phase A) and async `pending` / `_approval_token` resume (Phase B) |
| [Cancellation](./cookbook-cancellation.md) | Cooperative cancellation of long-running modules with `cancel_token` |
| [Streaming](./cookbook-streaming.md) | Producing and consuming incremental chunks with `stream()` |
| [Observability](./cookbook-observability.md) | Tracing, redacted structured logs, and testing redaction |

<span id="troubleshooting"></span>

## 5. When Something Goes Wrong

- [Troubleshooting](./troubleshooting.md) — Frequently asked questions, error-code → cause → fix table, and diagnostic commands

---

Looking for complete API contracts and internal runtime behavior? See the [Feature Reference](../features/index.md) or [Protocol Specification](../spec/index.md).
