/** Run one JSON Lines case per public TypeScript module call. */
import { createInterface } from 'node:readline';
import { pathToFileURL } from 'node:url';
import { isDeepStrictEqual } from 'node:util';

const { APCore, AllowAllAuthorizer, InMemoryAuditSink } = await import(pathToFileURL(process.argv[2]));
// Result records cover validity. Annotation warnings are tested in the SDK.
console.warn = () => {};

async function exercise({ id, direction, schema, instance }) {
  const open = { type: 'object' };
  let executions = 0;
  const record = { id, direction, phase: 'register' };
  try {
    const client = new APCore({
      authorizer: new AllowAllAuthorizer(),
      auditSink: new InMemoryAuditSink(),
    });
    await client.register('suite.check', {
      description: 'Echo the module payload',
      inputSchema: direction === 'input' ? schema : open,
      outputSchema: direction === 'output' ? schema : open,
      execute: (value) => {
        executions++;
        return value;
      },
    });
    record.phase = 'call';
    const result = await client.call('suite.check', instance);
    record.status = isDeepStrictEqual(result, instance) ? 'accept' : 'mutated';
  } catch (error) {
    record.status = error.code ?? error.name;
    record.message = String(error.message).slice(0, 250);
    record.keywords = error.details?.errors?.map((item) => item.keyword) ?? [];
  }
  return { ...record, executions };
}

for await (const line of createInterface({ input: process.stdin })) {
  process.stdout.write(JSON.stringify(await exercise(JSON.parse(line))) + '\n');
}
