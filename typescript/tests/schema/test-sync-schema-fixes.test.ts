/**
 * Cross-language sync regressions for the schema layer.
 *
 * W1 — `minContains: 0` must make `contains` vacuously satisfiable
 *      (JSON Schema 2020-12 §6.4.5). TypeBox short-circuits on a zero match
 *      count before consulting `minContains`, so the trio has to be routed
 *      through the applicator evaluator instead.
 */

import { describe, it, expect } from 'vitest';
import { jsonSchemaToTypeBox } from '../../src/schema/loader-pure.js';
import { SchemaValidator } from '../../src/schema/validator.js';

function isValid(schema: Record<string, unknown>, value: unknown): boolean {
  const validator = new SchemaValidator(false);
  return validator.validate(value as Record<string, unknown>, jsonSchemaToTypeBox(schema)).valid;
}

// ---------------------------------------------------------------------------
// W1 — minContains: 0
// ---------------------------------------------------------------------------

describe('W1: minContains: 0 makes `contains` vacuously satisfiable', () => {
  const schema = { type: 'array', contains: { type: 'number' }, minContains: 0 };

  it('accepts an array with zero matching elements', () => {
    expect(isValid(schema, ['a', 'b'])).toBe(true);
  });

  it('accepts an empty array', () => {
    expect(isValid(schema, [])).toBe(true);
  });

  it('still accepts an array with matching elements', () => {
    expect(isValid(schema, [1, 'a'])).toBe(true);
  });

  it('still enforces maxContains alongside minContains: 0', () => {
    const capped = {
      type: 'array',
      contains: { type: 'number' },
      minContains: 0,
      maxContains: 2,
    };
    expect(isValid(capped, ['a'])).toBe(true);
    expect(isValid(capped, [1, 2])).toBe(true);
    expect(isValid(capped, [1, 2, 3])).toBe(false);
  });

  it('leaves the default minContains: 1 behaviour unchanged', () => {
    const required = { type: 'array', contains: { type: 'number' } };
    expect(isValid(required, ['a'])).toBe(false);
    expect(isValid(required, ['a', 1])).toBe(true);
  });

  it('leaves an explicit minContains > 0 unchanged', () => {
    const twoPlus = { type: 'array', contains: { type: 'number' }, minContains: 2 };
    expect(isValid(twoPlus, [1])).toBe(false);
    expect(isValid(twoPlus, [1, 2])).toBe(true);
  });
});
