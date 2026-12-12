---
description: "Retirement notice for multi-class directory reflection in apcore 0.35.0: register each module explicitly instead."
---

# Multi-Module Discovery

!!! info "0.35 Architecture Transition"
    Directory-reflection multi-class discovery (`multi_class`, `entry_point`, and `dependencies` scanning) is **retired** in `apcore 0.35.0`. Core registers modules explicitly through `Registry.register()`; no SDK imports a file to enumerate its classes. Filesystem discovery and scanning belong to [`apcore-kit/toolkit`](https://apcore-kit.apstack.org/spec/toolkit-discovery/).

## Register several modules from one file

When several modules share a source file, give each one its canonical module ID and register it explicitly:

=== "Python"

    ```python
    from apcore import Context, Module, Registry


    class Addition(Module):
        description = "Add two numbers"
        input_schema = {"type": "object"}
        output_schema = {"type": "object"}

        def execute(self, inputs: dict, context: Context) -> dict:
            return {}


    class Subtraction(Module):
        description = "Subtract two numbers"
        input_schema = {"type": "object"}
        output_schema = {"type": "object"}

        def execute(self, inputs: dict, context: Context) -> dict:
            return {}


    registry = Registry()
    registry.register("math.math_ops.addition", Addition())
    registry.register("math.math_ops.subtraction", Subtraction())
    print(registry.list())  # ['math.math_ops.addition', 'math.math_ops.subtraction']
    ```

=== "TypeScript"

    ```typescript
    import { Registry } from "apcore-js";
    import type { Context, Module } from "apcore-js";

    class Addition implements Module {
      description = "Add two numbers";
      inputSchema = { type: "object" } as const;
      outputSchema = { type: "object" } as const;
      async execute(_inputs: Record<string, unknown>, _context: Context): Promise<Record<string, unknown>> {
        return {};
      }
    }

    class Subtraction implements Module {
      description = "Subtract two numbers";
      inputSchema = { type: "object" } as const;
      outputSchema = { type: "object" } as const;
      async execute(_inputs: Record<string, unknown>, _context: Context): Promise<Record<string, unknown>> {
        return {};
      }
    }

    const registry = new Registry();
    await registry.register("math.math_ops.addition", new Addition());
    await registry.register("math.math_ops.subtraction", new Subtraction());
    console.log(registry.list()); // ['math.math_ops.addition', 'math.math_ops.subtraction']
    ```

=== "Rust"

    ```rust
    use apcore::{Context, Module, ModuleError, Registry};
    use async_trait::async_trait;
    use serde_json::{json, Value};

    struct Addition;

    #[async_trait]
    impl Module for Addition {
        fn description(&self) -> &str {
            "Add two numbers"
        }
        fn input_schema(&self) -> Value {
            json!({"type": "object"})
        }
        fn output_schema(&self) -> Value {
            json!({"type": "object"})
        }
        async fn execute(&self, _inputs: Value, _ctx: &Context<Value>) -> Result<Value, ModuleError> {
            Ok(json!({}))
        }
    }

    struct Subtraction;

    #[async_trait]
    impl Module for Subtraction {
        fn description(&self) -> &str {
            "Subtract two numbers"
        }
        fn input_schema(&self) -> Value {
            json!({"type": "object"})
        }
        fn output_schema(&self) -> Value {
            json!({"type": "object"})
        }
        async fn execute(&self, _inputs: Value, _ctx: &Context<Value>) -> Result<Value, ModuleError> {
            Ok(json!({}))
        }
    }

    fn main() -> Result<(), ModuleError> {
        let registry = Registry::new();
        registry.register_module("math.math_ops.addition", Box::new(Addition))?;
        registry.register_module("math.math_ops.subtraction", Box::new(Subtraction))?;
        println!("{:?}", registry.list(None, None, None));
        Ok(())
    }
    ```

Module IDs still follow the canonical dot-separated grammar described in [PROTOCOL_SPEC §2.1](../spec/protocol-spec.md#21-directory-as-id-core-rule). See [Registry System](./registry-system.md) for registration, conflict checks, and generation lifecycle.
