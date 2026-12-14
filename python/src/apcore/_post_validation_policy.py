"""Keep policy evaluation and approval bound to the dispatch snapshot."""

from __future__ import annotations

import hashlib
import json
import math
import re
import struct
from datetime import datetime, timezone
from enum import Enum
from types import UnionType
from typing import TYPE_CHECKING, Annotated, Any, Union, get_args, get_origin
from uuid import UUID, SafeUUID

from pydantic import AliasPath, BaseModel, RootModel
from pydantic.fields import FieldInfo
from pydantic_core import TzInfo

from apcore.errors import PolicyEvaluationError
from apcore.utils.module_output import _validation_property_name

if TYPE_CHECKING:
    pass

_SAFE_INT = (1 << 53) - 1
_RULE_ID = re.compile(r"[A-Za-z0-9][A-Za-z0-9_.-]{0,63}\Z")
_EVALUATOR_TIMEOUT_SECONDS = 1.0


def _scope_text(value: Any) -> str:
    """Encode supported native values without conflating distinct numbers."""
    if value is None:
        return "null"
    if type(value) is bool:
        return "true" if value else "false"
    if type(value) is int and abs(value) <= _SAFE_INT:
        return f"i{value};"
    if type(value) is float and math.isfinite(value) and (not value.is_integer() or abs(value) <= _SAFE_INT):
        return f"f{struct.pack('>d', value).hex()};"
    if type(value) is str:
        return json.dumps(value, ensure_ascii=False)
    if type(value) is list:
        return "[" + ",".join(_scope_text(item) for item in value) + "]"
    if type(value) is dict and all(type(key) is str for key in value):
        keys = sorted(value, key=lambda key: key.encode("utf-16-be"))
        return "{" + ",".join(f"{_scope_text(key)}:{_scope_text(value[key])}" for key in keys) + "}"
    raise ValueError("Unsupported value in policy scope")


def _argument_digest(arguments: dict[str, Any]) -> str:
    try:
        encoded = _scope_text(arguments).encode("utf-8")
    except (ValueError, RecursionError, KeyError, RuntimeError):
        raise PolicyEvaluationError() from None
    return hashlib.sha256(encoded).hexdigest()


def _project_function_model(value: BaseModel) -> Any:
    fields = type(value).model_fields
    extras = value.model_extra or {}
    stored = vars(value)
    # A detached JSON object cannot preserve private state or whether a field
    # equal to its default was actually supplied.
    if (
        value.__pydantic_private__
        or stored.keys() != fields.keys()
        or value.model_fields_set != fields.keys() | extras.keys()
    ):
        raise PolicyEvaluationError()
    if isinstance(value, RootModel):
        return _project_function_value(stored["root"], fields["root"].annotation)
    projected = {key: _project_function_value(item, Any) for key, item in extras.items()}
    for name, field in fields.items():
        if isinstance(field.validation_alias, AliasPath):
            raise PolicyEvaluationError()
        wire_name = _validation_property_name(name, field.validation_alias, name)
        if wire_name in projected:
            raise PolicyEvaluationError()
        projected[wire_name] = _project_function_value(stored[name], field.annotation)
    return projected


def _native_annotation(annotation: Any) -> Any:
    if get_origin(annotation) is Annotated:
        return _native_annotation(get_args(annotation)[0])
    if get_origin(annotation) in (Union, UnionType):
        members = get_args(annotation)
        if len(members) == 2 and type(None) in members:
            return _native_annotation(next(member for member in members if member is not type(None)))
    return annotation


def _project_function_value(value: Any, annotation: Any) -> Any:
    """Project native values only at paths where the declaration fixes their type."""
    if value is None:
        return None
    annotation = _native_annotation(annotation)
    if type(value) is datetime:
        if annotation is not datetime or value.fold or (
            value.tzinfo is not None and type(value.tzinfo) not in (timezone, TzInfo)
        ):
            raise PolicyEvaluationError()
        return value.isoformat()
    if isinstance(value, Enum):
        wire_value = vars(value).get("_value_")
        if type(value) is not annotation or type(wire_value) not in (str, int, bool, float):
            raise PolicyEvaluationError()
        return wire_value
    if annotation is UUID or type(value) is UUID:
        if annotation is not UUID or type(value) is not UUID or value.is_safe is not SafeUUID.unknown:
            raise PolicyEvaluationError()
        return str(value)
    model_type = isinstance(annotation, type) and issubclass(annotation, BaseModel)
    if model_type or isinstance(value, BaseModel):
        if not model_type or type(value) is not annotation:
            raise PolicyEvaluationError()
        return _project_function_model(value)
    parameters = get_args(annotation)
    if type(value) is dict:
        item_type = parameters[1] if get_origin(annotation) is dict and parameters else Any
        return {key: _project_function_value(item, item_type) for key, item in value.items()}
    if type(value) is list:
        item_type = parameters[0] if get_origin(annotation) is list and parameters else Any
        return [_project_function_value(item, item_type) for item in value]
    return value


def _project_function_arguments(arguments: dict[str, Any], fields: dict[str, FieldInfo]) -> dict[str, Any]:
    return {
        name: _project_function_value(value, fields[name].annotation if name in fields else Any)
        for name, value in arguments.items()
    }
