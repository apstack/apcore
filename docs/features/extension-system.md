---
description: "Compose APCore using typed providers and explicit Registry registration."
---

# Extension System

!!! info "0.35 Architecture Transition"
    Core uses typed providers at assembly. `ExtensionManager` and `ExtensionPoint` are retired. See the [v0.34.1 Extension System page](https://github.com/apstack/apcore/blob/v0.34.1/docs/features/extension-system.md) for that API and the [migration ledger](../spec/0.35-migration-ledger.md) for its disposition.

## Register typed providers {#contract-extensionmanagerregister}

Pass an `Authorizer`, `GovernedApprovalHandler`, `AuditSink`, or `Clock` to the executor during assembly. Each provider implements one Core contract and the executor decides when to invoke it. The host can also supply a `ModuleReloader` for explicit replacement operations. See the [Core contracts](../spec/0.35-core-contracts.md) and [explicit module replacement](./registry-system.md#explicit-module-replacement).

This local example supplies an in-memory audit sink and an allowlist for one module. Register the allowed module in the registry before invoking it.

=== "Python"
    ```python
    from apcore import Executor, InMemoryAuditSink, Registry, StaticAllowlistAuthorizer

    registry = Registry()
    executor = Executor(
        registry,
        authorizer=StaticAllowlistAuthorizer([(None, "catalog.read")]),
        audit_sink=InMemoryAuditSink(),
    )
    ```

=== "TypeScript"
    ```typescript
    import { Executor, InMemoryAuditSink, Registry, StaticAllowlistAuthorizer } from "apcore-js";

    const registry = new Registry();
    const executor = new Executor({
      registry,
      authorizer: new StaticAllowlistAuthorizer([[null, "catalog.read"]]),
      auditSink: new InMemoryAuditSink(),
    });
    ```

=== "Rust"
    ```rust
    use std::sync::Arc;

    use apcore::{Executor, GovernedConfig, InMemoryAuditSink, Registry, StaticAllowlistAuthorizer};

    let registry = Registry::new();
    let mut governed = GovernedConfig::default();
    governed.authorizer = Some(Arc::new(StaticAllowlistAuthorizer::new([(None, "catalog.read".to_string())])));
    governed.audit_sink = Some(Arc::new(InMemoryAuditSink::new(true, Some(1000))));
    let executor = Executor::in_memory_governed(registry, governed);
    ```

## Custom discoverer

A host can load definitions from any source and register each module through Core's public Registry API. Use Kit Toolkit for directory scanning and declarative bindings. See [Registry registration](./registry-system.md#contract-registryregister) and the [Kit discovery registration boundary](https://apcore-kit.apstack.org/spec/toolkit-discovery/#8-registration-boundary).

## Custom module validator

Apply application-specific checks in the loader before registration, then submit the candidate to the Core Registry for its normal validation. For checks on each invocation, declare the module's input and output schema and apply host access rules through the authorizer. See the [module interface](./module-interface.md) and [authorization contract](../spec/0.35-core-contracts.md).
