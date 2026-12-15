"""Typed, in-memory execution settings."""

from dataclasses import dataclass

from apcore.errors import InvalidInputError
from apcore.utils.call_chain import DEFAULT_MAX_CALL_DEPTH, DEFAULT_MAX_MODULE_REPEAT
from apcore.utils.redaction import AuditRedactionSettings

_DEFAULT_TIMEOUT_MS = 30_000
_DEFAULT_GLOBAL_TIMEOUT_MS = 60_000
_MAX_MERGE_DEPTH = 32


@dataclass(frozen=True)
class ExecutorSettings:
    """In-memory limits and redaction for an invocation."""

    default_timeout_ms: int = _DEFAULT_TIMEOUT_MS
    global_timeout_ms: int = _DEFAULT_GLOBAL_TIMEOUT_MS
    max_stream_merge_depth: int = _MAX_MERGE_DEPTH
    audit_redaction: AuditRedactionSettings | None = None
    max_call_depth: int = DEFAULT_MAX_CALL_DEPTH
    max_module_repeat: int = DEFAULT_MAX_MODULE_REPEAT

    def __post_init__(self) -> None:
        for name, value in (("default_timeout_ms", self.default_timeout_ms), ("global_timeout_ms", self.global_timeout_ms)):
            if type(value) is not int or value < 0:
                raise InvalidInputError(f"{name} must be a non-negative integer")
        for name in ("max_stream_merge_depth", "max_call_depth", "max_module_repeat"):
            value = getattr(self, name)
            if type(value) is not int or value < 1:
                raise InvalidInputError(f"{name} must be a positive integer")

