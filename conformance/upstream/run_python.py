"""Run one JSON Lines case per public Python module call."""

import json
import logging
import sys

from apcore import APCore, APCoreOptions
from apcore.audit import InMemoryAuditSink
from apcore.authorizer import AllowAllAuthorizer

# Result records cover validity. Annotation warnings are tested in the SDK.
logging.getLogger("apcore.schema.hardening").setLevel(logging.ERROR)


class Echo:
    description = "Echo the module payload"

    def __init__(self, input_schema, output_schema):
        self.input_schema = input_schema
        self.output_schema = output_schema
        self.calls = 0

    def execute(self, value, context):
        self.calls += 1
        return value


def exercise(case):
    direction = case["direction"]
    schemas = (case["schema"], {"type": "object"})
    module = Echo(*(schemas if direction == "input" else schemas[::-1]))
    record = {"id": case["id"], "direction": direction, "phase": "register"}
    try:
        client = APCore(options=APCoreOptions(authorizer=AllowAllAuthorizer(), audit_sink=InMemoryAuditSink()))
        client.register("suite.check", module)
        record["phase"] = "call"
        result = client.call("suite.check", case["instance"])
        record["status"] = "accept" if result == case["instance"] else "mutated"
    except Exception as exc:  # noqa: BLE001 - the probe records unexpected errors for each individual case.
        record["status"] = getattr(exc, "code", type(exc).__name__)
        record["message"] = str(exc)[:250]
        details = getattr(exc, "details", None) or {}
        record["keywords"] = [item.get("keyword") for item in details.get("errors", []) or []]
    record["executions"] = module.calls
    return record


if __name__ == "__main__":
    for line in sys.stdin:
        print(json.dumps(exercise(json.loads(line))), flush=True)
