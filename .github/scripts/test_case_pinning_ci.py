import unittest

from case_pinning_ci import applicable_workflows, changes_pinning, workflow_results


class CasePinningScopeTests(unittest.TestCase):
    def test_verification_inputs_trigger_a_sweep(self):
        for path in (
            "conformance/fixtures/stream_completion.json",
            "python/tests/conformance/test_example.py",
            "python/tests/conftest.py",
            "typescript/tests/setup.ts",
            "rust/tests/it.rs",
            "rust/Cargo.toml",
            "typescript/vitest.config.ts",
            "conformance/check_case_pinning.py",
            "conformance/sdk_layout.py",
            "conformance/case_pinning_allowlist.json",
            ".github/workflows/case-pinning.yml",
        ):
            with self.subTest(path=path):
                self.assertTrue(changes_pinning([path]))

    def test_docs_runtime_only_and_unrelated_workflows_do_not_trigger(self):
        self.assertFalse(changes_pinning([
            "docs/spec/conformance.md",
            "conformance/README.md",
            "python/tests/README.md",
            "python/src/apcore/client.py",
            "typescript/pnpm-lock.yaml",
            "rust/src/lib.rs",
            ".github/workflows/deploy-docs.yml",
            "examples/python/example.py",
        ]))

    def test_waits_for_real_pr_workflow_path_filters(self):
        paths = ["conformance/fixtures/stream_completion.json", "typescript/tests/setup.ts", "docs/index.md"]
        self.assertEqual(applicable_workflows(paths, "main"), {
            ".github/workflows/conformance-integrity.yml",
            ".github/workflows/deploy-docs.yml",
            ".github/workflows/package-typescript.yml",
            ".github/workflows/sdk-python.yml",
            ".github/workflows/sdk-rust.yml",
            ".github/workflows/sdk-typescript.yml",
            ".github/workflows/upstream-json-schema.yml",
        })


class CasePinningPrerequisiteTests(unittest.TestCase):
    path = ".github/workflows/sdk-python.yml"
    pr = {"number": 254, "head": {"sha": "current", "ref": "topic", "repo": {"id": 42}}}
    workflow_run = {
        "path": path,
        "head_sha": "current",
        "head_branch": "topic",
        "head_repository": {"id": 42},
        "pull_requests": [{"number": 254}],
        "status": "completed",
        "conclusion": "success",
        "run_number": 1,
        "run_attempt": 1,
    }

    def test_ignores_old_commits_and_other_prs(self):
        runs = [self.workflow_run | {"head_sha": "old"}, self.workflow_run | {"pull_requests": [{"number": 255}]}]
        self.assertEqual(workflow_results(runs, {self.path}, self.pr), {self.path: "pending"})

    def test_waits_for_the_latest_attempt(self):
        runs = [self.workflow_run, self.workflow_run | {"run_attempt": 2, "status": "in_progress", "conclusion": None}]
        self.assertEqual(workflow_results(runs, {self.path}, self.pr), {self.path: "pending"})
        runs[1] |= {"status": "completed", "conclusion": "failure"}
        self.assertEqual(workflow_results(runs, {self.path}, self.pr), {self.path: "failure"})

    def test_accepts_success_on_current_head(self):
        self.assertEqual(workflow_results([self.workflow_run], {self.path}, self.pr), {self.path: "success"})


if __name__ == "__main__":
    unittest.main()
