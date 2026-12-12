/** In-memory decorator contracts. */

import { beforeEach, describe, expect, it } from 'vitest';
import { Type } from '@sinclair/typebox';
import { module, FunctionModule } from '../src/decorator.js';
import { InvalidInputError } from '../src/errors.js';
import { Registry } from '../src/registry/registry.js';

const InputSchema = Type.Object({ name: Type.String(), count: Type.Number() });
const OutputSchema = Type.Object({ result: Type.Unknown() });
let registry: Registry;

beforeEach(() => { registry = new Registry(); });

describe("Contract: module", () => {
  // The Python untyped-param rule has no TS equivalent: module() takes explicit
  // schemas and never inspects a function signature. The closest real input
  // failure is a missing `id`, which raises InvalidInputError.
  it("decorator_bindings.module.input.func_or_none.untyped_param_no_schema: missing id rejected (TS has no signature inference)", () => {
    let caught: unknown;
    try {
      // Omit `id` to exercise the runtime guard. The TS type does not require a
      // compile error here (unlike Python signature inference), so the rejection
      // is purely a runtime check below.
      module({
        inputSchema: InputSchema,
        outputSchema: OutputSchema,
        execute: (i) => ({ result: i }),
      } as Parameters<typeof module>[0]);
    } catch (e) {
      caught = e;
    }
    expect(caught).toBeInstanceOf(InvalidInputError);
    expect((caught as InvalidInputError).code).toBe('GENERAL_INVALID_INPUT');
  });

  // Python raises FuncMissingTypeHintError(FUNC_MISSING_TYPE_HINT) from @module.
  // TS module() never performs signature inference, so it cannot raise it.
  // The error class exists but is unreachable from module(); skip as a gap.
  it.skip("decorator_bindings.module.error.FUNC_MISSING_TYPE_HINT: missing symbol — module() performs no signature inference (contract gap)", () => {
    // intentionally empty: see file-level divergence note #1
  });

  // Same as above for the missing-return-type rule.
  it.skip("decorator_bindings.module.error.FUNC_MISSING_RETURN_TYPE: missing symbol — module() performs no signature inference (contract gap)", () => {
    // intentionally empty: see file-level divergence note #1
  });

  it("decorator_bindings.module.property.async.false: module() is synchronous and returns a FunctionModule, never a Promise", () => {
    const result = module({
      id: 'spec.async_false',
      inputSchema: InputSchema,
      outputSchema: OutputSchema,
      execute: (i) => ({ result: i }),
    });
    expect(result).toBeInstanceOf(FunctionModule);
    expect(result).not.toBeInstanceOf(Promise);
    expect(typeof (result as unknown as { then?: unknown }).then).not.toBe('function');
  });

  it("decorator_bindings.module.property.thread_safe.true: >=8 concurrent creations with distinct ids produce independent modules, no cross-talk", async () => {
    const tasks = Array.from({ length: 12 }, (_, i) =>
      Promise.resolve().then(() =>
        module({
          id: `spec.concurrent.${i}`,
          inputSchema: InputSchema,
          outputSchema: OutputSchema,
          execute: (x) => ({ result: x }),
        }),
      ),
    );
    const modules = await Promise.all(tasks);
    expect(modules).toHaveLength(12);
    expect(modules.every((m) => m instanceof FunctionModule)).toBe(true);
    const ids = modules.map((m) => m.moduleId).sort();
    const expected = Array.from({ length: 12 }, (_, i) => `spec.concurrent.${i}`).sort();
    expect(ids).toEqual(expected);
  });

  it("decorator_bindings.module.property.pure.false_when_registry: passing a registry mutates registry state (observable via registry.has)", () => {
    expect(registry.has('spec.pure.registered')).toBe(false);
    module({
      id: 'spec.pure.registered',
      inputSchema: InputSchema,
      outputSchema: OutputSchema,
      execute: (i) => ({ result: i }),
      registry,
    });
    expect(registry.has('spec.pure.registered')).toBe(true);
  });
});
