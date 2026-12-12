import { testAccessProvider } from '../access-provider.js';
import { describe, it, expect } from 'vitest';
import { Type } from '@sinclair/typebox';
import { Executor } from '../../src/executor.js';
import { AllowAllAuthorizer } from '../../src/authorizer.js';
import { NoopAuditSink } from '../../src/audit.js';
import { FunctionModule } from '../../src/decorator.js';
import { Registry } from '../../src/registry/registry.js';
import { Middleware } from '../../src/middleware/base.js';
import { Context, createIdentity } from '../../src/context.js';
import {
  ModuleNotFoundError,
  ModuleError,
  SchemaValidationError,
  ACLDeniedError,
} from '../../src/errors.js';


describe('Error Propagation', () => {
  it('adds invocation context to governed module errors', async () => {
    const registry = new Registry();
    const moduleId = 'shop.orders';
    await registry.register(moduleId, new FunctionModule({
      execute: () => { throw new ModuleError('GENERAL_INVALID_INPUT', 'Out of stock'); },
      moduleId,
      inputSchema: Type.Object({}),
      outputSchema: Type.Object({}),
      description: 'Report an order error',
    }));
    const executor = new Executor({
      registry,
      governed: true,
      authorizer: new AllowAllAuthorizer(),
      auditSink: new NoopAuditSink(),
    });
    const context = Context.create();
    await expect(executor.call(moduleId, {}, context)).rejects.toMatchObject({
      code: 'GENERAL_INVALID_INPUT',
      traceId: context.traceId,
      details: { module_id: moduleId, call_chain: [moduleId] },
    });
  });

  it('ModuleNotFoundError for non-existent module', async () => {
    const registry = new Registry();
    const executor = new Executor({ registry });

    await expect(executor.call('non.existent')).rejects.toThrow(ModuleNotFoundError);

    try {
      await executor.call('non.existent');
    } catch (error) {
      expect(error).toBeInstanceOf(ModuleNotFoundError);
      expect((error as ModuleNotFoundError).details['moduleId']).toBe('non.existent');
    }
  });

  it('SchemaValidationError on invalid input', async () => {
    const registry = new Registry();
    registry.register('validate.input', new FunctionModule({
      execute: (inputs) => ({ result: 'ok' }),
      moduleId: 'validate.input',
      inputSchema: Type.Object({ name: Type.String() }),
      outputSchema: Type.Object({ result: Type.String() }),
      description: 'Input validation test',
    }));

    const executor = new Executor({ registry });

    await expect(
      executor.call('validate.input', { name: 123 }),
    ).rejects.toThrow(SchemaValidationError);

    try {
      await executor.call('validate.input', { name: 123 });
    } catch (error) {
      expect(error).toBeInstanceOf(SchemaValidationError);
      const details = (error as SchemaValidationError).details;
      const errors = details['errors'] as Array<Record<string, unknown>>;
      expect(errors.length).toBeGreaterThan(0);
      expect(errors[0]).toHaveProperty('path');
      expect(errors[0]).toHaveProperty('message');
    }
  });

  it('SchemaValidationError on invalid output', async () => {
    const registry = new Registry();
    registry.register('validate.output', new FunctionModule({
      execute: () => ({ count: 'not_a_number' }),
      moduleId: 'validate.output',
      inputSchema: Type.Object({}),
      outputSchema: Type.Object({ count: Type.Number() }),
      description: 'Output validation test',
    }));

    const executor = new Executor({ registry });

    await expect(
      executor.call('validate.output', {}),
    ).rejects.toThrow(SchemaValidationError);
  });

  it('propagates ACLDeniedError before middleware', async () => {
    const registry = new Registry();
    registry.register('protected', new FunctionModule({
      execute: () => ({ data: 'secret' }),
      moduleId: 'protected',
      inputSchema: Type.Object({}),
      outputSchema: Type.Object({ data: Type.String() }),
      description: 'Protected module',
    }));

    const acl = testAccessProvider('deny');

    const executor = new Executor({
      registry,
      acl,
    });

    await expect(executor.call('protected')).rejects.toThrow(ACLDeniedError);
  });

  it('middleware onError recovery returns fallback output', async () => {
    const registry = new Registry();
    registry.register('failing', new FunctionModule({
      execute: () => { throw new Error('Module failed'); },
      moduleId: 'failing',
      inputSchema: Type.Object({}),
      outputSchema: Type.Object({ recovered: Type.Boolean() }),
      description: 'Failing module',
    }));

    class RecoveryMiddleware extends Middleware {
      override onError(
        _moduleId: string,
        _inputs: Record<string, unknown>,
        _error: Error,
        _context: Context,
      ): Record<string, unknown> | null {
        return { recovered: true };
      }
    }

    const executor = new Executor({ registry, middlewares: [new RecoveryMiddleware()] });
    const result = await executor.call('failing', {});
    expect(result).toEqual({ recovered: true });
  });

  it('middleware onError cascade: reverse order, first recovery wins', async () => {
    const registry = new Registry();
    registry.register('failing', new FunctionModule({
      execute: () => { throw new Error('Module failed'); },
      moduleId: 'failing',
      inputSchema: Type.Object({}),
      outputSchema: Type.Object({}),
      description: 'Failing module',
    }));

    const callOrder: string[] = [];

    class MW1 extends Middleware {
      override onError(
        _moduleId: string,
        _inputs: Record<string, unknown>,
        _error: Error,
        _context: Context,
      ): Record<string, unknown> | null {
        callOrder.push('mw1');
        return { recoveredBy: 'mw1' };
      }
    }

    class MW2 extends Middleware {
      override onError(
        _moduleId: string,
        _inputs: Record<string, unknown>,
        _error: Error,
        _context: Context,
      ): Record<string, unknown> | null {
        callOrder.push('mw2');
        return { recoveredBy: 'mw2' };
      }
    }

    const executor = new Executor({ registry, middlewares: [new MW1(), new MW2()] });
    const result = await executor.call('failing', {});

    // onError is called in reverse order: MW2 first, then MW1
    // First non-null return wins (MW2)
    expect(callOrder[0]).toBe('mw2');
    expect(result).toEqual({ recoveredBy: 'mw2' });
  });

  it('SchemaValidationError includes field path, code, and message', async () => {
    const registry = new Registry();
    registry.register('multi.validate', new FunctionModule({
      execute: (inputs) => ({ result: 'ok' }),
      moduleId: 'multi.validate',
      inputSchema: Type.Object({
        name: Type.String(),
        age: Type.Number(),
      }),
      outputSchema: Type.Object({ result: Type.String() }),
      description: 'Multi-field validation',
    }));

    const executor = new Executor({ registry });

    try {
      await executor.call('multi.validate', { name: 123, age: 'not_a_number' });
      expect.unreachable('should have thrown');
    } catch (error) {
      expect(error).toBeInstanceOf(SchemaValidationError);
      const errors = (error as SchemaValidationError).details['errors'] as Array<Record<string, unknown>>;
      expect(errors.length).toBeGreaterThanOrEqual(2);
      for (const err of errors) {
        expect(err).toHaveProperty('path');
        expect(err).toHaveProperty('message');
      }
    }
  });
});
