---
description: "Transition guide: configure YAML ACL rules with apcore-kit/config and wire them into Core 0.35's two-phase Authorizer."
---

# ACL Configuration Guide (APCore Kit)

!!! info "0.35 Architecture Transition"
    The YAML ACL rule engine (`global_acl.yaml`, `ACL.load()`, `ACL.discover()`, `ACLRule`, and condition handlers) lives in **`apcore-kit/config`** and plugs into Core `0.35` as a two-phase **`Authorizer`** (Step 3 `pre_execute_authorization` + Step 6 `post_validation_authorization`). For lightweight in-memory authorization without YAML files, use Core's built-in stubs (`DenyAllAuthorizer`, `StaticAllowlistAuthorizer`, `CallbackAuthorizer`, `AllowAllAuthorizer`). See [Governance, Entries & Outcomes](../features/governance-and-entries.md#1-two-phase-authorizer) and the [v0.34.1 ACL Configuration Guide](https://github.com/apstack/apcore/blob/v0.34.1/docs/guides/acl-configuration.md).

<span id="2-quick-start"></span>
<span id="23-wire-it-in-code"></span>
<span id="3-configuration-format"></span>
<span id="10-troubleshooting"></span>
<span id="102-testing-acl"></span>

## Minimal `global_acl.yaml` (`apcore-kit/config`)

Always set `default_effect: deny` and include the `audit:` block in production ACL files:

```yaml
version: "1.0"
default_effect: deny

audit:
  enabled: true
  include_denied: true
  log_level: info

rules:
  - callers: ["@external"]
    targets: ["api.*"]
    effect: allow
  - callers: ["api.*"]
    targets: ["orchestrator.*"]
    effect: allow
  - callers: ["orchestrator.*"]
    targets: ["executor.*"]
    effect: allow
  - callers: ["*"]
    targets: ["common.*"]
    effect: allow
```

## Where to Go Next

- **In-memory authorization in Core (`apcore`)**: [Governance, Entries & Outcomes — Two-Phase `Authorizer`](../features/governance-and-entries.md#1-two-phase-authorizer)
- **Full YAML ACL syntax, conditions (`$or` / `$not`, roles, scopes, arguments), and testing**: [APCore Kit ACL Rule Engine](https://apcore-kit.apstack.org/spec/acl-rule-engine/)
- **Normative ACL semantics**: [Protocol Specification §6](../spec/protocol-spec.md#6-acl-specification)
- **Migration details**: [0.35 Migration Ledger](../spec/0.35-migration-ledger.md)
