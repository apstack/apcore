"""Regression checks for explicit Core-to-Kit fixture coverage."""

import json
import tempfile
import unittest
from pathlib import Path
from unittest.mock import patch

from conformance.check_driver_coverage import (
    KitDriver,
    RETIRED_DRIVERS,
    SDKS,
    core_fixture_inventory,
    fixture_inventory,
    paired_driver,
    rewritten_fixture_target,
)
from conformance.check_expected_keys_read import companion_expectations, expectation_groups, is_read


class PairedDriverTests(unittest.TestCase):
    def setUp(self):
        temp = tempfile.TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        self.root = Path(temp.name)
        self.core_fixture = self.root / "archive.json"
        self.owner = KitDriver("config/current.json", "python/tests/test_current.py", {"old": "new"})
        self.kit_fixture = self.root / self.owner.fixture
        self.test = self.root / self.owner.test
        for path in (self.kit_fixture, self.test):
            path.parent.mkdir(parents=True, exist_ok=True)
        self.write_cases(self.core_fixture, "retained", "old")
        self.write_cases(self.kit_fixture, "retained", "new")
        self.test.write_text('fixture = load_fixture("current.json")\ndef test_cases(): ...\n')

    @staticmethod
    def write_cases(path, *ids):
        path.write_text(json.dumps({"test_cases": [{"id": case_id} for case_id in ids]}))

    def test_verifies_named_driver_and_case_successors(self):
        self.assertEqual(paired_driver(self.core_fixture, self.root, self.owner), self.test)

    def test_rejects_missing_successor(self):
        self.write_cases(self.kit_fixture, "retained")
        with self.assertRaisesRegex(ValueError, "missing .*new"):
            paired_driver(self.core_fixture, self.root, self.owner)

    def test_only_explicitly_retired_cases_may_disappear(self):
        owner = KitDriver(self.owner.fixture, self.owner.test, retired_cases={"old": "ledger §7.4"})
        self.write_cases(self.kit_fixture, "retained")
        self.assertEqual(paired_driver(self.core_fixture, self.root, owner), self.test)
        self.write_cases(self.kit_fixture, "retained", "old")
        with self.assertRaisesRegex(ValueError, "stale named case retirement"):
            paired_driver(self.core_fixture, self.root, owner)

    def test_rejects_wrong_fixture_or_quarantined_driver(self):
        self.test.write_text('fixture = load_fixture("elsewhere.json")\ndef test_cases(): ...\n')
        with self.assertRaisesRegex(ValueError, "does not load"):
            paired_driver(self.core_fixture, self.root, self.owner)
        self.test.write_text(
            'fixture = load_fixture("current.json")\n@pytest.mark.skip\ndef test_cases(): ...\n'
        )
        with self.assertRaisesRegex(ValueError, "no active tests"):
            paired_driver(self.core_fixture, self.root, self.owner)

    def test_tracing_configuration_is_retired_in_all_sdks(self):
        for sdk in SDKS:
            self.assertIn(("tracing_from_config", sdk), RETIRED_DRIVERS)

    def test_archive_only_supplies_fully_migrated_fixtures(self):
        core = self.root / "core"
        core.mkdir()
        owners = {("archive", sdk): self.owner for sdk in SDKS}
        with patch("conformance.check_driver_coverage.FIXTURES", core), patch.dict(
            "conformance.check_driver_coverage.KIT_DRIVERS", owners, clear=True,
        ), patch.dict(
            "conformance.check_driver_coverage.CORE_FIXTURE_REPLACEMENTS", {}, clear=True,
        ):
            self.assertEqual(fixture_inventory(self.root), [self.core_fixture])
            with self.assertRaisesRegex(ValueError, "pass --archive-root"):
                fixture_inventory(None)
            with patch.dict("conformance.check_driver_coverage.KIT_DRIVERS",
                            {("archive", "python"): self.owner}, clear=True):
                with self.assertRaisesRegex(ValueError, "Core still owns"):
                    fixture_inventory(self.root)

    def test_core_inventory_excludes_only_fixtures_wholly_owned_by_kit(self):
        host = self.root / "host.json"
        shared = self.root / "shared.json"
        core = self.root / "new_core.json"
        for path in (host, shared, core):
            self.write_cases(path, "sample")
        owners = {(host.stem, sdk): self.owner for sdk in SDKS}
        owners[shared.stem, "python"] = self.owner
        with patch("conformance.check_driver_coverage.FIXTURES", self.root), patch.dict(
            "conformance.check_driver_coverage.KIT_DRIVERS", owners, clear=True,
        ):
            self.assertEqual(core_fixture_inventory(), [self.core_fixture, core, shared])

    def test_rewritten_fixture_preserves_case_coverage_after_archive(self):
        core = self.root / "core"
        core.mkdir()
        live = core / self.core_fixture.name
        successor = core / "governed.json"
        self.write_cases(live, "retained", "old")
        self.write_cases(successor, "new")
        replacements = {"archive": ("governed", {"retained": "new", "old": None})}
        with patch("conformance.check_driver_coverage.FIXTURES", core), patch.dict(
            "conformance.check_driver_coverage.KIT_DRIVERS", {}, clear=True,
        ), patch.dict(
            "conformance.check_driver_coverage.CORE_FIXTURE_REPLACEMENTS", replacements, clear=True,
        ):
            self.assertEqual(fixture_inventory(None), [live, successor])
            self.assertIsNone(rewritten_fixture_target(live))
            live.unlink()
            self.assertEqual(fixture_inventory(self.root), [self.core_fixture, successor])
            self.assertEqual(rewritten_fixture_target(self.core_fixture), "governed")
            self.assertEqual(list(expectation_groups(self.core_fixture, self.root, None)), [])

            self.write_cases(successor, "other")
            with self.assertRaisesRegex(ValueError, "missing rewritten Core cases .*new"):
                fixture_inventory(self.root)
            self.write_cases(successor, "new")
            self.write_cases(self.core_fixture, "retained", "old", "unmapped")
            with self.assertRaisesRegex(ValueError, "incomplete or stale case mapping .*unmapped"):
                fixture_inventory(self.root)

    def test_paired_fixture_keeps_new_unread_keys_visible(self):
        self.kit_fixture.write_text(json.dumps({"test_cases": [
            {"id": "retained", "expected": {"unconsumed": True}},
            {"id": "new"},
        ]}))
        with patch("conformance.check_expected_keys_read.KIT_DRIVERS", {("archive", "python"): self.owner}):
            groups = list(expectation_groups(self.core_fixture, self.root, self.root))
        _, keys, sources = next(group for group in groups if group[0].startswith("kit/"))
        self.assertEqual(keys, {"unconsumed"})
        self.assertFalse(is_read("unconsumed", sources))

    def test_companion_preserves_selected_values_and_inputs(self):
        original = {"test_cases": [
            {"id": "case", "input": {"rules": []}, "expected": {"valid": True, "effect": "deny"}},
        ]}
        successor = {"test_cases": [
            {"id": "case", "input": {"rules": []}, "expected": {"effect": "deny"}},
        ]}
        self.assertEqual(companion_expectations(original, successor, {"effect"}), successor)
        successor["test_cases"][0]["expected"]["effect"] = "allow"
        with self.assertRaisesRegex(ValueError, "does not match"):
            companion_expectations(original, successor, {"effect"})
