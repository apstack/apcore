import { ACL, AutoApproveHandler, Executor, FunctionModule, Registry } from 'apcore-js';
import { Type } from '@sinclair/typebox';

export default {
  async fetch(request) {
    const { pathname } = new URL(request.url);
    const moduleId = 'demo.double';
    const registry = new Registry();
    registry.register(moduleId, new FunctionModule({
      moduleId,
      description: 'Double the input',
      inputSchema: Type.Object({ value: Type.Number() }),
      outputSchema: Type.Object({ result: Type.Number() }),
      execute: async (input) => ({ result: input.value * 2 }),
    }));
    const rules = pathname === '/denied' ? [] : [{ callers: ['@external'], targets: [moduleId], effect: 'allow' }];
    const acl = new ACL(rules, 'deny');
    const executor = Executor.fromRegistry(registry, null, acl, null, new AutoApproveHandler());
    try {
      return Response.json(await executor.call(moduleId, { value: pathname === '/invalid' ? 'wrong' : 21 }));
    } catch (error) {
      return Response.json({ code: error.code }, { status: 400 });
    }
  },
};
