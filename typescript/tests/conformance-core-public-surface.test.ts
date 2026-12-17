import { readFileSync } from 'node:fs';
import { join } from 'node:path';
import { expect, it } from 'vitest';
import * as contract from '../src/contract.js';
import * as experimental from '../src/experimental.js';
import * as runtime from '../src/runtime.js';
import * as root from '../src/index.js';
import { findFixturesRoot } from './spec-repo.js';

const surfaces = { contract, experimental, root, runtime };
const fixture = JSON.parse(readFileSync(join(findFixturesRoot(), 'core_public_surface.json'), 'utf8')) as {
  test_cases: {
    id: string;
    surface: keyof typeof surfaces;
    typescript: string;
    expected: { available: boolean };
  }[];
};

it.each(fixture.test_cases)('$id', (entry) => {
  expect(Object.hasOwn(surfaces[entry.surface], entry.typescript)).toBe(entry.expected.available);
});
