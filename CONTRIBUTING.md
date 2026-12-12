# Contributing to apcore

Thank you for your interest in contributing to apcore!

## Ways to Contribute

- **Report bugs**: Open an issue describing the problem
- **Propose features**: Open an issue with the `enhancement` label
- **Submit code**: Fork, branch, and open a pull request
- **Improve docs**: Fix typos, add examples, clarify language
- **Review PRs**: Help review open pull requests

## Protocol Specification

The specification lives in [docs/spec/protocol-spec.md](docs/spec/protocol-spec.md). Changes to
the spec require an issue discussing the change before a PR is opened.
Spec changes must be reviewed and approved by at least 2 maintainers — **or by all maintainers when fewer than 3 exist**, per [GOVERNANCE.md](GOVERNANCE.md) § Decision Making. With a single maintainer listed in [MAINTAINERS.md](MAINTAINERS.md), that is one approval. This qualifier used to be missing here, which made the requirement read as unsatisfiable for a single-maintainer project and put this file in conflict with GOVERNANCE.md.

## Language SDKs

Clone this repository once. Each SDK has its own setup and test commands.

| SDK | Directory | Setup |
|-----|-----------|-------|
| Python | [`python/`](./python/) | `python -m pip install --group dev -e .` |
| TypeScript | [`typescript/`](./typescript/) | `pnpm install --frozen-lockfile` |
| Rust | [`rust/`](./rust/) | `cargo build` |

Run the commands from the corresponding SDK directory. The test suites read the shared fixtures in `conformance/` at the repository root.

Each SDK workflow runs for changes to its language directory or workflow file. Changes under `conformance/` or `schemas/` run all three SDK test suites. Python and Rust are tested on their declared minimum versions as well as the primary versions. The TypeScript suite uses the development Node toolchain.

Each SDK has a distribution workflow that builds its package and runs the marked documentation examples against the installed package. The TypeScript distribution workflow uses the minimum supported Node version for the installed-package checks. Changes to the executable example pages or their extractor run all three distribution checks. You can also run all three manually via [Core distribution verification](.github/workflows/packages.yml). Update the marked examples directly when their public API calls change.

## Publishing SDK Releases

Merging a PR runs the applicable checks but does not publish an SDK. After the
release changes are on `main` and CI has passed, open
[Release SDK](.github/workflows/release.yml) in GitHub Actions, choose the
`main` branch, and select **Run workflow**:

- `sdk` — `all`, `python`, `rust`, or `typescript`. `all` publishes every SDK
  whose manifest declares a version that has not been released yet, so it stays
  safe after a single-language patch. Select one SDK to publish that language.
- `commit` — leave blank to release the `main` commit selected for the run.
  Supply a full SHA only to resume a release that stopped before its tag was
  recorded and whose commit `main` has since moved past.

Each selected SDK reads the stable version from that commit's package manifest,
builds and verifies its distribution, and then records the release tag and
GitHub release. A version whose release tag already exists is skipped, so
re-running a release, or selecting `all` when only one SDK changed, finishes
without republishing anything. Publishing waits for the `pypi`, `npm`, or
`crates-io` environment approval. Do not enter a version or create a tag
manually.

## Pull Request Process

1. Fork the repository and create a branch from `main`
2. Make your changes with clear commit messages
3. Add or update tests as appropriate
4. Ensure all tests pass
5. Open a PR with a description of the changes and why they are needed
6. Wait for review — maintainers aim to respond within 7 days

## Developer Certificate of Origin (DCO)

All contributions must be signed off with DCO:

```
git commit -s -m "Description of change"
```

This certifies that you have the right to submit the contribution under
the project's license. See [developercertificate.org](https://developercertificate.org/).

## Coding Guidelines

- Follow the existing code style in each SDK
- Write tests for new functionality
- Keep PRs focused — one logical change per PR
- Update documentation when changing user-facing behavior

## Cross-Language Consistency

When a change affects the protocol or module behavior, include the affected
SDKs and their conformance drivers in the same pull request.

## Reporting Security Issues

Please see [SECURITY.md](SECURITY.md) for instructions on reporting
security vulnerabilities. **Do not open public issues for security bugs.**

## License

By contributing, you agree that your contributions will be licensed under
the [Apache License 2.0](LICENSE).
