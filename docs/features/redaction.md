---
description: "How apcore keeps secrets out of logs and captured inputs/outputs: x-sensitive schema fields, obs.redaction.* key and value rules, defaults, and where they apply."
---

# Redaction

> **Normative spec:** [protocol-spec §10.6 Sensitive Data Redaction](../spec/protocol-spec.md#106-sensitive-data-redaction) and [§10.6.1 Configured Redaction Rules](../spec/protocol-spec.md#1061-configured-redaction-rules-obsredaction). This page explains how the rules behave and how to configure them.

A value is replaced by the marker `***REDACTED***` when **any** of three independent rules matches it:

| Rule | Matches | Configured by |
|---|---|---|
| `x-sensitive` | a field whose schema marks it `x-sensitive: true` | the module's input/output schema |
| `sensitive_keys` | a field whose **name** matches an entry | `obs.redaction.sensitive_keys` |
| `regex_patterns` | a **string value** that matches a pattern | `obs.redaction.regex_patterns` |

The same rules apply to structured logs and to the inputs and outputs the executor captures for audit — see [Where redaction applies](#where-redaction-applies). Five correlation fields are never redacted (see [Protected fields](#protected-fields)).

## Schema annotation: `x-sensitive`

Local `$ref` pointers and in-document resource IDs/anchors retain their sensitivity
under the effective schema draft. Reference cycles terminate per data node without
fetching network or file schemas. Literal values and unknown vocabulary cannot
declare resources or shadow schema anchors. Draft 2020-12 positional `prefixItems`
and Draft-07/2019-09 tuple `items` use their own positions and tails. The public
redaction utility preserves its object root while replacing sensitive nested
fields, and does not mutate the data or schema passed by the caller.

Mark a field in the module's schema and its value is redacted wherever the executor captures that schema's data. Nested objects are followed, and so are the branches of `anyOf` / `oneOf` / `allOf`: a field is redacted when any branch of its schema marks it, which covers an optional field (`Secret | None`). An array whose `items` are marked has every element redacted. `null` values stay `null`. The algorithm is [A13 `redact_sensitive`](../spec/algorithms.md#a13-redact_sensitive-sensitive-data-redaction).

```json
{
  "type": "object",
  "properties": {
    "username": { "type": "string" },
    "password": { "type": "string", "x-sensitive": true },
    "card": {
      "type": "object",
      "properties": { "number": { "type": "string", "x-sensitive": true } }
    }
  }
}
```

With these inputs, the captured invocation snapshot holds `{"username": "alice", "password": "***REDACTED***", "card": {"number": "***REDACTED***"}}`. The module itself still receives the real values. See [Schema System](./schema-system.md) for other `x-` annotations.

## Configured rules (`obs.redaction.*`)

| Key | Type | Default | Meaning |
|---|---|---|---|
| `obs.redaction.sensitive_keys` | list of strings | the [default list](#default-sensitive_keys) | Field-name rules |
| `obs.redaction.regex_patterns` | list of strings | `[]` | Regular expressions tested against string values |
| `obs.redaction.max_regex_scan_length` | integer | `65536` | UTF-8 byte limit for a value before regex matching |
| `obs.redaction.replacement` | string | `***REDACTED***` | The marker written in place of a redacted value |

```yaml
# apcore.yaml
apcore:
  version: "1.0.0"

obs:
  redaction:
    sensitive_keys: ["password", "*token*", "api_key", "authorization"]
    regex_patterns:
      - "^Bearer\\s+\\S+$"
      - "^sk-[A-Za-z0-9]{20,}$"
    replacement: "***REDACTED***"
```

The namespace is `obs.redaction`; `observability.redaction.*` is not a declared key.

### Matching `sensitive_keys`

Each entry is interpreted by its own spelling:

| Entry contains | Treated as | Compared with |
|---|---|---|
| `*` or `?` | a glob pattern ([A25](../spec/algorithms.md#a25-match_glob-portable-glob-matching)), anchored to the whole name | the field name, lowercased |
| neither | a substring | the normalized field name |

- Both kinds are **case-insensitive**, and the pattern is folded as well as the name — `*Token*` matches `access_token`.
- Substring comparison normalizes both sides: lowercase, with `-` and whitespace treated as `_`, and camelCase split, so `X-API-Key`, `api-key` and `apiKey` all match the entry `api_key`.
- A glob must match the **entire** name, so `token*` and the bare substring entry `token` behave differently (table below).
- `[`, `]`, `{`, `}` and `\` are literal characters, never a character class. `[!p]assword` has no `*` or `?`, so it is a substring entry that matches only a name containing that literal text.
- An empty entry is ignored.

| Entry | Redacts | Leaves alone |
|---|---|---|
| `token` | `token`, `access_token`, `X-Token-Id` | `tok` |
| `api_key` | `api_key`, `X-API-Key`, `apiKey` | `api` |
| `token*` | `token_id` | `access_token` (anchored) |
| `*secret*` | `client_secret`, `SecretValue` | `secrecy` |
| `_secret_*` | `_secret_token` | `x_secret_token` (anchored) |

### Default `sensitive_keys`

When `obs.redaction.sensitive_keys` is absent or `null`, every SDK uses this list (D-54, pinned by `conformance/fixtures/sensitive_keys_default.json` and `https://github.com/apstack/apcore-kit/blob/main/schemas/apcore-config.schema.json`):

```text
_secret_*  password  passwd  secret  token  api_key  apikey  apiKey
access_key  private_key  authorization  auth  credential  cookie  session  bearer
```

- A configured list **replaces** the default; it is not merged. To extend the defaults, write them out alongside your own entries.
- `sensitive_keys: []` turns the name rule off entirely — including `_secret_*`, which is simply the first default entry. `x-sensitive` and `regex_patterns` still apply.
- The SDK constants are `_DEFAULT_OBS_REDACTION_SENSITIVE_KEYS` (Python), `DEFAULT_REDACTION_FIELD_PATTERNS` (TypeScript) and `DEFAULT_SENSITIVE_KEYS` (Rust).

### Matching `regex_patterns`

- Each pattern is searched for anywhere in the value (**unanchored**) and **case-insensitively**; write `^…$` to require a whole-value match.
- Only **string** values are tested. Numbers, booleans, `null`, objects and arrays are never converted to strings to be tested; objects and arrays are walked, so a string inside them is still tested at its own position.
- With a regex rule active, a string above the configured byte limit uses the
  replacement marker. A string exactly at the limit still goes through matching.
- Keep patterns inside the portable subset of [§9.2.3](../spec/protocol-spec.md#923-pattern-valued-values) — no lookaround, no backreferences, no inline flag groups such as `(?i)` — so they mean the same thing in all three SDKs.
- A pattern that does not compile is reported when the configuration is read (naming the pattern and the engine's error) and redacts nothing. It is never silently dropped.

!!! warning "Numeric secrets need a name rule"
    `^[0-9]{12,19}$` catches `{"pan": "4111111111111111"}` but not `{"pan": 4111111111111111}` — a number is never tested. Match such fields by name (`sensitive_keys: ["pan"]`), which works whatever the value's type, or keep them as strings.

## Protected fields

These correlation fields are never redacted by `sensitive_keys` or `regex_patterns`, at any depth, whatever the rules say:

```text
trace_id   span_id   caller_id   module_id   target_id
```

Without them a log line cannot be correlated with its trace, which is exactly what an incident investigation needs. The exemption covers the field's own value only: an object reached through a protected key is still walked, and secrets inside it are still redacted.

## Where redaction applies

Core applies schema and configured redaction to the validated invocation snapshot used for approval and audit, and to the output snapshot after validation. Observer middleware receives the redacted values. The module itself receives business inputs.

Kit applies corresponding rules to structured logs through `ContextLogger` and `ObsLoggingMiddleware`. See the [Kit observability reference](https://github.com/apstack/apcore-kit/blob/main/docs/spec/observability.md) for log configuration. A host can compile the YAML settings above into typed Core settings and use the same rules in its log adapter.

For each field the protected-field check comes first, then the name rule, then the value rule for strings. The walk recurses into object and array values. The [default list](#default-sensitive_keys) applies when the host supplies no rules.

## RedactionConfig API

Use the in-memory redaction utility to apply custom rules to a JSON-shaped object.

=== "Python"
    ```python
    from apcore.utils.redaction import redact_sensitive

    value = {"password": "example", "note": "Bearer example", "trace_id": "t1"}
    redacted = redact_sensitive(
        value,
        {},
        sensitive_keys=("password",),
        regex_patterns=(r"^Bearer\s+\S+$",),
    )
    assert redacted == {"password": "***REDACTED***", "note": "***REDACTED***", "trace_id": "t1"}
    ```

=== "TypeScript"
    ```typescript
    import { createRedactionRules, redactSensitive } from "apcore-js";

    const rules = createRedactionRules({
      fieldPatterns: ["password"],
      valuePatterns: [/^Bearer\s+\S+$/],
    });
    const value = { password: "example", note: "Bearer example", trace_id: "t1" };
    console.log(redactSensitive(value, {}, rules));
    ```

=== "Rust"
    ```rust
    use apcore::executor::redact_sensitive_with;
    use apcore::RedactionConfig;
    use serde_json::json;

    fn main() -> Result<(), Box<dyn std::error::Error>> {
        let rules = RedactionConfig::builder()
            .sensitive_keys(["password"])
            .value_patterns([r"^Bearer\s+\S+$"])
            .try_build()?;
        let value = json!({"password": "example", "note": "Bearer example", "trace_id": "t1"});
        let redacted = redact_sensitive_with(&value, &json!({}), Some(&rules));
        assert_eq!(redacted["password"], "***REDACTED***");
        assert_eq!(redacted["note"], "***REDACTED***");
        assert_eq!(redacted["trace_id"], "t1");
        Ok(())
    }
    ```

## See also

- [Observability](./observability.md) — `ContextLogger` and `ObsLoggingMiddleware`
- [Core Executor](./core-executor.md) — the pipeline steps that capture `redacted_inputs` / `redacted_output`
- [Context Object](./context-object.md) — `redacted_inputs`, `redacted_output`
- [Error History](./error-history.md) — records built from redacted data
