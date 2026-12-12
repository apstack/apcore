import importlib.util
import os
import tempfile
import unittest
from pathlib import Path
from unittest.mock import patch

spec = importlib.util.spec_from_file_location("registry_release", Path(__file__).with_name("registry-release.py"))
registry_release = importlib.util.module_from_spec(spec)
spec.loader.exec_module(registry_release)

commit = "a" * 40
other = "b" * 40
tag = "core/python/v0.34.1"


class PlanOutputsTest(unittest.TestCase):
    def test_plan_accepts_rc_zero_in_each_registrys_canonical_format(self):
        for language, version in (("python", "0.35.0rc0"), ("rust", "0.35.0-rc.0")):
            with self.subTest(language=language), tempfile.TemporaryDirectory() as tmp:
                output = Path(tmp) / "output"
                section = "project" if language == "python" else "package"
                manifest = f'[{section}]\nname = "apcore"\nversion = "{version}"\n'
                env = {
                    "RELEASE_LANGUAGE": language,
                    "RELEASE_COMMIT": commit,
                    "RELEASE_PACKAGE": "apcore",
                    "TAG_PREFIX": f"core/{language}",
                    "GITHUB_OUTPUT": str(output),
                }
                with patch.dict(os.environ, env), patch.object(
                    registry_release, "git", side_effect=["", manifest, ""]
                ):
                    registry_release.plan()
                self.assertIn(f"version={version}\n", output.read_text())
                self.assertIn(f"tag=core/{language}/v{version}\n", output.read_text())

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
