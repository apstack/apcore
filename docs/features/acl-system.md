---
description: "Transition reference: the YAML ACL rule engine migrated to apcore-kit/config; Core 0.35 owns the two-phase Authorizer contract."
---

# Access Control System (Migrated to APCore Kit)

!!! info "0.35 Architecture Transition"
    In `apcore 0.35.0`, Core owns the unbypassable two-phase PEP **`Authorizer`** contract and minimal pure-memory stubs ([Governance, Entries & Outcomes](./governance-and-entries.md)), while the official YAML `ACL` rule engine (`ACL`, `ACLRule`, `acl_handlers`, `acl_loader`) lives in **`apcore-kit/config`** implementing `Authorizer`. For the retired `0.34.1` Core implementation, see the [v0.34.1 ACL System page](https://github.com/apstack/apcore/blob/v0.34.1/docs/features/acl-system.md). See [0.35 Migration Ledger](../spec/0.35-migration-ledger.md).

<span id="requirements"></span>
<span id="pattern-matching"></span>
<span id="conditional-rules"></span>
<span id="contract-acldiscover"></span>

## Ownership Split

| Concern | Owner in `0.35` | Reference |
|---|---|---|
| Two-phase PEP authorization (`pre_execute` Step 3 + `post_validation` Step 6) and built-in stubs (`DenyAllAuthorizer`, `StaticAllowlistAuthorizer`, `CallbackAuthorizer`, `AllowAllAuthorizer`) | **`apcore` (Core)** | [Governance, Entries & Outcomes](./governance-and-entries.md#1-two-phase-authorizer) · [0.35 Core Contracts §2](../spec/0.35-core-contracts.md#2-p0-1-two-phase-authorization-pep-pipeline-and-final-snapshot-approval-binding) |
| YAML ACL rule files (`default_effect: deny`, wildcard patterns, `$or`/`$not` conditions, `approval: required`, `ACL.load()`, `ACL.discover()`, hot-reload) | **`apcore-kit/config`** | [APCore Kit Config & ACL Docs](https://apcore-kit.apstack.org/spec/config/) · [ACL Configuration Guide](../guides/acl-configuration.md) |
| External Policy Decision Points (OPA, Cedar, OpenFGA, custom host rules) | **Host application** | Implement Core's `Authorizer` interface or `CallbackAuthorizer` |

## Pattern Matching Utility in Core

Core retains the pure-memory `match_pattern()` utility (Algorithm A08, `*` wildcard) for caller/target pattern matching without YAML or filesystem dependencies.
