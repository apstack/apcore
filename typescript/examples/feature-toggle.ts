/** Disable a module in one Core Registry without affecting another Registry. */
import assert from 'node:assert/strict';
import { APCore, AllowAllAuthorizer, InMemoryAuditSink } from 'apcore-js';

async function createClient(): Promise<APCore> {
  const client = new APCore({ authorizer: new AllowAllAuthorizer(), auditSink: new InMemoryAuditSink() });
  await client.register('crm.read', {
    description: 'Read a CRM record',
    inputSchema: { type: 'object' },
    outputSchema: { type: 'object' },
    execute: () => ({ name: 'Acme Corp' }),
  });
  await client.register('crm.query', {
    description: 'Count matching CRM records',
    inputSchema: { type: 'object' },
    outputSchema: { type: 'object' },
    execute: () => ({ matched: 3 }),
  });
  return client;
}

const primary = await createClient();
const secondary = await createClient();
try {
  assert.deepEqual(await primary.call('crm.read', {}), { name: 'Acme Corp' });
  primary.registry.disable('crm.read');
  await assert.rejects(primary.call('crm.read', {}), { code: 'MODULE_DISABLED' });
  assert.deepEqual(await primary.call('crm.query', {}), { matched: 3 });
  assert.deepEqual(await secondary.call('crm.read', {}), { name: 'Acme Corp' });

  primary.registry.enable('crm.read');
  assert.deepEqual(await primary.call('crm.read', {}), { name: 'Acme Corp' });
  console.log('Disabling crm.read only affected the selected Registry.');
} finally {
  await primary.shutdown();
  await secondary.shutdown();
}
