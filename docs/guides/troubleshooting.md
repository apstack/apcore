---
description: "FAQ-style troubleshooting for common apcore issues — modules not discovered, unexpected ACL_DENIED, validation and streaming surprises — with an error-code table."
---

# Troubleshooting Guide

> **Type:** User guide. **Normative spec:** [PROTOCOL_SPEC §8](../spec/protocol-spec.md#8-error-handling-specification) Error Handling Specification.

The questions developers hit most often while building on apcore with the Python, TypeScript and Rust SDKs.

For the full error class hierarchy see [features/error-system.md](../features/error-system.md). For the conformance fixture index see [spec/conformance.md §8](../spec/conformance.md#8-conformance-test-fixtures).

---

## 1. Frequently Asked Questions

### 1.1 My module file exists but `client.list_modules()` doesn't show it. Why?

Core lists modules explicitly registered with its Registry. For disk-based
discovery, configure the Kit Toolkit's roots and register the discovered
modules with the same registry used by the client. Check ignored files,
the supported module export shape, and the canonical module ID. See
[Filesystem Discovery](../features/registry-system.md) and [Kit Toolkit](https://apcore-kit.apstack.org/toolkit/).

### 1.2 Why does a call return `ACL_DENIED` even when no rules match?

Because no rule matched: the ACL file's `default_effect: deny` then decides, which is the intended production behaviour. Add an explicit `allow` rule for that caller/target pair — see [ACL Configuration Guide § Troubleshooting](./acl-configuration.md#10-troubleshooting). Do not switch the default to `allow` to get past a denial; that turns every missing rule into a silent grant.

### 1.3 `validate()` says `valid: true` but `call()` then fails with `SCHEMA_VALIDATION_ERROR` — how?

Preflight checks whether the supplied input can pass the preview-safe stages
and can report which approval requirements apply. Execution validates the
actual input and the returned output. Compare the arguments and the module's
`output_schema` when preflight succeeds but the call returns a schema error.

### 1.4 Streaming module emits chunks but the merged result is wrong / fields disappear.

Chunks are combined with a recursive deep merge ([Cookbook — Streaming Modules § How chunks merge](./cookbook-streaming.md#3-how-chunks-merge)):

- **Arrays are replaced, not concatenated.** Re-emit the full list in each chunk, or give each item its own key.
- **`null` overwrites**; it does not delete the key.
- **Deep nesting.** At the configured merge cap, object keys are assigned at that level. Other values use the incoming value.
- **Final validation.** Inspect [stream completion](../features/streaming.md#observe-completion) for validation of the merged output.

### 1.5 Resuming an `APPROVAL_PENDING` call with `_approval_token` repeats ACL audit entries. Is that expected?

A resume starts a fresh invocation. Both authorization phases run again, and
the handler verifies the host-issued credential against the final binding.
Admission performs the single-use consumption. Use the public correlation
identifier to track approval and the privately supplied credential to resume.
See the [approval flow](./cookbook-approval-flow.md#3-phase-b-return-pending-resume-later).

### 1.6 Hot reload says it succeeded but my module's behavior didn't change.

1. **Was the change on disk before the reload?** Some editors delay saving.
2. **Did the loader see new code?** TypeScript loads the compiled `.js` — rebuild first. Rust modules are compiled into the binary; reloading cannot pick up source changes.
3. **Check the result of `system.control.reload_module`.** `RELOAD_FAILED` means the new code did not load (`details.reason` says why). `MODULE_RELOAD_CONFLICT` means both `module_id` and `path_filter` were passed; give exactly one.

### 1.7 My traces show spans but no `target_id`.

The application's tracer chooses which fields its spans carry. Include the
target module ID when creating host spans and pass the extracted
`traceparent` into `Context.create` to preserve the upstream trace. See
[Observability](../features/observability.md#w3c-trace-context-propagation).

### 1.8 `x-sensitive: true` field appears in plain text in my error message.

Redaction applies to **fields** — log record fields and the context's `redacted_inputs` / `redacted_output` — not to the text of an error message. If you build an exception message from a sensitive value, the value travels with the error to the caller and into any log line that prints the message. Build error messages without sensitive data; put identifiers you need for debugging into `details` under non-sensitive names.

### 1.9 My TypeScript SDK uses camelCase but my Python SDK uses snake_case in the same context — what's authoritative?

Both. Wire-format identifiers (Canonical IDs, schema property names, fixture fields) are language-agnostic `snake_case`. Each SDK's **method and property names** follow the host language: `addOutcomeObserver()` in TypeScript, `add_outcome_observer()` in Python and Rust. See [APCore Client — Language-Specific Adaptations](../features/apcore-client.md#language-specific-adaptations).

### 1.10 Where do I look first when something breaks?

1. Look the error code up in section 2.
2. Run `client.validate(module_id, inputs)` to separate pipeline failures from execution failures.
3. Attach Kit's `LoggingObserver` to log settled invocation records with redacted inputs and outputs — see [Cookbook — Tracing and Redacted Logs](./cookbook-observability.md).
4. Inspect `context.call_chain` to see where in the call tree the error came from.
5. Compare the behaviour against the relevant [conformance fixture](../spec/conformance.md#8-conformance-test-fixtures).

---

## 2. Error Code → Cause → Fix

Common codes. For the full list see [features/error-system.md](../features/error-system.md).

| Code | Likely cause | Fix |
|------|-------------|-----|
| `MODULE_NOT_FOUND` | Canonical ID typo, or the module was never registered or discovered | `client.list_modules()` lists registered IDs; see §1.1 |
| `MODULE_DISABLED` | The module was switched off at runtime (`client.disable()` / `system.control.toggle_feature`) | Enable the module in the Registry or through the Kit control plane |
| `MODULE_TIMEOUT` | The invocation exceeded the effective deadline | Check the module timeout, the call deadline, and inherited call limits |
| `MODULE_LOAD_ERROR` | The file failed to import/compile, or discovery found no (or several) module classes in it | `details` carries the reason; see §1.1 for what discovery accepts |
| `MODULE_EXECUTE_ERROR` | The module failed during execution | Inspect trusted local diagnostics and the settled invocation outcome |
| `DUPLICATE_MODULE_ID` | Two registrations or discovered files resolve to the same Canonical ID | Rename or move one of them |
| `MODULE_ID_CONFLICT` | Two classes in one multi-class file produce the same ID segment | Rename one class |
| `SCHEMA_VALIDATION_ERROR` | Inputs or output did not match `input_schema` / `output_schema` | The error's details list each failing path; fix the data or the schema |
| `SCHEMA_NOT_FOUND` | No schema file for the module under `schema.root`, or a `$ref` points at a missing file or outside the schemas directory | Check the path relative to `schema.root` |
| `SCHEMA_PARSE_ERROR` | Schema YAML/JSON is malformed | Validate the file; use JSON Schema Draft 2020-12 |
| `SCHEMA_CIRCULAR_REF` | A `$ref` → `$ref` chain re-enters itself without reaching a schema body ([PROTOCOL_SPEC §4.15](../spec/protocol-spec.md#4-schema-specification)) | Put a schema body (`properties` / `items`) in the chain, or remove the indirection |
| `SCHEMA_MAX_DEPTH_EXCEEDED` | `$ref` resolution went deeper than `schema.max_ref_depth` (default 32) | Flatten the reference chain, or raise `schema.max_ref_depth` (max 100) |
| `BINDING_FILE_INVALID` | A binding file is malformed, or its `schema_ref` file does not exist | `schema_ref` resolves relative to the binding file's directory |
| `BINDING_SCHEMA_INFERENCE_FAILED` | A binding with `auto_schema` targets a callable without enough type information | Add type hints to the callable, or give `input_schema` / `output_schema` / `schema_ref` explicitly |
| `ACL_DENIED` | No `allow` rule matched and the ACL file's `default_effect` is `deny`, or a `deny` rule matched | Add an `allow` rule — see §1.2 |
| `ACL_RULE_ERROR` | The ACL file is invalid: missing `callers`/`targets`/`effect`, unknown rule key, bad `effect` value or pattern array | Compare with [ACL Configuration Guide § Configuration Format](./acl-configuration.md#3-configuration-format) |
| `APPROVAL_DENIED` | The handler rejected the call, or the call requires approval and the strict gate has no handler | Inspect the decision or attach an approval handler |
| `APPROVAL_TIMEOUT` | The handler returned `timeout` | Back off before retrying; the same handler answers again |
| `APPROVAL_PENDING` | The approval decision is pending | Track the public correlation ID and obtain the resume credential through the host's trusted channel ([Cookbook — Approval-Gated Modules](./cookbook-approval-flow.md)) |
| `CALL_DEPTH_EXCEEDED` | The call chain is deeper than `executor.max_call_depth` (default 32) | Flatten the call graph, or raise the limit if the depth is intended |
| `CIRCULAR_CALL` | A module called itself, directly or through other modules | Break the cycle; move shared logic into a separate module |
| `CALL_FREQUENCY_EXCEEDED` | One module appears more than `executor.max_module_repeat` times (default 3) in a call chain | Restructure the calls, or raise the limit |
| `EXECUTION_CANCELLED` | The context's `CancelToken` was cancelled | Expected after `cancel()`; retry only with a new token ([Cookbook — Cooperative Cancellation](./cookbook-cancellation.md)) |

For codes not listed here:

- The error class in [features/error-system.md](../features/error-system.md) usually names the cause.
- Search the SDK source for the code string to find where it is raised.
- Many codes have a conformance fixture under `conformance/fixtures/` showing the expected behaviour.

---

## 3. Diagnostic Snippets

Enumerate registered modules:

=== "Python"

    ```python
    from apcore_kit.config import Config
    from apcore_kit.toolkit import create_discovery_registry

    registry = create_discovery_registry(config=Config.load("apcore.yaml"))
    module_ids = registry.list()
    print(len(module_ids), "modules discovered")
    for module_id in module_ids:
        print(module_id)
    ```

=== "TypeScript"

    ```typescript
    import { createApp } from 'apcore-kit/app';
    import { Config } from 'apcore-kit/config';

    const app = await createApp({ config: Config.load('apcore.yaml') });
    console.log(app.registry.list(), 'modules discovered');
    ```

=== "Rust"

    ```rust
    use std::{path::Path, sync::Arc};
    use apcore::ModuleError;
    use apcore_kit::{app::AppBuilder, config::Config};

    fn main() -> Result<(), ModuleError> {
        let config = Config::load_from_path(Some(Path::new("apcore.yaml")), None)?;
        let app = AppBuilder::new().with_config(Arc::new(config)).build()?;
        for module_id in app.registry.module_ids() {
            println!("{module_id}");
        }
        Ok(())
    }
    ```

Load `apcore.yaml` and print the effective configuration (loading validates it and raises on errors):

=== "Python"

    ```python
    from apcore_kit.config import Config

    config = Config.load("apcore.yaml")
    print(config.data)
    ```

=== "TypeScript"

    ```typescript
    import { Config } from 'apcore-kit/config';

    const config = Config.load('apcore.yaml');
    console.log(config.toJSON());
    ```

=== "Rust"

    ```rust
    use apcore::ModuleError;
    use apcore_kit::config::Config;
    use std::path::Path;

    fn main() -> Result<(), ModuleError> {
        let config = Config::load_from_path(Some(Path::new("apcore.yaml")), None)?;
        println!("{}", config.as_value());
        Ok(())
    }
    ```

---

## 4. When to file an issue

Open a GitHub issue at `apstack/apcore` if:

- Your SDK's behaviour contradicts the linked conformance fixture and the fix is not obvious.
- A normative requirement in PROTOCOL_SPEC is unclear or appears self-contradictory.
- You hit an error code with no documented cause and the SDK source isn't decisive.

For an SDK-specific issue, name the affected language and package version in the Core repository issue.

---

## See also

- [features/error-system.md](../features/error-system.md) — error class hierarchy and codes
- [spec/conformance.md](../spec/conformance.md) — conformance levels and fixture catalog
- [features/acl-system.md](../features/acl-system.md) — ACL rule evaluation, including `$or` / `$not`
- [PROTOCOL_SPEC §8](../spec/protocol-spec.md#8-error-handling-specification) — normative error specification
