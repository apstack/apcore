import { readFileSync } from 'node:fs';
import { join } from 'node:path';
import { describe, expect, it } from 'vitest';
import { Context } from '../src/index.js';
import { findFixturesRoot } from './spec-repo.js';

interface DelegationCase {
  readonly id: string;
  readonly input: {
    readonly identity: Record<string, unknown>;
    readonly default_effect?: 'allow' | 'deny';
  };
  readonly expected: {
    readonly valid: boolean;
    readonly depth?: number;
    readonly subject_id?: string;
    readonly effect?: 'allow' | 'deny';
  };
}

const fixture = JSON.parse(readFileSync(join(findFixturesRoot(), 'identity_delegation.json'), 'utf8')) as {
  readonly test_cases: readonly DelegationCase[];
};

describe('identity_delegation.json', () => {
  it.each(fixture.test_cases)('$id', async ({ input, expected }) => {
    const restore = (): Context => Context.fromJSON({ identity: input.identity });
    if (!expected.valid) {
      expect(restore).toThrow(expect.objectContaining({ code: 'GENERAL_INVALID_INPUT' }));
      return;
    }
    const context = restore();
    expect(context.identity?.delegationDepth).toBe(expected.depth);
    expect(context.identity?.rootSubject.id).toBe(expected.subject_id);

  });
});
