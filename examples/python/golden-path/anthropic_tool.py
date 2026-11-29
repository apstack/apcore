"""Translate Anthropic Messages tool blocks into governed archive calls."""

from anthropic.types import ToolParam, ToolResultBlockParam, ToolUseBlock
from apcore import BoundModule
from app import ArchiveResult
from pydantic import BaseModel, ConfigDict


class ArchiveArguments(BaseModel):
    model_config = ConfigDict(extra="forbid", strict=True)

    note_id: str


archive_tool: ToolParam = {
    "name": "archive_note",
    "description": "Archive a note by its ID.",
    "input_schema": ArchiveArguments.model_json_schema(),
}


async def dispatch_archive(
    archive: BoundModule[[str], ArchiveResult], call: ToolUseBlock
) -> ToolResultBlockParam:
    if call.name != archive_tool["name"]:
        raise ValueError(f"Unknown tool: {call.name}")
    args = ArchiveArguments.model_validate(call.input)
    result = await archive.invoke_async(args.note_id)
    return {"type": "tool_result", "tool_use_id": call.id, "content": result.model_dump_json()}
