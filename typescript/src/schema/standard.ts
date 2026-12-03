import type { TSchema } from '@sinclair/typebox';
import { awaitExecution } from '../cancel.js';
import type { Context } from '../context.js';
import type { ErrorOptions } from '../errors.js';
import { InvalidInputError, ModuleTimeoutError, SchemaValidationError } from '../errors.js';
import { snapshotJsonObject } from '../policy-evaluation.js';
import type { PipelineContext } from '../pipeline.js';
import { jsonSchemaToTypeBox, sourceSchemaFor } from './loader-pure.js';

type Awaitable<T> = T | Promise<T>;
type Direction = 'input' | 'output';

export interface StandardSchemaIssue {
  readonly message: string;
  readonly path?: readonly (PropertyKey | { readonly key: PropertyKey })[];
}

type StandardResult<Output> =
  | { readonly value: Output; readonly issues?: undefined }
  | { readonly issues: readonly StandardSchemaIssue[] };

/** The structural Standard Schema v1 contract with optional Standard JSON Schema support. */
export interface StandardSchemaV1<Input = unknown, Output = Input> {
  readonly '~standard': {
    readonly version: 1;
    readonly vendor: string;
    readonly validate: (value: unknown) => Awaitable<StandardResult<Output>>;
    readonly types?: { readonly input: Input; readonly output: Output } | undefined;
    readonly jsonSchema?: {
      readonly input: (options: { readonly target: 'draft-2020-12' }) => Record<string, unknown>;
      readonly output: (options: { readonly target: 'draft-2020-12' }) => Record<string, unknown>;
    };
  };
}

export type StandardSchemaInput<S extends StandardSchemaV1> = NonNullable<S['~standard']['types']>['input'];
export type StandardSchemaOutput<S extends StandardSchemaV1> = NonNullable<S['~standard']['types']>['output'];

interface StandardSchemaDiagnostics {
  readonly cause?: unknown;
  readonly issues?: readonly StandardSchemaIssue[];
}

/** A Standard Schema failure with opt-in, process-local vendor diagnostics. */
export class StandardValidationError extends SchemaValidationError {
  readonly #diagnostics?: StandardSchemaDiagnostics;

  constructor(
    message: string,
    errors: Array<Record<string, unknown>>,
    options?: ErrorOptions,
    diagnostics?: StandardSchemaDiagnostics,
  ) {
    super(message, errors, options);
    this.name = 'StandardValidationError';
    this.#diagnostics = diagnostics;
  }

  /** Explicit access for local diagnostics. Vendor exceptions may contain private data. */
  get validatorCause(): unknown {
    return this.#diagnostics?.cause;
  }

  /** Vendor-provided issue text and paths may contain private data. */
  get validatorIssues(): readonly StandardSchemaIssue[] | undefined {
    return this.#diagnostics?.issues;
  }
}

const DRAFT_2020_12 = 'https://json-schema.org/draft/2020-12/schema';

/** @internal Prepare a stable public schema and compile its runtime equivalent once. */
export function prepareStandardSchema(
  schema: StandardSchemaV1,
  direction: Direction,
  explicit: Record<string, unknown> | undefined,
): { readonly document: Record<string, unknown>; readonly compiled: TSchema } {
  const standard = schema?.['~standard'];
  if (standard?.version !== 1 || typeof standard.vendor !== 'string' || typeof standard.validate !== 'function') {
    throw new InvalidInputError(`Typed ${direction} must implement Standard Schema v1`);
  }

  let document: Record<string, unknown>;
  try {
    const source = explicit ?? standard.jsonSchema?.[direction]({ target: 'draft-2020-12' });
    // Providers such as Zod attach non-enumerable adapter metadata to the
    // returned document. Export only JSON data, without retaining the provider.
    document = snapshotJsonObject(structuredClone(source)).arguments;
  } catch {
    throw new InvalidInputError(`Typed ${direction} requires a Draft 2020-12 JSON Schema. Supply ${direction}Schema explicitly if conversion is unavailable.`);
  }
  const draft = document['$schema'];
  if (draft !== undefined && draft !== DRAFT_2020_12) {
    throw new InvalidInputError(`Typed ${direction} JSON Schema must use Draft 2020-12`);
  }
  return { document, compiled: jsonSchemaToTypeBox(document) };
}

function standardIssue(issue: StandardSchemaIssue, wireSchema: Record<string, unknown>): Record<string, unknown> {
  let path = '';
  let schema: Record<string, unknown> | undefined = wireSchema;
  for (const segment of issue.path ?? []) {
    const key = typeof segment === 'object' && segment !== null ? segment.key : segment;
    const properties: unknown = schema?.properties;
    // Dynamic keys and vendor prose can both contain caller data.
    if (typeof key !== 'string' || typeof properties !== 'object' || properties === null ||
        !Object.hasOwn(properties, key)) break;
    path += '/' + key.replaceAll('~', '~0').replaceAll('/', '~1');
    const next: unknown = (properties as Record<string, unknown>)[key];
    schema = typeof next === 'object' && next !== null ? next as Record<string, unknown> : undefined;
  }
  return { path, message: 'Value does not satisfy the Standard Schema validator', keyword: 'standardSchema' };
}

function validationFailure(
  direction: Direction,
  errors: Array<Record<string, unknown>>,
  options?: ErrorOptions,
  diagnostics?: StandardSchemaDiagnostics,
): StandardValidationError {
  const label = direction === 'input' ? 'Input' : 'Output';
  if (direction === 'output' && options === undefined) {
    options = {
      userFixable: false,
      aiGuidance: 'Ask the module owner to check the module output and its declared schema.',
    };
  }
  return new StandardValidationError(`${label} validation failed`, errors, options, diagnostics);
}

/** @internal Validate JSON data passing between a typed module and the runtime. */
export function declarationJsonObject(value: unknown, direction: Direction): Record<string, unknown> {
  try {
    const record = snapshotJsonObject(value).arguments;
    if (direction === 'input' && Object.hasOwn(record, '_approval_token')) throw new Error('Reserved property');
    return record;
  } catch {
    throw validationFailure(direction, [{ path: '', message: 'Expected a plain JSON object', keyword: 'type' }]);
  }
}

/** @internal Validate or normalize data using the vendor's structural contract. */
export async function validateStandard(
  schema: StandardSchemaV1,
  value: unknown,
  direction: Direction,
  wireSchema: Record<string, unknown>,
): Promise<Record<string, unknown>> {
  let parsed: unknown;
  let failure: StandardValidationError | undefined;
  try {
    const result = await schema['~standard'].validate(value);
    const issues = result.issues;
    if (issues === undefined) {
      parsed = result.value;
    } else {
      const document = sourceSchemaFor(wireSchema);
      failure = validationFailure(direction, issues.map(issue => standardIssue(issue, document)), undefined, { issues });
    }
  } catch (error) {
    const label = direction === 'input' ? 'Input' : 'Output';
    throw validationFailure(
      direction,
      [{ path: '', message: 'Standard Schema validator failed', keyword: 'standardSchema' }],
      {
        userFixable: false,
        aiGuidance: `${label} validator failed with an internal error. Ask the module owner to inspect the module's schema validator.`,
      },
      { cause: error },
    );
  }
  if (failure !== undefined) throw failure;
  return declarationJsonObject(parsed, direction);
}

interface DeclarationValidation {
  readonly inputSchema: TSchema;
  readonly outputSchema: TSchema;
  readonly input: StandardSchemaV1;
}

const declarations = new WeakMap<object, DeclarationValidation>();
const validated = new WeakMap<PipelineContext, { readonly module: unknown; readonly inputs: Record<string, unknown> }>();

/** @internal Bind validation to the exact registry instance. */
export function bindDeclaration(module: object, validation: DeclarationValidation): void {
  declarations.set(module, validation);
}

/** @internal Retrieve the internal adapter without reading user-supplied module properties. */
export function declarationOf(module: unknown): DeclarationValidation | undefined {
  return declarations.get(module as object);
}

/** @internal Normalize the invocation's detached inputs before final policy. */
export async function validateDeclarationInputs(
  ctx: PipelineContext,
  declaration: DeclarationValidation,
  inputs: Record<string, unknown>,
): Promise<Record<string, unknown>> {
  const module = ctx.module;
  const context: Context = ctx.context;
  const timeout = context.globalDeadline === null ? 0 : Math.ceil(context.globalDeadline * 1000 - Date.now());
  context.cancelToken?.check();
  if (context.globalDeadline !== null && timeout <= 0) throw new ModuleTimeoutError(ctx.moduleId, 0);
  const parsed = await awaitExecution(validateStandard(declaration.input, inputs, 'input', declaration.inputSchema),
    context.cancelToken, ctx.moduleId, timeout, false);
  validated.set(ctx, { module, inputs: parsed });
  return parsed;
}

/** @internal Consume the invocation-owned inputs instead of using mutable pipeline fields. */
export function takeDeclarationInputs(ctx: PipelineContext): Record<string, unknown> {
  const binding = validated.get(ctx);
  validated.delete(ctx);
  if (!binding || binding.module !== ctx.module) {
    throw new InvalidInputError('Typed module execution requires built-in input validation');
  }
  return binding.inputs;
}
