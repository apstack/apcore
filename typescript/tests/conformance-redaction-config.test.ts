/** Schema-directed capture cases from the Core redaction fixture. */
import { describe, expect, it } from 'vitest';
import * as fs from 'node:fs';
import * as path from 'node:path';
import { createRedactionRules } from '../src/utils/redaction-rules.js';
import { redactSensitive } from '../src/executor.js';
import { findFixturesRoot } from './spec-repo.js';

interface CaptureCase {
  id: string;
  schema?: Record<string, unknown>;
  input: Record<string, unknown>;
  expected: Record<string, unknown>;
  redaction_config: { sensitive_keys: string[] | null; regex_patterns: string[]; replacement: string };
}

function loadFixture(name: string): { test_cases: CaptureCase[] } {
  return JSON.parse(fs.readFileSync(path.join(findFixturesRoot(), `${name}.json`), 'utf-8'));
}

const fixture = loadFixture("schema_redaction");
const cases = fixture.test_cases.filter(
  (test): test is CaptureCase & { schema: Record<string, unknown> } => test.schema !== undefined,
);

describe('Core schema capture in schema_redaction.json', () => {
  it('drives the schema cases', () => {
    expect(cases.map(test => test.id)).toEqual([
      "deep_capture_preserves_correlation_and_redacts_sensitive_fields",
      "dynamic_reference_uses_outer_redaction_anchor",
      "custom_capture_replacement_preserves_null_and_matches_unicode",
      "x_sensitive_inside_an_any_of_branch_is_redacted",
      "x_sensitive_in_any_branch_redacts_the_value_whichever_branch_it_matches",
      "x_sensitive_in_an_all_of_branch_is_redacted",
      "properties_declared_inside_a_branch_are_walked",
      "a_combinator_without_a_marker_stays_visible",
      "array_items_marked_inside_a_branch_are_redacted",
    ]);
  });

  it.each(cases)('$id', ({ schema, input, expected, redaction_config }) => {
    const rules = createRedactionRules({
      sensitiveKeys: redaction_config.sensitive_keys ?? undefined,
      regexPatterns: redaction_config.regex_patterns,
      replacement: redaction_config.replacement,
    });
    expect(redactSensitive(structuredClone(input), schema, rules)).toEqual(expected);
  });
});
