"""Register an existing application capability for code and MCP callers."""

from dataclasses import dataclass, field

from apcore import APCore, APCoreOptions, BoundModule, ExecutionPolicy, Identity
from apcore.approval import ApprovalHandler, ApprovalRequest, ApprovalResult
from apcore.audit import AuditSink
from apcore_kit.config import ACL, ACLAuthorizer, ACLRule
from apcore_kit.mcp import (
    APCoreMCP,
    InMemoryApprovalStore,
    RegistryGovernance,
    StorageBackedApprovalHandler,
)
from pydantic import BaseModel

ARCHIVE = "notes.archive"
LOOKUP = "notes.lookup"
RESTRICTED = "notes.restricted"
LOCAL_AUTHORIZATION = "Bearer local-notebook-example"


class ArchiveResult(BaseModel):
    archived: str


@dataclass
class Notebook:
    archived: list[str] = field(default_factory=list)

    def archive(self, note_id: str) -> ArchiveResult:
        self.archived.append(note_id)
        return ArchiveResult(archived=note_id)


class DirectReview(StorageBackedApprovalHandler):
    """Deliver the resume credential privately to the local Python host."""

    def __init__(self) -> None:
        self.reviews = InMemoryApprovalStore()
        self._credentials: dict[str, str] = {}
        super().__init__(self.reviews)

    async def request_approval(self, request: ApprovalRequest) -> ApprovalResult:
        result = await super().request_approval(request)
        if result.status == "pending" and result.audit_id and result.approval_id:
            self._credentials[result.audit_id] = result.approval_id
        return result

    async def approve(self, correlation_id: str) -> str:
        if not await self.reviews.resolve(correlation_id, approved=True):
            raise RuntimeError("The pending review could not be approved")
        return self._credentials.pop(correlation_id)


def notebook_authorizer() -> ACLAuthorizer:
    return ACLAuthorizer(ACL(
        [ACLRule(callers=["@external"], targets=[ARCHIVE, LOOKUP], effect="allow")],
        default_effect="deny",
    ))


def build_app(
    notebook: Notebook, audit: AuditSink, approval_handler: ApprovalHandler | None = None
) -> tuple[APCore, BoundModule[[str], ArchiveResult]]:
    client = APCore(
        options=APCoreOptions(
            authorizer=notebook_authorizer(),
            approval_handler=approval_handler,
            audit_sink=audit,
            policy=ExecutionPolicy(strict=True, gate_destructive=True),
        )
    )

    @client.module(ARCHIVE, description="Archive a note", destructive=True, requires_approval=True)
    def archive(note_id: str) -> ArchiveResult:
        return notebook.archive(note_id)

    @client.module(LOOKUP, description="Look up a note", annotations={"readonly": True})
    def lookup(note_id: str) -> dict[str, bool]:
        return {"archived": note_id in notebook.archived}

    @client.module(RESTRICTED, description="Access a restricted note")
    def restricted() -> dict[str, bool]:
        raise AssertionError("The ACL must prevent this function from running")

    return client, archive


def build_mcp(client: APCore, audit: AuditSink, reviews: InMemoryApprovalStore) -> APCoreMCP:
    class LocalAuthenticator:
        def authenticate(self, headers: dict[str, str]) -> Identity | None:
            if headers.get("authorization") == LOCAL_AUTHORIZATION:
                return Identity("notebook-reviewer", "user", issuer="golden-path")
            return None

    return APCoreMCP(
        client.registry,
        governance=RegistryGovernance(authorizer=notebook_authorizer(), audit_sink=audit),
        approval_store=reviews,
        authenticator=LocalAuthenticator(),
        async_tasks=False,
    )
