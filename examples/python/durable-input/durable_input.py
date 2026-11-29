"""A host-owned, durable destination prompt with a transactional delivery effect."""

import json
import sqlite3
import time
from collections.abc import Callable, Iterator
from contextlib import closing, contextmanager
from pathlib import Path
from typing import Annotated, Any, Literal
from uuid import uuid4

from apcore import ACL, ACLRule, APCore, Context, ExecutionPolicy, Identity
from apcore.approval import ApprovalHandler
from apcore.errors import ModuleError
from pydantic import BaseModel, Field, StringConstraints

REQUEST = "delivery.request_destination"
ANSWER = "delivery.confirm_destination"
Destination = Literal["north", "south"]
JobId = Annotated[str, StringConstraints(pattern=r"^[a-zA-Z0-9_-]{1,80}$")]
RequestId = Annotated[str, StringConstraints(pattern=r"^[0-9a-f]{32}$")]
TTLSeconds = Annotated[int, Field(strict=True, ge=1, le=900)]


class InputRequest(BaseModel):
    request_id: RequestId
    expires_at: float
    choices: list[Destination]


class AnswerInput(BaseModel):
    request_id: RequestId
    destination: Destination


class Delivery(AnswerInput):
    job_id: JobId


def principal_key(identity: Identity | None) -> str:
    if identity is None or not identity.id or not identity.type or not identity.issuer or identity.on_behalf_of:
        raise PermissionError("An authenticated, non-delegated principal is required")
    return json.dumps((identity.issuer, identity.type, identity.id), separators=(",", ":"))


class DurableInput:
    def __init__(
        self,
        path: Path,
        *,
        approval_handler: ApprovalHandler | None = None,
        clock: Callable[[], float] = time.time,
    ) -> None:
        self._path = path
        self._clock = clock
        with self._transaction() as db:
            db.execute("""CREATE TABLE IF NOT EXISTS requests (
                request_id TEXT PRIMARY KEY, owner TEXT NOT NULL, job_id TEXT NOT NULL, expires_at REAL NOT NULL,
                UNIQUE (owner, job_id)
            )""")
            db.execute("""CREATE TABLE IF NOT EXISTS deliveries (
                request_id TEXT PRIMARY KEY REFERENCES requests(request_id),
                destination TEXT NOT NULL CHECK (destination IN ('north', 'south'))
            )""")

        self._core = APCore(policy=ExecutionPolicy(strict=True))
        self._core.executor.set_acl(
            ACL(
                [
                    ACLRule(
                        callers=["@external"],
                        targets=[REQUEST, ANSWER],
                        effect="allow",
                        conditions={"roles": ["dispatcher"]},
                    ),
                ],
                default_effect="deny",
            )
        )
        if approval_handler is not None:
            self._core.executor.set_approval_handler(approval_handler)

        @self._core.module(REQUEST, description="Request a delivery destination", annotations={"idempotent": True})
        def request_destination(job_id: JobId, ttl_seconds: TTLSeconds, context: Context) -> InputRequest:
            owner = principal_key(context.identity)
            with self._transaction() as db:
                db.execute(
                    """INSERT INTO requests (request_id, owner, job_id, expires_at) VALUES (?, ?, ?, ?)
                    ON CONFLICT (owner, job_id) DO NOTHING""",
                    (uuid4().hex, owner, job_id, self._clock() + ttl_seconds),
                )
                record = db.execute(
                    "SELECT request_id, expires_at FROM requests WHERE owner = ? AND job_id = ?",
                    (owner, job_id),
                ).fetchone()
                assert record is not None
                return InputRequest(request_id=record[0], expires_at=record[1], choices=["north", "south"])

        @self._core.module(ANSWER, description="Record an approved delivery destination", requires_approval=True)
        def confirm_destination(request_id: RequestId, destination: Destination, context: Context) -> Delivery:
            owner = principal_key(context.identity)
            with self._transaction() as db:
                job_id, recorded = self._load_request(db, request_id, owner)
                if recorded is None:
                    db.execute("INSERT INTO deliveries VALUES (?, ?)", (request_id, destination))
                elif recorded != destination:
                    raise ModuleError("INPUT_ANSWER_CONFLICT", "The request already has a different answer")
                return Delivery(request_id=request_id, job_id=job_id, destination=destination)

    @contextmanager
    def _transaction(self) -> Iterator[sqlite3.Connection]:
        with closing(sqlite3.connect(self._path, timeout=5)) as db, db:
            db.execute("PRAGMA foreign_keys = ON")
            db.execute("BEGIN IMMEDIATE")
            yield db

    def _load_request(self, db: sqlite3.Connection, request_id: str, owner: str) -> tuple[str, str | None]:
        row = db.execute(
            """SELECT r.job_id, r.expires_at, d.destination FROM requests r
            LEFT JOIN deliveries d ON d.request_id = r.request_id
            WHERE r.request_id = ? AND r.owner = ?""",
            (request_id, owner),
        ).fetchone()
        if row is None:
            raise PermissionError("The request is unavailable for this principal")
        job_id, expires_at, destination = row
        if destination is None and self._clock() >= expires_at:
            raise ModuleError("INPUT_REQUEST_EXPIRED", "The input request expired before an answer was recorded")
        return job_id, destination

    def request(self, principal: Identity | None, job_id: str, *, ttl_seconds: int = 60) -> dict[str, Any]:
        principal_key(principal)
        return self._core.call(REQUEST, {"job_id": job_id, "ttl_seconds": ttl_seconds}, Context.create(principal))

    def answer(self, principal: Identity | None, request_id: str, destination: str) -> dict[str, Any]:
        owner = principal_key(principal)
        answer = AnswerInput.model_validate({"request_id": request_id, "destination": destination})
        with closing(sqlite3.connect(self._path)) as db:
            self._load_request(db, answer.request_id, owner)
        return self._core.call(ANSWER, answer.model_dump(), Context.create(principal))

    def close(self) -> None:
        self._core.close()
