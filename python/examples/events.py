"""Observe in-memory Registry state changes. Kit provides the host event bus."""

from apcore import APCore, ObservationEvent

client = APCore()


@client.module(id="crm.read", description="Read a CRM record")
def read_record() -> dict[str, str]:
    return {"name": "Acme Corp"}


registry = client.registry
observed: list[ObservationEvent] = []
observer = observed.append
registry.add_observer(observer)
disabled = registry.disable("crm.read")
enabled = registry.enable("crm.read")
assert registry.remove_observer(observer)
registry.disable("crm.read")

assert [(event.event_type, event.module_id, event.payload["generation"]) for event in observed] == [
    ("registry.disabled", "crm.read", disabled.generation),
    ("registry.enabled", "crm.read", enabled.generation),
]
assert enabled.generation > disabled.generation
client.close()
print("Observed disable and enable with their slot generations.")
