# Legacy Compatibility Exit

Status: **Decision recorded for `0.35.0` / `apcore-kit 0.3.0`.**

`0.35.0-rc.*` and `apcore-kit 0.3.0-rc.*` carry an explicit legacy
compatibility bridge so existing hosts can move without a flag day:

- Core accepts a legacy `AclProvider` through `Executor::set_acl` /
  `Executor.set_acl` and still runs the legacy strategy pipeline when no
  governed configuration is present.
- Core accepts the combined legacy `ApprovalHandler` contract when the executor
  is not using Governed Assembly Mode.

The bridge is a **release-candidate-only** facility. It is not part of the
stable `0.35.0` contract.

## Host evidence (2026-12-12)

### CallPact (Rust)

- No longer calls `set_acl`. The ACL is loaded by Kit and wrapped in
  `ACLAuthorizer`; the executor uses Governed Assembly on every surface.
- Approval runs through a `GovernedApprovalHandler`; store-backed approvals use
  Kit's `GovernedStorageBackedApprovalHandler` (request / verify / consume).
- Audit is a fail-closed `AuditSink`; a network executor without an ACL or audit
  sink refuses to start.
- Full suite: 1377 lib + 12 main + 498 integration + the compiled CLI runtime
  matrix (243 scenarios).

### FlowVane (Python)

- ACL, `read_acl_file` and `GovernanceProjection` moved to
  `apcore_kit.config`; no `set_acl` call remains.
- FlowVane still builds its in-process executor with the legacy
  `Executor.from_registry(...)` and legacy `ApprovalHandler` injection. It does
  not yet use the governed intent/outcome handshake for its own modules.
- Full suite: 2041 passed, 31 skipped.

## Decision

1. **`set_acl` / the legacy `AclProvider` bridge is unblocked for removal.**
   Both real hosts now use the governed authorizer path. Removing it in final
   `0.35.0` does not break either host.
2. **The legacy `ApprovalHandler` bridge is retained for final `0.35.0` under
   a dated exception (2026-12-12), and removed in `0.36.0`.** FlowVane's
   default executor still uses `Executor.from_registry(...)` and a legacy
   `ApprovalHandler`. All three SDKs now provide the governed store-backed
   path (Rust `GovernedStorageBackedApprovalHandler`, Python
   `StorageBackedApprovalHandler` with a `GovernedApprovalStore`, and the
   TypeScript store handler), so FlowVane's remaining work is host wiring
   rather than a protocol gap. The exception must not be extended silently.
3. **No new host may adopt `set_acl` or a non-governed network executor.**
   Network surfaces must supply a non-permissive authorizer, a fail-closed
   audit sink, and authentication.
4. **`0.35.0` final removal gate:** the legacy bridge is removed before the
   stable tag unless a dated exception is recorded here. The release checklist
   must cite both host suites above.

## What stays beyond the bridge

- The `apcore-js/core` alias remains for the announced `0.35` deprecation
  window and is removed in `1.0.0`.
- Consumer-side compatibility shims (for example, an old binding format) are
  host concerns; they are not Core execution contracts.
