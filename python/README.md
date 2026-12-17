<div align="center">
  <img src="https://raw.githubusercontent.com/apstack/apcore/main/apcore-logo.svg" alt="apcore logo" width="200"/>
</div>

# apcore

![Python](https://img.shields.io/badge/python-3.11+-blue.svg)
![License](https://img.shields.io/badge/license-Apache%202.0-green.svg)
[![OpenSSF Best Practices](https://www.bestpractices.dev/projects/12294/badge)](https://www.bestpractices.dev/projects/12294)

> **Define once. Govern every call.**
>
> An embeddable, cross-language standard library for application capabilities that agents and code can call.

**MCP tells an agent what it *can* call. apcore decides whether *this* call — with these arguments, by this identity — should run at all, and leaves evidence that it did.**

```bash
pip install apcore
```

## Quick start

Register a refund capability, check that it requires approval, then run it with
an in-memory approval handler. The final call verifies that validation rejects
a zero amount. Use automatic approval only for local demonstrations.

<!-- executable-example: quick-start -->

```python
from typing import Annotated

from apcore import (
    APCore, APCoreOptions, AllowAllAuthorizer, ApprovalDeniedError,
    InMemoryApprovalHandler, InMemoryAuditSink, SchemaValidationError,
)
from pydantic import Field

authorizer = AllowAllAuthorizer()
audit_sink = InMemoryAuditSink()
client = APCore(options=APCoreOptions(authorizer=authorizer, audit_sink=audit_sink))


@client.module(
    id="billing.refund",
    description="Issue a refund for an order",
    destructive=True,
)
def refund(order_id: str, amount_cents: Annotated[int, Field(ge=1)]) -> dict:
    return {"refunded": order_id, "amount_cents": amount_cents}


# 1. Destructive modules fail closed until an approval handler is attached.
try:
    client.call("billing.refund", {"order_id": "ord-1", "amount_cents": 2500})
    raise AssertionError("expected ApprovalDeniedError")
except ApprovalDeniedError as err:
    print(f"Blocked without handler: {err.code}")

# 2. Configure approval for calls through the same registry.
client = APCore(options=APCoreOptions(
    registry=client.registry,
    authorizer=authorizer,
    audit_sink=audit_sink,
    approval_handler=InMemoryApprovalHandler(default_decision="approved"),
))

# 3. Valid calls run and return validated output.
result = client.call("billing.refund", {"order_id": "ord-1", "amount_cents": 2500})
assert result == {"refunded": "ord-1", "amount_cents": 2500}
print(result)

# 4. Invalid inputs are rejected before your function ever executes.
try:
    client.call("billing.refund", {"order_id": "ord-1", "amount_cents": 0})
    raise AssertionError("expected SchemaValidationError")
except SchemaValidationError as err:
    print(f"Rejected invalid input: {err.code}")
```

New to apcore? Follow the **[5-Minute Getting Started Guide](https://apcore.apstack.org/getting-started/)** or read **[Why apcore?](https://apcore.apstack.org/POSITIONING/)**.

## Core API

| Component | Responsibility |
|---|---|
| `APCore` | Register and invoke capabilities in an explicit application instance |
| `Registry` | Resolve module versions, replace registrations and track active generations |
| `Executor` | Validate inputs, authorize calls, enforce approval and settle outcomes |
| `Context` | Carry identity, cancellation, trace information and call scope |
| `Authorizer` | Evaluate access before and after input validation |
| `ApprovalHandler` | Request approval, verify a grant and consume it once |
| `AuditSink` | Acknowledge intent and outcome records |

Use [APCore Kit](https://github.com/apstack/apcore-kit) for configuration files,
discovery, ACL rules, background tasks and exporters. See the
[runtime profiles](https://apcore.apstack.org/guides/runtime-profiles/) for host assembly.

## Documentation

For full documentation, including Quick Start guides and runtime profiles, visit:
**[https://apcore.apstack.org/getting-started/](https://apcore.apstack.org/getting-started/)**

## Requirements

- Python >= 3.11

## Installation and Runtime Profiles

Install the base package for the in-memory Core profile:

```bash
pip install apcore
```

Install `apcore-kit[app]` for a Python host that reads configuration and loads modules from disk.

```bash
pip install "apcore-kit[app]"
```

```python
from apcore_kit.app import create_app
from apcore_kit.config import Config
from apcore_kit.toolkit import create_discovery_registry

config = Config.load("apcore.yaml")
client = create_app(config=config, registry=create_discovery_registry(config=config))
```

The default approval gate rejects approval-required calls when no `ApprovalHandler` is configured and requires approval for `destructive` modules by default. See the [Runtime Profiles guide](https://apcore.apstack.org/guides/runtime-profiles/).

### Development

```bash
python -m pip install --group dev -e .
```

## More examples

### Simplified Client (Recommended)

The `APCore` client provides a unified entry point that manages everything for you:

```python
from apcore import APCore

client = APCore()

@client.module(id="math.add", description="Add two integers")
def add(a: int, b: int) -> int:
    return a + b

# Call the module
result = client.call("math.add", {"a": 10, "b": 5})
print(result)  # {'result': 15}
```

### Advanced: Define a module with a class

```python
from pydantic import BaseModel
from apcore import Context, APCore

client = APCore()

class GreetInput(BaseModel):
    name: str

class GreetOutput(BaseModel):
    message: str

class GreetModule:
    input_schema = GreetInput
    output_schema = GreetOutput
    description = "Greet a user"

    def execute(self, inputs: dict, context: Context) -> dict:
        return {"message": f"Hello, {inputs['name']}!"}

client.register("greet", GreetModule())
result = client.call("greet", {"name": "Alice"})
# {"message": "Hello, Alice!"}
```

### Alternative: Define schemas with plain dicts

If you prefer not to use Pydantic, pass raw JSON Schema dicts directly:

```python
from apcore import APCore

client = APCore()

class WeatherModule:
    input_schema = {"type": "object", "properties": {"city": {"type": "string"}}}
    output_schema = {"type": "object", "properties": {"temp": {"type": "number"}}}
    description = "Get current temperature"

    def execute(self, inputs: dict, context=None) -> dict:
        return {"temp": 22.5}

client.register("weather", WeatherModule())
result = client.call("weather", {"city": "Tokyo"})
# {"temp": 22.5}
```

> **Note:** Dict schemas are strictly validated against JSON Schema Draft 2020-12 at the module boundary with the same `SCHEMA_VALIDATION_ERROR` wire contract as Pydantic models. Use Pydantic models when you want typed Python model ergonomics.

## Examples

The `examples/` directory contains runnable demos:

---

### `simple_client` — APCore client with decorator-based modules

Initializes an `APCore` client, registers modules with `@client.module()`, and calls them directly.

```python
from apcore import APCore

client = APCore()

@client.module(id="math.add", description="Add two integers")
def add(a: int, b: int) -> int:
    return a + b

result = client.call("math.add", {"a": 10, "b": 5})
print(result)  # {'result': 15}

@client.module(id="greet")
def greet(name: str, greeting: str = "Hello") -> dict:
    return {"message": f"{greeting}, {name}!"}

result = client.call("greet", {"name": "Alice"})
print(result)  # {'message': 'Hello, Alice!'}
```

---

### `greet` — Duck-typed module with Pydantic schemas

Demonstrates the class-based module interface with Pydantic `BaseModel` for input/output schemas.

```python
from pydantic import BaseModel

class GreetInput(BaseModel):
    name: str

class GreetOutput(BaseModel):
    message: str

class GreetModule:
    input_schema = GreetInput
    output_schema = GreetOutput
    description = "Greet a user by name"

    def execute(self, inputs: dict, context) -> dict:
        name = inputs["name"]
        return {"message": f"Hello, {name}!"}
```

---

### `get_user` — Readonly module with `ModuleAnnotations`

Demonstrates behavioral annotations (`readonly`, `idempotent`) and simulated database lookup.

```python
from pydantic import BaseModel
from apcore.module import ModuleAnnotations

class GetUserInput(BaseModel):
    user_id: str

class GetUserOutput(BaseModel):
    id: str
    name: str
    email: str

class GetUserModule:
    input_schema = GetUserInput
    output_schema = GetUserOutput
    description = "Get user details by ID"
    annotations = ModuleAnnotations(readonly=True, idempotent=True)

    _users = {
        "user-1": {"id": "user-1", "name": "Alice", "email": "alice@example.com"},
        "user-2": {"id": "user-2", "name": "Bob", "email": "bob@example.com"},
    }

    def execute(self, inputs: dict, context) -> dict:
        user_id = inputs["user_id"]
        user = self._users.get(user_id)
        if user is None:
            return {"id": user_id, "name": "Unknown", "email": "unknown@example.com"}
        return dict(user)
```

---

### `send_email` — Destructive module with sensitive fields and host logging

Shows `x-sensitive` on schema fields (for log redaction), `ModuleAnnotations` with metadata, `ModuleExample` for AI-perceivable documentation, and host logging. Schema redaction follows local JSON pointers, anchors, and self references through object, array, and composition schemas, including positional prefixes, tuple items, and their tail schemas; recursive references are evaluated alongside the data without schema expansion or external retrieval.

```python
from pydantic import BaseModel, Field
from apcore.module import ModuleAnnotations, ModuleExample
import logging

class SendEmailInput(BaseModel):
    to: str
    subject: str
    body: str
    api_key: str = Field(..., json_schema_extra={"x-sensitive": True})

class SendEmailOutput(BaseModel):
    status: str
    message_id: str

class SendEmailModule:
    input_schema = SendEmailInput
    output_schema = SendEmailOutput
    description = "Send an email message"
    tags = ["email", "communication", "external"]
    version = "1.2.0"
    metadata = {"provider": "example-smtp", "max_retries": 3}
    annotations = ModuleAnnotations(destructive=True, idempotent=False, open_world=True)
    examples = [
        ModuleExample(
            title="Send a welcome email",
            inputs={"to": "user@example.com", "subject": "Welcome!", "body": "...", "api_key": "sk-xxx"},
            output={"status": "sent", "message_id": "msg-12345"},
            description="Sends a welcome email to a new user.",
        ),
    ]

    def execute(self, inputs: dict, context) -> dict:
        logger = logging.getLogger("send_email")
        logger.info("Sending email", extra={"trace_id": context.trace_id})
        message_id = f"msg-{hash(inputs['to']) % 100000:05d}"
        logger.info("Email sent successfully", extra={"message_id": message_id})
        return {"status": "sent", "message_id": message_id}
```

---

## Development

### Run tests

```bash
pytest
```

### Run tests with coverage

```bash
pytest --cov=src/apcore --cov-report=html
```

### Lint and format

```bash
ruff check --fix src/ tests/
ruff format src/ tests/
```

### Type check

```bash
mypy src/ tests/
```


## 📄 License

Apache-2.0

## 🔗 Links

- **Documentation**: [docs/apcore](https://github.com/apstack/apcore) - Complete documentation
- **Website**: [apstack.org](https://apstack.org)
- **GitHub**: [Python SDK source](https://github.com/apstack/apcore/tree/main/python)
- **PyPI**: [apcore](https://pypi.org/project/apcore/)
- **Issues**: [GitHub Issues](https://github.com/apstack/apcore/issues)
- **Discussions**: [GitHub Discussions](https://github.com/apstack/apcore/discussions)
