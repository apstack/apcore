import type { BoundModule } from 'apcore-js';
import type { FunctionTool, ResponseFunctionToolCall, ResponseInputItem } from 'openai/resources/responses/responses';
import { z } from 'zod/v4';

const lookupName = 'lookup_note';
const lookupArguments = z.strictObject({ noteId: z.string() });
type Note = z.infer<typeof lookupArguments>;

export function lookupTool(wireInputSchema: Record<string, unknown>): FunctionTool {
  return {
    type: 'function',
    name: lookupName,
    description: 'Look up a note',
    parameters: wireInputSchema,
    strict: false,
  };
}

export async function dispatchLookup(
  lookup: BoundModule<Note, Note>,
  call: ResponseFunctionToolCall,
): Promise<ResponseInputItem.FunctionCallOutput> {
  if (call.name !== lookupName) throw new Error(`Unknown tool: ${call.name}`);
  if (call.status !== undefined && call.status !== 'completed') {
    throw new Error(`Tool call is ${call.status}`);
  }
  const args = lookupArguments.parse(JSON.parse(call.arguments));
  const result = await lookup.invoke(args);
  return { type: 'function_call_output', call_id: call.call_id, output: JSON.stringify(result) };
}
