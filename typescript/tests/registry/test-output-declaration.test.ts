import { AllowAllAuthorizer as LocalTestAuthorizer } from '../../src/authorizer.js';
import { InMemoryAuditSink as LocalTestAuditSink } from '../../src/audit.js';
import { Executor, Registry, STREAMING_MARKER } from '../../src/index.js';
import { jsonSchemaToTypeBox } from '../../src/schema/loader-pure.js';
import { describe, expect, it, vi } from 'vitest';

const skill = 'reports.download';

function download() {
  return {
    description: 'Download an archived report',
    inputSchema: { type: 'object' },
    outputSchema: {
      type: 'object',
      properties: { report: { type: 'string', enum: ['opaque'], 'x-a2a-artifact': true } },
      required: ['report'],
    },
    async execute() { return { report: 'opaque' }; },
  };
}

describe('Registry.captureOutputDeclaration', () => {
  it('preserves the detached authored schema across invocation', async () => {
    const registry = new Registry();
    const module = download();
    const schema = structuredClone(module.outputSchema);
    await registry.register(skill, module);
    const declaration = registry.captureOutputDeclaration(skill);
    expect(declaration?.streaming).toBe(false);
    expect(declaration?.schema).toEqual(schema);
    expect(await new Executor({ registry, authorizer: new LocalTestAuthorizer(), auditSink: new LocalTestAuditSink() }).call(skill, {})).toEqual({ report: 'opaque' });
    expect(declaration?.isCurrent()).toBe(true);
    expect(registry.captureOutputDeclaration(skill)?.schema).toEqual(schema);
    if (declaration) declaration.schema.properties = {};
    expect(registry.captureOutputDeclaration(skill)?.schema).toEqual(schema);
    expect(declaration?.isCurrent()).toBe(true);
  });

  it('rejects schema drift and a new registration of the same module instance', async () => {
    const registry = new Registry();
    const module = download();
    await registry.register(skill, module);
    const declaration = registry.captureOutputDeclaration(skill);
    module.outputSchema.properties.report['x-a2a-artifact'] = false;
    expect(declaration?.isCurrent()).toBe(false);
    module.outputSchema.properties.report['x-a2a-artifact'] = true;
    await registry.unregister(skill);
    expect(registry.captureOutputDeclaration(skill)).toBeNull();
    await registry.register(skill, module);
    expect(declaration?.isCurrent()).toBe(false);
    expect(registry.captureOutputDeclaration(skill)?.isCurrent()).toBe(true);
  });

  it('rejects drift in the compiled representation before and after capture', async () => {
    const registry = new Registry();
    const authored = download();
    const module = { ...authored, outputSchema: jsonSchemaToTypeBox(authored.outputSchema) };
    await registry.register(skill, module);
    const declaration = registry.captureOutputDeclaration(skill);
    await new Executor({ registry, authorizer: new LocalTestAuthorizer(), auditSink: new LocalTestAuditSink() }).call(skill, {});
    const compiled = (module.outputSchema['properties'] as Record<string, Record<string, unknown>>)['report'];
    compiled['x-sensitive'] = true;
    expect(declaration?.isCurrent()).toBe(false);
    expect(registry.captureOutputDeclaration(skill)).toBeNull();
  });

  it('rejects a declaration with a hidden sensitivity annotation', async () => {
    const registry = new Registry();
    const module = download();
    Object.defineProperty(module.outputSchema.properties.report, 'x-sensitive', { value: true });
    await registry.register(skill, module);
    expect(registry.captureOutputDeclaration(skill)).toBeNull();
  });

  it('rejects serialization hooks without invoking them', async () => {
    const registry = new Registry();
    const module = download();
    const report = module.outputSchema.properties.report;
    const toJSON = vi.fn(() => ({ type: 'string', 'x-a2a-artifact': true }));
    Object.defineProperty(report, 'toJSON', { value: toJSON });
    await registry.register(skill, module);
    expect(registry.captureOutputDeclaration(skill)).toBeNull();
    expect(toJSON).not.toHaveBeenCalled();
  });

  it('identifies native streaming modules', async () => {
    const registry = new Registry();
    await registry.register(skill, {
      ...download(), [STREAMING_MARKER]: true,
      async *stream() { yield { report: 'opaque' }; },
    });
    expect(registry.captureOutputDeclaration(skill)?.streaming).toBe(true);
  });
});
