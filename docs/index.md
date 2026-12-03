---
description: "apcore is an embeddable microframework for application capabilities that agents and code can call."
---

# apcore

> **Define once. Govern every call.**
>
> An embeddable microframework for application capabilities that agents and code can call.

**MCP tells an agent what it *can* call. apcore decides whether *this* call — with these arguments, by this identity — should run at all, and leaves evidence that it did.**

<span id="start-here"></span> <span id="documentation"></span> <span id="adoption-path"></span>

## Choose Your Path

### New to apcore? Start here

If you are evaluating apcore or integrating your first capability, follow these pages in order:

1. **[Why apcore? (Positioning)](POSITIONING.md)** — the problem apcore solves, where it sits in your stack, and when to use it vs. a protocol SDK directly.
2. **[Getting Started](getting-started.md)** — install an SDK and run your first governed module with schema validation and destructive-action approval in 5 minutes.
3. **[Core Concepts](concepts.md)** — modules, schemas, annotations, context, ACL, and the execution pipeline.
4. **[Glossary](glossary.md)** — every apcore term defined on a single page.

### Experienced developers & SDK implementers

Jump directly to task guides, subsystem references, or the normative specification:

- **[Guides & Cookbooks](guides/index.md)** — creating modules, schema design, ACL setup, approval flows, streaming, testing, and [integrating existing projects](guides/integrating-existing-projects.md).
- **[Architecture](architecture.md)** — technical layers, system invariants, and the 11-step execution pipeline.
- **[Feature Reference](features/index.md)** — API and behavior reference for each runtime subsystem.
- **[Protocol Specification](spec/index.md)** — normative RFC 2119 spec, conformance fixtures, type mapping, algorithms, and decision records.
- **[Troubleshooting](guides/troubleshooting.md)** — common pitfalls and error-code lookup.

---

## Where apcore Fits (Use Cases)

- **Customer support copilots** can look up orders and request approval for refunds.
- **Existing backends** can expose selected operations to agents while sharing validation and approval policy with HTTP and CLI callers that use the same Executor.
- **Internal automation** can apply access rules and trace nested calls across modules.
- **Multi-language services** can share module IDs, JSON Schema contracts, and structured errors across Python, TypeScript, and Rust.

ACL checks run when the Executor has an attached ACL and its strategy includes `acl_check`. Use `default_effect: deny` as the fallback for unmatched calls in the [ACL ruleset](guides/acl-configuration.md).

## What It Looks Like

In the [three-language Getting Started walkthrough](getting-started.md#2-your-first-governed-module), a refund is blocked until an approval handler is configured. The example then runs a valid call and shows how schema validation rejects a zero-cent refund.

---

## Surface Adapters

apcore defines and governs the capability; independently versioned adapters project registered modules onto external surfaces:

- `apcore-mcp` — expose modules as MCP tools
- `apcore-a2a` — expose modules as A2A skills and Agent Card metadata
- `apcore-cli` — map modules to CLI commands and arguments
- Framework integrations (`fastapi-apcore`, `django-apcore`, `flask-apcore`, `nestjs-apcore`, `express-apcore`, `hono-apcore`, `axum-apcore`) — bind HTTP endpoints to modules

Use a protocol SDK directly when a single protocol surface is all you need. Use apcore when validation, access, approval, and audit semantics must stay consistent across callers or surfaces.

---

## Current Versions

| Component | Package | Stable | In development |
|---|---|---|---|
| Protocol specification | — | [`1.66.0`](https://github.com/apstack/apcore/blob/v0.33.0/docs/spec/protocol-spec.md) | [`2.0.0` draft revision 5](spec/protocol-spec.md) |
| Python SDK | `apcore` | `0.34.0` | `0.34.1` |
| TypeScript SDK | `apcore-js` | `0.34.0` | `0.34.1` |
| Rust SDK | `apcore` | `0.34.0` | `0.34.1` |

The Core SDKs in the `0.34.x` line implement the protocol `2.0.0` draft. Surface adapters (`apcore-mcp`, `apcore-a2a`, `apcore-cli`, `apcore-toolkit`) are versioned independently and declare the core range they support in their package metadata.

---

## Project

[Scope](SCOPE.md) · [Roadmap](https://github.com/apstack/apcore/blob/main/ROADMAP.md) · [Adopters](https://github.com/apstack/apcore/blob/main/ADOPTERS.md) · [Changelog](https://github.com/apstack/apcore/blob/main/CHANGELOG.md) · [Governance](https://github.com/apstack/apcore/blob/main/GOVERNANCE.md)
