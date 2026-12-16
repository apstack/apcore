import { readFileSync } from 'node:fs';
import { join } from 'node:path';
import { describe, expect, it } from 'vitest';
import { StaticAllowlistAuthorizer, type DecisionVerdict } from '../src/authorizer.js';
import { Context } from '../src/context.js';
import { createAnnotations } from '../src/module.js';
import type { ModuleDescriptor } from '../src/registry/types.js';
import { findFixturesRoot } from './spec-repo.js';

const fixture = JSON.parse(
  readFileSync(join(findFixturesRoot(), 'static_allowlist_authorizer.json'), 'utf8'),
) as {
  allowed_pairs: [string | null, string][];
  test_cases: {
    id: string;
    caller_id: string | null;
    target_id: string;
    expected: { verdict: DecisionVerdict; visible: boolean };
  }[];
};

describe('static_allowlist_authorizer.json', () => {
  const authorizer = new StaticAllowlistAuthorizer(fixture.allowed_pairs);
  it.each(fixture.test_cases)('$id', async ({ caller_id, target_id, expected }) => {
    const context = new Context(Context.create().traceId, caller_id);
    const annotations = createAnnotations();
    const descriptor: ModuleDescriptor = {
      moduleId: target_id, name: null, description: 'Reports', documentation: null,
      inputSchema: {}, outputSchema: {}, version: '1.0.0', tags: [], annotations,
      examples: [], metadata: {}, sunsetDate: null, dependencies: [],
    };
    const decision = await authorizer.authorize({
      moduleId: target_id, moduleVersion: descriptor.version, annotations, context,
      phase: 'pre_execute', inputs: null, canonicalArgsDigest: null, callerId: caller_id,
    });

    expect(decision.verdict).toBe(expected.verdict);
    expect(authorizer.checkVisibility(target_id, descriptor, context).visible).toBe(expected.visible);
  });
});
