"""Publish Agent Skills and well-known discovery files with the MkDocs site."""

from __future__ import annotations

import sys
from pathlib import Path

_SCRIPTS_DIR = Path(__file__).resolve().parent
if str(_SCRIPTS_DIR) not in sys.path:
    sys.path.insert(0, str(_SCRIPTS_DIR))

import gen_agent_assets  # noqa: E402

_REPO_ROOT = _SCRIPTS_DIR.parent


def on_pre_build(config, **kwargs):
    errors = gen_agent_assets.check(_REPO_ROOT)
    if errors:
        details = "\n".join(f"  - {error}" for error in errors)
        raise RuntimeError(
            "Agent Skill assets are stale; run scripts/gen_agent_assets.py:\n" + details
        )


def on_post_build(config, **kwargs):
    site_dir = Path(config["site_dir"])
    if not site_dir.is_absolute():
        site_dir = _REPO_ROOT / site_dir
    gen_agent_assets.stage_site(_REPO_ROOT, site_dir)
