from typing import Any

import pytest

from apcore.authorizer import AuthorizationRequest, StaticAllowlistAuthorizer
from apcore.context import Context
from apcore.module import ModuleAnnotations
from apcore.registry.types import ModuleDescriptor

from .canonical_fixtures import case_ids, load_fixture

FIXTURE = "static_allowlist_authorizer.json"


@pytest.mark.asyncio
@pytest.mark.parametrize("case", load_fixture(FIXTURE)["test_cases"], ids=case_ids(FIXTURE))
async def test_static_allowlist_authorizer(case: dict[str, Any]) -> None:
    pairs = load_fixture(FIXTURE)["allowed_pairs"]
    authorizer = StaticAllowlistAuthorizer((caller_id, target_id) for caller_id, target_id in pairs)
    caller_id, target_id = case["caller_id"], case["target_id"]
    context = Context.create()
    context.caller_id = caller_id
    descriptor = ModuleDescriptor(
        module_id=target_id,
        name=None,
        description="Reports",
        documentation=None,
        input_schema={},
        output_schema={},
    )
    request = AuthorizationRequest(
        module_id=target_id,
        module_version=descriptor.version,
        annotations=ModuleAnnotations(),
        context=context,
        phase="pre_execute",
        caller_id=caller_id,
    )

    decision = await authorizer.authorize(request)
    assert decision.verdict == case["expected"]["verdict"]
    assert authorizer.check_visibility(target_id, descriptor, context).visible is case["expected"]["visible"]
