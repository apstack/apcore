"""Validate named Kit test declarations in migrated decision references."""

import unittest

from conformance.check_decision_coverage import declares_kit_test


class KitDecisionReferencesTests(unittest.TestCase):
    def test_python_resolves_the_test_in_the_named_class(self):
        active = "class TestPolicy:\n    async def test_rule(self): ...\n"
        self.assertTrue(declares_kit_test("python", active, "TestPolicy::test_rule"))
        self.assertFalse(declares_kit_test("python", active, "TestOther::test_rule"))
        self.assertFalse(declares_kit_test("python", "@pytest.mark.skip\n" + active, "TestPolicy::test_rule"))

    def test_typescript_requires_the_title_of_an_active_test(self):
        self.assertTrue(declares_kit_test("typescript", 'it.each([true, false])("checks %s", () => {});', "checks %s"))
        self.assertFalse(declares_kit_test("typescript", '// mentions "checks %s"', "checks %s"))
        self.assertFalse(declares_kit_test("typescript", 'it.skip("checks %s", () => {});', "checks %s"))

    def test_rust_requires_an_unignored_test_attribute(self):
        active = "#[tokio::test]\nasync fn checks_rule() {}\n"
        self.assertTrue(declares_kit_test("rust", active, "checks_rule"))
        self.assertFalse(declares_kit_test("rust", "async fn checks_rule() {}", "checks_rule"))
        self.assertFalse(declares_kit_test("rust", "#[ignore]\n" + active, "checks_rule"))
