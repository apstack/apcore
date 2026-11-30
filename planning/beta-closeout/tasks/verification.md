# Cross-Language and Candidate Verification

Check the shared behaviors, existing full suites, typed and protocol
integration tests, and installed candidates listed in [the plan](../plan.md).

## Initial engineering verification

The shared call budget fixture ran in Python, TypeScript, and Rust. The focused
case-pinning run detected mutations of all three cases in every SDK. The
conformance inventory covered 102 fixtures and 1,272 cases at that checkpoint.

The first paired run passed all 16 jobs. The four routine Surface SDK and
documentation workflows also passed for that Surface revision.

- Core runtime commit `7573f0de32634e00ba0585d42094613c0add9a76`.
  [Distribution verification](https://github.com/aiperceivable/apcore/actions/runs/46143380753)
- Surfaces commit `33e4d6d864d163ae3f297e04454fcba28da1a584`.
  [Paired compatibility](https://github.com/aiperceivable/apcore-surfaces/actions/runs/46143692117)

[Protocol 2.0.0 draft revision 5](../../../docs/spec/protocol-spec.md) records
the approved candidate contract.
[Specification discussion](https://github.com/aiperceivable/apcore/issues/244)

## Final Beta.1 candidates

Pre-release verification is complete. The package versions below are the
approval set.

| Package | PyPI | npm | crates.io |
| --- | --- | --- | --- |
| Core | `apcore 1.0.0b1` | `apcore-js 1.0.0-beta.1` | `apcore 1.0.0-beta.1`, `apcore-macros 1.0.0-beta.1` |
| Toolkit | `0.16.0b1` | `0.16.0-beta.1` | `0.16.0-beta.1` |
| MCP | `0.24.0b1` | `0.24.0-beta.1` | `0.24.0-beta.1` |
| A2A | `0.9.0b1` | `0.9.0-beta.1` | `0.9.0-beta.1` |
| CLI | `0.15.0b1` | `0.15.0-beta.1` | `0.15.0-beta.1` |

| Source | Revision | Evidence |
| --- | --- | --- |
| Core Python wheel and sdist and npm tarball | `2941f3f0fcab076c16ea40db2558e088bc345c3d` | [Core main distributions](https://github.com/aiperceivable/apcore/actions/runs/46217950682) |
| Frozen Core Rust SDK and macro crates | `dfc747852c4178f20ccc8d3b03933d28b8f89147` | [Frozen distributions](https://github.com/aiperceivable/apcore/actions/runs/46215824023) |
| Surfaces build | `d2f225454e55f53f1c81f4b0c798e8109b99fb6a` | [Beta.1 version PR](https://github.com/aiperceivable/apcore-surfaces/pull/139) |
| Surfaces main | `b45e55a413204b9fe25517a6cca3fa473c99c2ba` | [Merged source](https://github.com/aiperceivable/apcore-surfaces/commit/b45e55a413204b9fe25517a6cca3fa473c99c2ba) |

The two Core revisions have the same Rust source tree. The Surfaces Cargo locks
pin the bytes of the frozen Rust SDK archive. The Surfaces build and merge
revisions have the same source tree.

- Surfaces main passed all 26 checks across
  [Python](https://github.com/aiperceivable/apcore-surfaces/actions/runs/46240372501),
  [TypeScript](https://github.com/aiperceivable/apcore-surfaces/actions/runs/46240372464),
  and [Rust](https://github.com/aiperceivable/apcore-surfaces/actions/runs/46240372456).
  The identical PR tree passed all four
  [strict documentation builds](https://github.com/aiperceivable/apcore-surfaces/actions/runs/46234369189).
- The [final paired run](https://github.com/aiperceivable/apcore-surfaces/actions/runs/46240934445)
  passed all 16 jobs on Surfaces main with Core distributions from the frozen
  run. The selected Core main Python wheel was also installed with the final
  Surfaces wheels in a clean consumer. The Core npm tarballs from the two runs
  have the same SHA-256.
- The four Surface npm tarballs passed clean-consumer installation alongside
  Core. The four Surface Rust crates passed locked, offline checking after
  unpacking and byte-for-byte reproduction from the signed source snapshot.

The [SHA-256 manifest](../release-candidates.sha256) records five Core archives
and sixteen Surface archives. Its paths are relative to the candidate bundle,
with Core files under `core/` and Surface files under `dist/`. To verify the
exact bytes, run `shasum -a 256 -c /absolute/path/to/release-candidates.sha256`
from the bundle root.

## Public release and follow-up

Approval to create tags and publish the packages is pending. Publish in the
order Core, Toolkit, then MCP, A2A, and CLI. On crates.io, publish the Core macro
crate before the Core SDK. Use the npm `beta` dist-tag.

After publication, verify exact-version installations and compare downloaded
artifacts with the archived checksum manifest. Verify APEXE with the released
Rust A2A package in [Surfaces issue #119](https://github.com/aiperceivable/apcore-surfaces/issues/119).
External adoption and maintenance evidence remain part of the
[GA criteria](../../../ROADMAP.md).
