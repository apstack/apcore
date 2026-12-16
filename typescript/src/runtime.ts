/**
 * APCore 0.35 Runtime Assembly Surface (`apcore-js/runtime`).
 */

export { InMemoryApprovalHandler } from './approval.js';
export { ScopedApprovalStore } from './approval-scope.js';
export { InMemoryAuditSink } from './audit.js';
export {
  AllowAllAuthorizer,
  CallbackAuthorizer,
  DenyAllAuthorizer,
  StaticAllowlistAuthorizer,
  safeCheckVisibility,
} from './authorizer.js';
export { APCore, type APCoreOptions } from './client.js';
export { FakeClock, SystemClock } from './clock.js';
export {
  AssemblyConfigError,
  BoundEntry,
  PublicEntryAuthorizer,
  ScopedAuthorizer,
  compileBoundEntry,
  compileEntryScope,
  evaluateAssemblyMatrixCase,
  projectSafeOutcomeForModel,
  type AuditDeclaration,
  type CompileBoundEntryOptions,
  type EffectiveAccessSource,
  type EffectiveAuditMode,
  type EntryAccessMode,
  type EntryScope,
  type EntrySpec,
  type PublicOpenWorldGrant,
} from './entry.js';
export { Executor } from './executor.js';
export type { GovernanceState } from './pipeline.js';
export { ExecutorSettings } from './executor-settings.js';
export type { GovernedConfig, InvocationSnapshot } from './governed.js';
export type {
  DrainAbortedContext,
  DrainContext,
  LifecycleError,
  LifecycleModuleReport,
  LifecycleOperation,
  LifecycleReport,
  ModuleReloader,
  ReloadOptions,
  ShutdownOptions,
  UnregisterOptions,
} from './lifecycle.js';
export { resolveInvocationOutcome, toConformanceProjection } from './outcome.js';
export { ExecutionPolicy, PolicyRule } from './policy.js';
export { Registry, type GenerationHandle, type RegistryOptions, type SlotReloadReservation } from './registry/registry.js';


export type { SlotReloadReservation as ReloadReservation } from './registry/registry.js';
