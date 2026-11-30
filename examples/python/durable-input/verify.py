"""Verify durable requests using fresh processes and a temporary SQLite file."""

import json
import sqlite3
import subprocess
import sys
from collections.abc import Callable
from concurrent.futures import ThreadPoolExecutor
from contextlib import closing
from pathlib import Path
from tempfile import TemporaryDirectory
from typing import Any

from apcore import Identity
from apcore.approval import ApprovalRequest, ApprovalResult, CallbackApprovalHandler
from apcore.errors import ModuleError

from durable_input import DurableInput


def worker(db: str, actor: str, verdict: str, now: str, operation: str, *args: str) -> None:
    # In an application, the verified authentication result supplies these claims.
    current_time = float(now)
    principal = (
        None
        if actor == "anonymous"
        else Identity(
            id="bob" if actor == "bob" else "alice",
            issuer="other.example" if actor == "other-issuer" else "auth.example",
            roles=() if actor == "revoked" else ("dispatcher",),
        )
    )

    async def review(request: ApprovalRequest) -> ApprovalResult:
        nonlocal current_time
        assert request.context.identity == principal
        assert request.arguments["destination"] in {"north", "south"}
        if verdict == "approve-late":
            current_time += 1
        return ApprovalResult(status="approved" if verdict in {"approve", "approve-late"} else "rejected")

    handler = None if verdict == "missing" else CallbackApprovalHandler(review)
    host = DurableInput(Path(db), approval_handler=handler, clock=lambda: current_time)
    try:
        result = (
            host.request(principal, args[0], ttl_seconds=int(args[1]))
            if operation == "request"
            else (host.answer(principal, args[0], args[1]))
        )
    except (ModuleError, PermissionError, ValueError) as error:
        code = error.code if isinstance(error, ModuleError) else type(error).__name__
        print(json.dumps({"error": code}))
    else:
        print(json.dumps(result))
    finally:
        host.close()


def verify_rollback(db: Path, run: Callable[..., dict[str, Any]], effects: Callable[[], list[tuple[str, str]]]) -> None:
    baseline = effects()
    rollback = run("alice", "missing", 102, "request", "job-rollback", "10")["request_id"]
    with closing(sqlite3.connect(db)) as connection, connection:
        connection.execute("""CREATE TRIGGER fail_insert AFTER INSERT ON deliveries
                            BEGIN SELECT RAISE(ABORT, 'forced rollback'); END""")
    assert run("alice", "approve", 103, "answer", rollback, "north") == {"error": "MODULE_EXECUTE_ERROR"}
    assert effects() == baseline
    with closing(sqlite3.connect(db)) as connection, connection:
        connection.execute("DROP TRIGGER fail_insert")
    assert run("alice", "approve", 104, "answer", rollback, "north")["destination"] == "north"
    assert effects() == sorted([*baseline, (rollback, "north")])


def check(db: Path) -> None:
    def run(actor: str, verdict: str, now: int, operation: str, *args: str) -> dict[str, Any]:
        result = subprocess.run(
            [sys.executable, __file__, str(db), actor, verdict, str(now), operation, *args],
            capture_output=True,
            text=True,
            check=True,
            timeout=20,
        )
        return json.loads(result.stdout)

    def effects() -> list[tuple[str, str]]:
        with closing(sqlite3.connect(db)) as connection:
            return connection.execute("SELECT request_id, destination FROM deliveries ORDER BY request_id").fetchall()

    assert run("anonymous", "approve", 100, "request", "job-1", "10") == {"error": "PermissionError"}
    assert run("revoked", "approve", 100, "request", "job-1", "10") == {"error": "ACL_DENIED"}
    opened = run("alice", "missing", 100, "request", "job-1", "10")
    request_id = opened["request_id"]
    assert opened == {"request_id": request_id, "expires_at": 110, "choices": ["north", "south"]}
    assert run("alice", "missing", 101, "request", "job-1", "90") == opened
    assert not effects()

    for actor in ("bob", "other-issuer"):
        assert run(actor, "approve", 101, "answer", request_id, "north") == {"error": "PermissionError"}
    assert run("alice", "approve", 101, "answer", request_id, "invalid") == {"error": "ValidationError"}
    assert run("alice", "missing", 101, "answer", request_id, "north") == {"error": "APPROVAL_DENIED"}
    assert run("alice", "deny", 101, "answer", request_id, "north") == {"error": "APPROVAL_DENIED"}
    assert run("revoked", "approve", 101, "answer", request_id, "north") == {"error": "ACL_DENIED"}
    assert not effects()

    timed = run("alice", "missing", 100, "request", "job-expiring", "1")["request_id"]
    assert run("alice", "approve", 101, "answer", timed, "north") == {"error": "INPUT_REQUEST_EXPIRED"}
    assert run("alice", "approve-late", 100, "answer", timed, "north") == {"error": "INPUT_REQUEST_EXPIRED"}
    assert not effects()

    with ThreadPoolExecutor(max_workers=2) as pool:
        replies = [pool.submit(run, "alice", "approve", 102, "answer", request_id, "north") for _ in range(2)]
        completed = {"request_id": request_id, "job_id": "job-1", "destination": "north"}
        assert [reply.result() for reply in replies] == [completed, completed]
    assert effects() == [(request_id, "north")]
    assert run("alice", "approve", 200, "answer", request_id, "north") == {"error": "INPUT_REQUEST_EXPIRED"}
    assert run("alice", "approve", 102, "answer", request_id, "south") == {"error": "INPUT_ANSWER_CONFLICT"}
    assert run("revoked", "approve", 103, "answer", request_id, "north") == {"error": "ACL_DENIED"}
    assert run("alice", "deny", 103, "answer", request_id, "north") == {"error": "APPROVAL_DENIED"}

    contest = run("alice", "missing", 102, "request", "job-contest", "10")["request_id"]
    with ThreadPoolExecutor(max_workers=2) as pool:
        replies = [pool.submit(run, "alice", "approve", 103, "answer", contest, side) for side in ("north", "south")]
        outcomes = [reply.result() for reply in replies]
    (winner,) = (outcome for outcome in outcomes if "destination" in outcome)
    (loser,) = (outcome for outcome in outcomes if "error" in outcome)
    assert loser == {"error": "INPUT_ANSWER_CONFLICT"}
    assert len(effects()) == 2 and (contest, winner["destination"]) in effects()

    verify_rollback(db, run, effects)


if __name__ == "__main__":
    if len(sys.argv) > 1:
        worker(*sys.argv[1:])
    else:
        with TemporaryDirectory() as directory:
            check(Path(directory) / "requests.sqlite")
        print("Durable input passed restart, ACL, approval, expiry, concurrency, and transactional retry checks.")
