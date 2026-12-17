"""ECMAScript regular expression matching for Draft 2020-12 assertions."""

from __future__ import annotations

import re
from collections.abc import Callable, Iterator
from functools import lru_cache
from typing import Any

from jsonschema import Draft202012Validator, FormatChecker
from jsonschema.exceptions import ValidationError as JsonSchemaError
from pydantic_core import SchemaError, SchemaValidator, ValidationError, core_schema
from referencing.jsonschema import DRAFT202012

from apcore.errors import SchemaParseError

_DIGITS = ((0x30, 0x39),)
_WORD = (*_DIGITS, (0x41, 0x5A), (0x5F, 0x5F), (0x61, 0x7A))
_WHITESPACE = (
    (0x09, 0x0D), (0x20, 0x20), (0xA0, 0xA0), (0x1680, 0x1680), (0x2000, 0x200A),
    (0x2028, 0x2029), (0x202F, 0x202F), (0x205F, 0x205F), (0x3000, 0x3000), (0xFEFF, 0xFEFF),
)
_CLASSES = {"d": _DIGITS, "w": _WORD, "s": _WHITESPACE}
_MAX_CODE_POINT = 0x10FFFF


def _complement(ranges: tuple[tuple[int, int], ...]) -> Iterator[tuple[int, int]]:
    start = 0
    for low, high in ranges:
        if start < low:
            yield start, low - 1
        start = high + 1
    if start <= _MAX_CODE_POINT:
        yield start, _MAX_CODE_POINT


def _escape_code_point(code: int) -> str:
    return re.escape(chr(code))


def _class_body(letter: str) -> str:
    ranges = _CLASSES[letter.lower()]
    return "".join(
        _escape_code_point(low) + ("-" + _escape_code_point(high) if high > low else "")
        for low, high in (_complement(ranges) if letter.isupper() else ranges)
    )


def _translate(pattern: str, *, rust: bool) -> str:
    translated: list[str] = []
    in_class = False
    index = 0
    while index < len(pattern):
        char = pattern[index]
        index += 1
        if char == "\\" and index < len(pattern):
            escape = pattern[index]
            index += 1
            if escape.lower() in _CLASSES:
                body = _class_body(escape)
                char = body if in_class else f"[{body}]"
            elif escape == "c" and index < len(pattern) and re.fullmatch("[A-Za-z]", pattern[index]):
                char = f"\\x{ord(pattern[index]) % 32:02x}"
                index += 1
            elif rust and escape == "b" and not in_class:
                char = r"(?-u:\b)"
            else:
                char += escape
        elif char == "[" and not in_class:
            in_class = True
        elif char == "]":
            in_class = False
        elif not in_class and char == "$":
            char = r"\z" if rust else r"\Z"
        elif not in_class and char == ".":
            char = "[^\n\r\u2028\u2029]"
        translated.append(char)
    return "".join(translated)


@lru_cache(maxsize=512)
def compile_ecmascript_pattern(pattern: str) -> Callable[[str], bool]:
    # Python's engine supplies backreferences and lookaround. The existing
    # pydantic-core engine supplies Unicode property escapes.
    try:
        compiled = re.compile(_translate(pattern, rust=False), re.ASCII)
    except re.error:
        try:
            unicode_validator = SchemaValidator(core_schema.str_schema(pattern=_translate(pattern, rust=True)))
        except SchemaError as exc:
            raise SchemaParseError("Unsupported ECMAScript regular expression") from exc

        def matches_unicode(value: str) -> bool:
            try:
                unicode_validator.validate_python(value, strict=True)
            except ValidationError:
                return False
            return True

        return matches_unicode

    def matches(value: str) -> bool:
        return compiled.search(value) is not None

    return matches


# Preserve the draft's other format checks without changing jsonschema globally.
_schema_formats = FormatChecker(formats=Draft202012Validator.FORMAT_CHECKER.checkers)


@_schema_formats.checks("regex", raises=SchemaParseError)
def _valid_regex(value: object) -> bool:
    if isinstance(value, str):
        compile_ecmascript_pattern(value)
    return True


def check_schema(schema: dict[str, Any]) -> None:
    """Use the runtime regex dialect for pattern and patternProperties at publication."""
    Draft202012Validator.check_schema(schema, format_checker=_schema_formats)


def validate_pattern(validator: Any, pattern: str, instance: Any, schema: Any) -> Iterator[JsonSchemaError]:
    if validator.is_type(instance, "string") and not compile_ecmascript_pattern(pattern)(instance):
        yield JsonSchemaError("Value does not match the declared pattern")


def validate_pattern_properties(
    validator: Any, patterns: dict[str, Any], instance: Any, schema: Any
) -> Iterator[JsonSchemaError]:
    if not validator.is_type(instance, "object"):
        return
    for pattern, subschema in patterns.items():
        matches = compile_ecmascript_pattern(pattern)
        for key, value in instance.items():
            if matches(key):
                yield from validator.descend(value, subschema, path=key, schema_path=pattern)


def _additional_keys(instance: dict[str, Any], schema: dict[str, Any]) -> set[str]:
    patterns = [compile_ecmascript_pattern(pattern) for pattern in schema.get("patternProperties", {})]
    return {
        key for key in instance
        if key not in schema.get("properties", {}) and not any(matches(key) for matches in patterns)
    }


def validate_additional_properties(
    validator: Any, declaration: Any, instance: Any, schema: Any
) -> Iterator[JsonSchemaError]:
    if not validator.is_type(instance, "object"):
        return
    extra = sorted(_additional_keys(instance, schema))
    if declaration is False and extra:
        yield JsonSchemaError(f"Additional properties are not allowed: {extra!r}")
    elif isinstance(declaration, dict):
        for key in extra:
            yield from validator.descend(instance[key], declaration, path=key)


def _evaluated_properties(
    validator: Any, instance: dict[str, Any], schema: Any, *, include_unevaluated: bool = False
) -> set[str]:
    if isinstance(schema, bool):
        return set()

    extra = _additional_keys(instance, schema)
    evaluated = set(instance) - extra
    if "additionalProperties" in schema:
        declaration = schema["additionalProperties"]
        evaluated.update(key for key in extra if next(validator.descend(instance[key], declaration), None) is None)

    for keyword in ("$ref", "$dynamicRef"):
        if keyword in schema:
            resolved = validator._resolver.lookup(schema[keyword])
            child = validator.evolve(schema=resolved.contents, _resolver=resolved.resolver)
            evaluated.update(_evaluated_properties(child, instance, resolved.contents, include_unevaluated=True))

    branches = [child for keyword in ("allOf", "anyOf", "oneOf") for child in schema.get(keyword, ())]
    branches.extend(child for key, child in schema.get("dependentSchemas", {}).items() if key in instance)
    branches.extend(
        child for key, child in schema.get("dependencies", {}).items()
        if key in instance and isinstance(child, (dict, bool))
    )
    if "if" in schema:
        condition = schema["if"]
        if next(validator.descend(instance, condition), None) is None:
            branches.extend([condition, schema.get("then", True)])
        else:
            branches.append(schema.get("else", True))
    for child in branches:
        if next(validator.descend(instance, child), None) is None:
            resolver = validator._resolver.in_subresource(DRAFT202012.create_resource(child))
            scoped = validator.evolve(schema=child, _resolver=resolver)
            evaluated.update(_evaluated_properties(scoped, instance, child, include_unevaluated=True))

    if include_unevaluated and "unevaluatedProperties" in schema:
        declaration = schema["unevaluatedProperties"]
        evaluated.update(
            key for key in instance.keys() - evaluated
            if next(validator.descend(instance[key], declaration), None) is None
        )
    return evaluated


def validate_unevaluated_properties(
    validator: Any, declaration: Any, instance: Any, schema: Any
) -> Iterator[JsonSchemaError]:
    if not validator.is_type(instance, "object"):
        return
    remaining = instance.keys() - _evaluated_properties(validator, instance, schema)
    invalid = sorted(key for key in remaining if next(validator.descend(instance[key], declaration), None) is not None)
    if invalid:
        yield JsonSchemaError(f"Unevaluated properties do not satisfy the declaration: {invalid!r}")
