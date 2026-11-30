# Atlas artifact reference contract review

Status: implementation contract for an opt-in candidate. Protocol 2.0.0 draft revision 5 remains authoritative. The review uses the MCP byte store and A2A hosted-link pilots and the existing validation and durability boundaries.

## Decisions

| Review question | Decision |
| --- | --- |
| What crossed both adapters in the pilot? | An opaque ID scoped by authenticated authority. MCP serves bytes, while A2A projects a host-issued link. `ArtifactRef` carries only ID, media type, and byte count. |
| Can a registry or schema validator prove the content exists? | Schema validation checks a declaration and the declared metadata synchronously. The host store proves existence, authorization, liveness, and immutable content at read time. |
| Where is the transport boundary? | Core never downloads a URL or loads a path for an artifact. URI construction, HTTP signing, caching, and transport error mapping belong to Surfaces and the host. |
| How is an existing module affected? | A declaration opts in through a reserved keyword. Untagged schemas and both existing opaque-string pilots keep their current behavior. No changes to the evaluator, ACL, approval, or execution order. |

## Wire shape

The [JSON Schema](../../schemas/artifact-ref.schema.json) defines a closed object with exactly `id`, `media_type`, and `size_bytes`.

- `id` is 1–128 ASCII characters from letters, digits, `_`, and `-`. It is opaque, scoped to the selected host store, and carries no authority.
- `media_type` is a canonical lowercase `type/subtype`. Each component starts with an ASCII letter or digit and has at most 127 characters. Remaining characters use the restricted name alphabet in [RFC 6838 §4.2](https://www.rfc-editor.org/rfc/rfc6838.html#section-4.2). Parameters, ranges, whitespace, and signed URLs are excluded from the wire shape.
- `size_bytes` is an integer between 0 and 9,007,199,254,740,991 inclusive. The range round-trips through JSON number APIs in all three SDKs. Boolean values are invalid.

## Schema assertions

The profile uses Draft 2020-12, also the default when `$schema` is omitted. All explicitly declared dialects along an assertion’s schema path must be Draft 2020-12. Both spellings of its meta-schema URI, with or without the empty fragment, are accepted. A legacy resource without assertions retains its native behavior. A malformed declaration fails as `SCHEMA_PARSE_ERROR`. Any of `x-artifact-ref`, `x-media-types`, or `x-max-bytes` applies the closed reference shape at that schema node. `x-artifact-ref` has the literal value `true`. `x-media-types` is a nonempty array of unique canonical media types and performs exact matching. `x-max-bytes` is an inclusive nonnegative safe-integer bound. The assertions compose with existing constraints. Optional fields use the existing JSON Schema optional-property behavior. To allow `null`, the constraint belongs in the object branch of the union. Declarations at ordinary schema positions, including properties, homogeneous items, and local definitions, retain the native JSON Schema branch and reference behavior.

In TypeScript, compose JSON Schema documents before calling `jsonSchemaToTypeBox`. An already converted artifact document is a complete validator with its own reference context. Embedding it as a native TypeBox child is rejected. Native TypeBox declarations can use artifact assertions directly without that conversion.

Prefer lowering to standard assertions in a validation-only schema. Preserve raw keywords in exported declarations. Skip data-valued keywords such as `examples`, `const`, `enum`, and `default` when looking for declarations. Reject malformed declarations as `SCHEMA_PARSE_ERROR`, including in unused definitions of opted-in schemas. An invalid instance uses the existing schema validation path and error model. Validation diagnostics for opted-in schemas never echo instance values. External schema retrieval remains disabled. Validation never asks a store or uses a URL. Start with JSON-compatible runtime values. Enforcement occurs at built-in input and output validation and the public validation entry points. Approval and policy ordering remain as specified by Core.

An output field can declare a reference to a PNG thumbnail with a 64 KiB limit.

```json
{
  "type": "object",
  "properties": {
    "thumbnail": {
      "type": "object",
      "x-artifact-ref": true,
      "x-media-types": ["image/png"],
      "x-max-bytes": 65536
    }
  },
  "required": ["thumbnail"]
}
```

## Host store

The SDK offers an async `ArtifactStore` interface. Its `read` method receives an opaque ID, the current trusted `Identity`, and `max_bytes`. Return the authorized immutable bytes and the authoritative `ArtifactRef`, or an absent result for unavailable, expired, unauthorized, or over-budget reads. Backend failures remain errors. Implementations enforce authorization and expiry for each call and bound reads before materializing bytes. Hosts can use separate stores for separate ID namespaces.

The SDK's `read_artifact` helper receives a validated reference, the current identity and a read limit (default 8 MiB). It rejects invalid or over-budget input before opening the store. It passes `min(limit, size_bytes)` to `read`, verifies metadata exactly equals the reference and verifies actual byte length. Missing or inconsistent objects return absent. Callers must pass identities derived from trusted authentication. An artifact ID never replaces authentication or the call's governance gates. Store implementations and all writes remain host-owned.

## Acceptance checks

1. All SDKs agree on the shared wire fixture, including zero bytes, excessive size, unsafe IDs, mixed-case types and wildcard/parameter rejection.
2. Built-in invocation rejects media/size violations before entering module code and rejects mismatched module output. Untagged behavior stays stable. Valid and invalid declaration positions agree across SDKs.
3. An unauthorized, expired, unavailable or mismatched read returns no bytes. Over-budget reads make no store request. The store receives the correct identity and byte bound.
4. A pilot sends one governed reference through the MCP and A2A wire entries and resolves it against one host-owned store. Existing deployments retain the opaque-string pilot and existing transport guardrails.
