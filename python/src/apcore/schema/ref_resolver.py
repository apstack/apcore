"""$ref resolution for JSON Schema documents following Algorithm A05."""

from __future__ import annotations

import copy
from typing import Any
from urllib.parse import unquote

from apcore.errors import (
    SchemaCircularRefError,
    SchemaMaxDepthExceededError,
    SchemaNotFoundError,
)

__all__ = ["InMemoryRefResolver"]

class InMemoryRefResolver:
    """Pure in-memory JSON Schema ``$ref`` resolver with zero filesystem I/O (0.35 Core).

    Resolves local JSON Pointers (``#/...``) and pre-loaded cross-document references
    (``doc_id`` or ``doc_id#/...``) from an injected in-memory document map while
    preserving Core cycle detection (``SCHEMA_CIRCULAR_REF``), max-depth enforcement
    (``SCHEMA_MAX_DEPTH_EXCEEDED``), and missing-target errors (``SCHEMA_NOT_FOUND``).
    """

    def __init__(
        self,
        documents: dict[str, dict[str, Any]] | None = None,
        *,
        max_depth: int = 32,
    ) -> None:
        self._documents: dict[str, dict[str, Any]] = {
            k: copy.deepcopy(v) for k, v in (documents or {}).items()
        }
        self._max_depth = max_depth

    def add_document(self, doc_id: str, document: dict[str, Any]) -> None:
        """Register or replace an in-memory schema document under *doc_id*."""
        self._documents[doc_id] = copy.deepcopy(document)

    def resolve(self, schema: dict[str, Any]) -> dict[str, Any] | bool:
        """Return a deep copy of *schema* with all ``$ref`` nodes resolved purely in memory."""
        root = copy.deepcopy(schema)
        schema_id = root.get("$id")
        root_doc_id = schema_id if isinstance(schema_id, str) else ""
        visited: set[tuple[str, str]] = {(root_doc_id, "")}
        if root_doc_id:
            visited.add(("", ""))
        resolved: dict[str, Any] | bool = self._resolve_node(
            root,
            root,
            root_doc_id,
            entry_root_doc_id=root_doc_id,
            visited_refs=visited,
            depth=0,
        )
        return resolved

    def _resolve_node(
        self,
        node: Any,
        root_doc: dict[str, Any],
        current_doc_id: str,
        *,
        entry_root_doc_id: str,
        visited_refs: set[tuple[str, str]],
        depth: int,
    ) -> Any:
        if isinstance(node, dict):
            if "$ref" in node and isinstance(node["$ref"], str):
                ref_str = node["$ref"]
                siblings = {k: v for k, v in node.items() if k != "$ref"}
                return self._resolve_ref(
                    ref_str,
                    root_doc,
                    current_doc_id,
                    entry_root_doc_id=entry_root_doc_id,
                    visited_refs=visited_refs,
                    depth=depth,
                    sibling_keys=siblings,
                    from_ref_chain=False,
                )
            for key in list(node.keys()):
                val = node[key]
                if isinstance(val, dict) and "$ref" in val and isinstance(val["$ref"], str):
                    ref_str = val["$ref"]
                    siblings = {k: v for k, v in val.items() if k != "$ref"}
                    node[key] = self._resolve_ref(
                        ref_str,
                        root_doc,
                        current_doc_id,
                        entry_root_doc_id=entry_root_doc_id,
                        visited_refs=visited_refs,
                        depth=depth,
                        sibling_keys=siblings,
                        from_ref_chain=False,
                    )
                elif isinstance(val, (dict, list)):
                    self._resolve_node(
                        val,
                        root_doc,
                        current_doc_id,
                        entry_root_doc_id=entry_root_doc_id,
                        visited_refs=visited_refs,
                        depth=depth,
                    )
            return node
        if isinstance(node, list):
            for idx, item in enumerate(node):
                if isinstance(item, dict) and "$ref" in item and isinstance(item["$ref"], str):
                    ref_str = item["$ref"]
                    siblings = {k: v for k, v in item.items() if k != "$ref"}
                    node[idx] = self._resolve_ref(
                        ref_str,
                        root_doc,
                        current_doc_id,
                        entry_root_doc_id=entry_root_doc_id,
                        visited_refs=visited_refs,
                        depth=depth,
                        sibling_keys=siblings,
                        from_ref_chain=False,
                    )
                elif isinstance(item, (dict, list)):
                    self._resolve_node(
                        item,
                        root_doc,
                        current_doc_id,
                        entry_root_doc_id=entry_root_doc_id,
                        visited_refs=visited_refs,
                        depth=depth,
                    )
            return node
        return node

    def _resolve_ref(
        self,
        ref_string: str,
        root_doc: dict[str, Any],
        current_doc_id: str,
        *,
        entry_root_doc_id: str,
        visited_refs: set[tuple[str, str]],
        depth: int,
        sibling_keys: dict[str, Any] | None,
        from_ref_chain: bool,
    ) -> Any:
        if depth >= self._max_depth:
            raise SchemaMaxDepthExceededError(
                ref_path=f"Maximum reference depth {self._max_depth} exceeded resolving: {ref_string}"
            )

        if "#" in ref_string:
            doc_part, pointer = ref_string.split("#", 1)
        else:
            doc_part, pointer = ref_string, ""

        if not doc_part:
            target_root = root_doc
            target_doc_id = current_doc_id
        elif doc_part in self._documents:
            target_root = self._documents[doc_part]
            target_doc_id = doc_part
        elif root_doc.get("$id") == doc_part:
            target_root = root_doc
            target_doc_id = doc_part
        else:
            raise SchemaNotFoundError(schema_id=ref_string)

        resolved_siblings: dict[str, Any] = {}
        if sibling_keys:
            resolved_siblings = self._resolve_node(
                copy.deepcopy(sibling_keys),
                root_doc,
                current_doc_id,
                entry_root_doc_id=entry_root_doc_id,
                visited_refs=visited_refs,
                depth=depth,
            )

        visit_key = (target_doc_id, pointer)
        if visit_key in visited_refs:
            # Direct alias cycles and recursive refs inside external documents cannot be
            # safely preserved as bare `#/...` pointers in the caller's root document.
            if from_ref_chain or target_doc_id != entry_root_doc_id:
                raise SchemaCircularRefError(ref_path=ref_string)
            preserved: dict[str, Any] = {"$ref": f"#{pointer}" if pointer else "#"}
            if resolved_siblings:
                preserved.update(resolved_siblings)
            return preserved

        target = copy.deepcopy(self._navigate_pointer(target_root, pointer, ref_string))
        next_visited = visited_refs | {visit_key}
        if isinstance(target, dict) and "$ref" in target and isinstance(target["$ref"], str):
            nested_ref = target["$ref"]
            nested_siblings = {k: v for k, v in target.items() if k != "$ref"}
            target = self._resolve_ref(
                nested_ref,
                target_root,
                target_doc_id,
                entry_root_doc_id=entry_root_doc_id,
                visited_refs=next_visited,
                depth=depth + 1,
                sibling_keys=nested_siblings,
                from_ref_chain=True,
            )
        elif isinstance(target, (dict, list)):
            self._resolve_node(
                target,
                target_root,
                target_doc_id,
                entry_root_doc_id=entry_root_doc_id,
                visited_refs=next_visited,
                depth=depth + 1,
            )

        if resolved_siblings:
            if isinstance(target, bool):
                # Draft 2020-12: `allOf: [true, siblings]` is `siblings`; `allOf: [false, siblings]` is `false`.
                return resolved_siblings if target else False
            if isinstance(target, dict):
                return self._combine_object_with_siblings(target, resolved_siblings)
        return target

    _ANNOTATION_KEYS = frozenset(
        {
            "title",
            "description",
            "default",
            "deprecated",
            "readOnly",
            "writeOnly",
            "examples",
            "$comment",
            "contentEncoding",
            "contentMediaType",
            "contentSchema",
        }
    )
    _CONTAINER_KEYS = frozenset({"$schema", "$id", "$defs", "definitions"})
    # Draft 2020-12 §11: `unevaluated*` keywords must sit adjacent to `allOf` on the
    # outer schema object so they observe annotations produced by the referenced schema.
    _UNEVALUATED_KEYS = frozenset({"unevaluatedProperties", "unevaluatedItems"})

    @classmethod
    def _combine_object_with_siblings(
        cls,
        target: dict[str, Any],
        resolved_siblings: dict[str, Any],
    ) -> dict[str, Any]:
        # Pure annotations/extensions can merge flat without altering validation semantics.
        has_assertion = any(
            k not in cls._ANNOTATION_KEYS and k not in cls._CONTAINER_KEYS and not k.startswith("x-")
            for k in resolved_siblings
        )
        if not has_assertion:
            merged = dict(target)
            merged.update(resolved_siblings)
            return merged
        # Draft 2020-12 §8.2.3.1 & §11: keep container, annotation/extension, and `unevaluated*`
        # keywords on the outer object; only remaining assertion/applicator siblings form a second `allOf` branch.
        def _is_outer(key: str) -> bool:
            return (
                key in cls._CONTAINER_KEYS
                or key in cls._UNEVALUATED_KEYS
                or key in cls._ANNOTATION_KEYS
                or key.startswith("x-")
            )

        outer = {k: v for k, v in resolved_siblings.items() if _is_outer(k)}
        other_siblings = {k: v for k, v in resolved_siblings.items() if not _is_outer(k)}
        branches: list[Any] = [target]
        if other_siblings:
            branches.append(other_siblings)
        combined: dict[str, Any] = dict(outer)
        combined["allOf"] = branches
        return combined

    @staticmethod
    def _navigate_pointer(document: dict[str, Any], pointer: str, ref_string: str) -> Any:
        if not pointer:
            return document
        try:
            fragments = unquote(pointer, errors="strict")
        except UnicodeDecodeError as error:
            raise SchemaNotFoundError(schema_id=ref_string) from error
        segments = fragments.split("/")
        if segments and segments[0] == "":
            segments = segments[1:]
        current: Any = document
        for segment in segments:
            seg = segment.replace("~1", "/").replace("~0", "~")
            if isinstance(current, dict) and seg in current:
                current = current[seg]
                continue
            if (
                isinstance(current, list)
                and seg.isascii() and seg.isdecimal()
                and (len(seg) == 1 or seg[0] != "0")
                and len(seg) <= len(str(len(current)))
            ):
                index = int(seg)
                if index < len(current):
                    current = current[index]
                    continue
            raise SchemaNotFoundError(schema_id=f"{ref_string} (segment '{seg}' not found)")
        return current
