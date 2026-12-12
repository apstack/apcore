"""Test approval providers that never issue resumable credentials."""

from collections.abc import Awaitable, Callable

from apcore.approval import (
    ApprovalBinding,
    ApprovalConsumeResult,
    ApprovalRequest,
    ApprovalResult,
    ApprovalVerification,
)


class RequestOnlyApproval:
    """Evaluate inline approvals and reject all attempts to resume."""

    def __init__(self, callback: Callable[[ApprovalRequest], Awaitable[ApprovalResult]]) -> None:
        self._callback = callback

    async def request_approval(self, request: ApprovalRequest) -> ApprovalResult:
        return await self._callback(request)

    async def verify_approval(self, credential: str, binding: ApprovalBinding, now_ms: int) -> ApprovalVerification:
        return ApprovalVerification(valid=False, status="rejected")

    async def consume_approval(self, credential: str, binding: ApprovalBinding, now_ms: int) -> ApprovalConsumeResult:
        return ApprovalConsumeResult(consumed=False, status="rejected")
