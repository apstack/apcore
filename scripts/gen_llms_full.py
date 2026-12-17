#!/usr/bin/env python3
"""Generate docs/llms-full.txt: the full documentation concatenated for LLM
ingestion, in mkdocs.yml nav order.

Run from the repo root (CI calls it in the "Prepare docs for MkDocs" step, but it
also works standalone for local preview):

    python scripts/gen_llms_full.py

The concise index lives at the repo-root llms.txt (hand-curated). This file is the
full-content companion and is GENERATED — never hand-edit it.

The canonical site is read from mkdocs.yml's site_url (falling back to
https://<repo-dir-name>.apstack.org). Override with the LLMS_BASE_URL
environment variable if needed.
"""

from __future__ import annotations

import os
import pathlib
import sys

import yaml

ROOT = pathlib.Path(__file__).resolve().parent.parent
DOCS = ROOT / "docs"

# Exclude Kit-migrated transition stubs and historical decision logs from
# docs/llms-full.txt so AI agents ingest only current 0.35 Core documentation.
EXCLUDED_PATHS: frozenset[str] = frozenset(
    {
        "features/config-bus.md",
        "features/acl-system.md",
        "features/async-tasks.md",
        "features/event-system.md",
        "features/system-modules.md",
        "features/multi-module-discovery.md",
        "guides/acl-configuration.md",
        "spec/rfc-config-include.md",
    }
)
EXCLUDED_PREFIXES: tuple[str, ...] = ("spec/2026-",)


def is_excluded(rel: str) -> bool:
    return rel in EXCLUDED_PATHS or rel.startswith(EXCLUDED_PREFIXES)


class _MkDocsLoader(yaml.SafeLoader):
    """SafeLoader that tolerates MkDocs !!python/ tags without executing them."""


def _ignore_python_tag(
    loader: yaml.SafeLoader, tag_suffix: str, node: yaml.Node
) -> None:
    return None


_MkDocsLoader.add_multi_constructor("tag:yaml.org,2002:python/", _ignore_python_tag)


def is_external_url(path: str) -> bool:
    return path.startswith(("http://", "https://"))


def resolve_canonical_url(mkdocs: dict) -> str:
    """Resolve the canonical base URL from LLMS_BASE_URL, mkdocs.yml, or repo name."""
    base = (
        os.environ.get("LLMS_BASE_URL")
        or mkdocs.get("site_url")
        or f"https://{ROOT.name}.apstack.org"
    )
    return str(base).rstrip("/")


def page_url(canonical: str, rel: str) -> str:
    """Map a docs-relative .md path to its MkDocs directory-style URL."""
    p = rel[:-3] if rel.endswith(".md") else rel
    if p.endswith("index"):
        p = p[: -len("index")]
    p = p.strip("/")
    return f"{canonical}/{p}/" if p else f"{canonical}/"


def walk(nav: list, out: list[tuple[str | None, str]]) -> None:
    """Flatten the nested mkdocs nav into ordered (title, docpath) pairs."""
    for item in nav:
        if isinstance(item, str):
            if not is_external_url(item):
                out.append((None, item))
        elif isinstance(item, dict):
            for title, val in item.items():
                if isinstance(val, str):
                    if not is_external_url(val):
                        out.append((title, val))
                elif isinstance(val, list):
                    walk(val, out)


def strip_frontmatter(text: str) -> str:
    """Remove a leading YAML frontmatter block if present."""
    if text.startswith("---"):
        end = text.find("\n---", 3)
        if end != -1:
            nl = text.find("\n", end + 1)
            return text[nl + 1 :] if nl != -1 else ""
    return text


def main() -> int:
    mkdocs = yaml.load(
        (ROOT / "mkdocs.yml").read_text(encoding="utf-8"), Loader=_MkDocsLoader
    )
    canonical = resolve_canonical_url(mkdocs)
    pages: list[tuple[str | None, str]] = []
    walk(mkdocs.get("nav", []) or [], pages)

    site = mkdocs.get("site_name", ROOT.name)
    desc = mkdocs.get("site_description", "")
    parts = [
        f"# {site}\n\n> {desc}\n\n"
        "This file concatenates the full documentation for LLM ingestion, in nav "
        "order. It is generated from mkdocs.yml by scripts/gen_llms_full.py — do "
        "not edit by hand. The concise index is at /llms.txt.\n"
    ]

    seen: set[str] = set()
    missing = 0
    excluded = 0
    for title, rel in pages:
        if rel in seen:
            continue
        seen.add(rel)
        if is_excluded(rel):
            excluded += 1
            continue
        fp = DOCS / rel
        if not fp.exists():
            print(f"warning: nav references missing file {rel}", file=sys.stderr)
            missing += 1
            continue
        body = strip_frontmatter(fp.read_text(encoding="utf-8")).strip()
        heading = title or fp.stem
        parts.append(
            f"\n\n---\n\n# {heading}\n\nSource: {page_url(canonical, rel)}\n\n{body}\n"
        )

    out = DOCS / "llms-full.txt"
    out.write_text("".join(parts), encoding="utf-8")
    included = len(seen) - missing - excluded
    print(
        f"wrote {out.relative_to(ROOT)} "
        f"({included} pages, {excluded} legacy/migrated excluded, "
        f"{out.stat().st_size} bytes, base {canonical})"
    )
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
