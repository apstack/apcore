# Implementation Plans (internal)

> **Historical planning record (pre-2026-12-12).** "Microkernel" here refers to the internal architecture principle. The product positioning is now **cross-language capability governance standard library + pure-memory reference runtime**; see [`apstack-hq/apcore_standard_library_architecture_2026-12-12.md`](../apstack-hq/apcore_standard_library_architecture_2026-12-12.md).

Shared internal working area for implementation plans and delivery records. Write these
documents in English and keep them in version control. Each active feature plan uses
`planning/<feature>/` with `overview.md`, `plan.md`, `state.json` and `tasks/` (see
`.claude/rules/planning.md`). Remove a feature's planning directory once it has shipped.
Record lasting specifications, changes, and decisions in the spec, CHANGELOG, and decision records.

## Implementation and verification records

| Phase | Work | Task record |
| --- | --- | --- |
| Alpha.1 | Execution and governance baseline, streaming completion, and Python Golden Path | [Delivery and candidate checks](microkernel-delivery/alpha-1.md) |
| Alpha.2 | In-memory runtime profiles, governance defaults, and Surface migrations | [Delivery and performance baselines](microkernel-delivery/alpha-2.md) |
| Alpha.3 | Post-validation policy and approval binding across Core and MCP | [Plan](post-validation-policy/overview.md), [task state](post-validation-policy/state.json) |
| Alpha.4 | ACL-aware capability discovery | [Plan](capability-discovery/overview.md), [task state](capability-discovery/state.json) |
| Alpha.5 | Trusted identity delegation and scope attenuation | [Plan](identity-delegation/overview.md), [task state](identity-delegation/state.json) |
| Alpha.6 | Governed typed declarations and installed Golden Paths | [Plan](typed-module-declarations/overview.md), [task state](typed-module-declarations/state.json) |
| Beta.1 | Call budgets, live interactions, and the Surface media pilot | [Plan](beta-closeout/overview.md), [historical candidate verification](beta-closeout/tasks/verification.md), [task state](beta-closeout/state.json) |

The [module lifecycle plan](module-lifecycle/overview.md) and its
[task state](module-lifecycle/state.json) record owned shutdown, detailed removal,
and managed reload used by the Alpha.1 baseline. The Alpha.1 and Alpha.2 delivery
records are the versioned entry points for the initial cross-repository work.

The Alpha.1 through Alpha.6 labels identify merged engineering milestones.
See the Beta.1 verification record for the archived candidate checks. The Core
`0.34.0` release and coordinated Surface releases supersede the Beta.1 packages.
