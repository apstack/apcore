# Durable input recovery contract

## Review decisions

An application opens an input request before admitting the effectful call. It persists the request first and then returns the host-level `InputRequiredError`. Reissuing the same business intent must reuse the request or a stable business operation key. A distinct request ID only deduplicates retries of that request. The SDK contract is opt-in. It leaves protocol draft revision 5, in-call Elicitation, and Phase B approval intact. It never snapshots a running pipeline, resumes a program counter, restores an authenticated identity from disk, or replays an arbitrary interrupted call.

A host uses `prepare_input_resume` (`prepareInputResume` in TypeScript) on a persisted record. It supplies the newly authenticated identity, the current caller ID and a trusted UTC clock. The helper reconstructs detached arguments and returns an `InputResume`. The host starts a fresh, ordinary Core call with those arguments. The host composes `InputResume.matches` into its post-validation policy for the protected module. The final policy verifies the selected module version and exact validated business arguments. ACL, current approval configuration, token scope, and all other policy decisions still apply. No path returns a stored effect result before the current invocation has satisfied those gates.

## Persisted and public data

| Record field | Rule |
| --- | --- |
| `request_id` | Exactly 32 lowercase ASCII hexadecimal characters. The host supplies an unpredictable ID and inserts it uniquely. IDs are correlators, not credentials. |
| `expires_at_ms` | Positive JSON safe integer, UTC Unix milliseconds. Integral decimal and exponent forms such as `2000.0` and `2e3` are valid. At `now_ms >= expires_at_ms`, an expired request is unavailable, including retry after completion. |
| `module_id`, `module_version` | Nonempty strings. The version is a specific, immutable effect contract, never a default or a range. The host changes the version when effect or approval-relevant behavior changes. |
| `caller_id` | Nonempty string or JSON null. Freeze this alongside the effective actor. |
| `owner` | Exactly `issuer`, `type`, and `id`, each a nonempty string identifying a direct authenticated principal. Delegated identities are outside this initial profile. Roles, scopes, and attributes come from current authentication. |
| `arguments` | JSON object accepted by Core's existing policy argument canonicalization. Must not contain top-level `input_request_id`, `answer`, or `_approval_token`. |

The persisted record is a closed object. The public error uses code `INPUT_REQUIRED`, message `Additional input is required`, and details `request_id` and `expires_at_ms` only. The host supplies UI prompts and answer schema separately. The error is not automatically retryable. Do not publish business arguments, identities, or approval tokens in this error.

Prepare takes `(record, answer, identity, caller_id, now_ms)` and adds `input_request_id` and `answer` to its detached business arguments. The answer may be any canonical JSON value, including null. The module's input schema checks the expected answer type. The helper reports `INPUT_RESUME_UNAVAILABLE` for unknown, malformed, expired or unauthorized records, and rejects invalid clock or unencodable submitted data before dispatch. The `InputResume` exposes an argument copy and the target module ID. `matches(policy_request, now_ms)` fails closed if the direct principal, caller, module, version, deadline or canonical validated arguments differ. Current roles, scopes, and attributes continue through the live governance checks. This comparison uses the existing post-validation canonical argument contract. The same check is safe to run in preflight. The host adds an optional fresh `_approval_token` only to a separate call argument copy when retrying the same approval after a pending response. Core binds it to the live call, never to an input request ID.

## Side-effect boundary

Persisting an input request does not start business work. A host runs any business mutation inside a transaction that checks the live request and expiry and uses `request_id` as a unique operation key. The mutation and completion record commit atomically. The completion records the canonical answer and result. An identical retry goes through current Core governance, then returns that result. A different answer for a completed request conflicts. If the process crashes before commit, the transaction rolls back; a crash after commit recovers the existing result. When an effect is external, the host needs a durable outbox and an independently deduplicating consumer or the destination's idempotency contract. Core supplies no general exactly-once guarantee for remote mutations.

The host installs the final guard on every execution entry for the protected module and composes it with existing policy. It does not enable a strategy that can skip actual ACL, approval or validation. Preparation and before-execution middleware must not perform the protected business effect. The transaction rechecks expiry immediately before its write to cover waiting and races after policy. Database permissions, retention, clock discipline, and handler durability belong to the host.

## Acceptance

The shared contract checks pending error serialization, authorization binding, exact version and arguments, expiry boundary, changed permissions, answer validation, fresh and scoped pending approval, crash/retry, and competing answers. Core tests cover three compatible SDK APIs and actual governed calls. The dual-repository acceptance uses real protocol dispatch plus a host-owned durable SQLite effect and early negative cases. Retain existing in-call interaction and approval behavior.

Run `python scripts/verify-durable-input.py` in Surfaces with matching local Core and MCP inputs. Its child processes cover repeated issuance, approval and ACL after restart, changes to the answer or module version, expiry in policy or at the write, process termination before commit, and concurrent identical and competing answers.
