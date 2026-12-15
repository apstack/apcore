# Legacy Governance Exit

**Release decision for `apcore 0.35.0` and `apcore-kit 0.3.0`.** The stable pair uses Governed Assembly for all capability calls. The release removes `set_acl` / `setAcl`, the combined `check_approval_for_call()` approval bridge, and Legacy Compatibility Assembly.

Hosts supply an `Authorizer` at assembly time. Local single-principal hosts can explicitly select `AllowAllAuthorizer`. Remote and multi-tenant hosts supply a verified identity and a default-deny authorizer. Hosts that require approvals supply a `GovernedApprovalHandler` with separate request, read-only verification, and atomic consumption. Hosts configure their audit sink and failure policy when they assemble the executor.

Use the [Core contracts](./0.35-core-contracts.md) and the [Kit migration guide](https://apcore-kit.apstack.org/migration/core-0.35-kit-0.3/) for the new assembly. Hosts that need more time can keep their `0.34.1` / `0.2.x` lockfiles. For the stable release, run the [paired candidate verification](./0.35-migration-ledger.md#9-100-freeze-acceptance-gates) against the governed path, including approval resume, audit recovery, and lockfile rollback.
