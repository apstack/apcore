---
description: "apcore is an embeddable, cross-language standard library for application capabilities that agents and code can call."
---

<div class="apcore-hero" markdown>

[APStack Ecosystem · Python · TypeScript · Rust](https://www.apstack.org/){ .apcore-hero__eyebrow }

# apcore

**Define once. Govern every call.**
{: .apcore-hero__tagline }

An embeddable, cross-language standard library for application capabilities that agents and code can call. **MCP tells an agent what it *can* call. apcore decides whether *this* call — with these arguments, by this identity — should run at all, and leaves evidence that it did.**
{: .apcore-hero__lead }

[Get Started](getting-started.md){ .md-button .md-button--primary }
[Why apcore?](POSITIONING.md){ .md-button }
[APCore Kit ↗](https://apcore-kit.apstack.org/){ .md-button }
{: .apcore-hero__actions }

</div>

<span id="start-here"></span> <span id="documentation"></span> <span id="adoption-path"></span>

## Choose Your Path

### New to apcore? Start here

If you are evaluating apcore or integrating your first capability, follow these pages in order:

<div class="grid cards" markdown>

-   :material-compass-outline:{ .lg .middle } **1. Why apcore? (Positioning)**

    ---

    The problem apcore solves, where it sits in your stack, and when to use it vs. a protocol SDK directly.

    [:octicons-arrow-right-24: Read Positioning](POSITIONING.md)

-   :material-rocket-launch-outline:{ .lg .middle } **2. Getting Started**

    ---

    Install an SDK and run your first governed module with schema validation and destructive-action approval in 5 minutes.

    [:octicons-arrow-right-24: Start in 5 minutes](getting-started.md)

-   :material-cube-outline:{ .lg .middle } **3. Core Concepts**

    ---

    Modules, schemas, behavioral annotations, context, two-phase authorization, approval, and the fixed 11-step execution pipeline.

    [:octicons-arrow-right-24: Learn Core Concepts](concepts.md)

-   :material-book-alphabet:{ .lg .middle } **4. Glossary**

    ---

    Every apcore term and contract concept defined concisely on a single page.

    [:octicons-arrow-right-24: Browse Glossary](glossary.md)

</div>

### Experienced developers & SDK implementers

Jump directly to task guides, subsystem references, or the normative specification:

<div class="grid cards" markdown>

-   :material-book-open-page-variant-outline:{ .lg .middle } **Guides & Cookbooks**

    ---

    Creating modules, schema design, ACL setup, approval flows, streaming, testing, and [integrating existing projects](guides/integrating-existing-projects.md).

    [:octicons-arrow-right-24: Browse Guides](guides/index.md)

-   :material-sitemap-outline:{ .lg .middle } **Architecture**

    ---

    Technical layers, system invariants, and the fixed 11-step governed execution pipeline.

    [:octicons-arrow-right-24: View Architecture](architecture.md)

-   :material-cogs:{ .lg .middle } **Feature Reference**

    ---

    API and behavior reference for every runtime subsystem across Python, TypeScript, and Rust.

    [:octicons-arrow-right-24: Explore Features](features/index.md)

-   :material-file-document-check-outline:{ .lg .middle } **Protocol Specification**

    ---

    Normative RFC 2119 spec, conformance fixtures, type mapping, algorithms, and decision records.

    [:octicons-arrow-right-24: Read Specification](spec/index.md)

-   :material-wrench-outline:{ .lg .middle } **Troubleshooting**

    ---

    Common integration pitfalls and structured error-code lookup.

    [:octicons-arrow-right-24: Troubleshoot](guides/troubleshooting.md)

-   :material-robot-outline:{ .lg .middle } **AI Agents & LLM Ingestion**

    ---

    Compact index (`/llms.txt`), full Markdown bundle (`/llms-full.txt`), canonical Draft 2020-12 JSON Schemas, and an installable [Agent Skill](skills.md).

    [:octicons-arrow-right-24: Read llms.txt](https://apcore.apstack.org/llms.txt) · [:octicons-arrow-right-24: Install the Agent Skill](skills.md)

</div>

### Core (`apcore`) vs. Host Suite (`apcore-kit`)

| Need | Package | What you get |
|---|---|---|
| Pure-memory capability standard & governed runtime (domain logic, libraries, tests, browser/edge) | **`apcore`** (`apcore-js` in TS) | `APCore`, `Registry`, `Executor`, schemas, two-phase `Authorizer`, `ApprovalHandler`, `AuditSink`, `BoundEntry`, `InvocationOutcome`, typed hooks |
| YAML config/ACL, filesystem discovery, async tasks, `system.*` ops, MCP/A2A/CLI adapters | **`apcore-kit`** | Re-exports `apcore` as `core` and adds opt-in `config`, `runtime`, `ops`, `toolkit`, `app`, `mcp`, `a2a`, `cli` |

---

## Where apcore Fits (Use Cases)

<div class="grid cards" markdown>

-   :material-headset:{ .lg .middle } **Customer support copilots**

    ---

    Look up orders and require explicit approval before executing destructive actions like refunds.

-   :material-server-security:{ .lg .middle } **Existing backends**

    ---

    Expose selected operations to agents while sharing validation and approval policy with HTTP and CLI callers through the same Executor.

-   :material-graph-outline:{ .lg .middle } **Internal automation**

    ---

    Apply default-deny access rules and trace nested calls across modules with end-to-end context propagation.

-   :material-translate:{ .lg .middle } **Multi-language services**

    ---

    Share module IDs, JSON Schema contracts, and structured errors across Python, TypeScript, and Rust.

</div>

Authorization runs through Core's two-phase `Authorizer` (Steps 3 and 6). For YAML rule files with `default_effect: deny`, wire `apcore-kit/config`'s ACL engine as your `Authorizer` (see the [ACL Configuration Guide](guides/acl-configuration.md)).

## What It Looks Like

In the [three-language Getting Started walkthrough](getting-started.md#2-your-first-governed-module), a refund is blocked until an approval handler is configured. The example then runs a valid call and shows how schema validation rejects a zero-cent refund.

---

## Surface Adapters

apcore defines and governs the capability; [APCore Kit](https://apcore-kit.apstack.org/) projects registered modules onto external surfaces. One `apcore-kit` package per language ships the Toolkit and the MCP, A2A, and CLI adapters, and re-exports apcore as `core` (`apcore_kit.core`, `apcore-kit/core`, `apcore_kit::core`), so a single dependency reaches both the runtime and the adapters:

<div class="grid cards" markdown>

-   :material-connection:{ .lg .middle } **MCP**

    ---

    Expose registered modules as MCP tools with identical schema and governance semantics. Install `apcore-kit[mcp]`.

    [:octicons-arrow-right-24: MCP Docs ↗](https://apcore-kit.apstack.org/mcp/)

-   :material-robot-outline:{ .lg .middle } **A2A**

    ---

    Project modules as A2A skills and Agent Card metadata for agent-to-agent interoperability. Install `apcore-kit[a2a]`.

    [:octicons-arrow-right-24: A2A Docs ↗](https://apcore-kit.apstack.org/a2a/)

-   :material-console-line:{ .lg .middle } **CLI**

    ---

    Map modules directly to command-line commands, options, and structured output. Install `apcore-kit[cli]`.

    [:octicons-arrow-right-24: CLI Docs ↗](https://apcore-kit.apstack.org/cli/)

-   :material-api:{ .lg .middle } **Framework integrations**

    ---

    Bind HTTP endpoints to modules via `fastapi-apcore`, `django-apcore`, `flask-apcore`, `nestjs-apcore`, `express-apcore`, `hono-apcore`, and `axum-apcore`. The Toolkit they build on ships in `apcore-kit`.

    [:octicons-arrow-right-24: Toolkit Docs ↗](https://apcore-kit.apstack.org/toolkit/)

</div>

Use a protocol SDK directly when a single protocol surface is all you need. Use apcore when validation, access, approval, and audit semantics must stay consistent across callers or surfaces.

---

## Current Versions

| Component | Version documented here | Package registry |
|---|---|---|
| Protocol specification | [`2.0.0` draft revision 8](spec/protocol-spec.md) | — |
| Python SDK | `0.35.0` | [`apcore` on PyPI](https://pypi.org/project/apcore/) |
| TypeScript SDK | `0.35.0` | [`apcore-js` on npm](https://www.npmjs.com/package/apcore-js) |
| Rust SDK | `0.35.0` | [`apcore` on crates.io](https://crates.io/crates/apcore) |

The package registries show which versions are available to install. For
applications pinned to `0.34.1`, use the [tagged documentation](https://github.com/apstack/apcore/tree/v0.34.1/docs).

[APCore Kit](https://apcore-kit.apstack.org/) provides the host layers and the MCP,
A2A, and CLI adapters. It re-exports Core and declares its compatibility in
its own package metadata.

---

## Project

[APStack Website](https://www.apstack.org/) · [APCore Kit](https://apcore-kit.apstack.org/) · [Scope](SCOPE.md) · [Roadmap](https://github.com/apstack/apcore/blob/main/ROADMAP.md) · [Adopters](https://github.com/apstack/apcore/blob/main/ADOPTERS.md) · [Changelog](https://github.com/apstack/apcore/blob/main/CHANGELOG.md) · [Governance](https://github.com/apstack/apcore/blob/main/GOVERNANCE.md)
