---
description: "Register several modules explicitly and discover them from a governed Core executor."
---

# Multi-Module Discovery

!!! info "0.35 Architecture Transition"
    Register each module explicitly in Core, or use Kit Toolkit bindings and supported directory layouts. The [v0.34.1 Multi-Module Discovery page](https://github.com/apstack/apcore/blob/v0.34.1/docs/features/multi-module-discovery.md) describes the retired class-marker APIs. See the [migration ledger](../spec/0.35-migration-ledger.md).

## Register multiple modules

Give each module its own canonical ID and register it through the public Registry API. A single source file can provide multiple modules when the host registers them explicitly. Core applies the same ID, duplicate, and schema checks to every registration. See [Registry registration](./registry-system.md#contract-registryregister).

=== "Python"
    ```python
    from apcore import Registry
    from apcore.decorator import module

    registry = Registry()

    @module(id="math.add", registry=registry)
    def add(a: int, b: int) -> int:
        return a + b

    @module(id="math.multiply", registry=registry)
    def multiply(a: int, b: int) -> int:
        return a * b
    ```

=== "TypeScript"
    ```typescript
    import { Registry } from "apcore-js";
    import type { Module } from "apcore-js";

    async function registerMath(registry: Registry, add: Module, multiply: Module) {
      await registry.register("math.add", add);
      await registry.register("math.multiply", multiply);
    }
    ```

=== "Rust"
    ```rust
    use apcore::{Module, ModuleError, Registry};

    fn register_math(
        registry: &Registry,
        add: Box<dyn Module>,
        multiply: Box<dyn Module>,
    ) -> Result<(), ModuleError> {
        registry.register_module("math.add", add)?;
        registry.register_module("math.multiply", multiply)?;
        Ok(())
    }
    ```

## Directory discovery and bindings

Use Kit Toolkit for hosts that discover modules from files. A binding document assigns a distinct module ID and target to each callable. Directory discovery uses the Toolkit's supported layout and ID derivation. See the [Binding Loader Specification](https://apcore-kit.apstack.org/spec/toolkit-bindings/) and [Toolkit Discovery Specification](https://apcore-kit.apstack.org/spec/toolkit-discovery/).

## Caller-facing discovery

Use the Core executor's capability discovery APIs when showing modules to a caller. The executor checks registry visibility and the host authorizer before returning a capability. See [Core executor](./core-executor.md).
