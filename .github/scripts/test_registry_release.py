import importlib.util
import unittest
from pathlib import Path

spec = importlib.util.spec_from_file_location("registry_release", Path(__file__).with_name("registry-release.py"))
registry_release = importlib.util.module_from_spec(spec)
spec.loader.exec_module(registry_release)

commit = "a" * 40
other = "b" * 40
tag = "core/python/v0.34.1"


class PlanOutputsTest(unittest.TestCase):
    def test_a_missing_tag_publishes(self):
        self.assertEqual(
            registry_release.plan_outputs(commit, "0.34.1", tag, None),
            {"commit": commit, "version": "0.34.1", "tag": tag, "skip": "false"},
        )

    def test_a_tag_at_the_release_commit_is_skipped(self):
        outputs = registry_release.plan_outputs(commit, "0.34.1", tag, commit)
        self.assertEqual(outputs["skip"], "true")
        self.assertIn(commit, outputs["reason"])

    def test_a_tag_from_an_earlier_commit_is_skipped_with_that_commit(self):
        outputs = registry_release.plan_outputs(other, "0.34.1", tag, commit)
        self.assertEqual(outputs["skip"], "true")
        self.assertIn(tag, outputs["reason"])
        self.assertIn(commit, outputs["reason"])


if __name__ == "__main__":
    unittest.main()
