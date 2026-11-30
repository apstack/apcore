"""Expose the governed archive operation as a PydanticAI tool."""

from apcore import BoundModule
from app import ArchiveResult
from pydantic_ai import Tool


def archive_tool(archive: BoundModule[[str], ArchiveResult]) -> Tool[None]:
    async def archive_note(note_id: str) -> str:
        """Archive a note by its ID."""
        result = await archive.invoke_async(note_id)
        return result.model_dump_json()

    return Tool(archive_note)
