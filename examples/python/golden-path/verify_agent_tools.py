"""Exercise the PydanticAI and Anthropic bridges without a model service."""

import asyncio
import json
from collections.abc import Awaitable, Callable

import httpx2
from anthropic import AsyncAnthropic
from anthropic.types import MessageParam, TextBlockParam, ToolUseBlock, ToolUseBlockParam
from apcore import BoundModule
from apcore.errors import ApprovalPendingError
from apcore_mcp import InMemoryApprovalStore, StorageBackedApprovalHandler
from app import ArchiveResult, Notebook, build_app
from pydantic_ai import Agent, ModelMessage, ModelResponse, TextPart, ToolCallPart, ToolReturnPart
from pydantic_ai.models.function import AgentInfo, FunctionModel

import anthropic_tool
import pydantic_ai_tool


async def call_pydantic_ai(archive: BoundModule[[str], ArchiveResult], note_id: str) -> None:
    def model(messages: list[ModelMessage], info: AgentInfo) -> ModelResponse:
        (tool,) = info.function_tools
        assert tool.parameters_json_schema["required"] == ["note_id"]
        for part in messages[-1].parts:
            if isinstance(part, ToolReturnPart):
                assert part.tool_call_id == "ai-archive"
                assert json.loads(part.content) == {"archived": note_id}
                return ModelResponse(parts=[TextPart("Archived")])
        return ModelResponse(parts=[ToolCallPart(tool.name, {"note_id": note_id}, tool_call_id="ai-archive")])

    agent = Agent(FunctionModel(model), tools=[pydantic_ai_tool.archive_tool(archive)])
    assert (await agent.run("Archive the note.")).output == "Archived"


async def call_anthropic(archive: BoundModule[[str], ArchiveResult], note_id: str) -> None:
    tool = anthropic_tool.archive_tool
    assert tool["input_schema"]["required"] == ["note_id"]
    tool_use: ToolUseBlockParam = {
        "type": "tool_use", "id": "toolu_archive", "name": tool["name"], "input": {"note_id": note_id}
    }

    def messages_api(request: httpx2.Request) -> httpx2.Response:
        body = json.loads(request.content)
        assert body["tools"] == [tool]
        content: list[ToolUseBlockParam | TextBlockParam]
        if len(body["messages"]) == 1:
            content = [tool_use]
            stop_reason = "tool_use"
        else:
            assert body["messages"][1] == {"role": "assistant", "content": [tool_use]}
            (result,) = body["messages"][2]["content"]
            assert result["type"] == "tool_result" and result["tool_use_id"] == tool_use["id"]
            assert json.loads(result["content"]) == {"archived": note_id}
            content = [{"type": "text", "text": "Archived"}]
            stop_reason = "end_turn"
        return httpx2.Response(
            200,
            json={
                "id": "msg_archive",
                "type": "message",
                "role": "assistant",
                "model": "offline-test",
                "content": content,
                "stop_reason": stop_reason,
                "stop_sequence": None,
                "usage": {"input_tokens": 1, "output_tokens": 1},
            },
        )

    transport = httpx2.MockTransport(messages_api)
    async with AsyncAnthropic(
        api_key="offline-example", http_client=httpx2.AsyncClient(transport=transport)
    ) as anthropic:
        messages: list[MessageParam] = [{"role": "user", "content": "Archive the note."}]
        response = await anthropic.messages.create(model="offline-test", max_tokens=100, tools=[tool], messages=messages)
        (call,) = response.content
        assert isinstance(call, ToolUseBlock)
        result = await anthropic_tool.dispatch_archive(archive, call)
        echoed_call: ToolUseBlockParam = {"type": call.type, "id": call.id, "name": call.name, "input": call.input}
        messages.extend([
            {"role": "assistant", "content": [echoed_call]},
            {"role": "user", "content": [result]},
        ])
        done = await anthropic.messages.create(model="offline-test", max_tokens=100, tools=[tool], messages=messages)
        assert done.stop_reason == "end_turn"


async def verify_approval(
    dispatch: Callable[[BoundModule[[str], ArchiveResult], str], Awaitable[None]], note_id: str
) -> None:
    notebook = Notebook()
    client, archive = build_app(notebook, [])
    reviews = InMemoryApprovalStore()
    client.executor.set_approval_handler(StorageBackedApprovalHandler(reviews))
    try:
        try:
            await dispatch(archive, note_id)
        except ApprovalPendingError as pending:
            approval_id = pending.result.audit_id
            resume_token = pending.approval_id
            assert approval_id and resume_token and approval_id != resume_token
        else:
            raise AssertionError("Expected approval to be pending")
        assert notebook.archived == []
        assert await reviews.resolve(approval_id, approved=True)
        await dispatch(archive.with_approval_token(resume_token), note_id)
        assert notebook.archived == [note_id]
    finally:
        await client.shutdown()


async def main() -> None:
    await verify_approval(call_pydantic_ai, "from-pydantic-ai")
    await verify_approval(call_anthropic, "from-anthropic")
    print("PydanticAI and Anthropic both passed the approval checks.")


if __name__ == "__main__":
    asyncio.run(main())
