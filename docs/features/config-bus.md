---
description: "Load APCore host settings with the Kit Config Bus and pass typed options to Core."
---

# Config Bus

!!! info "0.35 Architecture Transition"
    The Config Bus is an APCore Kit component. For earlier Core configuration APIs, see the [v0.34.1 Config Bus page](https://github.com/apstack/apcore/blob/v0.34.1/docs/features/config-bus.md). For the ownership change, see the [migration ledger](../spec/0.35-migration-ledger.md).

Load YAML, register configuration namespaces, and apply environment overrides with Kit's config layer. The host translates those values into typed Core settings and supplies the runtime's authorizer, approval provider, and audit sink during assembly. Core accepts in-memory options through the [Executor](./core-executor.md).

## Load a configuration file

These examples read one namespaced value from an existing `apcore.yaml` using the Kit Config Bus. See the [Kit Configuration Specification](https://apcore-kit.apstack.org/spec/config/).

=== "Python"
    ```python
    from apcore_kit.config import Config

    config = Config.load("apcore.yaml")
    level = config.get("logging.level")
    ```

=== "TypeScript"
    ```typescript
    import { Config } from "apcore-kit/config";

    const config = Config.load({ filePath: "apcore.yaml" });
    const level = config.get<string>("logging.level");
    ```

=== "Rust"
    ```rust
    use std::path::Path;
    use apcore_kit::config::Config;

    fn main() -> Result<(), Box<dyn std::error::Error>> {
        let config = Config::load_from_path(Some(Path::new("apcore.yaml")), None)?;
        let level = config.get("logging.level");
        println!("{level:?}");
        Ok(())
    }
    ```

Enable the `config` feature for the Rust example.

## Environment variable sources

The host can register namespaces with their own defaults and environment mappings. Configuration precedence, path resolution, and namespace registration are specified in [environment overrides](https://apcore-kit.apstack.org/spec/config/#92-environment-variable-override) and [namespace registration](https://apcore-kit.apstack.org/spec/config/#95-namespace-registration).

## Value constraints

Kit validates declared key types and values when it loads configuration. Use [configuration validation](https://apcore-kit.apstack.org/spec/config/#93-configuration-validation-algorithm) for constraints and error reporting.

## Pipeline section

Host configuration can select and configure supported middleware. Core's governed execution stages remain fixed. See the [Kit layering specification](https://apcore-kit.apstack.org/spec/0.3-layer-architecture/) and [Core execution pipeline](./execution-pipeline.md).
