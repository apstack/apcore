---
description: "The canonical apcore protocol specification (RFC 2119): module, schema, naming, ACL, approval, error, configuration, and observability requirements for all conforming SDKs."
---

# apcore — AI-Perceivable Core Standard Specification

> **Core protocol specification.** The [0.35 Core Contracts](./0.35-core-contracts.md) govern the refocused execution and audit paths. The [migration ledger](./0.35-migration-ledger.md#8-phase-3-protocol-specification-destination-map) assigns ownership of the remaining sections.

> Version: 2.0.0
> Status: Draft
> Draft Revision: 6
> Last Updated: 2026-12-11

!!! info "0.35 Refocus Transition Notice"
    The [0.34.1 protocol baseline](https://github.com/apstack/apcore/blob/v0.34.1/docs/spec/protocol-spec.md) records the historical requirements. This page preserves the section anchors as host-owned sections move to Kit and retired sections forward to their replacements. Under the **`apcore 0.35` architectural refocus**, `apcore` converges to a pure-memory, zero-I/O capability standard library + reference runtime while host engineering subsystems (Config Bus, ACL rule engine, Filesystem Discovery, External Bindings, Async Tasks, EventEmitter, System Modules, and external metrics/log exporters) migrate to `apcore-kit` or retire.

    - **Target `0.35.0` normative contracts** (P0-1 two-phase authorization & final-snapshot approval binding, P0-2 unified audit & side-effect safety, registry generation leases & atomic `replace`, `CancelReason`/`Clock`/`idempotency_key`, pure-memory `perception/`, and Experimental appendix): see [0.35 Core Contracts Specification](./0.35-core-contracts.md).
    - **Item-level `0.34.1 -> 0.35.0` disposition ledger** (files, exports, error codes, schemas, conformance fixtures, and `1.0.0` freeze gates): see [0.35 Migration Ledger](./0.35-migration-ledger.md).

---

### Table of Contents

- [1. Overview](#1-overview)
- [2. Naming Specification](#2-naming-specification)
- [3. Directory Specification](#3-directory-specification)
- [4. Schema Specification](#4-schema-specification)
- [5. Module Specification](#5-module-specification)
- [6. ACL Specification](#6-acl-specification)
- [7. Approval System](#7-approval-system)
- [8. Error Handling Specification](#8-error-handling-specification)
- [9. Configuration Specification](#9-configuration-specification)
- [10. Observability Specification](#10-observability-specification)
- [11. Extension Mechanism](#11-extension-mechanism)
- [12. SDK Implementation Guide](#12-sdk-implementation-guide)
- [13. Versioning](#13-versioning)
- [14. Appendix](#14-appendix)
- [Revision History](#revision-history)

---

## 1. Overview

### 1.1 Project Positioning

apcore (AI-Perceivable Core) is a **governed, protocol-neutral runtime and module standard for agent-callable application capabilities**.

**One-sentence definition**:
> apcore defines and enforces the schemas, behavioral metadata, access rules, approval gates, and execution lifecycle of a capability before adapters expose it to MCP, A2A, CLI, HTTP, or direct code.

**Positioning**:
- **Governed capability runtime**: apcore validates and governs application capabilities at the execution boundary
- **Protocol-neutral definition**: a capability is defined once and projected through independently versioned adapters
- **Complementary to MCP/A2A**: transport protocols define how peers communicate; apcore defines what is executed and which runtime rules are enforced
- **Cross-language contract**: Python, TypeScript, and Rust SDKs implement the same normative specification

### 1.2 Core Principles

| Principle | Description |
|------|------|
| **Schema-driven** | All modules enforce definition of `input_schema` / `output_schema` / `description` |
| **Three-layer Metadata** | Core (enforced Schema) + Annotations (behavior Annotations) + Extensions (free metadata) |
| **Directory as ID** | Directory path automatically maps to module ID, zero manual configuration |
| **Agent-readable** | Schema + annotations give agents structured capability metadata without promising model comprehension |
| **Protocol-neutral** | Adapters can project the same governed capability to code, MCP, A2A, CLI, or HTTP surfaces |

### 1.3 Design Goals

- **Protocol neutrality**: Modules can be exposed through code, MCP, A2A, CLI, HTTP, and future adapters
- **Agent readability**: Enforced schemas make capability contracts machine-readable and independently validatable
- **Developer Experience**: Directory as ID, zero configuration, automatic discovery
- **Cross-language**: Specification supports implementation in any programming language; the maintained implementations are the Python, TypeScript and Rust SDKs, checked against the shared conformance fixtures
- **Extensibility**: ACL, middleware, observability

### 1.4 Relationship with MCP/A2A

apcore is a **module construction specification**, MCP/A2A is a **communication protocol**. They are complementary:

```text
┌─────────────────────────────────────────────────────────────┐
│              apcore — AI-Perceivable Core                    │
│                                                             │
│  Solves: How to develop AI-Perceivable modules              │
│  - Directory as ID / Schema-driven / ACL / Observability / Middleware │
└─────────────────────────────────────────────────────────────┘
                           ↓ Modules can be exposed as
┌─────────────┬─────────────┬─────────────┬─────────────────┐
│ MCP Server  │  HTTP API   │  CLI Tool   │  Direct Code    │
│ (Clients)   │  (Adapters) │  (Terminal) │  (Native SDK)   │
└─────────────┴─────────────┴─────────────┴─────────────────┘
```

**apcore focuses on "how to build AI-perceivable modules", MCP focuses on "how to call tools".**

### 1.5 Specification Keywords

The keywords in the table have the meanings defined by BCP 14 ([RFC 2119](https://www.rfc-editor.org/rfc/rfc2119) and [RFC 8174](https://www.rfc-editor.org/rfc/rfc8174)) when written in uppercase in normative text.

| English | Chinese | Meaning |
|------|------|------|
| **MUST** / **REQUIRED** / **SHALL** | Must | Absolute requirement, non-compliance means non-conformance |
| **MUST NOT** / **SHALL NOT** | Forbidden | Absolutely prohibited |
| **SHOULD** / **RECOMMENDED** | Should | Strongly recommended, can deviate only with sufficient reason |
| **SHOULD NOT** / **NOT RECOMMENDED** | Should Not | Strongly discouraged, unless there's sufficient reason |
| **MAY** / **OPTIONAL** | May | Completely optional, implementer decides |

### 1.6 Term Definitions

Core terms used in this specification are defined as follows:

| Term | English | Definition |
|------|------|------|
| Module | Module | Basic execution unit of apcore, encapsulates a function, **MUST** define `input_schema`, `output_schema`, and `description`. Can optionally define `documentation` to provide detailed documentation. Neither field is length-limited by default; 200 and 5000 characters are the *recommended* ceilings, and a project that wants them enforced sets `validation.binding.description_max_length` / `documentation_max_length` (§9.1.2) |
| Schema | Schema | Data structure definition based on JSON Schema Draft 2020-12, used for validating input/output and for AI/LLM understanding |
| Canonical ID | Canonical ID | Globally unique identifier for a module, automatically generated from directory path, format is dot-separated snake_case (e.g., `executor.email.send_email`) |
| Registry | Registry | Core component responsible for module discovery, registration, loading, and management |
| Executor | Executor | Core component responsible for module invocation execution, handles Schema validation, ACL checking, middleware dispatching |
| Context | Context | Runtime context object during module execution, carries trace_id, call chain, identity information, and shared state |
| Access Control List | ACL | Set of rules defining inter-module invocation permissions, based on caller_id/target_id pattern matching |
| Middleware | Middleware | Interceptor running before and after module execution, executes in onion model, can modify input/output |
| Extension Point | Extension Point | Replaceable component interface provided by framework (e.g., SchemaLoader, ModuleLoader), allows custom implementation |
| Annotations | Annotations | Module-level behavior metadata (readonly, destructive, etc.), helps AI/LLM make invocation decisions |
| Metadata | Metadata | Completely open key-value dictionary for storing extension information, framework does not validate its content |
| Entry Point | Entry Point | Code entry location of module, format is `filename:ClassName`, can be auto-inferred or manually configured |
| Call Chain | Call Chain | Complete list of module ID paths from root invocation to current invocation, used for loop detection and depth limiting |
| Trace ID | Trace ID | Identifier uniquely identifying a complete invocation chain, **MUST** be 32-char lowercase hex (W3C Trace Context format) |
| Identity | Identity | Structured expression of caller_id identity (user/service/Agent/API Key/system), ACL engine depends on it |

### 1.7 API Naming Conventions

apcore public API uses concise universal names (e.g., `Module`, `Context`, `Registry`),
relying on language-native namespace mechanisms to avoid conflicts:

| Language | Namespace Isolation Method | Example |
|------|----------------|------|
| Python | Package import | `from apcore import Module` / `import apcore` |
| Go | Package name qualification | `apcore.Module(...)` |
| Rust | Module path | `apcore::Module` |
| TypeScript | Module import | `import { Module } from 'apcore-js'` |
| Java | Package path | `import com.apcore.Module` |

Implementations **MUST** follow these naming rules:
- In languages with namespace mechanisms, **MUST NOT** add redundant prefixes to public APIs
- In languages without namespace mechanisms, **MUST** use `apcore_` prefix
- Error types **SHOULD** be prefixed with their domain (e.g., `ModuleError`, `SchemaValidationError`)

### 1.8 Runtime Profiles

A conformant SDK declares the profiles it implements. A requirement applies when its
profile is active. Shared module IDs, schemas, errors and execution semantics have the
same meaning across profile combinations.

| Profile | Scope |
|---------|-------|
| Core | In-memory registration and metadata, schema validation, call and preflight, ACL and approval governance, middleware, lifecycle, cancellation, and streaming completion |
| Configuration | File-backed configuration, ACL rules, external schemas and overrides |
| Discovery | Filesystem scanning, file bindings, watchers, and reload driven by an external source |
| System Modules | Health, usage, manifest, control, and event composition driven by host configuration |
| Events | Host-owned subscriber factories, optional sinks, retry, and dead-letter delivery |
| Observability | Optional exporters and host-specific telemetry sinks. Core execution may deliver data to a sink supplied by the host. |

The default SDK assembly **MUST** provide the Core Profile and **MUST** allow
in-memory registration and execution independently of a filesystem, YAML parser,
file watcher, HTTP listener, or external service. Extension profiles **MUST** be
explicitly installed or composed by the host. An SDK may provide a full assembly
that selects its extension profiles together. When selected, each extension
profile **MUST** implement the requirements in its corresponding protocol
sections. Outside the SDK, adapter profiles (§4.17) own protocol-specific tool
shapes and network delivery.

---

## 2. Naming Specification

### 2.1 Directory as ID (Core Rule)

**Directory path is the single source of truth for module IDs**. IDs are automatically generated from directory paths, zero configuration.

Implementations **MUST** convert directory paths to Canonical IDs according to the following algorithm:

```text
Algorithm: directory_to_canonical_id(file_path, extensions_root)

Input:
  file_path      — Complete relative path of module file (e.g., "extensions/executor/validator/db_params.py")
  extensions_root — Extension root directory name (default "extensions")

Output:
  canonical_id   — Dot-separated module ID (e.g., "executor.validator.db_params")

Preconditions:
  - file_path must start with extensions_root + "/"
  - file_path must contain file extension

Steps:
  1. relative_path ← Remove extensions_root + "/" prefix from file_path
  2. relative_path ← Remove file extension (last "." and everything after it)
  3. segments ← Split relative_path by "/"
  4. For each segment, perform validation:
     a. If segment is empty string → Throw INVALID_PATH error
     b. If segment doesn't match /^[a-z][a-z0-9_]*$/ → Throw INVALID_SEGMENT error
  5. canonical_id ← Join all segments with "."
  6. If len(canonical_id) > 192 → Throw ID_TOO_LONG error
  7. Return canonical_id

Complexity: O(n), where n is the number of characters in the path
```

```yaml
directory_to_id:
  # Rule: Remove extensions/ prefix and file extension, convert path separator to dot
  rule: "extensions/{path}/{name}.{ext} → {path}.{name}"

  # Examples
  examples:
    - file: "extensions/executor/validator/db_params.py"
      id: "executor.validator.db_params"

    - file: "extensions/api/handler/task_submit.py"
      id: "api.handler.task_submit"

    - file: "extensions/orchestrator/engine/task_flow.py"
      id: "orchestrator.engine.task_flow"

  # ID format constraints
  format:
    pattern: "^[a-z][a-z0-9_]*(\\.[a-z][a-z0-9_]*)*$"
    separator: "."
    case: "snake_case"
    max_length: 192
```

#### 2.1.1 Multi-Class Discovery (Opt-In)

Implementations **MAY** support multi-class discovery mode, which allows multiple module classes to be defined in a single file. Multi-class discovery **MUST** be explicitly enabled — the default (single-class) behavior **MUST** remain unchanged.

Opt-in is per class: a class takes part when it carries the implementation's multi-class marker, and a
file is in multi-class mode when at least one of its classes carries it (D-107). In a file in
multi-class mode, only the classes that carry the marker receive IDs: implementations **MUST NOT**
register a class of that file that does not carry the marker, whether or not it implements the Module
interface. A marked class's ID is always `base_id + "." + class_segment`, however many classes of the
file carry the marker — one marked class beside an unmarked Module class included — so marking a second
class never renames the first. The one exception is rule 5 below: a file with exactly one Module class
keeps its `base_id` (D-147).

When multi-class discovery is enabled for a file:

1. The scanner **MUST** enumerate all exported classes in the file.
2. For each class that carries the marker and implements the Module interface, derive its ID:
   - `base_id` ← `directory_to_canonical_id(file_path, extensions_root)`   [Algorithm A01]
   - `class_segment` ← `snake_case_name(ClassName)`
   - `module_id` ← `base_id + "." + class_segment`
3. The resulting `module_id` **MUST** conform to the Canonical ID grammar (§2.7).
4. If two classes in the same file produce the same `class_segment`, implementations **MUST** raise `MODULE_ID_CONFLICT`.
5. A file with exactly one Module class **MUST** produce the same ID whether multi-class mode is on or off (backward compatibility guarantee).

`snake_case_name` is a repairing conversion for a class name, in this order:

1. Insert `_` between a run of uppercase letters and an uppercase letter followed by a lowercase letter (`HTTPSender` → `HTTP_Sender`).
2. Insert `_` between a lowercase letter or digit and an uppercase letter (`MathOps` → `Math_Ops`).
3. Replace every character other than ASCII `A`–`Z`, `a`–`z` and `0`–`9` with `_`.
4. Lowercase.
5. Collapse consecutive `_` to one.
6. Strip leading and trailing `_`.

Examples:
```text
class Addition   → "addition"
class MathOps    → "math_ops"
class HTTPSender → "http_sender"
```

`snake_case_name` is distinct from §2.2's non-repairing `snake_case_identifier`.
Implementations **MUST NOT** share one transformation between the two operations.

#### Module ID Format Constraint

All module IDs **MUST** conform to the following regular expression:

```text
^[a-z][a-z0-9_]*(\.[a-z][a-z0-9_]*)*$
```

**Allowed characters:**
- Lowercase ASCII letters (`a-z`)
- Digits (`0-9`)
- Underscores (`_`)
- Dots (`.`) as namespace separators only

**Explicitly prohibited:**
- Hyphens (`-`) — reserved for MCP/OpenAI tool name normalization (dot→hyphen conversion must be bijective)
- Uppercase letters
- Spaces, special characters

All SDK implementations **MUST** validate module IDs against this pattern during `register()`. Invalid IDs **MUST** be rejected with `INVALID_MODULE_ID` error (the dedicated module-ID validation code defined in the error registry below and mandated by `docs/features/error-system.md` §Error Code Constants; see also the `register()` and `Executor.call` contracts in `docs/features/registry-system.md` and `docs/features/core-executor.md`).

### 2.2 ID Map (Cross-language Conversion)

**ID Map** covers two conversions. Implementations **MUST** support canonical conversion from a
language-native ID to a Canonical ID (Algorithm A02, below). A02 receives a valid identifier in
the source language; it does not repair an arbitrary string. A value that cannot become a
Canonical ID is rejected at step 5, rather than rewritten. Separately, an operator can replace
the ID that discovery derives for a given module file through an ID map file (below).

```text
Algorithm: normalize_to_canonical_id(local_id, language)

Input:
  local_id  — Language-native format ID (e.g., Rust's "executor::validator::db_params")
  language  — Source language identifier (python | rust | go | java | typescript)

Output:
  canonical_id — Dot-separated snake_case format Canonical ID

Steps:
  1. Determine separator sep based on language:
     - python: "."  |  rust: "::"  |  go: "."  |  java: "."  |  typescript: "."
  2. segments ← Split local_id by sep
  3. For each segment, perform snake_case_identifier normalization:
     a. If segment contains no ASCII uppercase character (U+0041–U+005A),
        return it unchanged.
     b. Otherwise insert one "_" at each ASCII case boundary:
        - ASCII lowercase or digit followed by ASCII uppercase
        - ASCII uppercase followed by ASCII uppercase then ASCII lowercase
     c. Map each ASCII uppercase character to its ASCII lowercase counterpart.
        Leave every other code point unchanged.
     d. Return. Do not collapse, strip, replace, or otherwise repair characters.
  4. canonical_id ← Join all segments with "."
  5. Validate canonical_id conforms to ID EBNF syntax (see §2.7)
  6. Return canonical_id
```

`snake_case_identifier` preserves leading and trailing underscores. A trailing underscore can
pass §2.7; a leading underscore fails it and an operator who needs a different registered ID uses
`id_map.overrides`, not an inferred repair. The case operation is deliberately ASCII-scoped,
matching §2.7's ASCII output alphabet: a non-ASCII identifier is preserved through step 3 and
rejected by step 5. Implementations **MUST NOT** replace an out-of-alphabet character and return
the replacement as a Canonical ID. An existing `__` remains `__`; this operation only adds case
boundary underscores.

**ID map file.** `id_map.overrides` (§9.1) is the path of a YAML map file. A map supplied directly to the registry or discoverer (`Registry(id_map_path=…)` / `idMapPath` / `DefaultDiscoverer::with_id_map`) takes precedence over the key (D-73). The file carries a top-level `mappings` list; each entry maps one module file, by its path relative to the extension root, to the Canonical ID it is registered under:

```yaml
# apcore.yaml
id_map:
  overrides: "./id_map.yaml"
```

```yaml
# id_map.yaml
mappings:
  - file: "executor/validator/db_params.py"   # relative to the extension root
    id: "executor.validation.db_params"
```

1. During discovery, after Algorithm A01 has derived each file's ID, a file named by an entry's `file` is registered under that entry's `id` instead. A file the map does not name keeps its derived ID. The replacement ID is validated like any other discovered ID (§2.6, §2.7); one that fails validation is not registered.
2. A configured map file that does not exist fails with `CONFIG_NOT_FOUND`. One that does not parse, or whose top level has no `mappings` list, fails with `CONFIG_INVALID`.
3. An entry without `file` is skipped with a warning.
4. An entry's `file` is resolved against the extension root the file is discovered under, in every implementation; it is never resolved against the working directory or the map file's directory. An entry carries `file` and `id` only (D-138).
5. `id_map.overrides` is path-typed (§9.2.1). `null` means no ID map, and an empty value — including a set-but-empty environment variable — falls through to the next tier (§9.2.1 requirement 5) (D-138).

#### 2.2.1 Bare-Name Canonicalization

SDKs **MUST** expose `canonicalize_name(name)` (TypeScript: `canonicalizeName`) for converting an arbitrary name, such as a CLI subcommand, to **one** §2.7 segment. This is a separate, explicitly repairing operation; it **MUST NOT** change A02, split a language-native ID, register a module, or invent a prefix for an invalid start.

The public `CanonicalNameResult` has `original_name`, nullable `canonical_name`, and nullable `error` fields (TypeScript: `originalName` and `canonicalName`). `CanonicalNameError` identifies one of `empty_name`, `non_ascii`, `invalid_start`, or `name_too_long`. For a string input the function **MUST** return a result, rather than raise an exception or panic; `original_name` **MUST** retain the input exactly. A success has a canonical segment and no error; a failure has no canonical segment and exactly one error.

Implementations **MUST** apply these steps in order:

1. If any input character is outside ASCII, return `non_ascii` before trimming or case conversion. Implementations **MUST NOT** transliterate, delete, or replace non-ASCII characters to manufacture a legal-looking name.
2. Trim leading and trailing ASCII characters outside `[A-Za-z0-9_]`. Existing leading and trailing underscores are retained.
3. Apply A02's ASCII case-boundary insertion and ASCII lowercase conversion to the remaining name.
4. Replace each maximal run of ASCII characters outside `[A-Za-z0-9_]` with one underscore. Existing underscore runs remain unchanged. Dots and colons are name punctuation here, not namespace or language separators.
5. If the candidate is empty, return `empty_name`; otherwise, if its first character is not `[a-z]`, return `invalid_start`.
6. If the candidate exceeds 192 ASCII characters, return `name_too_long`. Implementations **MUST NOT** truncate it.
7. Return the candidate with no error.

This operation checks segment syntax only. A reserved word such as `system` is a syntactically valid segment; namespace reservation, the full ID's length, and normalization collisions remain subject to §2.5–§2.7 during scanning and registration. Different names can produce the same segment, so a caller **MUST NOT** treat this function as proof that a module ID is unique or registrable.

Examples: `cat-file` → `cat_file`, `api::GetUser` → `api_get_user`, `a___b` → `a___b`, `2fa` → `invalid_start`, `getÜber` → `non_ascii`. Shared verification: `conformance/fixtures/canonicalize_name.json`.

### 2.3 Special Word Handling

Rules for handling abbreviations when converting class names:

```yaml
abbreviations:
  # Common abbreviations
  words: [http, api, db, id, url, sql, json, xml, html, css, tcp, udp, ip]

  # Rule: Treat abbreviations as normal words, capitalize only first letter
  # Reason: HttpJsonParser is more readable than HTTPJSONParser

  # Examples
  examples:
    id: "api.handler.http_json_parser"
    class: "HttpJsonParser"      # Not HTTPJSONParser
```

### 2.4 Version Number Handling

```yaml
versioning:
  # Filename format
  pattern: "{name}_v{major}.{ext}"

  # Examples
  examples:
    - file: "db_params.py"       # No version = default version
      id: "executor.validator.db_params"

    - file: "db_params_v2.py"
      id: "executor.validator.db_params_v2"

  # Version resolution
  resolution:
    default: "latest"            # Use latest version by default
    explicit: true               # Allow explicit specification: module_id@v2
```

### 2.5 Reserved Words

```yaml
reserved_words:
  # Tested against the FIRST segment of an ID only (§2.6 step 2)
  framework: [system, internal, core, apcore, plugin, schema, acl]
```

`ephemeral` is not a reserved word: the `ephemeral.*` namespace is restricted by registration path — `Registry.register()` only — rather than refused, and a reserved word would make `register()` reject every ID in it (§2.5.1). A segment that starts with an underscore or a digit is already excluded by the Canonical ID grammar (§2.7).

**Reserved namespace semantics:**

| Namespace | Purpose | Registration mechanism |
|---|---|---|
| `system.*` | Built-in framework modules (health, manifest, usage, control) | Framework-internal only (e.g., `Registry.register_internal()`); user code MUST NOT register `system.*` IDs |
| `internal.*` | Reserved for SDK-private modules; not intended for user code | Implementation-defined |
| `core.*` | Reserved for future spec promotion of metadata extension keys | Reserved — no current use |
| `apcore.*`, `plugin.*`, `schema.*`, `acl.*` | Reserved for framework subsystem extensions | Reserved — no current use |
| `ephemeral.*` | Programmatically-generated runtime modules (Agent-synthesized tools, on-the-fly composition) | Standard `Registry.register()` only; framework-internal `register_internal()` MUST reject `ephemeral.*` IDs. See §2.5.1 for the full namespace contract. |

#### 2.5.1 The `ephemeral.*` Namespace

The `ephemeral.*` namespace holds modules created programmatically at runtime: agent-synthesized
tools, on-the-fly compositions of existing modules, and per-session scratch tools. Such a module
has no filesystem source. Its ID is supplied by the registering caller and is validated against the
Canonical ID grammar (§2.7) like any other; Algorithm A01 (§2.1) governs discovery only and does
not constrain `Registry.register()`.

**Membership.** A module ID belongs to the namespace when it equals `ephemeral` or begins with
`ephemeral.`. An ID whose first segment merely starts with those letters (`ephemerals.tool`) does
not.

**Registration.**

1. `Registry.register()` is the only registration path for an `ephemeral.*` ID.
2. `register_internal()`, or its equivalent privileged API, **MUST** reject an `ephemeral.*` ID
   with an error that directs the caller to `Registry.register()`.
3. Discovery **MUST NOT** populate the namespace. An `ephemeral.*` ID yielded by filesystem
   discovery (§3.6) or by a custom discoverer is never registered; filesystem discovery that
   derives one fails with an error.
4. The errors of rule 2 and rule 3 carry the code `INVALID_MODULE_ID` (§8.2) (D-148).

Rationale: each reserved namespace maps to exactly one registration path — `system.*` only
through `register_internal()` (§6.6.1), `ephemeral.*` only through `register()`. That keeps
framework-provenance and caller-provenance modules distinct in the audit trail, and keeps an
agent-synthesized module off the privileged path that exists to bypass the reserved-namespace
check.

**Annotations.**

1. An `ephemeral.*` module **SHOULD** declare `requires_approval: true` (§4.4), so that
   agent-synthesized code does not run without a human decision.
2. An `ephemeral.*` module **SHOULD** declare `discoverable: false` (§4.4). It remains callable by
   exact ID.
3. When the effective `requires_approval` of an `ephemeral.*` module being registered — the union
   of its code-level and metadata annotation sources (§7.4) — is not `true`, `Registry.register()`
   **SHOULD** log a warning. The omission is not an error and does not fail the registration.

**Access control and approval.** A call to an `ephemeral.*` module passes the ACL check (§6) and
the approval gate (§7) exactly as a call to any other module does; the namespace carries no
exemption from either.

**Audit events.** Each registration and each unregistration of an `ephemeral.*` module **MUST**
produce exactly one `apcore.registry.module_registered` or `apcore.registry.module_unregistered`
event (§9.16.2) — never the plain registry event plus a second contextual one. The event's
`module_id` is the ephemeral ID, and its payload carries:

| Key | Value |
|---|---|
| `caller_id` | `context.caller_id` of the registering call; `"@external"` when it is absent, null or empty |
| `identity` | A snapshot of `context.identity` with credential-bearing attributes redacted or omitted; `null` when the context carries no identity |
| `namespace_class` | `"ephemeral"` |

All three keys are always present. The rule holds for the bare ID `ephemeral` exactly as for
`ephemeral.<name>`. An implementation's standard bootstrap — the client with the event system
enabled (`sys_modules.events.enabled: true`, §9.15.3) — **MUST** deliver the event to the event
emitter it wires, and a registration or unregistration that is given no context reports
`caller_id: "@external"` and `identity: null` (D-148).

Registrations outside the namespace carry the payload §9.16.2 defines.

**Lifecycle.** An `ephemeral.*` module remains registered until `Registry.unregister()` removes it;
the framework does not expire it.

**Isolation.** Sandboxing the code an `ephemeral.*` module executes is the host's responsibility.
This specification governs the module's registration, access control, approval and audit, not its
execution environment.

### 2.6 ID Conflict Detection

Implementations **MUST** perform conflict detection during module scanning, module registration, and dynamic loading.

```text
Algorithm: detect_id_conflicts(new_id, existing_ids, reserved_words)

Input:
  new_id         — Canonical ID to be registered
  existing_ids   — Set of already registered IDs
  reserved_words — Set of reserved words (§2.5)

Output:
  conflict_result — { type: string, severity: "error" | "warning", message: string } | null

Steps:
  1. Exact duplication detection:
     If new_id ∈ existing_ids → Return { type: "duplicate_id", severity: "error" }
  2. Reserved word detection (FIRST SEGMENT ONLY — see below):
     first_segment ← new_id up to the first "." (the whole ID when it has none)
     If first_segment ∈ reserved_words → Return { type: "reserved_word", severity: "error" }
  3. Case collision detection:
     normalized_new ← lowercase(new_id)
     For each existing_id ∈ existing_ids:
       normalized_existing ← lowercase(existing_id)
       If normalized_new == normalized_existing and new_id ≠ existing_id:
         → Return { type: "case_collision", severity: "warning" }
  4. Return null (no conflict)

Complexity: O(n), where n is the number of registered IDs
```

**Step 2 tests the first segment and nothing else.**

A reserved word claims a **namespace**, not a token. §2.5 describes `system.*`, `internal.*` and `apcore.*` as namespaces; §6.6.1 restricts registration of IDs **prefixed** `system.`. Ownership of a prefix is what the reservation is for, and only the first segment can assert it: `foo.system.bar` is not in the `system` namespace and impersonates nothing.

Segments after the first are **unrestricted**, including when they equal a reserved word: `executor.schema.validate`, `orchestrator.core.dispatch` and `api.acl.check` are legal IDs. They claim no namespace and shadow nothing, so rejecting them would buy no security and cost a large part of the natural naming space. First-segment enforcement is sufficient against threat T8, impersonation of `system.*` ([security-considerations.md §2.1](./security-considerations.md#21-module-id-spoofing-t8)).

```yaml
conflict_detection:
  when: [Module scanning, Module registration, Dynamic loading]

  types:
    duplicate_id:
      description: "Same ID already exists"
      action: "error"

    reserved_word:
      description: "Uses reserved word"
      action: "error"

    case_collision:
      description: "Only differs in case (cross-language conflict risk)"
      action: "warning"
```

### 2.7 ID Formal Grammar

The formal definition of Canonical ID uses EBNF notation. All implementations **MUST** reject IDs that do not conform to this grammar.

```ebnf
(* apcore Canonical ID EBNF *)

canonical_id    = segment , { "." , segment } ;
segment         = lower_alpha , { lower_alpha | digit | "_" } ;
lower_alpha     = "a" | "b" | "c" | "d" | "e" | "f" | "g" | "h" | "i"
                | "j" | "k" | "l" | "m" | "n" | "o" | "p" | "q" | "r"
                | "s" | "t" | "u" | "v" | "w" | "x" | "y" | "z" ;
digit           = "0" | "1" | "2" | "3" | "4" | "5" | "6" | "7" | "8" | "9" ;

(* Constraints *)
(* 1. canonical_id total length MUST NOT exceed 192 characters *)
(* 2. the FIRST segment MUST NOT be a reserved word (§2.5, §2.6 step 2), except for an ID *)
(*    registered through register_internal() (§6.6.1); later segments are unrestricted *)
(* 3. segment MUST NOT start with a digit (guaranteed by production) *)
```

```ebnf
(* In multi-class discovery mode, module_id = base_id "." class_segment where *)
(* class_segment is the snake_case-converted class name. The full ID must still *)
(* conform to the canonical_id production above. *)
```

Equivalent regular expression for the production (constraints 1 and 2 are checked separately): `^[a-z][a-z0-9_]*(\.[a-z][a-z0-9_]*)*$`

---

## 3. Directory Specification

Filesystem layout does not participate in Core registration. Kit owns explicit scanning and file discovery. The normative replacement is the [Kit Toolkit Discovery Specification](https://apcore-kit.apstack.org/spec/toolkit-discovery/).

### 3.1 Standard Directory Structure

See the [Kit Toolkit Discovery Specification](https://apcore-kit.apstack.org/spec/toolkit-discovery/#2-host-directory-layout) for the host directory layout and explicit discovery.

### 3.2 Layer Definitions

Kit owns host-layer composition and metadata loading. See the [Kit Toolkit Discovery Specification](https://apcore-kit.apstack.org/spec/toolkit-discovery/#2-host-directory-layout) and the [Kit dependency graph](https://apcore-kit.apstack.org/spec/0.3-layer-architecture/).

### 3.3 ID Generation Rules

Core defines [canonical module IDs](#2-naming-specification). Kit resolves paths and file-based ID mappings before registration; the derivation rules are in the [Kit Toolkit Discovery Specification](https://apcore-kit.apstack.org/spec/toolkit-discovery/#3-canonical-id-derivation).

### 3.4 Symbolic Link Handling

Kit owns filesystem traversal and symlink containment. See the [Kit Toolkit Discovery Specification](https://apcore-kit.apstack.org/spec/toolkit-discovery/#5-symlink-policy).

### 3.5 Hidden File Handling

Kit owns hidden-file filtering during explicit filesystem discovery. See the [Kit Toolkit Discovery Specification](https://apcore-kit.apstack.org/spec/toolkit-discovery/#4-hidden-and-ignored-entries).

### 3.6 Scanning Algorithm

Kit loads metadata and explicitly registers selected modules. Reflection-based discovery and automatic filesystem watching are retired. See the [Kit Toolkit Discovery Specification](https://apcore-kit.apstack.org/spec/toolkit-discovery/#6-scanning-algorithm).

---

## 4. Schema Specification

### 4.1 Overview

All modules **MUST** define `input_schema` and `output_schema` to support:
- LLM tool calling (MCP compatible)
- Runtime data validation
- Automatic API documentation generation
- Cross-language interoperability

### 4.2 Schema Format

The `input_schema` and `output_schema` **MUST** use [JSON Schema Draft 2020-12](https://json-schema.org/draft/2020-12/json-schema-core). The `*.schema.yaml` file is a module document containing those Schemas. Its top-level `$schema` identifies the [APCore module document Schema](https://apcore.apstack.org/schemas/module-schema.schema.json). A `$schema` inside an input or output Schema identifies that Schema's dialect, `https://json-schema.org/draft/2020-12/schema`.

**Compliance Requirements:**

| Requirement | Level | Description |
|------|------|------|
| Core vocabulary | **MUST** | Identifiers, references, and definitions such as `$id`, `$schema`, `$ref`, and `$defs` |
| Applicator vocabulary | **MUST** | Subschema application such as `properties`, `additionalProperties`, `items`, and `anyOf` |
| Validation vocabulary | **MUST** | Assertions such as `type`, `required`, `minimum`, `pattern`, and `enum` |
| Module document `$schema` | **SHOULD** | Declare the APCore module document Schema URI at the top of the file |
| APCore extensions | **MUST** | Use the `x-` prefix for custom extensions. See [§4.3](#43-llm-extension-fields). |
| `additionalProperties` | **SHOULD** | Explicitly set `additionalProperties: false` for a closed input object |

See [Type Mapping §17.2](type-mapping.md#172-requirement-table) for the keyword support and rejection rules. Use a type array such as `["string", "null"]`, or an `anyOf` branch with `{"type": "null"}`, to accept null. `nullable` is an OpenAPI 3.0 keyword and has no validation effect in Draft 2020-12. The unknown-keyword rule in [§4.15](#415-edge-case-handling) applies to it.

```yaml
# schemas/executor/validator/db_params.schema.yaml

$schema: "https://apcore.apstack.org/schemas/module-schema.schema.json"
version: "1.0.0"
module_id: "executor.validator.db_params"

# Module description (LLM readable)
description: |
  Validates database operation parameters, checks table name format and SQL syntax safety.
  Suitable for pre-validation before executing SQL.

# Input Schema
input_schema:
  type: object
  properties:
    table:
      type: string
      pattern: "^[a-z][a-z0-9_]*$"
      description: "Target database table name"
      x-llm-description: "Database table name, only lowercase letters, numbers, and underscores allowed, must start with a letter"
      x-examples: ["user_info", "order_detail", "product_catalog"]

    sql:
      type: string
      description: "SQL statement"
      x-llm-description: "SQL statement to execute, will undergo safety checks"
      x-constraints: "Dangerous operations like DROP, TRUNCATE are not allowed"

    timeout:
      type: integer
      default: 30
      minimum: 1
      maximum: 300
      description: "Timeout in seconds"

  required: [table, sql]
  additionalProperties: false

# Output Schema
output_schema:
  type: object
  properties:
    valid:
      type: boolean
      description: "Whether validation passed"

    message:
      type: string
      description: "Validation result message"

    errors:
      type: array
      items:
        type: object
        properties:
          field:
            type: string
          code:
            type: string
          message:
            type: string
      description: "Error details list"

    warnings:
      type: array
      items:
        type: string
      description: "Warning messages"

  required: [valid]

# Error Schema (optional)
error_schema:
  type: object
  properties:
    code:
      type: string
      enum: [INVALID_TABLE, DANGEROUS_SQL, TIMEOUT, INTERNAL_ERROR]
    message:
      type: string
    details:
      type: object
  required: [code, message]
```

### 4.3 LLM Extension Fields

| Field | Type | Description |
|------|------|------|
| `x-llm-description` | string | Dedicated description for LLM (see usage guide below) |
| `x-examples` | array | Example values to help LLM understand value range |
| `x-constraints` | string | Business constraint description |
| `x-sensitive` | boolean | Mark sensitive fields (e.g., passwords), LLM should not log |

#### Relationship between `description` and `x-llm-description`

| Field | Audience | Purpose |
|------|------|------|
| `description` | All consumers (humans, AI, doc generators) | Universal field description, exported to AI protocols as field description |
| `x-llm-description` | AI/LLM only | Use only when AI description needs to be **significantly different** from human description |

**Use Cases:**

- Security warnings: AI needs additional security constraint hints (e.g., "only SELECT statements allowed")
- Usage guidance: Special behavior constraints when AI calls (e.g., "don't hard-code this value")
- Semantic supplementation: description is concise for humans, but AI needs more context to fill correctly

**Export Rules:**

- Adapters **SHOULD** prefer `x-llm-description`: If field has both `description` and `x-llm-description`, replace `description` with `x-llm-description` when exporting to AI protocols
- If field has only `description`, export as-is
- Strict mode export (§4.16) strips all `x-*` fields, always using `description`

**Anti-pattern:** Don't add `x-llm-description` to every field. For most fields, `description` is sufficient for both humans and AI, use `x-llm-description` only when there's a clear difference in needs.

#### `x-constraints` Usage Guidance

`x-constraints` is for **business rules that JSON Schema keywords cannot express**. Do not use it to duplicate what JSON Schema already provides natively:

| Constraint Type | Correct Approach | Incorrect Approach |
|------|------|------|
| Number range | `"minimum": 0, "maximum": 100` | `"x-constraints": "Value must be 0-100"` |
| String pattern | `"pattern": "^[A-Z]{3}$"` | `"x-constraints": "Must be 3 uppercase letters"` |
| Fixed options | `"enum": ["a", "b", "c"]` | `"x-constraints": "One of a, b, or c"` |
| Cross-field rule | `"x-constraints": "end_date must be after start_date"` | ✅ Correct use |
| Domain rule | `"x-constraints": "User must have verified email"` | ✅ Correct use |

When a constraint can be expressed as a JSON Schema keyword (`minimum`, `maximum`, `pattern`, `enum`, `minLength`, `maxLength`, `multipleOf`), always prefer the keyword. `x-constraints` is the **last resort** for constraints that are inherently natural-language.

### 4.4 Module Behavior Annotations (Annotations)

**Annotations are module-level behavior metadata** that help AI/LLM make invocation decisions.

```yaml
# Module behavior annotations specification
annotations:
  type: object
  properties:
    readonly:
      type: boolean
      default: false
      description: "Whether module is read-only (no side effects). true means no state modification."

    destructive:
      type: boolean
      default: false
      description: "Whether module has destructive operations. true means may delete/overwrite data."

    idempotent:
      type: boolean
      default: false
      description: "Whether module is idempotent. true means repeated calls with same parameters won't produce additional side effects."

    requires_approval:
      type: boolean
      default: false
      description: "Whether THIS MODULE requires human approval before execution. A module-level declaration, not the governance-effective value — see the note below. When an ApprovalHandler is configured, the Executor enforces this at runtime (see §7 Approval System)."

    discoverable:
      type: boolean
      default: true
      description: "Whether the module appears in enumeration surfaces (Registry.list(), manifest export, MCP tools/list). false hides the module from discovery while keeping it callable by ID — caller must already know the module ID. ephemeral.* modules SHOULD set discoverable: false (§2.5.1)."

    open_world:
      type: boolean
      default: true
      description: "Whether involves external systems. true means connects to external APIs/services/network."

    streaming:
      type: boolean
      default: false
      description: "Whether module supports streaming output. true means module can emit partial results progressively."

    cacheable:
      type: boolean
      default: false
      description: "Whether the module output can be cached. true means identical inputs produce identical outputs within cache_ttl."

    cache_ttl:
      type: integer
      default: 0
      description: "Suggested cache duration in seconds. 0 means no caching. Only meaningful when cacheable=true."

    cache_key_fields:
      type: array
      items:
        type: string
      default: null
      description: "Input fields that determine cache key. null means all input fields are used. Only meaningful when cacheable=true."

    paginated:
      type: boolean
      default: false
      description: "Whether the module returns paginated results. true means the module accepts pagination parameters (cursor/offset) and returns partial result sets."

    pagination_style:
      type: string
      default: cursor
      description: "Pagination strategy. Well-known values: 'cursor' (opaque continuation token), 'offset' (numeric offset+limit), 'page' (page-number-based). Custom strategies are allowed. Only meaningful when paginated=true."
      examples: [cursor, offset, page]

    extra:
      type: object
      additionalProperties: true
      default: {}
      description: "Open extension map for ecosystem-specific or vendor annotation metadata. Keys SHOULD use a `<namespace>.<name>` form (e.g. `mcp.category`, `cli.approval_message`, `a2a.skill_id`). The `core.*` namespace is RESERVED for future spec promotion. Wire-format rules in §4.4.1 are normative."
```

**Annotations Design Principles:**

| Principle | Description |
|------|------|
| All optional | Use default values when not defined |
| Hints + Enforcement | Most annotations are hints for AI; `requires_approval` can be enforced at runtime via the Approval System (§7) |
| Aligned with MCP | Field design compatible with MCP ToolAnnotations |
| Extensible | Can add new fields without breaking compatibility |

!!! warning "`requires_approval: false` does not mean no approval will be required"
    The annotation is a **module-level declaration**: it says whether *this module* always
    needs a human. It is one of several sources, and §6.9 rows 3–5 compose
    them by union — an ACL rule carrying `approval: required` (§6.1.6), an `ExecutionPolicy`
    override, or `gate_destructive` can each require approval for a **particular call** on a
    module whose annotation says `false`. A client that reads the annotation and stops there
    under-warns.

    The **governance-effective** value is call-site dependent, because the ACL condition that
    decides it reads what the call carries (§6.1.7). It is obtained from `Executor.validate()`
    (§7.9.5), which reports the same verdict the approval gate will enforce. The annotation
    describes the **module**; the preflight describes the **call**.

    Ignoring this is not unsafe — the gate still fails closed and asks the human at execution
    time. What is lost is the client's ability to say *in advance* that a call will need
    approval, which is why the annotation is read before calling.

    **Why this is not a `conditional` tri-state.** The module author cannot know the answer:
    it depends on the ACL the *deployment* loads and the policy it configures, none of which
    is visible when the annotation is written. A third value would have to be computed by the
    framework from the loaded governance config rather than declared — which is `validate()`
    under another name, on a field every consumer reads as a boolean.

**AI usage of Annotations decision examples:**

```text
readonly=true         → AI can call safely, no confirmation needed
destructive=true      → AI should warn user before calling
idempotent=true       → AI can safely retry failed calls
requires_approval=true → AI must seek user consent; Executor enforces via ApprovalHandler (§7)
requires_approval=false → this MODULE asks for none; the CALL may still need one — preflight to find out (§7.9.5)
discoverable=false    → AI / orchestrator hides the module from enumeration surfaces (still callable by exact ID)
open_world=true       → AI knows this call involves external systems, may be slow
streaming=true        → AI knows this module emits partial results progressively
cacheable=true        → AI knows it can reuse previous results within cache_ttl
paginated=true        → AI knows to pass pagination params and expect partial results
```

#### 4.4.1 Annotations Extension Field (`extra`) — Wire Format

`ModuleAnnotations` carries an open extension map under the field `extra`, used by ecosystem packages and vendor integrations to attach metadata that is not part of the core annotation set. The on-the-wire JSON shape is normative across all SDK implementations.

**Producer rules:**

1. Implementations **MUST** serialize annotation extension data as a nested JSON object under the key `extra`.
2. Implementations **MUST NOT** flatten extension keys onto the annotations root object.
3. Producers **MUST NOT** emit both a nested `extra.k` and a top-level `k` for the same key in the same payload.
4. When `extra` is empty, producers **SHOULD** emit `"extra": {}` rather than omitting the field, to keep the wire shape stable across SDKs.

**Consumer rules:**

5. Consumers **MUST** accept the canonical nested form `{"extra": {...}}`.
6. Consumers **MAY** accept top-level overflow keys (i.e. unknown keys at the annotations root) as a compatibility shim. Such keys **MUST** be normalized into the nested `extra` object on deserialize and re-serialized in nested form.
7. When a deserialization input contains BOTH a nested `extra.k` and a top-level `k` with the same key, **the nested value MUST win**.
8. When `extra` is absent or `null`, consumers **MUST** treat it as an empty object.

**Key naming:**

9. `extra` keys **SHOULD** use the form `<namespace>.<name>`, where `<namespace>` identifies the consuming subsystem or vendor (e.g. `mcp.category`, `cli.approval_message`, `a2a.skill_id`, `vendor.acme.priority`).
10. The `core.*` namespace is **RESERVED** for future promotion of `extra` keys into standard `Annotations` fields.
11. Dots in `extra` keys are part of the literal key string. Implementations **MUST NOT** interpret `a.b.c` as a nested path on either serialize or deserialize.
12. Extension keys **MUST NOT** collide with any canonical field name listed in §4.4. If a collision is observed during deserialization, the canonical field **MUST** win and the extension key **MUST** be discarded with a warning.

**Promotion to standard fields:**

13. When a community-adopted `extra` key is promoted to a standard `Annotations` field in a future spec version, that change **MUST** go through one MINOR deprecation cycle in which both forms (the new standard field AND the `extra.<old_key>` entry) are accepted by consumers, before the `extra` form is removed.

**Conformance:** Cross-language behavior is locked by `../../conformance/fixtures/annotations_extra_round_trip.json`.

**Example (canonical wire form):**

```json
{
  "readonly": true,
  "destructive": false,
  "idempotent": true,
  "requires_approval": false,
  "open_world": true,
  "streaming": false,
  "cacheable": false,
  "cache_ttl": 0,
  "cache_key_fields": null,
  "paginated": false,
  "pagination_style": "cursor",
  "discoverable": true,
  "extra": {
    "mcp.category": "tools",
    "cli.approval_message": "Are you sure?"
  }
}
```

### 4.5 Module Usage Examples (Examples)

**Examples provide concrete input/output examples** to help AI/LLM understand complex modules more accurately.

```yaml
# Module examples specification
examples:
  type: array
  items:
    type: object
    properties:
      title:
        type: string
        description: "Example title"

      description:
        type: string
        description: "Example description (optional)"

      inputs:
        type: object
        description: "Example input (must conform to input_schema)"

      output:
        type: object
        description: "Example output (optional, conforms to output_schema)"
    required: [title, inputs]
```

**Example:**

```yaml
examples:
  - title: "Send plain text email"
    description: "Send plain text email via SMTP"
    inputs:
      to: "user@example.com"
      subject: "Hello"
      body: "World"
    output:
      success: true
      message_id: "msg_123"

  - title: "Send HTML email"
    description: "Send HTML format email to multiple recipients via SMTP"
    inputs:
      to: ["user1@example.com", "user2@example.com"]
      subject: "Notification"
      html: "<h1>Hello</h1>"
      smtp_host: "smtp.example.com"
      smtp_port: 587
    output:
      success: true
      message_id: "msg_456"
```

**Examples Design Principles:**

| Principle | Description |
|------|------|
| All optional | Not providing examples doesn't affect module functionality |
| Inputs must be valid | inputs must conform to input_schema |
| Multi-scenario coverage | Recommend covering typical usage and edge cases |
| Aligned with Anthropic | Similar to Anthropic input_examples, improves LLM understanding |

### 4.6 Module Extension Metadata (Metadata)

**Metadata is a completely open dict** for custom extensions beyond the framework protocol.

```yaml
# Module metadata specification
metadata:
  type: object
  additionalProperties: true
  description: "Free extension metadata, framework doesn't validate content"
```

**Common usage examples:**

```yaml
metadata:
  # Performance hints
  cost_per_call: 0.001
  avg_latency_ms: 500
  max_latency_ms: 5000

  # Data sensitivity
  data_sensitivity: ["PII"]

  # Operations info
  owner: "email-team"
  sla: "99.9%"
  documentation_url: "https://docs.example.com/send-email"

  # Custom business fields
  billing_category: "communication"
```

**Recommended AI Metadata Conventions:**

When modules are consumed by AI agents, the following metadata keys help agents understand when, how, and at what cost to use a module. These are conventions, not enforced by the framework.

**Intent Hints** — Help agents decide whether to use this module:

```yaml
metadata:
  # AI intent hints (all optional, free-form strings)
  x-when-to-use: "Use when the user wants to send a transactional email (order confirmation, password reset, etc.)"
  x-when-not-to-use: "Do not use for marketing/bulk emails; use the bulk-email module instead"
  x-common-mistakes: "Forgetting to set reply_to; passing HTML in plain_text field"
  x-workflow-hints: "Call validate-email module first to verify recipient address exists"
```

**Planning Hints** — Help agents build multi-step plans:

```yaml
metadata:
  # Preconditions: what must be true before calling this module
  x-preconditions:
    - "User must be authenticated"
    - "module.validate_card must have succeeded"

  # Postconditions: what will be true after calling this module
  x-postconditions:
    - "Payment record created in database"
    - "Confirmation email queued"

  # Side effects: external state changes caused by this module
  x-side-effects:
    - "Charges credit card via Stripe API"
    - "Writes to orders table"
```

**Performance & Cost Hints** — Help agents make cost-aware decisions:

```yaml
metadata:
  # Cost estimation (units are implementation-defined, e.g., USD)
  x-cost-per-call: 0.001
  x-avg-latency-ms: 500
  x-max-latency-ms: 5000

  # SLA targets (for monitoring; enforcement is an ecosystem concern)
  x-sla:
    availability: 0.999
    p95_latency_ms: 500
```

**Trust & Verification Hints** — Help agents assess output reliability:

```yaml
metadata:
  # Output source: where does the data come from?
  x-output-source: "database"    # database | api | generated | cached | computed
  # Verification hint: how to cross-check the output
  x-verification-hint: "Cross-check amounts with accounting.get_balance"
```

**Routing & Verification Hints** — Help orchestrators choose the right model, inject required state, and preflight destructive calls:

```yaml
metadata:
  # Reasoning demand: hint to upstream model routers for tier selection
  x-reasoning-demand: medium     # one of: low | medium | high

  # Context keys this module reads from context.data
  # (does NOT include framework-owned Context fields like trace_id, caller_id)
  x-required-context-keys:
    - user_preferences
    - billing_account_id

  # Dry-run capability: module-level signal that Executor.validate() is meaningful
  x-supports-dry-run: true
```

| Key | Category | Purpose |
|-----|----------|---------|
| `x-when-to-use` | Intent | Positive guidance: scenarios where this module is the right choice |
| `x-when-not-to-use` | Intent | Negative guidance: scenarios where a different module should be used |
| `x-common-mistakes` | Intent | Known pitfalls that AI agents (and humans) frequently encounter |
| `x-workflow-hints` | Intent | Suggested pre/post steps or related modules in a typical workflow |
| `x-preconditions` | Planning | What must be true before calling this module |
| `x-postconditions` | Planning | What will be true after successful execution |
| `x-side-effects` | Planning | External state changes caused by this module |
| `x-cost-per-call` | Performance | Estimated cost per invocation |
| `x-avg-latency-ms` | Performance | Average execution latency in milliseconds |
| `x-max-latency-ms` | Performance | Maximum expected latency in milliseconds |
| `x-sla` | Performance | SLA targets (availability, latency percentiles) |
| `x-output-source` | Trust | Data provenance: database, api, generated, cached, computed |
| `x-verification-hint` | Trust | How to cross-check the output for correctness |
| `x-reasoning-demand` | Routing | One of `low`/`medium`/`high`. Hint of the minimum reasoning capability the calling agent needs; consumed by upstream model routers for tier selection. |
| `x-required-context-keys` | Planning | Array of `context.data` key names the module reads. Does **not** include framework-owned Context fields (`trace_id`, `caller_id`, etc.). |
| `x-supports-dry-run` | Verification | Boolean. Module-level signal that `Executor.validate()` (see §12.2) is meaningful for this module — i.e., the module overrides `preflight()` and/or has no destructive side-effects pre-execute. |

**Metadata Design Principles:**

| Principle | Description |
|------|------|
| Completely free | Framework doesn't validate or interpret metadata content |
| Can be used by middleware | Middleware can read metadata for custom logic |
| Doesn't affect execution | metadata doesn't participate in module execution flow |
| Open extension | When custom needs arise, metadata is the first landing spot |

### 4.7 Three-layer Metadata Summary

```text
┌───────────────────────────────────────────────────────────┐
│                  Module Metadata Three-layer Design        │
├───────────────────────────────────────────────────────────┤
│                                                           │
│  ┌─────────────────────────────────────────────────┐     │
│  │  Core Layer (Required)                          │     │
│  │  input_schema / output_schema / description     │     │
│  │  → AI understands "what" the module does        │     │
│  └─────────────────────────────────────────────────┘     │
│                          ↓                                │
│  ┌─────────────────────────────────────────────────┐     │
│  │  Annotation Layer (Optional, type-safe)         │     │
│  │  annotations / examples / name / tags / version │     │
│  │  → AI understands "how to use" the module       │     │
│  └─────────────────────────────────────────────────┘     │
│                          ↓                                │
│  ┌─────────────────────────────────────────────────┐     │
│  │  Extension Layer (Optional, free dict)          │     │
│  │  metadata: dict[str, Any]                       │     │
│  │  → Custom extension needs (framework unconstrained)  │
│  └─────────────────────────────────────────────────┘     │
│                                                           │
└───────────────────────────────────────────────────────────┘
```

### 4.8 Description and Documentation Field Specification

#### 4.8.1 Design Principles

apcore adopts the **Progressive Disclosure** design pattern, referencing the [Claude Agent Skills standard](https://github.com/anthropics/skills), splitting module information into brief description and detailed documentation:

| Field | Required | Length Limit | Markdown | Purpose |
|------|--------|----------|----------|------|
| `description` | **Required** | No default limit; ≤200 characters **recommended** (§9.1.2) | No | Brief module function description for AI quick matching and understanding |
| `documentation` | Optional | No default limit; ≤5000 characters **recommended** (§9.1.2) | Yes | Detailed documentation including usage scenarios, constraints, configuration requirements |

**Core Philosophy:**

```text
AI Module Discovery Flow:
├─ Phase 1: Module Discovery
│   └─ Read all modules' description (≤200 chars)
│   └─ Quickly determine candidate modules
│
├─ Phase 2: Invocation Decision
│   └─ Read candidate modules' Schema + Annotations
│   └─ Optionally read documentation (detailed info)
│   └─ Confirm parameters and behavior characteristics
│
└─ Phase 3: Execution Preparation
    └─ Read detailed documentation (documentation/docstring)
    └─ Learn detailed usage and examples
```

**Standard Correspondence:**

| apcore | Claude Skill | OpenAPI | JSON Schema |
|--------|-------------|---------|-------------|
| `description` | `description` | `summary` | `title` |
| `documentation` | `instructions` | `description` | `description` |

#### 4.8.2 Description Field

**MUST:**
- Recommended length: ≤200 characters (approx. 100 Chinese characters). Not enforced unless `validation.binding.description_max_length` is set (§9.1.2)
- Content requirements: Explain "what it does" + "when to use" + "key characteristics"
- Avoid redundancy: Parameter info already defined in Schema need not be repeated

**SHOULD:**
- Highlight function verbs and usage scenarios
- Explain key behavior characteristics (e.g., idempotency, side effects)
- Single line or brief paragraph (≤3 lines)

**SHOULD NOT:**
- Include detailed usage examples (put in documentation or docstring)
- Repeat parameter lists from Schema
- Exceed 200 characters

**Recommended Format:**

```python
# Format 1: Single-line concise description (recommended)
description = "Send email to specified recipients. Uses SMTP protocol, non-idempotent operation, requires mail server configuration."

# Format 2: Structured brief description (suitable for complex modules)
description = """Send email to specified recipients.
Sends text/HTML emails via SMTP, non-idempotent operation. Use cases: notifications, verification codes, reports."""
```

**YAML format:**

```yaml
module_id: "executor.email.send_email"
description: "Send email to specified recipients. Uses SMTP protocol, non-idempotent operation, requires mail server configuration."
```

#### 4.8.3 Documentation Field

The `documentation` field is **optional**, used to provide detailed module documentation. Simple modules can use only the `description` field.

**SHOULD use documentation scenarios:**
- Module has complex configuration requirements
- Need to explain important usage constraints or limitations
- Have multiple usage scenarios to explain
- Need to provide detailed error handling explanation

**Format Requirements:**
- Supports Markdown format
- Recommended length: ≤5000 characters. Not enforced unless `validation.binding.documentation_max_length` is set (§9.1.2)
- Recommend using structured format (headings, lists, etc.)

**Recommended Content Structure:**

```markdown
## Functionality
Brief explanation of module's detailed functionality

## Configuration Requirements
- Required configuration items
- Dependent external services

## Usage Scenarios
- Scenario 1: ...
- Scenario 2: ...

## Limitations and Constraints
- Performance limits (e.g., rate limits)
- Data size limits
- Other constraints

## Notes
Important usage considerations
```

**Example:**

```python
class SendEmailModule(Module):
    description = "Send email to specified recipients. Uses SMTP protocol, non-idempotent operation, requires mail server configuration."

    documentation = """
# Functionality
Sends emails via SMTP protocol, supports plain text and HTML formats.

## Configuration Requirements
- Must configure SMTP server info in apcore.yaml
- Need to provide valid SMTP authentication credentials

## Usage Scenarios
- Send notification emails
- Send verification codes
- Send reports

## Limitations
- Gmail: 500 emails/day
- Attachment size: ≤25MB
- Timeout: 30 seconds

## Error Handling
Email send failures throw EmailSendError exception with detailed error info.
"""
```

**YAML format:**

```yaml
module_id: "executor.email.send_email"
description: "Send email to specified recipients. Uses SMTP protocol, non-idempotent operation, requires mail server configuration."
documentation: |
  # Functionality
  Sends emails via SMTP protocol, supports plain text and HTML formats.

  ## Configuration Requirements
  - Must configure SMTP server info in apcore.yaml
  - Need to provide valid SMTP authentication credentials

  ## Usage Scenarios
  - Send notification emails, verification codes, reports

  ## Limitations
  - Gmail: 500 emails/day
  - Attachment size: ≤25MB
```

#### 4.8.4 Relationship with Docstring

apcore modules can use three forms of documentation simultaneously:

| Location | Purpose | Audience | Format |
|------|------|------|------|
| `description` | Quick module understanding | AI module discovery phase | Plain text, ≤200 chars recommended |
| `documentation` | Detailed usage documentation | AI invocation decision phase | Markdown, ≤5000 chars |
| Python docstring | Code-level documentation | Developers, IDE | reStructuredText/Markdown |

**Priority and Usage Recommendations:**

1. **description** (required): All modules must define
2. **documentation** (recommended): Complex modules should define
3. **docstring** (optional): For developer reading, IDE can display

**Example:**

```python
class SendEmailModule(Module):
    """Email sending module (Python docstring, for developers to read)

    This is Python docstring for developers to view in IDE.
    Can include more detailed technical implementation notes, source code comments, etc.
    """

    # Used in AI module discovery phase
    description = "Send email to specified recipients. Uses SMTP protocol, non-idempotent operation, requires mail server configuration."

    # Used in AI invocation decision phase (optional)
    documentation = """
    # Functionality
    Sends emails via SMTP protocol, supports plain text and HTML formats.

    ## Configuration Requirements
    ...
    """
```

#### 4.8.5 Backward Compatibility

A module that declares only `description` is complete: `documentation` is optional and absent unless declared. A `description` longer than the recommended 200 characters is kept as declared. An implementation **MAY** log a warning suggesting that the detail move to `documentation`; whether a long `description` is rejected is governed by §9.1.2 alone.

**Migration Recommendations:**

For existing long descriptions (>200 chars):
1. Extract first 200 chars as new description
2. Move complete content to documentation field
3. Or manually rewrite as brief description + detailed documentation

#### 4.8.6 AI Usage Flow Example

```text
User request: "Send a welcome email to new user"

Step 1: Module Discovery (read all descriptions)
  → Scan 100 modules' descriptions (total ~20,000 characters)
  → Identify candidate module: executor.email.send_email
  → description: "Send email to specified recipients. Uses SMTP protocol, non-idempotent operation..."

Step 2: Invocation Decision (read Schema + Annotations + documentation)
  → input_schema: {to, subject, body}
  → output_schema: {success, message_id}
  → annotations: {requires_approval: true, open_world: true}
  → documentation: "# Functionality\nSends emails via SMTP protocol..."
  → Decision: User confirmation needed

Step 3: Execution Preparation
  → Learn configuration requirements: Need SMTP server configuration
  → Learn limitations: Gmail 500 emails/day
  → Prepare parameters: {"to": "new_user@example.com", ...}
```

#### 4.8.7 Performance Impact

**Token consumption comparison:**

| Approach | Module Discovery Phase | Invocation Decision Phase | Total |
|------|-------------|-------------|------|
| **Progressive Disclosure** (recommended) | ~20K tokens<br/>(100 modules × 200 chars) | ~5-10K tokens<br/>(1-2 candidate modules × 5000 chars) | ~25-30K |
| Load all full docs | ~500K tokens<br/>(100 modules × 5000 chars) | 0 | ~500K |

**Advantages:**
- Reduce 94% of initial token consumption
- Speed up module discovery (load only necessary info)
- Load detailed info on-demand (load only candidate modules' documentation)
- Better AI performance and response speed

---

### 4.9 Schema Loading Strategy

!!! info "0.35 Core / Kit boundary"
    In 0.35, the loading strategy and schema root below are Toolkit configuration. Core accepts in-memory schema documents. See [0.35 Core Contracts §1.4](./0.35-core-contracts.md#14-schema-validation-and-resource-loading).

```yaml
# apcore.yaml
schema:
  # Loading strategy
  strategy: "yaml_first"  # yaml_first | native_first | yaml_only

  # yaml_first: Load from YAML first, native implementation can override
  # native_first: Prefer native implementation, YAML as fallback
  # yaml_only: Only use YAML (pure cross-language scenario)

  # Directory the YAML schema files are resolved against
  root: "./schemas"

  # Maximum $ref resolution depth
  max_ref_depth: 32
```

These three keys are the whole of the `schema` namespace: the [Kit defaults schema](https://github.com/apstack/apcore-kit/blob/main/schemas/defaults.schema.json)
declares it `additionalProperties: false`, so any other key is a configuration error.

Strictness and type coercion are **not** configurable here. Whether an undeclared
property is rejected is a property of the contract (`additionalProperties`, §4.15),
not of the host's configuration — a module's input contract must mean the same
thing regardless of who loads it.

### 4.10 Language-specific Schema Implementations

Each language SDK **MUST** provide a native schema implementation that supports JSON Schema Draft 2020-12 validation. The specific library choices are left to SDK implementers.

For the 0.34.x baseline, each SDK **MUST** also support YAML schema loading. In 0.35, YAML schema loading belongs to Toolkit.

### 4.11 Schema References ($ref)

!!! info "0.35 Core / Kit boundary"
    The file-oriented algorithm below specifies the legacy 0.34.x loader behavior. In 0.35, Toolkit handles file lookup, path confinement, and module-document fallback. Core handles reference semantics against supplied in-memory resources. See [0.35 Core Contracts §1.4](./0.35-core-contracts.md#14-schema-validation-and-resource-loading).

Implementations **MUST** support `$ref` references and **MUST** resolve according to the following algorithm. Implementations **MUST** reject circular references — a `$ref` → `$ref` chain that never reaches a schema body — and **MUST** preserve self-references as lazy `$ref` nodes rather than inlining or rejecting them. §4.15 defines the distinction; it is the sole authority on which re-entry is which.

```text
Algorithm: resolve_ref(ref_string, current_file, schemas_dir, visited_refs,
                       depth, from_ref_chain)

Input:
  ref_string     — $ref value (e.g., "./common/error.schema.yaml#/definitions/ErrorDetail")
  current_file   — Current Schema file path
  schemas_dir    — schemas root directory
  visited_refs   — Set of refs already on the resolution stack. Seeded by the
                   caller with the aliases of the document being resolved
                   ("#", "#/", and the document's own $id), so a reference
                   naming that document is lazy from the FIRST encounter
  depth          — Number of $ref hops taken so far (starts at 0)
  from_ref_chain — True when this call was reached because the previous node
                   was itself a bare $ref, i.e. no schema body was traversed
                   between the two. False on any structural descent
                   (properties / items / additionalProperties / a combinator
                   branch)

Output:
  resolved_schema — Resolved Schema object, or the $ref node unchanged when
                    the reference is a self-reference (see §4.15)

Preconditions:
  - ref_string is not empty

Steps:
  1. If ref_string ∈ visited_refs:
     a. If from_ref_chain → Throw SCHEMA_CIRCULAR_REF error
        (a $ref → $ref chain consumes no instance and cannot terminate)
     b. Otherwise → Return { "$ref": ref_string } unchanged, preserving any
        sibling keys. This is a legal self-reference; the schema-to-native
        converter MUST bind it lazily against the document root at
        validation time (§4.15)
  2. If depth >= schema.max_ref_depth → Throw SCHEMA_MAX_DEPTH_EXCEEDED error
  3. visited_refs ← visited_refs ∪ {ref_string}
  4. Parse ref_string into (file_part, json_pointer):
     a. If starts with "#" → file_part = current_file, json_pointer = ref_string[1:]
        Resolve the pointer against the FILE ROOT first; if it does not resolve
        there, fall back to the schema node being resolved (the `input_schema` /
        `output_schema` document itself). BOTH layouts are addressable, and an
        implementation MUST support both (D-104). The fallback is available ONLY
        while resolution is still inside the document the schema node belongs to;
        once a reference has been followed into another document, a local
        pointer that does not resolve in THAT document MUST throw
        SCHEMA_NOT_FOUND (D-124).
     b. If contains "#" → Split by "#" into file_part and json_pointer
     c. If starts with "apcore://" → Convert to file path under schemas_dir
     d. Otherwise → file_part is path relative to current_file directory
  5. schema_doc ← Load and parse YAML/JSON file for file_part
  6. resolved ← Locate target node in schema_doc using json_pointer
  7. If resolved is itself a bare $ref → Recursively call resolve_ref(...) with
     depth + 1 and from_ref_chain = True
  8. Walk resolved's children. For each nested $ref reached by structural
     descent, call resolve_ref(...) with depth + 1 and from_ref_chain = False
  9. Return resolved

Complexity: O(d), where d is reference depth (bounded by schema.max_ref_depth,
default 32)
```

**The base document for a local `#/…` pointer (D-104, D-124).** Two layouts are addressable: a
`definitions:` / `$defs:` block at the top level of the schema **file**, beside `input_schema` (as
in the example below), and a `$defs` block nested inside the schema node itself. The file root is
tried first. The two lookups cannot collide, since a pointer either resolves at the file root or
it does not. The node fallback is scoped to the document the schema node belongs to: a local
pointer inside an external document resolves in that document or raises `SCHEMA_NOT_FOUND`, and
never falls back to the calling module's schema node. Rationale: a cross-document fallback binds a
reference to a definition its author never wrote, and because §10.6 reads `x-sensitive` from the
**resolved** schema, it can replace a field marked sensitive with one that is not, so the value is
logged in plaintext.

**Depth is consumed by `$ref` hops only.** Steps 7 and 8 both increment `depth`
because both follow a reference; ordinary structural descent into `properties`
or `items` does not. Exhausting the cap is a distinct condition from an actual
cycle and **MUST** raise `SCHEMA_MAX_DEPTH_EXCEEDED`, not `SCHEMA_CIRCULAR_REF`.

Supports cross-file references for Schema reuse:

```yaml
schema_reference:
  # Reference formats
  formats:
    # Local reference (same file)
    local: "#/definitions/ErrorDetail"

    # Cross-file reference (relative path)
    relative: "./common/error.schema.yaml#/definitions/ErrorDetail"

    # Cross-file reference (Canonical ID)
    canonical: "apcore://common.types.error/ErrorDetail"

  # Reference resolution rules
  resolution:
    - "Local references look up in current file first"
    - "Relative paths are relative to current schema file directory"
    - "Canonical ID references look in schemas/ directory"

  # Example
  example:
    # schemas/executor/validator/db_params.schema.yaml
    input_schema:
      type: object
      properties:
        table:
          type: string
        options:
          $ref: "./common/db_options.schema.yaml#/definitions/DBOptions"

    # Common definitions
    definitions:
      ErrorDetail:
        type: object
        properties:
          field: { type: string }
          code: { type: string }
          message: { type: string }
```

### 4.12 Schema Version Evolution

```yaml
schema_evolution:
  # Compatibility rules
  backward_compatible:
    allowed:
      - "Add optional field (with default value)"
      - "Relax field constraints (e.g., reduce minLength)"
      - "Add enum options"
    forbidden:
      - "Remove required field"
      - "Change field type"
      - "Tighten field constraints"
      - "Remove enum options"

  # Version declaration
  versioning:
    in_schema: true
    format: "semver"
    example:
      version: "1.1.0"
      previous_version: "1.0.0"
      changes:
        - type: "added"
          field: "options.retry_count"
          description: "Added retry count configuration"

  # Deprecated field marking
  deprecation:
    marker: "x-deprecated"
    format:
      x-deprecated:
        since: "1.1.0"
        removal: "2.0.0"
        replacement: "options.max_retries"
        message: "Please use options.max_retries instead"
```

### 4.13 Annotation Conflict Rules

When both YAML metadata file (`*_meta.yaml`) and code define Annotations, conflicts **MUST** be resolved by the following priority:

1. **YAML metadata file** (highest priority) — Operations teams can override behavior annotations without modifying code
2. **Explicit definition in code** (secondary priority) — Developer defines on module class
3. **Default values** (lowest priority) — Default values provided by framework

Implementations **MUST** merge rather than replace when loading: If YAML only defines `readonly: true`, other fields **MUST** retain values from code or defaults.

### 4.14 Schema Validation Error Format

When Schema validation fails, implementations **MUST** serialize `SCHEMA_VALIDATION_ERROR` with the `details.errors` structure defined in [§8.1](#81-unified-error-format). The [`error_details_shape` conformance fixture](conformance.md#81-fixture-inventory) exercises this format through the SDKs' public execution entry points.

### 4.15 Edge Case Handling

Implementations **MUST** handle Schema edge cases according to the following table:

| Scenario | Behavior | Level |
|------|------|------|
| `$ref` depth exceeds `schema.max_ref_depth` | Throw `SCHEMA_MAX_DEPTH_EXCEEDED` | **MUST** |
| `$ref` target path doesn't exist (404) | Throw `SCHEMA_NOT_FOUND` | **MUST** |
| Empty Schema `{}` | Treat as `type: object`, allow any properties | **MUST** |
| YAML/JSON syntax error | Throw `SCHEMA_PARSE_ERROR` | **MUST** |
| Unknown JSON Schema keyword (e.g., `x-custom`) | Ignore (forward compatible) | **MUST** |
| **Self-reference** — a `$ref` re-entered after descending through `properties` / `items` / a combinator | Preserve the `$ref` as a lazy reference; **MUST NOT** throw | **MUST** |
| **Circular reference** — a `$ref` → `$ref` chain that re-enters itself without reaching a schema body (A → B → A) | Throw `SCHEMA_CIRCULAR_REF` | **MUST** |
| `required` field is empty array `[]` | Treat as no required fields | **MUST** |
| `enum` value contains `null` | Allow, `null` is valid enum value | **MUST** |
| Cross-file `$ref` loading timeout | Throw `SCHEMA_PARSE_ERROR` (cause: timeout) | **SHOULD** |
| A value does not satisfy a **recognised** `format` | Accept the value. Raising `SCHEMA_VALIDATION_ERROR` is forbidden; emitting a warning is **SHOULD** | **MUST** |
| `format` names a term the implementation does not recognise | Collect as an annotation and pass silently | **MUST** |

**`format` is an annotation, and [type-mapping §11.1](./type-mapping.md#111-format-keyword) is its
sole authority.** The two rows above restate its consequence for edge-case handling: an
unsatisfied `format` does not behave like an unsatisfied `pattern`. §11.1 carries the
recognised-format list, the warning requirement, and the rule that a binding is expressed with
`pattern` or `enum` rather than with `format`.

#### Self-reference vs. circular reference

A `$ref` that re-enters a reference already on the resolution stack is **not**
automatically an error. JSON Schema 2020-12 §8.2.3 uses exactly that shape to
express recursive data structures — tree nodes, nested comment threads, linked
lists — and the Schema System hardening requirement "Recursive Schema Support"
([features/schema-system.md](../features/schema-system.md#2-recursive-schema-support))
requires implementations to support them. The two cases **MUST** be
distinguished by *how* the reference was re-entered:

- **Self-reference (legal).** The reference was re-entered after descending
  through a schema body — a `properties` entry, `items`, `additionalProperties`,
  or a combinator branch. Every hop consumes one level of the *instance*, so
  resolution terminates as soon as the data does. The resolver **MUST** leave the
  `$ref` node in place rather than inlining the target again, and the
  schema-to-native converter **MUST** bind it lazily (resolving it at validation
  time against the document root). Implementations **MUST NOT** throw
  `SCHEMA_CIRCULAR_REF` for this case.
- **Circular reference (illegal).** The reference was re-entered along a chain in
  which every hop is itself a bare `$ref`, so resolution never reaches a schema
  body and consumes no instance. Such a chain cannot terminate and asserts
  nothing. Implementations **MUST** throw `SCHEMA_CIRCULAR_REF`.

A reference naming the document being resolved — `#`, `#/`, or the document's own
`$id` — is a self-reference by definition and **MUST** be treated as lazy from the
first encounter, so a recursive schema is never inlined even once.

**Example — legal self-reference (lazy `$ref`, no error):**

```yaml
$id: TreeNode
type: object
required: [value]
properties:
  value: { type: string }
  children:
    type: array
    items:
      $ref: "#"      # re-entered through properties → items: a recursive structure
```

Resolution returns the schema unchanged: `items` still holds `{$ref: "#"}`, which
the converter binds to the root at validation time.

**Example — illegal circular reference (`SCHEMA_CIRCULAR_REF`):**

```yaml
# schemas/user.schema.yaml
$ref: "./team.schema.yaml#/definitions/team"

# schemas/team.schema.yaml
definitions:
  team:
    $ref: "./user.schema.yaml"  # $ref → $ref, no schema body in between
```

**Behavior**: maintain a reference path stack in `resolve_ref()`. On a duplicate
entry, throw `SCHEMA_CIRCULAR_REF` when the duplicate was reached along a
`$ref` → `$ref` chain, and emit a lazy `$ref` otherwise.

### 4.16 Strict Mode Export

OpenAI and Anthropic's `strict: true` mode requires JSON Schema to satisfy additional constraints. apcore defines `to_strict_schema()` conversion to transform standard apcore Schema to Strict Mode compatible format.

**Strict Mode Requirements:**

| Requirement | Description |
|------|------|
| `additionalProperties: false` | All nested `object` schemas **MUST** set this. A node counts as an `object` schema when it carries `properties` and either has no `type` keyword or has a `type` declaring `"object"` — see the object-detection rule below |
| All fields `required` | All fields in `properties` **MUST** appear in `required` array |
| Optional fields expressed with nullable | Originally optional fields become `required` + `type: ["original_type", "null"]`; a field with no `type` keyword or with constraints that can independently reject `null` is wrapped as `{anyOf: [<original>, {type: "null"}]}` instead |
| No `x-*` extension fields | All `x-*` fields **MUST** be stripped |
| No `default` values | `default` fields **MUST** be removed |

**Object detection.** `properties` alone identifies an object schema; a missing `type` keyword does not make the node any less of one. A node **MUST** be hardened when it carries `properties` **and** either has no `type` keyword at all, or has a `type` declaring `"object"` in the string form (`"object"`) or the array form (`["object", "null"]`). `properties` sitting beside a **non-object** `type` is inert (TYPE_MAPPING §17.1 R2) and **MUST NOT** be hardened. Rationale: a type-less `{"properties": {…}}` node left unhardened produces a schema that OpenAI structured outputs rejects under `strict: true`.

**`to_strict_schema()` Conversion Rules:**

```text
Input: apcore_schema (standard JSON Schema + x-* extensions)
Output: strict_schema (Strict Mode compatible JSON Schema)

Rules:
  1. Recursively traverse all object-schema nodes (see "Object detection" above —
     `properties` present, and `type` either absent or declaring "object"):
     a. Set additionalProperties: false
     b. Replace required with every name in properties, sorted by Unicode code
        point (not insertion order — the output must be byte-identical across
        SDKs whose object types iterate differently)
     c. For newly added required fields, change their type to [original_type, "null"];
        a field with no `type` keyword or with enum, const, $ref, allOf, anyOf,
        oneOf, not or if is wrapped as {anyOf: [<original>, {type: "null"}]}.
        Preserve every constraint inside the original branch. Required fields
        are not widened; a type already equal to "null" is not duplicated.
  2. Remove all fields starting with "x-" (x-llm-description, x-examples, x-sensitive, x-constraints, etc.)
  3. Remove all default fields
  4. Recursively process nested schemas: `properties` values, `items`, every
     `prefixItems` entry, every oneOf/anyOf/allOf branch, and every
     `definitions` / `$defs` entry
```

The normative statement of these rules is ALGORITHMS A23; `conformance/fixtures/schema_strict_conversion.json` pins the exact output every implementation must emit.

**Example — Before/After Conversion:**

```yaml
# Before conversion (apcore standard Schema)
type: object
properties:
  to:
    type: string
    description: "Recipient email"
    x-examples: ["user@example.com"]
  cc:
    type: array
    items: { type: string }
    description: "CC list"
    default: []
required: [to]

# After conversion (Strict Mode)
type: object
properties:
  to:
    type: string
    description: "Recipient email"
  cc:
    type: ["array", "null"]
    items: { type: string }
    description: "CC list"
required: [cc, to]        # every property, sorted (see ALGORITHMS A23 step 2f)
additionalProperties: false
```

**Registry `export_schema()` Integration:**

`export_schema()` accepts optional `strict` parameter. When `strict=true`, automatically applies `to_strict_schema()` conversion before export.

```python
# Standard export
schema = registry.export_schema("executor.email.send_email")

# Strict Mode export (for OpenAI / Anthropic)
strict_schema = registry.export_schema("executor.email.send_email", strict=True)
```

For detailed algorithm pseudocode, see [algorithms.md A23](./algorithms.md#a23-to_strict_schema-strict-mode-schema-conversion).

### 4.17 Export Profiles

apcore defines standard export Profiles for adapter developers to follow. Profiles are **adapter layer configuration**, not core implementation—apcore framework itself doesn't implement adapters but provides unified conversion specifications.

| Profile | Characteristics | Typical Users |
|---------|------|-----------|
| `mcp` | Preserve schema extensions and project input and output schemas and annotation hints | MCP Server adapters |
| `openai` | Chat Completions and Responses envelopes, with the same tool names and strict schemas by default | OpenAI adapters |
| `anthropic` | Strip `x-*`; map examples → input_examples; contains input_schema | Anthropic Claude Tool adapters |
| `generic` | Full JSON Schema + all extensions (default) | Generic scenarios, debugging |

**Conversion Details for Each Profile:**

**`mcp` Profile:**
- Schema: Preserve as-is (with `x-*` extension fields)
- ID: Use as-is (`executor.email.send_email`)
- Annotations: `readonly` → `readOnlyHint`, `destructive` → `destructiveHint`, `idempotent` → `idempotentHint`, `open_world` → `openWorldHint`
- `requires_approval` and `streaming` have no MCP `ToolAnnotations` equivalent. They travel in the tool's `_meta` as `requiresApproval` and `streaming`, each present only when the annotation is `true`, and never in `annotations` (D-140)
- MCP clients negotiating `2025-06-18` or later can receive a tool `outputSchema` derived from the module's `output_schema` and the matching result `structuredContent` (Appendix D.1).
- See Appendix D.1 MCP Mapping

**`openai` Profile:**
- Apply `to_strict_schema()` by default (§4.16), promoting schema-node `x-llm-description` strings before stripping extension keywords.
- Replace `.` with `-` in the module ID (for example, `executor-email-send_email`).
- Wrap the function in `function` for Chat Completions, or place its fields beside `type: function` for Responses. The Responses representation includes explicit `strict: false` when the caller opts out.
- See Appendix D.3 OpenAI Mapping

**`anthropic` Profile:**
- Schema: Strip every `x-*` keyword, at any depth of `input_schema`. Only keywords are stripped: a property *name* beginning with `x-` (a key of `properties`) is data, and the property is kept (D-140)
- Replace `.` with `-` in the module ID.
- Promote schema-node `x-llm-description` strings to `description` before stripping extension keywords.
- Examples: `module.examples[*].inputs` → `input_examples`
- See Appendix D.4 Anthropic Mapping

**`generic` Profile:**
- Schema: Full output, no conversions
- For apcore internal use, debugging, documentation generation

---

## 5. Module Specification

### 5.1 Module File Structure

Each module consists of the following parts:

```text
extensions/{layer}/{type}/{module_name}.{ext}      # Module implementation
extensions/{layer}/{type}/{module_name}_meta.yaml  # Module metadata (optional)
schemas/{canonical_id}.schema.yaml              # Schema definition
```

### 5.2 Metadata File and Entry Point Resolution

Implementations **MUST** resolve module entry points according to the following algorithm:

```text
Algorithm: resolve_entry_point(meta_yaml, file_path, language)

Input:
  meta_yaml  — Metadata file content (may be null)
  file_path  — Module file path
  language   — File language (determined by extension)

Output:
  entry_point — { file: string, class_name: string }

Steps:
  1. If meta_yaml exists and contains entry_point field:
     a. Parse format "filename:ClassName"
     b. Return { file: filename, class_name: ClassName }
  2. Otherwise, auto-infer:
     a. file ← filename from file_path (without extension)
     b. class_name ← Convert file from snake_case to PascalCase
     c. If the language loads module files at runtime: candidates ← the classes the
        file provides that satisfy the Module interface (§5.6 — duck-typed, no base
        class is required)
     d. If exactly one candidate → Return that class
     e. If more than one candidate → Throw MODULE_LOAD_ERROR (ambiguous entry point)
     f. If no candidate → Throw MODULE_LOAD_ERROR (no module class in the file)
  3. Return entry_point
```

**The `entry_point` field.** The value has the form `"<file_stem>:<ClassName>"`; `https://github.com/apstack/apcore-kit/blob/main/schemas/module-meta.schema.json` constrains it to `^[a-z][a-z0-9_]*:[A-Z][a-zA-Z0-9]*$`. The class is looked up by the name after the `:` in the module file being loaded. When an implementation that loads module files at runtime finds no class of that name in the file, the load **MUST** fail with `MODULE_LOAD_ERROR`, naming the class and the file.

An implementation for a language that cannot load a module file at runtime (Rust) resolves only the entry-point *name* — from `entry_point`, or by converting the file stem from snake_case to PascalCase (step 2b) — and obtains the module instance from an application-supplied factory keyed by that name. A discovered file for which the factory supplies no module is skipped.

```yaml
# extensions/executor/validator/db_params_meta.yaml

# Note: module_id and group are auto-generated from directory, no manual specification needed

# Module description
description: "Database parameter validator"

# Entry point (optional, defaults to inference from filename)
entry_point: "db_params:DbParamsValidator"

# Allowed callers to this module (ACL)
allowed_callers:
  - "orchestrator.engine.*"        # Wildcard
  - "api.handler.task_submit"      # Exact match

# Dependencies on other modules (see 5.3 Dependency Management)
dependencies:
  - module_id: "common.util.sql_parser"
    version: ">=1.0.0"             # Version constraint (optional)
    optional: false                 # Whether optional dependency

# Tags (for categorization and search)
tags:
  - database
  - validation
  - security

# Version (optional)
version: "1.0.0"

# Behavior annotations (optional, help AI make invocation decisions)
annotations:
  readonly: false
  destructive: false
  idempotent: true
  requires_approval: false
  open_world: false

# Usage examples (optional, help AI understand complex modules)
examples:
  - title: "Validate SELECT statement"
    inputs:
      table: "user_info"
      sql: "SELECT * FROM user_info WHERE id = 1"
    output:
      valid: true
      message: "Validation passed"

  - title: "Detect dangerous SQL"
    inputs:
      table: "user_info"
      sql: "DROP TABLE user_info"
    output:
      valid: false
      errors:
        - field: "sql"
          code: "DANGEROUS_SQL"
          message: "SQL contains dangerous keyword: DROP"

# Extension metadata (optional, free dict)
metadata:
  owner: "database-team"
  avg_latency_ms: 5

# Deprecation marking (optional)
deprecated: false
deprecated_message: null
replacement: null
sunset_date: null                    # ISO 8601 date after which module MAY be removed (e.g., "2026-06-01")

# Resource limits (optional, for sandbox isolation)
resources:
  timeout: 30000                   # Execution timeout (ms)
  memory_limit: null               # Memory limit (bytes), null=no limit
```

### 5.3 Dependency Management

Implementations **MUST** use topological sorting to resolve dependency order and **MUST** detect circular dependencies.

```text
Algorithm: resolve_dependencies(modules)

Input:
  modules — Module set, each module contains { id, dependencies[] }

Output:
  load_order — List of module IDs sorted by dependency order

Steps:
  1. Build dependency graph: Map<module_id, Set<dependency_id>>
  2. Calculate in-degree: Map<module_id, int>
  3. queue ← All modules with in-degree 0
  4. load_order ← []
  5. While queue is not empty:
     a. current ← queue.dequeue()
     b. load_order.append(current)
     c. For each dependent of current:
        - in_degree[dependent] -= 1
        - If in_degree[dependent] == 0 → queue.enqueue(dependent)
  6. If len(load_order) < len(modules):
     - remaining ← Modules not added to load_order
     - cycle ← a dependency cycle among remaining (back-edge search), or null
     - If cycle is not null → Throw CIRCULAR_DEPENDENCY with cycle_path = cycle
     - Otherwise → Throw MODULE_LOAD_ERROR naming remaining; MUST NOT report
       CIRCULAR_DEPENDENCY and MUST NOT fabricate a cycle_path (D-79)
  7. Return load_order

Complexity: O(V + E), where V is number of modules, E is number of dependencies
```

```yaml
dependency_management:
  # Dependency declaration format
  declaration:
    simple: "common.util.sql_parser"           # Simple format: any version
    with_version:
      module_id: "common.util.sql_parser"
      version: ">=1.0.0,<2.0.0"                # Version constraint
      optional: false                           # Required dependency

  # Version constraint syntax (similar to npm/pip)
  version_constraints:
    - "1.0.0"        # Exact version
    - ">=1.0.0"      # Greater than or equal
    - "<2.0.0"       # Less than
    - ">=1.0.0,<2.0.0"  # Range
    - "^1.0.0"       # Compatible version (1.x.x)
    - "~1.0.0"       # Approximate version (1.0.x)

  # Dependency resolution rules
  resolution:
    strategy: "highest"            # highest | lowest | locked
    conflict_resolution: "error"   # error | use_highest | use_lowest

  # Circular dependencies
  circular_dependency: "error"     # Error when circular dependency detected

  # Optional dependencies
  optional_dependency:
    behavior: "skip_if_missing"    # Skip if missing, don't error
    check_method: "has_module(module_id) -> bool"
```

### 5.4 Multi-version Coexistence

```yaml
multi_version:
  # Whether to allow multiple versions of same module
  enabled: true

  # Version identification method
  identification:
    method: "file_suffix"          # Filename suffix
    pattern: "{name}_v{major}"     # e.g., db_params_v2.py

  # Version selection
  selection:
    default: "latest"              # Use latest version by default
    explicit: "module_id@version"  # Explicit specification: executor.validator.db_params@2

  # Examples
  examples:
    - file: "db_params.py"
      id: "executor.validator.db_params"
      version: "1.0.0"

    - file: "db_params_v2.py"
      id: "executor.validator.db_params_v2"
      version: "2.0.0"
      alias: "executor.validator.db_params@2"
```

**Version hints (D-126).** Resolving a registry lookup by version is **OPTIONAL**, as multi-version coexistence is. An implementation that accepts a `version_hint` it does not resolve by **MUST** make that visible to the caller. Refusing the argument at compile time satisfies this; so does a deprecation warning, emitted once per module ID per registry instance because `get` is called in loops (D-89). Deprecating an unresolved hint, rather than removing it, keeps existing callers compiling while telling them the same thing (D-121).

Rationale: a caller writing `get(id, "1.0.0")` believes it has pinned a version. A hint that is silently discarded is a declared surface that reaches no mechanism (§9.1.3).

### 5.5 Module Isolation (Optional)

```yaml
module_isolation:
  # Isolation levels
  levels:
    none: "No isolation, shared process space"
    process: "Separate process"
    container: "Container isolation"

  # Resource limits
  resource_limits:
    timeout:
      type: integer
      unit: "ms"
      default: 30000
    memory:
      type: integer
      unit: "bytes"
      default: null              # null = no limit
    cpu:
      type: number
      unit: "cores"
      default: null

  # Sandbox configuration
  sandbox:
    network: true                # Allow network access
    filesystem: "readonly"       # readonly | readwrite | none
    allowed_paths: []            # Allowed access paths
```

### 5.6 Module Interface Protocol

All modules **MUST** provide the following interface. Modules can be defined via a **decorator** (primary approach), a **class-based pattern** (no ABC inheritance required), or a **function call**. Implementations **MUST NOT** require modules to inherit from an abstract base class.

**Primary approach: Decorator**

The `@module` decorator (or `module()` function call) is the recommended way to define modules. It wraps a callable and auto-generates Schema from type annotations:

```python
from apcore import module

@module(id="email.send", tags=["email"])
def send_email(to: str, subject: str, body: str) -> dict:
    """Send email to specified recipient"""
    return {"success": True, "message_id": "msg_123"}
```

**Alternative: Class-based modules**

Class-based modules provide an `execute()` method and `input_schema` / `output_schema` / `description` attributes. No ABC inheritance is required:

```python
class SendEmailModule:
    input_schema = SendEmailInput
    output_schema = SendEmailOutput
    description = "Send email to specified recipient"

    def execute(self, inputs: dict, context: Context) -> dict:
        return {"success": True, "message_id": "msg_123"}
```

**Module Interface Contract (language-agnostic pseudocode):**

```text
Interface: Module

  Required implementations:
    execute(inputs: Map<String, Any>, context: Context) → Map<String, Any>
      Precondition: inputs has passed input_schema validation
      Postcondition: Return value must conform to output_schema
      Exception: ModuleError

  Optional implementations:
    validate(inputs: Map<String, Any>) → ValidationResult
    preflight(inputs: Map<String, Any>, context: Context) → List<String>
      # Advisory pre-execution warnings. Returning warnings does NOT block execution.
      # If preflight() raises, the exception is caught and reported as a warning.
    preview(inputs: Map<String, Any>, context: Context) → PreviewResult?
      # Structured prediction of state changes the call would produce.
      # Returns null if prediction is unavailable (e.g., target not found).
      # Called by Executor.validate() after preflight(); result is folded into
      # PreflightResult.predicted_changes. If preview() raises, treated as
      # advisory warning (mirrors preflight semantics).
      # See §12.8 for PreviewResult / Change schema.
    on_load() → void
    on_unload() → void
    on_suspend() → Map<String, Any>?
      # Called before hot-reload. Returns serializable state to preserve.
      # Returns null if no state needs preservation.
    on_resume(state: Map<String, Any>) → void
      # Called after hot-reload. Restores state from on_suspend().
      # Only called if on_suspend() returned non-null state.

  Required definitions:
    input_schema: SchemaDefinition    // Input Schema
    output_schema: SchemaDefinition   // Output Schema
    description: String               // Module description

  Optional definitions:
    name: String?                     // Human-readable name
    tags: List<String>                // Tag list
    version: String                   // Semantic version
    annotations: ModuleAnnotations?   // Behavior annotations
    examples: List<ModuleExample>     // Usage examples
    metadata: Map<String, Any>        // Extension metadata
```

**Cross-language Implementation Mapping:**

| Pseudocode Interface | Python | Rust | Go | Java | TypeScript |
|-----------|--------|------|----|------|------------|
| Module definition | `@module` decorator or class with `execute()` | `trait Module` or struct | `type Module interface` or struct | `interface Module` or class | `@module` decorator or class with `execute()` |
| `execute()` | `def execute(self, inputs, context)` | `fn execute(&self, inputs, context)` | `func (m) Execute(inputs, ctx)` | `Map execute(Map, Context)` | `execute(inputs, context)` |
| `input_schema` | `ClassVar[Type[BaseModel]]` | `type InputSchema: Serialize` | `InputSchema struct` | `Class<? extends Schema>` | `static inputSchema: ZodSchema` |
| `Map<String, Any>` | `dict[str, Any]` | `HashMap<String, Value>` | `map[string]any` | `Map<String, Object>` | `Record<string, unknown>` |

All modules **MUST** implement the following interface:

```yaml
module_interface:
  # Required methods
  required_methods:
    - name: "execute"
      description: "Execute module main logic"
      input: "Defined by input_schema"
      output: "Defined by output_schema"
  # Required attributes (mirrors the "Required definitions" block in the
  # pseudocode interface above; every module MUST expose these)
  required_attributes:
    - name: "input_schema"
      type: "SchemaDefinition"
      description: "JSON Schema (or language-native equivalent) for the inputs accepted by execute()"

    - name: "output_schema"
      type: "SchemaDefinition"
      description: "JSON Schema (or language-native equivalent) for the value returned by execute()"

    - name: "description"
      type: "string"
      description: "Human/AI-readable summary of what the module does (≤200 chars recommended)"

  # Optional attributes
  optional_attributes:
    - name: "name"
      type: "string"
      description: "Human-readable module name"
      default: "Auto-generated from class name"

    - name: "tags"
      type: "list[string]"
      description: "Tags for categorization and search"
      default: "[]"

    - name: "version"
      type: "string"
      description: "Module version"
      default: "1.0.0"

    - name: "annotations"
      type: "ModuleAnnotations"
      description: "Behavior annotations, help AI make invocation decisions"
      default: "Default values (readonly=false, destructive=false, ...)"

    - name: "examples"
      type: "list[ModuleExample]"
      description: "Usage examples, help AI understand complex modules"
      default: "[]"

    - name: "metadata"
      type: "dict[str, Any]"
      description: "Free extension metadata"
      default: "{}"

  # Optional implementations
  optional_methods:
    - name: "validate"
      description: "Validate input only, don't execute"
      input: "Defined by input_schema"
      output: "{ valid: bool, errors: array }"

    - name: "describe"
      description: "Return module description (for LLM)"
      input: "None"
      output: "{ description: string, input_schema: object, output_schema: object, annotations: object, examples: array }"

    - name: "preflight"
      description: "Domain-specific pre-execution warnings (called by Executor.validate() Check 7)"
      input: "(inputs: dict, context: Context)"
      output: "list[str] — warning messages, or empty list if no warnings"
      note: "Advisory only — returning warnings does NOT block execution. If preflight() raises, the exception is caught and reported as a warning."

    - name: "preview"
      description: "Structured prediction of state changes the call would produce (called by Executor.validate() after preflight)"
      input: "(inputs: dict, context: Context)"
      output: "PreviewResult | null — { changes: List<Change> } or null if prediction unavailable"
      note: "Optional. Modules that don't implement it leave PreflightResult.predicted_changes empty. If preview() raises (sync throw or async reject), treated as advisory warning via a `module_preview` check entry — does NOT fail validation. See §12.8 for the PreviewResult / Change schema."

  # Lifecycle hooks
  lifecycle_hooks:
    - name: "on_load"
      description: "Called when module loads"
    - name: "on_unload"
      description: "Called when module unloads"
    - name: "on_suspend"
      description: "Called before hot-reload to export serializable state"
      return: "dict | null — serializable state to preserve, or null"
    - name: "on_resume"
      description: "Called after hot-reload to restore previously exported state"
      input: "state: dict — state returned by on_suspend() of the previous instance"
```

**`preview()` contract.** `preview()` lets a module report what a call would change before it is made. It complements `preflight()`, which reports warnings; neither replaces the other.

1. `preview()` is optional. A module that does not implement it, or whose `preview()` returns null (prediction unavailable, e.g. the target record does not exist), contributes no changes, and `PreflightResult.predicted_changes` stays empty.
2. `preview()` **MUST NOT** have side effects.
3. `Executor.validate()` invokes `preview(inputs, context)` after `preflight()`, and only when the `acl` check did not fail (§12.8.5.1). In Python and TypeScript `preview()` may be synchronous or asynchronous.
4. The `changes` of the returned `PreviewResult` become `PreflightResult.predicted_changes`, in the order the module returned them. `PreviewResult` and `Change` are defined in §12.8.
5. If `preview()` raises (throws, rejects, or panics), `validate()` **MUST NOT** fail: the failure is reported as a warning on a `module_preview` check result with `passed: true`, and `predicted_changes` stays empty — the same semantics as `preflight()`.

### 5.7 Context Parameter Specification

Each module invocation passes a `context` parameter containing runtime context information. In cross-process scenarios, Context **MUST** support serialization for transport.

**Design Principle**: Only fields that the framework execution engine depends on are independent fields, everything else goes in `data` (referencing Go `context.Context`, OpenTelemetry Context design philosophy).

```yaml
context_schema:
  type: object
  properties:
    # ====== Framework engine dependencies (breaks if removed) ======

    trace_id:
      type: string
      pattern: "^[0-9a-f]{32}$"
      description: "Request trace ID, 32-char lowercase hex (W3C Trace Context compatible)"
      required: true
      example: "4bf92f3577b34da6a3ce929d0e0e4736"

    caller_id:
      type: [string, "null"]
      description: "Caller's Canonical ID (null for top-level calls)"
      example: "orchestrator.engine.task_flow"

    call_chain:
      type: array
      items:
        type: string
      description: "Complete call chain (for loop detection, depth limiting, ACL)"
      example: ["api.handler.task_submit", "orchestrator.engine.task_flow"]

    executor:
      description: "Executor reference (for calling other modules, runtime injected)"

    # ====== Almost all users need, semantically stable ======

    identity:
      type: [object, "null"]
      description: "Caller identity (ACL engine depends on)"
      properties:
        id:
          type: string
          description: "Unique identifier"
        type:
          type: string
          examples: [user, service, agent, api_key, system, ai]
          default: "user"
          description: "Identity type (free-form string; well-known values shown in examples)"
        roles:
          type: array
          items:
            type: string
          description: "Role list (ACL depends on)"
        attrs:
          type: object
          description: "Extension attributes (tenant_id, email, etc. business fields)"
        scopes:
          type: array
          items:
            type: string
          description: "Optional effective scope set; an empty set grants no scoped authority (§6.11)"
        on_behalf_of:
          type: object
          description: "Optional parent identity with the same shape, pointing toward the root subject (§6.11)"
        issuer:
          type: string
          description: "Optional trusted issuer qualifier for the actor's identity namespace (§6.11)"

    # ====== Everything else ======

    data:
      type: object
      description: "Shared pipeline state (reference passing, readable/writable along call chain)"

    # ====== Optional extension fields (MAY be provided by implementations) ======

    cancel_token:
      description: "Cooperative cancellation token. During a call it is that call's own token, a child of its caller's (§12.7.5)"

    services:
      type: [object, "null"]
      description: "Dependency injection container for sharing services across the call chain (MAY)"

    redacted_inputs:
      type: [object, "null"]
      description: "Copy of inputs with x-sensitive fields replaced by REDACTED_VALUE, for safe logging (MAY)"
```

**Field Classification Rationale:**

| Field | Classification | Reason |
|------|------|------|
| `trace_id` | Framework engine dependency | Executor generates, middleware/logging depends on across chain |
| `caller_id` | Framework engine dependency | ACL engine determines "who is calling whom" |
| `call_chain` | Framework engine dependency | Loop detection, depth limiting, ACL path matching |
| `executor` | Framework engine dependency | Only channel for inter-module calls |
| `identity` | Widely needed | ACL is framework first-class citizen, needs standardized "who" |
| `data` | Universal bag | span_id, locale, pipeline intermediate state, etc. all mutable data |
| `cancel_token` | Optional extension | Cooperative cancellation; a timeout cancels the timed-out call's own token (§12.7.5) |
| `services` | Optional extension | DI container for framework integrations |
| `redacted_inputs` | Optional extension | Safe logging of sensitive inputs |

**Note on external correlation IDs:**

The `trace_id` field is owned by the apcore framework and follows the strict 32-char lowercase hex format for W3C Trace Context interoperability. Existing projects that already emit their own request or correlation identifiers (e.g., `X-Request-ID`, `X-Correlation-ID`, ULID, AWS X-Ray trace headers) **SHOULD** preserve those values in `context.data["x-correlation-id"]` and **MUST NOT** overwrite `trace_id` with them. Framework integrations **SHOULD** populate both at the context boundary so distributed tracing and legacy business logs remain correlatable side-by-side. See the [Integrating into Existing Projects](../guides/integrating-existing-projects.md) guide for examples.

**Context Serialization Specification (Cross-process Scenarios):**

In cross-process/cross-network invocation scenarios, Context **MUST** be serializable to JSON format:

```yaml
context_serialization:
  format: "JSON"
  rules:
    - "trace_id: MUST serialize as string"
    - "caller_id: MUST serialize as string | null"
    - "call_chain: MUST serialize as string[]"
    - "executor: MUST NOT serialize (runtime injected)"
    - "identity: MUST serialize as JSON object"
    - "data: SHOULD serialize, but MUST exclude non-serializable values"
    - "When data contains functions/connections etc. non-serializable values, MUST silently skip and log warning"
    - "cancel_token: MUST NOT serialize (runtime object)"
    - "services: MUST NOT serialize (runtime injected)"
    - "redacted_inputs: MAY serialize as JSON object"
```

#### 5.7.1 In-process invocation attachments

SDKs **MUST** provide derivation methods to attach a call budget, progress
reporter, or elicitation handler to a Context without changing the D-24
constructor. Child calls **MUST** inherit the attachments unless the host
explicitly replaces them. The attachments **MUST NOT** be serialized.

A progress report carries a finite progress value and optional finite total
and message. Reporting without a reporter completes without sending a report.
An elicitation request carries a message and an optional JSON Schema object.
Without a handler, elicitation returns an empty optional result. A reply
indicates `accept` with object content, `decline`, or `cancel`.
The invocation's cancellation and deadline **MUST** bound the wait for
either callback. The adapter owns transport authorization, capability
negotiation, and the association with the active caller.

### 5.8 Async Module Specification

Kit Runtime owns asynchronous task submission, waiting, cancellation, task stores, and retention. Core provides the invocation, cancellation, and audit contracts. The normative replacement is the [Kit Runtime Specification](https://apcore-kit.apstack.org/spec/runtime/); see also [Core Contracts](./0.35-core-contracts.md).

### 5.9 Inter-module Communication

Modules call other modules through `Executor`:

```yaml
module_communication:
  # Invocation methods
  methods:
    # Sync call
    sync_call:
      signature: "executor.call(module_id, inputs, context)"
      returns: "output or raises ModuleError"

    # Async call
    async_call:
      signature: "executor.call_async(module_id, inputs, context)"
      returns: "Future[output]"

  # Invocation constraints
  constraints:
    - "Must go through Executor, direct instantiation not allowed"
    - "Invocations subject to ACL rules"
    - "Call chain automatically recorded to context.call_chain"
    - "Avoid circular calls (framework detects and errors)"

  # Example (Python)
  example: |
    class MyModule(Module):
        def execute(self, inputs: dict, context: Context) -> dict:
            # Call other module
            result = context.executor.call(
                module_id="common.util.sql_parser",
                inputs={"sql": inputs["sql"]},
                context=context
            )
            return {"parsed": result}
```

### 5.10 Module Implementation Example (Python)

```python
# extensions/executor/validator/db_params.py

from apcore import Module
from pydantic import BaseModel, Field
from typing import Optional

class DBParamsInput(BaseModel):
    """Input Schema - Keep consistent with YAML"""
    table: str = Field(..., pattern=r"^[a-z][a-z0-9_]*$")
    sql: str
    timeout: int = Field(default=30, ge=1, le=300)

class DBParamsOutput(BaseModel):
    """Output Schema"""
    valid: bool
    message: Optional[str] = None
    errors: list[dict] = []
    warnings: list[str] = []

class DbParamsValidator(Module):
    """Database parameter validator"""

    # Schema declaration (optional if using YAML)
    input_schema = DBParamsInput
    output_schema = DBParamsOutput

    # Behavior annotations: AI knows this is readonly check, idempotent, no side effects
    annotations = ModuleAnnotations(
        readonly=True,
        destructive=False,
        idempotent=True,
        requires_approval=False,
        open_world=False
    )

    # Usage examples
    examples = [
        ModuleExample(
            title="Validate safe SQL",
            inputs={"table": "user_info", "sql": "SELECT * FROM user_info"},
            output={"valid": True, "message": "Validation passed", "errors": [], "warnings": []}
        )
    ]

    def execute(self, inputs: dict, context: Context) -> dict:
        """Execute validation"""
        # Input already validated by Schema
        params = DBParamsInput(**inputs)

        errors = []
        warnings = []

        # Business logic: Check dangerous SQL
        dangerous_keywords = ['DROP', 'TRUNCATE', 'DELETE']
        sql_upper = params.sql.upper()
        for kw in dangerous_keywords:
            if kw in sql_upper:
                errors.append({
                    "field": "sql",
                    "code": "DANGEROUS_SQL",
                    "message": f"SQL contains dangerous keyword: {kw}"
                })

        return DBParamsOutput(
            valid=len(errors) == 0,
            message="Validation passed" if not errors else "Validation failed",
            errors=errors,
            warnings=warnings
        ).model_dump()
```

### 5.11 Function-based Module Definition (Function-based Module Definition)

> Section name uses "Function-based Module Definition" rather than "Decorator Module Definition" because Decorator is language-specific syntax, while the core requirement is **semantic capability**—wrapping existing callables as standard modules.

#### 5.11.1 Normative Statement

Implementations **MUST** provide `module()` mechanism to wrap existing callables (functions or methods) as standard modules, auto-generating Schema from type information.

`module()` is the only core concept, available in both Decorator and function call forms:

- In languages supporting Decorator syntax (Python, TypeScript, Java annotations), **SHOULD** provide as Decorator form
- In languages not supporting Decorator (Go, C), **MUST** provide as function call form
- Both forms share the same parameter set, producing modules that **MUST** be completely equivalent in Registry/Executor/Schema behavior

#### 5.11.2 Cross-language Syntax Reference

| Language | Decorator Form | Function Call Form (Register Existing Code) |
|------|---------------|--------------------------|
| Python | `@module(id="email.send") def send(...)` | `module(service.send, id="email.send")` |
| TypeScript | `@module({id: "email.send"}) function send(...)` | `module(service.send, {id: "email.send"})` |
| Java | `@Module(id="email.send") public Map send(...)` | `Apcore.module(service::send, "email.send")` |
| Rust | `#[module(id = "email.send")] fn send(...)` | `apcore::module("email.send", \|inputs\| { ... })` |
| Go | — None | `apcore.Module("email.send", sendEmail)` / `apcore.Module("email.send", service.Send)` |
| C | — None | `apcore_module("email.send", &send_email)` |

#### 5.11.3 `module()` Parameter Signature

Both forms share the same parameter set (language-agnostic pseudocode):

```text
module(callable?, options?) → Module

options:
  id: String?              // Module ID (optional, auto-generate if absent)
  description: String?     // Module description (optional, extract from docstring/comment if absent)
  annotations: Annotations? // Behavior annotations (optional)
  tags: List<String>?      // Tags (optional)
  version: String?         // Version (optional, default "1.0.0")
  metadata: Map?           // Extension metadata (optional)
```

- Decorator form: `callable` implicitly provided by decorator target, `options` as decorator parameters
- Function call form: `callable` explicitly passed (first parameter), `options` as subsequent parameters

#### 5.11.4 Type Inference and Schema Auto-generation

Implementations **MUST** auto-generate JSON Schema from function signatures according to the following algorithm:

```text
Algorithm: generate_schema_from_function(callable)

Input:
  callable — Target function or method

Output:
  schema — { input_schema: JSONSchema, output_schema: JSONSchema, description: String }

Steps:
  1. Extract function parameter list params (exclude self/cls and context: Context)
  2. For each param:
     a. Get type annotation type_hint
     b. If type_hint missing → Throw FUNC_MISSING_TYPE_HINT error
     c. Map type_hint to JSON Schema type (see §5.11.5)
     d. Extract constraints from Annotated metadata, default values, etc.
     e. Extract description from docstring parameter comments
  3. Construct input_schema:
     a. type: "object"
     b. properties: Schema mapping of all parameters
     c. required: List of parameters without defaults
  4. Extract return type annotation return_type
     a. If return_type missing → Throw FUNC_MISSING_RETURN_TYPE error
     b. Map return_type to output_schema
  5. Extract description:
     a. docstring/comment first line → description
     b. Parameter comments → Each field's description
  6. Return { input_schema, output_schema, description }

Complexity: O(n), where n is number of parameters
```

#### 5.11.5 Language Type → JSON Schema Mapping Table

| Language Type | JSON Schema | Description |
|---------|-------------|------|
| `str` / `String` | `{ "type": "string" }` | String |
| `int` / `Integer` / `i32` | `{ "type": "integer" }` | Integer |
| `float` / `Double` / `f64` | `{ "type": "number" }` | Float |
| `bool` / `Boolean` | `{ "type": "boolean" }` | Boolean |
| `list[T]` / `Vec<T>` / `[]T` | `{ "type": "array", "items": <T> }` | Array |
| `dict[str, T]` / `Map<String, T>` | `{ "type": "object", "additionalProperties": <T> }` | Map |
| `Optional[T]` / `T \| None` / `Option<T>` | `{ "anyOf": [<T>, { "type": "null" }] }`, or `<T>` with `"null"` added to its `type` array | Nullable type (JSON Schema has no `nullable` keyword) |
| `BaseModel` / `struct` / `@dataclass` | `{ "type": "object", "properties": {...} }` | Struct/object |
| `Literal["a", "b"]` / `enum` | `{ "type": "string", "enum": ["a", "b"] }` | Enum |
| `Annotated[T, Field(...)]` | `<T>` + constraint fields | Constrained type |

#### 5.11.6 Module ID Generation Rules

When `module()` doesn't specify `id` parameter, **MUST** auto-generate from function full path:

```text
Rule: generate_module_id(callable)

Steps:
  1. Get callable's module path (e.g., "myapp.services.email")
  2. Get callable's name (e.g., "send_email")
  3. Combine as "{module_path}.{name}"
  4. Normalize to Canonical ID format (§2.7)
  5. If ID already exists → Throw duplicate_id error (§2.6)
```

#### 5.11.7 Description Extraction Rules

Implementations **MUST** extract module description by the following priority:

1. `module()`'s `description` parameter (highest priority)
2. Function docstring / comment first line
3. If neither above → Generate default description from function name

Parameter-level description:
- Extract from docstring's Args/Parameters section
- Extract from `Annotated[T, Field(description="...")]`
- Extract from language comments

#### 5.11.8 Sync/Async Function Support

| Function Type | Mapping |
|---------|------|
| `def func(...)` | `execute()` |
| `async def func(...)` | `execute()` |

Implementations **SHOULD** support both sync and async functions. The framework auto-detects whether a function is sync or async and handles invocation accordingly. Both map to the module's `execute()` method.

#### 5.11.9 Context Injection

When function parameters include `context: Context` type annotation, framework **MUST** auto-inject Context object, and this parameter **MUST NOT** appear in generated `input_schema`.

```python
# context parameter auto-injected, doesn't appear in Schema
@module(id="email.send")
def send_email(to: str, subject: str, body: str, context: Context) -> dict:
    print(f"trace_id: {context.trace_id}")
    return {"success": True}

# Generated input_schema only contains to, subject, body
```

#### 5.11.10 Equivalence Guarantee

Function-defined modules and class-defined modules **MUST** be completely equivalent in:

- Registration and discovery behavior in Registry
- Executor's invocation flow (Schema validation → ACL → Middleware → Execution)
- Schema format and validation logic
- Error handling and error codes
- Observability (tracing, logging, metrics)

#### 5.11.11 Error Codes

| Error Code | Description | Trigger Condition |
|--------|------|---------|
| `FUNC_MISSING_TYPE_HINT` | Function parameter missing type annotation | Parameter has no type annotation and can't be inferred |
| `FUNC_MISSING_RETURN_TYPE` | Function missing return type annotation | Return type has no annotation and can't be inferred |

#### 5.11.12 Examples

**Python — Decorator Form:**

```python
from apcore import module, Context
from typing import Annotated
from pydantic import Field

@module(id="email.send", tags=["email", "notification"])
def send_email(
    to: Annotated[str, Field(description="Recipient email")],
    subject: Annotated[str, Field(description="Email subject", max_length=200)],
    body: Annotated[str, Field(description="Email body")],
    context: Context
) -> dict:
    """Email sending module"""
    # Original business logic
    return {"success": True, "message_id": "msg_123"}
```

**Python — Function Call Form (Register Existing Code):**

```python
from apcore import module

class EmailService:
    def send(self, to: str, subject: str, body: str) -> dict:
        """Send email"""
        return {"success": True}

service = EmailService()
module(service.send, id="email.send")
```

**Go — Function Call Form:**

```go
package main

import "github.com/apcore/apcore-go"

func sendEmail(to string, subject string, body string) map[string]any {
    return map[string]any{"success": true}
}

func main() {
    apcore.Module("email.send", sendEmail)

    // Register existing struct method
    service := &EmailService{}
    apcore.Module("email.send_template", service.SendTemplate)
}
```

---

### 5.12 External Schema Binding (External Schema Binding)

Kit Toolkit owns external binding files, schema loading, target resolution, and `openai_strict` integration. Core registers explicit modules and validates the supplied schemas. The normative replacement is the [Kit Toolkit Binding Loader Specification](https://apcore-kit.apstack.org/spec/toolkit-bindings/); see also [Binding Loader](https://apcore-kit.apstack.org/toolkit/features/binding-loader/).

#### 5.12.1 Normative Statement

Kit Toolkit owns external binding files, schema loading, target resolution, and `openai_strict` integration. Core registers explicit modules and validates the supplied schemas. The normative replacement is the [Kit Toolkit Binding Loader Specification](https://apcore-kit.apstack.org/spec/toolkit-bindings/#1-normative-statement); see also [Binding Loader](https://apcore-kit.apstack.org/toolkit/features/binding-loader/).

#### 5.12.2 Binding File Format

Kit Toolkit owns external binding files, schema loading, target resolution, and `openai_strict` integration. Core registers explicit modules and validates the supplied schemas. The normative replacement is the [Kit Toolkit Binding Loader Specification](https://apcore-kit.apstack.org/spec/toolkit-bindings/#2-binding-file-format); see also [Binding Loader](https://apcore-kit.apstack.org/toolkit/features/binding-loader/).

#### 5.12.3 Target Resolution Algorithm

Kit Toolkit owns external binding files, schema loading, target resolution, and `openai_strict` integration. Core registers explicit modules and validates the supplied schemas. The normative replacement is the [Kit Toolkit Binding Loader Specification](https://apcore-kit.apstack.org/spec/toolkit-bindings/#4-target-resolution); see also [Binding Loader](https://apcore-kit.apstack.org/toolkit/features/binding-loader/).

#### 5.12.4 Schema Reference Support

Kit Toolkit owns external binding files, schema loading, target resolution, and `openai_strict` integration. Core registers explicit modules and validates the supplied schemas. The normative replacement is the [Kit Toolkit Binding Loader Specification](https://apcore-kit.apstack.org/spec/toolkit-bindings/#5-schema-references); see also [Binding Loader](https://apcore-kit.apstack.org/toolkit/features/binding-loader/).

#### 5.12.5 `auto_schema` Mode

Kit Toolkit owns external binding files, schema loading, target resolution, and `openai_strict` integration. Core registers explicit modules and validates the supplied schemas. The normative replacement is the [Kit Toolkit Binding Loader Specification](https://apcore-kit.apstack.org/spec/toolkit-bindings/#6-auto_schema); see also [Binding Loader](https://apcore-kit.apstack.org/toolkit/features/binding-loader/).

#### 5.12.6 Discovery Mechanism

Kit Toolkit owns external binding files, schema loading, target resolution, and `openai_strict` integration. Core registers explicit modules and validates the supplied schemas. The normative replacement is the [Kit Toolkit Binding Loader Specification](https://apcore-kit.apstack.org/spec/toolkit-bindings/#7-discovery); see also [Binding Loader](https://apcore-kit.apstack.org/toolkit/features/binding-loader/).

#### 5.12.7 Validation Rules

Kit Toolkit owns external binding files, schema loading, target resolution, and `openai_strict` integration. Core registers explicit modules and validates the supplied schemas. The normative replacement is the [Kit Toolkit Binding Loader Specification](https://apcore-kit.apstack.org/spec/toolkit-bindings/#8-validation-rules); see also [Binding Loader](https://apcore-kit.apstack.org/toolkit/features/binding-loader/).

#### 5.12.8 Error Codes

Kit Toolkit owns external binding files, schema loading, target resolution, and `openai_strict` integration. Core registers explicit modules and validates the supplied schemas. The normative replacement is the [Kit Toolkit Binding Loader Specification](https://apcore-kit.apstack.org/spec/toolkit-bindings/#9-error-codes); see also [Binding Loader](https://apcore-kit.apstack.org/toolkit/features/binding-loader/).
### 5.13 Display Overlay (Surface-Facing Presentation)

#### 5.13.1 Normative Statement

Implementations **MUST** support an optional `display` section in binding entries, allowing users to override how modules are presented across different surfaces (CLI, MCP, A2A) without changing the canonical `module_id` or registry behavior.

The `display` overlay is a **sparse override** mechanism: binding files need only declare overrides for a subset of scanned modules. Modules without a `display` entry **MUST** use the scanner-provided values unchanged.

#### 5.13.2 Motivation

Scanner-generated module IDs and descriptions are derived from source code artifacts (operationId, function names, docstrings) that are often too verbose, too technical, or inconsistent for AI/LLM consumption across CLI commands, MCP tool names, and A2A skill names. Different surfaces have different naming constraints:

| Surface | Name Constraints | Example |
|---------|-----------------|---------|
| CLI | Shell-friendly, ≤40 chars recommended, no spaces | `pay-status` |
| MCP | Tool name, ≤64 chars, no spaces, alphanumeric + `_-` | `check_payment_status` |
| A2A | Skill name, natural language allowed, no hard limit | `Payment Status Checker` |

Without `display`, users must choose one `module_id` format that compromises across all surfaces. With `display`, each surface gets its optimal presentation while the canonical `module_id` remains stable for programmatic use.

#### 5.13.3 Display Section Schema

```yaml
bindings:
  - module_id: "credit_purchase.get_purchase_status_by_payment_intent.get"
    target: "myapp.purchase:get_purchase_status"
    description: "Auto-generated from docstring"

    # Display overlay — does NOT change module_id or registry behavior
    display:
      # Default overrides (apply to all surfaces unless surface-specific override exists)
      alias: "purchase-status"
      description: "Check purchase payment status by Stripe PaymentIntent ID"
      documentation: |
        Query Stripe PaymentIntent to get purchase status.
        Returns payment state, amount, and creation timestamp.
      guidance: |
        Use when the user asks about payment status or purchase confirmation.
        Do NOT use for refunds — use payment.refund instead.
        Always pass the Stripe PaymentIntent ID (pi_xxx), not the charge ID (ch_xxx).
        Returns null if the PaymentIntent has no associated purchase record.
      tags: ["billing", "payment"]

      # Surface-specific overrides (optional, take precedence over defaults above)
      cli:
        alias: "pay-status"
        description: "Check Stripe payment"
      mcp:
        alias: "check_payment_status"
        description: "Look up purchase payment status by Stripe PaymentIntent ID"
      a2a:
        alias: "Payment Status Checker"
        description: "I can check the status of any purchase payment"
```

**Display Section Field Definitions:**

| Field | Type | Required | Description |
|-------|------|----------|-------------|
| `display` | object | **MAY** | Display overlay container |
| `display.alias` | string | **MAY** | Default display name for all surfaces |
| `display.description` | string | **MAY** | Override description for all surfaces |
| `display.documentation` | string | **MAY** | Override extended documentation |
| `display.guidance` | string | **MAY** | Usage guidance for humans and AI — when to use, when NOT to use, common mistakes, parameter tips. Read by both `describe` command and AI tool context injection. No length limit. |
| `display.tags` | array | **MAY** | Override tags |
| `display.cli` | object | **MAY** | CLI-specific overrides |
| `display.cli.alias` | string | **MAY** | CLI command name. Shell-safe (`^[a-z][a-z0-9_-]*$`). Recommended ≤40 chars, not enforced. |
| `display.cli.description` | string | **MAY** | CLI help text |
| `display.cli.guidance` | string | **MAY** | CLI-specific guidance, overrides `display.guidance` for CLI surface |
| `display.mcp` | object | **MAY** | MCP-specific overrides |
| `display.mcp.alias` | string | **MAY** | MCP tool name. **Hard limit: 64 chars** (OpenAI function name spec). Pattern: `^[a-zA-Z_][a-zA-Z0-9_-]*$` |
| `display.mcp.description` | string | **MAY** | MCP tool description |
| `display.mcp.guidance` | string | **MAY** | MCP-specific guidance injected into tool context for AI tool selection |
| `display.a2a` | object | **MAY** | A2A-specific overrides |
| `display.a2a.alias` | string | **MAY** | A2A skill name. Natural language allowed, no hard length limit. |
| `display.a2a.description` | string | **MAY** | A2A skill description |
| `display.a2a.guidance` | string | **MAY** | A2A-specific guidance for agent routing decisions |

#### 5.13.4 Sparse Overlay Semantics

The `display` section is a **sparse overlay**, not a full declaration:

1. **Module-level sparsity**: If a binding file covers 2 out of 10 scanned modules, only those 2 get display overrides; the remaining 8 use scanner-provided values.

2. **Field-level sparsity**: Within a `display` section, only specified fields override. Unspecified fields inherit from the next level in the resolve chain.

3. **Surface-level sparsity**: Surface-specific sections (`cli`, `mcp`, `a2a`) only need to declare fields that differ from `display.*` defaults. Missing surface sections inherit the `display.*` defaults.

```yaml
bindings:
  # Only override alias, everything else uses scanner values
  - module_id: "order.create_order.post"
    display:
      alias: "create-order"

  # Only override CLI description, MCP and A2A use display.description
  - module_id: "user.get_profile.get"
    display:
      description: "Retrieve user profile by ID"
      cli:
        description: "Get user profile"  # shorter for CLI help text
```

#### 5.13.5 Resolve Priority Chain

Implementations **MUST** resolve display fields using the following priority chain (highest to lowest):

```text
Algorithm: resolve_display(module_id, surface, binding_map, scanned_module)

For alias:
  1. binding_map[module_id].display.{surface}.alias    (surface-specific)
  2. binding_map[module_id].display.alias               (cross-surface default)
  3. scanned_module.metadata.suggested_alias             (scanner auto-alias)
  4. scanned_module.module_id                            (canonical ID)

For description:
  1. binding_map[module_id].display.{surface}.description
  2. binding_map[module_id].display.description
  3. binding_map[module_id].description                  (binding-level description)
  4. scanned_module.description                          (scanner-provided)

For documentation:
  1. binding_map[module_id].display.documentation
  2. binding_map[module_id].documentation                    (binding-level)
  3. scanned_module.documentation                            (scanner-provided)

For guidance:
  1. binding_map[module_id].display.{surface}.guidance
  2. binding_map[module_id].display.guidance
  3. null                                                (no scanner fallback — guidance is user-authored)

For tags:
  1. binding_map[module_id].display.tags
  2. binding_map[module_id].tags                         (binding-level)
  3. scanned_module.tags                                 (scanner-provided)
```

If `binding_map[module_id]` does not exist (no binding entry for this module), all fields resolve to the `scanned_module` values directly. `guidance` resolves to null.

#### 5.13.6 Surface Alias Naming Constraints

Implementations **MUST** enforce the MCP alias constraint and **SHOULD** warn on CLI pattern violations:

| Surface | Pattern | Max Length | Level |
|---------|---------|-----------|-------|
| CLI | `^[a-z][a-z0-9_-]*$` | Recommended ≤40, not enforced | **SHOULD** warn |
| MCP | `^[a-zA-Z_][a-zA-Z0-9_-]*$` | **64 (hard limit, OpenAI spec)** | **MUST** enforce |
| A2A | Free-form UTF-8 | No hard limit | No constraint |
| Default (`display.alias`) | `^[a-z][a-z0-9_-]*$` | 64 | **SHOULD** warn |

If a surface-specific alias violates a **MUST** constraint, implementations **MUST** reject it with a validation error. For **SHOULD** constraints, implementations **SHOULD** log a warning and continue.

#### 5.13.7 Scanner `suggested_alias` Field

Framework scanners (e.g., `OpenAPIScanner`, NestJS decorator scanner) **MAY** produce a `suggested_alias` in `ScannedModule.metadata` as a hint for the display resolver. A simplified name goes into `suggested_alias` while `module_id` stays canonical (§5.13.8, §5.13.11):

```text
Scanner behavior when simplify_ids=True:
  module_id                = canonical_name
  metadata.suggested_alias = simplified_name
```

This ensures the canonical `module_id` is always stable and predictable, while the simplified name is available as a fallback alias when no explicit `display.alias` is configured.

#### 5.13.8 Architectural Layering

The display overlay system is structured as three layers. Each layer has a clear responsibility and **MUST NOT** leak concerns to adjacent layers.

**Integration with the registry flow:**

```text
Scanner
  │ ScannedModule[]
  ▼
DisplayResolver (apcore-toolkit)          ← runs BEFORE RegistryWriter
  │ ResolvedModule[]
  ├──→ RegistryWriter
  │       │ registers FunctionModule into Registry
  │       │ stores display fields in FunctionModule.metadata["display"]
  │       ▼
  │    Registry (module_id → FunctionModule)
  │
  └──→ Surface (CLI / MCP / A2A)
          │ registry.get_definition(module_id)
          │   → reads display fields from metadata["display"]
          ▼
        Surface-specific formatting
```

`DisplayResolver` runs once, before `RegistryWriter`. The resolved display fields travel alongside the module through the registry as `metadata["display"]`, and surfaces read them from there. This avoids surfaces needing direct access to the binding files at runtime.

**Layer responsibilities:**

```text
┌─────────────────────────────────────────────────────────┐
│  Layer 1: Scanner (framework-specific)                  │
│  fastapi-apcore / nestjs-apcore / axum-apcore / ...    │
│                                                         │
│  Produces: ScannedModule with canonical module_id       │
│  Optionally: metadata.suggested_alias                   │
│  MUST NOT: modify module_id for display purposes        │
└─────────────────────┬───────────────────────────────────┘
                      │ ScannedModule[]
                      ▼
┌─────────────────────────────────────────────────────────┐
│  Layer 2: Display Resolver (apcore-toolkit)             │
│  Implemented once per language SDK                      │
│                                                         │
│  Inputs: ScannedModule[] + binding.yaml (optional)      │
│  Process: Parse display section, apply resolve chain    │
│  Produces: ResolvedModule[] (ScannedModule + display.*) │
│                                                         │
│  Pure data transformation — no framework dependency     │
│  Called by: RegistryWriter, YAMLWriter, surface init   │
└─────────────────────┬───────────────────────────────────┘
                      │ ResolvedModule[]
                      ▼
┌─────────────────────────────────────────────────────────┐
│  Layer 3a: RegistryWriter (apcore-toolkit)              │
│                                                         │
│  Stores display fields in FunctionModule.metadata       │
│  Key: "display" → serialized ResolvedDisplay struct     │
│  Registry key remains: canonical module_id              │
└─────────────────────┬───────────────────────────────────┘
                      │ Registry lookup: get_definition(module_id)
                      ▼
┌─────────────────────────────────────────────────────────┐
│  Layer 3b: Surface Formatter (per surface)              │
│  apcore-cli / apcore-mcp / apcore-a2a                  │
│                                                         │
│  Reads: descriptor.metadata["display"]                  │
│  CLI:  display.cli.alias → command name                 │
│  MCP:  display.mcp.alias → tool name                   │
│  A2A:  display.a2a.alias → skill name                  │
│                                                         │
│  Applies surface-specific formatting only               │
│  MUST NOT: re-resolve display fields                    │
└─────────────────────────────────────────────────────────┘
```

#### 5.13.9 `ResolvedModule` Type Definition

Implementations **MUST** define a `ResolvedModule` type (or equivalent) that carries both the canonical module data and resolved display fields:

```text
ResolvedModule:
  # Canonical fields (from ScannedModule, unchanged)
  module_id: string                           # Canonical ID, used for registry key
  target: string                              # Callable reference
  input_schema: object                        # JSON Schema
  output_schema: object                       # JSON Schema
  version: string
  annotations: ModuleAnnotations | null

  # Resolved display fields (per-surface)
  display:
    alias: string                             # Resolved default alias
    description: string                       # Resolved default description
    documentation: string | null              # Resolved default documentation
    guidance: string | null                   # Resolved guidance (null if not authored)
    tags: string[]                            # Resolved tags

    cli:
      alias: string                           # Resolved CLI alias
      description: string                     # Resolved CLI description
      guidance: string | null                 # Resolved CLI guidance
    mcp:
      alias: string                           # Resolved MCP alias
      description: string                     # Resolved MCP description
      guidance: string | null                 # Resolved MCP guidance (injected into tool context)
    a2a:
      alias: string                           # Resolved A2A alias
      description: string                     # Resolved A2A description
      guidance: string | null                 # Resolved A2A guidance
```

Fields with a resolve chain fallback to scanner data are **always non-null** after resolution: `alias`, `description`, `tags`. Fields that are user-authored with no scanner fallback may be null: `documentation`, `guidance`.

#### 5.13.10 Implementation Responsibility Matrix

**Who implements what:**

| Component | Repo | Responsibility |
|-----------|------|---------------|
| `DisplayResolver` | `apcore-toolkit-{lang}` | Parse binding.yaml display section; apply resolve priority chain (§5.13.5); produce `ResolvedModule[]`; validate aliases (§5.13.6) |
| `RegistryWriter` | `apcore-toolkit-{lang}` | Accept `ResolvedModule[]`; store `display.*` in `FunctionModule.metadata["display"]` |
| `YAMLWriter` | `apcore-toolkit-{lang}` | Run `DisplayResolver` before writing `.binding.yaml`; embed resolved display fields |
| Framework scanners | `fastapi-apcore`, `nestjs-apcore`, `axum-apcore`, etc. | Emit `metadata.suggested_alias` rather than modifying `module_id`; `simplify_ids` is deprecated (§5.13.11) |
| CLI surface | `apcore-cli-{lang}` | Read `descriptor.metadata["display"].cli.alias` for command name; `display.cli.description` for help text; `display.cli.guidance` for describe output |
| MCP surface | `apcore-mcp-{lang}` | Read `display.mcp.alias` for tool name; `display.mcp.description`; inject `display.mcp.guidance` into tool description context |
| A2A surface | `apcore-a2a-{lang}` | Read `display.a2a.alias` for skill name; `display.a2a.description`; `display.a2a.guidance` for agent card |
| apcore core | `apcore-{lang}` | None specific to display: Registry, Executor and FunctionModule carry the resolved fields in `metadata`, which accepts arbitrary keys. |

**`apcore-toolkit` implementation checklist (per language):**

1. Define `ResolvedModule` type (§5.13.9)
2. Implement `DisplayResolver`:
   a. Parse `display` section from binding YAML entries
   b. Build `binding_map: dict[module_id → DisplayConfig]`
   c. For each `ScannedModule`, apply resolve priority chain (§5.13.5)
   d. `alias`, `description`, `tags` always non-null; `documentation`, `guidance` may be null
   e. Validate surface aliases per §5.13.6; MUST error on MCP >64 chars, SHOULD warn on CLI pattern violation
3. `RegistryWriter` accepts `ResolvedModule[]` and stores `display` in `metadata["display"]`
4. `YAMLWriter` embeds resolved display fields in output binding files

**Surface checklist (CLI / MCP / A2A, per language):**

- Read display fields from `descriptor.metadata["display"]` (populated by RegistryWriter)
- Fall back to `descriptor.module_id` / `descriptor.description` if `metadata["display"]` is absent (backward compatibility with modules registered without DisplayResolver)
- **Never call DisplayResolver at surface time** — display resolution is a one-time operation at registration

**Conformance tests** — `display_resolve.json` in the apcore-toolkit conformance suite (`apcore-toolkit/conformance/fixtures/`) covers:

| Test ID | Scenario |
|---------|----------|
| 001 | No binding entry → all fields use scanner values |
| 002 | `display.alias` only → all surfaces use it |
| 003 | Surface-specific override takes precedence |
| 004 | Field-level sparsity |
| 005 | `suggested_alias` fallback |
| 006 | Full chain, surface-specific wins |
| 007 | Binding-level description fallback |
| 008 | `display.alias` overrides `suggested_alias` |
| 009 | `display.tags` override |
| 010 | 10 modules, only 2 have binding entries |
| 011 | `guidance` resolve chain |
| 012 | `guidance` is null when not authored |
| 013 | MCP alias >64 chars → MUST error |
| 014 | CLI alias with spaces → SHOULD warn, fallback |

#### 5.13.11 Migration from `simplify_ids`

The `simplify_ids` parameter on framework scanners is **DEPRECATED** in favor of the display overlay system. Migration path:

| Deprecated | Preferred |
|---------------------|-------------------|
| `OpenAPIScanner(simplify_ids=True)` | `OpenAPIScanner()` produces canonical ID + `metadata.suggested_alias` |
| `create_cli(simplify_ids=True)` | `create_cli()` + binding.yaml `display.cli.alias` |
| `create_mcp_server(simplify_ids=True)` | `create_mcp_server()` + binding.yaml `display.mcp.alias` |

Implementations **SHOULD** support `simplify_ids` as a convenience parameter during a transition period, mapping it to `metadata.suggested_alias` internally. Implementations **MUST** log a deprecation warning when `simplify_ids=True` is used.

### 5.14 Convention Module Discovery (Zero-Decorator Modules)

Kit Toolkit owns explicit discovery and metadata inference. Core registers explicit modules. See [CLI discovery](https://apcore-kit.apstack.org/cli/features/discovery/) and [Kit Toolkit](https://apcore-kit.apstack.org/spec/0.3-layer-architecture/).

#### 5.14.1 Normative Statement

Kit Toolkit owns explicit discovery and metadata inference. Core registers explicit modules. See [CLI discovery](https://apcore-kit.apstack.org/cli/features/discovery/) and [Kit Toolkit](https://apcore-kit.apstack.org/spec/0.3-layer-architecture/).

#### 5.14.2 Motivation

Kit Toolkit owns explicit discovery and metadata inference. Core registers explicit modules. See [CLI discovery](https://apcore-kit.apstack.org/cli/features/discovery/) and [Kit Toolkit](https://apcore-kit.apstack.org/spec/0.3-layer-architecture/).

#### 5.14.3 Commands Directory Convention

Kit Toolkit owns explicit discovery and metadata inference. Core registers explicit modules. See [CLI discovery](https://apcore-kit.apstack.org/cli/features/discovery/) and [Kit Toolkit](https://apcore-kit.apstack.org/spec/0.3-layer-architecture/).

#### 5.14.4 Function Discovery Rules

Kit Toolkit owns explicit discovery and metadata inference. Core registers explicit modules. See [CLI discovery](https://apcore-kit.apstack.org/cli/features/discovery/) and [Kit Toolkit](https://apcore-kit.apstack.org/spec/0.3-layer-architecture/).

#### 5.14.5 Module ID Generation

Kit Toolkit owns explicit discovery and metadata inference. Core registers explicit modules. See [CLI discovery](https://apcore-kit.apstack.org/cli/features/discovery/) and [Kit Toolkit](https://apcore-kit.apstack.org/spec/0.3-layer-architecture/).

#### 5.14.6 Schema Inference

Kit Toolkit owns explicit discovery and metadata inference. Core registers explicit modules. See [CLI discovery](https://apcore-kit.apstack.org/cli/features/discovery/) and [Kit Toolkit](https://apcore-kit.apstack.org/spec/0.3-layer-architecture/).

#### 5.14.7 Metadata Conventions

Kit Toolkit owns explicit discovery and metadata inference. Core registers explicit modules. See [CLI discovery](https://apcore-kit.apstack.org/cli/features/discovery/) and [Kit Toolkit](https://apcore-kit.apstack.org/spec/0.3-layer-architecture/).

#### 5.14.8 Cross-language Syntax Reference

Kit Toolkit owns explicit discovery and metadata inference. Core registers explicit modules. See [CLI discovery](https://apcore-kit.apstack.org/cli/features/discovery/) and [Kit Toolkit](https://apcore-kit.apstack.org/spec/0.3-layer-architecture/).

#### 5.14.9 Integration with Display Overlay (§5.13)

Kit Toolkit owns explicit discovery and metadata inference. Core registers explicit modules. See [CLI discovery](https://apcore-kit.apstack.org/cli/features/discovery/) and [Kit Toolkit](https://apcore-kit.apstack.org/spec/0.3-layer-architecture/).

### 5.15 Edge Case Handling

Implementations **MUST** handle module edge cases according to the following table:

#### 5.15.1 execute() Return Value Edges

| Scenario | Behavior | Level |
|------|------|------|
| `execute()` returns `None` | Throw `MODULE_EXECUTE_ERROR` ("Return value cannot be None") | **MUST** |
| `execute()` returns non-Map/dict type | Throw `MODULE_EXECUTE_ERROR` ("Return value must be Map") | **MUST** |
| Return value doesn't match `output_schema` | Throw `SCHEMA_VALIDATION_ERROR` | **MUST** |
| `execute()` throws non-`ModuleError` exception | Wrap as `MODULE_EXECUTE_ERROR` (cause points to original exception) | **MUST** |
| `execute()` returns object with non-serializable objects | **SHOULD** log warning but don't enforce check | **SHOULD** |

#### 5.15.2 Module Dependency Loading Failures

| Scenario | Behavior | Level |
|------|------|------|
| Module in `dependencies.requires` doesn't exist | Throw `DEPENDENCY_NOT_FOUND`, refuse loading | **MUST** |
| Module in `dependencies.optional` doesn't exist | Log INFO, continue loading | **MUST** |
| Module in `dependencies.requires` fails to load | Throw `MODULE_LOAD_ERROR`, refuse loading | **MUST** |
| Module in `dependencies.optional` fails to load | Log WARN, continue loading | **MUST** |
| Module in `dependencies.requires` exists but its registered version does not satisfy the declared `version` constraint | Throw `DEPENDENCY_VERSION_MISMATCH`, refuse loading | **MUST** |
| Module in `dependencies.optional` exists but its registered version does not satisfy the declared `version` constraint | Log WARN, skip the dependency edge, continue loading | **MUST** |
| Reverse dependency (A depends on B, B also depends on A) | Throw `CIRCULAR_DEPENDENCY` | **MUST** |
| Indirect circular dependency (A → B → C → A) | Throw `CIRCULAR_DEPENDENCY` | **MUST** |
| Load order cannot be completed but **no cycle exists** (e.g. a batch member depends on a module that is registered but not part of this batch, so its in-degree never reaches zero) | Throw `MODULE_LOAD_ERROR` naming the blocked modules — **MUST NOT** report `CIRCULAR_DEPENDENCY` | **MUST** |

**A stalled topological sort is not a cycle (D-79).** A Kahn-style sort that ends with nodes remaining has two causes: a dependency cycle, or a dependency missing from the batch. They need opposite fixes — a cycle means breaking a dependency edge, a stall means supplying the missing dependency — so the two rows above report them with different codes. An implementation **MUST NOT** emit a fabricated `cycle_path`.

#### 5.15.3 Module Lifecycle Edges

| Scenario | Behavior | Level |
|------|------|------|
| `on_load()` hook throws exception | Throw `MODULE_LOAD_ERROR` (cause points to original exception), terminate loading | **MUST** |
| `on_unload()` hook throws exception | Log ERROR, continue unload process | **MUST** |
| Module called before load completion | Wait for load completion or throw `MODULE_NOT_FOUND` | **SHOULD** |
| Module called after unload | Throw `MODULE_NOT_FOUND` | **MUST** |
| Repeated `discover()` of same module | If `metadata.yaml` unchanged, skip (idempotent) | **MUST** |
| Hot reload while module executing | See §12.7.4 Hot Reload Race Conditions | **MUST** |

**Note**:
- Dependency topological sorting uses algorithm A07 (§5.3)
- Circular dependency detection should complete in `discover()` phase, avoiding runtime failures

### 5.16 Pipeline Control Flow Requirements

Implementations **MUST** enforce the following control flow invariants on the execution pipeline (see §5.6 and `docs/features/core-executor.md`).

1. **Fail-fast on step error.** When a pipeline step raises an error, implementations **MUST** stop pipeline execution immediately and propagate the error wrapped in a `PipelineStepError` carrying the failing step name and the original error. Implementations **MUST NOT** continue to the next step unless that step is explicitly configured with `ignore_errors: true`.

2. **O(1) step name resolution.** Implementations **MUST** use a hash map (dictionary) keyed by step name for all step lookups during execution. Implementations **MUST NOT** perform linear scans over a step list to locate a step by name. This requirement **MUST** be enforced at code review time.

3. **Replace semantic for step configuration.** When `configure_step` targets a step name that already exists in the current pipeline strategy, implementations **MUST** replace the existing step definition entirely with the step supplied. The declarative `configure:` directive (§5.16.1) instead overrides only the fields it names; the step keeps its implementation and every field not named. In both cases implementations **MUST NOT** create a duplicate step entry or append a second handler under the same name, and the step **MUST** retain its original position in the execution order.

4. **`run_until` termination predicate.** Implementations **MUST** support a `run_until` option of the pipeline engine — supplied to the engine's run or set on the pipeline context, not an `Executor.call()` option — that accepts a predicate receiving the current `PipelineState` (step name, accumulated outputs, context) and returning a boolean. When the predicate returns `true` after step N completes, implementations **MUST** skip all remaining steps and return the accumulated result from steps 1 through N. If the predicate never returns `true`, the pipeline runs to completion normally.

5. **Step-level middleware ordering.** Implementations **SHOULD** support middleware scoped to individual pipeline steps. When both global middleware and step-level middleware are registered, global middleware **MUST** execute before step-level middleware in the before-phase, and after step-level middleware in the after-phase.

6. **A configured `pipeline:` section MUST be applied.** When the loaded configuration
   carries a `pipeline` section (`remove` / `configure` / `steps`, §5.16.1) and the caller
   supplied no explicit strategy, implementations **MUST** build the execution strategy from
   it. An implementation **MUST NOT** accept the section, validate it, and then execute the
   default pipeline.

   Rationale: failing to *remove* a configured step is fail-safe, but failing to *insert* one
   is not — a declared audit, rate-limiting or authorization step would silently never run,
   and the pipeline read in configuration would not be the pipeline that executes.

7. **Removing a security step MUST warn.** When applying `remove`, an implementation
   **MUST** emit a diagnostic naming each removed step that belongs to the security set —
   `acl_check` and `approval_gate` — once for each configuration load that removes them.
   Removing either step withdraws a protection rather than a convenience, so the operator is
   told. The diagnostic is a load-time notice, not a refusal: the configuration is valid, the
   operator wrote it deliberately, and an implementation **MUST NOT** reject it.

#### 5.16.1 Declarative Pipeline Configuration (`pipeline:`)

The `pipeline` section of `apcore.yaml` (`https://github.com/apstack/apcore-kit/blob/main/schemas/apcore-config.schema.json` `$defs/PipelineConfig`) customizes the standard strategy (`context_creation` … `return_result`, [execution-pipeline.md](../features/execution-pipeline.md)). It has three keys, all optional, and implementations **MUST** apply them to the standard strategy in this order:

1. `remove` — names of steps to take out of the strategy.
2. `configure` — a map from step name to field overrides for a step already in the strategy.
3. `steps` — custom step entries to insert.

```yaml
pipeline:
  remove: [approval_gate]
  configure:
    call_chain_guard:
      timeout_ms: 2000
  steps:
    - name: rate_limit
      type: rate_limit              # key into the step-type registry
      after: acl_check              # or: before: <step name>
      match_modules: ["api.*"]
      config:
        max_per_minute: 100         # constructor arguments for the step factory
    - name: custom_audit
      handler: "my_app.steps:CustomAuditStep"   # dynamic import, where supported
      before: return_result
```

**`remove`.** A name that identifies no step in the strategy **MUST** fail the load with `PIPELINE_CONFIGURATION_ERROR`. A step the strategy marks non-removable cannot be removed (`STEP_NOT_REMOVABLE`). Removing `acl_check` or `approval_gate` is valid and warns (requirement 7).

**`configure`.** Each key is a step name; each value overrides fields of that step, which keeps its position (requirement 3). The configurable field set is closed — exactly `match_modules`, `ignore_errors`, `pure` and `timeout_ms` (`$defs/ConfigurableStepFields`) — and it applies to any step present, built-in steps included. Implementations **MUST** fail the load with `PIPELINE_CONFIGURATION_ERROR`, naming every offending key, when an entry carries any other key or names a step not present in the strategy.

**Governance gates cannot be weakened by `configure` (D-130).** On the built-in gate steps `acl_check` and `approval_gate`, implementations **MUST** fail the load with `PIPELINE_CONFIGURATION_ERROR`, naming the step and the key, for `ignore_errors: true` and for any `match_modules` (an empty list included), and on `approval_gate` for `pure: true`. The same values **MUST** be rejected when set through a programmatic step-configuration API. `timeout_ms` remains configurable, and writing a field's default value is accepted. Rationale: `ignore_errors` turns a denial into a warning and runs the call, `match_modules` exempts every module it does not match, and `pure: true` makes `validate()` run the approval gate and consult the `ApprovalHandler` during a dry run (§12.8). Removing a gate step stays possible and warns (requirement 7) — an explicit removal is visible in `governance_state()`, a weakened gate is not. Pinned by `../../conformance/fixtures/gate_step_configure.json`.

The other step-entry fields are structural (`name`, `type`, `handler`, `after`, `before`) or constructor arguments (`config`), and none of them means anything for a step that already exists. A step's `requires` / `provides` capability contract is declared by its implementation and is not configurable: configuration able to rewrite it would disable the `PIPELINE_DEPENDENCY_ERROR` check ([execution-pipeline.md § ExecutionStrategy](../features/execution-pipeline.md#executionstrategy)).

The canonical spelling of every field is snake_case, as in the schema. An implementation **MAY** additionally accept its idiomatic spelling (for example camelCase) at its programmatic API boundary, but **MUST** accept the canonical spelling; a configuration file carries the canonical spelling only.

**`steps`.** Each entry is a `$defs/PipelineStep` object:

| Field | Type | Description |
|------|------|------|
| `name` | string | Step name; replaces the name the step factory gives the step. Required by the schema. |
| `type` | string | Key into the step-type registry (`register_step_type` / `registerStepType`). |
| `handler` | string | `"module.path:Name"` reference resolved by dynamic import. |
| `config` | object | Constructor arguments for the step factory. Default `{}`. |
| `match_modules` | array of string | Module-ID patterns (algorithm A08, §6.2) restricting the step to matching modules. |
| `ignore_errors` | boolean | Log step errors instead of aborting the pipeline (requirement 1). Default `false`. |
| `pure` | boolean | Marks the step side-effect-free. Default `false`. |
| `timeout_ms` | integer | Per-step timeout in milliseconds; `0` means none. Default `0`. A step that runs past it fails with `MODULE_TIMEOUT`, and the caller of `call()` receives that code (D-142). |
| `after` | string | Insert immediately after the named step. |
| `before` | string | Insert immediately before the named step. |

1. An entry carrying a key outside these ten **MUST** fail the load with `PIPELINE_CONFIGURATION_ERROR` before that step is constructed.
2. A schema-valid configuration entry contains exactly one of `type` and `handler` (`$defs/PipelineStep`). `type` resolves against the step-type registry. `handler` resolves through the host language's dynamic import, with `config` passed to the resolved factory. An entry that cannot resolve its factory fails the load. An implementation that cannot load code at runtime **MUST** reject every entry carrying `handler` with `PIPELINE_HANDLER_NOT_SUPPORTED`.
3. The entry's `name`, `match_modules`, `ignore_errors`, `pure` and `timeout_ms` apply to the constructed step.
4. A schema-valid configuration entry contains exactly one of `after` and `before` (`$defs/PipelineStep`). An entry with neither, or whose anchor names no step in the strategy, **MUST** fail the load with `PIPELINE_CONFIGURATION_ERROR`.
5. Entries are inserted in declaration order, after `remove` and `configure` have been applied. Each anchor is resolved against the strategy as it stands when its entry is inserted, so an entry may anchor on a step inserted by an earlier entry and cannot anchor on a removed one. A step whose `name` is already in the strategy fails the load with `STEP_NAME_DUPLICATE`.

**SDK builder compatibility.** A raw mapping passed directly to a strategy builder can bypass configuration Schema validation. Python and TypeScript first try a registered `type` when such a mapping supplies both factory fields, then fall back to `handler` if the type is unknown. Rust rejects any `handler`. All three builders use `after` when supplied with both anchors. Use one factory field and one anchor in portable configuration. Code that constructs a step instance can insert it directly through the strategy's `insert_before` or `insert_after` API.

The optional `validation.pipeline.*` limits bound the step names and timeouts the section declares (§9.1.2).

**Errors:**

| Error Code | Trigger Condition |
|--------|---------|
| `PIPELINE_CONFIGURATION_ERROR` | `remove` or `configure` names a step not in the strategy; a `configure` key outside the four configurable fields; `ignore_errors: true` or `match_modules` configured on `acl_check` / `approval_gate`, or `pure: true` on `approval_gate`; a `steps` key outside the ten; an entry with no anchor; an anchor naming no step |
| `PIPELINE_HANDLER_NOT_SUPPORTED` | `handler` in an implementation that cannot load code at runtime |
| `STEP_NOT_REMOVABLE` | `remove` names a step the strategy marks non-removable |
| `STEP_NAME_DUPLICATE` | An inserted step's name is already in the strategy |

---

## 6. ACL Specification

!!! info "0.35 Transition — PEP/PDP Separation"
    In `apcore 0.35.0`, Core retains the unbypassable two-phase PEP `Authorizer` contract, minimal stubs, ACL-aware capability discovery (§6.10), and trusted identity delegation (§6.11) — see [0.35 Core Contracts §2](./0.35-core-contracts.md#2-p0-1-two-phase-authorization-pep-pipeline-and-final-snapshot-approval-binding). The official YAML `ACL` rule engine, handlers, and file loader (§6.1–§6.5, §6.8) migrate to **`apcore-kit/config`** implementing `Authorizer`. See [0.35 Migration Ledger](./0.35-migration-ledger.md).

    The [Kit ACL rule engine specification](https://apcore-kit.apstack.org/spec/acl-rule-engine/) defines file loading, matching, auditing, and introspection. Hosts upgrading the concrete rule engine can follow [Kit's ACL migration guide](https://apcore-kit.apstack.org/migration/core-0.35-kit-0.3/#migrating-the-acl-rule-engine).

### 6.1 ACL Files

See the [Kit ACL rule engine specification](https://apcore-kit.apstack.org/spec/acl-rule-engine/#61-acl-files).

#### 6.1.1 Unevaluable conditions {#611-unevaluable-conditions-v1220-100}

See the [Kit ACL rule engine specification](https://apcore-kit.apstack.org/spec/acl-rule-engine/#611-unevaluable-conditions-v1220-100).

#### 6.1.2 Load-time validation of condition keys {#612-load-time-validation-of-condition-keys-v1220-100}

See the [Kit ACL rule engine specification](https://apcore-kit.apstack.org/spec/acl-rule-engine/#612-load-time-validation-of-condition-keys-v1220-100).

#### 6.1.3 Sync and async handler registries {#613-sync-and-async-handler-registries-v1220-100}

See the [Kit ACL rule engine specification](https://apcore-kit.apstack.org/spec/acl-rule-engine/#613-sync-and-async-handler-registries-v1220-100).

#### 6.1.4 Structural and registry precheck {#614-structural-and-registry-precheck-v1250-100}

See the [Kit ACL rule engine specification](https://apcore-kit.apstack.org/spec/acl-rule-engine/#614-structural-and-registry-precheck-v1250-100).

##### 6.1.4.1 Malformed `callers` / `targets` {#6141-malformed-callers-targets-v1250-106}

See the [Kit ACL rule engine specification](https://apcore-kit.apstack.org/spec/acl-rule-engine/#6141-malformed-callers-targets-v1250-106).

#### 6.1.5 The rule key set is closed {#615-the-rule-key-set-is-closed-v1270-107}

See the [Kit ACL rule engine specification](https://apcore-kit.apstack.org/spec/acl-rule-engine/#615-the-rule-key-set-is-closed-v1270-107).

#### 6.1.6 Authorization and approval are two results, not one {#616-authorization-and-approval-are-two-results-not-one-v1280-108}

See the [Kit ACL rule engine specification](https://apcore-kit.apstack.org/spec/acl-rule-engine/#616-authorization-and-approval-are-two-results-not-one-v1280-108).

#### 6.1.7 The `arguments` condition {#617-the-arguments-condition-v1280-108}

See the [Kit ACL rule engine specification](https://apcore-kit.apstack.org/spec/acl-rule-engine/#617-the-arguments-condition-v1280-108).

#### 6.1.8 The governance projection {#618-the-governance-projection-v1280-108}

See the [Kit ACL rule engine specification](https://apcore-kit.apstack.org/spec/acl-rule-engine/#618-the-governance-projection-v1280-108).

### 6.2 Rule Matching

See the [Kit ACL rule engine specification](https://apcore-kit.apstack.org/spec/acl-rule-engine/#62-rule-matching).

### 6.2.1 Compound Operators in Pattern Arrays

See the [Kit ACL rule engine specification](https://apcore-kit.apstack.org/spec/acl-rule-engine/#621-compound-operators-in-pattern-arrays).

### 6.2.2 `?` in an ACL Pattern Is Dead, and MUST Be Reported

See the [Kit ACL rule engine specification](https://apcore-kit.apstack.org/spec/acl-rule-engine/#622-in-an-acl-pattern-is-dead-and-must-be-reported).

### 6.3 Rule Evaluation Algorithm

See the [Kit ACL rule engine specification](https://apcore-kit.apstack.org/spec/acl-rule-engine/#63-rule-evaluation-algorithm).

#### 6.3.1 Audit Entry

See the [Kit ACL rule engine specification](https://apcore-kit.apstack.org/spec/acl-rule-engine/#631-audit-entry).

#### 6.3.2 Audit Delivery (`audit:` in the ACL file)

See the [Kit ACL rule engine specification](https://apcore-kit.apstack.org/spec/acl-rule-engine/#632-audit-delivery-audit-in-the-acl-file).

### 6.4 Pattern Specificity Scoring

See the [Kit ACL rule engine specification](https://apcore-kit.apstack.org/spec/acl-rule-engine/#64-pattern-specificity-scoring).

### 6.5 Edge Case Handling

See the [Kit ACL rule engine specification](https://apcore-kit.apstack.org/spec/acl-rule-engine/#65-edge-case-handling).

### 6.6 System Module Permissions

Kit's `apcore-kit/ops` owns the `system.*` permission model and the governance-state accessor. This section is a forwarding stub; the normative content is in [the Kit system module specification](https://apcore-kit.apstack.org/spec/system-modules/).

#### 6.6.1 Registration Restriction

See [registration restriction](https://apcore-kit.apstack.org/spec/system-modules/#661-registration-restriction).

#### 6.6.2 Module Classification by Prefix

See [module classification by prefix](https://apcore-kit.apstack.org/spec/system-modules/#662-module-classification-by-prefix).

#### 6.6.3 Defense-in-Depth Model

See [the defense-in-depth model](https://apcore-kit.apstack.org/spec/system-modules/#663-defense-in-depth-model).

##### 6.6.3.1 Effects of an absent ACL or approval handler {#6631-layers-2-and-3-are-inactive-by-absence}

See [absence semantics for Layers 2 and 3](https://apcore-kit.apstack.org/spec/system-modules/#6631-layers-2-and-3-are-inactive-by-absence).

#### 6.6.3.2 A configured layer is not necessarily an enforced one

See [configured versus enforced gates](https://apcore-kit.apstack.org/spec/system-modules/#6632-a-configured-layer-is-not-necessarily-an-enforced-one).

#### 6.6.4 UI Adapter Guidelines

See [the UI adapter guidelines](https://apcore-kit.apstack.org/spec/system-modules/#664-ui-adapter-guidelines).

#### 6.6.5 Governance State Query

See [the governance-state query contract](https://apcore-kit.apstack.org/spec/system-modules/#665-governance-state-query).

##### 6.6.5.1 Fields

See [governance-state fields](https://apcore-kit.apstack.org/spec/system-modules/#6651-fields).

###### 6.6.5.1.1 Why the two gates are not symmetric

See [gate asymmetry](https://apcore-kit.apstack.org/spec/system-modules/#66511-why-the-two-gates-are-not-symmetric).

##### 6.6.5.2 Gate detection MUST be by type, not by name

See [type-based gate detection](https://apcore-kit.apstack.org/spec/system-modules/#6652-gate-detection-must-be-by-type-not-by-name).

##### 6.6.5.3 Constraints

See [governance-state constraints](https://apcore-kit.apstack.org/spec/system-modules/#6653-constraints).

##### 6.6.5.4 Conformance

See [governance-state conformance](https://apcore-kit.apstack.org/spec/system-modules/#6654-conformance).

##### 6.6.5.5 Providers reach the gate they configure

See [provider-to-gate binding](https://apcore-kit.apstack.org/spec/system-modules/#6655-providers-reach-the-gate-they-configure).

### 6.7 Canonical System Module Catalogue

See [the Kit system module catalogue](https://apcore-kit.apstack.org/spec/system-modules/#67-canonical-system-module-catalogue).

#### 6.7.1 Usage Module Output Contract

See [the Kit usage module output contract](https://apcore-kit.apstack.org/spec/system-modules/#usage-module-output-contract).

##### 6.7.1.1 `period` is a filter, not an echo

See [period filtering](https://apcore-kit.apstack.org/spec/system-modules/#period-filtering).

##### 6.7.1.2 `hourly_distribution`

See [hourly distribution](https://apcore-kit.apstack.org/spec/system-modules/#hourly-distribution).

##### 6.7.1.3 `p99_latency_ms`

See [p99 latency](https://apcore-kit.apstack.org/spec/system-modules/#p99-latency).

##### 6.7.1.4 `caller_id` in `callers[]`

See [caller attribution](https://apcore-kit.apstack.org/spec/system-modules/#caller-attribution).

##### 6.7.1.5 `trend`

See [trend](https://apcore-kit.apstack.org/spec/system-modules/#trend).

##### 6.7.1.6 `output_schema` and conformance

See [usage schemas and conformance](https://apcore-kit.apstack.org/spec/system-modules/#usage-conformance).

### 6.8 ACL Introspection {#68-acl-introspection-v1230-101}

See the [Kit ACL rule engine specification](https://apcore-kit.apstack.org/spec/acl-rule-engine/#68-acl-introspection-v1230-101).

#### 6.8.1 `AccessDecision` — the structured result {#681-accessdecision-the-structured-result-v1280-108}

See the [Kit ACL rule engine specification](https://apcore-kit.apstack.org/spec/acl-rule-engine/#681-accessdecision-the-structured-result-v1280-108).

### 6.9 Governance precedence {#69-governance-precedence-v1280-108}

Approval requirements have more than one source. The composition is normative, not per-SDK.

| # | Interaction | Rule |
|---|---|---|
| 1 | Rule matching | First match wins. The matched rule determines `access`; **when `access` is `allow`**, the approval requirement is that rule's own **union any pending requirement** raised by an unevaluable `allow` rule (§6.1.1 rule 5), which may therefore originate in a rule that did not match. When `access` is `deny` the requirement is `false` — a denial clears a pending requirement rather than composing with it (§6.1.1 rule 5), because "denied and needs approval" is the state §6.1.6 rule 2 already rejects |
| 2 | `default_effect` | `allow` / `deny` only. There is no default approval *source*, but `default_effect: allow` **MUST** carry a pending requirement (§6.1.1 rule 5) through to the result. Absent one, no match means `false`. An **empty rule list** reaches the default effect too and can never carry a requirement, since only a rule can raise one |
| 3 | ACL requirement **+** module `annotations.requires_approval` | **Union.** Either source may require a human; neither may cancel the other |
| 4 | ACL requirement **+** `ExecutionPolicy` override | **A policy may add a requirement and MUST NOT remove one the ACL set.** A policy `requires_approval: false` overrides the module's *annotation*, never the ACL's decision |
| 5 | `gate_destructive` (§7.9.2) | Contributes to the union of #3 |
| 6 | Preflight (§7.9.5) | `validate()` **MUST** report the union of #3–#5 for the given call site |
| 7 | Audit (§6.3.1) | `decision` stays `"allow"` / `"deny"`; the requirement is a **separate field** |

**Rule 4 is the one that is not obvious.** The ACL is a **caller-scoped** authorization layer; `ExecutionPolicy` is a **module-scoped** platform override. Letting a module-scoped override cancel a caller-scoped decision is a privilege escalation: a policy rule written for `orders.*` would silently strip an approval requirement an ACL author attached to one untrusted caller. Union is the only safe composition.

**Rule 7 is a compatibility constraint, not a modelling preference.** `AuditEntry.decision` is a string that downstream consumers parse. A third value breaks every existing parser; a new field beside it does not.

### 6.10 ACL-aware capability discovery {#acl-aware-capability-discovery}

Capability discovery answers whether a trusted caller may see metadata for an active, public module. Every invocation **MUST** still satisfy the execution pipeline's ACL, validation, policy, approval, and lifecycle checks.

#### 6.10.1 Silent visibility

- The Executor **MUST** use the prospective target invocation's caller frame, depth, and trusted identity, with the ACL that governs its pipeline. It **MUST NOT** derive identity or caller from query data. When no ACL governs the default assembly, public active modules are eligible.
- `ACL.evaluate_visibility` **MUST** preserve §6.1–§6.2 rule ordering, structural prechecks, and fail-closed resolution. It **MUST** evaluate known built-in identity, role, and depth predicates. Argument predicates and custom handlers, including replacements for built-ins, are unknown to discovery. The probe **MUST NOT** supply fabricated arguments or run these handlers. After structural precheck, false in an AND and true in an OR settle the corresponding expression. Negating unknown remains unknown.
- The probe **MUST** grant visibility only if every reachable first-match result is an allow. A reachable unknown deny hides the target. An unknown allow may change the approval requirement, but the fallthrough path still requires a grant. Malformed conditions retain §6.1.1 deny and pending-approval semantics. A custom ACL **MUST** provide an equivalent silent decision for its governed targets to be eligible.
- Discovery **MUST NOT** emit the ordinary ACL audit entry or denied event, write to execution error history, validate inputs, call the policy evaluator or approval handler, or run module hooks or execution. It **MUST NOT** return hidden, disabled, draining, missing, or otherwise ineligible registrations. Metadata **MUST** correspond to the authorized registration generation, even when the same version is registered again.

#### 6.10.2 Summaries, definition lookup, and paging

The Executor and APCore **MUST** expose idiomatic equivalents of `list_callable(context, options)` and `get_callable_definitions(module_ids, context)`. SDKs **MAY** provide a version-aware single-definition lookup for adapters. A version selector **MUST** use the invocation resolver and **MUST NOT** disclose stale or unresolvable metadata.

- `list_callable` **MUST** produce a `CapabilityPage` containing `items` and an opaque, nullable `next_cursor`. Each `ModuleSummary` **MUST** contain `module_id`, resolved `version`, `description`, `tags`, `readonly`, and `access_hint`. Summaries **MUST NOT** include schemas, source paths, or arbitrary metadata.
- `access_hint` **MUST** be `requires_approval` when every eligible path requires approval under ACL and Step 5, `conditional` when the requirement can vary or the final-input policy can add a requirement, and `allowed` otherwise. `include_approval_required: false` **MUST** omit entries with `requires_approval`.
- Filters are `query`, `prefix`, `tags`, and `readonly`. Omitted filters are unconstrained. The default lexical search **MUST** trim and lowercase the query and match it as one substring within the lowercased module ID, description, or a single tag. Prefixes and requested tags match literally, and every requested tag **MUST** be present. Results **MUST** have deterministic order with a module ID tie breaker. Page size defaults to 20 and the allowed range is 1–100.
- A cursor **MUST** be bound to the issuing Executor, trusted principal and caller frame, and normalized request filters, including page size. Invalid, expired, or foreign cursors **MUST** fail without returning entries or cursor binding details. Every emitted entry **MUST** pass current visibility, including after ACL or registry changes.
- Definition lookup **MUST** return the full detached input and output JSON Schemas with the resolved module ID and version. It **MUST** check visibility again. Missing, hidden, and unauthorized IDs **MUST** be omitted indistinguishably; duplicate IDs **MUST** appear at most once in first-request order.
- A configured `CapabilitySearchProvider` (§11.3) **MAY** rank candidate IDs. The Executor **MUST** run the same visibility and active-registration checks on those IDs before returning metadata.

#### 6.10.3 Manifest search and adapter projection

`system.manifest.search` is a read-only module using the filters and pagination in §6.10.2. Clients **MUST** omit unset input fields. Its result uses the `CapabilityPage` shape in snake_case with a nullable `next_cursor`. The call **MUST** pass its own ACL. Target visibility **MUST** then use the original trusted caller frame, excluding the search module's own frame. The existing `system.manifest.full` and `system.manifest.module` retain their own ACL checks and wire contracts.

A caller-aware adapter **MUST** use the same trusted context as its invocation path when applying discovery to its published modules. Standard MCP `tools/list` **MUST** retain the complete `inputSchema` of each eligible tool. Lightweight summaries and definition lookup **MUST** use the separate discovery API. MCP exposes `system.manifest.search` as a read-only query tool when the module is available to the requester. When the adapter publishes module documentation resources, listing and direct access **MUST** apply the same visibility. Transport control tools and ACL-gated management manifests retain their own authorization contracts.

### 6.11 Trusted Identity Delegation {#trusted-identity-delegation}

An `Identity` **MAY** carry immutable `scopes`, `on_behalf_of`, and `issuer` fields. `scopes` is a set of nonempty, case-sensitive strings with no characters in the Unicode `White_Space` property. SDKs **MUST** normalize duplicate members. An absent scope set leaves an ordinary identity under the existing ACL contract. A present empty set explicitly grants zero scopes. The optional `issuer` qualifies the identity namespace and, when supplied, **MUST** be a nonempty string. Identity attributes remain separate from these fields.

The Identity in the Context is the current actor. Each `on_behalf_of` link points toward the root subject that delegated authority. For a direct identity, the actor is also the root subject and delegation depth is zero. Trusted hosts **MAY** create a scoped root and derive a delegated identity from a trusted direct actor and an explicit requested scope set. Each requested scope **MUST** be present in the immediate parent's effective set and in the recipient's own ceiling if the supplied actor already carries one. Every linked identity **MUST** have an explicit scope set, including the parent of the first delegation. SDKs **MUST** reject cycles, malformed authority fields, widening, and chains deeper than eight active links. Repeated actor identifiers in a bounded, attenuating chain confer no additional authority.

Context and identity restoration **MUST** validate the same structure and attenuation as local construction. The wire names are `scopes`, `on_behalf_of`, and `issuer`, with `on_behalf_of` containing a nested identity object. SDKs **MUST** omit absent fields and preserve the legacy wire shape for identities that omit all three. Callers **MUST NOT** treat successful deserialization as authentication or accept an untrusted caller's payload as the authority of an existing Context.

For a scope-enabled identity, the first matching ACL allow rule **MUST** contain a nonempty, top-level `scopes` condition enforced by the stock predicate. Each listed scope **MUST** be present on the current actor. An otherwise matching allow without this grant **MUST** produce a deny, even if a later rule could grant access. Scope tests reachable only through compound conditions and an `allow` default **MUST NOT** grant access. Deny rules retain the ordinary condition and ordering semantics in §6.1 and §6.3. Conditions for `subject_types` and `subject_roles` evaluate against the root subject. `max_delegation_depth` evaluates against the active link count. An identity-dependent condition without a trusted identity **MUST NOT** match.

The effective ACL configuration and pipeline **MUST** enforce scoped authority for execution, streaming, preflight, and discovery. When the Executor cannot establish that the scope gate applies, each of those paths **MUST** fail closed. Discovery uses the prospective caller frame in §6.10 and applies the same ordered semantics without emitting ACL audit entries.

SDKs **MUST** bind delegation-sensitive cursors and approval resumption to a stable projection of the current actor, root subject, effective scopes and trusted active lineage. This projection includes security-relevant role memberships, identity types and issuer qualifiers, and excludes arbitrary attributes and token history. Final-input policy **MUST** receive a detached view of the trusted authority. A deployment **MAY** use a separate stable ownership projection for transport records, keyed on issuer-qualified actor and root subject. Reauthentication can carry the same owner, but current scopes **MUST** govern protected operations and scoped authority **MUST** participate in permission cache keys.

A handler that can resume a pending approval for a scope-enabled identity **MUST** advertise support for authority scope and **MUST** verify the authority projection alongside the applicable invocation scope. The SDK **MUST NOT** issue a pending credential or attempt resumption for a scope-enabled identity when the handler lacks this capability. A handler **MUST NOT** grant access to or consume a record for a different authority. Final-scope pending approvals also require the capability specified in §7.2. Legacy approvals retain their existing invocation binding.

ACL audit entries for scope-enabled identities **MUST** include `actor_id`, `subject_id`, and active `delegation_depth`. When an audit event carries a redacted identity snapshot, D-93 redaction **MUST** apply to attributes at every hop. The snapshot **MUST NOT** contain raw credentials.

Adapters that opt into RFC 8693 JWT scope and actor projection **MUST** verify the signature, expected `iss` and `aud`, and required `exp` before accepting the projection. They **MUST** validate `nbf` and `iat` when supplied. The standard `scope` claim uses the scope-token string syntax in RFC 6749 §3.3. A deployment **MAY** map an additional provider claim whose value is a scope string or array of scope tokens. When both configured claims are present, their normalized sets **MUST** agree. At least one configured scope representation **MUST** be present. The top-level `sub` and outermost `act` claim yield at most one active Core link. Outer actor roles require an explicit trusted mapping. Nested `act` claims are history limited to a structurally validated depth of eight. Those claims **MUST NOT** contribute to Core roles, scope, active depth, approval, or ownership. A supplied credential on a governed route that fails verification or the configured claim mapping **MUST** be rejected when projection is enabled. Explicitly exempt endpoints **MUST NOT** establish scoped authority from rejected credentials. See [RFC 8693 §4.1](https://www.rfc-editor.org/rfc/rfc8693.html#section-4.1) for the actor claim and [§4.2](https://www.rfc-editor.org/rfc/rfc8693.html#section-4.2) for scope strings.

---

## 7. Approval System

### 7.1 Overview

The Approval System provides **runtime enforcement** of the `requires_approval` annotation. While annotations are generally hints for AI/LLM clients, `requires_approval` is unique: when an `ApprovalHandler` is configured, the Executor **blocks execution** of modules marked `requires_approval=true` until explicit approval is granted.

This mechanism is the bridge between annotation-level metadata and runtime governance: Human-in-the-Loop approval is **enforced** by the Executor, not merely hinted at.

**Relationship to ACL:**

| Concern | ACL (§6) | Approval System (§7) |
|---------|----------|----------------------|
| Question answered | "Is this caller_id **allowed** to invoke this module?" | "Does this **invocation** need human sign-off?" |
| Mechanism | Pattern-based rule matching | Pluggable handler with external interaction |
| Timing | Step 4 in Executor pipeline | Step 5 in Executor pipeline (after ACL) |
| Interaction | None (deterministic rule evaluation) | May involve user dialog, webhook, or agent confirmation |

A caller_id may pass ACL (they have the role to call `deploy.prod`) but still require approval for each invocation (because the module is destructive).

### 7.2 ApprovalHandler Protocol

Implementations **MUST** define an `ApprovalHandler` protocol (or interface) with the following contract:

```text
Interface: ApprovalHandler
  /**
   * Request approval for a module execution.
   * Implementation decides whether to block synchronously or return pending.
   *
   * @param request — ApprovalRequest containing module_id, arguments, context, annotations
   * @return result — ApprovalResult with status: approved|rejected|timeout|pending
   */
  request_approval(request: ApprovalRequest) → ApprovalResult

  /**
   * Query the status of a pending approval.
   * Default implementation SHOULD return rejected.
   *
   * @param approval_id — Identifier from a prior pending result
   * @return result     — ApprovalResult with current status
   */
  check_approval(approval_id: String) → ApprovalResult

  /**
   * Authorize resumption of a specific invocation (optional, Phase B).
   * @param approval_id — Resume credential from a prior pending result
   * @param request    — ApprovalRequest for the current invocation
   */
  check_approval_for_call(approval_id: String, request: ApprovalRequest) → ApprovalResult
```

These methods **MUST** be asynchronous (async/await) in implementations that support it. An SDK **MUST** reject a request to resume an approval when the configured handler does not implement scoped resumption. Status-only handlers remain usable for fresh requests.

Before returning `approved` from `check_approval_for_call`, a handler **MUST** verify the credential's expiry and match the current request to the original approved invocation. The scope **MUST** cover the trusted principal (when present), `caller_id`, canonical target ID, and the arguments. The handler **MUST** consume the approved credential atomically with successful verification. A handler using durable storage **MAY** authorize resumption after a process restart.

A handler that implements final-scope resumption **MUST** explicitly advertise `supports_final_scope` in the SDK's native form. It **MUST** distinguish the final scope from legacy records and verify the resolved module version and canonical argument digest as well as the trusted principal, caller and target. Absence of a final-scope marker on a stored record **MUST NOT** match a final-scope request. An SDK **MUST NOT** expose a pending final-scope credential or pass one to a handler that has not advertised this capability. Fresh synchronous approval remains available to such a handler.

### 7.3 Data Types

#### 7.3.1 ApprovalRequest

```yaml
ApprovalRequest:
  type: object
  required: [module_id, arguments, context, annotations, caller_id, action]
  properties:
    module_id:
      type: string
      description: "Target module's canonical ID"
    arguments:
      type: object
      description: "Detached snapshot of the business arguments at the enforcing approval gate. Step 5 uses submitted arguments. The opted-in Step 7.5 uses the validated execution inputs."
    module_version:
      type: [string, "null"]
      description: "Version on the registration selected by Step 3, when supplied by the final approval gate. Null indicates no registered version."
    canonical_args_digest:
      type: [string, "null"]
      pattern: "^[0-9a-f]{64}$"
      description: "SHA-256 digest of the final-scope argument encoding. A non-null value indicates final scope. This field is private to the trusted handler contract."
    context:
      type: object
      description: "Execution context (trace_id, identity, call_chain) — see §5.7 Context Parameter Specification"
    annotations:
      type: object
      description: "Module's ModuleAnnotations (requires_approval is guaranteed true) — see §4.4 Module Behavior Annotations"
    caller_id:
      type: [string, "null"]
      description: "The invoking module's canonical ID, read from context.caller_id; null for a top-level/external call, exactly as Context.caller_id is (§5.7) — not the \"@external\" substitution ACL evaluation makes internally"
    action:
      type: string
      description: "The target module's canonical ID being requested, equal to module_id — a flat field so a handler can read request.action without cross-referencing request.module_id under a second name (decision D-03)"
    description:
      type: [string, "null"]
      description: "Module's human-readable description"
    tags:
      type: array
      items: { type: string }
      description: "Module's tags"
```

**`caller_id` and `action` (D-03).** Both are populated by the approval gate that constructs the request: `caller_id = context.caller_id` and `action = module_id`. Conformance: `../../conformance/fixtures/approval_request_fields.json`.

#### 7.3.2 ApprovalResult

```yaml
ApprovalResult:
  type: object
  required: [status]
  properties:
    status:
      type: string
      enum: [approved, rejected, timeout, pending]
      description: "Approval decision"
    approved_by:
      type: [string, "null"]
      description: "Identifier of the approver (human, agent, policy)"
    reason:
      type: [string, "null"]
      description: "Reason for rejection or additional context"
    approval_id:
      type: [string, "null"]
      description: "Confidential resume credential for a pending approval"
    metadata:
      type: [object, "null"]
      description: "Additional metadata from the approval process"
    audit_id:
      type: [string, "null"]
      description: "Optional non-secret approval correlation identifier"
```

### 7.4 Executor Integration (Step 5)

The Approval Gate is Step 5 in the Executor's pipeline, between ACL Enforcement and Middleware Before Chain:

```text
Executor Pipeline:
  Step  1: Context Creation
  Step  2: Call Chain Guard
  Step  3: Module Lookup
  Step  4: ACL Enforcement
  Step  5: Approval Gate
  Step  6: Middleware Before Chain
  Step  7: Input Validation
  Step  8: Module Execution
  Step  9: Output Validation
  Step 10: Middleware After Chain
  Step 11: Result Return
```

**Step 11 Contract:**

1. `Executor.call()` **MUST** return the module's output dict unchanged (no framework envelope). Output Validation (Step 9) **MUST** have already passed before Step 11 returns.
2. `Executor.stream()` **MUST** complete the async iterator after the last chunk; the final accumulated dict (recursive deep-merge of all yielded chunks per §5 streaming semantics) is what Step 9 validates.
3. `Executor.validate()` **MUST** return a `PreflightResult` (§12.2) carrying per-check status, a `requires_approval` flag, and the duck-type-compatible `valid` / `errors` properties.
4. Trace metadata (`trace_id`, `caller_id`, `call_chain`, `executor`) **MUST** be carried on the `Context` object, **MUST NOT** be attached to the return value.
5. Side-channel emissions (events, OTel spans, audit log entries) **MAY** continue after Step 11 returns; the return value **MUST NOT** depend on side-channel completion.

**Step 5 Algorithm:**

```text
Algorithm: approval_gate(module, arguments, resume_credential, context, approval_handler, policy)

Input:
  module         — Resolved module instance
  arguments      — Business arguments at the gate
  resume_credential — Optional private invocation credential from _approval_token
  context        — Execution context (with identity)
  approval_handler — Configured ApprovalHandler or null
  policy         — Attached ExecutionPolicy or the built-in defaults

Behavior:
  1. LET annotations = resolve_effective_annotations(module, policy, ACL decision, context)
  2. IF annotations.requires_approval is false → SKIP
  3. IF approval_handler is null:
       a. IF policy.strict → EMIT rejected decision and THROW ApprovalDeniedError
       b. WARN once per module, then CONTINUE to Step 6
  4. LET request = ApprovalRequest(module_id, snapshot of arguments, context, annotations, ...)
     IF resume_credential is present:
       a. IF approval_handler has no check_approval_for_call → THROW ApprovalDeniedError
       b. LET result = approval_handler.check_approval_for_call(resume_credential, request)
     ELSE:
       a. LET result = approval_handler.request_approval(request)
  5. SWITCH result.status:
       "approved" → CONTINUE to Step 6
       "rejected" → THROW ApprovalDeniedError(result)
       "timeout"  → THROW ApprovalTimeoutError(result)
       "pending"  → THROW ApprovalPendingError(result)
```

**The gate fires on the union of its governance sources (D-96, D-125).** Step 1 of the algorithm **MUST** consult `module.annotations`. When the registry also holds declared annotations for the module, the gate **MUST** include the registry declaration in its evaluation (§4.13). The effective metadata starts with the logical OR of the live and declared `requires_approval` and `destructive` values. Other annotations come from the live instance. The gate then evaluates the attached policy and the call's ACL approval requirement.

The union binds **every** reader of `requires_approval` / `destructive` for a registered module, not the gate alone:

| Reader | Requirement |
|---|---|
| Approval gate (Step 5) | Fires on the union. |
| `Executor.validate` preflight (§7.9.5) | Reports the union, so it cannot disagree with the gate. |
| Governance-posture accessor (§6.6.5) | Reads the union; a module gated by the pipeline **MUST NOT** be reported as ungated. |
| `system.manifest.*` annotations | Publishes the union — an agent decides whether to call from this. |

An implementation **MUST NOT** resolve this union with its metadata-merge precedence (§4.13's YAML > code), which is correct for a descriptor and wrong for a gate: the merge lets the weaker declaration win in *both* directions. Consequently a metadata `requires_approval: false` does not cancel a module that declares `true` in code, and the manifest publishes the value the gate enforces — advertising a governance flag the gate does not honour is worse than advertising none, because it is a specific claim an agent acts on.

Rationale: reading only the declared annotations ignores what the module declares, and reading only the module ignores what an operator declared in configuration. Both are fail-open, and on this surface the failure direction is the whole point: requiring approval that was not strictly needed costs a prompt, skipping approval that was needed is a bypass. This mirrors §6.9, where the requirement is the union of the module annotation, the ACL rule and `gate_destructive`, and where a policy may only add.

**The ACL's approval requirement reaches Step 5.** §6.1.6 lets a rule require approval for a specific call, so Step 4 produces two results and Step 5 **MUST** consult both:

1. The gate fires when the module's `annotations.requires_approval` is true **or** the ACL decision for this call carried `approval_required` **or** `gate_destructive` applies — the union of §6.9 rows 3–5.
2. An `ExecutionPolicy` override **MUST NOT** clear a requirement the ACL set (§6.9 row 4).
3. The `ApprovalRequest` handed to the handler **MUST** carry the effective annotations, as §7.9.3 already requires; an ACL-sourced requirement makes `requires_approval` effectively true for that call.

An implementation that read only the annotation would silently ignore every rule carrying `approval` — the rule would load, match, and do nothing.

**Key behaviors:**
- When an invocation requires approval and has no `ApprovalHandler`, the default gate **MUST** raise `ApprovalDeniedError` before running the module. An explicit `ExecutionPolicy(strict = false)` permits the invocation with the warning in §7.9.4.
- When an `ExecutionPolicy` (§7.9) is attached, the gate consults it first: the policy may force approval on a module that does not declare `requires_approval`, or (with `gate_destructive`) gate a `destructive` module.
- The `_approval_token` mechanism (Phase B) allows clients to retry after external approval without re-triggering the approval flow.
- The `_approval_token` key **MUST** be removed from business arguments before they reach subsequent steps. This applies to an invocation whose strategy omits the approval gate as well. The executor can carry the credential separately for the approval handler. A preflight has no approval decision to resume.

**Resume semantics.** When a caller retries an `APPROVAL_PENDING` call with `_approval_token` in the request arguments, the executor **MUST** re-enter the pipeline from Step 1. Implementations **MUST NOT** preserve intermediate `PipelineContext` state across suspension and resumption. The fresh traversal receives business arguments separately from the resume credential. Steps 1–4 run on both traversals, so the ACL audit entry (§6.3.1) and tracing occur once per traversal. Modules **MUST NOT** assume those steps are skipped on resume. With the default approval timing, Step 6 (`middleware_before`) and later steps run only after the gate allows the call to continue. The condition for a host to opt in to final approval is defined in §7.4.1. Neither module middleware nor the module receives the credential as a business argument. External retry and replay layers can persist `approval_id` and the original inputs to drive this flow. See [Durability Boundary §2.2](./design-durability-boundary.md) for integration patterns.

**Scope of approved arguments.** Fresh and resumed requests use the same gate-time snapshot. In the standard strategy, `middleware_before` can transform those inputs after approval, and input validation checks the transformed values. A deployment that lets a transformation change the resource or action being authorized can normalize the values before the gate or enforce a separate authorization check on the transformed values.

#### 7.4.1 Opt-in post-validation policy {#741-post-validation-policy}

A host **MAY** install an instance-scoped `PolicyEvaluator` using the `policy_evaluator` extension point. The evaluator is code supplied by the host. Its asynchronous `evaluate(request)` returns a `PolicyVerdict` with `decision` set to `allow`, `deny`, or `require_approval`, and an optional static `rule_id`. `PolicyEvaluationRequest` carries the canonical target ID, its resolved registration version, `caller_id`, trusted identity, a detached snapshot of the validated execution arguments, and the sensitive instance field paths identified by the input schema as JSON Pointers. The evaluator does not receive the resume credential. Registration version refers to the selection in Step 3, including across async evaluation or reload. A host that changes a module's approval-relevant behavior without changing its version is responsible for invalidating its outstanding approvals.

When an evaluator is installed, the strategy **MUST** preserve the built-in authorization and validation boundaries and run `post_validation_policy` (Step 7.5) after successful input validation and before the module call or stream producer starts. An incompatible strategy **MUST** fail configuration or invocation before execution. A skip, replacement, ignored error or recovery **MUST NOT** bypass the policy decision or dispatch values besides the covered snapshot. Policy evaluation **MUST NOT** receive inputs from a traversal that did not pass ACL and input validation. Step 4 retains its submitted-arguments ACL contract.

Step 5 computes the early approval requirement without prompting, verifying, or consuming the credential. It **MAY** fail early when the built-in strict policy requires a handler and none is configured. Hosts enabling the evaluator **MUST** use before middleware solely for trusted transformations without approval-dependent side effects. Step 7.5 uses the union of the earlier requirement and the evaluator's approval requirement. `allow` **MUST NOT** clear an earlier requirement. The gate performs at most one request or one scoped verification on the final snapshot. Both required approval and submitted credentials require a handler. A submitted credential **MUST** be verified even if the current verdict is `allow`. Reject a mismatched, expired or consumed credential without a fresh approval request or execution. An evaluator's `deny` or failure is terminal before approval or dispatch.

Approval uses the same pending, timeout, and explicit denial results as Step 5. The final scope binds `caller_id`, canonical target ID, resolved module version, `canonical_args_digest`, and the trusted principal when present. It binds `(identity.type, identity.id)` for a legacy principal and additionally binds the authority projection in §6.11 for a scope-enabled principal. The scope encoding is local to the producing SDK and is independent of the schema content hash. The handler **MUST** compare all scope fields as well as the final-scope marker. Scope digests **MUST NOT** be used to transfer approval between SDKs with different native numeric types.

For the argument digest, the SDK **MUST** encode the effective argument object as UTF-8. Objects and arrays use compact JSON punctuation, strings use JSON escaping with Unicode scalar values preserved, and object names sort by unsigned UTF-16 code units. Encode null and booleans as JSON literals. Encode safe native integers as `i` followed by their signed decimal form and `;`. Encode finite binary64 floats as `f` followed by sixteen lowercase hex digits of their bits and `;`. Where the language has only binary64 numbers, safe integral values use integer encoding except negative zero. Safe integers are in the inclusive range `[-9007199254740991, 9007199254740991]`. Reject integers or integral floats outside the range, lone surrogates, non-finite or cyclic values, and host values for which the SDK cannot prove a lossless JSON-shaped projection. The SDK **MUST** fail closed for an unsupported value and **MUST NOT** change the business value merely to compute a digest.

Preflight evaluates policy on the same validated input its dry traversal obtains after ACL, without running before middleware. It reports the combined approval requirement without prompting, consuming credentials, or emitting approval or policy-decision events. It **MUST NOT** invoke module-level preview or preflight callbacks following an authorization failure. Execution always reevaluates after normal transformations. A preflight result is not an approval or an execution permit.

An evaluator has a finite timeout, defaulting to 1,000 milliseconds and bounded by the invocation deadline. Its timeout, malformed verdict, unsupported input representation, or exception is reported as `POLICY_EVALUATION_ERROR` with `retryable: true` and `user_fixable: false`. A denied verdict is `POLICY_DENIED` with `retryable: false`, `user_fixable: true`, and safe user guidance. External cancellation retains the invocation's cancellation outcome. Policy errors and `apcore.policy.decision` telemetry **MUST NOT** carry raw arguments, argument digests, credentials, or evaluator exceptions. A pending credential uses the caller-only approval delivery in §7.4. The policy event **MAY** include the decision, a safe static rule ID, and sensitive schema field paths.

#### 7.4.2 Optional call-tree budgets

A host **MAY** attach a budget with optional call and cost limits and
per-module cost estimates. The limits, estimates, and actual costs are
nonnegative integers no greater than 9007199254740991. A missing module
estimate is zero. Child calls share the same ledger.

For a budgeted invocation, the stock call-chain guard **MUST** reserve one
slot before dispatch. A budgeted strategy without the guard **MUST** fail
before business execution. Pending approval, rejection, or cancellation
before dispatch **MUST** release the slot. The dispatcher **MUST** atomically
check the estimate against the cost limit and commit the slot and its initial
charge before calling the handler or starting a stream producer. Each retry
that starts business execution **MUST** consume a slot and charge. Preflight
**MUST NOT** check, reserve, or commit budget.

The module **MAY** record an actual total once per active attempt. This
replacement is atomic. On an actual overrun, the cost report **MUST** raise
an error and the charge **MUST** remain in the ledger. If the module handles
that error, normal output validation and completion apply to its result.
Recording cost without a budget has no effect. Exceeding a limit raises
nonretryable `CALL_BUDGET_EXCEEDED` with `details.dimension` set to `calls`
or `cost`. Snapshots report used calls, reserved calls, and total charged
cost, capping the reported numbers at the largest portable integer.

### 7.5 Error Types

Implementations **MUST** define the following error types under `ModuleError`:

```yaml
approval_error_codes:
  APPROVAL_DENIED:
    description: "Approval was explicitly rejected"
    http_status: 403
  APPROVAL_TIMEOUT:
    description: "Approval request timed out without response"
    http_status: 408
  APPROVAL_PENDING:
    description: "Approval is pending — retry with _approval_token after approval"
    http_status: 202
```

Error hierarchy addition:

```text
ModuleError
├── ...existing errors...
├── ApprovalError              # Base class for all approval errors
│   ├── ApprovalDeniedError    # APPROVAL_DENIED — Explicitly rejected
│   ├── ApprovalTimeoutError   # APPROVAL_TIMEOUT — No response within timeout
│   └── ApprovalPendingError   # APPROVAL_PENDING — Awaiting external approval
```

Each approval error **MUST** carry a `result` field containing the full `ApprovalResult`.

### 7.6 Built-in Handlers

Implementations **SHOULD** provide these built-in handlers:

| Handler | Behavior | Use Case |
|---------|----------|----------|
| `AlwaysDenyHandler` | Always returns `rejected` | Default safe behavior when no handler configured but enforcement desired |
| `AutoApproveHandler` | Always returns `approved` | Testing and development |
| `CallbackApprovalHandler` | Delegates to a user-provided callback | Custom approval logic |

#### 7.6.1 The `CallbackApprovalHandler` callback {#761-the-callbackapprovalhandler-callback-v1250-104}

The convenience handler exists so a decision can be supplied without implementing the full contract. It **MUST NOT** be weaker than the contract it wraps:

1. The callback **MUST** be asynchronous. An approval handler is I/O-shaped — it may block waiting for human input (§7.8 Phase A) through a UI, a chat tool or similar — and a convenience wrapper that cannot express that use case is a trap rather than an affordance.
2. The callback **MUST** be able to express failure in the host language's idiom: a raised exception, a rejected promise, an `Err`. `ApprovalHandler.request_approval` returns a fallible result, and a wrapper that can only return a value forces an author to fabricate a `"rejected"` result for an infrastructure outage — which is indistinguishable in the audit trail from a human saying no.
3. An SDK **MAY** additionally provide a synchronous convenience constructor for decisions computable in-process, but **MUST NOT** give the synchronous one the name other SDKs give the asynchronous one. A reader who knows the handler in one SDK will assume the name means the same thing in the next.

### 7.7 Protocol Bridge Handlers

Protocol bridges (such as apcore-mcp, apcore-a2a, apcore-cli) **SHOULD** provide handlers that leverage their protocol's interaction capabilities:

| Bridge | Handler | Mechanism |
|--------|---------|-----------|
| apcore-mcp | `ElicitationApprovalHandler` | Uses MCP Elicitation protocol to show confirmation dialog in MCP clients |
| apcore-a2a | `A2AApprovalHandler` | Uses A2A protocol interaction to request confirmation from calling agent |
| apcore-cli | `CliApprovalHandler` | Uses interactive terminal prompt to request confirmation from user |

These handlers are **not** part of the apcore core specification — they are provided by the respective bridge packages.

### 7.8 Phased Implementation

#### Phase A: Synchronous Approval (Required)

- `request_approval()` blocks until a decision is reached or timeout occurs.
- Suitable for interactive scenarios (MCP client dialogs, agent-to-agent confirmation).
- **All conformant implementations MUST support Phase A.**

#### Phase B: Asynchronous Approval (Optional)

- `request_approval()` may return `status: "pending"` with an `approval_id`.
- Client retries the tool call with `_approval_token` in arguments.
- `check_approval_for_call(approval_id, request)` checks the current invocation and consumes an approved credential.
- Suitable for long-running approval workflows (Slack, email, dashboard).
- **Phase B is optional but recommended for production deployments.**

### 7.9 Execution Policy {#79-execution-policy-v190-76}

An **Execution Policy** is a declarative, execution-time governance layer that overrides a module's governance annotations (`requires_approval`, `destructive`) **independent of how the module was registered**. It exists because "governed capabilities" is a platform-level promise: an operator must be able to gate already-registered modules without editing their code or re-registering them.

#### 7.9.1 Attach Point and Precedence

1. A policy **MUST** attach at the **Executor** and be consulted by the Approval Gate (Step 5, §7.4).
2. A policy is a set of **pattern rules**. Each rule matches a module ID using the ACL wildcard semantics (Algorithm A08, §6.2) and carries optional overrides for `requires_approval` and `destructive` (each `null`/absent = "do not override"). Rule matching consults the module ID and nothing else; the call's arguments reach resolution but never a rule (§7.9.6).
3. Rule selection **MUST** use ACL specificity scoring (Algorithm A10, §6.4): the most specific matching rule wins. On a specificity tie, the more **restrictive** rule wins (a rule that forces `requires_approval = true` outranks one that clears it).
4. A matched rule's non-null override **MUST** take precedence over the module's own declared or scanned annotation. This is deliberate: external governance is the platform's word over the module author's.
5. A policy decision **MUST** be recorded in the audit trail. When a policy changes a module's effective governance, the Executor **MUST** emit `apcore.policy.override` (§9.16.2) when an event emitter is configured.

#### 7.9.2 `destructive` → approval resolution

The approval gate keys on the **effective** `requires_approval`. HTTP-method inference and scanners can set `destructive = true` independently of `requires_approval`.

- When `gate_destructive` is true, a module whose **effective** `destructive` is true **MUST** be treated as needing approval even when `requires_approval` is false.
- The built-in policy **MUST** default `gate_destructive` to true, including when the host supplies no policy. An explicit `gate_destructive = false` disables this source of approval while preserving requirements from module annotations, ACL rules, and policy rules. An implementation **SHOULD** warn when a destructive module is exposed without approval or ACL coverage (see §7.9.4).

#### 7.9.3 Effective annotations to the handler

When the gate invokes the handler because a policy forced approval, the `ApprovalRequest.annotations` handed to the handler **MUST** carry the **effective** governance values (`requires_approval = true`, `destructive` = the effective value), not the module's raw declaration. This preserves the §7.3 contract that "`requires_approval` is guaranteed true" in a handler-visible `ApprovalRequest`.

#### 7.9.4 Fail loud, not silent (security principle)

A misconfigured or unreachable governance control **MUST NOT** silently allow. Concretely:

1. The built-in policy **MUST** default `strict` to true. When a call needs approval and has no handler, the gate **MUST** raise `ApprovalDeniedError` (`APPROVAL_DENIED`). Given explicit `strict = false`, it **MUST** emit a warning at least once per module and continue.
2. A `destructive` module that no approval gate covers **SHOULD** produce a warning (at least once per module).
3. A strict-fail-closed rejection **MUST** emit `apcore.approval.decision` (status `rejected`) like any other adjudication.
4. An implementation that loads a policy from YAML or JSON **MUST** reject unknown keys and rules missing `pattern`. Omitted policy booleans **MUST** take the built-in defaults, and explicit boolean values **MUST** be preserved.

The implicit warn-and-continue behavior from earlier protocol versions is
deprecated. During migration an application can select
`strict = false, gate_destructive = false` explicitly to retain that behavior.
An application that requires approval can provide an `ApprovalHandler`. Explicit
strategies that omit the built-in approval gate remain visible in the governance
posture report (§6.6.5).

#### 7.9.5 Preflight

`Executor.validate()` (§12.2) **MUST** report the **governance-effective** `requires_approval` — the union of §6.9 rows 3–5 for the given call site, which includes an ACL rule carrying `approval` (§6.1.6). Reporting only the policy-effective value would tell a caller no approval is needed for a call the gate will stop. That union is by construction the same verdict the gate will enforce, including a `gate_destructive`-driven or rule-forced approval. The `apcore.acl.denied` and governance decision events **MUST NOT** be emitted during a dry-run `validate()`.

#### 7.9.6 Call-site inputs to policy resolution {#796-call-site-inputs-to-policy-resolution-v1240-102}

Policy resolution receives the **call site** — what the module is being called with — as well as which module is being called. Governance keyed on the module alone forces an operator to gate every call to a module in order to gate some of them, which produces audit noise and weakens `requires_approval` from "this needs approval" to "this might". The pipeline holds the data at the point of the decision — the gate is Step 5, and the invocation's arguments and `Context` are in scope there — so this section makes them an input to resolution without introducing a declarative predicate over them.

1. Policy resolution **MUST** receive the call site: the invocation `arguments` and the `Context`, alongside the module ID and annotations.
2. The built-in pattern rules of §7.9.1 **MUST NOT** consult the call site. A rule set's verdict **MUST** be a function of the module ID and the annotations alone, so that it stays statically auditable and reproducible from the policy document.
3. The call site exists so that an implementation can carry it into the audit trail and the `apcore.policy.override` event (§9.16.2). What an implementation records **MUST** be the call site's *shape* — which keys were present, their types — and **MUST NOT** be argument values, since rule 4 places this before schema validation and an argument may hold anything, including a secret. This specification defines no policy interface for a host to implement: `ExecutionPolicy` is a concrete type, and making it pluggable is deliberately not specified.
4. The `arguments` handed to policy resolution have **NOT** been schema-validated: the approval gate is Step 5 and input validation is Step 7 (§12.8). An implementation **MUST** document this, and **MUST NOT** assume the call site is well-formed, present, or of the declared type.
5. The framework-owned approval token (`_approval_token`, §7.4) **MUST** be stripped from `arguments` **before** policy resolution. §7.4's requirement to remove it "before passing to subsequent steps" does not reach this case on its own: policy resolution happens *inside* Step 5, ahead of any subsequent step. It is a protocol-level key, not caller input; leaving it in place puts a token into the audit trail and the `apcore.policy.override` payload.
6. Adding the call site **MUST NOT** change the verdict any existing policy produces.
7. What is required is the **capability**, not one API shape. An implementation **MUST** provide an explicit, backward-compatible entry point for call-site-aware resolution, and **MUST** leave the pre-existing entry point's verdicts unchanged. The form is language-idiomatic and deliberately unconstrained: an added method (`resolve_with_call_site`), keyword-only parameters, or an options object are all conforming. Forcing one shape on three languages would violate [API Surface & Naming Conventions §4](./api-surface-conventions.md), which fixes the noun across SDKs and lets the idiom differ. The constraint is real in one direction: because rule 6 forbids the new inputs from changing any verdict, widening a published signature buys nothing and costs every external caller a compile error, so a language without default arguments or overloading **SHOULD** add a method rather than widen.

!!! note "A declarative argument predicate on `PolicyRule` is deliberately not specified here"
    ACL rules discriminate on caller, target, identity type, roles, call depth and
    argument keys (§6.1, §6.1.7); policy rules on module ID alone. Adding an argument
    predicate to `PolicyRule` would grow a second condition language over the same
    decision point. If one is specified, it is to be designed jointly with ACL
    conditions.

### 7.10 Conformance

The tiers below grade the approval subsystem alone. They are not the SDK conformance levels of [Conformance](./conformance.md): there, Tiers 1–2 are part of Level 1 (*Approval gate (Phase A)*, MUST) and Tiers 3–4 are part of Level 2 (*Approval Phase B and Execution Policy*, SHOULD).

| Tier | Requirement |
|-------|-------------|
| **Tier 1 (Basic)** | `ApprovalHandler` protocol defined. The default gate raises `APPROVAL_DENIED` when a call needs approval and lacks a handler. |
| **Tier 2 (Standard)** | Step 5 implemented in `call()`, `call_async()`, and `stream()` paths; `AlwaysDenyHandler` and `AutoApproveHandler` provided |
| **Tier 3 (Full)** | Phase B support (`check_approval_for_call`, `_approval_token`); `CallbackApprovalHandler` provided; approval audit events emitted |
| **Tier 4 (Governance)** | Execution Policy (§7.9): external override + specificity precedence, `gate_destructive`, `strict` fail-closed, effective-annotations contract, and the `apcore.approval.decision` / `apcore.policy.override` / `apcore.acl.denied` events |

---

## 8. Error Handling Specification

### 8.1 Unified Error Format

All errors must follow unified format:

```yaml
error_format:
  type: object
  required: [code, message]
  properties:
    code:
      type: string
      description: "Error code (format: CATEGORY_SPECIFIC_ERROR)"
    message:
      type: string
      description: "Human-readable error message"
    details:
      type: object
      description: "Error details (optional)"
    cause:
      type: object
      description: "Original error (optional, for error chains)"
    trace_id:
      type: string
      description: "Trace ID"
    timestamp:
      type: string
      format: datetime
    retryable:
      type: [boolean, "null"]
      description: "Whether the error is retryable (see §8.6 for defaults per error code)"
    ai_guidance:
      type: [string, "null"]
      description: "Machine-readable hint for AI agents on how to handle this error"
    user_fixable:
      type: [boolean, "null"]
      description: "Whether the end-user can fix the root cause without developer intervention"
    suggestion:
      type: [string, "null"]
      description: "Actionable suggestion for resolving the error"
```

**`details` keys.** Every key of `details` is snake_case in the serialized error of every implementation (`module_id`, `caller_id`, `timeout_ms`), whatever name the host language uses for the field in memory (D-149).

**Schema validation details.** A `SCHEMA_VALIDATION_ERROR` carries `details.errors`, a list with one item per failed check. Each item is an object with exactly three keys (D-149):

| Key | Value |
|---|---|
| `path` | A JSON Pointer (RFC 6901) to the failing value within the validated instance — `/count`, `/tags/1`; the empty string `""` for the instance root |
| `keyword` | The JSON Schema keyword that failed at `path` — `type`, `required`, `minimum`, `enum`, … A missing required property is reported at the object that lacks it, with keyword `required` |
| `message` | A human-readable description of the failure |

#### 8.1.1 AI Error Guidance Fields

The four optional fields (`retryable`, `ai_guidance`, `user_fixable`, `suggestion`) enable AI agents to programmatically understand and respond to errors without parsing human-readable messages.

These fields are the foundation of apcore's **Self-Healing** mechanism, which serves two higher-level goals:

- **Self-Repair**: The Agent autonomously corrects errors and retries within a single interaction.
- **Self-Evolution**: The system continuously adapts through health monitoring, event-driven feedback loops, and runtime reconfiguration (see §9.11 Hot-Reload, §10 Observability).

**Field semantics:**

| Field | Type | Purpose |
|-------|------|---------|
| `retryable` | `boolean \| null` | Whether retrying the same call may succeed. Each error code has a default value (see §8.6). Callers may override. `null` means "depends on context". |
| `ai_guidance` | `string \| null` | Machine-readable guidance for AI agents, e.g. `"validate input schema before retry"`, `"check module registry for available alternatives"`. |
| `user_fixable` | `boolean \| null` | Whether the end-user (non-developer) can resolve the issue, e.g. fixing a typo in input vs. a server misconfiguration. |
| `suggestion` | `string \| null` | Human-readable actionable suggestion, e.g. `"Check that the table name contains only lowercase letters and underscores"`. |

**Serialization rules:**

- Implementations **MUST** use sparse serialization: fields with `null` values **SHOULD** be omitted from the serialized output.
- `retryable` defaults to the value specified in §8.6 for each error code. Callers may explicitly override this default.
- `ai_guidance`, `user_fixable`, and `suggestion` default to `null` (omitted).

**Example with AI guidance fields:**

```json
{
  "code": "SCHEMA_VALIDATION_ERROR",
  "message": "Input validation failed",
  "details": {
    "errors": [
      { "path": "/table", "keyword": "pattern", "message": "Table name does not match the required pattern" }
    ]
  },
  "retryable": false,
  "user_fixable": true,
  "suggestion": "Use 'user_info' as the table name.",
  "ai_guidance": "validate input against schema before retry; this error will recur with the same input"
}
```

### 8.2 Framework Error Codes

!!! info "`http_status` is descriptive, not a required SDK surface"

    Each entry below carries an `http_status`. It is a **suggested** mapping for
    an integration that places an executor behind HTTP — a gateway, an
    `apcore-a2a-*` server — and implementations are **NOT** required to expose it.
    The MUST in §7.5 and here is *define the following error types*; the status is
    metadata about each type, in the same way `description` is.

    Conformance fixtures therefore do not assert `http_status`. `499` (an nginx
    extension) and `508` (WebDAV) are practical choices for a gateway author,
    which is a further reason the mapping is guidance rather than a contract every
    implementation must reproduce.

```yaml
error_codes:
  # Configuration-related (CONFIG_*)
  CONFIG_NOT_FOUND:
    description: "Configuration file not found"
    http_status: 500
  CONFIG_INVALID:
    description: "Invalid configuration file"
    http_status: 500
  CONFIG_BIND_ERROR:
    description: "Binding a configuration namespace to a typed model failed"
    http_status: 500
  CONFIG_MOUNT_ERROR:
    description: "Invalid Config Bus mount operation (§9.7)"
    http_status: 500
  CONFIG_NAMESPACE_DUPLICATE:
    description: "A configuration namespace is registered twice (§9.5)"
    http_status: 500
  CONFIG_NAMESPACE_RESERVED:
    description: "A reserved namespace name or env prefix is registered by another package (§9.8.2)"
    http_status: 500
  CONFIG_ENV_PREFIX_CONFLICT:
    description: "An env_prefix is already registered by another namespace (§9.8.2)"
    http_status: 500
  CONFIG_ENV_MAP_CONFLICT:
    description: "An environment variable is already mapped by an env_map (§9.8.3)"
    http_status: 500

  # Module-related (MODULE_*)
  MODULE_NOT_FOUND:
    description: "Module doesn't exist"
    http_status: 404
  MODULE_LOAD_ERROR:
    description: "Module load failed"
    http_status: 500
  MODULE_EXECUTE_ERROR:
    description: "Module execution error"
    http_status: 500
  MODULE_TIMEOUT:
    description: "Module execution timeout"
    http_status: 504
  MODULE_DISABLED:
    description: "Module is disabled via system.control.toggle_feature"
    http_status: 403
  INVALID_MODULE_ID:
    description: "module_id is empty or fails the Module ID Format Constraint (§2.1)"
    http_status: 400
  MODULE_ID_CONFLICT:
    description: "Multi-class discovery derived the same ID for two classes in one file (§2.1.1)"
    http_status: 500
  MODULE_RELOAD_CONFLICT:
    description: "system.control.reload_module received both module_id and path_filter"
    http_status: 400
  DUPLICATE_MODULE_ID:
    description: "A module ID that is already registered was registered again (§12.7.4)"
    http_status: 409
  ID_TOO_LONG:
    description: "A derived module ID exceeds the 192-character maximum (§2.7)"
    http_status: 500
  INVALID_SEGMENT:
    description: "A derived multi-class segment does not match the Canonical ID grammar (§2.1.1)"
    http_status: 500
  STREAMING_INTERFACE_MISMATCH:
    description: "A module declares streaming support but its stream() method does not satisfy the streaming interface"
    http_status: 500

  # Context-related
  CONTEXT_BINDING_ERROR:
    description: "An Executor tried to bind a Context already bound to a different Executor"
    http_status: 500

  # Circuit breaker
  CIRCUIT_BREAKER_OPEN:
    description: "CircuitBreakerMiddleware rejected the call because the circuit is open"
    http_status: 503

  # Execution-related (EXECUTION_*)
  EXECUTION_CANCELLED:
    description: "Module execution cancelled via CancelToken"
    http_status: 499

  # Reload-related (RELOAD_*)
  RELOAD_FAILED:
    description: "Module hot-reload failed"
    http_status: 500

  # Schema-related (SCHEMA_*)
  SCHEMA_NOT_FOUND:
    description: "Schema doesn't exist"
    http_status: 404
  SCHEMA_VALIDATION_ERROR:
    description: "Schema validation failed"
    http_status: 400
  SCHEMA_PARSE_ERROR:
    description: "Schema parse error"
    http_status: 500
  SCHEMA_CIRCULAR_REF:
    description: "Schema circular reference detected — a $ref → $ref chain that never reaches a schema body (§4.15)"
    http_status: 500
  SCHEMA_MAX_DEPTH_EXCEEDED:
    description: "$ref resolution exceeded schema.max_ref_depth. Distinct from SCHEMA_CIRCULAR_REF: the chain is well-formed but too deep (§4.11, §4.15)"
    http_status: 500
  SCHEMA_UNION_NO_MATCH:
    description: "Value matched no branch of a oneOf/anyOf union"
    http_status: 400
  SCHEMA_UNION_AMBIGUOUS:
    description: "Value matched more than one branch of a oneOf union, which MUST be exclusive"
    http_status: 400

  # Permission-related (ACL_*)
  ACL_DENIED:
    description: "Permission denied"
    http_status: 403
  ACL_RULE_ERROR:
    description: "ACL rule error"
    http_status: 500

  # Function module-related (FUNC_*)
  FUNC_MISSING_TYPE_HINT:
    description: "Function parameter missing type annotation"
    http_status: 500
  FUNC_MISSING_RETURN_TYPE:
    description: "Function missing return type annotation"
    http_status: 500

  # Binding-related (BINDING_*)
  BINDING_INVALID_TARGET:
    description: "Binding target format invalid"
    http_status: 500
  BINDING_MODULE_NOT_FOUND:
    description: "Binding target module path can't be imported"
    http_status: 500
  BINDING_CALLABLE_NOT_FOUND:
    description: "Binding target callable not found"
    http_status: 500
  BINDING_NOT_CALLABLE:
    description: "Binding target not callable"
    http_status: 500
  BINDING_SCHEMA_INFERENCE_FAILED:
    description: "Auto-schema inference failed: callable lacks usable type hints"
    http_status: 500
    # Deprecated alias: BINDING_SCHEMA_MISSING — serialized payloads carrying it remain decodable.
  BINDING_SCHEMA_MODE_CONFLICT:
    description: "Binding entry sets fields of more than one schema source (§5.12.2)"
    http_status: 500
  BINDING_STRICT_SCHEMA_INCOMPATIBLE:
    description: "auto_schema is strict and an inferred schema fails the strict-mode check (§5.12.5)"
    http_status: 500
  BINDING_FILE_INVALID:
    description: "Binding file parse error"
    http_status: 500

  # Middleware-related (MIDDLEWARE_*)
  MIDDLEWARE_CHAIN_ERROR:
    description: "Middleware chain execution failed"
    http_status: 500

  # Pipeline-related (PIPELINE_*, STEP_*, STRATEGY_*)
  PIPELINE_CONFIGURATION_ERROR:
    description: "Pipeline configuration names a step or anchor that does not exist, or sets a field the step does not accept (§5.16.1)"
    http_status: 500
  PIPELINE_ABORT:
    description: "A pipeline step aborted the pipeline"
    http_status: 500
  PIPELINE_STEP_ERROR:
    description: "A pipeline step failed; wraps the step's error (§5.16 requirement 1)"
    http_status: 500
  PIPELINE_DEPENDENCY_ERROR:
    description: "A step's requires is not satisfied by the provides of the steps before it"
    http_status: 500
  PIPELINE_STEP_NOT_FOUND:
    description: "configure_step() named a step the strategy does not contain"
    http_status: 500
  STEP_NOT_FOUND:
    description: "A strategy API call (remove, insert_after, insert_before) named a step the strategy does not contain"
    http_status: 500
  STEP_NAME_DUPLICATE:
    description: "Two steps of one strategy carry the same name"
    http_status: 500
  STEP_NOT_REMOVABLE:
    description: "remove() named a step the strategy marks non-removable"
    http_status: 500
  STEP_NOT_REPLACEABLE:
    description: "replace() named a step the strategy marks non-replaceable"
    http_status: 500
  STRATEGY_NOT_FOUND:
    description: "A pipeline strategy preset name does not exist (§6.6.3.2)"
    http_status: 500

  # System modules (SYS_*)
  SYS_MODULES_DISABLED:
    description: "An operation that needs the system modules was called while sys_modules.enabled is false"
    http_status: 500
  SYS_MODULE_REGISTRATION_FAILED:
    description: "A system.* module failed to register at startup"
    http_status: 500

  # Async tasks (TASK_*, REAPER_*)
  TASK_LIMIT_EXCEEDED:
    description: "AsyncTaskManager task ceiling reached"
    http_status: 429
  TASK_STORE_UNAVAILABLE:
    description: "A TaskStore backend is unreachable or refused an operation"
    http_status: 503
  REAPER_ALREADY_RUNNING:
    description: "start_reaper() was called while a reaper is already running"
    http_status: 500

  # Version-related (VERSION_*)
  VERSION_INCOMPATIBLE:
    description: "SDK/config version incompatible"
    http_status: 500
  VERSION_CONSTRAINT_INVALID:
    description: "A dependency version constraint string is malformed (§5.3)"
    http_status: 500

  # Error code registry (ERROR_CODE_*)
  ERROR_CODE_COLLISION:
    description: "Custom error code collides with framework or other module code"
    http_status: 500
  ERROR_FORMATTER_DUPLICATE:
    description: "An error formatter is already registered for the adapter name"
    http_status: 500

  # Trace context
  INVALID_PARENT_ID:
    description: "TraceContext.inject received a parent_id override that is not 16 lowercase hex characters"
    http_status: 400

  # Dependency-related (CIRCULAR_*, DEPENDENCY_*)
  CIRCULAR_DEPENDENCY:
    description: "Module dependency cycle detected"
    http_status: 500
  DEPENDENCY_NOT_FOUND:
    description: "Dependent module doesn't exist"
    http_status: 500
  DEPENDENCY_VERSION_MISMATCH:
    description: "Dependent module exists but its registered version does not satisfy the declared version constraint"
    http_status: 500

  # General errors (GENERAL_*)
  GENERAL_INVALID_INPUT:
    description: "Invalid input"
    http_status: 400
  GENERAL_INTERNAL_ERROR:
    description: "Internal error"
    http_status: 500
  GENERAL_NOT_IMPLEMENTED:
    description: "Feature not implemented"
    http_status: 501

  # Call chain-related (CALL_*)
  CALL_DEPTH_EXCEEDED:
    description: "Call chain depth exceeded limit"
    http_status: 508
  CIRCULAR_CALL:
    description: "Circular call detected"
    http_status: 508
  CALL_FREQUENCY_EXCEEDED:
    description: "Same module call frequency exceeded limit"
    http_status: 508

  CALL_BUDGET_EXCEEDED:
    description: "Call-tree count or cost limit exceeded (§7.4.2)"
    http_status: 429

  # Approval-related (APPROVAL_*)
  APPROVAL_DENIED:
    description: "Approval was explicitly rejected"
    http_status: 403
  APPROVAL_TIMEOUT:
    description: "Approval request timed out without response"
    http_status: 408
  APPROVAL_PENDING:
    description: "Approval is pending, retry with _approval_token"
    http_status: 202
  POLICY_DENIED:
    description: "The installed policy denied the validated invocation"
    http_status: 403
  POLICY_EVALUATION_ERROR:
    description: "The installed policy could not evaluate the invocation safely"
    http_status: 503
```

### 8.3 Error Propagation

Implementations **MUST** propagate errors according to the following algorithm:

```text
Algorithm: propagate_error(error, module_id, context)

Input:
  error     — Original exception/error object
  module_id — Module ID where error occurred
  context   — Current execution context

Output:
  module_error — Standardized ModuleError object

Steps:
  1. If error is already ModuleError type:
     a. Keep original error.code
     b. Append current module_id to error.chain
     c. Return error
  2. Construct module_error:
     a. code ← Map based on error type:
        - SchemaValidationError → "SCHEMA_VALIDATION_ERROR"
        - ACLDeniedError → "ACL_DENIED"
        - TimeoutError → "MODULE_TIMEOUT"
        - Other → "MODULE_EXECUTE_ERROR"
     b. message ← Human-readable message from error
     c. details ← Extract structured details from error
     d. cause ← error (keep original error)
     e. trace_id ← context.trace_id
     f. module_id ← module_id
     g. call_chain ← Copy of context.call_chain
     h. timestamp ← Current UTC time (ISO 8601)
  3. Return module_error
```

```yaml
error_propagation:
  # Module errors
  module_error:
    - "Module-thrown errors **MUST** be wrapped as ModuleError"
    - "Original error **MUST** be saved in cause field"
    - "Error code prefixed with MODULE_"

  # Error context
  context:
    - "Error **MUST** contain trace_id"
    - "Error **SHOULD** contain occurrence location (module_id)"
    - "**MUST** support error chain tracing"
```

### 8.4 Custom Error Codes

Modules can define their own error codes:

```yaml
custom_error_codes:
  # Naming convention
  naming:
    pattern: "{MODULE_PREFIX}_{ERROR_NAME}"
    module_prefix: "Last part of module ID in uppercase"
    examples:
      - module_id: "executor.validator.db_params"
        prefix: "DB_PARAMS"
        error_codes:
          - "DB_PARAMS_INVALID_TABLE"
          - "DB_PARAMS_SQL_INJECTION"

  # Declare in Schema
  declaration:
    location: "error_schema.codes"
    example:
      error_schema:
        codes:
          DB_PARAMS_INVALID_TABLE:
            description: "Invalid table name"
            http_status: 400
          DB_PARAMS_SQL_INJECTION:
            description: "SQL injection detected"
            http_status: 400

  # Error code registration
  registration:
    - "Framework startup **MUST** collect all module error codes"
    - "**MUST** detect error code conflicts"
    - "**SHOULD** generate error code documentation"

  # Framework error code priority
  priority:
    - "Framework error code prefixes **MUST** be reserved and modules **MUST NOT** use them. The canonical set is the fourteen listed in [features/error-system.md](../features/error-system.md) § Error Code Constants — `ACL_`, `APPROVAL_`, `BINDING_`, `CALL_`, `CIRCULAR_`, `CONFIG_`, `DEPENDENCY_`, `ERROR_CODE_`, `FUNC_`, `GENERAL_`, `MIDDLEWARE_`, `MODULE_`, `SCHEMA_`, `VERSION_` — the set each SDK exports as `FRAMEWORK_ERROR_CODE_PREFIXES`. A framework code outside these prefixes (`EXECUTION_CANCELLED`, `RELOAD_FAILED`, `INVALID_MODULE_ID`, the `PIPELINE_*` and `STEP_*` codes) is reserved as an exact code by the `framework_codes` check below, not by its prefix."
    - "Module custom error codes **MUST NOT** conflict with framework error codes"

  # Collision detection algorithm
  collision_detection: |
    Algorithm: detect_error_code_collisions(framework_codes, module_codes_map)

    Steps:
      1. all_codes ← Copy of framework_codes
      2. For each (module_id, codes) ∈ module_codes_map:
         For each code ∈ codes:
           a. If code ∈ framework_codes → Throw error: Module can't use framework reserved codes
           b. If code ∈ all_codes → Throw error: Error code already registered by other module
           c. all_codes ← all_codes ∪ {code}
      3. Return all_codes (complete error code registry)
```

### 8.5 Error Response Format

```yaml
# Standard error response
error_response:
  code: "DB_PARAMS_INVALID_TABLE"
  message: "Invalid table name format"
  details:
    field: "table"
    value: "User-Info"
    expected: "Only lowercase letters and underscores allowed"
  trace_id: "4bf92f3577b34da6a3ce929d0e0e4736"
  timestamp: "2026-02-05T10:30:00Z"
  cause: null  # Or nested error object
  retryable: false
  user_fixable: true
  suggestion: "Table names must use only lowercase letters and underscores. Change 'User-Info' to 'user_info'."
  # ai_guidance: omitted (null) — sparse serialization
```

### 8.6 Retry Semantics

Implementations **MUST NOT** default retry failed module invocations. Retry behavior **MUST** be explicitly controlled by caller_id or middleware.

**Retryability Classification:**

| Error Code | Retryable | Description |
|--------|--------|------|
| `MODULE_TIMEOUT` | **Yes** | Timeout may be temporary |
| `GENERAL_INTERNAL_ERROR` | **Yes** | Internal error may be transient |
| `APPROVAL_TIMEOUT` | **Yes** | Approval handler may respond on retry |
| `CIRCUIT_BREAKER_OPEN` | **Yes** | The circuit closes again after its recovery window |
| `MODULE_EXECUTE_ERROR` | **Depends** | Depends on module's `annotations.idempotent` |
| `CONFIG_NOT_FOUND` | **No** | Configuration file missing, needs deployment fix |
| `CONFIG_INVALID` | **No** | Configuration content invalid, needs manual fix |
| `ACL_RULE_ERROR` | **No** | ACL rule definition error, needs config fix |
| `ACL_DENIED` | **No** | Permission insufficiency won't change with retry |
| `APPROVAL_DENIED` | **No** | Explicit denial, retry won't change decision |
| `APPROVAL_PENDING` | **No** | Async approval in progress, use polling instead |
| `POLICY_DENIED` | **No** | Policy denied the validated invocation |
| `POLICY_EVALUATION_ERROR` | **Yes** | Policy evaluation could not complete safely |
| `MODULE_NOT_FOUND` | **No** | Module non-existence won't change with retry |
| `MODULE_DISABLED` | **No** | Module explicitly disabled, needs re-enabling |
| `MODULE_LOAD_ERROR` | **No** | Load errors typically need code fixes |
| `EXECUTION_CANCELLED` | **Yes** | Cancellation may be temporary; retry with a fresh `CancelToken`, since the cancelled one stays cancelled |
| `RELOAD_FAILED` | **Yes** | Reload may succeed after transient issue resolves |
| `SCHEMA_VALIDATION_ERROR` | **No** | Input error won't change with retry |
| `SCHEMA_NOT_FOUND` | **No** | Schema reference missing, needs config fix |
| `SCHEMA_PARSE_ERROR` | **No** | Schema syntax error, needs manual fix |
| `SCHEMA_CIRCULAR_REF` | **No** | Circular reference in schema, needs manual fix |
| `SCHEMA_MAX_DEPTH_EXCEEDED` | **No** | Reference chain too deep, needs schema or config fix |
| `SCHEMA_UNION_NO_MATCH` | **No** | Input error won't change with retry |
| `SCHEMA_UNION_AMBIGUOUS` | **No** | Input error won't change with retry |
| `CALL_DEPTH_EXCEEDED` | **No** | Call chain structure issue, retry won't change |
| `CIRCULAR_CALL` | **No** | Call chain structure issue, retry won't change |
| `CALL_FREQUENCY_EXCEEDED` | **No** | Call chain structure issue, retry won't change |
| `CALL_BUDGET_EXCEEDED` | **No** | The shared call or cost limit has been reached |
| `GENERAL_INVALID_INPUT` | **No** | Invalid input, caller_id must fix before retry |
| `FUNC_MISSING_TYPE_HINT` | **No** | Code-level issue, needs developer fix |
| `FUNC_MISSING_RETURN_TYPE` | **No** | Code-level issue, needs developer fix |
| `BINDING_INVALID_TARGET` | **No** | Binding format error, needs config fix |
| `BINDING_MODULE_NOT_FOUND` | **No** | Binding target module missing, needs config fix |
| `BINDING_CALLABLE_NOT_FOUND` | **No** | Binding target callable missing, needs code fix |
| `BINDING_NOT_CALLABLE` | **No** | Binding target not callable, needs code fix |
| `BINDING_SCHEMA_INFERENCE_FAILED` | **No** | Schema could not be inferred for binding, needs code or binding fix |
| `BINDING_SCHEMA_MODE_CONFLICT` | **No** | Binding declares conflicting schema sources, needs config fix |
| `BINDING_STRICT_SCHEMA_INCOMPATIBLE` | **No** | Inferred schema not strict-compatible, needs code fix |
| `BINDING_FILE_INVALID` | **No** | Binding file parse error, needs config fix |
| `CIRCULAR_DEPENDENCY` | **No** | Module dependency cycle, needs architecture fix |
| `MIDDLEWARE_CHAIN_ERROR` | **No** | Middleware failed, needs code fix |
| `VERSION_INCOMPATIBLE` | **No** | Version mismatch, needs upgrade or config fix |
| `ERROR_CODE_COLLISION` | **No** | Error code conflict, needs code fix |
| `PIPELINE_CONFIGURATION_ERROR` | **No** | Pipeline configuration invalid, needs config fix |

Implementations **SHOULD** use this table as the default `retryable` value for each error subclass. Callers may override the default on a per-instance basis.

**Module timeouts and retries.** When `MODULE_TIMEOUT` is raised by a module *call*, implementations **MUST** set `retryable` from the module's `annotations.idempotent`: `true` only when the module declares that repeating the call produces no additional side effects, `false` otherwise. The table default still applies to timeouts raised without module context (for example a pipeline step budget). A non-idempotent call that timed out may already have applied side effects, so retrying it is not safe by default.

For `EXECUTION_CANCELLED`, `APPROVAL_TIMEOUT`, `CIRCUIT_BREAKER_OPEN` and `PIPELINE_CONFIGURATION_ERROR` the default is a **MUST**: an error of one of these codes constructed without an explicit `retryable` **MUST** carry the value in the table above — `true` for the first three, `false` for `PIPELINE_CONFIGURATION_ERROR` — and **MUST NOT** leave it unset (D-135). Retry middleware still never retries a cancelled call on its own: a cancellation does not reach the `on_error` chain.

> **Note:** `GENERAL_NOT_IMPLEMENTED` and `DEPENDENCY_NOT_FOUND` are defined in §8.2 and appear in the §8.7 hierarchy. Both are non-retryable by default.

Retry middleware (if implemented) **SHOULD**:
- Only retry errors marked as retryable
- Only auto-retry modules with `annotations.idempotent == true`
- Use exponential backoff strategy
- Set max retry count limit (**SHOULD** not exceed 5 times)

### 8.7 Error Hierarchy

All framework errors **MUST** extend from a single `ModuleError` base class using a flat hierarchy. Implementations use a flat hierarchy under `ModuleError` for simplicity.

```text
ModuleError (base error for all framework errors)
├── ConfigError                    # CONFIG_INVALID — Invalid configuration file
├── ConfigNotFoundError            # CONFIG_NOT_FOUND — Configuration file not found
├── ModuleNotFoundError            # MODULE_NOT_FOUND — Module doesn't exist
├── ModuleLoadError                # MODULE_LOAD_ERROR — Module load failed
├── ModuleExecuteError             # MODULE_EXECUTE_ERROR — Module execution error
├── ModuleTimeoutError             # MODULE_TIMEOUT — Module execution timeout
├── ModuleDisabledError            # MODULE_DISABLED — Module is disabled
├── ExecutionCancelledError        # EXECUTION_CANCELLED — Execution cancelled via CancelToken
├── ReloadFailedError              # RELOAD_FAILED — Module hot-reload failed
├── SchemaNotFoundError            # SCHEMA_NOT_FOUND — Schema doesn't exist
├── SchemaValidationError          # SCHEMA_VALIDATION_ERROR — Schema validation failed
├── SchemaParseError               # SCHEMA_PARSE_ERROR — Schema parse error
├── SchemaCircularRefError         # SCHEMA_CIRCULAR_REF — Schema circular reference
├── SchemaMaxDepthExceededError    # SCHEMA_MAX_DEPTH_EXCEEDED — $ref chain exceeded max_ref_depth
├── ACLDeniedError                 # ACL_DENIED — Permission denied
├── ACLRuleError                   # ACL_RULE_ERROR — ACL rule error
├── FuncMissingTypeHintError       # FUNC_MISSING_TYPE_HINT — Function parameter missing type annotation
├── FuncMissingReturnTypeError     # FUNC_MISSING_RETURN_TYPE — Function missing return type annotation
├── BindingInvalidTargetError      # BINDING_INVALID_TARGET — target format invalid
├── BindingModuleNotFoundError     # BINDING_MODULE_NOT_FOUND — Module path can't be imported
├── BindingCallableNotFoundError   # BINDING_CALLABLE_NOT_FOUND — Can't find target callable
├── BindingNotCallableError        # BINDING_NOT_CALLABLE — Target not callable
├── BindingSchemaInferenceFailedError   # BINDING_SCHEMA_INFERENCE_FAILED — Schema could not be inferred (alias: BindingSchemaMissingError)
├── BindingSchemaModeConflictError      # BINDING_SCHEMA_MODE_CONFLICT — Conflicting schema sources
├── BindingStrictSchemaIncompatibleError # BINDING_STRICT_SCHEMA_INCOMPATIBLE — Inferred schema not strict-compatible
├── BindingFileInvalidError        # BINDING_FILE_INVALID — Binding file parse error
├── CircularDependencyError        # CIRCULAR_DEPENDENCY — Circular dependency
├── DependencyNotFoundError        # DEPENDENCY_NOT_FOUND — Dependent module doesn't exist
├── CallDepthExceededError         # CALL_DEPTH_EXCEEDED — Call depth exceeded limit
├── CircularCallError              # CIRCULAR_CALL — Circular call
├── CallFrequencyExceededError     # CALL_FREQUENCY_EXCEEDED — Call frequency exceeded limit
├── MiddlewareChainError           # MIDDLEWARE_CHAIN_ERROR — Middleware chain execution failed
├── ApprovalError                  # Base class for approval errors (§7)
│   ├── ApprovalDeniedError        # APPROVAL_DENIED — Approval explicitly rejected
│   ├── ApprovalTimeoutError       # APPROVAL_TIMEOUT — Approval timed out
│   └── ApprovalPendingError       # APPROVAL_PENDING — Approval pending (Phase B)
├── InvalidInputError              # GENERAL_INVALID_INPUT — Invalid input
├── InternalError                  # GENERAL_INTERNAL_ERROR — Internal error
├── NotImplementedError            # GENERAL_NOT_IMPLEMENTED — Feature not implemented
├── VersionIncompatibleError       # VERSION_INCOMPATIBLE — SDK/config version incompatible
└── ErrorCodeCollisionError        # ERROR_CODE_COLLISION — Error code collision detected
```

Each error class carries a `code` attribute set to the corresponding error code string (e.g., `MODULE_NOT_FOUND`). Implementations **MUST** ensure all framework-thrown errors are instances of `ModuleError`. Module custom errors **SHOULD** also extend `ModuleError` directly.

### 8.8 Error Formatter Registry

apcore-mcp and apcore-a2a each independently implement an `ErrorMapper` that translates `ModuleError` into their protocol-specific format (MCP camelCase JSON, A2A JSON-RPC codes). The **Error Formatter Registry** provides a shared registration point so this translation contract is visible to the framework, without requiring apcore to know protocol details.

> **Scope:** apcore provides the interface and fallback only. Protocol-specific formatters are owned by each adapter package. Adoption is **SHOULD**-level for ecosystem adapters.

#### 8.8.1 `ErrorFormatter` Protocol

```text
protocol ErrorFormatter:
    format(error: ModuleError, context: Context) → dict
    # Returns a protocol-specific error representation.
    # MUST NOT raise — return best-effort dict on internal failure.
```

#### 8.8.2 Registration API

`ErrorFormatterRegistry` is a class exported from the `apcore` package:

```python
from apcore import ErrorFormatterRegistry
```

```text
ErrorFormatterRegistry.register(
    adapter_name: string,        # MUST — unique adapter id (e.g., "mcp", "a2a", "cli")
    formatter:    ErrorFormatter  # MUST — implements ErrorFormatter protocol
)
```

**Registration rules:**
1. `adapter_name` **MUST** be unique. Registering the same name twice **MUST** raise `ERROR_FORMATTER_DUPLICATE`.
2. Registration **SHOULD** happen at adapter initialization, before any module calls are processed.
3. The registry is global and shared across all Executor instances.

#### 8.8.3 Lookup Algorithm

```text
Algorithm: format_error(error, adapter_name, context)

Steps:
  1. formatter ← ErrorFormatterRegistry.get(adapter_name)
  2. If formatter is nil:
       → Serialize via error.to_dict() (§8.5 standard format)
  3. Return formatter.format(error, context)
```

The framework guarantees a result — callers **MUST NOT** handle exceptions from `format_error`.

#### 8.8.4 Ecosystem Adoption

Ecosystem adapters **SHOULD** register their formatter at initialization:

| Adapter | `adapter_name` | Responsibility |
|---------|---------------|----------------|
| apcore-mcp | `mcp` | snake_case → camelCase, ACL masking, AI guidance mapping |
| apcore-a2a | `a2a` | JSON-RPC code mapping (`-32601`/`-32602`/`-32603`), truncation |
| apcore-cli | `cli` | Terminal-friendly formatting, exit code derivation |

apcore itself does not ship these formatters. Each adapter package owns its implementation.

#### 8.8.5 New Error Code

| Error Code | Trigger |
|------------|---------|
| `ERROR_FORMATTER_DUPLICATE` | `register()` called twice for the same `adapter_name` |

---

## 9. Configuration Specification {#9-configuration-specification}

See the [Kit configuration specification](https://apcore-kit.apstack.org/spec/config/#9-configuration-specification).

### 9.1 Framework Configuration {#91-framework-configuration}

See the [Kit configuration specification](https://apcore-kit.apstack.org/spec/config/#91-framework-configuration).

#### 9.1.1 Default Values Summary {#911-default-values-summary}

See the [Kit configuration specification](https://apcore-kit.apstack.org/spec/config/#911-default-values-summary).

#### 9.1.2 Declarative Validation Limits (`validation.*`) {#912-declarative-validation-limits-validation}

See the [Kit configuration specification](https://apcore-kit.apstack.org/spec/config/#912-declarative-validation-limits-validation).

#### 9.1.3 A Declared Key MUST Reach Its Mechanism From a `Config` {#913-a-declared-key-must-reach-its-mechanism-from-a-config}

See the [Kit configuration specification](https://apcore-kit.apstack.org/spec/config/#913-a-declared-key-must-reach-its-mechanism-from-a-config).

### 9.2 Environment Variable Override {#92-environment-variable-override}

See the [Kit configuration specification](https://apcore-kit.apstack.org/spec/config/#92-environment-variable-override).

#### 9.2.1 Path-Typed Configuration Keys {#921-path-typed-configuration-keys}

See the [Kit configuration specification](https://apcore-kit.apstack.org/spec/config/#921-path-typed-configuration-keys).

#### 9.2.2 Path Resolution Base {#922-path-resolution-base}

See the [Kit configuration specification](https://apcore-kit.apstack.org/spec/config/#922-path-resolution-base).

#### 9.2.3 Pattern-Valued Values {#923-pattern-valued-values}

See the [Kit configuration specification](https://apcore-kit.apstack.org/spec/config/#923-pattern-valued-values).

#### 9.2.4 Deprecated Configuration Keys {#924-deprecated-configuration-keys}

See the [Kit configuration specification](https://apcore-kit.apstack.org/spec/config/#924-deprecated-configuration-keys).

##### 9.2.4.1 The ACL file's `audit:` block {#9241-the-acl-files-audit-block}

See the [Kit configuration specification](https://apcore-kit.apstack.org/spec/config/#9241-the-acl-files-audit-block).

### 9.3 Configuration Validation Algorithm {#93-configuration-validation-algorithm}

See the [Kit configuration specification](https://apcore-kit.apstack.org/spec/config/#93-configuration-validation-algorithm).

### 9.4 Config Bus Architecture {#94-config-bus-architecture}

See the [Kit configuration specification](https://apcore-kit.apstack.org/spec/config/#94-config-bus-architecture).

#### 9.4.1 Design Principles {#941-design-principles}

See the [Kit configuration specification](https://apcore-kit.apstack.org/spec/config/#941-design-principles).

#### 9.4.2 Terminology {#942-terminology}

See the [Kit configuration specification](https://apcore-kit.apstack.org/spec/config/#942-terminology).

### 9.5 Namespace Registration {#95-namespace-registration}

See the [Kit configuration specification](https://apcore-kit.apstack.org/spec/config/#95-namespace-registration).

#### 9.5.1 Registration API {#951-registration-api}

See the [Kit configuration specification](https://apcore-kit.apstack.org/spec/config/#951-registration-api).

#### 9.5.2 Cross-Language Registration Examples {#952-cross-language-registration-examples}

See the [Kit configuration specification](https://apcore-kit.apstack.org/spec/config/#952-cross-language-registration-examples).

#### 9.5.3 Registration Lifecycle {#953-registration-lifecycle}

See the [Kit configuration specification](https://apcore-kit.apstack.org/spec/config/#953-registration-lifecycle).

### 9.6 Unified Configuration File {#96-unified-configuration-file}

See the [Kit configuration specification](https://apcore-kit.apstack.org/spec/config/#96-unified-configuration-file).

#### 9.6.1 Mode Detection Algorithm {#961-mode-detection-algorithm}

See the [Kit configuration specification](https://apcore-kit.apstack.org/spec/config/#961-mode-detection-algorithm).

#### 9.6.2 Merge Priority (Namespace Mode) {#962-merge-priority-namespace-mode}

See the [Kit configuration specification](https://apcore-kit.apstack.org/spec/config/#962-merge-priority-namespace-mode).

#### 9.6.3 Config Bus Meta-Configuration {#963-config-bus-meta-configuration}

See the [Kit configuration specification](https://apcore-kit.apstack.org/spec/config/#963-config-bus-meta-configuration).

#### 9.6.4 File Format Examples {#964-file-format-examples}

See the [Kit configuration specification](https://apcore-kit.apstack.org/spec/config/#964-file-format-examples).

### 9.7 Mount Mechanism {#97-mount-mechanism}

See the [Kit configuration specification](https://apcore-kit.apstack.org/spec/config/#97-mount-mechanism).

#### 9.7.1 Mount API {#971-mount-api}

See the [Kit configuration specification](https://apcore-kit.apstack.org/spec/config/#971-mount-api).

#### 9.7.2 Cross-Language Mount Examples {#972-cross-language-mount-examples}

See the [Kit configuration specification](https://apcore-kit.apstack.org/spec/config/#972-cross-language-mount-examples).

#### 9.7.3 Mount vs Unified File Decision Guide {#973-mount-vs-unified-file-decision-guide}

See the [Kit configuration specification](https://apcore-kit.apstack.org/spec/config/#973-mount-vs-unified-file-decision-guide).

### 9.8 Environment Variable Override (Namespace Mode) {#98-environment-variable-override-namespace-mode}

See the [Kit configuration specification](https://apcore-kit.apstack.org/spec/config/#98-environment-variable-override-namespace-mode).

#### 9.8.1 Per-Namespace Env Prefix {#981-per-namespace-env-prefix}

See the [Kit configuration specification](https://apcore-kit.apstack.org/spec/config/#981-per-namespace-env-prefix).

#### 9.8.2 Env Prefix Conflict Prevention {#982-env-prefix-conflict-prevention}

See the [Kit configuration specification](https://apcore-kit.apstack.org/spec/config/#982-env-prefix-conflict-prevention).

#### 9.8.3 Env Override Application Algorithm {#983-env-override-application-algorithm}

See the [Kit configuration specification](https://apcore-kit.apstack.org/spec/config/#983-env-override-application-algorithm).

### 9.9 Namespace-Aware Access API {#99-namespace-aware-access-api}

See the [Kit configuration specification](https://apcore-kit.apstack.org/spec/config/#99-namespace-aware-access-api).

#### 9.9.1 Unified Access {#991-unified-access}

See the [Kit configuration specification](https://apcore-kit.apstack.org/spec/config/#991-unified-access).

#### 9.9.2 Namespace Accessor {#992-namespace-accessor}

See the [Kit configuration specification](https://apcore-kit.apstack.org/spec/config/#992-namespace-accessor).

#### 9.9.3 Typed Access {#993-typed-access}

See the [Kit configuration specification](https://apcore-kit.apstack.org/spec/config/#993-typed-access).

#### 9.9.4 Registered Namespace Introspection {#994-registered-namespace-introspection}

See the [Kit configuration specification](https://apcore-kit.apstack.org/spec/config/#994-registered-namespace-introspection).

#### 9.9.5 Reserved Namespace Query {#995-reserved-namespace-query}

See the [Kit configuration specification](https://apcore-kit.apstack.org/spec/config/#995-reserved-namespace-query).

### 9.10 Validation Algorithm (Namespace-Aware A12-NS) {#910-validation-algorithm-namespace-aware-a12-ns}

See the [Kit configuration specification](https://apcore-kit.apstack.org/spec/config/#910-validation-algorithm-namespace-aware-a12-ns).

### 9.11 Hot-Reload (Namespace Mode) {#911-hot-reload-namespace-mode}

See the [Kit configuration specification](https://apcore-kit.apstack.org/spec/config/#911-hot-reload-namespace-mode).

### 9.12 Cross-Language Implementation Requirements {#912-cross-language-implementation-requirements}

See the [Kit configuration specification](https://apcore-kit.apstack.org/spec/config/#912-cross-language-implementation-requirements).

#### 9.12.1 Required API Surface {#9121-required-api-surface}

See the [Kit configuration specification](https://apcore-kit.apstack.org/spec/config/#9121-required-api-surface).

#### 9.12.2 Language-Idiomatic Naming {#9122-language-idiomatic-naming}

See the [Kit configuration specification](https://apcore-kit.apstack.org/spec/config/#9122-language-idiomatic-naming).

#### 9.12.3 Thread Safety {#9123-thread-safety}

See the [Kit configuration specification](https://apcore-kit.apstack.org/spec/config/#9123-thread-safety).

#### 9.12.4 Error Types {#9124-error-types}

See the [Kit configuration specification](https://apcore-kit.apstack.org/spec/config/#9124-error-types).

### 9.13 Ecosystem Integration Patterns {#913-ecosystem-integration-patterns}

See the [Kit configuration specification](https://apcore-kit.apstack.org/spec/config/#913-ecosystem-integration-patterns).

#### 9.13.1 apcore Ecosystem Packages {#9131-apcore-ecosystem-packages}

See the [Kit configuration specification](https://apcore-kit.apstack.org/spec/config/#9131-apcore-ecosystem-packages).

#### 9.13.2 Third-Party Package Integration {#9132-third-party-package-integration}

See the [Kit configuration specification](https://apcore-kit.apstack.org/spec/config/#9132-third-party-package-integration).

#### 9.13.3 Framework Integration Auto-Registration {#9133-framework-integration-auto-registration}

See the [Kit configuration specification](https://apcore-kit.apstack.org/spec/config/#9133-framework-integration-auto-registration).

### 9.14 Config Discovery (Optional) {#914-config-discovery-optional}

See the [Kit configuration specification](https://apcore-kit.apstack.org/spec/config/#914-config-discovery-optional).

### 9.15 apcore Built-in Namespace Registrations {#915-apcore-built-in-namespace-registrations}

See the [Kit configuration specification](https://apcore-kit.apstack.org/spec/config/#915-apcore-built-in-namespace-registrations).

#### 9.15.1 Bootstrap Order {#9151-bootstrap-order}

See the [Kit configuration specification](https://apcore-kit.apstack.org/spec/config/#9151-bootstrap-order).

#### 9.15.2 `observability` Namespace {#9152-observability-namespace}

See the [Kit configuration specification](https://apcore-kit.apstack.org/spec/config/#9152-observability-namespace).

#### 9.15.3 `sys_modules` Namespace {#9153-sys_modules-namespace}

See the [Kit configuration specification](https://apcore-kit.apstack.org/spec/config/#9153-sys_modules-namespace).

#### 9.15.4 `obs` Namespace {#9154-obs-namespace}

See the [Kit configuration specification](https://apcore-kit.apstack.org/spec/config/#9154-obs-namespace).

### 9.16 Event Type Naming Convention and Canonical Definitions {#916-event-type-naming-convention-and-canonical-definitions}

See the [Kit event system specification](https://apcore-kit.apstack.org/spec/events/#916-event-type-naming-convention-and-canonical-definitions).

#### 9.16.1 Naming Convention {#9161-naming-convention}

See the [Kit event system specification](https://apcore-kit.apstack.org/spec/events/#9161-naming-convention).

#### 9.16.2 Canonical Core Event Types {#9162-canonical-core-event-types}

See the [Kit event system specification](https://apcore-kit.apstack.org/spec/events/#9162-canonical-core-event-types).

#### 9.16.3 Event Pattern Matching {#9163-event-pattern-matching}

See the [Kit event system specification](https://apcore-kit.apstack.org/spec/events/#9163-event-pattern-matching).

---

## 10. Observability Specification

!!! info "0.35 Transition — Observability & `perception/`"
    W3C `trace_id` propagation (§10.5) and `x-sensitive` redaction (§10.6) remain in
    **Core**, alongside opt-in pure-memory `perception/` (`ErrorHistory`,
    `UsageCollector`, `ThresholdAlertMiddleware`). `MetricsCollector`, Prometheus
    export, `ContextLogger`, and `UsageExporter` moved to **`apcore-kit/ops`**. Bundled
    OTLP/tracing, sampling and span naming are retired in favor of host OpenTelemetry
    SDKs or `AuditSink`. The normative contract for the moved surfaces is the
    [Kit Observability Specification](https://apcore-kit.apstack.org/spec/observability/).
    See [0.35 Core Contracts §3 & §6](./0.35-core-contracts.md) and the
    [0.35 Migration Ledger](./0.35-migration-ledger.md).

### 10.1 Tracing

Hosts own tracing instrumentation and export. Core retains W3C trace propagation
(§10.5), observers, and the audit contract. See the
[Kit Observability Specification](https://apcore-kit.apstack.org/spec/observability/#1-tracing).

#### 10.1.1 Tracing from Configuration (`observability.tracing.*`)

The bundled tracing middleware and its configuration are retired. Configure the host
tracing SDK directly and propagate W3C headers through Core. See the
[Kit Observability Specification](https://apcore-kit.apstack.org/spec/observability/#1-tracing).

### 10.2 Logging

Kit `ops` owns structured logging (`ContextLogger`, `ObsLoggingMiddleware`), including
the rule that logging emits captured redacted values rather than raw inputs/outputs.
See the [Kit Observability Specification](https://apcore-kit.apstack.org/spec/observability/#2-structured-logging).

### 10.3 Metrics

Kit `ops` owns `MetricsCollector`, `MetricsMiddleware`, and the Prometheus text
renderer. See the [Kit Observability Specification](https://apcore-kit.apstack.org/spec/observability/#3-metrics).

### 10.4 Usage Tracking

Core `perception/UsageCollector` records pure-memory usage snapshots; Kit `ops` consumes
them for `system.usage.*` and host-selected exporters. See the
[Kit Observability Specification](https://apcore-kit.apstack.org/spec/observability/#4-usage-collection-and-export) and the
[Kit System Module Specification](https://apcore-kit.apstack.org/spec/system-modules/#usage-module-output-contract).

### 10.5 Trace ID Format

trace_id **MUST** be a 32-character lowercase hexadecimal string, aligned with the W3C Trace Context `trace-id` field for direct interoperability with distributed tracing backends (Jaeger, Tempo, Honeycomb, Datadog, OTLP) and OpenTelemetry SDKs.

```yaml
trace_id_spec:
  format: "32-char lowercase hex"      # MUST
  pattern: "^[0-9a-f]{32}$"
  example: "4bf92f3577b34da6a3ce929d0e0e4736"

  distributed:
    w3c_trace_context: "REQUIRED"
    traceparent_header: "traceparent: 00-{trace_id}-{span_id}-{flags}"

  generation:
    - "Top-level calls MUST generate a random 128-bit trace_id when no valid trace_parent is supplied"
    - "Child calls MUST inherit the parent call's trace_id unchanged"
    - "All-zero (00000000000000000000000000000000) is invalid under W3C Trace Context. APCore also reserves all-f (ffffffffffffffffffffffffffffffff). Implementations MUST reject both values as APCore trace IDs."

  external_trace_parent_handling:
    # Applies only when Context.create receives an explicit trace_parent argument.
    - "Input matching ^[0-9a-f]{32}$ and unequal to either reserved value above MUST be accepted as-is"
    - "All other inputs MUST cause the SDK to generate a fresh trace_id and SHOULD log a warning at WARN level"
    - "Implementations MUST NOT raise or reject the inbound request on invalid trace_parent — execution MUST continue with a regenerated trace_id"
    - "Implementations MUST NOT perform dashed-UUID stripping, case folding, or similar normalization at Context.create — such normalization, if needed, is the responsibility of the TraceParent header parser or the user's ContextFactory"
```

> Note: The field layout follows [W3C Trace Context](https://www.w3.org/TR/trace-context/#trace-id), with the additional APCore all-f reservation. Implementations SHOULD treat the trace ID format as a versioned contract.

### 10.6 Sensitive Data Redaction

Implementations **MUST** redact fields marked as `x-sensitive` in logs and trace outputs.

A field is marked when its schema carries `x-sensitive: true`, or when any branch of an `anyOf`, `oneOf` or `allOf` in its schema does — which is where an optional field (`Secret | None`) puts the marker. Properties declared inside a combinator branch are fields of the object like those declared directly, and a value described by several branches is redacted when any of them marks it sensitive. The walk does not decide which branch the value matched (D-152).


Local `$ref` pointers, plain-name anchors supported by the effective draft, and
in-document resource `$id` scopes participate in this walk. Index only actual
schema positions for the declared or inherited draft; an unknown keyword or
literal `default`/`const`/`examples` value must not introduce a resource or shadow
an anchor. Cyclic references terminate without schema expansion or network/file
retrieval. The object root is a container, preserving the public object-return
contract; a marker describing a nested field can replace that entire field.
Modern positional arrays and declared legacy tuples apply sensitivity only at
the positions their item schemas describe, including their respective tails.

```text
Algorithm: redact_sensitive(data, schema)

Input:
  data   — Data object to redact
  schema — Corresponding JSON Schema (contains x-sensitive marking)

Output:
  redacted_data — Redacted object copy

Steps:
  1. redacted ← deep_copy(data)
  2. redact_fields(redacted, schema)
  3. Return redacted

redact_fields(object, schema):
  For each view in schema_views(schema):
    For each (name, field_schema) in view.properties:
      If name exists in object:
        object[name] ← redact_value(object[name], field_schema)

redact_value(value, schema):
  If value is null: return null
  views ← schema_views(schema)
  If any view carries x-sensitive: true: return "***REDACTED***"
  If value is an object: redact_fields(value, schema)
  If value is an array:
    For each view in views and each element index:
      item_schema ← item_schema_at(view, index)
      If item_schema exists:
        value[index] ← redact_value(value[index], item_schema)
  Return value

schema_views(schema):
  Follow local $ref targets and all anyOf/oneOf/allOf branches.
  Carry each schema's resource base and declared/inherited dialect.
  Visit each schema node at most once for the current data node.
  Reset that visited set for every child data node, so recursive data
  receives redaction independently. Never retrieve an external resource.

item_schema_at(schema, index):
  Draft 2020-12: prefixItems[index] within the prefix; dictionary items
  beyond the prefix. Draft-07/2019-09: tuple items[index] within the tuple;
  dictionary additionalItems beyond the tuple. Dictionary items without
  positional schemas applies to every element. Ignore keywords outside
  the effective dialect and opaque default/const/examples data.

Complexity: O(s + n*g), where s is indexed schema size, n is data size,
and g bounds the schema views visited per data node

```

#### 10.6.1 Configured Redaction Rules (`obs.redaction.*`)

§10.6 covers redaction driven by the **schema** (`x-sensitive`). This section covers
redaction driven by **configuration** (D-53). The configuration keys and their matching
semantics are specified in the
[Kit Configuration Specification](https://apcore-kit.apstack.org/spec/config/#1061-configured-redaction-rules-obsredaction).

Redaction is applied as the **union** of three independent rules: (a) `x-sensitive` schema
annotations (§10.6), (b) `obs.redaction.sensitive_keys` matched against field **names**,
and (c) `obs.redaction.regex_patterns` matched against field **values**. A field redacted
by any one of them is redacted.

##### `sensitive_keys` — a hybrid, deliberately

Each entry is interpreted per-entry, by its own spelling:

| Entry contains | Interpreted as | Matched against |
|---|---|---|
| `*` or `?` | a **glob-dialect pattern**, A25 (§9.2.3) | the whole field name |
| neither | a **substring** | the normalized field name |

1. Both branches are **case-insensitive**, and the fold **MUST** be applied to the pattern
   and to the field name **alike**. Rationale: folding only the field name is a silent
   bypass — a capitalised entry such as `"*Token*"` is valid and simply matches nothing, so
   the field is logged in plaintext with no warning.
2. The glob branch is **anchored**: the pattern must match the *entire* field name. `key`
   is a substring entry and matches `api_key`; `*key*` is a pattern entry and matches it
   too; `key*` matches neither `api_key` nor `keyring`'s sibling `api_keyring`. This is
   what makes the two branches usefully different rather than redundant.
3. The substring branch normalizes both sides before comparing: lower-case, and `-` and
   whitespace mapped to `_`, so `"X-API-Key"` matches the entry `api_key`. Implementations
   **SHOULD** additionally collapse separators so a camelCase field (`AccessKey`) matches a
   snake_case entry (`access_key`).
4. `[`, `]`, `{`, `}` and `\` are **literals** in the glob branch, per §9.2.3 requirement 4.
   Passing them through to a host regular-expression engine unescaped **MUST NOT** happen.
   Rationale: in `RegExp` syntax `[!p]` means "`!` or `p`" while in a glob dialect it means
   "not `p`", so passing it through would redact the field the operator excluded and leak the
   ones they meant to catch. Under this section `[!p]assword` contains no `*` or `?`, so it is
   a substring entry and matches a field literally named that — inert rather than inverted,
   which is the correct outcome for a construct this dialect does not have.
5. An **empty** entry **MUST** be ignored. It is not a substring that matches every field.

##### `regex_patterns`

1. Each entry is a regular expression in the **regex dialect** of §9.2.3, matched by
   **unanchored search**, **case-insensitively**, against a field's value. A value that
   matches is replaced by `replacement`.
2. The value rule applies to **string values only**. A number, boolean, `null`, object or
   array **MUST NOT** be tested against `regex_patterns`, and **MUST NOT** be converted to
   a string in order to test it. Containers are descended into instead, so a string
   *inside* an object or array is still reached by this rule at its own position.

   Rationale: the conversion to a string cannot be specified portably — for the single value
   `{"a": 1}` host languages render `{'a': 1}`, `[object Object]` and `{"a":1}`, and for
   `true` they render `True` and `true`. A rule defined over a per-language rendering is one
   rule per language, which §9.2.3 exists to prevent.
3. Entries **SHOULD** stay inside §9.2.3 requirement 6c's portable subset — no lookaround,
   no backreferences, no inline flag groups.
4. **A pattern the engine cannot compile MUST NOT be dropped in silence** (§9.2.3
   requirement 6d). It **MUST** produce a diagnostic naming the pattern and the engine's
   error, and `validate_config()` **MUST** report it. Rationale: a `regex_patterns` entry
   that fails to compile is indistinguishable, from the outside, from one that compiles and
   matches nothing — and the observable difference is credentials in plaintext in a log.
5. Compilation **SHOULD** happen once, when the configuration is read, so the diagnostic
   fires at load rather than per log record. Where an implementation suppresses a repeated
   diagnostic, the suppression **MUST NOT** outlive the configuration it was raised for.
   Rationale: a process-wide "already reported" set silences the *second* configuration that
   loads the same broken pattern — the reload case and the multi-tenant case, exactly the two
   where an operator most needs to be told.
6. The scan limit `obs.redaction.max_regex_scan_length` defaults to 65536
   UTF-8 bytes per string value and accepts nonnegative safe integers.
   If at least one value regex is active and the encoded string exceeds
   the limit, SDKs **MUST** replace the entire value before any regex scan.

##### Protected fields

Five correlation fields are **never** redacted, whatever an operator's patterns say:

```text
trace_id   span_id   caller_id   module_id   target_id
```

Implementations **MUST** exempt them from rules (b) and (c) alike, at every nesting depth.
Rationale: a `sensitive_keys` entry as ordinary as `*id*` would otherwise erase exactly the
identifiers that make the record correlatable, and a log that cannot be correlated cannot be
used to investigate the incident the redaction was configured for. The exemption covers the
protected field's **own value** only: a container reached *through* a protected key is still
descended into, and sensitive fields inside it are still redacted.

##### Where the rules apply

1. The union of §10.6's `x-sensitive` rule and this section's two configured rules **MUST**
   be applied at **both** of the surfaces §10.6 names, using the **same** rules at each:

   a. **log emission** — the structured logger's record, including the `extra` object; and

   b. **the executor's input/output capture point** — whatever fills the context's
      `redacted_inputs` and `redacted_output`, at execution pipeline steps 3, 7 and 9.

2. An implementation **MUST NOT** honour the configured `sensitive_keys` / `regex_patterns`
   / `replacement` at one of those surfaces and only the *default* `sensitive_keys` list at
   the other. Rationale: the same field, in the same execution, would be a secret in the log
   line and plaintext in the captured input. The capture point fills what the audit trail
   carries — governance events, error histories, and any middleware reading
   `context.redacted_inputs` — so a rule honoured only at log emission redacts the log line an
   operator is watching and stores the secret in the record they are not.

3. Where the capture point cannot reach a configuration — a directly constructed executor
   with none supplied — the default `obs.redaction.sensitive_keys` list (declared in
   `https://github.com/apstack/apcore-kit/blob/main/schemas/apcore-config.schema.json`) applies, exactly as at log emission. "No
   configuration" means *the defaults*, never *no redaction*.

4. §10.6's `redact_sensitive(data, schema)` states the schema-driven rule only. An
   implementation of the capture point therefore also needs the configured (or default)
   rules as an input; a two-argument signature that cannot receive them does not satisfy
   requirement 1.

5. **Built-in logging middleware logs the captured values (D-131).** A logging middleware
   shipped by an implementation **MUST** log `context.redacted_inputs` and
   `context.redacted_output` — never the raw `inputs` or `output` it is handed — so that the
   `x-sensitive` rule and the configured rules both apply to what it writes. A field marked
   `x-sensitive` **MUST NOT** appear in its output unredacted, whether or not a redaction
   configuration was supplied.

### 10.7 Sampling Strategy

Sampling is a host tracing policy. Core propagates the W3C trace flags received with
the request. See the [Kit Observability Specification](https://apcore-kit.apstack.org/spec/observability/#1-tracing).

### 10.8 Span Naming Convention

Span naming is a host instrumentation policy. Core observers and the
[audit contract](./0.35-core-contracts.md) supply protocol-level invocation data. See
the [Kit Observability Specification](https://apcore-kit.apstack.org/spec/observability/#6-retired-surfaces).

---

## 11. Extension Mechanism

### 11.1 Middleware/Interceptors

```yaml
middleware:
  order: "Onion model (first in, last out)"

  hooks:
    - name: "before"
      params: [module_id, inputs, context]
      can_modify: [inputs, context]
      can_abort: true

    - name: "after"
      params: [module_id, inputs, output, context]
      can_modify: [output]

    - name: "on_error"
      params: [module_id, inputs, error, context]
      can_retry: true
```

### 11.2 Middleware Registration and Priority

Middleware instances are registered in code, on the client or on the Executor. No Core
configuration key registers a middleware instance directly. Kit's config layer may
compile declarative `middleware` / `pipeline` entries through a registered factory
registry, but the resulting instances are still supplied to Core explicitly. The former
tracing middleware configuration is retired (§10.1.1).

```yaml
middleware_registration:
  # Registration (code only)
  methods:
    add: "use(middleware)"                    # client or Executor
    add_callback: "use_before(fn) / use_after(fn)"   # single-phase adapters, priority 100
    remove: "remove(middleware)"              # removes exactly the registered instance

  # Priority is a property of the middleware, not an argument of use()
  priority:
    range: "0-1000"
    higher_first: true           # Higher number executes first in the before phase
    default: 100
    ties: "Equal priorities keep registration order"
    out_of_range: "Rejected at construction or registration"

  # Execution order example
  execution_order:
    request: "[1000] → [900] → [800] → [100] → Module"
    response: "Module → [100] → [800] → [900] → [1000]"
```

Each SDK's method names and the duplicate-registration rules are in
[middleware-system.md § Registration and Removal](../features/middleware-system.md#registration-and-removal).

### 11.3 Custom Extension Points {#113-custom-extension-points}

The extension manager is retired. Assemble applications using typed Core interfaces such as the authorizer, approval handler, audit sink, and loader. See [Core Contracts](./0.35-core-contracts.md).

### 11.4 Framework Built-in Middleware

Kit `runtime` owns circuit breaker, retry, and logging middleware, plus the
dependency-free factory callbacks registered into the config layer. Retry follows the
settled Core audit outcome and requires a retryable result confirmed as `not_executed`.
See the [Kit Runtime Specification](https://apcore-kit.apstack.org/spec/runtime/#8-resilience-and-logging-middleware).

### 11.5 Middleware Execution State Machine

Middleware chain execution **MUST** follow this state machine:

```text
                                     Error branch
  ┌──────┐    ┌────────┐    ┌─────────┐    ┌──────┐    ┌──────┐
  │ init │───▶│ before │───▶│ execute │───▶│ after│───▶│ done │
  └──────┘    └───┬────┘    └────┬────┘    └──┬───┘    └──────┘
                  │              │             │
                  │ abort        │ error       │ error
                  ▼              ▼             ▼
              ┌──────┐    ┌──────────┐    ┌──────┐
              │ done │    │ on_error │───▶│ done │
              └──────┘    └──────────┘    └──────┘

State descriptions:
  init     — Initialize middleware chain, prepare execution context
  before   — Execute all middleware before() in order
  execute  — Execute module's execute() method
  after    — Execute all middleware after() in reverse order
  on_error — Execute all middleware on_error() in reverse order
  done     — Execution complete, return result or error

Rules:
  - before phase: If middleware returns non-None → Use as replacement input
  - before phase: If middleware throws exception → Skip subsequent before and execute, enter on_error
  - after phase: If middleware returns non-None → Use as replacement output
  - on_error phase: If middleware returns non-None → Use as fallback result, stop error propagation
```

### 11.6 Extension Point Interface Formalization {#116-extension-point-interface-formalization}

The extension point interface is retired. Install an implementation of the typed interface required by the Core or Kit feature.

### 11.7 Extension Loading Order {#117-extension-loading-order}

Extension loading order is retired. The host composes and installs its dependencies explicitly.

### 11.8 Edge Case Handling {#118-edge-case-handling}

**Superseded under Governed Assembly.** Legacy `on_error` recovery and
post-execution output replacement are not normative for governed execution. Core's
[0.35 Core Contracts §2.5.C](https://apcore.apstack.org/spec/0.35-core-contracts/#25-merged-approval-gate-single-use-credentials-and-mutation-integrity) and
[§3.3](https://apcore.apstack.org/spec/0.35-core-contracts/#33-post-dispatch-audit-failure-and-unified-execution-state-contract) require audit
finalization before observer hooks, observer-only post-approval middleware, and
pre-observer audit settlement. The legacy behaviors below apply only inside the
prerelease Legacy Compatibility Assembly Mode and retire with it.

#### 11.8.1 on_error Cascade {#1181-on_error-cascade}

Legacy-only. Under Governed Assembly, a failed governed attempt is settled by the
governed pipeline; `on_error` recovery past a governance gate **MUST NOT** replace the
audited outcome. See Core Contracts §2.5.C.

#### 11.8.2 before() Edges {#1182-before-edges}

Legacy-only. Input replacement by `before()` remains an onion-middleware behavior, but
it **MUST NOT** run past a governance gate or alter the frozen `InvocationSnapshot`.
See Core Contracts §2.5.C and §3.3.

#### 11.8.3 after() Edges {#1183-after-edges}

Legacy-only. Post-approval middleware is observer-only: it may observe the settled
result but **MUST NOT** replace it after governance. Output validation and audit
finalization precede any observer. See Core Contracts §3.3.

#### 11.8.4 Timeout Related {#1184-timeout-related}

Timeout semantics remain as specified in §12.7.5; the legacy `on_error` recovery rules
around them are confined to Legacy Compatibility Assembly Mode.

## 12. SDK Implementation Guide

### 12.1 Required Core Components

| Component | Responsibility | Phase |
|------|------|------|
| `IDConverter` | Canonical ID ↔ Local ID conversion (class or utility function) | Phase 1 |
| `SchemaLoader` | Load file-backed schemas (Configuration Profile) | Phase 1 |
| `Registry` | In-memory registration and lookup (Core Profile), external module discovery (Discovery Profile) | Phase 1 |
| `Executor` | Module invocation, Schema validation | Phase 1 |
| `ACLChecker` | Permission checking | Phase 2 |
| `MiddlewareManager` | Middleware management | Phase 2 |
| `TracingProvider` | Trace context | Phase 2 |
| `MetricsCollector` | Metrics collection | Phase 2 |

### 12.2 Core Component Interface Contracts

The following interface definitions use language-agnostic pseudocode. An SDK **MUST** provide equivalent implementations for the requirements of each profile it declares (§1.8).

```text
Interface: IDConverter
  /**
   * Convert language-native ID to Canonical ID
   * @param local_id  — Native format ID (e.g., "executor::validator::db_params")
   * @param language  — Source language identifier (python|rust|go|java|typescript)
   * @return canonical_id — Dot-separated snake_case format
   * @throws INVALID_ID — If local_id doesn't conform to language naming convention
   */
  to_canonical(local_id: String, language: String) → String

  /**
   * Convert Canonical ID to language-native ID
   * @param canonical_id — Dot-separated snake_case format
   * @param language     — Target language identifier
   * @return local_id    — Language-native format
   */
  from_canonical(canonical_id: String, language: String) → String

  /**
   * Implementation Note: SDKs MAY implement IDConverter as a standalone
   * utility function (e.g., normalize_to_canonical_id()) rather than a
   * class, provided the same conversion semantics are satisfied.
   */

Interface: SchemaLoader
  /**
   * Load specified module's Schema definition
   * @param module_id — Canonical ID
   * @return schema   — Parsed Schema object (contains input_schema, output_schema, description)
   * @throws SCHEMA_NOT_FOUND — If Schema file doesn't exist
   * @throws SCHEMA_INVALID   — If Schema format is invalid
   */
  load(module_id: String) → Schema

  /**
   * Validate Schema itself for validity
   * @param schema — Schema object to validate
   * @return errors — Error list, empty list means valid
   */
  validate(schema: Schema) → List<ValidationError>

Interface: Registry
  /**
   * Register a module under a canonical ID.
   *
   * `version` and `metadata` are OPTIONAL parameters an implementation MAY
   * accept; §5.4 governs multi-version coexistence, and resolving BY version
   * remains optional. Accepting the parameters and resolving by version are
   * separate capabilities — see features/registry-system.md
   * § "Multi-version registration".
   *
   * When `metadata` is accepted, a `dependencies` entry — a list of
   * {module_id, version?, optional?} objects — MUST reach the registered
   * module's descriptor as a PARSED field, so that
   * `get_definition(module_id).dependencies` returns what the caller declared
   * in the SDK's dependency type rather than as raw input.
   *
   * Rationale: dependencies are structural data the framework itself consumes
   * for load and reload ordering, not extension metadata. Carrying them only
   * inside the descriptor's `metadata` map — arbitrary extension data — pushes
   * the {module_id, version?, optional?} parse onto every consumer and lets the
   * two views drift apart; dropping them from the descriptor degrades a
   * dependency-ordered reload to its sort's seed order.
   *
   * The ordered side effects, the in-flight reservation and the visibility
   * rule are specified in features/registry-system.md
   * § "Contract: Registry.register".
   *
   * @param module_id — Canonical ID
   * @param module    — Module instance
   * @param version   — Optional declared version (§5.4)
   * @param metadata  — Optional metadata map; `dependencies` MUST survive
   * @throws INVALID_ID          — If module_id fails validation
   * @throws DUPLICATE_MODULE_ID — If module_id is already registered
   */
  register(module_id: String, module: Module, version: String?, metadata: Map?) → void

  /**
   * Scan extension directory, discover and register all modules
   * @param config — Framework configuration
   * @throws EXTENSION_ROOT_NOT_FOUND — If extension root directory doesn't exist
   */
  discover(config: Config) → void

  /**
   * Get specified module
   * @param module_id — Canonical ID
   * @return module   — Module instance
   * @throws MODULE_NOT_FOUND — If module not registered
   */
  get(module_id: String) → Module

  /**
   * List all registered module IDs
   * @return ids — Canonical ID list
   */
  list() → List<String>

  /**
   * Get a human-readable module description (for AI/LLM use).
   *
   * Returns a rendered description STRING, not a structured object: the
   * machine-readable accessor is `get_definition`, which returns the
   * ModuleDescriptor (D-77).
   *
   * A module MAY supply its own `describe()` (§5.6), whose declared return is
   * an introspection MAPPING. An implementation MUST return that override only
   * when it is itself a string, and MUST otherwise fall through to the
   * generated envelope — it MUST NOT stringify the mapping, and MUST NOT
   * return the mapping through an interface declared as returning a string.
   * See features/registry-system.md "Contract: Registry.describe".
   *
   * @param module_id — Canonical ID
   * @return description — Human-readable description string
   * @throws MODULE_NOT_FOUND — No module registered under module_id
   */
  describe(module_id: String) → String

Interface: Executor
  /**
   * Call a module through the execution pipeline.
   *
   * Note: Python exposes this as `call()` (sync) and `call_async()`
   * (async); TypeScript and Rust expose a single asynchronous `call()`.
   * The separate `execute(module_id, method, ...)`
   * signature is folded into `call()` — the executor always runs the
   * module's `execute()` method through the full pipeline.
   *
   * `context` MUST be bound to at most one Executor. When `context.executor`
   * is non-null and refers to a DIFFERENT Executor instance, the call MUST
   * raise `CONTEXT_BINDING_ERROR`. Rationale: a single legal outcome keeps
   * the behaviour assertable by a conformance case.
   *
   * @param module_id — Canonical ID
   * @param inputs    — Input parameters (conform to input_schema)
   * @param context   — Execution context, bound to at most one Executor
   * @return output   — Output result (conform to output_schema)
   * @throws INPUT_VALIDATION_FAILED  — Input validation failed
   * @throws OUTPUT_VALIDATION_FAILED — Output validation failed
   * @throws ACL_DENIED               — Permission denied
   * @throws MODULE_EXECUTION_ERROR   — Module execution exception
   */
  call(module_id: String, inputs: Map, context: Context) → Map

  /**
   * [SHOULD] Non-destructive preflight check over the strategy's pure steps.
   * The standard execution checks are Steps 1–4 and 7. The result also
   * reports the effective approval requirement and any permitted module-level
   * preflight and preview. See §12.8 for the language-specific guide.
   *
   * Runs: context creation (Step 1), call chain guard (Step 2), module
   * lookup (Step 3), ACL enforcement (Step 4), input schema validation
   * (Step 7), and — only when the ACL permitted the call — module.preflight()
   * and module.preview() for advisory warnings and predicted changes
   * (§12.8.5.1).
   *
   * MUST NOT: invoke the module's execute(), run middleware, invoke the
   * ApprovalHandler, or modify external state. The module's own preflight()
   * and preview() are the only module code it runs (§12.8.5.1).
   *
   * All check failures are collected into the result rather than thrown,
   * so the caller_id can see every problem in a single round-trip.
   *
   * @param module_id — Canonical ID
   * @param inputs    — Input parameters to validate
   * @param context   — Optional execution context (for call-chain checks)
   * @return result   — PreflightResult with per-check status
   */
  validate(module_id: String, inputs: Map, context: Context?) → PreflightResult

/**
 * Result of Executor.validate() preflight check.
 *
 * PreflightResult SHOULD be duck-type compatible with ValidationResult
 * (i.e., it has `valid: Boolean` and `errors: List`), so that consumers
 * written against ValidationResult can read it unchanged.
 */
Type: PreflightCheckResult
  check: String              // "executor_binding" | "module_id" | "module_preflight" | "module_preview",
                             // or the check a pure pipeline step reports under: context_creation → "context",
                             // call_chain_guard → "call_chain", module_lookup → "module_lookup",
                             // acl_check → "acl", approval_gate → "approval", input_validation → "schema";
                             // any other pure step (output_validation, return_result, a custom step)
                             // reports under its own step name
  passed: Boolean
  error: Map?                // Error details when passed=false; null when passed=true
  warnings: List<String>     // Non-fatal advisory messages (default: empty list)

Type: Change
  action: String             // Free-form verb describing the kind of change (e.g. "write", "delete", "send", "charge")
  target: String             // Free-form identifier of what is changed (e.g. "users.42", "stripe:charge:ch_abc")
  summary: String            // Human-readable single-line summary (REQUIRED — floor for destructive modules)
  before: Any?               // Optional snapshot of prior state; OMIT for unobservable side effects
  after: Any?                // Optional predicted new state; OMIT when unknown (e.g. server-assigned IDs)
  // x-* extension fields permitted (consistent with §4.6 conventions); no other
  // key is permitted. Encoding and round-trip rules: §12.8.5.1.

Type: PreviewResult
  changes: List<Change>      // REQUIRED. Module's prediction of what would change if the call were executed, in order

Type: PreflightResult
  valid: Boolean             // True only if ALL checks passed
  checks: List<PreflightCheckResult>
  requires_approval: Boolean // Governance-effective approval requirement for this call — §7.9.5
  predicted_changes: List<Change>  // Populated from the module's preview() by Executor.validate() (default: empty list).
                                   // ALWAYS empty when the acl check failed — §12.8.5.1

Interface: ACLChecker
  /**
   * Check invocation permission
   * @param caller_id — Caller module ID or identity
   * @param target_id — Target module ID
   * @param context   — Execution context
   * @return allowed  — Whether allowed
   */
  check(caller_id: String, target_id: String, context: Context) → Boolean

Interface: MiddlewareManager
  /**
   * Register middleware
   * @param middleware  — Middleware instance
   *
   * Note: Priority is explicit (0-1000, higher executes first), as defined
   * in §11.2. Registration order is used only as a tiebreaker when two
   * middleware have equal priority. Execution follows the onion model.
   */
  add(middleware: Middleware) → void

  /**
   * Execute middleware chain in priority order.
   *
   * SDKs MAY implement this as a single run_chain() method or as
   * separate phase methods (execute_before, execute_after, execute_on_error)
   * called by the Executor at the appropriate pipeline steps. Both
   * approaches are conformant provided the onion-model execution order
   * is preserved.
   */
  run_chain(module_id: String, inputs: Map, context: Context, next: Function) → Map

Interface: TracingProvider
  /**
   * Create new Span
   * @param name       — Span name (follows §10.8 naming convention)
   * @param context    — Execution context (contains trace_id, parent_span_id)
   * @return span      — Span object
   */
  start_span(name: String, context: Context) → Span

  /**
   * End Span and record result
   * @param span       — Span to end
   * @param attributes — Additional attributes
   */
  end_span(span: Span, attributes: Map) → void

Interface: MetricsCollector
  /**
   * Record counter metric
   * @param name   — Metric name
   * @param labels — Label key-value pairs
   * @param value  — Increment value (default 1)
   */
  increment(name: String, labels: Map, value: Integer) → void

  /**
   * Record histogram metric
   * @param name   — Metric name
   * @param labels — Label key-value pairs
   * @param value  — Observed value
   */
  observe(name: String, labels: Map, value: Float) → void
```

#### Cross-Language Naming Conventions

The protocol specification uses `snake_case` for canonical definitions. Each language SDK **MUST** translate to its native naming convention:

| Protocol (canonical) | TypeScript | Python | Rust |
|---------------------|------------|--------|------|
| `module_id` | `moduleId` | `module_id` | `module_id` |
| `input_schema` | `inputSchema` | `input_schema` | `input_schema` |
| `output_schema` | `outputSchema` | `output_schema` | `output_schema` |
| `get_definition()` | `getDefinition()` | `get_definition()` | `get_definition()` |
| `call_async()` | — (`call()` is asynchronous) | `call_async()` | — (`call()` is asynchronous) |
| `requires_approval` | `requiresApproval` | `requires_approval` | `requires_approval` |
| `open_world` | `openWorld` | `open_world` | `open_world` |

An implementation in another language applies the same rule: the canonical name in that language's idiomatic casing.

**Rule:** Bridge/adapter packages (e.g., apcore-mcp-typescript) **MUST** use the same naming conventions as their language's core SDK. A TypeScript MCP bridge **MUST** use camelCase to match apcore-typescript, not snake_case from the protocol spec.

#### Standard Registry Event Names

The registry event set is closed (D-80). Registry implementations **MUST** support `register` and
`unregister`, and **MUST** support `file_changed` when their `watch()` emits it:

| Event Name | Triggered | Callback Signature |
|-----------|-----------|-------------------|
| `"register"` | After module successfully registered | `(module_id, module) -> None` |
| `"unregister"` | Before module is removed | `(module_id, module) -> None` |
| `"file_changed"` | A watched file changed and `watch()` does not re-register the module itself | `(module_id, {file_path}) -> None` |

An implementation whose `watch()` re-registers the module emits `unregister` / `register` and **MUST NOT**
also emit `file_changed` for the same change. `on` / `off` **MUST** reject any event name the
implementation does not support with `GENERAL_INVALID_INPUT`. The full contract is in
[registry-system.md § Registry events](../features/registry-system.md#registry-events).

All SDKs **MUST** export the event names they support as named constants (e.g., TypeScript: `REGISTRY_EVENTS.REGISTER`, Python: `REGISTRY_EVENTS["REGISTER"]`, Rust: `RegistryEvents::REGISTER`). Consumers **MUST NOT** hardcode event name strings.

#### Error Code Constants Export Requirement

All SDKs **MUST** export the framework error codes defined in Section 8 as enumerated constants. This prevents magic string dependencies and enables IDE autocomplete.

Example (TypeScript):
```typescript
export const ErrorCodes = {
  MODULE_NOT_FOUND: "MODULE_NOT_FOUND",
  SCHEMA_VALIDATION_ERROR: "SCHEMA_VALIDATION_ERROR",
  // ... all codes from Section 8
} as const;
```

#### Context Factory Protocol

For web framework integrations (Django, Flask, FastAPI, NestJS, Express), SDKs **SHOULD** provide a `ContextFactory` protocol:

```text
Protocol ContextFactory:
    create_context(request: Any) -> Context
```

This enables framework-specific context creation (e.g., extracting Identity from Django `request.user`, JWT tokens, or API keys) without coupling apcore core to any web framework.

The lifecycle is: request arrives → ContextFactory.create_context(request) → Executor.call(module_id, inputs, context) → response.

#### Streaming Execution Protocol

Modules MAY support incremental output by implementing a `stream` method alongside the required `execute` method:

```text
stream(inputs, context) → AsyncIterable<Record>
```

**Semantics:**

- Each yielded record is a partial result chunk; the framework does not prescribe chunk structure.
- The complete result is the **recursive deep merge** of all yielded chunks. Implementations **MUST** recurse into nested objects and **MUST** replace (not concatenate) arrays at matching keys. Recursion depth **MUST** be capped to prevent stack exhaustion via adversarial chunk shapes; the canonical default is 32. See `./algorithms.md` §A24 `deep_merge_chunks` for pseudocode and `../../conformance/fixtures/stream_aggregation.json` for the cross-language test cases.
- `execute()` MUST remain implemented as the non-streaming fallback.
- Module descriptors SHOULD declare `annotations.streaming = true` when `stream()` is provided.

**Executor.stream() pipeline:**

1. Steps 1–7 identical to `call()`: context creation, call chain guard, module lookup, ACL, approval gate, before-middleware, input validation.
2. If module lacks `stream()`: fall back to `call()`, yield single chunk, return.
3. Iterate `module.stream(inputs, context)`, yield each chunk to caller.
4. After all chunks: validate accumulated output against `output_schema`, run after-middleware on accumulated result.

**Cross-language signatures:**

| Language   | Executor method signature                                                          |
|------------|------------------------------------------------------------------------------------|
| TypeScript | `async *stream(moduleId, inputs?, context?, versionHint?): AsyncGenerator<Record<string, unknown>>` |
| Python     | `async def stream(module_id, inputs?, context?, version_hint?) -> AsyncIterator[dict[str, Any]]`  |
| Rust       | `fn stream(&self, module_id: &str, inputs: Value, ctx: Option<&Context<Value>>, version_hint: Option<&str>) -> Pin<Box<dyn Stream<Item = Result<Value, ModuleError>> + Send + '_>>` |

**MCP bridge behavior:**

When bridging `Executor.stream()` to MCP, implementations SHOULD use the standard `notifications/progress` mechanism:

1. Client includes `_meta.progressToken` in the `tools/call` request to opt into streaming.
2. Server calls `Executor.stream()` and for each yielded chunk, sends `notifications/progress` with `message` containing the JSON-serialized chunk.
3. The final `CallToolResult` contains the complete accumulated result.
4. If the client does not provide `progressToken`, the bridge accumulates internally and returns an atomic result.

### 12.3 Cross-language Implementation Requirements

All SDK implementations **MUST** satisfy the following requirements regardless of language:

| Requirement | Level |
|------|--------|
| JSON Schema Draft 2020-12 validation | MUST |
| YAML parsing | MUST |
| Directory as ID | MUST |
| ID Map cross-language conversion | MUST |
| ACL engine | MUST |
| Middleware onion model | MUST |
| Structured logging | MUST |
| Error code specification | MUST |
| OpenTelemetry integration | SHOULD |
| Executor.validate() preflight | SHOULD |

### 12.4 Consistency Testing Requirements

Each SDK implementation **MUST** pass the following consistency test suite to ensure cross-language behavior consistency:

```text
Consistency Test Suite:

1. ID Conversion Tests:
   - Directory path → Canonical ID (10+ cases, including edge cases)
   - Cross-language ID conversion (5+ cases per language)
   - Invalid ID detection (format errors, too long, reserved words)

2. Schema Validation Tests:
   - Valid input passes validation
   - Invalid input rejected (type error, missing field, extra field)
   - x-sensitive field marking recognition
   - $ref reference resolution (including circular reference detection)

3. ACL Tests:
   - Wildcard matching (`*` matches any run of characters, `.` included — Algorithm A08)
   - First-match-wins evaluation: rule order, not effect, decides
   - Default policy takes effect
   - Identity type matching (user, service, agent, api_key, system)

4. Middleware Tests:
   - Onion model execution order
   - before phase modifying input
   - after phase modifying output
   - on_error phase fallback handling
   - Priority sorting correctness

5. Executor Tests:
   - Normal execution flow in pipeline order (ACL → approval → before-middleware → input validation → execute → output validation → after-middleware)
   - Error propagation and error codes
   - Context propagation (trace_id, call_chain)
   - Circular call detection
   - Call depth limiting

6. Observability Tests:
   - trace_id is valid 32-char lowercase hex
   - Sensitive data redaction
   - Structured log format

7. Preflight (validate) Tests:
   - Valid module + valid inputs → PreflightResult.valid=true, all checks passed
   - Invalid module_id format → module_id check failed; the later checks still run (§12.8.1 principle 2)
   - Unknown module → module_lookup check failed; no schema / module_preflight / module_preview check
   - ACL denial → acl check failed, valid=false
   - ACL denial and invalid inputs → both the acl and the schema check fail; checks that passed before them stay reported
   - ACL denial → NO module_preflight / module_preview check, predicted_changes empty (§12.8.5.1)
   - Module with requires_approval → requires_approval=true; the ApprovalHandler is not invoked
   - Schema validation failure → schema check failed with error details
   - PreflightResult.errors matches filtered failed checks (duck-type ValidationResult)
   - validate() MUST NOT invoke the module's execute() or run middleware
```

### 12.5 Implementation Roadmap

```text
Phase 1: Core MVP
├── IDMap (Directory as ID + cross-language conversion)
├── SchemaLoader (YAML → language-native Schema)
├── Registry (directory scanning, registration)
└── Executor (invocation, validation)

Phase 2: Core Complete
├── ACLChecker (permission checking)
├── MiddlewareManager (middleware)
├── ErrorHandler (error handling)
└── ObservabilityProvider (tracing, logging, metrics)

Phase 3: CLI & DX
├── CLI tools (init, create, run)
├── Schema validation tools
└── Developer documentation

Phase 4: Advanced
├── Module hot reloading
├── OpenTelemetry integration
└── Performance optimization
```

### 12.6 Language-specific Guidelines

Each SDK implementation **SHOULD** use the idiomatic schema validation, async model, and package management conventions of its target language. Specific library choices are documented in each SDK's own repository.

### 12.7 Concurrency Model Specification

This section defines apcore's concurrency model and thread safety requirements, ensuring SDK implementers correctly implement the framework in multi-threaded/coroutine environments.

#### 12.7.1 Module Instance Lifecycle

**Singleton Model (MUST)**:

- Each `module_id` **MUST** correspond to unique module instance (singleton)
- Instance created at `discover()` or first invocation, destroyed at `unregister()` or app shutdown
- `on_load()` hook **MUST** be called only once during instance lifecycle

**Reentrancy (MUST)**:

- `execute()` method **MUST** support concurrent reentrant calls (thread-safe)
- Module internal state (if any) **SHOULD** use thread-safe mechanisms (locks, atomic variables, etc.) for protection
- Implementations **MUST NOT** assume `execute()` calls are serial

**Example — Thread-safe counter module:**

```python
# Python example (similar for other languages)
import threading

class CounterModule:
    def __init__(self):
        self._count = 0
        self._lock = threading.Lock()

    def on_load(self, context):
        # Called only once
        print("Counter module loaded")

    def execute(self, inputs, context):
        # Multi-thread safe
        with self._lock:
            self._count += 1
            return {"count": self._count}
```

**Lifecycle Guarantees:**

| Phase | Call Count | Concurrency | Description |
|------|---------|--------|------|
| `__init__()` | 1 time | Single-thread | Instance creation |
| `on_load()` | 1 time | Single-thread | Module initialization |
| `on_resume(state)` | 0..1 time | Single-thread | Restore state from previous instance (hot-reload only) |
| `execute()` | 0..N times | **Multi-thread** | Business logic |
| `on_suspend()` | 0..1 time | Single-thread | Export state before hot-reload |
| `on_unload()` | 0..1 time | Single-thread | Resource cleanup |

> **Note:** During hot-reload, `on_suspend()` and `on_unload()` run on the **old** instance;
> `on_resume(state)` runs on the **new** instance after its `on_load()`.
> Full sequence: `old.on_suspend() → old.on_unload() → new.__init__() → new.on_load() → new.on_resume(state)`.

#### 12.7.2 Context.data Sharing Semantics

**Reference Sharing (MUST)**:

- `context.data` **MUST** be the same dict/Map object across entire call chain (reference sharing)
- Parent module modifications to `context.data` visible to child modules, vice versa
- When `child()` creates new Context, `data` field **MUST** copy reference (not deep copy)

**Isolation (MUST)**:

- Different top-level `call()` invocations **MUST** use independent `context.data` instances
- Concurrently executing call chains **MUST NOT** share `context.data` (avoid race conditions)

**Example — Context.data Sharing:**

```python
# Top-level calls
context1 = Context(data={})
executor.call("module_a", {}, context1)  # context1.data independent

context2 = Context(data={})
executor.call("module_b", {}, context2)  # context2.data independent

# Sharing within call chain
# module_a.execute():
context.data["key"] = "value"  # Write
sub_context = context.child("module_c")
executor.call("module_c", {}, sub_context)

# module_c.execute():
print(context.data["key"])  # Reads "value" (reference sharing)
```

**Concurrent Access Protection (SHOULD)**:

- If `context.data` might be accessed by multiple threads (e.g., async middleware), **SHOULD** use thread-safe Map implementation
- Python's `dict` is partially thread-safe in CPython (GIL protected), but **SHOULD** avoid relying on implementation details

#### 12.7.3 Hot Reload with State Migration

**State Migration Hooks (MAY)**:

Modules that hold in-memory state (counters, caches, connection pools) can implement `on_suspend()` / `on_resume()` to preserve state across hot-reload cycles:

```text
Hot-Reload Sequence:
  1. old_instance.on_suspend() → state (dict or null)
  2. old_instance.on_unload()
  3. (reload module code from disk)
  4. new_instance.__init__()
  5. new_instance.on_load()
  6. If state is not null: new_instance.on_resume(state)
```

**Constraints:**
- `on_suspend()` return value **MUST** be JSON-serializable (no functions, connections, file handles)
- `on_resume()` **MUST** tolerate missing or extra keys (new version may have different state shape)
- If `on_suspend()` raises, log ERROR and proceed with unload (state is lost)
- If `on_resume()` raises, log ERROR and continue (module starts with fresh state)
- Framework **MUST NOT** call `on_resume()` if `on_suspend()` returned null or was not implemented

```python
# Example: Counter module with state preservation
class CounterModule(Module):
    def on_load(self):
        self._count = 0
        self._cache = {}

    def on_suspend(self) -> dict | None:
        """Export state before hot-reload"""
        return {"count": self._count, "cache": self._cache}

    def on_resume(self, state: dict) -> None:
        """Restore state after hot-reload"""
        self._count = state.get("count", 0)
        self._cache = state.get("cache", {})

    def execute(self, inputs, context):
        self._count += 1
        return {"count": self._count}
```

#### 12.7.4 Hot Reload Race Conditions

**Problem**: During `unregister()`, module might be executing in other threads.

This section defines the compatibility `unregister()` entry point. The opt-in managed
operations use the policies in §12.7.9.

**Safe Unload Algorithm (MUST)**:

```text
Algorithm: safe_unregister(module_id, registry)

Steps:
  1. Mark module as "unloading" state
  2. Remove from registry (new call() will throw MODULE_NOT_FOUND)
  3. Wait for all executing calls to complete:
     - Maintain reference count (number of executing calls)
     - Block until count reaches zero or timeout (default 5 seconds)
  4. Call on_suspend() hook (if implemented) → save returned state
  5. Call on_unload() hook
  6. Release module instance

Return:
  - If successfully unloaded → true, state (dict or null)
  - If timeout → Log ERROR, force unload, return false, null
```

**For detailed algorithm see algorithms.md A21 — safe_unregister()**

**Operation Concurrency Table:**

| Operation A | Operation B | Behavior | Description |
|--------|--------|------|------|
| `call()` | `unregister()` | If A already started execution, continue to completion; if not started, throw `MODULE_NOT_FOUND` | **MUST** |
| `register()` | `register()` same ID | Latter throws `DUPLICATE_MODULE_ID` | **MUST** |
| `unregister()` | `unregister()` same ID | Idempotent, succeed silently | **MUST** |
| `get()` | `unregister()` | If get executes first, return instance; if unregister executes first, throw `MODULE_NOT_FOUND` | **SHOULD** |

#### 12.7.5 Timeout Enforcement

**Timeout Levels:**

| Level | Scope | Default | Configuration |
|------|------|--------|------|
| Per-module timeout | The module's `execute()` (Step 8) | 30000ms | The module's declared `resources.timeout`, else `executor.default_timeout` |
| Global deadline | The whole call tree, from `context_creation` (Step 1) of the root call | 60000ms | `executor.global_timeout`; set on the Context at Step 1 when it carries none, inherited by nested calls |

The per-module timeout is clamped to the time left before the global deadline. `0` disables either
limit. ACL evaluation and schema validation are not separately timed.

**Timeout Enforcement Algorithm (MUST)**:

```text
Algorithm: enforce_timeout(module_id, inputs, context, timeout_ms)

Input:
  context    — the call's own Context; context.cancel_token is the call's own
               token, a child of its caller's (requirement 4)
  timeout_ms — the per-module timeout, clamped to the time left before
               context.global_deadline

Steps:
  1. If context.global_deadline has passed:
     a. Cancel context.cancel_token
     b. Throw MODULE_TIMEOUT without invoking the module
  2. Invoke module.execute(inputs, context) and start a timer of timeout_ms
  3. If execute() completes first → Cancel the timer, return its result
  4. If the timer fires first:
     a. Cancel context.cancel_token
     b. Throw MODULE_TIMEOUT

Return:
  - Success → Module output
  - Failure → MODULE_TIMEOUT error
```

**For detailed algorithm see algorithms.md A22 — enforce_timeout()**

**Requirements:**

1. When the timer fires, or the global deadline has passed, implementations **MUST** throw
   `MODULE_TIMEOUT` immediately. They **MUST NOT** wait for the module to exit; there is no grace
   period (D-133).
2. Implementations **MUST** cancel the timed-out call's own `cancel_token` before throwing
   `MODULE_TIMEOUT`, so a module that checks its token stops its work (D-133).
3. There is no forced termination. A module that ignores its token may keep running after its
   caller has received `MODULE_TIMEOUT`; what it returns is discarded (D-133).
4. Every call **MUST** receive its own `cancel_token`, a child of its caller's token: the token of the
   calling module's Context for a nested call, and for a root call the token the application
   supplied to `Context.create` (§5.7), when it supplied one. Cancelling a token **MUST** cancel
   every token derived from it, and cancelling a child **MUST NOT** cancel its parent. A timeout
   therefore cancels the timed-out call and the calls beneath it, never its caller: a nested call's
   `MODULE_TIMEOUT` reaches the calling module as an error it can catch, and the caller continues
   (D-133).
5. A call whose `cancel_token` is already cancelled when `execute` (Step 8) is reached **MUST NOT**
   invoke the module and throws `EXECUTION_CANCELLED` (§8.2).

**Cooperative cancellation.** A long-running module **SHOULD** check its Context's `cancel_token`
and exit when it is cancelled.

#### 12.7.6 Middleware Chain Atomicity

**Call-level Isolation (MUST)**:

- Each `call()`'s middleware chain execution **MUST** not interleave with other `call()`'s chain execution
- Middleware chain's before → execute → after sequence **MUST** complete atomically (not interrupted by other calls)

**Instance Sharing (MUST)**:

- Middleware instances shared at application level (similar to module singleton)
- Middleware **MUST** be thread-safe, support concurrent calls

**Example — Middleware Concurrent Execution:**

```text
Thread 1: before1 → before2 → execute(A) → after2 → after1
Thread 2:                before1 → before2 → execute(B) → after2 → after1
                       ↑ Interleaving allowed (different calls)

# Forbidden:
Thread 1: before1 → before2 → [interrupted by Thread 2]
Thread 2:                      before1 → ...
```

**State Isolation (SHOULD)**:

- Middleware **SHOULD** store call-level state through `context.data` (e.g., request ID, timer)
- **MUST NOT** use middleware instance variables to store call-level state (causes race conditions)

#### 12.7.7 Sync/Async Mixing

**Bridging Strategy (MUST)**:

Implementations **MUST** support mixed calls of sync and async modules, bridging according to these rules:

| Caller | Called Module | Bridging Strategy | Description |
|--------|-----------|---------|------|
| Sync | Sync | Direct call | No overhead |
| Sync | Async | Block and wait (await) | Sync caller_id blocks until async completes |
| Async | Sync | Thread pool offload | Avoid blocking event loop |
| Async | Async | Direct await | No overhead |

**Language Mapping:**

| Language | Sync Model | Async Model | Bridging Mechanism |
|------|---------|---------|---------|
| Python | Regular function | `async def` | `asyncio.run()` / `run_in_executor()` |
| TypeScript | Blocking code (rare) | Promise / async/await | Direct await (JavaScript is async by default) |
| Rust | Regular function | `async fn` | `block_on()` / `spawn_blocking()` |

An implementation in another language applies the same four bridging rules with its own primitives.

**Performance Considerations:**

- Sync→Async bridging blocks caller_id thread, **SHOULD** avoid frequent use in async contexts
- Async→Sync bridging needs thread pool, **SHOULD** configure reasonable thread pool size (default CPU cores × 2)

#### 12.7.8 Resource Cleanup Guarantees

Implementations **MUST** guarantee resource cleanup according to this table:

| Exit Scenario | `on_unload()` Called | `finally` Block Executed | File/Network Closed | Memory Released | Level |
|---------|-------------------|-----------------|--------------|---------|------|
| Normal completion | ✅ Called | ✅ Executed | ✅ Guaranteed | ✅ GC reclaimed | **MUST** |
| Timeout (cooperative cancel) | ✅ Called | ✅ Executed | ✅ Guaranteed | ✅ GC reclaimed | **MUST** |
| Process crash/kill | ❌ Not called | ❌ Not executed | ❌ Leak | ❌ Lost | N/A |

**Best Practices:**

- Modules **SHOULD** use RAII (Resource Acquisition Is Initialization) pattern to manage resources
- **SHOULD** acquire resources in `on_load()`, release in `on_unload()`
- **SHOULD** avoid opening long-term resources in `execute()` (e.g., database connections), use connection pools instead

**Example — Resource Cleanup:**

```python
class DatabaseModule:
    def on_load(self, context):
        self.pool = create_connection_pool()  # Long-term resource

    def execute(self, inputs, context):
        with self.pool.get_connection() as conn:  # Short-term resource, auto-released
            return conn.query(inputs["sql"])

    def on_unload(self):
        self.pool.close()  # Cleanup long-term resource
```

#### 12.7.9 Managed Module Lifecycle

Kit Runtime coordinates managed drain and reload. Core retains slot-qualified generation ownership, leases, cancellation, and conditional replacement. A host may cancel a draining generation, and existing invocations retain their leases until termination. See [Core lifecycle contracts](./0.35-core-contracts.md) and [Kit Runtime](https://apcore-kit.apstack.org/spec/0.3-layer-architecture/).

### 12.8 Executor.validate() Cross-Language Implementation Guide

The `validate()` preflight method (§12.2, SHOULD level) evaluates the strategy's pure steps. The standard execution checks are context creation, call-chain guard, module lookup, ACL, and input validation (Steps 1–4 and 7). The approval gate is impure and is skipped. `requires_approval` reports the governance-effective requirement without consulting the `ApprovalHandler` or requesting, resuming, or recording an approval decision. The invocation pipeline performs that decision on a formal call. Preflight can also run the optional module-level `preflight()` and `preview()` of §12.8.5.1 when ACL permits disclosure.

With an installed policy evaluator, a successful ACL and schema traversal also evaluates `post_validation_policy` (Step 7.5) and unions its approval requirement into the report. The optional module callbacks require that policy authorizes disclosure (§7.4.1).

#### 12.8.1 Design Principles

1. **Collect, don't throw.** All check failures are appended to a `checks` list. The caller_id sees every problem in one call.
2. **Every check runs.** `validate()` evaluates each pure step and records its check whatever an earlier check reported: a failing check does not stop the checks after it, and a check that passed is never dropped because a later one failed. A check that needs the module — `schema`, `module_preflight`, `module_preview` — is not recorded when `module_lookup` failed, because there is nothing to check; the one other exception is principle 5 (D-134).
3. **Reuse existing internals.** validate() calls the same helper functions used by the `call()` pipeline (regex check, registry lookup, ACL check, schema validation). No new capabilities are required.
4. **Duck-type compatibility.** PreflightResult SHOULD expose `.valid` (Boolean) and `.errors` (List) so consumers written against ValidationResult can read it unchanged.
5. **Authorization gates disclosure.** A failed `acl` check does not stop the checks the Executor computes on its own, but it **MUST** stop module-level introspection — see §12.8.5.1. `validate()` is a preflight, not a way around the ACL.

Implementations **MUST** follow principle 2: a `PreflightResult` reports every check the dry run could evaluate, passed and failed, in pipeline order (D-134).

#### 12.8.2 Error Handling Mapping

Each check in validate() calls the same helper functions used by the `call()` pipeline. Failures are appended to the `checks` list rather than thrown/returned immediately.

| Error Model | Pattern |
|-------------|---------|
| **Exception-based** (try/catch) | `try { helper(); push(passed) } catch(e) { push(failed, e) }` |
| **Error-return** (Rust) | `match helper() { Ok(_) => push(passed), Err(e) => push(failed, e) }` |

> **Note:** Error-return patterns are more natural than try/catch for this "collect all errors" flow.

#### 12.8.3 PreflightResult Type

`PreflightResult` **MUST** contain the following fields:

| Field | Type | Description |
|-------|------|-------------|
| `valid` | boolean | `true` if all checks passed |
| `checks` | list of `PreflightCheckResult` | Ordered list of check results |
| `requires_approval` | boolean | Whether the call requires approval — the governance-effective value of §7.9.5 |
| `predicted_changes` | list of `Change` | Changes predicted by the module's `preview()` (§12.8.5.1), in order. Always present: an empty list when none were predicted, never omitted or null, in memory and when serialized (D-141) |
| `errors` (computed) | list of error objects | Filtered view: only checks where `passed` is `false` |

#### 12.8.4 PreflightCheckResult Type

`PreflightCheckResult` **MUST** contain the following fields:

| Field | Type | Description |
|-------|------|-------------|
| `check` | string | Check name (e.g., `"module_id"`, `"acl"`, `"schema"`, `"module_preflight"`, `"module_preview"`) |
| `passed` | boolean | Whether the check passed |
| `error` | error object or null | Error details when `passed` is `false` |
| `warnings` | list of strings | Non-fatal advisory messages (default: empty list) |

#### 12.8.5 Schema Validation

validate() Check 6 (schema) reuses the same JSON Schema validation that `call()` Step 7 already performs.
No additional schema library is required beyond what the SDK already uses.

#### 12.8.5.1 Module-Level Preflight (Check 7)

After schema validation, validate() **MAY** invoke the module's optional `preflight(inputs, context)` method (§5.6). This check is advisory:

- If `preflight()` returns a non-empty list of strings, they are stored as `warnings` on a `module_preflight` check result with `passed: true`.
- If `preflight()` returns an empty list, a `module_preflight` check result with `passed: true` and no warnings is added.
- If the module does not define `preflight()`, no `module_preflight` check is added. An implementation whose language cannot tell a default method from an implemented one **MAY** instead add a `module_preflight` check with `passed: true` and no warnings (D-141).
- If `preflight()` raises an exception, the exception is caught and reported as a warning (not a failure).

**Module-level preview (`module_preview`).** After `preflight()`, validate() invokes the module's optional
`preview(inputs, context)` method (§5.6) when the module implements it. This check is advisory, and it
never fails validation:

- If `preview()` returns a `PreviewResult`, its `changes` become `predicted_changes`, in the order returned,
  and a `module_preview` check result with `passed: true` is added.
- If the module does not implement `preview()`, or `preview()` returns null, `predicted_changes` is empty and no `module_preview` check is added (D-141).
- If `preview()` raises — a synchronous throw, an asynchronous rejection, or a panic — the exception is
  caught and reported as a warning on a `module_preview` check result with `passed: true`, and
  `predicted_changes` is empty.
- `preview()` is invoked for a streaming module exactly as for any other: it predicts side effects, not output.
- Implementing `preview()` does not set or imply the `x-supports-dry-run` convention (§4.6); the two are
  independent signals.

**`Change` records.** `action`, `target` and `summary` are required strings. `action` and `target` are
free-form — module authors define their own taxonomy. `summary` is the floor: even a module wrapping an
opaque external API can produce `{action: "send", target: "smtp:user@example.com", summary: "Send order
confirmation email to user@example.com"}`. `before` and `after` are optional and module-class specific;
they are omitted when the prior state is unobservable or the new state is unknown.

A `Change` **MAY** carry any number of additional keys matching `^x-`, with arbitrary values; any other
key that is not a declared field is invalid. Implementations **MUST** preserve `x-*` keys when a `Change`
is serialized and deserialized: a `Change` carrying `x-foo` round-trips with that key and value
unchanged. Each SDK uses its idiomatic encoding for this — for example, an extra-allowing model with a
prefix check, a flattened map, or a schema with `patternProperties: {"^x-": {}}` and
`additionalProperties: false`.

##### Authorization gates module-level introspection

`preflight()` and `preview()` (§5.6) are **module-authored code**, and what they return describes what
calling the module would do — the target a side effect would land on, the argv a command-wrapping module
would execute, the records a query would touch. When the `acl` check has **failed**, `validate()`
**MUST NOT**:

- invoke the module's `preflight()` or `preview()` method,
- emit a `module_preflight` or `module_preview` check result, or
- populate `predicted_changes` — it **MUST** be empty.

Everything else keeps the collect-don't-throw behaviour of §12.8.1. The failed `acl` check itself
**MUST** still be reported, so the caller learns *why* the preflight came back invalid, and the checks
the Executor computes on its own (`schema`, `call_chain`, `module_lookup`) are unaffected. What is
withheld is exactly the part a denied caller has no authority to learn.

The rule is about **authorization**, not about validity in general. A failed `schema` check does **not**
suppress module-level introspection: a caller the ACL permits is a caller entitled to hear what the
module would do, even when its inputs are malformed. `requires_approval` likewise does not suppress it —
an approval gate means the caller is authorized and awaiting a human decision, which is precisely the
decision `predicted_changes` exists to inform.

#### 12.8.6 Naming Convention

Follow each language's idiomatic casing for PreflightCheckResult and PreflightResult fields:

| Field (Protocol) | Python | TypeScript | Rust |
|------------------|--------|------------|------|
| `check` | `check` | `check` | `check` |
| `passed` | `passed` | `passed` | `passed` |
| `error` | `error` | `error` | `error` |
| `valid` | `valid` | `valid` | `valid` |
| `checks` | `checks` | `checks` | `checks` |
| `requires_approval` | `requires_approval` | `requiresApproval` | `requires_approval` |
| `predicted_changes` | `predicted_changes` | `predictedChanges` | `predicted_changes` |
| `errors` (computed) | `errors` (property) | `errors` | `errors()` |

> **Convention:** An implementation in another language follows the same rule: the protocol field name in that language's idiomatic casing.

---

## 13. Versioning

### 13.1 Version Number Specification

```text
{major}.{minor}.{patch}[-{prerelease}]

major: Incompatible API changes
minor: Backward-compatible feature additions
patch: Backward-compatible bug fixes
prerelease: draft, alpha, beta, rc
```

### 13.2 Compatibility Promise

- **Within major version**: Protocol backward compatible
- **Schema evolution**: Support version declaration, old version Schema readable by new SDK
- **Deprecation policy**: Keep at least 2 minor versions for deprecation period

### 13.3 Version Negotiation Algorithm

When SDK loads configuration or Schema, **MUST** perform version negotiation:

```text
Algorithm: negotiate_version(declared_version, sdk_version)

Input:
  declared_version — Version declared in configuration/Schema (e.g., "1.2.0")
  sdk_version      — Current SDK's supported highest version (e.g., "1.3.0")

Output:
  effective_version — Effective version number, or throw VERSION_INCOMPATIBLE error

Steps:
  1. Parse declared_version as (major_d, minor_d, patch_d)
  2. Parse sdk_version as (major_s, minor_s, patch_s)
  3. If major_d ≠ major_s:
     → Throw VERSION_INCOMPATIBLE ("Major version incompatible")
  4. If minor_d > minor_s:
     → Throw VERSION_INCOMPATIBLE ("SDK version too low, please upgrade")
  5. If minor_d < minor_s:
     → Issue DEPRECATION_WARNING (if minor_s - minor_d > 2)
     → effective_version ← declared_version (backward compatibility mode)
  6. If minor_d == minor_s:
     → effective_version ← max(declared_version, sdk_version)
  7. Return effective_version
```

### 13.4 Schema Migration

When Schema version changes, implementations **SHOULD** support automatic migration:

```text
Algorithm: migrate_schema(schema, from_version, to_version)

Input:
  schema       — Original Schema object
  from_version — Original version number
  to_version   — Target version number

Output:
  migrated_schema — Migrated Schema, or throw MIGRATION_FAILED error

Steps:
  1. If from_version == to_version → Return schema (no migration needed)
  2. migration_path ← Find migration path from from_version to to_version
     (e.g., 1.0 → 1.1 → 1.2, each step has corresponding migration function)
  3. If migration_path empty → Throw MIGRATION_FAILED ("No available migration path")
  4. current_schema ← deep_copy(schema)
  5. For each (step_from, step_to, migrate_fn) in migration_path:
     a. current_schema ← migrate_fn(current_schema)
     b. Validate current_schema conforms to step_to version's Schema specification
     c. If validation fails → Throw MIGRATION_FAILED with step info
  6. Return current_schema

Migration types:
  - add_field:     Add field (provide default value)
  - rename_field:  Rename field (keep old name as alias)
  - remove_field:  Remove field (mark as deprecated for at least 2 minor versions)
  - change_type:   Type change (only allowed in major version changes)
```

### 13.5 Backward/Forward Compatibility Matrix

| Change Type | Backward Compatible | Forward Compatible | Version Impact | Description |
|----------|----------|----------|----------|------|
| Add optional field | Yes | Yes | patch/minor | New SDK ignores unknown fields, old SDK uses defaults |
| Add required field | No | No | major | Old SDK can't provide new required field |
| Remove optional field | Yes | No | minor | Old SDK passes removed field, new SDK ignores |
| Remove required field | Yes | No | minor | Old SDK still passes field, new SDK ignores |
| Expand field type (e.g., string → string\|number) | Yes | No | minor | Old SDK only sends string, new SDK accepts more types |
| Narrow field type (e.g., string\|number → string) | No | Yes | major | Old SDK might send number, new SDK rejects |
| Add error code | Yes | No | minor | Old SDK might not recognize new error code |
| Remove error code | No | Yes | major | Old SDK's dependent error code disappears |
| Add extension point | Yes | Yes | minor | Doesn't affect existing extension points |
| Modify extension point interface | No | No | major | All extension point implementations need adaptation |
| Add middleware Hook | Yes | Yes | minor | Old middleware doesn't implement new Hook |
| Modify middleware Hook signature | No | No | major | All middleware needs adaptation |

**Compatibility Rules:**

1. **SDK MUST** load a configuration carrying keys it does not declare (forward compatibility foundation): under the default `_config.strict: false` an unknown key is retained and readable through `get()`, and under `_config.strict: true` it is rejected with `CONFIG_INVALID` (§9.6.3, §9.10). Documents whose key set this specification closes — an ACL rule (§6.1.5), an execution policy (§7.9.1), the `pipeline` section (§5.16.1) — reject an unknown key regardless of `_config.strict`. **SDK MUST** ignore unknown Schema properties.
2. **SDK MUST** provide reasonable defaults for all new fields (backward compatibility foundation)
3. **SDK SHOULD** gracefully handle unknown error codes
4. **SDK MUST NOT** remove published public APIs in minor/patch versions

---

## 14. Appendix

### A. Complete Example Project Structure

```text
my-ai-project/
├── apcore.yaml              # Framework configuration
├── extensions/                   # Extension directory
│   ├── api/
│   │   └── handler/
│   │       ├── task_submit.py
│   │       └── task_submit_meta.yaml
│   ├── orchestrator/
│   │   └── engine/
│   │       ├── task_flow.py
│   │       └── task_flow_meta.yaml
│   └── executor/
│       ├── validator/
│       │   ├── db_params.py
│       │   └── db_params_meta.yaml
│       └── handler/
│           ├── db_task.py
│           └── db_task_meta.yaml
├── schemas/                      # Schema definitions
│   ├── api.handler.task_submit.schema.yaml
│   ├── orchestrator.engine.task_flow.schema.yaml
│   ├── executor.validator.db_params.schema.yaml
│   └── executor.handler.db_task.schema.yaml
├── acl/                          # Permission configuration
│   └── global_acl.yaml
└── tests/
```

### B. JSON Schema Validation Files

See `.schema.json` files in `schemas/` directory.

### C. Implementations

- **SDKs**: [Python](https://github.com/apstack/apcore/tree/main/python), [TypeScript](https://github.com/apstack/apcore/tree/main/typescript), [Rust](https://github.com/apstack/apcore/tree/main/rust). This specification and the conformance fixtures define the shared contract.
- **Surface adapters** (independently versioned): `apcore-mcp`, `apcore-a2a`, `apcore-cli`; framework integrations bind HTTP endpoints to modules.

### D. Module Exposure Methods Reference (Non-core, Reference Only)

apcore modules can be exposed in multiple forms for external invocation. The mappings below describe how a module projects onto common AI protocols. The core SDKs do not include these adapters; the ecosystem adapters (`apcore-mcp`, `apcore-a2a`) implement them.

#### D.1 MCP (Model Context Protocol) Mapping

```yaml
# Module → MCP Tool mapping
mcp_mapping:
  tool:
    name: "{module.id}"                  # or the display overlay's resolved MCP alias (§5.13)
    description: "{module.description}"  # or the display overlay's resolved MCP description (§5.13)
    inputSchema: "{module.input_schema}"
    outputSchema: "{module.output_schema}"

    # annotations mapping (MCP ToolAnnotations; `title` is not mapped)
    annotations:
      readOnlyHint: "{module.annotations.readonly}"
      destructiveHint: "{module.annotations.destructive}"
      idempotentHint: "{module.annotations.idempotent}"
      openWorldHint: "{module.annotations.open_world}"

    # apcore-mcp: hints with no ToolAnnotations equivalent travel in the tool's _meta,
    # each present only when the annotation is true
    _meta:
      requiresApproval: "{module.annotations.requires_approval}"
      streaming: "{module.annotations.streaming}"

  # Example
  example:
    # apcore Module
    module:
      id: "executor.email.send_email"
      description: "Send emails via SMTP"
      input_schema: { ... }
      annotations:
        readonly: false
        destructive: false
        idempotent: false
        open_world: true

    # Map to MCP Tool
    mcp_tool:
      name: "executor.email.send_email"
      description: "Send emails via SMTP"
      inputSchema: { ... }
      outputSchema: { ... }
      annotations:
        readOnlyHint: false
        destructiveHint: false
        idempotentHint: false
        openWorldHint: true
```

#### D.2 A2A (Agent-to-Agent) Mapping

```yaml
# Module → A2A Skill mapping
a2a_mapping:
  skill:
    id: "{module.id}"
    name: "{display.a2a.alias}"            # display overlay (§5.13); otherwise the module ID humanized ("image.resize" → "Image Resize")
    description: "{module.description}"    # or the display overlay's resolved A2A description (§5.13)
    tags: "{module.tags}"                  # plus apcore:readonly / apcore:destructive / apcore:idempotent /
                                           # apcore:requires-approval for each of those annotations that is true
    examples: "{module.examples[*].title}" # at most 10
    inputModes: ["application/json"]       # "text/plain" added for a string-root input_schema; ["text/plain"] when there is none
    outputModes: ["application/json"]      # ["text/plain"] when the module has no output_schema
```

An A2A `AgentSkill` has no schema member, so `input_schema` and `output_schema` do not appear on the skill. A module whose `requires_approval` annotation is true is withheld from the public Agent Card and listed on the authenticated extended card.

#### D.3 OpenAI Function Calling Mapping

```yaml
# Module → OpenAI Function mapping
openai_mapping:
  chat_completions:
    type: function
    function:
      name: "{module.id.replace('.', '-')}"
      description: "{module.description}"
      parameters: "{module.input_schema}"  # after to_strict_schema() (§4.16)
      strict: true
  responses:
    type: function
    name: "{module.id.replace('.', '-')}"
    description: "{module.description}"
    parameters: "{module.input_schema}"  # after to_strict_schema() (§4.16)
    strict: true

  # annotations mapping (OpenAI Agents SDK)
  agents_sdk:
    needs_approval: "{module.annotations.requires_approval}"
```

#### D.4 Anthropic Claude Tool Mapping

```yaml
# Module → Anthropic Tool mapping
anthropic_mapping:
  tool:
    name: "{module.id.replace('.', '-')}"
    description: "{module.description}"
    input_schema: "{module.input_schema}"
    input_examples: "{module.examples[*].inputs}"
```

#### D.5 LangChain Tool Mapping

```python
# Module → LangChain Tool
from langchain_core.tools import StructuredTool

def module_to_langchain_tool(module):
    return StructuredTool.from_function(
        func=module.execute,
        name=module.id,
        description=module.description,
        args_schema=module.input_schema,  # Pydantic model
        tags=module.tags,
        metadata=module.metadata,
    )
```

### E. Module Definition Methods Comparison

apcore supports three module definition methods to meet different scenario needs:

| Dimension | Class-based (Class Definition) | Function-based (Functional) | External Binding (External Binding) |
|------|---------------------|------------------------|---------------------------|
| **Definition Method** | Inherit Module base class | `@module` / `module()` | YAML binding file |
| **Schema Source** | Native model / YAML | Type annotation auto-generation | YAML explicit definition / auto_schema |
| **Code Invasiveness** | High (need inherit base class) | Low (add decorator or function call) | Zero (no source code modification) |
| **Applicable Scenarios** | New module development | Existing function/method wrapping | Existing application zero-modification integration |
| **Lifecycle Hooks** | on_load / on_unload | Not supported | Not supported |
| **Advanced Features** | Full support | Partial support (annotations, tags, etc.) | Full support (via YAML configuration) |
| **Cross-language** | Each language implements base class | Each language implements module() | Universal YAML format |

**Cross-language Syntax Reference:**

Each language SDK **SHOULD** provide idiomatic module definition syntax. The following illustrates the general patterns:

| Pattern | Class-based | Decorator/Attribute | Function Call | External Binding |
|------|------------|--------------------------|-------------------------|-----------------|
| Description | Inherit/implement Module interface | Language-native annotation | Wrap existing callable | YAML binding file |
| Example (Python) | `class M(Module)` | `@module(id=...)` | `module(fn, id=...)` | YAML |
| Example (TypeScript) | `class M implements Module` | — | `module({ id: ..., inputSchema, outputSchema, execute })` | YAML |
| Example (Rust) | `impl Module for M` | — | `FunctionModule::new(annotations, input_schema, output_schema, handler)` | YAML |

---

## Revision History

The specification and the SDK have independent version numbers. `CHANGELOG.md` records which SDK release ships each specification version. The change rationale appears in `CHANGELOG.md` and the [decision register](./decision-register.md).

| Version | Date | Summary | Records |
|---|---|---|---|
| 2.0.0 (draft revision 6) | Unreleased | Move the official ACL rule-engine sections to the APCore Kit specification while preserving every public section anchor as a forwarding stub (§6.1–§6.5). | 0.35 migration ledger §8, [Changelog](https://github.com/apstack/apcore/blob/main/CHANGELOG.md) |
| 2.0.0 (draft revision 5) | Unreleased | Define in-process call budgets, progress and elicitation, and limit configured regex scans (§5.7.1, §7.4.2, §8.2, §10.6.1). | [#244](https://github.com/aiperceivable/apcore/issues/244), [Changelog](https://github.com/aiperceivable/apcore/blob/main/CHANGELOG.md) |
| 2.0.0 (draft revision 4) | Unreleased | Define trusted identity delegation, ACL scope enforcement, and authority binding for discovery and approvals (§6.11, §7.4.1). | D-155, [Changelog](https://github.com/aiperceivable/apcore/blob/main/CHANGELOG.md) |
| 2.0.0 (draft revision 3) | Unreleased | Add silent ACL visibility, caller-scoped summaries and schema lookup, and `system.manifest.search` (§6.10, §11.3). | D-154, [Changelog](https://github.com/aiperceivable/apcore/blob/main/CHANGELOG.md) |
| 2.0.0 (draft revision 2) | Unreleased | Add the opt-in post-validation policy evaluator, final-input approval binding, and preflight semantics (§7.2–§7.4.1, §11.3, §12.8). | [Changelog](https://github.com/aiperceivable/apcore/blob/main/CHANGELOG.md) |
| 2.0.0 (draft revision 1) | Unreleased | Define an in-memory Core Profile and opt-in extensions (§1.8, §12). Deny calls requiring approval when the handler is absent, and require approval for destructive modules by default (§6.6.3.1, §7.4, §7.9). Require invocation-scoped approval resumption and use a non-secret correlation ID in telemetry (§7, §9.16.2). Specify managed drain, recovery, scoped forced removal, reload reports and lifecycle events (§6.7, §9.16.2, §12.7.9). Assign provider projections to Surfaces (§4.17 and Appendix D). Resolve path-typed configuration against one project root (§9.2.2). Clarify pipeline configuration, preflight and approval argument scope (§5.16.1, §7.3–7.4, §12.8), configured redaction (§6.1.8, §10.6.1) and trace IDs (§10.5). Align schema examples with Draft 2020-12 and the validation error format (§4.2, §4.14, §8.1). | D-153, [#113](https://github.com/aiperceivable/apcore/issues/113), [Changelog](https://github.com/aiperceivable/apcore/blob/main/CHANGELOG.md) |
| 1.66.0 | 2026-10-19 | A23 preserves optional enum, const, reference and applicator constraints inside an anyOf-null wrapper; required fields remain unchanged. | [#124](https://github.com/aiperceivable/apcore/issues/124) |
| 1.65.0 | 2026-10-08 | Add public bare-name canonicalization with structured, non-throwing results in all SDKs; preserve A02, ASCII-only case conversion and existing underscores, and reject non-ASCII, invalid starts and overlong output (§2.2.1). | [Rust #40](https://github.com/aiperceivable/apcore-rust/issues/40) |
| 1.64.0 | 2026-10-08 | Algorithm A02 is exhaustive and ASCII-scoped: it preserves existing underscores and non-ASCII characters through case conversion, then rejects a result outside the Canonical ID grammar; it never repairs arbitrary identifiers (§2.2). The repairing class-name conversion is named `snake_case_name` and is distinct from A02's `snake_case_identifier` (§2.1.1). | #122 |
| 1.63.0 | 2026-09-30 | The three SDKs aligned: a timeout cancels the call's own child token and returns at once (§12.7.5); `validate()` reports every check (§12.8); explicit retryable defaults (§8.6); JSON-mode input validation (type-mapping §17.3); `id_map.overrides` is path-typed (§2.2, §9.2.1); binding files reject unknown keys and inference failures (§5.12); export profiles (§4.17); preflight reporting (§12.8.5.1); per-step `MODULE_TIMEOUT` (§5.16.1); built-in namespaces (§9.15); subscriber circuit events (§9.16.2); env-var dispatch (§9.8.2); marked-class discovery (§2.1.1); the ephemeral contract (§2.5.1); error details shape (§8.1); `x-sensitive` inside combinators (§10.6, A13); `middleware.disabled` and `extensions.auto_discover` deprecated (§9.2.4). Removed what no implementation has: the validate span, config-file extension registration and chaining (§10.1, §11.3, §11.7). | D-133 – D-152 |
| 1.62.0 | 2026-09-30 | The specification is corrected to behaviour all three SDKs share, including MUSTs no implementation met: reserved words apply to the first segment only and `__` is allowed (§2.5, §2.7); entry-point failures raise `MODULE_LOAD_ERROR` (§5.2); schema inference follows each language's type source (§5.12.5); `APCORE_`-prefixed `env_prefix` values are allowed, only duplicates are rejected (§9.8.2); unknown configuration fields are retained unless `_config.strict` (§13.5); duplicate registration raises `DUPLICATE_MODULE_ID` (§12.7.4); `after()` output is not re-validated and timeouts wrap `execute()` only (§11.8); `validate()` must not invoke `execute()` (§12.2). No behaviour change. | D-132 |
| 1.61.0 | 2026-09-30 | **Security:** providers are bound into the gate they configure, and `governance_state()` reports what the running gate holds (§6.6.5.5); `configure` cannot weaken `acl_check` / `approval_gate` (§5.16.1); built-in logging middleware logs redacted values (§10.6.1 req. 5). | D-129 – D-131 |
| 1.60.0 | 2026-09-30 | Editorial: history and implementation narrative removed from normative text; revision history condensed; the declarative-configuration and ephemeral-module documents merged into this specification. No behaviour change. | — |
| 1.59.0 | 2026-09-18 | The deprecation warning is emitted when a definition is read, and its dedupe key includes the notice. | D-89 |
| 1.58.0 | 2026-09-18 | The audit-entry schema declares `correlation_id`. | D-111 |
| 1.57.0 | 2026-09-17 | `unregister` removes an extension by identity, not equality. | D-128 |
| 1.56.0 | 2026-09-17 | **Security:** a symlink is recorded once, under its real path. | D-127 |
| 1.55.0 | 2026-09-16 | A `version_hint` an implementation does not resolve by must not be silently ignored. | D-126 |
| 1.54.0 | 2026-09-16 | **Security:** the governance union (annotation ∪ descriptor metadata) binds every SDK and every governance reader. | D-125 |
| 1.53.0 | 2026-09-16 | The local-`$ref` node fallback is scoped to the document it was declared in. | D-124 |
| 1.52.0 | 2026-09-16 | `shutdown()` attempts every task cancellation before reporting; a hot-reloaded module is not visible before `on_load()` completes. | D-122, D-123 |
| 1.51.0 | 2026-09-16 | Fourteen policy decisions: unknown extension points, health thresholds, failed-reload restore, bulk-reload audit, storage namespaces, error timestamps, annotation tolerance, and more. | D-108 – D-121 |
| 1.50.0 | 2026-09-15 | Sixteen cross-language corrections, five of them security fixes: approval-source union, binding annotations, config dot-path pollution, symlink confinement, redaction list, `x-sensitive` beside `$ref`, `global_deadline`, local `$ref` resolution. | D-92 – D-107 |
| 1.49.0 | 2026-09-15 | Eighteen cross-language contracts stated: `describe`, `ExtensionManager.apply`, registry events, dependency sort, `ContextFactory`, `TaskStoreError`, call-chain guard signature, and more. | D-74 – D-91 |
| 1.48.0 | 2026-09-14 | `logging.level` / `logging.format` withdrawn with no replacement key. | D-67, #118 |
| 1.47.0 | 2026-09-14 | §9.1.3: a declared configuration key must reach its mechanism from a `Config`; `acl.default_effect` in `apcore.yaml` deprecated. | D-73, #118 |
| 1.46.0 | 2026-09-14 | §9.6.3 `_config.allow_unknown`; `extensions.roots` and `id_map.overrides` wired from configuration. | D-69 – D-71, #118 |
| 1.45.0 | 2026-09-11 | §6.3.2: the ACL file's `audit:` block is the one audit configuration home, with a delivery contract. | D-66, #118 |
| 1.44.0 | 2026-09-11 | §10.1.1: tracing is configured from `observability.tracing.*` (`enabled`, `strategy`, `sampling_rate`, `exporter`, `otlp_endpoint`). | D-68, #118 |
| 1.43.0 | 2026-09-11 | §5.16: a configured `pipeline:` section takes effect. | D-72, #118 |
| 1.42.0 | 2026-09-11 | §3.5 / §3.6: `extensions.ignore_patterns` is applied during discovery. | #118 |
| 1.41.0 | 2026-09-10 | §10.6.1: where `obs.redaction.*` rules apply. | #120 |
| 1.40.0 | 2026-09-09 | §10.6.1: `regex_patterns` apply to string values only. | #117 |
| 1.39.0 | 2026-09-09 | §9.2.4 Deprecated Configuration Keys: removal window opened for keys no implementation reads. | #118 |
| 1.38.0 | 2026-09-09 | §9.1.2 Declarative Validation Limits. | #118 |
| 1.37.0 | 2026-09-09 | §9.2.3 Pattern-Valued Values and algorithm A25 `match_glob`. | #116, #117 |
| 1.36.0 | 2026-09-06 | Binding field is `target`; corrections to path resolution and discovery found by the first conformance drivers. | #113 – #115 |
| 1.35.0 | 2026-09-06 | §5.12.6: `bindings.dir` is loaded from configuration; §9.2.2 Path Resolution Base. | #113, #114 |
| 1.34.0 | 2026-09-06 | §9.2.1 Path-Typed Configuration Keys. | #113 |
| 1.33.0 | 2026-09-05 | §6.1.4.1 / §6.2.1: which rules the unevaluable-condition backstop covers. | #112 |
| 1.32.0 | 2026-09-05 | §7.3.1: `ApprovalRequest` carries `caller_id` and `action`. | D-03 |
| 1.31.0 | 2026-09-04 | §6.2.1: a pattern array with no operands is rejected. | #112 |
| 1.30.0 | 2026-08-31 | §6.1.5: `effect` accepts only `allow` or `deny`. | #111 |
| 1.29.0 | 2026-08-31 | §6.1.1: an unevaluable `allow` rule keeps its approval requirement. | #109 |
| 1.28.0 | 2026-08-28 | §6.1.6–§6.1.8, §6.8.1, §6.9: argument-scoped approval rules. | #108 |
| 1.27.0 | 2026-08-28 | §6.1: unknown or reserved ACL rule keys are rejected. | #107 |
| 1.26.0 | 2026-08-28 | §2.6: reserved-word detection applies to the first segment only. | #99 |
| 1.25.0 | 2026-08-28 | Corrections to 1.22.0–1.24.0 found while implementing them. | #100, #102 |
| 1.24.0 | 2026-08-27 | §7.9.6: policy resolution can see the call's arguments. | #102 |
| 1.23.0 | 2026-08-27 | §6.8: an ACL's `default_effect` can be read back. | #101 |
| 1.22.0 | 2026-08-27 | §6.1.1 / §6.1.2: unevaluable ACL conditions fail closed. | #100 |
| 1.21.0 | 2026-08-27 | `APCore.remove` removes middleware by identity in every SDK. | — |
| 1.20.0 | 2026-08-27 | `Registry.register` contract matches each SDK's sync/async shape. | — |
| 1.19.0 | 2026-08-27 | §9.14: the unknown-key check walks every nesting level. | — |
| 1.18.0 | 2026-08-27 | §12.2: `dependencies` reach the descriptor as a parsed field. | #90 |
| 1.17.0 | 2026-08-27 | §9.15.3: `sys_modules` activation flags default to `false`, matching the schema. | — |
| 1.16.0 | 2026-08-25 | §6.6.5.1: `unprotected_control_surface` formula corrected. | #97 |
| 1.15.0 | 2026-08-25 | §6.6.5 Governance State Query; configured and enforced gates are separate facts. | #97 |
| 1.14.0 | 2026-08-25 | §6.7.1 Usage Module Output Contract. | #96 |
| 1.13.0 | 2026-08-17 | §12.8.5.1: a failed ACL check withholds module-level preflight and preview. | #96 |
| 1.12.0 | 2026-08-14 | §11: the type-coercion knob's behaviour is normative where it exists. | #95 |
| 1.11.0 | 2026-08-14 | §12.2: cross-executor context rebind is a MUST. | #92 |
| 1.10.0 | 2026-08-13 | §12.2: `Registry.register` stated, with `dependencies` metadata. `version_hint` statement corrected in 1.55.0. | #90, D-126 |
| 1.9.0 | 2026-08-12 | First non-draft release: `$ref` recursion vs cycles, `SCHEMA_MAX_DEPTH_EXCEEDED`, strict-export object detection, required configuration keys, `get_declared()`. | #79 |
| 1.9.0-draft | 2026-05-06 – 2026-07-13 | §2.5 `ephemeral.*` namespace, §4.4 `discoverable`, §5.6 `preview()`, §12.8 `predicted_changes`; §9.9.5 reserved-namespace query; §7.9 Execution Policy; §9.16.2 governance events. | #60, #76, #77 |
| 1.8.0-draft | 2026-05-04 | §5 streaming: recursive deep merge with a depth cap (A24); §7.4 Step 11 result contract. | #49 – #51 |
| 1.7.0-draft | 2026-05-04 | §6.1 / §6.2.1 compound ACL operators `$or` / `$not`; `validate()` runs Steps 1–5 and 7. | #46, #47 |
| 1.6.0-draft | 2026-03-29 – 2026-04-08 | §9.4–§9.14 Config Bus; §2.7 canonical ID maximum length raised to 192. | — |
| 1.5.0-draft | 2026-03-20 | §5.13 Display Overlay. | — |
| 1.4.0-draft | 2026-03-06 | Approval gate becomes pipeline Step 5; `Executor.validate()` preflight (§12.2, §12.8). | — |
| 1.3.0-draft | 2026-03-01 | §7 Approval System. | — |
| 1.2.0-draft | 2026-02-09 | §4.16 Strict Mode Export, §4.17 Export Profiles. | — |
| 1.1.0-draft | 2026-02-07 | §5.11 Function-based Module Definition, §5.12 External Schema Binding. | — |
| 1.0.0-draft | 2026-02-05 | Initial draft. | — |
