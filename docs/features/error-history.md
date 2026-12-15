---
description: "Record a bounded in-memory history of Core errors and deduplicate them by fingerprint."
---

# Error History

!!! info "0.35 Architecture Transition"
    Error history lives under Core's `perception` namespace. The [v0.34.1 Error History page](https://github.com/apstack/apcore/blob/v0.34.1/docs/features/error-history.md) describes the earlier storage and configuration APIs. See the [migration ledger](../spec/0.35-migration-ledger.md).

## How it works

`ErrorHistory` groups errors by the fingerprint of their code, module ID, and normalized message. Repeated errors increment the count and update the most recent observation time. The collector evicts the least recently seen entries when it reaches capacity. Snapshots expose counts and first and last observation times in monotonic milliseconds. Their types are provisional. See the [Core perception contract](../spec/0.35-core-contracts.md#6-pure-memory-perception-decoupling-contract).

## Configuration

Construct a history with a finite capacity and attach its Step 11 outcome observer to the client or executor if you want to collect observed invocation failures automatically. An application can record other errors directly. The history keeps records in process memory. For host-managed reporting, see [Kit observability](https://apcore-kit.apstack.org/spec/observability/).

## API

| Operation | Python | TypeScript | Rust |
|---|---|---|---|
| Set capacity | `ErrorHistory(max_entries=1000)` | `new ErrorHistory({ maxEntries: 1000 })` | `ErrorHistory::new(1000, None)` |
| Record an occurrence | `record(code, module_id, message)` | `record(code, moduleId, message)` | `record(code, module_id, message, None)` |
| List retained entries | `entries()` | `listEntries(moduleId?)` | `list_entries(module_id)` |
| Clear | `clear()` | `clear()` | `clear()` |

## Example

=== "Python"
    ```python
    from apcore import APCore
    from apcore.perception import ErrorHistory, ErrorHistoryObserver

    history = ErrorHistory(max_entries=1000)
    for order_id in (48213, 48214):
        history.record("MODULE_EXECUTE_ERROR", "orders.submit", f"Order {order_id} failed")

    [entry] = history.entries()
    assert entry.count == 2
    client = APCore()
    client.add_outcome_observer(ErrorHistoryObserver(history))
    ```

=== "TypeScript"
    ```typescript
    import { APCore } from "apcore-js";
    import { ErrorHistory, ErrorHistoryObserver } from "apcore-js/perception";

    const history = new ErrorHistory({ maxEntries: 1000 });
    for (const orderId of [48213, 48214]) {
      history.record("MODULE_EXECUTE_ERROR", "orders.submit", `Order ${orderId} failed`);
    }

    const [entry] = history.listEntries("orders.submit");
    console.assert(entry.count === 2);
    const client = new APCore();
    client.addOutcomeObserver(new ErrorHistoryObserver(history));
    ```

=== "Rust"
    ```rust
    use std::sync::Arc;

    use apcore::perception::{ErrorHistory, ErrorHistoryObserver};
    use apcore::APCore;

    let history = Arc::new(ErrorHistory::new(1000, None));
    for order_id in [48213, 48214] {
        history.record("MODULE_EXECUTE_ERROR", "orders.submit", format!("Order {order_id} failed"), None);
    }

    assert_eq!(history.list_entries(Some("orders.submit"))[0].count, 2);
    let client = APCore::in_memory();
    client.add_outcome_observer(Arc::new(ErrorHistoryObserver::new(history)));
    ```

See [outcome observer registration](./middleware-system.md#outcome-observers) for how the executor delivers settled telemetry.

## Error fingerprinting

The fingerprint makes the same logical error collapse into one entry — across repeated occurrences and across SDKs:

```text
fingerprint = lowercase_hex( SHA-256( error_code + ":" + module_id + ":" + normalize_message(message) ) )
```

`normalize_message` is exactly these five steps, in this order:

```text
1. UUIDs (8-4-4-4-12 hex, hyphenated)                      -> <UUID>
2. ISO 8601 dates / date-times, with optional fraction
   and Z or ±HH:MM offset                                  -> <TIMESTAMP>
3. Runs of 4 or more digits between word boundaries        -> <ID>
4. Trim leading and trailing whitespace
5. Lowercase the whole string (placeholders included)
```

The order matters: timestamps are replaced before integers, because step 3 would otherwise consume the four-digit year and step 2 would no longer match. Step 3 requires a word boundary on both sides, so digits glued to letters (`30000ms`) are left as they are.

| Input | Normalized |
|---|---|
| `Order 48213 failed at 2026-09-16T10:30:00Z (request a1b2c3d4-e5f6-7890-abcd-ef1234567890)` | `order <id> failed at <timestamp> (request <uuid>)` |
| `timed out after 30000ms` | `timed out after 30000ms` |

- Errors that differ only in UUIDs, timestamps or long numbers share a fingerprint.
- Different error codes never share one, even with identical messages; neither do different modules.
- The call site (stack frame) is deliberately not an input: frame identities differ between Python, V8 and Rust, and including one would give the same error a different fingerprint in each SDK.

Every SDK exports the two functions, so you can compute a fingerprint without recording anything. With the input above and code `MODULE_EXECUTE_ERROR` in module `executor.orders.submit`, all three return `dba777e10f3022e9eeb69b9b9943b4f76eedecd489bfa57d9bd1eaa00c5f3742`.

=== "Python"
    ```python
    from apcore.perception import compute_fingerprint, normalize_message

    message = "Order 48213 failed at 2026-09-16T10:30:00Z (request a1b2c3d4-e5f6-7890-abcd-ef1234567890)"
    print(normalize_message(message))  # order <id> failed at <timestamp> (request <uuid>)
    print(compute_fingerprint("MODULE_EXECUTE_ERROR", "executor.orders.submit", message))
    ```

=== "TypeScript"
    ```typescript
    import { computeErrorFingerprint, normalizeErrorMessage } from "apcore-js/perception";

    const message =
      "Order 48213 failed at 2026-09-16T10:30:00Z (request a1b2c3d4-e5f6-7890-abcd-ef1234567890)";
    console.log(normalizeErrorMessage(message)); // order <id> failed at <timestamp> (request <uuid>)
    console.log(computeErrorFingerprint("MODULE_EXECUTE_ERROR", "executor.orders.submit", message));
    ```

=== "Rust"
    ```rust
    use apcore::perception::{compute_error_fingerprint, normalize_message};

    fn main() {
        let message = "Order 48213 failed at 2026-09-16T10:30:00Z (request a1b2c3d4-e5f6-7890-abcd-ef1234567890)";
        println!("{}", normalize_message(message)); // order <id> failed at <timestamp> (request <uuid>)
        println!("{}", compute_error_fingerprint("MODULE_EXECUTE_ERROR", "executor.orders.submit", message));
    }
    ```
