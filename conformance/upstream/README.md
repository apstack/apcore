# Draft 2020-12 module conformance

The upstream suite is pinned in [known_differences.json](known_differences.json) and in the [CI workflow](../../.github/workflows/upstream-json-schema.yml). The matrix runs all 2,374 upstream cases through input validation and output validation, including the optional cases. Every result also checks whether the module body ran at the expected stage.

Objects with a self-contained schema use the original declaration. Scalar or array instances, boolean schemas, and cases that need external resources use an object envelope with a `subject` property. The runner bundles the required upstream remote resources into `$defs` so schema validation can remain in memory. The standard metaschema references are left intact to exercise each SDK's default resource support.

The report retains the original upstream expectation and the apcore contract comparison. All three runners use governed module execution. The optional format assertions are exercised under apcore's annotation semantics. A format alone cannot make an otherwise valid module call fail. The exact remaining case IDs, directions, and observed outcomes are pinned for each SDK. CI fails on new differences and on stale entries that no longer reproduce. Each job uploads the full JSON report.

## Run locally

Prepare the selected SDK as usual, with the Python package installed or the TypeScript package built. For Rust, the checker builds and calls the test runner. Use an upstream checkout at the pinned revision, then run from the repository root:

```sh
python conformance/upstream/check.py --suite /path/to/JSON-Schema-Test-Suite --sdk python --report /tmp/apcore-python.json
python conformance/upstream/check.py --suite /path/to/JSON-Schema-Test-Suite --sdk typescript --report /tmp/apcore-typescript.json
python conformance/upstream/check.py --suite /path/to/JSON-Schema-Test-Suite --sdk rust --report /tmp/apcore-rust.json
```

## Portability boundaries

| Area | apcore contract and disposition |
|---|---|
| Standard metaschema references | The SDKs resolve the standard Draft 2020-12 metaschema in memory. TypeScript ships the standard metaschema and vocabulary metaschemas as local resources. Resolving one of these resources preserves apcore's format annotation semantics. |
| Custom `$vocabulary` | The portable profile covers the standard dialect and documented apcore extensions. A custom metaschema may remove standard vocabularies or request other keyword semantics, which the three SDKs do not implement consistently. Keep this an explicit profile limit. A future custom-dialect contract needs a shared vocabulary registry and a typed rejection for required vocabularies it cannot interpret. |
| Mixed-draft references | The portable profile covers Draft 2020-12 resources. Mixed-draft evaluation is outside that profile and tracked separately as optional compatibility. A host that imports older schemas can normalize them before registration and report any conversion that changes validation behavior. |
| Large numbers in governed inputs | The [canonical argument digest](../../docs/spec/0.35-core-contracts.md#24-immutable-invocation-snapshot-and-lossless-canonical-digest) requires lossless cross-language encoding. Integral values outside the JavaScript safe-integer range and unencodable numeric values fail with `POLICY_EVALUATION_ERROR` before the module body runs. CI asserts that result separately from the upstream schema verdict. |

Review the report before updating the pinned outcomes.
