import assert from 'node:assert/strict';
import { Client } from '@modelcontextprotocol/sdk/client/index.js';
import { InMemoryTransport } from '@modelcontextprotocol/sdk/inMemory.js';
import {
  APCore,
  CallbackAuthorizer,
  InMemoryAuditSink,
  InMemoryGovernedApprovalHandler,
  type ApprovalRequest,
} from 'apcore-js';
import { ExecutionRouter, MCPServerFactory } from 'apcore-kit/mcp';
import { z } from 'zod/v4';

const approved: unknown[] = [];
class Review extends InMemoryGovernedApprovalHandler {
  override async requestApproval(request: ApprovalRequest) {
    approved.push(request.arguments['noteId']);
    return super.requestApproval(request);
  }
}

const audit = new InMemoryAuditSink();
const core = new APCore({
  authorizer: new CallbackAuthorizer(({ phase, inputs }) => {
    if (phase === 'pre_execute') return { verdict: 'allow_conditional' };
    return { verdict: inputs?.['noteId'] === 'public' ? 'require_approval' : 'deny' };
  }),
  approvalHandler: new Review('approved'),
  auditSink: audit,
});
const { registry, executor } = core;
let calls = 0;
const lookup = await core.define({
  id: 'notes.lookup',
  description: 'Look up a note',
  readonly: true,
  input: z.object({ noteId: z.string().trim().min(1) }),
  output: z.object({ noteId: z.string() }),
  execute: ({ noteId }) => {
    calls++;
    return { noteId };
  },
});
const factory = new MCPServerFactory({ richDescription: false });
const server = factory.createServer();
const router = new ExecutionRouter({
  registry,
  call: executor.call.bind(executor),
  getCallableDescriptor: executor.getCallableDescriptor.bind(executor),
});
factory.registerHandlers(server, factory.buildTools(registry), router);
const [clientTransport, serverTransport] = InMemoryTransport.createLinkedPair();
const mcp = new Client({ name: 'typed-module-example', version: '1' });
try {
  assert.deepEqual(await lookup.invoke({ noteId: ' public ' }), { noteId: 'public' });
  await assert.rejects(lookup.invoke({ noteId: ' private ' }), { code: 'ACL_DENIED' });
  await assert.rejects(lookup.invoke({ noteId: ' ' }), { code: 'SCHEMA_VALIDATION_ERROR' });
  await server.connect(serverTransport);
  await mcp.connect(clientTransport);
  const listed = (await mcp.listTools()).tools.find(tool => tool.name === lookup.id);
  assert.deepEqual(listed?.inputSchema.required, ['noteId']);
  const good = await mcp.callTool({ name: lookup.id, arguments: { noteId: ' public ' } });
  assert.ok(!good.isError);
  assert.deepEqual(good.structuredContent, { noteId: 'public' });
  assert.ok((await mcp.callTool({ name: lookup.id, arguments: { noteId: ' private ' } })).isError);
  assert.ok((await mcp.callTool({ name: lookup.id, arguments: { noteId: ' ' } })).isError);
  assert.deepEqual(approved, ['public', 'public']);
  assert.equal(calls, 2);
  assert.equal(audit.records.filter(record => record.errorCode === 'ACL_DENIED').length, 2);
  assert.equal(audit.records.filter(record => record.phase === 'intent').length, 2);
} finally {
  await mcp.close();
  await server.close();
  await core.shutdown();
}
