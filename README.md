<div align="center">
  <img src="./apcore-logo.svg" alt="apcore logo" width="200"/>
</div>

# apcore — AI-Perceivable Core

> **Define once. Govern every call.**
>
> An embeddable, cross-language standard library for application capabilities that agents and code can call.

**[Documentation](https://apcore.apstack.org/)** · [Why apcore?](./docs/POSITIONING.md) · [Getting Started](./docs/getting-started.md) · [Protocol Specification](./docs/spec/protocol-spec.md)

[![License](https://img.shields.io/badge/License-Apache_2.0-blue.svg)](https://opensource.org/licenses/Apache-2.0)
[![OpenSSF Best Practices](https://www.bestpractices.dev/projects/12294/badge)](https://www.bestpractices.dev/projects/12294)

**MCP tells an agent what it *can* call. apcore decides whether *this* call — with these arguments, by this identity — should run at all, and leaves evidence that it did.**

---

## Where apcore Fits (Use Cases)

Use apcore when agents, APIs, and CLIs need to invoke the same application operations with shared validation and governance. Explore the [use cases](./docs/index.md#where-apcore-fits-use-cases).

```text
Application code and framework endpoints
                    │
                    ▼
┌───────────────────────────────────────────────┐
│ apcore capability definition and runtime      │
│                                               │
│ schema · annotations · identity · Authorizer  │
│ approval · typed hooks · execution · audit    │
└───────────────────────────────────────────────┘
                    │
                    ▼
┌──────────┬──────────┬──────────┬──────────────┐
│ MCP      │ A2A      │ CLI      │ HTTP / code  │
│ adapter  │ adapter  │ adapter  │ integrations │
└──────────┴──────────┴──────────┴──────────────┘
```

---

## What It Looks Like

Run the [governed module walkthrough](./docs/getting-started.md#2-your-first-governed-module) in Python, TypeScript, or Rust.

---

## Install

This repository contains the protocol specification, JSON Schemas, cross-language conformance fixtures, and three independently published SDKs (current versions live on the [documentation home](./docs/index.md)):

| Language | Install | Source |
|---|---|---|
| Python | `pip install apcore` | [Python SDK](./python/) |
| TypeScript | `npm install apcore-js` | [TypeScript SDK](./typescript/) |
| Rust | `cargo add apcore` | [Rust SDK](./rust/) |

Need the Toolkit or the MCP, A2A, and CLI adapters? Install [APCore Kit](https://github.com/apstack/apcore-kit) (`apcore-kit` in all three registries). It ships those components and re-exports this SDK as `core` — `apcore_kit.core` in Python, `apcore-kit/core` in TypeScript, `apcore_kit::core` in Rust — so one dependency reaches both the runtime and the adapters. The re-export is the same Core, not a copy, and importing `apcore` directly keeps working.

---

## What apcore Enforces

| Pillar | What it does | Learn more |
|---|---|---|
| **Machine-readable contracts** | Every module declares a `description`, `input_schema`, and `output_schema` (JSON Schema Draft 2020-12), enforced before execution and before output publication. | [Schema System](./docs/features/schema-system.md) · [Module Interface](./docs/features/module-interface.md) |
| **Runtime governance** | Behavioral flags, two-phase `Authorizer` (with YAML ACL in `apcore-kit/config`), snapshot-bound single-use approval gates, `CallBudget`, and call-chain guards. | [Core Executor](./docs/features/core-executor.md) · [Approval System](./docs/features/approval-system.md) · [Security Setup](./docs/spec/security-considerations.md#2-detailed-threats-and-mitigations) |
| **Reuse across surfaces** | Call modules directly from code or project them via the independently versioned MCP, A2A, and CLI adapters in APCore Kit (`apcore-kit[mcp]`, `[a2a]`, `[cli]`) and HTTP framework integrations (`fastapi-apcore`, `django-apcore`, `flask-apcore`, `nestjs-apcore`, `express-apcore`, `hono-apcore`, `axum-apcore`). | [APCore Kit](https://github.com/apstack/apcore-kit) · [Adapter Development](./docs/guides/adapter-development.md) |
| **Evidence & recovery** | W3C trace propagation, `x-sensitive` redaction, two-phase `AuditSink`, typed execution hooks (`Normalizer`, `AdmissionGuard`, `ResourceFactory`, `UnitOfWorkFactory`, `Observer`), `InvocationOutcome`, and structured errors with `retryable` and `ai_guidance`. | [Observability](./docs/features/observability.md) · [Error System](./docs/features/error-system.md) · [Execution Pipeline](./docs/features/execution-pipeline.md) |

### When to use apcore — and when not to

- **Skip apcore** if you only need a single standalone MCP server or script with no shared permission, approval, or audit rules — use the protocol SDK directly.
- **Use apcore** when the same application capability is called from multiple places (code, HTTP, CLI, MCP, A2A) and validation, ACL, approval, and audit behavior must stay identical everywhere.

See [Positioning](./docs/POSITIONING.md) for a detailed comparison with MCP/A2A and an incremental adoption path.

---

## Documentation

| New to apcore? | Building with apcore | Reference, specification & AI agents |
|---|---|---|
| [Why apcore?](./docs/POSITIONING.md) — problem, diagram, vs MCP/A2A | [Guides & Cookbooks](./docs/guides/index.md) — modules, schemas, governance, approval flows, existing projects | [Feature Reference](./docs/features/index.md) — one page per runtime subsystem |
| [Getting Started](./docs/getting-started.md) — 5-minute governed walkthrough | [Runtime Profiles](./docs/guides/runtime-profiles.md) — `apcore` in-memory vs. `apcore-kit` host assembly | [Architecture](./docs/architecture.md) — layers, invariants, and the fixed 11-step PEP |
| [Core Concepts](./docs/concepts.md) — mental model of the runtime | [Troubleshooting](./docs/guides/troubleshooting.md) — FAQ and error-code fixes | [Protocol Specification](./docs/spec/index.md) — normative spec, 0.35 contracts, conformance |
| [Glossary](./docs/glossary.md) — key terms on one page | | [llms.txt](./llms.txt) · [Agent Skill](./skills/apcore/SKILL.md) · [CHANGELOG](./CHANGELOG.md) |

Project documents: [Scope](./SCOPE.md) · [Roadmap](./ROADMAP.md) · [Adopters](./ADOPTERS.md) · [Governance](./GOVERNANCE.md) · [Maintainers](./MAINTAINERS.md) · [Security](./SECURITY.md) · [Code of Conduct](./CODE_OF_CONDUCT.md)

---

## Contributing

Questions and ideas go to [GitHub Discussions](https://github.com/apstack/apcore/discussions). Specification feedback, new SDKs, adapters, and documentation fixes are welcome — read [CONTRIBUTING.md](./CONTRIBUTING.md) first. Never report a vulnerability in a public issue; follow [SECURITY.md](./SECURITY.md).

## License

Apache 2.0
