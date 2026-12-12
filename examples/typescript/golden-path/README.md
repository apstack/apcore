# TypeScript Golden Path

`verify.ts` registers a typed module with `APCore.define`, then calls it
through its typed handle and through an MCP client connected in-process.
The same governed executor normalizes the arguments, denies private lookups,
and requires approval for public lookups. The example's in-memory approval
handler records the arguments and immediately returns approval. The audit
sink records the denied and admitted calls through both entry points.

Run this example in an ES module project with compatible `apcore-js` and
`apcore-kit` packages, the Kit MCP peers, `zod`, TypeScript,
`@types/node`, and `@types/jsonwebtoken`. The MCP example imports
`apcore-kit/mcp` and exercises the SDK's in-memory transport.

```sh
npx tsc --strict --module NodeNext --target ES2022 --outDir dist verify.ts
node dist/verify.js
```

The optional `agent-tool.ts` example requires the `ai` package and
`@types/json-schema` for strict TypeScript builds. Pass it the
same handle and the input schema from `core.getCallableDefinition(lookup.id)`.
Use the returned tool in the `tools` option of your AI SDK call. It invokes the
same executor as the MCP route. [AI SDK tool reference](https://ai-sdk.dev/docs/reference/ai-sdk-core/tool)

## OpenAI Node SDK

`openai-tool.ts` adapts the typed handle to an OpenAI Responses API function
tool. Pass `lookupTool(definition.inputSchema)` in `responses.create({ tools })`
using the schema returned by `core.getCallableDefinition(lookup.id)`. For a
completed `function_call`, run `dispatchLookup(lookup, call)` and send the
returned `function_call_output` in the next request's `input` along with the
original response ID as `previous_response_id`. The bridge matches the result
to the original `call_id`. The tool declaration uses the Core JSON Schema in
non-strict mode. The bridge parses the generated arguments and Core validates
and applies policy to the call. [OpenAI Node SDK tool calling](https://github.com/openai/openai-node/blob/main/docs/tools.md)

With the dependencies above and Node.js 22 or newer, run both the SDK round
trip over mocked HTTP and the same governed lookup through in-memory MCP.
The example needs no provider credentials.

```sh
npm install openai@7.65.0
npx tsc --strict --module NodeNext --target ES2022 --outDir dist verify-openai.ts
node dist/verify-openai.js
```
