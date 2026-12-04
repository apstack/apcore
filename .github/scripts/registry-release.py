"""Validate release targets and compare built archives with public registry metadata."""

import hashlib
import json
import os
from pathlib import Path
import re
import subprocess
import sys
import time
import tomllib
from urllib.error import HTTPError
from urllib.request import Request, urlopen


def git(*args):
    return subprocess.check_output(["git", *args], text=True).strip()


def plan():
    language = os.environ["RELEASE_LANGUAGE"]
    commit = os.environ["RELEASE_COMMIT"]
    if not re.fullmatch(r"[a-f0-9]{40}", commit):
        raise ValueError("Expected a full release commit SHA")
    git("merge-base", "--is-ancestor", commit, "refs/remotes/origin/main")
    path, section = ("python/pyproject.toml", "project") if language == "python" else ("rust/Cargo.toml", "package")
    manifest = tomllib.loads(git("show", f"{commit}:{path}"))[section]
    name, version = manifest["name"], manifest["version"]
    if name != os.environ["RELEASE_PACKAGE"] or not re.fullmatch(r"(0|[1-9]\d*)\.(0|[1-9]\d*)\.(0|[1-9]\d*)", version):
        raise ValueError(f"Unexpected package or stable version: {name} {version}")
    if os.environ["GITHUB_EVENT_NAME"] == "workflow_dispatch" and version != os.environ["RELEASE_VERSION"]:
        raise ValueError("The requested version does not match the selected commit")
    tag = f"{os.environ['TAG_PREFIX']}/v{version}"
    ref = f"refs/tags/{tag}"
    if git("tag", "--list", tag) and git("rev-parse", f"{ref}^{{commit}}") != commit:
        raise ValueError(f"{tag} already points to a different commit")
    with open(os.environ["GITHUB_OUTPUT"], "a") as output:
        output.write(f"commit={commit}\nversion={version}\ntag={tag}\n")


def get_json(url):
    request = Request(url, headers={"Cache-Control": "no-cache", "User-Agent": "apstack-release/1.0"})
    try:
        with urlopen(request, timeout=15) as response:
            return json.load(response)
    except HTTPError as error:
        if error.code != 404:
            raise
        return None


def digest(path):
    return hashlib.sha256(path.read_bytes()).hexdigest()


def missing(files, published):
    absent = []
    for path in files:
        if path.name not in published:
            absent.append(path)
        elif digest(path) != published[path.name]:
            raise ValueError(f"Registry checksum mismatch for {path.name}")
    return absent


def python_missing(directory, name, version):
    files = sorted(directory.iterdir())
    if len(files) != 2 or not any(path.suffix == ".whl" for path in files) or not any(path.name.endswith(".tar.gz") for path in files):
        raise ValueError("Expected a wheel and an sdist")
    release = get_json(f"https://pypi.org/pypi/{name}/{version}/json")
    published = {
        item["filename"]: item["digests"]["sha256"] for item in release["urls"]
    } if release else {}
    return missing(files, published)


def rust_missing(directory, name, version):
    archive = directory / f"{name}-{version}.crate"
    if not archive.is_file():
        raise ValueError(f"Missing prepared archive {archive.name}")
    release = get_json(f"https://crates.io/api/v1/crates/{name}/{version}")
    published = {archive.name: release["version"]["checksum"]} if release else {}
    return missing([archive], published)


def main():
    if sys.argv[1:] == ["plan"]:
        plan()
        return
    command, registry, directory, name, version = sys.argv[1:]
    check = {"pypi": python_missing, "crates": rust_missing}[registry]
    directory = Path(directory)
    if command == "missing":
        for path in check(directory, name, version):
            print(path.name)
    elif command == "verify":
        for attempt in range(21):
            if not check(directory, name, version):
                return
            if attempt < 20:
                time.sleep(15)
        raise RuntimeError(f"{name} {version} was not visible in {registry} within five minutes")
    else:
        raise ValueError(f"Unsupported command {command}")


if __name__ == "__main__":
    main()
