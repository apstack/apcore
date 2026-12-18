---
description: "Install the APCore Agent Skill or discover it through the standard /.well-known/agent-skills/ endpoint, with references generated from these docs."
---

# Agent Skills

APCore ships an [Agent Skills](https://agentskills.io/specification) package for
AI coding agents. It is a thin operational entry point for building with
`apcore` 0.35: trigger guidance, Core boundaries, critical rules, and a
generated map of canonical documentation references. Host layers and protocol
adapters are covered by the separate [APCore Kit skill](https://apcore-kit.apstack.org/skills/).

## Discover and download

The site publishes the standard Agent Skills discovery index:

- [Discovery index](https://apcore.apstack.org/.well-known/agent-skills/index.json)
  — `$schema` version `0.2.0`, archive URL, and SHA-256 digest
- [Skill archive](https://apcore.apstack.org/.well-known/agent-skills/apcore.tar.gz)
  — `SKILL.md` and `references/` at the archive root
- [SKILL.md](https://apcore.apstack.org/.well-known/agent-skills/apcore/SKILL.md)
  — direct raw entry point
- [Reference index](https://apcore.apstack.org/.well-known/agent-skills/apcore/references/index.md)
  — offline snapshots of the selected canonical docs pages

## Install for an agent

Install the archive into the skill directory your agent reads. The
`.agents/skills/` convention is shared across clients; Claude Code also reads
`.claude/skills/`.

```bash
mkdir -p .agents/skills/apcore
curl -fsSL https://apcore.apstack.org/.well-known/agent-skills/apcore.tar.gz \
  | tar -xz -C .agents/skills/apcore
```

For Claude Code's project-local directory:

```bash
mkdir -p .claude/skills/apcore
curl -fsSL https://apcore.apstack.org/.well-known/agent-skills/apcore.tar.gz \
  | tar -xz -C .claude/skills/apcore
```

The source tree also contains the skill at
[`skills/apcore/`](https://github.com/apstack/apcore/tree/main/skills/apcore)
in this repository.

## How it stays in sync

- `docs/` is the single source of truth for technical facts.
- `skills/apcore/SKILL.md` is hand-authored and intentionally short: triggers,
  guardrails, API map, and workflow.
- `skills/apcore/references/` is **generated** from the canonical docs pages
  listed in `skills/apcore/skill.yaml`. Do not edit generated files by hand.
- CI runs `python scripts/gen_agent_assets.py --check` and fails if any
  reference snapshot is stale.
- Full documentation remains available through [llms.txt](https://apcore.apstack.org/llms.txt)
  and [llms-full.txt](https://apcore.apstack.org/llms-full.txt). Documentation
  is delivered as static files; no documentation MCP server is required.
