"""Exercise one application through direct calls and a real MCP session."""

import asyncio
import json
from collections.abc import AsyncIterator
from contextlib import AsyncExitStack, asynccontextmanager
from socket import socket

import httpx
import uvicorn
from apcore import APCore, BoundModule
from apcore.audit import InMemoryAuditSink
from apcore.errors import ACLDeniedError, ApprovalPendingError, SchemaValidationError
from apcore_kit.mcp import APCoreMCP, InMemoryApprovalStore
from mcp import ClientSession
from mcp.client.streamable_http import streamable_http_client
from mcp.types import CallToolResult, TextContent

from app import (
    ARCHIVE,
    LOCAL_AUTHORIZATION,
    LOOKUP,
    RESTRICTED,
    ArchiveResult,
    DirectReview,
    Notebook,
    build_app,
    build_mcp,
)


async def verify_direct(
    client: APCore,
    archive: BoundModule[[str], ArchiveResult],
    notebook: Notebook,
    review: DirectReview,
) -> tuple[str, str]:
    assert await client.call_async(LOOKUP, {"note_id": "from-code"}) == {"archived": False}

    try:
        await client.call_async(RESTRICTED, {})
    except ACLDeniedError:
        pass
    else:
        raise AssertionError("Expected an ACL denial")

    try:
        await client.call_async(LOOKUP, {"note_id": ["invalid"]})
    except SchemaValidationError:
        pass
    else:
        raise AssertionError("Expected input validation to fail")

    try:
        await archive.invoke_async("from-code")
    except ApprovalPendingError as pending:
        approval_id = pending.result.audit_id
        assert approval_id and pending.approval_id is None
    else:
        raise AssertionError("Expected approval to be pending")
    assert notebook.archived == []
    resume_token = await review.approve(approval_id)
    assert approval_id != resume_token
    resumed = await archive.with_approval_token(resume_token).invoke_async("from-code")
    assert isinstance(resumed, ArchiveResult) and resumed.archived == "from-code"
    assert notebook.archived == ["from-code"]
    return approval_id, resume_token


@asynccontextmanager
async def local_session(mcp: APCoreMCP) -> AsyncIterator[ClientSession]:
    async with mcp.async_serve() as application:
        with socket() as listener:
            listener.bind(("127.0.0.1", 0))
            port = listener.getsockname()[1]
            config = uvicorn.Config(application, lifespan="off", log_level="warning")
            server = uvicorn.Server(config)
            task = asyncio.create_task(server.serve(sockets=[listener]))
            try:
                async with asyncio.timeout(10):
                    while not server.started:
                        if task.done():
                            task.result()
                            raise RuntimeError("The MCP server stopped before startup")
                        await asyncio.sleep(0.01)
                url = f"http://127.0.0.1:{port}/mcp/"
                async with (
                    httpx.AsyncClient(headers={"Authorization": LOCAL_AUTHORIZATION}) as http_client,
                    streamable_http_client(
                        url, http_client=http_client, terminate_on_close=False
                    ) as (read, write),
                    ClientSession(read, write) as session,
                ):
                    await session.initialize()
                    yield session
            finally:
                server.should_exit = True
                await task


def tool_text(result: CallToolResult) -> str:
    (content,) = result.content
    assert isinstance(content, TextContent)
    return content.text


async def verify_mcp(
    mcp: APCoreMCP, notebook: Notebook, reviews: InMemoryApprovalStore
) -> tuple[str, str]:
    async with local_session(mcp) as session:
        tools = {tool.name: tool for tool in (await session.list_tools()).tools}
        assert tools[ARCHIVE].input_schema["properties"]["note_id"]["type"] == "string"
        assert "__apcore_approval_check" in tools
        lookup = await session.call_tool(LOOKUP, {"note_id": "from-code"})
        assert not lookup.is_error and json.loads(tool_text(lookup)) == {"archived": True}
        denied = await session.call_tool(RESTRICTED, {})
        assert denied.is_error and "Access denied" in tool_text(denied)
        invalid = await session.call_tool(LOOKUP, {"note_id": ["invalid"]})
        assert invalid.is_error and "validation" in tool_text(invalid).lower()

        arguments = {"note_id": "from-mcp"}
        pending = await session.call_tool(ARCHIVE, arguments)
        assert pending.is_error and "Approval pending" in tool_text(pending)
        assert notebook.archived == ["from-code"]
        assert pending.meta is not None
        approval = pending.meta["apcore"]["approval"]
        approval_id, resume_token = approval["approvalId"], approval["resumeToken"]
        assert approval_id != resume_token
        assert resume_token not in tool_text(pending)

        poll_arguments = {"approval_id": approval_id}
        status = await session.call_tool("__apcore_approval_check", poll_arguments)
        assert not status.is_error
        assert json.loads(tool_text(status)) == {**poll_arguments, "status": "pending"}
        assert await reviews.resolve(approval_id, approved=True)
        status = await session.call_tool("__apcore_approval_check", poll_arguments)
        assert not status.is_error
        assert json.loads(tool_text(status)) == {**poll_arguments, "status": "approved"}

        approved = await session.call_tool(ARCHIVE, arguments, meta={"approvalId": resume_token})
        assert not approved.is_error, tool_text(approved)
        assert json.loads(tool_text(approved)) == {"archived": "from-mcp"}
        assert notebook.archived == ["from-code", "from-mcp"]
        return approval_id, resume_token


async def main() -> None:
    notebook = Notebook()
    audit = InMemoryAuditSink()
    async with AsyncExitStack() as cleanup:
        direct_review = DirectReview()
        direct, archive = build_app(notebook, audit, direct_review)
        cleanup.push_async_callback(direct.shutdown)
        direct_id, direct_token = await verify_direct(direct, archive, notebook, direct_review)

        mcp_client, _ = build_app(notebook, audit)
        cleanup.push_async_callback(mcp_client.shutdown)
        mcp_reviews = InMemoryApprovalStore()
        mcp_id, mcp_token = await verify_mcp(build_mcp(mcp_client, audit, mcp_reviews), notebook, mcp_reviews)

    records = audit.records
    assert sum(record.error_code == "ACL_DENIED" and record.module_id == RESTRICTED for record in records) == 2
    archive_records = [record for record in records if record.module_id == ARCHIVE]
    for phase, outcome, error_code in (
        ("outcome", "error", "APPROVAL_PENDING"),
        ("intent", None, None),
        ("outcome", "ok", None),
    ):
        assert {
            record.approval_correlation_id
            for record in archive_records
            if record.phase == phase
            and (outcome is None or record.outcome == outcome)
            and record.error_code == error_code
        } == {direct_id, mcp_id}
    assert all(record.trace_id for record in records)
    assert all(token not in repr(records) for token in (direct_token, mcp_token))
    for record in records:
        print(record.trace_id, record.caller_id, record.module_id, record.auth_verdict, record.outcome)
    print("Direct calls and MCP both passed the governance checks.")


if __name__ == "__main__":
    asyncio.run(main())
