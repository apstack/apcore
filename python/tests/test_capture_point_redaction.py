"""Exercise redaction at the governed intent, outcome and observer boundaries."""

from __future__ import annotations

import re
from dataclasses import replace
from typing import Any

import pytest
from pydantic import BaseModel

from apcore import APCore, APCoreOptions
from apcore.audit import InMemoryAuditSink
from apcore.authorizer import AllowAllAuthorizer
from apcore.context import Context
from apcore.executor import ExecutorSettings
from apcore.middleware.base import Middleware
from apcore.utils.redaction import AuditRedactionSettings


class _Capture(Middleware):
    """Read redacted context fields from the post-audit observer."""

    def __init__(self, audit: InMemoryAuditSink) -> None:
        self.audit = audit
        self.early_inputs: dict[str, Any] | None = None
        self.inputs: dict[str, Any] | None = None
        self.output: dict[str, Any] | None = None

    def after(self, module_id: str, inputs: dict[str, Any], output: dict[str, Any], context: Context) -> None:
        intent, outcome = self.audit.records
        assert (intent.phase, outcome.phase) == ("intent", "outcome")
        assert context.redacted_inputs == outcome.redacted_inputs == inputs
        assert context.redacted_output == outcome.redacted_output == output
        self.early_inputs = intent.redacted_inputs
        self.inputs = context.redacted_inputs
        self.output = context.redacted_output


SECRET = "sk-abcdef123456"


class _In(BaseModel):
    note: str
    label: str
    amount: int


class _Out(BaseModel):
    echoed: str
    label: str


class _Echo:
    input_schema = _In
    output_schema = _Out
    description = "Echo the note back so the OUTPUT capture point has something to redact."

    def execute(self, inputs: dict[str, Any], context: Context) -> dict[str, Any]:
        return {"echoed": inputs["note"], "label": inputs["label"]}


def _client(redaction: dict[str, Any] | None) -> tuple[APCore, _Capture]:
    settings = AuditRedactionSettings()
    if redaction is not None:
        settings = replace(
            settings,
            sensitive_keys=tuple(redaction.get("sensitive_keys", settings.sensitive_keys)),
            compiled_regex_patterns=tuple(re.compile(pattern, re.IGNORECASE) for pattern in redaction.get("regex_patterns", [])),
            replacement=redaction.get("replacement", settings.replacement),
        )
    audit = InMemoryAuditSink()
    capture = _Capture(audit)
    client = APCore(options=APCoreOptions(
        authorizer=AllowAllAuthorizer(),
        audit_sink=audit,
        settings=ExecutorSettings(audit_redaction=settings if redaction is not None else None),
        middlewares=(capture,),
    ))
    return client, capture


def _run(client: APCore, seen: _Capture) -> _Capture:
    client.register("executor.test.echo", _Echo())
    client.call("executor.test.echo", {"note": SECRET, "label": "public", "amount": 42})
    assert seen.inputs is not None, "the capture point must have run at all"
    return seen


class TestConfiguredRulesReachTheCapturePoint:
    @pytest.mark.parametrize("configured", [False, True])
    def test_redaction_rules_apply_without_a_module_schema(self, configured: bool) -> None:
        class Echo:
            input_schema = None
            output_schema = None

            def execute(self, inputs: dict[str, Any], context: Context) -> dict[str, Any]:
                return inputs

        redaction = {"sensitive_keys": ["private_label"], "regex_patterns": ["mask-me"]}
        client, seen = _client(redaction if configured else None)
        try:
            client.register("example.schemaless", Echo())
            raw = {"private_label": "label", "value": "mask-me", "_secret_marker": "sample", "public": "plain"}
            assert client.call("example.schemaless", raw) == raw
        finally:
            client.close()
        hidden = {"private_label", "value"} if configured else {"_secret_marker"}
        expected = {key: "***REDACTED***" if key in hidden else value for key, value in raw.items()}
        assert seen.early_inputs == seen.inputs == seen.output == expected

    def test_a_configured_regex_redacts_the_captured_input(self) -> None:
        client, seen = _client({"sensitive_keys": [], "regex_patterns": ["sk-[A-Za-z0-9]{6,}"]})
        seen = _run(client, seen)
        assert seen.inputs is not None
        assert seen.inputs["note"] == "***REDACTED***"
        # The discriminating half: a field the rule does NOT match must survive,
        # or "redacted everything" would pass the assertion above.
        assert seen.inputs["label"] == "public"

    def test_a_configured_regex_redacts_the_captured_output(self) -> None:
        client, seen = _client({"sensitive_keys": [], "regex_patterns": ["sk-[A-Za-z0-9]{6,}"]})
        seen = _run(client, seen)
        assert seen.output is not None
        assert seen.output["echoed"] == "***REDACTED***"
        assert seen.output["label"] == "public"

    def test_a_configured_sensitive_key_redacts_the_captured_input(self) -> None:
        # `label` matches nothing in the shipped default list, so this case can
        # only pass if the OPERATOR's list was read.
        client, seen = _client({"sensitive_keys": ["label"]})
        seen = _run(client, seen)
        assert seen.inputs is not None
        assert seen.inputs["label"] == "***REDACTED***"
        assert seen.inputs["note"] == SECRET

    def test_a_configured_replacement_token_is_used(self) -> None:
        client, seen = _client({"sensitive_keys": ["label"], "replacement": "<<GONE>>"})
        seen = _run(client, seen)
        assert seen.inputs is not None
        assert seen.inputs["label"] == "<<GONE>>"

    def test_a_non_string_value_is_still_not_tested(self) -> None:
        """§10.6.1 requirement 2 holds at this surface too, not only at logging."""
        client, seen = _client({"sensitive_keys": [], "regex_patterns": ["[0-9]+"]})
        seen = _run(client, seen)
        assert seen.inputs is not None
        assert seen.inputs["amount"] == 42


class TestTheDefaultsStillApply:
    """Requirement 3: "no configuration" means the DEFAULTS, never no redaction.

    Wiring the capture point must not change what an unconfigured caller gets —
    that is what makes this change additive rather than a behaviour break.
    """

    def test_an_explicitly_narrowed_list_is_honoured(self) -> None:
        client, seen = _client({"sensitive_keys": []})
        seen = _run(client, seen)
        assert seen.inputs is not None
        assert seen.inputs["note"] == SECRET

    @pytest.mark.parametrize("redaction", [None, {}])
    def test_with_no_redaction_configured_the_default_list_applies(self, redaction: dict[str, Any] | None) -> None:
        client, seen = _client(redaction)

        class _SecretIn(BaseModel):
            password: str
            keep: str

        class _SecretOut(BaseModel):
            ok: bool

        class _M:
            input_schema = _SecretIn
            output_schema = _SecretOut
            description = "A module whose input carries a field the default list covers."

            def execute(self, inputs: dict[str, Any], context: Context) -> dict[str, Any]:
                return {"ok": True}

        client.register("executor.test.secret", _M())
        client.call("executor.test.secret", {"password": "hunter2", "keep": "v"})

        assert seen.inputs is not None
        assert seen.inputs["password"] == "***REDACTED***"
        assert seen.inputs["keep"] == "v"
