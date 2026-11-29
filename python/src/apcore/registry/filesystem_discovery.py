"""Filesystem candidate selection for initial discovery and hot reload."""

from __future__ import annotations

import logging
from dataclasses import dataclass
from pathlib import Path, PurePath
from typing import TYPE_CHECKING, Any

from apcore.config import Config
from apcore.errors import ErrorCodes, InvalidInputError
from apcore.registry.metadata import load_id_map, load_metadata
from apcore.registry.registry import _is_ephemeral, _validate_module_id
from apcore.registry.scanner import scan_extensions, scan_multi_root, scan_watched_source
from apcore.registry.types import DiscoveredModule
from apcore.registry.validation import validate_module

if TYPE_CHECKING:
    from apcore.registry.registry import Registry

# Keep existing registry log routing for discovery and watcher diagnostics.
logger = logging.getLogger("apcore.registry.registry")


@dataclass(frozen=True)
class _DiscoveryCandidate:
    source: DiscoveredModule
    entry_point: type
    metadata: dict[str, Any]


class FilesystemDiscovery:
    """Read filesystem candidates while Registry owns publication and lifecycle state."""

    def __init__(self, registry: Registry) -> None:
        self._registry = registry

    def collect(self, path_filter: str | list[str] | None) -> tuple[int, dict[str, _DiscoveryCandidate]]:
        """Scan, filter, import and validate candidate classes in scan order."""
        discovered = self._scan_roots(*self.scan_params())
        if path_filter is not None:
            discovered = self._apply_path_filter(discovered, path_filter)
        self._apply_id_map_overrides(discovered)
        valid_ids = self._filter_invalid_discovery_ids(discovered)
        return len(discovered), self._index_discovered_modules(self.load_candidates(valid_ids))

    def load_candidates(self, candidates: list[DiscoveredModule]) -> list[_DiscoveryCandidate]:
        """Load and validate entry-point classes with their companion metadata."""
        return self._validate_all(self._resolve_all_entry_points(self._load_all_metadata(candidates)))

    def load_watched_entry_point(self, candidate: DiscoveredModule) -> tuple[dict[str, Any], type]:
        """Load one replacement candidate without changing its registry state."""
        from apcore.registry.registry import resolve_entry_point

        metadata = load_metadata(candidate.meta_path) if candidate.meta_path is not None else {}
        entry_point = resolve_entry_point(
            candidate.file_path, meta=metadata, pre_approval_hook=self._registry._pre_approval_hook
        )
        return metadata, entry_point

    @staticmethod
    def roots_from_config(config: Config) -> list[dict[str, Any]]:
        """`extensions.roots` if declared, else `extensions.root`, else the default.

        Both element shapes `$defs/ExtensionsConfig` admits are accepted: a bare
        path string and an object carrying an explicit `namespace`.

        **Every entry gets a namespace here**, derived from the last path
        segment when the entry does not name one — the same value
        `scan_multi_root` would derive. Deriving it at this door rather than
        leaving it to the scanner is what makes a ONE-element `roots` list
        behave like an n-element one: the scan dispatches on "more than one root
        or any namespace", so a lone `roots: ["./beta"]` would otherwise take
        the single-root branch and prefix nothing. Nothing in the schema makes a
        one-element list special, and `roots` versus `root` is the whole
        distinction between namespaced and backward-compatible mode.

        A `roots` list that is present but yields no usable entry falls through
        to the single-root branch rather than scanning nothing: an empty list is
        a configuration that discovers no modules, and silently discovering none
        is the failure this whole audit is about.
        """
        declared = config.get("extensions.roots")
        if isinstance(declared, list):
            entries: list[dict[str, Any]] = []
            for item in declared:
                if isinstance(item, str) and item.strip():
                    entries.append({"root": config.resolve_path(item), "namespace": Path(item).name})
                elif isinstance(item, dict) and item.get("root"):
                    root_value = item["root"]
                    entries.append(
                        {
                            "root": config.resolve_path(str(root_value)),
                            "namespace": item.get("namespace") or Path(str(root_value)).name,
                        }
                    )
            if entries:
                return entries
            if declared:
                logger.warning(
                    "extensions.roots is declared with %d entry/entries and none of them "
                    "names a root, so it was ignored and extensions.root is used instead. "
                    "An entry is either a path string or an object with a 'root' key.",
                    len(declared),
                )

        ext_root = config.get("extensions.root") or Config.get_default("extensions.root")
        return [{"root": config.resolve_path(ext_root)}]

    @staticmethod
    def id_map_from_config(config: Config | None, explicit_path: str | Path | None) -> dict[str, dict[str, Any]]:
        """Resolve D-71 and D-73 overrides with the explicit path first."""
        path = explicit_path
        if path is None and config is not None:
            discovered_path = config.get("id_map.overrides")
            if isinstance(discovered_path, str) and discovered_path.strip():
                path = config.resolve_path(discovered_path)
        return load_id_map(path) if path is not None else {}

    def scan_params(self) -> tuple[int, bool, list[str]]:
        """Resolve scan parameters from config, falling back to spec defaults.

        Logs a WARN on the first call with ``follow_symlinks=True`` so
        operators see the trust-boundary reminder in logs when they opt
        into broader filesystem traversal. The scanner itself already
        refuses to follow symlinks escaping the extension root (see
        ``scan_extensions``); this log is a secondary signal that the
        configuration enables a potentially sensitive feature.
        """
        if self._registry._config is None:
            return 8, False, []
        max_depth = self._registry._config.get("extensions.max_depth", 8)
        follow_symlinks = self._registry._config.get("extensions.follow_symlinks", False)
        ignore_patterns = self._registry._config.get("extensions.ignore_patterns", []) or []
        if follow_symlinks and not self._registry._logged_follow_symlinks_warning:
            logger.warning(
                "extensions.follow_symlinks=True — scanner will traverse symlinked "
                "directories (confined to the extension root). Ensure the root is "
                "trusted; see apcore.registry.entry_point for the trust-boundary note."
            )
            self._registry._logged_follow_symlinks_warning = True
        return (max_depth, follow_symlinks, list(ignore_patterns))

    def _scan_roots(
        self, max_depth: int, follow_symlinks: bool, ignore_patterns: list[str] | None = None
    ) -> list[DiscoveredModule]:
        """Stage 1 — walk extension root(s) and return DiscoveredModule entries."""
        has_namespace = any("namespace" in r for r in self._registry._extension_roots)
        if len(self._registry._extension_roots) > 1 or has_namespace:
            discovered = scan_multi_root(
                roots=self._registry._extension_roots,
                max_depth=max_depth,
                follow_symlinks=follow_symlinks,
                ignore_patterns=ignore_patterns,
            )
        else:
            discovered = scan_extensions(
                root=self._registry._extension_roots[0]["root"],
                max_depth=max_depth,
                follow_symlinks=follow_symlinks,
                ignore_patterns=ignore_patterns,
            )
        self._reject_ephemeral_discoveries(discovered)
        return discovered

    @staticmethod
    def _reject_ephemeral_discoveries(discovered: list[DiscoveredModule]) -> None:
        """Reject scanned or mapped IDs in the reserved ``ephemeral.*`` namespace.

        Per protocol-spec §2.5.1, ``ephemeral.*`` is reserved
        for programmatically-registered modules synthesized at runtime. Any
        filesystem layout that produces such an ID is a configuration error —
        either the directory is misnamed or the namespace prefix is being
        misused.
        """
        ids = sorted(
            {
                dm.canonical_id
                for dm in discovered
                if isinstance(dm.canonical_id, str) and _is_ephemeral(dm.canonical_id)
            }
        )
        if not ids:
            return
        raise InvalidInputError(
            message=(
                "Filesystem discovery produced module ID(s) in the reserved "
                f"'ephemeral.*' namespace: {ids}. The ephemeral.* namespace is "
                "reserved for programmatically-registered modules and may only "
                "be used via Registry.register(). Rename the offending "
                "directory or extension namespace, or correct the ID map."
            ),
            code=ErrorCodes.INVALID_MODULE_ID,
        )

    def _apply_path_filter(
        self,
        discovered: list[DiscoveredModule],
        path_filter: str | list[str],
    ) -> list[DiscoveredModule]:
        """Filter ``discovered`` entries to those matching ``path_filter``.

        Each entry's ``file_path`` is tested against the supplied glob
        pattern(s) using :meth:`pathlib.PurePath.match`.  The match is tried
        against both the absolute path and the path relative to each
        configured extension root so that patterns like ``"*alpha*"`` work
        as expected (PurePath.match anchors on the right-most segments).
        """
        patterns: list[str]
        if isinstance(path_filter, str):
            patterns = [path_filter]
        else:
            patterns = list(path_filter)
        if not patterns:
            return discovered

        resolved_roots = [Path(r["root"]).resolve() for r in self._registry._extension_roots]

        def _matches(path: Path) -> bool:
            candidates: list[PurePath] = [PurePath(str(path))]
            for root in resolved_roots:
                try:
                    candidates.append(PurePath(str(path.relative_to(root))))
                except ValueError:
                    continue
            for cand in candidates:
                for pat in patterns:
                    if cand.match(pat):
                        return True
            return False

        return [dm for dm in discovered if _matches(dm.file_path)]

    def _apply_id_map_overrides(self, discovered: list[DiscoveredModule]) -> None:
        """Apply ID-map overrides and check the resulting namespace."""
        if not self._registry._id_map:
            return
        resolved_roots = [Path(r["root"]).resolve() for r in self._registry._extension_roots]
        for dm in discovered:
            rel_path: str | None = None
            for root in resolved_roots:
                try:
                    rel_path = str(dm.file_path.relative_to(root))
                    break
                except ValueError:
                    continue
            if rel_path and rel_path in self._registry._id_map:
                dm.canonical_id = self._registry._id_map[rel_path]["id"]
        self._reject_ephemeral_discoveries(discovered)

    @staticmethod
    def _filter_invalid_discovery_ids(discovered: list[DiscoveredModule]) -> list[DiscoveredModule]:
        """Check the final ID grammar before reading metadata or importing a module."""
        valid: list[DiscoveredModule] = []
        for dm in discovered:
            try:
                _validate_module_id(dm.canonical_id)
            except InvalidInputError as exc:
                logger.warning(
                    "Skipping discovered module with invalid ID '%s' at %s: %s", dm.canonical_id, dm.file_path, exc
                )
                continue
            valid.append(dm)
        return valid

    @staticmethod
    def _load_all_metadata(discovered: list[DiscoveredModule]) -> list[tuple[DiscoveredModule, dict[str, Any]]]:
        """Read each optional companion ``*_meta.yaml`` and retain its candidate."""
        return [(dm, load_metadata(dm.meta_path) if dm.meta_path else {}) for dm in discovered]

    def _resolve_all_entry_points(
        self,
        candidates: list[tuple[DiscoveredModule, dict[str, Any]]],
    ) -> list[_DiscoveryCandidate]:
        """Resolve each discovered file with its own entry-point metadata."""
        from apcore.registry.registry import resolve_entry_point

        resolved: list[_DiscoveryCandidate] = []
        for dm, meta in candidates:
            try:
                entry_point = resolve_entry_point(
                    dm.file_path, meta=meta, pre_approval_hook=self._registry._pre_approval_hook
                )
            except Exception as e:
                logger.warning("Failed to resolve entry point for '%s': %s", dm.canonical_id, e)
                continue
            resolved.append(_DiscoveryCandidate(dm, entry_point, meta))
        return resolved

    def _validate_all(self, candidates: list[_DiscoveryCandidate]) -> list[_DiscoveryCandidate]:
        """Run the custom or built-in validator over each class."""
        valid: list[_DiscoveryCandidate] = []
        for candidate in candidates:
            if self._registry._custom_validator is not None:
                errors = self._registry._custom_validator.validate(candidate.entry_point)
            else:
                errors = validate_module(candidate.entry_point)
            if errors:
                logger.warning("Module '%s' failed validation: %s", candidate.source.canonical_id, "; ".join(errors))
                continue
            valid.append(candidate)
        return valid

    @staticmethod
    def _index_discovered_modules(candidates: list[_DiscoveryCandidate]) -> dict[str, _DiscoveryCandidate]:
        """Keep the first valid candidate for each final ID in scan order."""
        selected: dict[str, _DiscoveryCandidate] = {}
        for candidate in candidates:
            module_id = candidate.source.canonical_id
            previous = selected.get(module_id)
            if previous is not None:
                logger.warning(
                    "Duplicate module ID '%s' at %s, already found at %s. Skipping.",
                    module_id,
                    candidate.source.file_path,
                    previous.source.file_path,
                )
                continue
            selected[module_id] = candidate
        return selected

    def reload_source_candidates(self, module_id: str) -> list[DiscoveredModule]:
        candidates = self._scan_roots(*self.scan_params())
        self._apply_id_map_overrides(candidates)
        return [item for item in self._filter_invalid_discovery_ids(candidates) if item.canonical_id == module_id]

    def watched_candidate(self, path: Path) -> DiscoveredModule | None:
        max_depth, follow_symlinks, ignore_patterns = self.scan_params()
        candidate = scan_watched_source(
            path, self._registry._extension_roots, max_depth, follow_symlinks, ignore_patterns
        )
        if candidate is not None:
            self._reject_ephemeral_discoveries([candidate])
            self._apply_id_map_overrides([candidate])
            _validate_module_id(candidate.canonical_id)
        return candidate
