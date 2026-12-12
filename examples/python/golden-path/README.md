# Python Golden Path

Register an application function as an APCore module and invoke it through a typed Python handle and through MCP. The two governed executors use the same notebook, module definitions, ACL rules, and audit sink. Each uses an in-memory approval store. The MCP server binds to a temporary loopback port and uses a fixed example identity.

## Run the example

Use Python 3.11 or newer. From this directory, create a clean environment and install the Core and Kit wheel pair with Kit's `config` and `mcp` extras. For a release candidate, supply the two exact wheels.

```bash
python -m venv .venv
. .venv/bin/activate
python -m pip install "$APCORE_WHEEL" "apcore-kit[config,mcp] @ file://$APCORE_KIT_WHEEL"
python -m pip check
python verify.py
```

Set `APCORE_WHEEL` and `APCORE_KIT_WHEEL` to the absolute paths of the Core and Kit wheels. The verification runs in seconds once the dependencies are installed.

## Follow a call

1. `app.py` registers the notebook's archive operation with an input type inferred from the function signature and an output schema inferred from `ArchiveResult`. It marks the operation as destructive and configures `ExecutionPolicy(strict=True, gate_destructive=True)`.
2. `verify.py` checks a normal lookup, an ACL denial, and invalid input through both entry points. An archive request stays pending until the reviewer records a decision.
3. In Python, the pending error contains the public `audit_id`. The trusted review handler resolves that ID in the store and delivers the private resume credential directly to the caller. The caller passes it to `archive.with_approval_token(...)` and invokes the handle again with the same business argument. The handle returns an `ArchiveResult` model.
4. Through MCP, the verifier reads `approvalId` and `resumeToken` from the pending tool result's `_meta.apcore.approval`. It polls `__apcore_approval_check` with the public ID, resolves the request, and checks that the status changes to approved. It then retries the original tool arguments with the private token in request `_meta.approvalId`.
5. The verifier checks that each archive executes once and prints governance outcomes with trace ID, caller ID, and module ID. The pending, intent, and outcome records share the public approval ID. The approval credential stays private.

The in-memory stores are for this local example. A deployed application can use an authenticated review service and a persistent scoped approval store.

## Agent tools

Install `openai-agents` to use `archive_tool(archive)` from `agent_tool.py`.
Pass the returned tool to `Agent(..., tools=[...])`. The tool calls the same
governed handle as the direct example. The host's approval handler still decides
whether an archive may run. [OpenAI Agents SDK function tools](https://openai.github.io/openai-agents-python/tools/#function-tools)

Install `pydantic-ai-slim` to use `archive_tool(archive)` from
`pydantic_ai_tool.py` in a PydanticAI agent's `tools` list. The SDK derives the
tool's argument schema from the Python signature. [PydanticAI function tools](https://pydantic.dev/docs/ai/tools-toolsets/tools/)

Install `anthropic` to pass `anthropic_tool.archive_tool` in the Messages
API's `tools` list. For a returned `tool_use` block, call
`dispatch_archive(archive, block)` and send the returned `tool_result` in a
user message after the assistant's tool-use message. The result carries the
original tool-use ID. [Anthropic client tool use](https://platform.claude.com/docs/en/agents-and-tools/tool-use/define-tools)

Run the PydanticAI and Anthropic examples using a local model substitute and
mocked Messages API, respectively. No provider account or credentials are required.

```bash
python -m pip install pydantic-ai-slim==2.77.0 anthropic==2.14.0
python verify_agent_tools.py
```

The verifier checks that both tool handlers wait for Core approval. The host
resolves approval in the store, keeps the resume token private, and passes a
scoped handle to the bridge so the tool can complete the approved operation.
