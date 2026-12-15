/**
 * Exercises standalone strategies and the governed Executor's fixed pipeline.
 */

import { AllowAllAuthorizer as LocalTestAuthorizer } from '../src/authorizer.js';
import { NoopAuditSink as LocalTestAuditSink } from '../src/audit.js';
import { describe, it, expect, beforeEach } from 'vitest';
import { Type } from '@sinclair/typebox';
import { Context } from '../src/context.js';
import { Executor } from '../src/executor.js';
import { Registry } from '../src/registry/registry.js';
import { FunctionModule } from '../src/decorator.js';
import { PipelineEngine } from '../src/pipeline.js';
import { InvalidInputError } from '../src/errors.js';
import {
  buildStandardStrategy,
  buildInternalStrategy,
  buildTestingStrategy,
  buildPerformanceStrategy,
} from '../src/builtin-steps.js';
import { MiddlewareManager } from '../src/middleware/manager.js';
import type { StandardStrategyDeps } from '../src/builtin-steps.js';

// ---------------------------------------------------------------------------
// Helpers
// ---------------------------------------------------------------------------

function makeRegistry(): Registry {
  const reg = new Registry();
  const mod = new FunctionModule({
    execute: (inputs) => ({ greeting: `Hello, ${inputs['name'] ?? 'world'}!` }),
    moduleId: 'test.greet',
    inputSchema: Type.Object({ name: Type.Optional(Type.String()) }),
    outputSchema: Type.Object({ greeting: Type.String() }),
    description: 'Greet module',
  });
  reg.register('test.greet', mod);
  return reg;
}

function makeDeps(registry: Registry): StandardStrategyDeps {
  return {
    settings: null,
    registry,
    acl: null,
    approvalHandler: null,
    middlewareManager: new MiddlewareManager(),
  };
}

// ---------------------------------------------------------------------------
// Task 2: preset-strategies
// ---------------------------------------------------------------------------

describe('Preset strategy factories', () => {
  let deps: StandardStrategyDeps;

  beforeEach(() => {
    deps = makeDeps(makeRegistry());
  });

  it('buildStandardStrategy creates 11-step strategy with toggle inlined into module_lookup', () => {
    const strategy = buildStandardStrategy(deps);
    expect(strategy.name).toBe('standard');
    // PROTOCOL_SPEC §5 11-step pipeline; toggle check is inlined into
    // BuiltinModuleLookup rather than a separate step (sync A-D-011).
    expect(strategy.steps.length).toBe(11);
    expect(strategy.stepNames()).toContain('context_creation');
    expect(strategy.stepNames()).not.toContain('toggle_gate');
    expect(strategy.stepNames()).toContain('module_lookup');
    expect(strategy.stepNames()).toContain('acl_check');
    expect(strategy.stepNames()).toContain('approval_gate');
    expect(strategy.stepNames()).toContain('output_validation');
  });

  it('buildInternalStrategy skips ACL and approval', () => {
    const strategy = buildInternalStrategy(deps);
    expect(strategy.name).toBe('internal');
    expect(strategy.stepNames()).not.toContain('acl_check');
    expect(strategy.stepNames()).not.toContain('approval_gate');
    expect(strategy.stepNames()).toContain('context_creation');
    expect(strategy.stepNames()).toContain('module_lookup');
    expect(strategy.stepNames()).toContain('execute');
    expect(strategy.stepNames()).toContain('return_result');
  });

  it('buildTestingStrategy removes acl, approval, and call chain guard (8 steps)', () => {
    const strategy = buildTestingStrategy(deps);
    expect(strategy.name).toBe('testing');
    expect(strategy.steps.length).toBe(8);
    expect(strategy.stepNames()).toEqual([
      'context_creation',
      'module_lookup',
      'middleware_before',
      'input_validation',
      'execute',
      'output_validation',
      'middleware_after',
      'return_result',
    ]);
  });

  it('buildPerformanceStrategy skips middleware before and after', () => {
    const strategy = buildPerformanceStrategy(deps);
    expect(strategy.name).toBe('performance');
    expect(strategy.stepNames()).not.toContain('middleware_before');
    expect(strategy.stepNames()).not.toContain('middleware_after');
    expect(strategy.stepNames()).toContain('acl_check');
    expect(strategy.stepNames()).toContain('input_validation');
    expect(strategy.stepNames()).toContain('execute');
  });
});

describe('Standalone PipelineEngine', () => {
  it.each([
    buildStandardStrategy,
    buildTestingStrategy,
    buildInternalStrategy,
    buildPerformanceStrategy,
  ])('executes %p with full step traces', async (build) => {
    const strategy = build(makeDeps(makeRegistry()));
    const [output, trace] = await new PipelineEngine().run(strategy, {
      moduleId: 'test.greet',
      inputs: { name: 'Trace' },
      context: Context.create(),
    });
    expect(output).toEqual({ greeting: 'Hello, Trace!' });
    expect(trace).toMatchObject({ moduleId: 'test.greet', strategyName: strategy.name, success: true });
    expect(trace.steps.map((step) => step.name)).toEqual(strategy.stepNames());
    for (const step of trace.steps) {
      expect(step.durationMs).toBeGreaterThanOrEqual(0);
      expect(step.skipped).toBe(false);
    }
  });
});

describe('Executor fixed governed pipeline', () => {
  function makeExecutor(registry = makeRegistry()): Executor {
    return new Executor({ registry, authorizer: new LocalTestAuthorizer(), auditSink: new LocalTestAuditSink() });
  }

  it.each(['standard', 'testing', 'internal', 'performance', 'unknown'])(
    'rejects the former constructor strategy %s', (strategy) => {
      const registry = makeRegistry();
      const legacyOptions = { registry, strategy };
      expect(() => new Executor(legacyOptions)).toThrow(InvalidInputError);
    },
  );

  it('rejects a standalone strategy even when supplied as an instance', () => {
    const registry = makeRegistry();
    const legacyOptions = { registry, strategy: buildStandardStrategy(makeDeps(registry)) };
    expect(() => new Executor(legacyOptions)).toThrow(InvalidInputError);
  });

  it('rejects per-call strategy overrides', async () => {
    const registry = makeRegistry();
    const executor = makeExecutor(registry);
    await expect(executor.callWithTrace('test.greet', {}, null, {
      // @ts-expect-error JavaScript callers must also be unable to bypass the governed pipeline.
      strategy: buildInternalStrategy(makeDeps(registry)),
    })).rejects.toThrow(InvalidInputError);
  });

  it.each([{}, null])('executes empty input %j and returns a governed trace', async (inputs) => {
    const [output, trace] = await makeExecutor().callWithTrace('test.greet', inputs);
    expect(output).toEqual({ greeting: 'Hello, world!' });
    expect(trace).toMatchObject({ moduleId: 'test.greet', strategyName: 'governed', success: true });
    expect(trace.totalDurationMs).toBeGreaterThanOrEqual(0);
  });

  it('describes the fixed governed pipeline', () => {
    const executor = makeExecutor();
    const info = executor.describePipeline();
    expect(info.name).toBe('governed');
    expect(executor.listStrategies()).toEqual([info]);
    expect(executor.currentStrategy.info()).toEqual(info);
  });
});
