import assert from 'node:assert/strict';
import { Client } from '@modelcontextprotocol/sdk/client/index.js';
import { InMemoryTransport } from '@modelcontextprotocol/sdk/inMemory.js';
import { APCore, CallbackAuthorizer, InMemoryAuditSink } from 'apcore-js';
import { ExecutionRouter, MCPServerFactory } from 'apcore-kit/mcp';
import OpenAI from 'openai';
import type { ResponseFunctionToolCall } from 'openai/resources/responses/responses';
import { z } from 'zod/v4';
import { dispatchLookup, lookupTool } from './openai-tool.js';

const core = new APCore({
  authorizer: new CallbackAuthorizer(({ phase, inputs }) => {
    if (phase === 'pre_execute') return { verdict: 'allow_conditional' };
    return { verdict: inputs?.['noteId'] === 'public' ? 'allow' : 'deny' };
  }),
  auditSink: new InMemoryAuditSink(),
});
const { registry, executor } = core;
try {
  let invocations = 0;
  const lookup = await core.define({
    id: 'notes.lookup',
    description: 'Look up a note',
    readonly: true,
    input: z.object({ noteId: z.string().trim().min(1) }),
    output: z.object({ noteId: z.string() }),
    execute: ({ noteId }) => {
      invocations++;
      return { noteId };
    },
  });
  const definition = core.getCallableDefinition(lookup.id);
  assert.ok(definition);
  const tool = lookupTool(definition.inputSchema);
  assert.deepEqual(tool.parameters?.['required'], ['noteId']);
  const modelCall = {
    type: 'function_call',
    name: tool.name,
    id: 'fc_lookup',
    call_id: 'call_lookup',
    status: 'completed',
    arguments: JSON.stringify({ noteId: ' public ' }),
  } satisfies ResponseFunctionToolCall;
  const openai = new OpenAI({
    apiKey: 'offline-example',
    fetch: async (_url, init) => {
      const request = JSON.parse(String(init?.body));
      if (request.previous_response_id === undefined) {
        assert.deepEqual(request.tools, [tool]);
        return Response.json({ id: 'resp_lookup', output: [modelCall] });
      }
      assert.equal(request.previous_response_id, 'resp_lookup');
      assert.deepEqual(request.input, [{
        type: 'function_call_output',
        call_id: modelCall.call_id,
        output: JSON.stringify({ noteId: 'public' }),
      }]);
      return Response.json({ id: 'resp_done', output: [] });
    },
  });
  const response = await openai.responses.create({ model: 'offline-test', input: 'Find a note', tools: [tool] });
  const [call] = response.output;
  assert.ok(call?.type === 'function_call');
  const output = await dispatchLookup(lookup, call);
  const done = await openai.responses.create({ model: 'offline-test', previous_response_id: response.id, input: [output] });
  assert.equal(done.id, 'resp_done');
  await assert.rejects(dispatchLookup(lookup, { ...call, arguments: '{"noteId":" private "}' }), { code: 'ACL_DENIED' });
  await assert.rejects(dispatchLookup(lookup, { ...call, arguments: '{"noteId":" "}' }), { code: 'SCHEMA_VALIDATION_ERROR' });
  await assert.rejects(dispatchLookup(lookup, { ...call, name: 'unknown' }), /Unknown tool/);
  await assert.rejects(dispatchLookup(lookup, { ...call, status: 'incomplete' }), /incomplete/);
  assert.equal(invocations, 1);

  const factory = new MCPServerFactory({ richDescription: false });
  const server = factory.createServer();
  const router = new ExecutionRouter({
    registry,
    call: executor.call.bind(executor),
    getCallableDescriptor: executor.getCallableDescriptor.bind(executor),
  });
  factory.registerHandlers(server, factory.buildTools(registry), router);
  const [clientTransport, serverTransport] = InMemoryTransport.createLinkedPair();
  const mcp = new Client({ name: 'openai-node-example', version: '1' });
  try {
    await server.connect(serverTransport);
    await mcp.connect(clientTransport);
    const result = await mcp.callTool({ name: lookup.id, arguments: { noteId: ' public ' } });
    assert.ok(!result.isError);
    assert.deepEqual(result.structuredContent, { noteId: 'public' });
    assert.ok((await mcp.callTool({ name: lookup.id, arguments: { noteId: ' private ' } })).isError);
    assert.equal(invocations, 2);
  } finally {
    await mcp.close();
    await server.close();
  }
  console.log('OpenAI Responses and MCP passed the same lookup governance checks.');
} finally {
  await core.shutdown();
}
