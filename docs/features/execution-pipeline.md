---
description: "The fixed governed execution sequence and its validation, streaming, and trace APIs."
---

# Execution Pipeline

Core enforces a fixed 11-step policy enforcement pipeline. The sequence is the same for all SDKs. The runtime owns dispatch, output validation, settlement, and cleanup. The [0.35 Core Contracts](../spec/0.35-core-contracts.md#23-normative-pep-execution-sequence) define the order and requirements.

| Step | Responsibility |
|---|---|
| 1. Context creation | Establish the caller frame and call-chain limits. Extract any approval resume credential from business inputs. |
| 2. Module lookup | Resolve the module, version slot, generation, and effective governance annotations. |
| 3. Pre-execution authorization | Evaluate the caller and target before revealing input validation or disabled state. |
| 4. Input normalization | Run configured, pure normalizers on detached business inputs. |
| 5. Input validation | Validate the input schema and create the detached invocation snapshot and canonical argument digest. |
| 6. Post-validation authorization | Evaluate policies that depend on validated inputs. A denial ends the attempt. |
| 7. Approval verification | Merge approval requirements and verify any supplied resume credential without consuming it. A pending approval ends this attempt. |
| 8. Dispatch admission | Acquire reversible in-memory permits, resolve audit intent, then verify the admission conditions and atomically consume any required credential and acquire the execution lease. |
| 9. Execution | Acquire scoped resources, optionally open one unit of work for a unary call, and dispatch once. |
| 10. Output validation | Validate and redact output. If a unit of work is active, Core owns its commit or rollback. |
| 11. Settlement | Settle audit and the public outcome. Notify read-only observers and release attempt-owned resources after execution finishes. |

## Validation and dry runs {#validate-and-dry-runs}

Use `validate` (Python also provides `validate_async`) to check whether an invocation can proceed. Preflight runs the applicable pure gates and computes the effective approval requirement without requesting or consuming an approval. A module's preflight or preview hook can only run after the applicable authorization and validation gates succeed. Calling `validate` never dispatches the module's business operation.

## Streaming and resume

A stream completes admission before the producer runs. The execution lease stays with that invocation until the producer actually stops, even if the caller has stopped consuming. Observe terminal settlement through the [stream completion API](./streaming.md). An approval resume starts a fresh attempt at Step 1 and rechecks the applicable gates. A host retry driver also starts a fresh attempt after checking the settled outcome.

## Introspection

| Operation | Python | TypeScript | Rust |
|---|---|---|---|
| Describe the configured sequence | `executor.describe_pipeline()` | `executor.describePipeline()` | `executor.describe_pipeline()` |
| Invoke and retrieve a trace | `executor.call_with_trace(id, inputs)` or `await executor.call_async_with_trace(id, inputs)` | `await executor.callWithTrace(id, inputs)` | `executor.call_with_trace(id, inputs, None, None).await` |

The description identifies the governed pipeline and its steps. A successful traced invocation returns its output and a `PipelineTrace`; it runs through the same governance gates as an ordinary call.

<span id="executionstrategy"></span>
<span id="preset-strategies"></span>

## Migrating from 0.34

Configurable strategies, custom steps, and per-step middleware belonged to the 0.34 pipeline. Migrate each integration to a [typed execution hook](./middleware-system.md) or a host-side workflow. For the earlier API, see the [v0.34.1 pipeline guide](https://github.com/apstack/apcore/blob/v0.34.1/docs/features/execution-pipeline.md) and the [migration ledger](../spec/0.35-migration-ledger.md).
