#!/usr/bin/env python3
"""Generate Agent Skill references and publish standard Agent Skills artifacts.

Canonical authoring inputs:
- docs/*.md
- skills/<name>/SKILL.md
- skills/<name>/skill.yaml

Generated and checked in:
- skills/<name>/references/**

Published into the MkDocs site by scripts/mkdocs_skills.py:
- /.well-known/agent-skills/index.json
- /.well-known/agent-skills/<name>.tar.gz
- /.well-known/agent-skills/<name>/{SKILL.md,references/**}
- /skills/<name>/{SKILL.md,references/**}

The published layout follows the Agent Skills specification
(https://agentskills.io/specification) and the Agent Skills Discovery
well-known URI draft (/.well-known/agent-skills/index.json, schema 0.2.0).
"""

from __future__ import annotations

import argparse
import gzip
import hashlib
import io
import json
import posixpath
import re
import sys
import tarfile
import tomllib
from pathlib import Path

import yaml

DISCOVERY_SCHEMA = "https://schemas.agentskills.io/discovery/0.2.0/schema.json"
SKILL_NAME_RE = re.compile(r"^[a-z0-9]+(?:-[a-z0-9]+)*$")
FRONTMATTER_FIELDS = {
    "name",
    "description",
    "license",
    "compatibility",
    "metadata",
    "allowed-tools",
}
LINK_RE = re.compile(r"(!?\[[^\]]*\]\()([^)\s]+)(\s+[^)]*)?\)")


def parse_frontmatter(text: str, path: Path) -> tuple[dict, str]:
    lines = text.splitlines(keepends=True)
    if not lines or lines[0].strip() != "---":
        raise ValueError(f"{path}: SKILL.md must start with YAML frontmatter")
    end = next((i for i in range(1, len(lines)) if lines[i].strip() == "---"), None)
    if end is None:
        raise ValueError(f"{path}: SKILL.md frontmatter is missing the closing ---")
    data = yaml.safe_load("".join(lines[1:end]))
    if not isinstance(data, dict):
        raise ValueError(f"{path}: SKILL.md frontmatter must be a YAML mapping")
    body = "".join(lines[end + 1 :]).lstrip("\r\n")
    return data, body


def validate_skill_metadata(meta: dict, skill_dir: Path) -> dict:
    unknown = sorted(set(meta) - FRONTMATTER_FIELDS)
    if unknown:
        raise ValueError(
            f"{skill_dir / 'SKILL.md'}: unsupported frontmatter field(s): {', '.join(unknown)}"
        )
    name = meta.get("name")
    if not isinstance(name, str) or not SKILL_NAME_RE.fullmatch(name):
        raise ValueError(
            f"{skill_dir / 'SKILL.md'}: name must be lowercase letters, digits, and single hyphens"
        )
    if len(name) > 64:
        raise ValueError(f"{skill_dir / 'SKILL.md'}: name exceeds 64 characters")
    if name != skill_dir.name:
        raise ValueError(
            f"{skill_dir / 'SKILL.md'}: name {name!r} must match directory {skill_dir.name!r}"
        )
    description = meta.get("description")
    if not isinstance(description, str) or not description.strip():
        raise ValueError(f"{skill_dir / 'SKILL.md'}: description is required")
    description = " ".join(description.split())
    if len(description) > 1024:
        raise ValueError(f"{skill_dir / 'SKILL.md'}: description exceeds 1024 characters")
    compatibility = meta.get("compatibility")
    if compatibility is not None:
        if not isinstance(compatibility, str) or not compatibility.strip():
            raise ValueError(f"{skill_dir / 'SKILL.md'}: compatibility must be a non-empty string")
        if len(compatibility) > 500:
            raise ValueError(f"{skill_dir / 'SKILL.md'}: compatibility exceeds 500 characters")
    metadata = meta.get("metadata")
    if metadata is not None:
        if not isinstance(metadata, dict) or any(
            not isinstance(k, str) or not isinstance(v, str) for k, v in metadata.items()
        ):
            raise ValueError(f"{skill_dir / 'SKILL.md'}: metadata must map strings to strings")
    if "license" in meta and (not isinstance(meta["license"], str) or not meta["license"].strip()):
        raise ValueError(f"{skill_dir / 'SKILL.md'}: license must be a non-empty string")
    if "allowed-tools" in meta and not isinstance(meta["allowed-tools"], str):
        raise ValueError(f"{skill_dir / 'SKILL.md'}: allowed-tools must be a string")
    return {
        "name": name,
        "description": description,
        "license": meta.get("license"),
    }


def load_manifest(root: Path, skill_dir: Path) -> dict:
    manifest_path = skill_dir / "skill.yaml"
    data = yaml.safe_load(manifest_path.read_text(encoding="utf-8"))
    if not isinstance(data, dict):
        raise ValueError(f"{manifest_path}: manifest must be a YAML mapping")
    unknown = sorted(set(data) - {"version_from", "references"})
    if unknown:
        raise ValueError(f"{manifest_path}: unsupported key(s): {', '.join(unknown)}")
    version_from = data.get("version_from")
    if not isinstance(version_from, str) or not version_from.strip():
        raise ValueError(f"{manifest_path}: version_from is required")
    references = data.get("references")
    if not isinstance(references, list) or not references:
        raise ValueError(f"{manifest_path}: references must be a non-empty list")
    seen_sources: set[str] = set()
    seen_paths: set[str] = set()
    normalized = []
    for index, item in enumerate(references, 1):
        if not isinstance(item, dict) or not {"title", "source"} <= set(item) <= {"title", "source", "path"}:
            raise ValueError(
                f"{manifest_path}: reference #{index} must contain title and source, with optional path"
            )
        title, source = item["title"], item["source"]
        if not isinstance(title, str) or not title.strip():
            raise ValueError(f"{manifest_path}: reference #{index} title is required")
        if not isinstance(source, str) or not source.startswith("docs/") or not source.endswith(".md"):
            raise ValueError(
                f"{manifest_path}: reference #{index} source must be a docs/**/*.md path"
            )
        normalized_source = posixpath.normpath(source)
        if normalized_source != source or normalized_source.startswith(".."):
            raise ValueError(f"{manifest_path}: invalid source path {source!r}")
        if source in seen_sources:
            raise ValueError(f"{manifest_path}: duplicate source {source!r}")
        seen_sources.add(source)
        output_path = item.get("path", source[len("docs/") :])
        if not isinstance(output_path, str) or not output_path.endswith(".md"):
            raise ValueError(f"{manifest_path}: reference #{index} path must be a .md path")
        if (
            "\\" in output_path
            or output_path.startswith("/")
            or posixpath.normpath(output_path) != output_path
            or output_path.startswith("..")
            or output_path == "index.md"
        ):
            raise ValueError(f"{manifest_path}: invalid reference path {output_path!r}")
        if output_path in seen_paths:
            raise ValueError(f"{manifest_path}: duplicate reference path {output_path!r}")
        seen_paths.add(output_path)
        normalized.append({"title": title.strip(), "source": source, "path": output_path})
    return {"version_from": version_from, "references": normalized}


def read_version(root: Path, version_from: str) -> str:
    path = (root / version_from).resolve()
    try:
        path.relative_to(root)
    except ValueError as exc:
        raise ValueError(f"version_from escapes the repository: {version_from}") from exc
    if not path.is_file():
        raise ValueError(f"version_from file does not exist: {version_from}")
    if path.name == "package.json":
        data = json.loads(path.read_text(encoding="utf-8"))
        version = data.get("version")
    else:
        data = tomllib.loads(path.read_text(encoding="utf-8"))
        version = data.get("project", {}).get("version") or data.get("package", {}).get("version")
    if not isinstance(version, str) or not version.strip():
        raise ValueError(f"could not read a version from {version_from}")
    return version


def read_base_url(root: Path) -> str:
    text = (root / "mkdocs.yml").read_text(encoding="utf-8")
    match = re.search(r"(?m)^site_url:\s*['\"]?([^'\"\s#]+)", text)
    if not match:
        raise ValueError("mkdocs.yml must define site_url")
    return match.group(1).rstrip("/")


def page_url(base_url: str, rel: str) -> str:
    path = rel[:-3] if rel.endswith(".md") else rel
    if path == "index":
        path = ""
    elif path.endswith("/index"):
        path = path[: -len("/index")]
    path = path.strip("/")
    return f"{base_url}/{path}/" if path else f"{base_url}/"


def strip_frontmatter(text: str) -> str:
    lines = text.splitlines(keepends=True)
    if lines and lines[0].strip() == "---":
        end = next((i for i in range(1, len(lines)) if lines[i].strip() == "---"), None)
        if end is not None:
            return "".join(lines[end + 1 :]).lstrip("\r\n")
    return text


def rewrite_internal_links(body: str, source_rel_to_docs: str, base_url: str) -> str:
    """Rewrite relative .md links to canonical documentation URLs."""

    def replace(match: re.Match) -> str:
        if match.group(1).startswith("!"):
            return match.group(0)
        target = match.group(2)
        if target.startswith(("http://", "https://", "mailto:", "#", "/", "data:")):
            return match.group(0)
        path, separator, anchor = target.partition("#")
        if not path.endswith(".md"):
            return match.group(0)
        resolved = posixpath.normpath(
            posixpath.join(posixpath.dirname(source_rel_to_docs), path)
        )
        if resolved.startswith(".."):
            return match.group(0)
        url = page_url(base_url, resolved)
        if separator:
            url += f"#{anchor}"
        return f"{match.group(1)}{url}{match.group(3) or ''})"

    rewritten_lines = []
    in_fence = False
    for line in body.splitlines(keepends=True):
        stripped = line.lstrip()
        if stripped.startswith(("```", "~~~")):
            in_fence = not in_fence
            rewritten_lines.append(line)
            continue
        if in_fence:
            rewritten_lines.append(line)
            continue
        # Protect inline code spans so Markdown examples are not rewritten,
        # while links whose visible text contains inline code are still handled.
        protected: list[str] = []

        def protect(match: re.Match) -> str:
            protected.append(match.group(0))
            return f"\x00CODE{len(protected) - 1}\x00"

        masked = re.sub(r"`+[^`]*`+", protect, line)
        rewritten = LINK_RE.sub(replace, masked)
        for index, value in enumerate(protected):
            rewritten = rewritten.replace(f"\x00CODE{index}\x00", value)
        rewritten_lines.append(rewritten)
    return "".join(rewritten_lines)


def build_expected(root: Path) -> tuple[dict[str, str], list[dict]]:
    root = root.resolve()
    base_url = read_base_url(root)
    skills_root = root / "skills"
    if not skills_root.is_dir():
        raise ValueError("skills/ directory does not exist")
    expected: dict[str, str] = {}
    skills: list[dict] = []
    for skill_dir in sorted(path for path in skills_root.iterdir() if path.is_dir()):
        if skill_dir.name.startswith("."):
            continue
        has_skill = (skill_dir / "SKILL.md").is_file()
        has_manifest = (skill_dir / "skill.yaml").is_file()
        if not has_skill and not has_manifest:
            continue
        if not has_skill or not has_manifest:
            raise ValueError(
                f"{skill_dir}: a skill directory requires both SKILL.md and skill.yaml"
            )
        skill_text = (skill_dir / "SKILL.md").read_text(encoding="utf-8")
        meta, _ = parse_frontmatter(skill_text, skill_dir / "SKILL.md")
        metadata = validate_skill_metadata(meta, skill_dir)
        manifest = load_manifest(root, skill_dir)
        version = read_version(root, manifest["version_from"])
        product = root.name
        reference_files: list[str] = []
        reference_rows = []
        for ref in manifest["references"]:
            source = ref["source"]
            doc_path = root / source
            if not doc_path.is_file():
                raise ValueError(f"{skill_dir / 'skill.yaml'}: missing reference source {source}")
            doc_rel = source[len("docs/") :]
            body = strip_frontmatter(doc_path.read_text(encoding="utf-8")).strip()
            body = rewrite_internal_links(body, doc_rel, base_url)
            source_url = page_url(base_url, doc_rel)
            output = (
                f"<!-- Generated by scripts/gen_agent_assets.py from {source}. Do not edit by hand. -->\n"
                f"<!-- Source: {source_url} -->\n"
                f"<!-- {product} {version} -->\n\n"
                f"{body}\n"
            )
            rel_skill = f"references/{ref['path']}"
            expected[f"skills/{skill_dir.name}/{rel_skill}"] = output
            reference_files.append(rel_skill)
            reference_rows.append(
                f"| {ref['title']} | [{ref['path']}]({ref['path']}) | {source_url} |"
            )
        index_lines = [
            f"# {product} Agent Skill references",
            "",
            f"Generated snapshot for the `{metadata['name']}` skill ({product} {version}) "
            "from canonical documentation. Do not edit these files by hand; update `docs/` "
            "and run `scripts/gen_agent_assets.py`.",
            "",
            "Start with [SKILL.md](../SKILL.md). Load only the reference pages needed for the task.",
            "",
            "| Topic | Snapshot | Canonical source |",
            "| --- | --- | --- |",
            *reference_rows,
            "",
        ]
        rel_index = "references/index.md"
        expected[f"skills/{skill_dir.name}/{rel_index}"] = "\n".join(index_lines)
        reference_files.append(rel_index)
        skills.append(
            {
                **metadata,
                "version": version,
                "product": product,
                "skill_path": f"skills/{skill_dir.name}/SKILL.md",
                "reference_files": sorted(reference_files),
            }
        )
    if not skills:
        raise ValueError("no skills with SKILL.md and skill.yaml found under skills/")
    return expected, skills


def prune_generated_references(root: Path, expected: dict[str, str]) -> None:
    skills_root = root / "skills"
    if not skills_root.is_dir():
        return
    for references_dir in sorted(skills_root.glob("*/references")):
        if not references_dir.is_dir():
            continue
        for path in sorted(references_dir.rglob("*"), reverse=True):
            if path.is_file():
                rel = path.relative_to(root).as_posix()
                if rel not in expected:
                    path.unlink()
            elif path.is_dir():
                try:
                    path.rmdir()
                except OSError:
                    pass


def write_expected(root: Path) -> int:
    expected, skills = build_expected(root)
    for rel, content in expected.items():
        path = root / rel
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text(content, encoding="utf-8")
    prune_generated_references(root, expected)
    return len(skills)


def check(root: Path) -> list[str]:
    errors: list[str] = []
    try:
        expected, skills = build_expected(root)
    except Exception as exc:  # surface validation failures in --check output
        return [str(exc)]
    for rel, content in expected.items():
        path = root / rel
        if not path.is_file():
            errors.append(f"missing generated file: {rel}")
        elif path.read_text(encoding="utf-8") != content:
            errors.append(f"stale generated file: {rel}")
    skills_root = root / "skills"
    for references_dir in sorted(skills_root.glob("*/references")):
        if not references_dir.is_dir():
            continue
        for path in sorted(references_dir.rglob("*")):
            if path.is_file():
                rel = path.relative_to(root).as_posix()
                if rel not in expected:
                    errors.append(f"unexpected generated file: {rel}")
    if len(skills) != len({skill["name"] for skill in skills}):
        errors.append("duplicate skill name detected")
    return errors


def make_tar_gz(files: dict[str, bytes]) -> bytes:
    buffer = io.BytesIO()
    with gzip.GzipFile(fileobj=buffer, mode="wb", filename="", mtime=0) as gz:
        with tarfile.open(fileobj=gz, mode="w", format=tarfile.USTAR_FORMAT) as archive:
            for rel in sorted(files):
                data = files[rel]
                info = tarfile.TarInfo(name=rel)
                info.size = len(data)
                info.mtime = 0
                info.mode = 0o644
                info.uid = 0
                info.gid = 0
                info.uname = ""
                info.gname = ""
                archive.addfile(info, io.BytesIO(data))
    return buffer.getvalue()


def stage_site(root: Path, site_dir: Path) -> None:
    root = root.resolve()
    expected, skills = build_expected(root)
    site_dir = Path(site_dir)
    if not site_dir.is_absolute():
        site_dir = root / site_dir
    well_known = site_dir / ".well-known" / "agent-skills"
    well_known.mkdir(parents=True, exist_ok=True)
    entries = []
    for skill in skills:
        name = skill["name"]
        skill_dir = root / "skills" / name
        files: dict[str, bytes] = {}
        for path in sorted(skill_dir.rglob("*")):
            if not path.is_file():
                continue
            rel = path.relative_to(skill_dir).as_posix()
            if rel == "skill.yaml":
                continue
            if any(part.startswith(".") or part == "__pycache__" for part in rel.split("/")):
                continue
            if path.suffix == ".pyc":
                continue
            if rel.startswith("references/"):
                files[rel] = expected[f"skills/{name}/{rel}"].encode("utf-8")
            else:
                files[rel] = path.read_bytes()
        for destination_root in (well_known / name, site_dir / "skills" / name):
            for rel, data in files.items():
                target = destination_root / rel
                target.parent.mkdir(parents=True, exist_ok=True)
                target.write_bytes(data)
        archive = make_tar_gz(files)
        (well_known / f"{name}.tar.gz").write_bytes(archive)
        entries.append(
            {
                "name": name,
                "type": "archive",
                "description": skill["description"],
                "url": f"/.well-known/agent-skills/{name}.tar.gz",
                "digest": "sha256:" + hashlib.sha256(archive).hexdigest(),
            }
        )
    index = {"$schema": DISCOVERY_SCHEMA, "skills": entries}
    (well_known / "index.json").write_text(
        json.dumps(index, indent=2, ensure_ascii=False) + "\n", encoding="utf-8"
    )


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument(
        "--root",
        type=Path,
        default=Path(__file__).resolve().parent.parent,
        help="repository root (default: parent of scripts/)",
    )
    parser.add_argument(
        "--check",
        action="store_true",
        help="verify generated references are current without writing",
    )
    parser.add_argument(
        "--stage-dir",
        type=Path,
        help="write well-known discovery assets and raw skill files under this site directory",
    )
    args = parser.parse_args(argv)
    root = args.root.resolve()
    try:
        if args.stage_dir is not None:
            errors = check(root)
            if errors:
                for error in errors:
                    print(f"error: {error}", file=sys.stderr)
                return 1
            stage_site(root, args.stage_dir)
            print(f"staged Agent Skills under {args.stage_dir}")
            return 0
        if args.check:
            errors = check(root)
            if errors:
                for error in errors:
                    print(f"error: {error}", file=sys.stderr)
                print(
                    "Agent Skill references are out of date; run scripts/gen_agent_assets.py",
                    file=sys.stderr,
                )
                return 1
            _, skills = build_expected(root)
            print(f"Agent Skill references are current ({len(skills)} skill(s))")
            return 0
        count = write_expected(root)
        print(f"wrote generated Agent Skill references for {count} skill(s)")
        return 0
    except (ValueError, OSError, yaml.YAMLError) as exc:
        print(f"error: {exc}", file=sys.stderr)
        return 1


if __name__ == "__main__":
    raise SystemExit(main())
