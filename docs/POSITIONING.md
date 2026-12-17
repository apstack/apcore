---
description: "How apcore, a pure-memory embeddable capability standard library + reference runtime, governs application capabilities consistently across code, CLI, HTTP, MCP, and A2A surfaces."
---

# apcore Positioning

`apcore` is an **embeddable, protocol-neutral capability standard library with a reference runtime** for application capabilities that code and AI agents can call. It pairs a language-agnostic module standard with an in-memory Policy Enforcement Point (PEP) runtime across Python, TypeScript, and Rust.

Applications embed `apcore` directly inside their domain layer and can compose
[`apcore-kit`](https://apcore-kit.apstack.org/) at the host boundary for host
configuration, runtime services, and the CLI, MCP, and A2A adapters.

## The Problem apcore Owns

Agents and operators can rely on application capabilities only when four concerns remain aligned at the execution boundary:

1. the input and output schema contract;
2. the behavioral meaning of the operation (`readonly`, `destructive`, `idempotent`, `requires_approval`, `open_world`);
3. the rules deciding whether a specific principal and validated argument set may execute or requires human approval; and
4. the redacted, traceable evidence produced before and after execution.

Transport servers can publish tools, and client frameworks can prompt for approvals, but each surface still has to enforce or re-implement runtime rules. Application teams need one capability definition to behave identically when called from direct code, a native CLI, an HTTP endpoint, MCP, or A2A.

`apcore` owns that **app-inside execution boundary**: define a capability once, validate its contract, enforce two-phase authorization and approval, run typed execution hooks, execute the implementation, validate and redact the output, and emit traceable audit evidence.

## Where apcore Sits

```text
Application domain logic, libraries, plugins, and edge application nodes
                              │
                              ▼
┌──────────────────────────────────────────────────────────┐
│ apcore (pure-memory, zero-I/O governance standard library + reference runtime)    │
│                                                          │
│ schema · annotations · identity · two-phase Authorizer   │
│ approval · typed hooks · redaction · unified audit       │
└─────────────────────────────┬────────────────────────────┘
                              │
             ┌────────────────┴────────────────┐
             ▼                                 ▼
┌─────────────────────────────────┐  ┌───────────────────────────┐
│ apcore-kit (host assembly)      │  │ Direct code & independent │
│ core · config · runtime · ops   │  │ HTTP / agent framework    │
│ toolkit · packs · app           │  │ integrations              │
├──────────┬──────────┬───────────┤  └───────────────────────────┘
│ MCP      │ A2A      │ CLI       │
│ adapter  │ adapter  │ adapter   │
└──────────┴──────────┴───────────┘
```

Diverse host archetypes build on this execution boundary: subprocess and CLI governance hosts, multi-surface workflow and task orchestrators, CLI+MCP developer tools, and HTTP-framework web applications — projecting the same governed capabilities without duplicating policy logic.

## What apcore Enforces

### Required capability contract

Every module defines a description plus Draft 2020-12 JSON `input_schema` and `output_schema`. The governed executor validates inputs and outputs against those schemas, giving callers and tests a machine-readable contract.

<span id="runtime-governance"></span>

### App-inside runtime governance

Behavioral annotations (`readonly`, `destructive`, `idempotent`, `requires_approval`, `open_world`) combine with `Identity`, delegation scope, access control, approval gates, `CallBudget`, and call-chain guards to enforce execution decisions before business logic runs. These checks use the two-phase `Authorizer` and single-use final-snapshot approval binding defined in [0.35 Core Contracts §2](spec/0.35-core-contracts.md#2-p0-1-two-phase-authorization-pep-pipeline-and-final-snapshot-approval-binding).

<span id="consistent-execution"></span>

### Multi-surface consistency

The governed executor applies the [fixed PEP sequence](spec/0.35-core-contracts.md#23-normative-pep-execution-sequence)
to every invocation. Hosts route each exposed entry point through that executor.

### Operational evidence

Core provides W3C `trace_id` propagation, structured `ModuleError` diagnostics,
`x-sensitive` redaction, [unified audit](spec/0.35-core-contracts.md#3-p0-2-unified-audit-contract-and-real-side-effect-failure-semantics),
and opt-in [in-memory perception](spec/0.35-core-contracts.md#6-pure-memory-perception-decoupling-contract).
Hosts attach persistence, Prometheus, and telemetry exporters through Kit or
their own sinks.

<span id="relationship-to-mcp-and-a2a"></span>

## Relationship to Adjacent Tools and Protocols

`apcore` is complementary to transport protocols, network gateways, and agent frameworks — each operates at a different architectural boundary:

| Category | Boundary & Primary Role | How `apcore` Differs |
|---|---|---|
| **MCP / A2A protocols & server frameworks** (e.g., `@modelcontextprotocol/sdk`, FastMCP, A2A SDKs) | Protocol-specific servers and clients (some already provide tool-level visibility/permissions or client-side approval prompts) | `apcore` sits **inside the application** beneath all surfaces, sharing one capability contract and governance pipeline across Code, CLI, HTTP, MCP, and A2A across Python, TypeScript, and Rust. |
| **Network AI gateways / sidecars** | Out-of-process proxy layer placed in front of already-deployed network services | `apcore` embeds in-process with zero network overhead and governs internal domain capabilities before they are exposed over any transport. |
| **Agent-side guardrails** | Safety checks mounted inside an LLM agent loop | `apcore` enforces rules on the **application capability side**, independent of which LLM, agent framework, or human CLI invokes the capability. |
| **Type-safe Web RPC frameworks** | Single-language (typically TypeScript) HTTP RPC | `apcore` provides cross-language conformance (Python, TypeScript, Rust) and capability-governance primitives (`Approval`, `Preview`, `x-sensitive`, `ai_guidance`, `CallBudget`). |
| **Computer-use and GUI agents** | Operate existing interfaces through keyboard, mouse, and visual feedback. Agent and OS controls govern that interaction. | `apcore` evaluates validated business operations inside the application. A GUI action receives the same authorization, approval, audit, and transaction behavior as an API call when both reach the same governed capability. Hosts must route writes through that boundary to claim coverage. |

<span id="official-ecosystem-surfaces-0350-030-target-architecture"></span>

### Official Ecosystem Surfaces

| Surface / Layer | Project | Role |
|---|---|---|
| Direct code / embedded domain | `apcore` (Core SDK) | Pure-memory capability registration, validation, governance, and invocation |
| Host config, runtime, ops, toolkit, app | `apcore-kit` (`config`, `runtime`, `ops`, `toolkit`, `app`) | YAML/ENV config bus, official ACL rule engine, async tasks, resilience guards, `system.*` modules, binding/schema loaders, full-stack host composition |
| MCP / A2A / CLI | `apcore-kit` (`mcp`, `a2a`, `cli`) | Project governed capabilities to MCP tools, A2A skills, and native CLI commands |
| HTTP / agent framework bindings | Independent framework adapter packages (HTTP and agent frameworks) | Map host framework request context and identity into `apcore` |

### When to use apcore — and when not to

| If you need… | Recommended choice |
|---|---|
| A single standalone MCP server or script with no shared multi-surface governance | Use the protocol SDK directly — `apcore` adds a layer you do not need yet. |
| One application capability invoked consistently across code, HTTP, CLI, MCP, and A2A with unified validation, authorization, approval, redaction, and audit evidence | Embed **`apcore`** at the capability boundary, and opt into only the **`apcore-kit`** layers and surface adapters you need. |

## Supported Implementations

The normative protocol is implemented in Python, TypeScript, and Rust, verified by a shared cross-language conformance fixture suite. Cross-language consistency means identical observable protocol behavior, not identical internal implementation structure.

Core SDKs and Kit publish separate versions and declare compatibility in their package metadata.

## Adoption Path

The primary adoption path is deliberately incremental:

1. start with one existing application capability;
2. define its schema and behavioral annotations;
3. invoke it through the native `apcore` SDK with validation, authorization, approval, and trace context;
4. attach Kit host layers and surface adapters where the application needs them; and
5. verify that denied, approved, failed, and successful calls produce identical observable results and audit evidence across every exposed surface.

An existing application can continue serving workbench views, file previews, and downloads through its HTTP stack. Register operations whose stable contracts benefit from shared governance or multi-surface reuse. See [Integrating apcore into Existing Projects](guides/integrating-existing-projects.md#choose-the-capabilities-to-register).

<span id="claims-discipline"></span>

??? note "Documentation claims discipline (for contributors)"

    Project documentation and websites must distinguish among:

    - **implemented**: present in released code and covered by the repository's tests;
    - **supported**: documented with a maintained compatibility contract;
    - **experimental**: available for evaluation without a stability promise; and
    - **planned**: a roadmap item, not a current capability.

    Do not use maturity claims such as “enterprise-grade”, “production ready”, or “irreplaceable”, and do not cite external vanity metrics (such as repository star counts) as engineering justification. Support comparative claims with verifiable architectural boundaries or runnable examples.

    A schema makes a capability contract machine-readable and validatable; it does not guarantee that a model will choose the right tool or recover from an error on its own.

## Source of Truth

- [Protocol Specification](spec/protocol-spec.md) — normative behavior
- [0.35 Core Contracts](spec/0.35-core-contracts.md) — governed runtime contracts
- [0.35 Migration Ledger](spec/0.35-migration-ledger.md) — `0.34.1 -> 0.35.0` migration inventory and `1.0` freeze gates
- [Scope & Constitution](SCOPE.md) — architectural iron laws, boundary gate, and OS boundaries
- [Roadmap](https://github.com/apstack/apcore/blob/main/ROADMAP.md) — current priorities and gates
- [Adopters](https://github.com/apstack/apcore/blob/main/ADOPTERS.md) — public adoption evidence
