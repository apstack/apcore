/**
 * Trace and introspection types for the fixed governed execution pipeline.
 *
 * The editable `ExecutionStrategy` / `PipelineEngine` / `Step` machinery and
 * its per-step middleware hooks are retired in apcore 0.35. The governed engine
 * in `governed.ts` owns the pipeline; this module keeps only the public
 * vocabulary it emits.
 */

/** Result returned by a pipeline step execution. */
export interface StepResult {
  action: 'continue' | 'skip_to' | 'abort';
  skipTo?: string | null;
  explanation?: string | null;
  confidence?: number | null;
  alternatives?: string[] | null;
}

/** Records execution details for a single step. */
export interface StepTrace {
  name: string;
  durationMs: number;
  result: StepResult;
  skipped: boolean;
  decisionPoint: boolean;
  /** Reason the step was skipped. */
  skipReason?: string | null;
  /** Canonical failure details retained during an aggregate dry run. */
  error?: { code: string; message: string };
}

/** Records execution details for the entire pipeline run. */
export interface PipelineTrace {
  moduleId: string;
  strategyName: string;
  steps: StepTrace[];
  totalDurationMs: number;
  success: boolean;
}

/** AI-introspectable description of an execution strategy. */
export interface StrategyInfo {
  name: string;
  stepCount: number;
  stepNames: string[];
  description: string;
}

/**
 * What is actually gating an executor's registry (PROTOCOL_SPEC 6.6.5).
 *
 * Eight plain observations plus one derived flag. `acl != null` is not the
 * answer to "what is gating this registry": the ACL and approval gates are
 * fixed pipeline steps, so an executor can hold an ACL that no step consults.
 *
 * Returned by {@link Executor.governanceState}. Pure data: reading it enforces
 * nothing and changes nothing.
 */
export interface GovernanceState {
  /** At least one `system.control.*` module is in the registry. */
  controlModulesRegistered: boolean;
  /** At least one read-only `system.*` module is in the registry. */
  readModulesRegistered: boolean;
  /** An ACL object is attached to the executor. */
  aclConfigured: boolean;
  /** The fixed pipeline runs the built-in ACL gate, matched by TYPE. */
  builtinAclGateWired: boolean;
  /** An ApprovalHandler is attached. */
  approvalHandlerConfigured: boolean;
  /** The fixed pipeline runs the built-in approval gate, matched by TYPE. */
  builtinApprovalGateWired: boolean;
  /** An ExecutionPolicy with `strict = true` is attached. */
  policyStrict: boolean;
  /**
   * Every registered `system.control.*` module declares `requiresApproval`.
   *
   * Required by the derived flag because the two gates are not symmetric
   * (PROTOCOL_SPEC 6.6.5.1.1): `acl_check` evaluates every call, but
   * `approval_gate` resolves per module and returns before consulting the
   * handler when the module does not need approval. `false` when no control
   * module is registered.
   */
  allControlModulesRequireApproval: boolean;
  /**
   * Control modules are registered and no recognised built-in gate engages.
   *
   * Reports the **absence of a gate**, never the presence of protection: a
   * wired ACL that permits every call still yields `false`. And `true` does not
   * mean the call will succeed — an upstream gateway is invisible here by
   * construction.
   */
  unprotectedControlSurface: boolean;
  /** Always `true` in 0.35; retained so callers reading the field keep working. */
  governedAssembly: boolean;
}
