# Durable input before a side effect

A delivery job needs a choice of destination before anything is recorded for
dispatch. The host stores the prompt in SQLite and returns to the caller. On a
later request, even in a new process, it validates the answer and starts a fresh
APCore invocation with the authenticated caller's current identity. The
application owns the two calls and the database.

```python
host = DurableInput(database_path, approval_handler=review_service)
try:
    prompt = host.request(authenticated_principal, "job-117", ttl_seconds=60)
    # In a later request or process, construct the host again with the same database.
    delivery = host.answer(authenticated_principal, prompt["request_id"], "north")
finally:
    host.close()
```

The host authenticates each ingress request before constructing `Identity`.
It must obtain the issuer, identity type, subject and roles from verified
claims. These values never come from answer arguments. This example accepts
direct identities with an issuer and binds a prompt to the exact issuer,
identity type and subject. The request ID identifies a row and carries no
authority. APCore checks the current `dispatcher` role for both operations
and independently requires approval for the answer, including retries.

The prompt exposes a request ID, allowed choices and a UTC Unix expiry in
seconds. A repeated request with the same principal and job key returns the
original prompt and expiry. Use a new job key to start a new attempt after
expiry. A pending request expires at `now >= expires_at`, including when the
approval check finishes after the deadline. After completion, the same answer
can recover the existing result past the prompt expiry while its row is retained,
subject to the current ACL and approval. A different answer conflicts with the
recorded choice.

The delivery row is both the business effect and the durable completion record.
SQLite serializes competing writers with `BEGIN IMMEDIATE`, rechecks the prompt
under the write lock and commits a single row keyed by request ID. A failed
transaction allows a retry. A retry after a committed transaction returns the
same result. These guarantees apply to the single SQLite effect. External
effects need their own idempotency mechanism, such as an outbox committed with
the result and a consumer that deduplicates by request ID. A deployed host also
owns storage access controls, row retention and clock management. The verifier
uses an approval handler that returns a decision during the invocation itself.
A separate pending approval flow would use APCore's approval token contract
and a durable approval handler in addition to this input store.

This prompt-and-answer flow uses existing APCore ACL and approval interfaces.
Its request and error names are local to the example. See the
[Durability Boundary](../../../docs/spec/design-durability-boundary.md) for
the invocation contract.

## Verify

Use Python 3.11 or newer with a compatible APCore wheel in a virtual environment.

```sh
python -m pip install "$APCORE_WHEEL"
python verify.py
```

The verifier uses a temporary SQLite file, separate Python processes and a
local test reviewer. It checks that no delivery exists before authorized input,
then exercises expiry, identity binding, revocation, approval, duplicate and
competing answers, and retry after a forced transaction rollback.
