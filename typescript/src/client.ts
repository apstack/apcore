/**
 * High-level client for apcore to simplify interaction.
 */

import type { GovernedApprovalHandler } from './approval.js';
import type { AuditFailurePolicy, AuditSink } from './audit.js';
import type { Authorizer } from './authorizer.js';
import type { Clock } from './clock.js';
import type { CallableDefinition, CapabilityPage, CapabilitySearchOptions, CapabilitySearchProvider } from './capability-discovery.js';
import type { TSchema } from '@sinclair/typebox';
import type { Context } from './context.js';
import { type FunctionModule, module as createModule } from './decorator.js';
import { InvalidInputError } from './errors.js';
import { Executor } from './executor.js';
import type { ExecutorSettings } from './executor-settings.js';
import {
  type LifecycleOperation,
  type ShutdownOptions,
  type UnregisterOptions,
} from './lifecycle.js';
import type { StepMiddleware } from './pipeline.js';
import type { ExecutionPolicy } from './policy.js';
import type { Middleware } from './middleware/index.js';
import { createAnnotations, type ModuleAnnotations, type ModuleExample, type PreflightResult, type ResourceLimits } from './module.js';
import type { StreamExecution } from './stream-completion.js';
import { Registry } from './registry/registry.js';
import type { ModuleDescriptor } from './registry/types.js';
import {
  bindDeclaration,
  prepareStandardSchema,
  validateStandard,
  type StandardSchemaInput,
  type StandardSchemaOutput,
  type StandardSchemaV1,
} from './schema/standard.js';
/** Typed configuration for the governed in-memory Core client. */
export interface APCoreOptions {
  registry?: Registry;
  executor?: Executor;
  authorizer?: Authorizer | null;
  approvalHandler?: GovernedApprovalHandler | null;
  auditSink?: AuditSink | null;
  auditFailurePolicy?: AuditFailurePolicy;
  policy?: ExecutionPolicy | null;
  clock?: Clock | null;
  middlewares?: readonly Middleware[];
  governed?: boolean;
  settings?: Partial<ExecutorSettings>;
  maxCallDepth?: number;
  maxModuleRepeat?: number;
  capabilitySearchProvider?: CapabilitySearchProvider;
}

export type APCoreInMemoryOptions = APCoreOptions;

export interface ModuleOptions {
  id?: string;
  inputSchema: TSchema;
  outputSchema: TSchema;
  description?: string;
  documentation?: string | null;
  annotations?: ModuleAnnotations | null;
  tags?: string[] | null;
  version?: string;
  metadata?: Record<string, unknown> | null;
  examples?: ModuleExample[] | null;
  display?: Record<string, unknown> | null;
  /**
   * Declared execution budget (PROTOCOL_SPEC §5.2 / D-11). `timeout` is in
   * milliseconds and overrides `executor.default_timeout` for this module.
   */
  resources?: ResourceLimits | null;
  execute: (inputs: Record<string, unknown>, context: Context) => Promise<Record<string, unknown>> | Record<string, unknown>;
}

/** Typed module declaration. Explicit schemas take precedence over vendor conversion. */
export interface DefineModuleOptions<Input extends StandardSchemaV1, Output extends StandardSchemaV1>
  extends Omit<ModuleOptions, 'id' | 'description' | 'inputSchema' | 'outputSchema' | 'annotations' | 'execute'> {
  id: string;
  description: string;
  input: Input;
  output: Output;
  /** Draft 2020-12 schema for the raw invocation arguments. */
  inputSchema?: Record<string, unknown>;
  /** Draft 2020-12 schema for the normalized result. */
  outputSchema?: Record<string, unknown>;
  readonly?: boolean;
  annotations?: Partial<ModuleAnnotations>;
  execute: (inputs: StandardSchemaOutput<Input>, context: Context) =>
    StandardSchemaInput<Output> | Promise<StandardSchemaInput<Output>>;
}

/** A typed reference to a module registered with this client. */
export interface BoundModule<Input, Output> {
  readonly id: string;
  invoke(inputs: Input, context?: Context | null, versionHint?: string | null): Promise<Output>;
  validate(inputs: Input, context?: Context | null): Promise<PreflightResult>;
}

/**
 * A high-level client that manages Registry and Executor.
 *
 * Provides a unified entry point for apcore, making it easier
 * for beginners to get started without manually managing multiple objects.
 */
export class APCore {
  readonly registry: Registry;
  readonly executor: Executor;
  private readonly _inMemory: boolean;

  constructor(options?: APCoreOptions);
  /** @internal Supply a preassembled executor from the explicit Node profile. */
  constructor(options: undefined, hostExecutor: Executor);
  constructor(options?: APCoreOptions, hostExecutor?: Executor) {
    this._inMemory = hostExecutor === undefined;
    if (hostExecutor !== undefined) {
      this.registry = hostExecutor.registry;
      this.executor = hostExecutor;
      return;
    }
    const opts = options ?? {};
    if ('config' in opts || 'plugins' in opts) {
      throw new InvalidInputError('Core APCore accepts only in-memory options; assemble host configuration in Kit');
    }
    if (opts.governed === false) {
      throw new InvalidInputError('APCore requires governed mode');
    }
    const executor = opts.executor;
    if (executor !== undefined) {
      if (!executor.isGoverned) {
        throw new InvalidInputError('APCore requires a governed Executor');
      }
      const conflicts: string[] = [];
      if (opts.registry !== undefined && opts.registry !== executor.registry) conflicts.push('registry');
      if (opts.authorizer != null) conflicts.push('authorizer');
      if (opts.approvalHandler != null) conflicts.push('approvalHandler');
      if (opts.auditSink != null) conflicts.push('auditSink');
      if (opts.auditFailurePolicy !== undefined) conflicts.push('auditFailurePolicy');
      if (opts.policy != null) conflicts.push('policy');
      if (opts.clock != null) conflicts.push('clock');
      if (opts.settings !== undefined) conflicts.push('settings');
      if (opts.maxCallDepth !== undefined) conflicts.push('maxCallDepth');
      if (opts.maxModuleRepeat !== undefined) conflicts.push('maxModuleRepeat');
      if (opts.middlewares?.length) conflicts.push('middlewares');
      if (opts.capabilitySearchProvider !== undefined) conflicts.push('capabilitySearchProvider');
      if (conflicts.length > 0) {
        throw new InvalidInputError(
          `APCore cannot combine an explicit executor with governance/assembly options: ${conflicts.join(', ')}`,
        );
      }
    }
    this.registry = executor?.registry ?? opts.registry ?? new Registry();
    this.executor = executor ?? new Executor({
      registry: this.registry,
      policy: opts.policy ?? null,
      capabilitySearchProvider: opts.capabilitySearchProvider,
      ...(opts.middlewares ? { middlewares: [...opts.middlewares] } : {}),
      governed: true,
      authorizer: opts.authorizer ?? null,
      governedApprovalHandler: opts.approvalHandler ?? null,
      auditSink: opts.auditSink ?? null,
      auditFailurePolicy: opts.auditFailurePolicy ?? 'fail_closed',
      clock: opts.clock ?? null,
      settings: opts.settings,
      maxCallDepth: opts.maxCallDepth,
      maxModuleRepeat: opts.maxModuleRepeat,
    });
  }

  /** Whether this client uses in-memory governed assembly. */
  get isInMemory(): boolean {
    return this._inMemory;
  }

  /**
   * Create and register a FunctionModule.
   *
   * Await the returned module's `registration` before calling it with an asynchronous registry.
   * TypeScript version requires explicit schemas (no runtime type inference).
   */
  module(options: ModuleOptions): FunctionModule {
    return createModule({
      ...options,
      registry: this.registry,
    });
  }

  /** Register a Standard Schema declaration and return a governed, typed handle. */
  async define<Input extends StandardSchemaV1, Output extends StandardSchemaV1>(
    options: DefineModuleOptions<Input, Output>,
  ): Promise<BoundModule<StandardSchemaInput<Input>, StandardSchemaOutput<Output>>> {
    const { id, input, output, inputSchema, outputSchema, execute, readonly, annotations, ...definition } = options;
    if (typeof execute !== 'function') throw new InvalidInputError('Typed module requires an execute function');
    const preparedInput = prepareStandardSchema(input, 'input', inputSchema);
    const preparedOutput = prepareStandardSchema(output, 'output', outputSchema);
    const module = {
      ...definition,
      inputSchema: preparedInput.document,
      outputSchema: preparedOutput.document,
      annotations: createAnnotations({ ...annotations, ...(readonly === undefined ? {} : { readonly }) }),
      async execute(inputs: Record<string, unknown>, context: Context): Promise<Record<string, unknown>> {
        return validateStandard(
          output, await execute(inputs as StandardSchemaOutput<Input>, context), 'output', preparedOutput.compiled,
        );
      },
    };
    bindDeclaration(module, { input, inputSchema: preparedInput.compiled, outputSchema: preparedOutput.compiled });
    await this.register(id, module);
    const declaration = { module, isCurrent: this.registry.bindRegistration(id, module) };

    return Object.freeze({
      id,
      invoke: async (inputs: StandardSchemaInput<Input>, context?: Context | null, versionHint?: string | null) =>
        await this.executor.callDeclaration(id, declaration, inputs as Record<string, unknown>, context, versionHint) as StandardSchemaOutput<Output>,
      validate: (inputs: StandardSchemaInput<Input>, context?: Context | null) =>
        this.executor.validateDeclaration(id, declaration, inputs as Record<string, unknown>, context),
    });
  }

  /**
   * Register a module object directly.
   *
   * Returns the registry's promise, which settles once an async `onLoad` has
   * completed: a module with an async `onLoad` is not callable until then, and
   * an `onLoad` rejection surfaces here instead of as an unhandled rejection.
   * Validation errors are still thrown synchronously.
   */
  register(moduleId: string, moduleObj: unknown): Promise<void> {
    return this.registry.register(moduleId, moduleObj);
  }

  /** Register modules in input order and retain earlier successes if an entry fails. */
  registerMany(entries: Iterable<readonly [string, unknown]>): Promise<void> {
    return this.registry.registerMany(entries);
  }

  /** Drain and unregister modules in input order, returning the outcome for each ID. */
  unregisterMany(moduleIds: Iterable<string>, timeoutMs?: number): Promise<boolean[]> {
    return this.registry.unregisterMany(moduleIds, timeoutMs);
  }

  /** Start a generation-specific batch with its own lifetime and progress. */
  startUnregisterMany(moduleIds: Iterable<string>, options?: UnregisterOptions): LifecycleOperation {
    return this.registry.startUnregisterMany(moduleIds, options);
  }

  /** Start or join Registry shutdown while retaining independent progress. */
  startShutdown(options: ShutdownOptions = {}): LifecycleOperation {
    return this.registry.startShutdown(options);
  }

  /** Stop admitting and drain modules in the Registry. */
  shutdown(timeoutMs: number = 5000): Promise<void> {
    try {
      this.registry.assertLifecycleWaitAllowed();
    } catch (error) {
      return Promise.reject(error);
    }
    return this.registry.shutdown(timeoutMs);
  }

  /**
   * Execute an async module call.
   */
  async call(
    moduleId: string,
    inputs?: Record<string, unknown> | null,
    context?: Context | null,
    versionHint?: string | null,
  ): Promise<Record<string, unknown>> {
    return this.executor.call(moduleId, inputs, context, versionHint);
  }

  /**
   * Async module call (alias for call).
   */
  async callAsync(
    moduleId: string,
    inputs?: Record<string, unknown> | null,
    context?: Context | null,
    versionHint?: string | null,
  ): Promise<Record<string, unknown>> {
    return this.executor.call(moduleId, inputs, context, versionHint);
  }

  /**
   * Stream module output chunk by chunk.
   */
  async *stream(
    moduleId: string,
    inputs?: Record<string, unknown> | null,
    context?: Context | null,
    versionHint?: string | null,
  ): AsyncGenerator<Record<string, unknown>> {
    yield* this.executor.stream(moduleId, inputs, context, versionHint);
  }

  /** Stream one invocation and inspect its canonical completion. */
  streamWithCompletion(
    moduleId: string,
    inputs?: Record<string, unknown> | null,
    context?: Context | null,
    versionHint?: string | null,
  ): StreamExecution {
    return this.executor.streamWithCompletion(moduleId, inputs, context, versionHint);
  }

  /**
   * Non-destructive preflight check without execution.
   */
  async validate(
    moduleId: string,
    inputs?: Record<string, unknown> | null,
    context?: Context | null,
  ): Promise<PreflightResult> {
    return this.executor.validate(moduleId, inputs, context);
  }

  listCallable(context: Context | null = null, options: CapabilitySearchOptions = {}): CapabilityPage {
    return this.executor.listCallable(context, options);
  }

  getCallableDefinitions(moduleIds: readonly string[], context: Context | null = null): CallableDefinition[] {
    return this.executor.getCallableDefinitions(moduleIds, context);
  }

  getCallableDefinition(
    moduleId: string, context: Context | null = null, versionHint: string | null = null,
  ): CallableDefinition | null {
    return this.executor.getCallableDefinition(moduleId, context, versionHint);
  }

  getCallableDescriptor(
    moduleId: string, context: Context | null = null, versionHint: string | null = null,
  ): ModuleDescriptor | null {
    return this.executor.getCallableDescriptor(moduleId, context, versionHint);
  }

  /**
   * Get module description info (for AI/LLM use).
   */
  describe(moduleId: string): string {
    return this.registry.describe(moduleId);
  }

  /**
   * Add class-based middleware. Returns self for chaining.
   */
  use(middleware: Middleware): APCore {
    this.executor.use(middleware);
    return this;
  }

  /**
   * Add before function middleware. Returns self for chaining.
   */
  useBefore(callback: (moduleId: string, inputs: Record<string, unknown>, context: Context) => Record<string, unknown> | null): APCore {
    this.executor.useBefore(callback);
    return this;
  }

  /**
   * Add after function middleware. Returns self for chaining.
   */
  useAfter(callback: (moduleId: string, inputs: Record<string, unknown>, output: Record<string, unknown>, context: Context) => Record<string, unknown> | null): APCore {
    this.executor.useAfter(callback);
    return this;
  }

  /**
   * Remove middleware by identity. Returns true if found and removed.
   */
  remove(middleware: Middleware): boolean {
    return this.executor.remove(middleware);
  }

  /**
   * Attach a step middleware to every pipeline step. Delegates to
   * {@link Executor.addStepMiddleware}. Returns self for chaining.
   */
  addStepMiddleware(middleware: StepMiddleware): APCore {
    this.executor.addStepMiddleware(middleware);
    return this;
  }

  /**
   * Return sorted list of registered module IDs, optionally filtered.
   */
  listModules(options?: { tags?: string[]; prefix?: string }): string[] {
    return this.registry.list(options);
  }

  /**
   * Assemble a pure-memory governed APCore client with zero Config/sys_modules/EventEmitter coupling.
   */
  static inMemory(options: APCoreInMemoryOptions = {}): APCore {
    return new APCore(options);
  }
}
