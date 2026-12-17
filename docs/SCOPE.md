<!-- Mirror of the repository-root SCOPE.md with documentation-site-relative links. Keep in sync. -->

# apcore — AI-Perceivable Core Scope & Architecture Constitution

> Clarify what `apcore` owns, what belongs to `apcore-kit` or the host, and what `apcore` will never do.

> **Transition Note (`0.34.1 -> 0.35.0`):** This constitution defines the architectural boundaries governing the `apcore 0.35` refocus and `1.0` stabilization track. During the `0.34.x` bridge window, some legacy components slated for `apcore-kit` or retirement still exist in the `0.34.1` SDKs; see [0.35 Core Contracts](spec/0.35-core-contracts.md) and [0.35 Migration Ledger](spec/0.35-migration-ledger.md) for item-level dispositions.

---

## 1. Project Positioning

**One-line definition**:
> `apcore` is a pure-memory, zero-I/O, protocol-neutral **application-layer capability standard library with a reference governance runtime** for capabilities called by code and AI agents.

**Slogan**:
> Define once. Govern every call.

**Core problem**:
> How can one application capability retain identical schema validation, authorization, approval, redaction, and audit semantics when called from direct code, CLI, HTTP, MCP, A2A, or future edge bridges?

**Answer**:
> Require `input_schema`, `output_schema`, and `description`, then enforce a single unbypassable in-memory Policy Enforcement Point (PEP) pipeline for validation, two-phase authorization, snapshot-bound single-use approval, redaction, typed execution hooks, and unified audit across Python, TypeScript, and Rust.

**Layering (`apcore` vs. `apcore-kit`)**:
```text
apcore      = Pure-memory, zero-I/O, zero-heavy-dependency capability standard library & reference governance runtime
              (domain modules, libraries, plugins, browser/edge/sensor application nodes)

apcore-kit  = Modular host/application engineering suite built on apcore
              (re-exports apcore as `core`; adds opt-in config/ACL, runtime, ops, toolkit, packs, MCP/A2A/CLI)
```

### Why Core Stays Minimal Even When Most Applications Install `apcore-kit`

This separation mirrors proven ecosystem boundaries: Rust `tracing` vs. `tracing-subscriber`, OpenTelemetry `otel-api` vs. `otel-sdk`, Rust `tower-service` vs. `tower-http`, and Python `pluggy` vs. `pytest`.

- **Domain logic, libraries, plugins, and browser/edge application nodes** depend **only on `apcore`**. Business capabilities stay decoupled from YAML files, HTTP servers, CLI parsers, MCP/A2A transports, and telemetry exporters — making them portable and trivially unit-testable.
- **Application entry points (`main` / host processes)** depend on **`apcore-kit`** and opt into only the layers they need (`config`, `runtime`, `ops`, `toolkit`, `mcp`, `a2a`, `cli`).

### Self-Aware Runtime (RSI) Boundary & Shelf-Life Cost

Components that enable AI agents to inspect failures and runtime behavior are partitioned by **shelf-life maintenance cost**:

- **Retained in `apcore`**: Static contract perception (JSON Schema, `Annotations`, `Preview`, `ai_guidance`), governance/budget guardrails (`CallBudget`, PEP `Authorizer`, merged `ApprovalHandler`, `AuditSink`, `AdmissionGuard`, `ResourceFactory`/`UnitOfWork`/`Inject`, `BoundEntry`/`EntryScope`), pure `Lifecycle`/`ModuleReloader` contracts, and the opt-in, bounded-memory, zero-I/O **`perception/` observer trio** (`ErrorHistory` + `ErrorHistoryObserver`, `UsageCollector` + `UsageObserver`, `ThresholdAlertObserver`).
- **Moved to `apcore-kit`**: `system.*` introspection/control modules (`apcore-kit/ops`, with in-memory `update_config` retained), `MetricsCollector`/Prometheus/`ContextLogger`/`UsageExporter` (`apcore-kit/ops`), minimal in-memory `EventEmitter` and managed `hot_reload_drain` (`apcore-kit/runtime`).
- **Retired (high shelf-life liability)**: OS disk-watching auto-reload (`watchdog`/`notify`), self-built OTLP/tracing/storage stacks, HTTP webhook event subscribers and redundant circuit breakers, disk-writing `overrides`, and directory-reflection auto-discovery magic.

---

## 2. Five Architectural Iron Laws & Boundary Gate

### 2.1 Five Iron Laws

1. **Pure Memory, Zero I/O, Zero Network, Zero Global State**: `apcore` **MUST NOT** introduce disk reads/writes, YAML parsing, HTTP/socket clients, OS filesystem watchers, or process-global environment variable buses (`APCORE_*`). Any language-specific runtime helper (such as Rust's async background helper) **MUST** be either host-injected or explicitly bounded and documented ([0.35 Core Contracts §1.2](spec/0.35-core-contracts.md#12-target-three-language-dependency-floor-and-rust-runtime-boundary)). Global mutable default clients (`apcore.call()` / implicit global registration) are retired in `0.35.0`; every capability registration and invocation is bound to an explicit `APCore` / `Registry` instance.
2. **Strict PEP / PDP Separation**: Following standard security architectures (Linux LSM, Kubernetes, Envoy, OPA, Cedar), `apcore` owns only the **unbypassable Policy Enforcement Point (PEP) pipeline**, the **Policy Decision Point (PDP) interface (`Authorizer`)**, and minimal in-memory stubs. Rule-engine DSLs (including the official `ACL` engine, handlers, and file loaders) live in `apcore-kit/config` or external host engines (OPA, Cedar, OpenFGA, or static embedded bitmasks).
3. **Contracts in Core, Heavy Implementations in Kit or Host**: Authorization rule engines, durable approval stores, persistent audit sinks, managed drain orchestrators, and OS sandbox enforcers follow one rule: Core defines the minimal interface and invariants; `apcore-kit` or the host provides concrete implementations.
4. **Tiered Cross-Language Consistency**: `apcore` maintains strict **100% behavioral parity across Python, TypeScript, and Rust** backed by shared conformance fixtures. `apcore-kit` maintains three-language alignment for existing components while allowing new host capabilities to validate in a lead language before porting.
5. **No Speculative or Unmaintained Modules in Core 1.0**: Experimental or low-frequency components live in `apcore-kit` optional modules or explicitly non-normative experimental tracks — never polluting `apcore`'s top-level API or `1.0` stability guarantees.

### 2.2 Five-Gate Boundary Checklist

Before adding any file, public API, or dependency to `apcore`, it **MUST** pass all five gates in order. A **"No"** on any single gate sends it to `apcore-kit` or rejects it:

1. **Zero-I/O Gate**: Is it 100% pure-memory, touching zero files, network sockets, environment variables, or OS process/filesystem watchers?
2. **Cross-Domain Generality Gate**: Do cloud services, local CLIs, workflow orchestrators, browser/desktop hosts, and edge/sensor application layers all agree on this abstraction without binding to one industry's DSL?
3. **Contract-First Gate**: Must Core hold a concrete heavy implementation, or should Core define only a minimal typed interface/data structure and leave implementations to `apcore-kit` or hosts?
4. **Zero-Heavy-Dependency Gate**: After adding it, do Python, TypeScript, and Rust `apcore` packages remain free of heavy third-party dependencies and fully portable to browser and constrained runtimes?
5. **Three-Language Sustainability Gate**: Are we committed to maintaining strict behavioral parity and shared conformance fixtures for it across Python, TypeScript, and Rust long-term?

#### Boundary Anti-Patterns (Immediate Stop Signs)

- **Anti-Pattern A**: *"Let's add SQLite/JSONL persistence to `ErrorHistory` inside `apcore`."* -> **Out of bounds.** Persistence belongs to `apcore-kit/ops` or a host sink; Core holds only bounded in-memory buffers.
- **Anti-Pattern B**: *"Every app reads `apcore.yaml`, so let's keep `Config` in `apcore`."* -> **Out of bounds.** Mature applications and frameworks own their own configuration systems; YAML/ENV config lives in `apcore-kit/config`.
- **Anti-Pattern C**: *"My sensor runs a 1 kHz PID control loop; let's wrap each tick as an `apcore` module."* -> **Out of bounds.** Hard real-time control loops belong in RTOS/MCU firmware; `apcore` operates at the supervisory layer (setpoints, mode switches, calibration, downsampled telemetry).
- **Anti-Pattern D**: *"An LLM vendor introduced a new tool-schema restriction; let's add it to `apcore/schema`."* -> **Out of bounds.** Vendor-specific schema validators (`openai_strict`, etc.) belong in `apcore-kit/toolkit` (shared with surface converters); Core preserves protocol-neutral JSON Schema Draft 2020-12.

---

## 3. Operating System Boundary (Intersections vs. Hard Red Lines)

> **`apcore` is an application-layer semantic and governance standard sitting *above* the operating system — not an OS kernel.**

### 3.1 Four Golden Intersections

| Dimension | OS / Hardware Layer (Physical Enforcement) | `apcore` Layer (Semantic Contract & Hooks) | Concrete Integration Example |
|---|---|---|---|
| **1. Hard Sandbox x Semantic Governance** | Linux Landlock / seccomp / cgroups / namespaces, macOS Seatbelt, containers, Wasm | Declarative capability metadata and host-provided enforcement hooks *(Experimental in 0.35; see [0.35 Core Contracts §7.3](spec/0.35-core-contracts.md#73-resourcerequirements-sandboxenforcer-concurrency-exclusive-and-stream_backpressure))* | A subprocess governance host compiles host policy + module metadata into an OS sandbox plan |
| **2. Device Drivers x Sensor Semantics** | `/dev/i2c-*`, `/sys/class/*`, CAN sockets, V4L2 raw streams and kernel drivers | Wraps application-layer sensor operations as schema-validated capabilities with units/ranges (`x-*`), `readonly`/`destructive`, and streaming | Agents never touch `/dev/*` directly; they invoke governed capabilities |
| **3. OS Signals / E-Stop x Lifecycle** | `SIGTERM`, watchdog timers, hardware GPIO emergency stop (E-Stop) | Maps host signals into `CancelToken.cancel(reason="host_shutdown" \| "emergency_stop")` and `Lifecycle` hooks (`on_suspend`, `on_drain`). **Note:** `emergency_stop` is best-effort host-level signaling; physical safety **MUST** rely on independent hardware interlocks | In-flight tasks distinguish graceful timeout from urgent stop |
| **4. Hardware Root of Trust x Audit** | TPM / TEE / Secure Enclave key custody and hardware signing | `AuditRecord` reserves optional `prev_hash` / `signature` fields for host/extension signing (`AuditSigner` application extension) with zero chip SDK dependencies in Core | High-assurance edge hosts sign audit records externally via hardware keys |

### 3.2 Five Hard Red Lines (Never Cross)

1. **No hard real-time control loops** (microsecond–millisecond PID loops, servo actuation, interrupt ISRs) inside `apcore` schema validation or execution pipelines.
2. **No self-built OS sandboxes, process isolation, or virtualization kernels**: In-process `apcore` authorization governs *intent and contract*; hard isolation against malicious native code **MUST** be delegated to OS primitives, containers, or Wasm.
3. **No hardware bus protocols or device drivers** (`I2C`, `SPI`, `UART`, `CAN`, `DMA`, `GPIO`) inside Core.
4. **No filesystems, network protocol stacks, or persistent storage engines** inside Core — all belong to the OS, host, or `apcore-kit`.
5. **No custom thread/coroutine schedulers or memory allocators** — Core integrates with each host language's native sync/async execution model.

---

<span id="2-core-responsibilities"></span>

## 4. Core vs. `apcore-kit` vs. Experimental Responsibilities

> Normative keywords below follow RFC 2119; see [docs/spec/protocol-spec.md §1.5](spec/protocol-spec.md#15-specification-keywords) and [docs/spec/0.35-core-contracts.md](spec/0.35-core-contracts.md).

### 4.1 `apcore` Core Responsibilities (0.35 Target)

| Area | Core Responsibility |
|---|---|
| **Module Standard & Registration** | `Module` protocol (`input_schema`, `output_schema`, `description`, `annotations`, `execute()`, optional `preview()` / `preflight()` / `stream()`), `module()` / `@module` callable wrapping, type-inference schema generation, Canonical ID grammar & normalization |
| **In-Memory Registry & Lifecycle** | Pure in-memory `Registry` (`register`, `unregister`, `get`, `list`, `enable`, `disable`), monotonic `registration_generation`, generation-scoped reload ownership & conditional `commit_replace()`, execution leases, version negotiation, pure `Lifecycle` & `ModuleReloader` interfaces |
| **Pure-Memory Schema & Redaction** | JSON Schema Draft 2020-12 in-memory validation, hardening, in-memory JSON Pointer `$ref` resolution, protocol-neutral `to_strict_schema()`, `SchemaExporter`, `x-sensitive` redaction, `ArtifactRef` assertions |
| **Governance PEP Pipeline (P0-1)** | Two-phase `Authorizer` interface (`visibility`/`pre_execute` incl. `allow_conditional` + `post_validation`) with minimal stubs, `Identity` & trusted delegation, immutable `InvocationSnapshot` + lossless `apcore-canon-v1` digest, OR-merged single-use `ApprovalHandler` gate, atomic dispatch admission, `CallBudget`, call-chain guard, ACL-aware capability discovery (`conditional`/`requires_approval` hints) |
| **Unified Audit & Errors (P0-2)** | `AuditRecord` & `AuditSink` protocol (pre-dispatch intent reservation + post-dispatch unified execution-state & retry-suppression semantics + non-redeemable `approval_correlation_id`), structured `ModuleError` wire format, `ErrorCodeRegistry` (with trusted official-layer registration seam), `ErrorFormatter`, `ai_guidance` / `retryable` metadata |
| **Context, Cancellation, Streaming & Durable Input** | `Context` (`trace_id` W3C propagation, `caller_id`, `call_chain`, `identity`, opaque `idempotency_key`), `CancelToken` + `CancelReason`, injectable `Clock`, `StreamingModule` & `StreamCompletion`, `DurableInput` |
| **Typed Extensions & Pure-Memory `perception/`** | Fixed 11-step runtime-owned execution with `Normalizer`, reversible in-memory `AdmissionGuard`, Step 9 `ResourceFactory`/`ResourceLease`/`UnitOfWorkFactory`/`UnitOfWork`/typed `Inject`, Step 11 read-only `Observer`, and opt-in bounded-memory, zero-I/O `perception/` observer trio (`ErrorHistory`, `UsageCollector`, `ThresholdAlertObserver`). Arbitrary onion-model `Middleware` and `ExecutionWrapper`/`Next`/`CheckedHandle` are retired. |

### 4.2 `apcore-kit` Responsibilities (Host / Application Engineering Suite)

| `apcore-kit` Layer | Owned Components |
|---|---|
| **`core`** | Re-exports `apcore` SDK objects with identical runtime identity (`===`) |
| **`config`** | `Config` YAML/ENV bus, official `ACL` rule engine (`ACLRule`, `acl_handlers`, `acl_loader`), `pipeline_config` (`mcp.pipeline` compiler) |
| **`runtime`** | `AsyncTaskManager` & `TaskStore`, resilience middleware (`CircuitBreakerMiddleware`, `RetryMiddleware`, `LoggingMiddleware`), minimal in-memory `EventEmitter`, managed `hot_reload_drain` (`ModuleReloader` implementation) |
| **`ops`** | `system.*` control-plane modules (`health`, `manifest`, `usage`, `audit`, `identity`, in-memory `update_config`, in-memory `Toggle`), `MetricsCollector`, Prometheus exporter, `ContextLogger`, `UsageExporter`, optional storage persistence |
| **`toolkit` & `packs`** | Deduplicated `BindingLoader` (metadata-only scan + direct register), file-based `SchemaLoader` & file `$ref` resolution, shared zero-heavy-dep `openai_strict` validator, basic filesystem discovery/scanner, OpenAPI importer, TypeScript `compiler`, Packs distribution |
| **`app`** | Top-level full-stack host composition (`create_app` / `createApp`) wiring `config`, `runtime`, `ops`, and `toolkit` together without introducing inter-layer cycles |
| **`surfaces`** | Protocol & operator surfaces: **MCP**, **A2A**, **CLI** |

### 4.3a Documented Process-Wide State in 0.35

Core keeps host configuration and execution decisions on explicit instances.
`conformance/check_global_state.py` inventories the documented library-level
exceptions and checks declarations for additions.

| State | Scope | Why it is allowed | Required hygiene |
|---|---|---|---|
| Python default `APCore` client (`_CACHED_DEFAULT_CLIENT`) | Python-only convenience | `apcore.call()` / `apcore.module()` sugar; no I/O | Explicit hosts use an `APCore` instance; it must not grow config/ACL/discovery assembly |
| Schema adapter and error formatter registries | Process-wide | Explicit library extension registration | Keep entries independent of host policy and invocation data |
| Fixed lookup tables, compiled validator caches, and monotonic time origins | Process-wide | Reuse across equivalent inputs | Keep cache keys independent of caller authority and host configuration |
| Weak, object-keyed TypeScript metadata | Key lifetime | Internal tracking for contexts, execution ownership, audit capture, and registration | No key enumeration or lookup by cross-host names |
| Rust identity and execution counters | Process-wide | Generate unique opaque IDs for ownership bookkeeping | Scalar counters only |
| Rust `background_runtime()` | Process-wide, non-WASM | Documented single lazy Tokio runtime exception (Core Contracts §1.2 option b) | Artifact check enforces no other runtime constructor |

These exceptions are **not** permission to add configuration buses, ACL engines,
filesystem discovery, or per-host execution state to Core.

### 4.3 Experimental (Non-Normative in 0.35, NOT 1.0 Core MUST)

- **Profile L0** (Edge/Sensor minimal compliance profile)
- **Core Wire Envelope, `KernelCapabilities` handshake, and cross-SDK resume token interchange** (`wire`)
- **`ResourceRequirements`, `SandboxEnforcer`, `concurrency: exclusive`, `stream_backpressure`**
- **`AuditSigner`** cryptographic hash-chain signing (application extension)

See [0.35 Core Contracts §7](spec/0.35-core-contracts.md#7-experimental-appendix-non-normative-in-035) for explicit graduation criteria.

---

<span id="4-out-of-scope-wont-do"></span>

## 5. Out of Scope (Won't Do in `apcore`)

| Won't Do in `apcore` | Reason | Owned By |
|---|---|---|
| **Workflow Engine / Orchestration** | Application-layer orchestration, not capability governance | Upstream workflow/task orchestrator hosts |
| **MCP / A2A / CLI Surface Adapters** | Transport and operator surfaces, not core standard | [apcore-kit](https://github.com/apstack/apcore-kit) |
| **YAML Config Bus & ACL Rule DSL** | Host/app configuration and policy engine | `apcore-kit/config` or external PDP (OPA/Cedar/OpenFGA) |
| **Filesystem Discovery, YAML Bindings & File Schema Loading** | Filesystem I/O violates Zero-I/O Iron Law | `apcore-kit/toolkit` |
| **Async Task Queue, Resilience Middleware & Managed Hot-Reload** | Host runtime engineering concerns | `apcore-kit/runtime` |
| **System Control Modules, Metrics & External Telemetry Exporters** | Operational control plane and I/O exporters | `apcore-kit/ops` or standard OTel SDK |
| **Vendor LLM Schema Quirks (`openai_strict`, etc.)** | Vendor-specific adaptation, not JSON Schema standard | `apcore-kit/toolkit` (shared with surface converters) |
| **OS Sandbox, Hard Real-Time Control, Hardware Drivers** | Violates Operating System Red Lines (§3.2) | OS kernel, firmware, or host subprocess runners |
| **Durable Idempotency Receipts & Side-Effect Replay Stores** | Domain/transactional state; Core only propagates opaque `idempotency_key` | Host application / domain runtime |
| **Secret Injection / Vault Integration** | Runtime infrastructure (`x-sensitive` marking stays Core) | Host / ecosystem tooling |
| **Testing Framework** | Developer tooling, not protocol | Ecosystem tooling |
| **LLM Invocation Wrappers / Prompt Templates / Agent Loops** | Keep Core AI-vendor- and agent-framework-neutral | Agent frameworks / applications |
| **Token Counting / Context Window Management** | LLM-specific concern | Agent frameworks |
| **Framework Adapters (FastAPI, Django, Flask, Hono, NestJS, Axum, etc.)** | Keep Core pure; maintained as independent integrations or reference templates | Independent repositories (see [Adapter Development Guide](guides/adapter-development.md)) |
| **Web UI / Distributed Execution Runtime** | Out of scope for embedded single-process standard library | Upstream applications / independent extensions |

---

<span id="9-document-structure"></span>

## 6. Document Structure

```text
apcore/
├── docs/spec/          # Normative specification, 0.35 contracts & ledger, conformance, type mapping, decision records
├── docs/features/      # One reference page per runtime subsystem (current 0.34.x behavior + 0.35 transition notices)
├── docs/guides/        # Tutorials and cookbooks
├── schemas/            # Canonical JSON Schemas
├── conformance/        # Cross-language fixtures and guard scripts
├── python/             # Python SDK
├── typescript/         # TypeScript SDK
├── rust/               # Rust SDK
├── SCOPE.md            # This constitution (mirrored in docs/SCOPE.md)
└── README.md           # Project introduction
```
