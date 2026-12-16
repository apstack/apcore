# APCore Protocol and SDK Repository

## Project Context

This repository contains the language-agnostic protocol specification, docs, JSON Schemas, shared conformance fixtures, and independently published Python, TypeScript, and Rust SDKs for **`apcore`**.

Under the **0.35 architectural refocus**, `apcore` is converging to a **pure-memory, zero-I/O, zero-heavy-dependency, protocol-neutral application-layer capability standard library with a reference governance runtime**. Host engineering layers (`config`/ACL rule engine, `runtime`, `ops`, `toolkit`, `packs`) and surface adapters (`mcp`, `a2a`, `cli`), plus a `core` re-export of `apcore`, live in [apcore-kit](https://github.com/apstack/apcore-kit).

Tech stack: **MkDocs Material** + GitHub Pages + JSON Schema Draft 2020-12.

## Architectural Guardrails (Core vs. Kit)

Before proposing or implementing any file, public API, or dependency in `apcore`, read [SCOPE.md](SCOPE.md), [docs/spec/0.35-core-contracts.md](docs/spec/0.35-core-contracts.md), and [docs/spec/0.35-migration-ledger.md](docs/spec/0.35-migration-ledger.md).

### Five Iron Laws
1. **Pure Memory, Zero I/O, Zero Network, Zero Global State**: Never add disk I/O, YAML parsing, HTTP/socket clients, OS filesystem watchers, or process-global `APCORE_*` env reads to `apcore` Core.
2. **Strict PEP / PDP Separation**: `apcore` owns the unbypassable PEP pipeline, the two-phase `Authorizer` interface, and minimal stubs. Rule-engine DSLs (`ACL`, `acl_handlers`, `acl_loader`) belong in `apcore-kit/config` or external engines.
3. **Contracts in Core, Heavy Implementations in Kit or Host**: Define minimal typed interfaces (`Authorizer`, `ApprovalHandler`, `AuditSink`, `ModuleReloader`, `Clock`) in Core; place heavy implementations in `apcore-kit` or host apps.
4. **Strict Three-Language Parity in Core**: Every Core behavior change must stay aligned across Python, TypeScript, and Rust with shared conformance fixtures.
5. **No Speculative/Experimental Features in Core 1.0 MUST**: Profile L0, Wire Envelope / `KernelCapabilities`, `ResourceRequirements` / `SandboxEnforcer` / `concurrency: exclusive` / `stream_backpressure`, and `AuditSigner` are **Experimental (Non-Normative)** in `0.35` and must not silently enter Core `1.0` requirements.

### Five-Gate Boundary Checklist
Every addition to `apcore` must pass all five gates; a "No" on any gate routes it to `apcore-kit` or rejects it:
1. **Zero-I/O Gate** — 100% pure-memory (no files, network, env vars, or OS watchers)?
2. **Cross-Domain Generality Gate** — valid across cloud, CLI, orchestrator, browser, and edge/sensor application layers?
3. **Contract-First Gate** — truly belongs in Core rather than as a thin Core interface with a Kit/host implementation?
4. **Zero-Heavy-Dependency Gate** — preserves the minimal dependency floor (`pydantic`/`jsonschema`/`referencing`/`typing-extensions` in Python; browser-isomorphic zero-`node:*` zero-`js-yaml` in TS; zero network/YAML/watcher/`tokio/fs` in Rust default crate)?
5. **Three-Language Sustainability Gate** — committed to long-term Python/TS/Rust parity and conformance fixtures?

### `0.35.0` Core Architecture Status (CRITICAL for AI Agents)
- **Current codebase in this repository is `0.35.0`** (`apcore` pure-memory Core). Outgoing `0.34.1` subsystems (`Config`, YAML `ACL` rule engine, `AsyncTaskManager`, `EventEmitter`, `sys_modules`, `BindingLoader`, file `SchemaLoader`, `Middleware` / `MiddlewareManager` / `StepMiddleware`, `ExtensionManager`, and editable `ExecutionStrategy` / `PipelineEngine`) have been **removed from Core** and migrated to `apcore-kit` (or retired).
- **Normative `0.35.0` contracts and dispositions** are specified in [docs/spec/0.35-core-contracts.md](docs/spec/0.35-core-contracts.md) and [docs/spec/0.35-migration-ledger.md](docs/spec/0.35-migration-ledger.md).
- **Do NOT reintroduce retired `0.34.1` APIs into Core**:
  - Use Core's fixed 11-step governed PEP pipeline, two-phase `Authorizer`, two-phase `AuditSink`, `BoundEntry` / `EntrySpec`, `InvocationOutcome`, `CallBudget`, `InputResume`, and typed execution hooks (`Normalizer`, `AdmissionGuard`, `ResourceFactory`, `UnitOfWorkFactory`, `Observer`).
  - Keep `docs/features/*.md` truthful to the current `0.35.0` Core code; migrated Kit pages live under the `Migrated to APCore Kit` nav section with `0.35 Architecture Transition` banners pointing to `apcore-kit` and `docs/spec/0.35-migration-ledger.md`.
  - Keep [SCOPE.md](SCOPE.md) and [docs/SCOPE.md](docs/SCOPE.md) in sync, and regenerate `docs/llms-full.txt` via `python3 scripts/gen_llms_full.py` after documentation updates.

## Development Guidelines

### Project Boundaries

- Use [SCOPE.md](SCOPE.md) to determine ownership before designing a feature or fix. APCore owns the pure-memory module standard, canonical Core schemas, shared Core conformance fixtures, and the protocol-neutral runtime that validates, governs, and executes modules.
- [apcore-kit](https://github.com/apstack/apcore-kit) owns the `config`, `runtime`, `ops`, `toolkit`, and `packs` host layers, the MCP, A2A, and CLI surface adapters, and a `core` entry point that re-exports this repository's SDKs as the exact same runtime objects — not a copy. Workflow orchestration, agent logic, and framework integrations belong to their ecosystem projects. For a request that spans repositories, trace the ownership of the behavior and keep the APCore change at the core contract or extension point it owns.
- Follow this file for repository-wide scope and shared behavior. Also read the local `CLAUDE.md` for each affected SDK ([Python](python/CLAUDE.md), [TypeScript](typescript/CLAUDE.md), [Rust](rust/CLAUDE.md)) for language-specific implementation and checks.

### Before Implementing Any Change

1. Define the required observable behavior and acceptance criteria, including who relies on the current behavior and which compatibility guarantees apply.
2. Read the applicable [protocol specification](docs/spec/protocol-spec.md), [0.35 Core Contracts](docs/spec/0.35-core-contracts.md), [0.35 Migration Ledger](docs/spec/0.35-migration-ledger.md), [decision records](docs/spec/decision-register.md), and feature docs. Trace the actual entry point, call path, and tests in the relevant SDKs to understand the current architecture, the design intent, and the invariants the change must preserve.
3. Compare plausible fixes or designs against correctness, compatibility, cross-language impact, and maintenance cost. Reuse existing mechanisms where they fit, and choose the simplest solution that fully meets the requirement at the layer that owns it.

### New Features and Behavior Changes

- Check the impact on all three SDKs. When a change affects the shared protocol or observable module behavior, align the affected implementations and conformance drivers in the same change. Keep shared expectations in the root [conformance fixtures](conformance/README.md) and have the drivers assert observable results. Use the existing spec change checklist when the contract itself needs to change.
- SDK-specific changes can stay local when the shared contract is preserved. Use each language's idioms while preserving the shared semantics, including validation, wire errors, and execution order where relevant.
- Verify the behavior through the normal public entry point. Run the affected SDK checks and the relevant conformance cases and guards. Update the applicable docs, schemas, and fixtures when the behavior they describe changes.

### Bug Fixes

1. Reproduce the reported behavior before editing production code. Establish the expected result from the protocol, an applicable design decision, or the public API contract.
2. Trace the failure to its root cause. Identify the first point where the implementation diverges from the expected behavior, the conditions that trigger it, and whether the other SDKs share the cause. Use the specification to resolve differences between SDKs.
3. Fix the cause at the layer that owns the behavior. Where practical, capture the reproducer in a regression test and confirm it fails before the fix and passes after it. Use a shared fixture for a shared contract and an SDK-local test for a language-specific defect.

## Directory Conventions

```
apcore/
├── docs/spec/protocol-spec.md          # Current normative protocol specification (RFC 2119)
├── docs/spec/0.35-core-contracts.md    # Target 0.35 normative contracts (P0-1, P0-2, Registry, perception)
├── docs/spec/0.35-migration-ledger.md  # Item-level 0.34.1 -> 0.35.0 migration ledger & 1.0 gates
├── schemas/                            # Canonical JSON Schema files (*.schema.json)
├── conformance/fixtures/               # Cross-language test fixtures (*.json)
├── python/                             # Python runtime SDK
├── rust/                               # Rust runtime SDK
├── typescript/                         # TypeScript runtime SDK
├── docs/
│   ├── features/                       # One reference page per runtime subsystem (current behaviour, 3-language examples)
│   ├── guides/                         # How-to tutorials and cookbooks for SDK users
│   └── spec/                           # Normative spec, conformance, type mapping, algorithms, decision records
├── planning/                           # Shared internal plans and delivery records
│   └── <feature>/                      # overview.md + plan.md + state.json + tasks/NN-*.md
└── mkdocs.yml                          # Doc site navigation and extensions
```

**Where to put new files:**
- New feature spec → `docs/features/<feature-name>.md`
- New user guide → `docs/guides/<topic>.md`
- New conformance fixture → `conformance/fixtures/<feature>.json`
- New JSON schema → `schemas/<name>.schema.json`

**Naming:** Markdown files use `kebab-case.md`. JSON fixtures use `snake_case.json`.

## Commands

```bash
mkdocs serve                # Local preview at http://127.0.0.1:8000
mkdocs build                # Build static site to site/
git commit -s               # DCO sign-off (auto-added by .githooks/prepare-commit-msg)
```

Deploy: push to `main` → GitHub Actions builds and deploys to GitHub Pages automatically.

## Checklists

### Adding a new documentation page
1. Create the `.md` file in the correct `docs/` subdirectory
2. Add entry to `mkdocs.yml` `nav:` section
3. Add it to its section index page (`docs/features/index.md`, `docs/guides/index.md` or `docs/spec/index.md`). README links only to the section indexes — do not list individual pages there
4. Verify internal links and anchors resolve: `mkdocs build --strict` (anchor validation is enabled) must produce no warnings

### Adding a conformance fixture
1. Create `conformance/fixtures/<name>.json` with structure: `{ "description": "...", "test_cases": [...] }`
2. Each test case needs: `id`, input fields, `expected` result
3. Use `caller_id` / `target_id` terminology (not `caller` / `target`)
4. Add row to `conformance/README.md` fixtures table

### Modifying a JSON Schema
1. Edit file in `schemas/`
2. Must use JSON Schema Draft 2020-12 (`$schema` field)
3. Every `property` must have a `description`
4. Check all `$ref` references still resolve

### Updating docs/spec/protocol-spec.md
1. **Maintainer approval** — 2 maintainers, **or all maintainers when fewer than 3 exist** (`GOVERNANCE.md` § Decision Making). `MAINTAINERS.md` currently lists one, so one approval satisfies it. This is the only thing GOVERNANCE.md requires for a spec change.
2. **A linked issue, if a PR is being opened.** That requirement is `CONTRIBUTING.md` § Protocol Specification — "changes to the spec require an issue discussing the change **before a PR is opened**" — not GOVERNANCE.md, and it is scoped to the PR. Its purpose is that a spec change is aired before a reviewer meets a fait accompli; an issue opened *after* the change is written serves none of it. Do not treat it as blocking work that is not going through a PR, and do not cite GOVERNANCE.md for it.
3. Do NOT remove/weaken a `MUST`/`MUST NOT` without deprecation notice + version bump
4. Do NOT delete or rename anchor IDs — external SDKs link to them
5. Update `CHANGELOG.md` with the change, **and add the version-history row in `docs/spec/protocol-spec.md`** — the header version, the history table and the CHANGELOG are three places one bump has to reach, and three bumps once landed with only the header updated.

## Writing Rules

### Documentation Language

Write all documentation under `docs/`, `SCOPE.md`, `AGENTS.md`, and `planning/` in English, including headings, link labels, and explanatory comments in examples. Preserve literal values when an example depends on them.

### RFC 2119 Keywords
In `docs/spec/protocol-spec.md` and `docs/spec/`: use uppercase `MUST`, `MUST NOT`, `SHOULD`, `SHOULD NOT`, `MAY` for normative statements. Never use lowercase "should"/"must" for normative intent.

### Cross-Language Examples
All feature docs must show Python, TypeScript, and Rust examples using MkDocs tabbed sections (`=== "Python"` / `=== "TypeScript"` / `=== "Rust"`). See `.claude/rules/documentation.md` for the full template.

### Field Limits
| Field | Max | Format |
|---|---|---|
| `description` | 200 chars | Plain text, no Markdown. Always required. |
| `documentation` | 5000 chars | Markdown allowed. Optional. |

### Code Examples
- Must be syntactically correct and complete (imports, initialization, invocation)
- Never truncate for brevity — incomplete examples cause integration errors
- Specify language in fenced code blocks (` ```python `, ` ```yaml `, etc.)

### Terminology
Use standardized terms consistently:
- `caller_id` / `target_id` (not `caller` / `target` alone) **in prose**. Never rename a literal schema field to match: a binding entry's field is `target`, ACL rules use `callers` / `targets` — a `target_id:` key in a binding example fails validation
- `module` (not `extension` when referring to the abstract concept)
- `default_effect: deny` (always — never show `allow` as default without a warning)

## Critical Rules

### Specification Integrity
- Do NOT modify `docs/spec/protocol-spec.md` without maintainer approval (2 maintainers, or all of them when fewer than 3 exist — `GOVERNANCE.md` § Decision Making). A linked issue is a `CONTRIBUTING.md` requirement scoped to opening a PR, not a GOVERNANCE one; see the checklist above.
- Do NOT add normative requirements without bumping the relevant version number
- Do NOT contradict existing normative statements — search for conflicts first

### Cross-Language Consistency
- Do NOT document behavior changes for one SDK without noting cross-language impact
- Do NOT add Python-specific idioms to language-agnostic spec sections
- Verify behavior in the relevant SDK directories

### ACL & Security
- Do NOT change `default_effect` from `deny` to `allow` without a prominent warning
- Do NOT show ACL file examples that skip the `audit:` block — the ACL file is the one audit configuration home (spec §6.3.2); `acl.audit.*` and `acl.default_effect` in `apcore.yaml` are deprecated and do nothing
- Do NOT show a config key as working without checking `conformance/config_key_consumers.json` — 13 declared keys are inert
- Do NOT bypass `requires_approval` enforcement at the Executor level

### Architecture
- Do NOT suggest `api.*` calling `executor.*` directly — must go through `orchestrator.*`
- Do NOT store sensitive data in `context.data` without noting `x-sensitive` redaction
- Do NOT conflate apcore (module standard) with MCP (communication protocol)

### Documentation
- Keep `planning/` under version control for shared internal implementation plans and delivery records. Publish user-facing documentation under `docs/`.
- Do NOT create top-level `.md` files without linking them from `README.md`
- Do NOT use Schema drafts other than Draft 2020-12 in examples
- Do NOT reference internal or downstream product names in public `apcore` documentation (`SCOPE.md`, `docs/`, `AGENTS.md`, `README.md`); describe capabilities and acceptance gates using generic, protocol-neutral host archetypes (e.g., *Rust subprocess/CLI governance host*, *Python multi-surface workflow/task orchestrator host*, *TypeScript CLI+MCP host*, *TypeScript HTTP-framework web host*).
- Do NOT write history into current-state docs (guides, features, concepts, README). Describe what the product does now; a rule may cite its decision as `(D-xx)`. Backstory — "previously", "SDK X used to", audit narratives — belongs only in `CHANGELOG.md` and the decision records under `docs/spec/`. **Explicit exception:** concise `!!! info "0.35 Architecture Transition"` banners at the top of outgoing `docs/features/*.md` pages (pointing to `docs/spec/0.35-migration-ledger.md`) and version framing in `docs/POSITIONING.md` are permitted during the `0.34.x -> 0.35.0` bridge window.
- Do NOT write versions anywhere but `docs/index.md` (and the spec header / CHANGELOG / `0.35-*` transition specs, `docs/POSITIONING.md` version framing, and outgoing `0.35 Architecture Transition` banners)

## Changelog Format

Follow existing `CHANGELOG.md` entries. Sections per release: `### Added`, `### Changed`, `### Fixed`, `### Deprecated`, `### Removed`. Semantic versioning: `MAJOR.MINOR.PATCH`. Spec-breaking changes increment MAJOR.

## Commit Messages

```
<type>(<scope>): <short imperative summary>
```
Types: `feat`, `fix`, `docs`, `refactor`, `test`, `chore`. DCO sign-off is required (automated by git hook).

## Other Key Documents

- [`SCOPE.md`](./SCOPE.md) — Architecture constitution, five iron laws, boundary gate, OS boundaries
- [`docs/spec/0.35-core-contracts.md`](./docs/spec/0.35-core-contracts.md) — Normative Draft for `0.35.0` Core contracts
- [`docs/spec/0.35-migration-ledger.md`](./docs/spec/0.35-migration-ledger.md) — Item-level `0.34.1 -> 0.35.0` migration ledger
- [`CONTRIBUTING.md`](./CONTRIBUTING.md) — PR and commit process
- [`SECURITY.md`](./SECURITY.md) — Vulnerability reporting (never open public issues for security bugs)

## Key Architecture Concepts (Quick Reference)

These are the five pillars — read the linked docs before modifying related content:

1. **Module ID = Canonical Dot-Separated Identifier** — `executor.email.send_email` (derived from directory path in filesystem discovery, or registered explicitly in Core). See `docs/spec/protocol-spec.md` §"Module ID Specification"
2. **Three-Layer Metadata** — Core (required: `input_schema`/`output_schema`/`description`) → Annotation → Extension (`x-` prefix). See `docs/features/schema-system.md`
3. **Execution Pipeline** — Fixed 11-step governed PEP sequence (`docs/features/core-executor.md`, `docs/features/execution-pipeline.md`, and `docs/spec/0.35-core-contracts.md`)
4. **Fail-Closed Governance** — Two-phase `Authorizer` + snapshot-bound single-use `ApprovalHandler` + two-phase `AuditSink` + `BoundEntry` / `InvocationOutcome` (official YAML ACL engine lives in `apcore-kit/config`). See `docs/features/governance-and-entries.md` and `docs/spec/0.35-core-contracts.md`
5. **Layer Hierarchy** — `api.*` → `orchestrator.*` → `executor.*` → `common.*`. Downward only.
