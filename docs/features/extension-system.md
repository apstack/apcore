---
description: "Retirement notice for ExtensionManager and ExtensionPoint in apcore 0.35.0, and the typed Core interfaces that replace them."
---

# Extension System

!!! info "0.35 Architecture Transition"
    `ExtensionManager` and `ExtensionPoint` are **retired** in `apcore 0.35.0`. There is no Core or Kit replacement. Inject behavior through the direct typed Core interfaces instead: `Authorizer`, `ApprovalHandler`, `AuditSink`, `ModuleReloader`, `Clock`, and `Middleware`. See [0.35 Core Contracts](../spec/0.35-core-contracts.md) and [0.35 Migration Ledger](../spec/0.35-migration-ledger.md).

## Replacement map

| Historical extension point | Replacement |
|---|---|
| `discoverer` | Explicit registration in Core; filesystem discovery lives in [`apcore-kit/toolkit`](https://apcore-kit.apstack.org/spec/toolkit-discovery/) |
| `middleware` | Register a `Middleware` directly with the client or executor |
| `span_exporter` | Use a standard OpenTelemetry SDK, or implement an `AuditSink` |
| `acl` | Implement the two-phase Core `Authorizer`; the YAML rule engine is `apcore-kit/config` |
| `approval_handler` | Implement `ApprovalHandler` and pass it to governed assembly |
| `module_validator` | Validate at registration through the `Module` contract, or in the host loader |

## Related pages

- [Registry System](./registry-system.md) — explicit registration, generations, and drains
- [Middleware System](./middleware-system.md) — the retained onion middleware contract
- [Approval System](./approval-system.md) — `ApprovalHandler` and governed assembly
- [ACL System](./acl-system.md) — `Authorizer` and the Kit rule engine
- [Artifact References](./artifact-references.md) — host-owned reads behind Core contracts
