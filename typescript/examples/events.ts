/** Observe in-memory Registry state changes. Kit provides the host event bus. */
import assert from 'node:assert/strict';
import { Registry, type ObservationEvent } from 'apcore-js';

const registry = new Registry();
await registry.register('crm.read', {
  description: 'Read a CRM record',
  inputSchema: { type: 'object' },
  outputSchema: { type: 'object' },
  execute: () => ({ name: 'Acme Corp' }),
});

const observed: ObservationEvent[] = [];
const observer = (event: ObservationEvent): void => {
  observed.push(event);
};
registry.addObserver(observer);
const disabled = registry.disable('crm.read');
const enabled = registry.enable('crm.read');
assert(registry.removeObserver(observer));
registry.disable('crm.read');

assert.deepEqual(
  observed.map(({ eventType, moduleId, payload }) => [eventType, moduleId, payload.generation]),
  [
    ['registry.disabled', 'crm.read', disabled.generation],
    ['registry.enabled', 'crm.read', enabled.generation],
  ],
);
assert(enabled.generation > disabled.generation);
console.log('Observed disable and enable with their slot generations.');
