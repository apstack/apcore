---
description: "Choose the in-memory or full APCore runtime and migrate approval, metrics, event subscribers, and tool exports."
---

# Runtime Profiles

> Use the in-memory Core client for application capabilities. Compose a Kit host for YAML configuration, directory discovery, external telemetry, or `system.*` modules.

## Which profile should I pick?

| Your situation | Use this profile | What you install / import |
|---|---|---|
| Learning apcore, writing unit tests, registering modules in code, or running in a browser / edge / WASM runtime | **In-memory (default)** | `apcore` / `apcore-js` / default Rust features |
| Running a service that loads `apcore.yaml`, scans `extensions/` or `acl/` files, exports OTLP traces, or enables `system.*` control modules | **Host assembly** | Python `apcore-kit[app]` · TypeScript `apcore-kit/app` · Rust `apcore-kit` (`features = ["app"]`) |

The default Core Profile registers and runs modules in memory — including preflight, approval, cancellation, managed lifecycle, and streaming completion. Use Kit for configuration loading and filesystem discovery.

## Assemble the application

=== "Python"
    Install `apcore` for the in-memory client or `apcore-kit[app]` to compose the Python host.

    ```python
    from apcore import APCore

    client = APCore()
    ```

    ```python
    from apcore_kit.app import create_app
    from apcore_kit.config import Config
    from apcore_kit.toolkit import create_discovery_registry

    config = Config.load("apcore.yaml")
    client = create_app(config=config, registry=create_discovery_registry(config=config))
    ```

=== "TypeScript"
    Import the in-memory assembly from `apcore-js`. Install `apcore-kit` and
    `js-yaml@^4.3.2` to load YAML configuration on Node.

    ```typescript
    import { APCore } from "apcore-js";

    const client = new APCore();
    ```

    ```typescript
    import { createApp } from "apcore-kit/app";
    import { Config } from "apcore-kit/config";
    import { createDiscoveryRegistry } from "apcore-kit/toolkit";

    const config = Config.load("apcore.yaml");
    const registry = await createDiscoveryRegistry(undefined, { config });
    const client = await createApp({ config, registry });
    ```

=== "Rust"
    Use `apcore` with its default features for pure-memory execution (add
    `features = ["macros"]` for `#[module]`). Add `apcore-kit` (for example
    `features = ["app"]` or individual `config`/`runtime`/`ops` features) when
    your host loads `apcore.yaml`, discovers modules from disk, or exports
    external telemetry. In-memory perception observers are available in Core.

    On `wasm32-wasip1`, run the in-memory profile inside a current-thread Tokio
    runtime with timers enabled. Keep synchronous stream factories and lifecycle
    hooks short. They run on the same runtime thread as the call.

    ```rust
    use apcore::APCore;

    fn main() {
        let _client = APCore::in_memory();
    }
    ```

    ```rust
    use std::path::Path;
    use std::sync::Arc;
    use apcore_kit::{app::AppBuilder, config::Config};

    fn main() -> Result<(), Box<dyn std::error::Error>> {
        let config = Config::load_from_path(Some(Path::new("apcore.yaml")), None)?;
        let _app = AppBuilder::new().with_config(Arc::new(config)).build()?;
        Ok(())
    }
    ```

## Check approval at startup

The default gate rejects an approval-required call with `APPROVAL_DENIED` when
the host has no handler. An effective `destructive` annotation also requires
approval. Use the Executor's governance report to check approval coverage. The
fixed governed pipeline includes the approval step.

The configuration file declares its own supported document version. Keep the
document version for the configuration dialect your application uses.

The Kit Node assembly supplies async lifecycle context for hooks. For custom
assembly, use the Core Registry's typed lifecycle callbacks.

Set `gate_destructive` to false to remove the default approval requirement for
destructive operations. Explicit approval requirements from annotations,
authorization decisions, and policy rules still apply. See the
[approval system](../features/approval-system.md#execution-policy).

## Move host integrations

| Existing use | Assembly |
| --- | --- |
| Prometheus HTTP server | Use the Kit Ops metrics renderer with a host-owned listener. See [Metrics and Usage](../features/metrics-and-usage.md#prometheus-export). |
| A2A event delivery | Supply the A2A adapter's subscriber factory to each host. Keep its existing `type: a2a` or filter delegate declaration. See [Subscriber Factories](../features/event-system.md#subscriber-factories). |
| Provider tool exports | Use the MCP adapter for MCP tools and the provider converters shipped with it for OpenAI Chat, Responses, and Anthropic. OpenAI and Anthropic use hyphens in place of module ID dots. OpenAI uses strict schemas by default. |
| Generic schema export | Use the Registry schema export. Pass the strict option to apply the shared strict conversion. See [Schema System](../features/schema-system.md). |
| Reload dependent modules | Choose a `path_filter` that includes their module IDs. The reload input reports a schema error for the removed `reload_dependents` option. |

Run preflight and a harmless invocation through each adapter with the same
Core distribution used by the application. The
[Golden Path](https://github.com/apstack/apcore/tree/main/examples/python/golden-path)
checks direct and MCP calls on the same governance pipeline.
