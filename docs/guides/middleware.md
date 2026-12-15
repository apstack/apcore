---
description: "Migrate legacy middleware to typed 0.35 execution hooks."
---

# Migrate Middleware to Typed Hooks

Start with what the old middleware did and choose the corresponding [typed execution hook](../features/middleware-system.md). Each hook runs at a fixed point in the pipeline and receives only the data needed at that point.

| Previous behavior | 0.35 integration |
|---|---|
| Rewrite inputs in `before()` | Install a pure normalizer at assembly. Core validates the returned business inputs before argument-dependent authorization. |
| Authorize or reject a call | Supply an `Authorizer` for access rules. Use an `AdmissionGuard` for reversible in-process capacity limits. |
| Open or close an attempt resource | Supply a `ResourceFactory` or a `UnitOfWorkFactory`. Core owns cleanup and transaction settlement. |
| Replace an output in `after()` | Transform it in the business module, before the runtime validates it. |
| Log outcomes in `after()` and `on_error()` | Attach an outcome observer for telemetry. Supply an `AuditSink` if the host must acknowledge audit records. |
| Recover from an error or retry | Handle the settled outcome outside the executor. An eligible retry makes a new call through all gates. |

## Normalize inputs before validation

This local Python example trims a supplied email address before schema validation. The normalizer returns the full business-input map and leaves other capabilities and invalid input types alone so that their normal validation still applies.

```python
from apcore import APCore, APCoreOptions, capability


def trim_email(module_id, inputs, _context):
    email = inputs.get("email")
    if module_id == "accounts.lookup" and isinstance(email, str):
        return {**inputs, "email": email.strip()}
    return inputs


@capability(id="accounts.lookup")
def lookup(email: str) -> dict[str, str]:
    """Return the email address supplied for lookup."""
    return {"email": email}


client = APCore(options=APCoreOptions(normalizers=(trim_email,)))
client.register(lookup)
try:
    assert client.call("accounts.lookup", {"email": " alice@example.com "}) == {
        "email": "alice@example.com"
    }
finally:
    client.close()
```

The same assembly options are `normalizers` on the TypeScript client and `GovernedConfig.normalizers` in Rust. Use the [Extension System](../features/extension-system.md) for the corresponding client or executor assembly.

## Observe a settled outcome

Use the [outcome observer registration API](../features/middleware-system.md#outcome-observers) with an opt-in [usage observer](../features/metrics-and-usage.md#usage-collector) or [error history observer](../features/error-history.md). These observers maintain bounded in-memory summaries. Use host logging or Kit Ops for exporting telemetry.

The [v0.34.1 guide](https://github.com/apstack/apcore/blob/v0.34.1/docs/guides/middleware.md) documents the previous middleware API.
