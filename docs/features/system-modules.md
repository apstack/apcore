---
description: "Transition reference: system.* introspection and control modules migrated to apcore-kit/ops; disk OverridesStore is retired."
---

# System Modules (`system.*`) (Migrated to APCore Kit)

!!! info "0.35 Architecture Transition"
    In `apcore 0.35.0`, the `system.*` control-plane modules (`system.health.*`, `system.manifest.*`, `system.usage.*`, `system.control.*`) moved to **`apcore-kit/ops`**. Disk-writing `OverridesStore` / `overrides_path` is retired. Core `Registry` retains only pure in-memory `enable()`, `disable()`, and generation-scoped `commit_replace()`. For the retired `0.34.1` Core page, see [v0.34.1 System Modules](https://github.com/apstack/apcore/blob/v0.34.1/docs/features/system-modules.md). See [0.35 Migration Ledger](../spec/0.35-migration-ledger.md).

<span id="systemmanifestsearch"></span>
<span id="managed-reload"></span>
<span id="persistent-overrides-pluggable-overridesstore"></span>

## Ownership Split

| Concern | Owner in `0.35` | Reference |
|---|---|---|
| Pure in-memory module toggling (`enable` / `disable`), generation-scoped reload (`ReloadReservation`, `commit_replace`), and capability discovery | **`apcore` (Core)** | [Registry System](./registry-system.md) · [Capability Discovery](./capability-discovery.md) |
| `system.health.*`, `system.manifest.*`, `system.usage.*`, `system.control.*` modules and `register_sys_modules` | **`apcore-kit/ops`** | [Kit System Module Specification](https://apcore-kit.apstack.org/spec/system-modules/) |
| Managed hot-reload draining (`ModuleReloader` implementation) | **`apcore-kit/runtime`** | [APCore Kit Runtime Docs](https://apcore-kit.apstack.org/spec/0.3-layer-architecture/) |
| Persistent disk overrides (`OverridesStore`) | **Retired** | Manage persistent config in your host or `apcore-kit/config` |
