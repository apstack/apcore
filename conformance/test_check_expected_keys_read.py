"""Regression tests for independent per-SDK fixture checks."""

import unittest

from .check_expected_keys_read import missing_by_sdk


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
