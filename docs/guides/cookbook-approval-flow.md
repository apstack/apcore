---
description: "Cookbook: approval-gated modules with an ApprovalHandler — decide immediately (Phase A) or return pending and resume later with _approval_token (Phase B)."
---

# Cookbook — Approval-Gated Modules

> **Type:** User cookbook. **Normative spec:** [PROTOCOL_SPEC §7](../spec/protocol-spec.md#7-approval-system). Feature reference: [features/approval-system.md](../features/approval-system.md).

End-to-end recipe: a module that must be signed off before it runs, served by an `ApprovalHandler`. Phase A decides during the call. Phase B returns a pending decision and a later invocation can carry the credential delivered by the host.

## When to use this pattern

- The module does something that needs human or policy review: refunds, deletions, broadcast emails, infrastructure changes.
- You want the check enforced by the executor, where a caller cannot skip it.
- You need an audit trail of who approved what.

## When NOT to use this pattern

- Checks that need no human: use input schema constraints or the module's `preflight()`.
- "May this caller use this module at all?" is an ACL question ([ACL Configuration Guide](./acl-configuration.md)). The ACL check runs before the approval gate.
- Rate limiting belongs in the host or a typed AdmissionGuard.

---

## 1. Mark the module

`requires_approval` in the module's annotations makes the approval gate stop the call. The gate also fires when an ACL rule says `approval: required` or an `ExecutionPolicy` with `gate_destructive` matches a destructive module — see [features/approval-system.md](../features/approval-system.md).

=== "Python"
    ```python
    from apcore import APCore
    from apcore.context import Context

    client = APCore()


    @client.module(
        id="finance.refund",
        description="Issue a refund (requires approval)",
        annotations={"requires_approval": True},
    )
    def refund(order_id: str, amount_cents: int, reason: str, context: Context) -> dict:
        # Only reached once the approval gate has let the call through.
        return {"refund_id": f"rf_{order_id}"}
    ```

=== "TypeScript"
    ```typescript
    import { Type } from '@sinclair/typebox';
    import { APCore, createAnnotations } from 'apcore-js';

    const client = new APCore();

    client.module({
      id: 'finance.refund',
      description: 'Issue a refund (requires approval)',
      annotations: createAnnotations({ requiresApproval: true }),
      inputSchema: Type.Object({
        order_id: Type.String(),
        amount_cents: Type.Integer({ minimum: 1 }),
        reason: Type.String(),
      }),
      outputSchema: Type.Object({ refund_id: Type.String() }),
      // Only reached once the approval gate has let the call through.
      execute: async (inputs) => ({ refund_id: `rf_${inputs.order_id as string}` }),
    });
    ```

=== "Rust"
    ```rust
    use apcore::{Context, Module, ModuleAnnotations, ModuleError};
    use async_trait::async_trait;
    use serde_json::{json, Value};

    struct RefundModule;

    #[async_trait]
    impl Module for RefundModule {
        fn input_schema(&self) -> Value {
            json!({
                "type": "object",
                "properties": {
                    "order_id":     {"type": "string"},
                    "amount_cents": {"type": "integer", "minimum": 1},
                    "reason":       {"type": "string"}
                },
                "required": ["order_id", "amount_cents", "reason"]
            })
        }

        fn output_schema(&self) -> Value {
            json!({"type": "object", "properties": {"refund_id": {"type": "string"}}})
        }

        fn description(&self) -> &str {
            "Issue a refund (requires approval)"
        }

        // The approval gate reads the module's own annotations.
        fn annotations(&self) -> ModuleAnnotations {
            ModuleAnnotations {
                requires_approval: true,
                ..Default::default()
            }
        }

        async fn execute(&self, inputs: Value, _ctx: &Context<Value>) -> Result<Value, ModuleError> {
            // Only reached once the approval gate has let the call through.
            let order_id = inputs["order_id"].as_str().unwrap_or_default();
            Ok(json!({"refund_id": format!("rf_{order_id}")}))
        }
    }
    ```

To confirm a module is gated, run a preflight: `validate()` reports the effective requirement as `requires_approval` (`requiresApproval` in TypeScript).

## 2. Phase A — decide during the call

Install an explicit `ApprovalHandler` when constructing the governed client or
entry. The handler decides in `request_approval`. An approved decision lets
the executor proceed through final admission. A refusal or timeout produces
`APPROVAL_DENIED` or `APPROVAL_TIMEOUT` with a safe public decision summary.
The Golden Path examples show constructor wiring in
[Python](https://github.com/apstack/apcore/tree/main/examples/python/golden-path),
[TypeScript](https://github.com/apstack/apcore/tree/main/examples/typescript/golden-path)
and [Rust](https://github.com/apstack/apcore/tree/main/examples/rust/golden-path).

## 3. Phase B — return `pending`, resume later

Store the request's complete binding, decision, expiry, audit gate and
consumption state in a host approval store. Return a pending decision with a
public non-redeemable correlation identifier when available. The host sends
the original requester any redeemable credential through its trusted
approval channel.

On resumption, `verify_approval` reads the current grant without changing it.
During admission, `consume_approval` compares the final binding and current
partition epoch and commits consumption once. With required audit,
`ApprovalAuditCoordinator` confirms the acknowledged pending outcome before
the grant becomes redeemable, independently of the human decision. See
[Core Contracts §2.5](../spec/0.35-core-contracts.md#25-merged-approval-gate-single-use-credentials-and-mutation-integrity)
and [Durability Boundary](../spec/design-durability-boundary.md).

## 4. What happens when no handler is attached

The default approval gate returns `APPROVAL_DENIED` before running a module
that requires approval when the host has no `ApprovalHandler`. Destructive
modules also require approval by default. Attach the handler in code to
process those requests. Review the running gate and the modules it covers
with the Executor's governance report.

### Deploying a scoped approval handler

Use the same registry namespace only where the bound registration and its
generation are known to be continuous. Expire historic grants that lack the
required binding or safe audit state. For a durable store, verify the full
pending-to-resume path across a restart, then verify revocation and repeated
consumption against a harmless module before routing existing approvals.

## 5. Pitfalls

| Pitfall | Required behavior |
| --- | --- |
| An approval handler is absent | Governed execution rejects an approval-required call or resume credential with `APPROVAL_DENIED`. |
| A caller receives `APPROVAL_PENDING` | Use the public correlation ID to track the decision. Obtain the resume credential through the trusted host channel. |
| The pending audit confirmation is indeterminate | Reconcile the durable approval and audit records. Core returns `AUDIT_PRE_DISPATCH_FAILED` without automatic retry. |
| A grant is submitted twice | The approval store rejects subsequent consumption against the full final binding. |

## 6. Built-in handlers

Core ships `InMemoryApprovalHandler` for in-process use. The host owns durable
approval storage. A remote or persistent host must use the typed governed
approval and audit contracts independently of the transport.

---

## See also

- [features/approval-system.md](../features/approval-system.md) — approval states, request fields and handler protocol
- [spec/security-considerations.md §2.3](../spec/security-considerations.md#23-approval-gate-replay-t2) — token replay
- [PROTOCOL_SPEC §7](../spec/protocol-spec.md#7-approval-system) — normative approval rules
