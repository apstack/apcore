"""Disable a module in one Core Registry without affecting another Registry."""

from apcore import APCore, APCoreOptions, AllowAllAuthorizer, ModuleDisabledError, NoopAuditSink


def create_client() -> APCore:
    client = APCore(options=APCoreOptions(authorizer=AllowAllAuthorizer(), audit_sink=NoopAuditSink()))

    @client.module(id="crm.read", description="Read a CRM record")
    def read_record() -> dict[str, str]:
        return {"name": "Acme Corp"}

    @client.module(id="crm.query", description="Count matching CRM records")
    def count_records() -> dict[str, int]:
        return {"matched": 3}

    return client


primary = create_client()
secondary = create_client()
try:
    assert primary.call("crm.read", {}) == {"name": "Acme Corp"}
    primary.registry.disable("crm.read")
    try:
        primary.call("crm.read", {})
    except ModuleDisabledError as error:
        assert error.code == "MODULE_DISABLED"
    else:
        raise AssertionError("The disabled module was dispatched")
    assert primary.call("crm.query", {}) == {"matched": 3}
    assert secondary.call("crm.read", {}) == {"name": "Acme Corp"}

    primary.registry.enable("crm.read")
    assert primary.call("crm.read", {}) == {"name": "Acme Corp"}
    print("Disabling crm.read only affected the selected Registry.")
finally:
    primary.close()
    secondary.close()
