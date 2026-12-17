"""Regression tests for independent per-SDK fixture checks."""

import unittest

from .check_expected_keys_read import fixture_blocks, missing_by_sdk


class ExpectedKeyTests(unittest.TestCase):
    def test_other_drivers_cannot_cover_a_misspelling(self):
        sources = {
            "python": 'assert result == tc["expected"]',
            "typescript": "expect(leaked).toBe(expected.credential_leaked_to_module)",
            "rust": 'assert_eq!(leaked, expected["credential_leaked"]);',
        }
        self.assertEqual(
            missing_by_sdk({"credential_leaked"}, sources),
            {"typescript": ["credential_leaked"]},
        )

    def test_individual_assertions_do_not_cover_the_whole_object(self):
        sources = {
            "python": 'assert code == case["expected"]["code"]',
            "typescript": "expect(actual).toEqual(tc.expected.code)",
            "rust": "assert_eq!(receipt.reason, expected);",
        }
        self.assertEqual(
            missing_by_sdk({"module_starts"}, sources),
            {sdk: ["module_starts"] for sdk in sources},
        )

    def test_object_comparisons_and_dot_access(self):
        sources = {
            "python": 'assert result == tc["expected"]',
            "typescript": "expect(got).toBe(tc.expected.module_starts)",
            "rust": 'assert_eq!(actual, case["expected"], "mismatch");',
        }
        self.assertEqual(missing_by_sdk({"module_starts"}, sources), {})

    def test_sibling_fixture_in_same_file_cannot_cover_a_typo(self):
        sources = {
            "python": """TARGET = "target.json"
@pytest.mark.parametrize("case", load(TARGET))
def test_target(case):
    assert expected["executeed"]
def test_other():
    assert actual == load("other.json")["expected"]
""",
            "typescript": """describe('suite', () => {
  describe('first', () => {
    const fixture = load('target.json');
    expect(value).toBe(expected.executeed);
  });
  describe('second', () => {
    const fixture = load('other.json');
    expect(value).toBe(expected.executed);
  });
});
""",
            "rust": """async fn test_target() {
    let case = load("target.json");
    assert_eq!(result, expected["executeed"]);
}
fn test_other() {
    let case = load("other.json");
    assert_eq!(result, expected["executed"]);
}
""",
        }
        scoped = {sdk: fixture_blocks(sdk, source, "target") for sdk, source in sources.items()}
        self.assertEqual(missing_by_sdk({"executed", "executeed"}, scoped),
                         {sdk: ["executed"] for sdk in sources})

    def test_nested_suite_uses_fixture_alias_without_sibling_wholesale_assertion(self):
        source = """describe('suite', () => {
  const target = loadFixture('target');
  describe('first', () => {
    target.test_cases.forEach(tc => {
      expect(actual).toBe(tc.expected.executeed);
    });
  });
  const other = loadFixture('other');
  describe('second', () => {
    other.test_cases.forEach(tc => {
      expect(actual).toEqual(tc.expected);
    });
  });
});
"""
        scoped = {"typescript": fixture_blocks("typescript", source, "target")}
        self.assertEqual(missing_by_sdk({"executed", "executeed"}, scoped), {"typescript": ["executed"]})

    def test_real_typescript_drivers_isolate_nested_fixture_consumers(self):
        from pathlib import Path

        driver = Path(__file__).resolve().parents[1] / "typescript/tests/conformance.test.ts"
        source = driver.read_text(encoding="utf-8")
        # The same string is also an expected field in context_create.
        chain = fixture_blocks("typescript", source, "call_chain")
        self.assertIn("callChainFixture.test_cases", chain)
        self.assertNotIn("expected['call_chain']", chain)
        stem = "error_fingerprinting"
        key = "first_entry_count"
        self.assertIn(key, fixture_blocks("typescript", source, stem))
        mutant = fixture_blocks("typescript", source.replace(key, key + "_typo"), stem)
        self.assertEqual(missing_by_sdk({key}, {"typescript": mutant}), {"typescript": [key]})
