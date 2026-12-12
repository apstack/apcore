/**
 * Portable schema conversion and canonical hashing.
 *
 * No `node:*` imports may be added here. The transitive import graph is
 * audited by `tests/browser-entry.test.ts`.
 */

import { Kind, OptionalKind, ReadonlyKind, TransformKind, Type, TypeRegistry, type TSchema } from '@sinclair/typebox';
import { Value } from '@sinclair/typebox/value';
import { applicatorFailure, containsNeedsEvaluator, hasApplicatorKeyword, needsOwnProperties } from './applicators.js';
import { SchemaCircularRefError, SchemaNotFoundError } from '../errors.js';
import { compareCodePoints } from '../utils/compare-code-points.js';
import { sha256Hex } from '../utils/sha256.js';
import {
  createRedactionReferenceContext,
  localDynamicAnchorName,
  resolveLocalDynamicSchemaReference,
  resolveLocalSchemaReference,
  schemaResourceUri,
  selectDynamicAnchor,
  type RedactionReferenceContext,
} from '../utils/redaction-references.js';
import { KEYWORD_MARKER } from './constants.js';
import { CONVERTED_ARTIFACT_DOCUMENT, lowerArtifactReferences } from './artifact-reference.js';
import { DRAFT_2020_12_METASCHEMAS } from './draft-2020-12-metaschemas.js';

const sourceSchemas = new WeakMap<TSchema, Record<string, unknown>>();
const artifactValidationSchemas = new WeakMap<TSchema, TSchema>();
const artifactValidation = new WeakSet<TSchema>();
const nativeArtifactRoots = new WeakMap<Record<string, unknown>, TSchema>();
const referenceContexts = new WeakMap<Record<string, unknown>, RedactionReferenceContext>();
let standardReferenceContext: RedactionReferenceContext | undefined;

/** @internal Return the original schema document for schema-aware capture. */
export function sourceSchemaFor(schema: Record<string, unknown>): Record<string, unknown> {
  return sourceSchemas.get(schema as TSchema) ?? schema;
}

// ---------------------------------------------------------------------------
// Canonical-form serialization (used for content hashing)
// ---------------------------------------------------------------------------

export function sortedKeysStringify(obj: unknown): string {
  if (obj === null || typeof obj !== 'object') return JSON.stringify(obj);
  if (Array.isArray(obj)) return `[${obj.map(sortedKeysStringify).join(',')}]`;
  const sorted = Object.keys(obj).sort(compareCodePoints);
  const pairs = sorted.map(
    (k) => `${JSON.stringify(k)}:${sortedKeysStringify((obj as Record<string, unknown>)[k])}`,
  );
  return `{${pairs.join(',')}}`;
}

/**
 * Compute the SHA-256 hex digest of the canonical JSON serialization of a
 * schema using the WebCrypto SubtleCrypto API. Output matches `contentHash`
 * (Node-only sync variant) and the Python/Rust SDKs (sync finding A-D-033).
 */
export async function contentHashAsync(schema: unknown): Promise<string> {
  return sha256Hex(sortedKeysStringify(schema));
}

// ---------------------------------------------------------------------------
// JSON Schema → TypeBox conversion
// ---------------------------------------------------------------------------

/**
 * Convert a JSON Schema dict to a TypeBox TSchema.
 *
 * Supports recursive schemas through the lazy `$ref` nodes `RefResolver` leaves
 * in place (`#`, `#/$defs/…`, the root `$id`), plus oneOf/anyOf/allOf/not.
 *
 * `root` is the document `#`-anchored references resolve against; it defaults to
 * `schema` itself and is threaded through every nested conversion so a `$ref`
 * buried in `properties` still finds `$defs` at the top of the document.
 */
export function jsonSchemaToTypeBox(
  schema: Record<string, unknown>,
  root?: Record<string, unknown>,
): TSchema {
  const document = root ?? schema;
  const lowered = lowerArtifactReferences(schema, document);
  const converted = _convert(schema, document);
  sourceSchemas.set(converted, schema);
  if (lowered.schema !== schema || lowered.root !== document) {
    Object.defineProperty(converted, CONVERTED_ARTIFACT_DOCUMENT, { value: true, enumerable: true });
    artifactValidationSchemas.set(converted, _compileArtifactValidation(lowered));
  }
  return converted;
}

/** @internal Compile opted-in assertions without modifying the exported declaration. */
export function withArtifactReferences(schema: TSchema): TSchema {
  const validated = artifactValidationSchemas.get(schema);
  if (validated !== undefined) return validated;
  if (sourceSchemas.has(schema)) return schema;
  const source = sourceSchemaFor(schema);
  const lowered = lowerArtifactReferences(source);
  return lowered.schema === source ? schema : _compileArtifactValidation(lowered);
}

/** @internal Artifact validation avoids diagnostics derived from runtime data. */
export function isArtifactValidationSchema(schema: TSchema): boolean {
  return artifactValidation.has(schema);
}

function _compileArtifactValidation(lowered: ReturnType<typeof lowerArtifactReferences>): TSchema {
  if (Kind in lowered.root) nativeArtifactRoots.set(lowered.root, lowered.root as TSchema);
  const compiled = _convert(lowered.schema, lowered.root);
  if (nativeArtifactRoots.has(lowered.root)) nativeArtifactRoots.set(lowered.root, compiled);
  sourceSchemas.set(compiled, lowered.schema);
  artifactValidation.add(compiled);
  return compiled;
}

function _convert(schema: Record<string, unknown> | boolean, root: Record<string, unknown>, applicators = true): TSchema {
  if (typeof schema === 'boolean') return schema ? Type.Unknown() : Type.Never();
  if (nativeArtifactRoots.has(root) && Kind in schema) {
    return _convertNativeArtifactNode(schema as TSchema, root);
  }
  const ref = typeof schema['$ref'] === 'string' ? _convertRef(schema['$ref'], schema, root) : null;
  const dynamic = typeof schema['$dynamicRef'] === 'string'
    ? _convertRef(schema['$dynamicRef'], schema, root, true)
    : null;

  const rawType = schema['type'];
  const schemaType = rawType as string | undefined;

  const isTypeUnion = Array.isArray(rawType);

  let result: TSchema;
  if (isTypeUnion) result = _convertTypeUnion(schema, rawType, root);
  else if (schemaType === 'object') result = _convertObject(schema, root);
  else if (schemaType === 'array') result = _convertArray(schema, root);
  else if (schemaType === 'string') result = _convertString(schema);
  else if (schemaType === 'integer') result = _convertNumeric(schema, Type.Integer);
  else if (schemaType === 'number') result = _convertNumeric(schema, Type.Number);
  else if (schemaType === 'boolean') result = Type.Boolean();
  else if (schemaType === 'null') result = Type.Null();
  else {
    // No `type` at all — the combinator and bare constraint keywords are the
    // whole schema.
    const typed = _convertTypeless(schema, root);
    const result = _withReferences(typed, ref, dynamic);
    return _annotate(_withApplicators(result, schema, root), schema);
  }

  // `type` and a combinator keyword are independent assertions that must BOTH
  // hold (JSON Schema 2020-12 §10.2). Converting only the `type` half silently
  // dropped `enum` / `const` / `anyOf` / `allOf` / `not`, so
  // `{type: ["string","boolean"], enum: ["always","auto","never"]}` accepted any
  // string at all — apcore-rust and apcore-python both reject a non-member.
  result = _intersectWithCombinator(result, schema, root);
  result = _withReferences(result, ref, dynamic);

  return _annotate(applicators ? _withApplicators(result, schema, root) : result, schema);
}

function _withReferences(schema: TSchema, ref: TSchema | null, dynamic: TSchema | null): TSchema {
  if (dynamic !== null) {
    return ref === null ? Type.Intersect([dynamic, schema]) : Type.Intersect([ref, dynamic, schema]);
  }
  return ref === null ? schema : Type.Intersect([ref, schema]);
}

/**
 * Copy the annotation keywords — and the `x-` extension keywords — onto the
 * converted node.
 *
 * Preserve metadata for consumers of the converted schema, including
 * `x-sensitive` on standalone TypeBox nodes. Capture against a complete
 * converted document also uses its original source for reference semantics.
 */
function _annotate(result: TSchema, schema: Record<string, unknown>): TSchema {
  const node = result as Record<string, unknown>;
  if (typeof schema['description'] === 'string') node['description'] = schema['description'];
  if (typeof schema['title'] === 'string') node['title'] = schema['title'];
  for (const [key, value] of Object.entries(schema)) {
    if (key.startsWith('x-')) node[key] = value;
  }
  return result;
}

/** Assertion keywords that constrain a value independently of its `type`. */
const COMBINATOR_KEYWORDS: readonly string[] = [
  'enum',
  'const',
  'oneOf',
  'anyOf',
  'allOf',
  'not',
];

/**
 * Intersect a type-derived schema with the constraint its combinator siblings
 * express, so both halves are enforced. Returns `typed` unchanged when the
 * schema carries no combinator keyword.
 */
function _intersectWithCombinator(
  typed: TSchema,
  schema: Record<string, unknown>,
  root: Record<string, unknown>,
): TSchema {
  if (!COMBINATOR_KEYWORDS.some((keyword) => keyword in schema)) return typed;
  return Type.Intersect([typed, _convertCombinator(schema, root)]);
}

/**
 * A `type` array (`["string", "boolean"]`, `["string", "null"]`) means "any one
 * of these types", so it converts to a union of the same schema narrowed to each
 * member. Converting it to `unknown` would accept values of every other type as
 * well — apcore-rust rejects them, and apexe emits `["string", "boolean"]` for
 * value-optional flags.
 *
 * The branches carry only the type-specific option keywords; `description` /
 * `title` belong on the union node and the combinator keywords are intersected
 * with the whole union by the caller, so both are stripped here.
 */
function _convertTypeUnion(
  schema: Record<string, unknown>,
  types: unknown[],
  root: Record<string, unknown>,
): TSchema {
  const branchSchema = _typeBranchSchema(schema);
  const branches = types
    .filter((t): t is string => typeof t === 'string')
    .map((t) => _convert({ ...branchSchema, type: t }, root, false));
  return branches.length > 0 ? Type.Union(branches) : Type.Unknown();
}

/**
 * Strip the keywords that belong on the enclosing node rather than on a
 * per-type branch: `description` / `title` are annotations of the whole schema,
 * and the combinator keywords are intersected with the whole node by the caller,
 * so leaving them in would enforce them once per branch.
 */
function _typeBranchSchema(schema: Record<string, unknown>): Record<string, unknown> {
  const branchSchema: Record<string, unknown> = { ...schema };
  for (const keyword of ['description', 'title', '$ref', '$dynamicRef', ...COMBINATOR_KEYWORDS]) {
    delete branchSchema[keyword];
  }
  return branchSchema;
}

/**
 * The JSON Schema 2020-12 §6 validation keywords TypeBox enforces, one table per
 * type. A keyword absent from its table is dropped by the conversion, so every
 * addition belongs here rather than inline in a converter — a `type` array
 * reaches these through the per-branch conversion in {@link _convertTypeUnion}.
 *
 * Deliberately absent: `required` (§6.5.3) is expressed through
 * `Type.Optional`, and the keywords TypeBox has no node for —
 * `dependentRequired` (§6.5.4), `propertyNames`, `prefixItems` and the rest of
 * `APPLICATOR_KEYWORDS` — are asserted by `./applicators.js` through the custom
 * kind {@link APPLICATOR_KIND}.
 */
const NUMERIC_CONSTRAINTS: readonly string[] = [
  'minimum',
  'maximum',
  'exclusiveMinimum',
  'exclusiveMaximum',
];
const ARRAY_CONSTRAINTS: readonly string[] = ['minItems', 'maxItems', 'uniqueItems'];
const OBJECT_CONSTRAINTS: readonly string[] = ['minProperties', 'maxProperties'];

/** Copy the constraint keywords a type supports into a TypeBox options object. */
function _constraintOptions(
  schema: Record<string, unknown>,
  keywords: readonly string[],
): Record<string, unknown> {
  const opts: Record<string, unknown> = {};
  for (const keyword of keywords) {
    if (keyword in schema) opts[keyword] = schema[keyword];
  }
  return opts;
}

function _convertObject(
  schema: Record<string, unknown>,
  root: Record<string, unknown>,
): TSchema {
  const properties = schema['properties'] as Record<string, Record<string, unknown> | boolean> | undefined;
  const required = new Set((schema['required'] as string[]) ?? []);
  if (needsOwnProperties(schema)) return Type.Object({}, _constraintOptions(schema, OBJECT_CONSTRAINTS));
  const additional = _additionalPropertiesOption(schema, root);
  const opts = { ..._constraintOptions(schema, OBJECT_CONSTRAINTS), ...additional };

  if (properties || required.size > 0) {
    const typeboxProps: Record<string, TSchema> = Object.create(null);
    for (const [name, propSchema] of Object.entries(properties ?? {})) {
      const propType = _convert(propSchema, root);
      typeboxProps[name] = required.has(name) ? propType : Type.Optional(propType);
    }
    // The applicator evaluator checks names declared only in `required`.
    // Adding them to `properties` would exempt them from additionalProperties.
    return Type.Object(typeboxProps, opts);
  }
  if (additional) return Type.Object({}, opts);
  // No declared properties and no additionalProperties constraint: an open map.
  return Type.Record(Type.String(), Type.Unknown(), opts);
}

/**
 * Translate `additionalProperties` into the TypeBox object option. Ignoring it
 * let unknown properties through, while apcore-python (`extra="forbid"`) and
 * apcore-rust both reject them. `true` (the default) needs no option.
 *
 * A `patternProperties` sibling changes which keys count as additional
 * (§10.3.2.3 excludes every pattern-matched key), which the TypeBox option
 * cannot express — `_checkApplicatorNode` enforces both together instead.
 */
function _additionalPropertiesOption(
  schema: Record<string, unknown>,
  root: Record<string, unknown>,
): { additionalProperties: false | TSchema } | undefined {
  if ('patternProperties' in schema) return undefined;
  const additional = schema['additionalProperties'];
  if (additional === false) return { additionalProperties: false };
  if (additional !== null && typeof additional === 'object' && !Array.isArray(additional)) {
    return {
      additionalProperties: _convert(additional as Record<string, unknown>, root),
    };
  }
  return undefined;
}

function _convertArray(
  schema: Record<string, unknown>,
  root: Record<string, unknown>,
): TSchema {
  const opts = _constraintOptions(schema, ARRAY_CONSTRAINTS);
  const contains = schema['contains'];
  if (
    (typeof contains === 'boolean' ||
      (contains !== null && typeof contains === 'object' && !Array.isArray(contains))) &&
    // `minContains: 0` is handled by the applicator evaluator instead — see
    // `containsNeedsEvaluator`. TypeBox's array check short-circuits on a zero
    // match count before it ever consults `minContains`, so emitting the trio
    // here would reject every array with no match even though §6.4.5 makes
    // that valid. apcore-python and apcore-rust accept it.
    !containsNeedsEvaluator(schema)
  ) {
    opts['contains'] = _convert(contains as Record<string, unknown> | boolean, root);
    // §6.4.4 / §6.4.5 make these meaningful only alongside `contains`. TypeBox
    // applies them regardless and then rejects every array, so they are emitted
    // only when `contains` is there to give them a subject.
    Object.assign(opts, _constraintOptions(schema, ['minContains', 'maxContains']));
  }
  // With a `prefixItems` sibling, `items` no longer describes every position —
  // it applies only past the prefix (§10.3.1.2). `Type.Array` has one element
  // schema for the whole array, so both are left to `_checkApplicatorNode`.
  const items = 'prefixItems' in schema ? undefined : (schema['items'] as Record<string, unknown> | boolean | undefined);
  return Type.Array(items == null ? Type.Unknown() : _convert(items, root), opts);
}

function _convertString(schema: Record<string, unknown>): TSchema {
  const opts = _constraintOptions(schema, ['format']);
  // The `format` value is carried through verbatim: JSON Schema 2020-12 §7.2.1
  // makes it an annotation, so it belongs on the schema but must not become an
  // assertion (apexe#32). Neutralising it for TypeBox's structural check is the
  // validator's job — `withFormatsAsAnnotations` scopes that to one check
  // instead of mutating the process-global `FormatRegistry` permanently.
  return Type.String(opts);
}

function _convertNumeric(
  schema: Record<string, unknown>,
  factory: (opts?: Record<string, unknown>) => TSchema,
): TSchema {
  return factory(_constraintOptions(schema, NUMERIC_CONSTRAINTS));
}

/**
 * The instance type each §6 keyword table constrains, plus the TypeBox node that
 * recognises that type carrying no constraints at all.
 *
 * A validation keyword applies only to instances of its own type and is inert on
 * every other type (JSON Schema 2020-12 §6): `{minimum: 3}` rejects `1` but
 * accepts `"x"`, `[1]`, `true` and `null`. `integer` needs no row — it shares
 * `number`'s keywords and its own JS representation.
 *
 * `keywords` lists what makes the group *apply*; the type converter decides what
 * it does with them. The object and array rows therefore reach past their
 * option tables to the shape keywords `_convertObject` / `_convertArray` also
 * read, because `{required: [...]}` and `{items: {...}}` are complete schemas on
 * their own — `if` / `then` / `dependentSchemas` sub-schemas are written that
 * way constantly, and dropping them made every such condition vacuously true.
 */
const BARE_CONSTRAINT_GROUPS: readonly {
  readonly keywords: readonly string[];
  readonly node: () => TSchema;
  readonly constrain: (schema: RawSchema, root: RawSchema) => TSchema;
}[] = [
  { keywords: ['format'], node: () => Type.String(), constrain: _convertString },
  { keywords: NUMERIC_CONSTRAINTS, node: () => Type.Number(), constrain: (schema) => _convertNumeric(schema, Type.Number) },
  {
    keywords: [...ARRAY_CONSTRAINTS, 'items', 'contains'],
    node: () => Type.Array(Type.Unknown()),
    constrain: _convertArray,
  },
  {
    keywords: [...OBJECT_CONSTRAINTS, 'properties', 'required', 'additionalProperties'],
    node: () => Type.Object({}),
    constrain: _convertObject,
  },
];

/**
 * Convert a schema that declares no `type`, as `anyOf` / `oneOf` / `allOf`
 * branches, `additionalProperties`, `items`, `contains` and `not` subschemas
 * routinely do. Everything it asserts must hold at once, so the combinator
 * keywords and the bare constraint keywords are intersected.
 *
 * Both halves used to be handled by `_convertCombinator` alone, which returned
 * `Type.Unknown()` when no combinator keyword was present — so
 * `{minLength: 3}` and `{minimum: 3}` became accept-anything and their
 * constraint vanished. The constraint tables were only ever consulted from the
 * `type`-specific converters, leaving type-less positions unreachable.
 */
function _convertTypeless(
  schema: Record<string, unknown>,
  root: Record<string, unknown>,
): TSchema {
  const members = [
    ..._bareConstraintMembers(schema, root),
    ..._combinatorMembers(schema, root),
  ];
  if (members.length === 0) return Type.Unknown();
  if (members.length === 1) return members[0];
  return Type.Intersect(members);
}

/**
 * One TypeBox node per constraint group the type-less schema carries, each
 * shaped "is this type -> the constraints apply; is not this type -> pass".
 *
 * Narrowing to the constrained type instead would be stricter than JSON Schema:
 * `{minimum: 3}` would become "must be a number and >= 3" and start rejecting
 * the strings, arrays and nulls the spec accepts — a worse error than the
 * accept-anything it replaces. Groups are independent, so a schema carrying
 * both `minimum` and `minLength` yields two members that the caller intersects.
 */
function _bareConstraintMembers(
  schema: Record<string, unknown>,
  root: Record<string, unknown>,
): TSchema[] {
  const members: TSchema[] = [];
  for (const group of BARE_CONSTRAINT_GROUPS) {
    if (!group.keywords.some((keyword) => keyword in schema)) continue;
    // Applicators run once against the original node, with its sibling
    // references and branches available to collect evaluation annotations.
    const constrained = group.constrain(schema, root);
    members.push(Type.Union([constrained, Type.Not(group.node())]));
  }
  return members;
}

/**
 * Convert every combinator keyword the schema carries, not just the first one.
 * `enum` / `const` / `oneOf` / `anyOf` / `allOf` / `not` are independent
 * assertions that must all hold (JSON Schema 2020-12 §10.2), so returning at
 * the first match silently dropped the rest — `{enum: [...], not: {...}}`
 * ignored the `not`, `{anyOf: [...], allOf: [...]}` ignored the `allOf`.
 * apcore-python intersects the whole sibling set the same way.
 */
function _convertCombinator(
  schema: Record<string, unknown>,
  root: Record<string, unknown>,
): TSchema {
  const members = _combinatorMembers(schema, root);
  if (members.length === 0) return Type.Unknown();
  if (members.length === 1) return members[0];
  return Type.Intersect(members);
}

/** One TypeBox node per combinator keyword present, in JSON Schema order. */
function _combinatorMembers(
  schema: Record<string, unknown>,
  root: Record<string, unknown>,
): TSchema[] {
  const branchesOf = (keyword: string): TSchema[] =>
    (schema[keyword] as Record<string, unknown>[]).map((s) => _convert(s, root));

  const members: TSchema[] = [];
  if ('enum' in schema) {
    const enumeration = Type.Union((schema['enum'] as unknown[]).map(_convertConstValue));
    // Preserve its source keyword for canonical validation diagnostics.
    enumeration['enum'] = schema['enum'];
    members.push(enumeration);
  }
  if ('const' in schema) members.push(_convertConstValue(schema['const']));
  // Both unions are marked with the keyword they came from, so the validator
  // still recognises them after a `type` sibling wraps them in an intersection.
  if ('oneOf' in schema) members.push(_markedUnion(branchesOf('oneOf'), 'oneOf'));
  if ('anyOf' in schema) members.push(_markedUnion(branchesOf('anyOf'), 'anyOf'));
  if ('allOf' in schema) members.push(Type.Intersect(branchesOf('allOf')));
  if ('not' in schema) {
    members.push(Type.Not(_convert(schema['not'] as Record<string, unknown>, root)));
  }
  return members;
}

/**
 * TypeBox kind implementing `oneOf` exclusivity: exactly one branch may match
 * (JSON Schema 2020-12 §10.2.1.3, spec §4.15.1).
 *
 * A plain `Type.Union` is `anyOf` — it accepts as soon as one branch matches —
 * so a `oneOf` nested inside `properties` silently lost its exclusivity rule and
 * `{"a": {"oneOf": [{"type": "integer"}, {"type": "number"}]}}` accepted `3`,
 * which both apcore-python and apcore-rust reject. Enforcing it in the node
 * rather than in `SchemaValidator` makes it hold at every depth, since it is
 * `Value.Check` that walks nested positions.
 */
const ONE_OF_KIND = 'apcore:OneOf';

if (!TypeRegistry.Has(ONE_OF_KIND)) {
  TypeRegistry.Set(
    ONE_OF_KIND,
    (schema, value): boolean =>
      (schema as { anyOf: TSchema[] }).anyOf.filter((branch) => Value.Check(branch, value))
        .length === 1,
  );
}

/**
 * Build a union tagged with the JSON Schema keyword it came from. The tag is
 * what lets `SchemaValidator` tell `oneOf` (exactly one branch) from `anyOf`
 * (at least one branch) and report SCHEMA_UNION_* error codes, including when
 * a `type` sibling nests the union inside an intersection.
 *
 * `anyOf` keeps TypeBox's own union node — its semantics already match. `oneOf`
 * gets {@link ONE_OF_KIND} instead, but keeps the `anyOf` branch array on the
 * node so the validator can count matches and report which of
 * SCHEMA_UNION_NO_MATCH / SCHEMA_UNION_AMBIGUOUS applies.
 */
function _markedUnion(branches: TSchema[], keyword: 'oneOf' | 'anyOf'): TSchema {
  if (keyword === 'oneOf') {
    return Type.Unsafe({ [Kind]: ONE_OF_KIND, anyOf: branches, [KEYWORD_MARKER]: 'oneOf' });
  }
  const union = Type.Union(branches) as Record<string, unknown>;
  union[KEYWORD_MARKER] = keyword;
  return union as TSchema;
}

// ---------------------------------------------------------------------------
// Lazy `$ref` binding (recursive schemas)
// ---------------------------------------------------------------------------

/**
 * TypeBox kind that defers a `$ref` to check time.
 *
 * `RefResolver` leaves a self-reference in place rather than inlining it
 * (spec §4.15.2), so the converter must terminate on a schema that contains
 * itself. Converting the target eagerly would not: the node stores the *raw*
 * target sub-schema and converts it on first check, memoised by target identity,
 * so recursion is driven by the depth of the data rather than by the schema.
 */
const REF_KIND = 'apcore:Ref';

/** Converted `$ref` targets, keyed by target sub-schema then by root document. */
const _refTargetCache = new WeakMap<object, WeakMap<object, TSchema>>();

type RawSchema = Record<string, unknown>;

interface ReferenceEvaluation {
  readonly scopes: Set<string>;
  readonly activeTargets: Readonly<{ schema: RawSchema; value: unknown; resourceCount: number }>[];
}

const referenceEvaluations = new WeakMap<RawSchema, ReferenceEvaluation>();

function _referencesFor(root: RawSchema): RedactionReferenceContext {
  let references = referenceContexts.get(root);
  if (references === undefined) {
    standardReferenceContext ??= createRedactionReferenceContext(DRAFT_2020_12_METASCHEMAS);
    references = createRedactionReferenceContext(root, standardReferenceContext);
    referenceContexts.set(root, references);
  }
  return references;
}

function _withReferenceScope<T>(root: RawSchema, from: RawSchema, evaluate: () => T): T {
  const context = _referencesFor(root);
  if (!context.hasDynamicReferences) return evaluate();
  const scope = schemaResourceUri(context, from);
  let evaluation = referenceEvaluations.get(root);
  const initial = evaluation === undefined;
  if (evaluation === undefined) {
    evaluation = { scopes: new Set([context.rootUri]), activeTargets: [] };
    referenceEvaluations.set(root, evaluation);
  }
  const entered = !evaluation.scopes.has(scope);
  if (entered) evaluation.scopes.add(scope);
  try {
    return evaluate();
  } finally {
    if (entered) evaluation.scopes.delete(scope);
    if (initial) referenceEvaluations.delete(root);
  }
}

function _checkRef(
  target: Record<string, unknown>,
  root: Record<string, unknown>,
  value: unknown,
): boolean {
  let byRoot = _refTargetCache.get(target);
  if (byRoot === undefined) {
    byRoot = new WeakMap<object, TSchema>();
    _refTargetCache.set(target, byRoot);
  }
  let converted = byRoot.get(root);
  if (converted === undefined) {
    converted = _convert(target, root);
    byRoot.set(root, converted);
  }
  const nativeRoot = nativeArtifactRoots.get(root);
  return nativeRoot?.$id === undefined ? Value.Check(converted, value) : Value.Check(converted, [nativeRoot], value);
}

if (!TypeRegistry.Has(REF_KIND)) {
  TypeRegistry.Set(REF_KIND, (schema, value): boolean => {
    const node = schema as {
      apcoreRefTarget: RawSchema | boolean;
      apcoreRefRoot: RawSchema;
      apcoreRefFrom?: RawSchema;
      apcoreRefName?: string;
      apcoreDynamicAnchor?: string;
    };
    const { apcoreRefRoot: root, apcoreRefFrom: from, apcoreRefName: name } = node;
    const initial = node.apcoreRefTarget;
    if (from === undefined) return typeof initial === 'boolean' ? initial : _checkRef(initial, root, value);
    return _withReferenceScope(root, from, () => {
      const evaluation = referenceEvaluations.get(root)!;
      const anchor = node.apcoreDynamicAnchor;
      const target = anchor === undefined
        ? initial
        : selectDynamicAnchor(_referencesFor(root), anchor, evaluation.scopes) ?? initial;
      if (typeof target === 'boolean') return target;
      const resourceCount = evaluation.scopes.size;
      if (evaluation.activeTargets.some((frame) =>
        frame.schema === target && frame.resourceCount === resourceCount && Object.is(frame.value, value))) {
        throw new SchemaCircularRefError(name ?? '');
      }
      evaluation.activeTargets.push({ schema: target, value, resourceCount });
      try {
        return _checkRef(target, root, value);
      } finally {
        evaluation.activeTargets.pop();
      }
    });
  });
}

function _resolveRefTarget(
  ref: string,
  schema: Record<string, unknown>,
  root: Record<string, unknown>,
  dynamic = false,
): Record<string, unknown> | boolean | undefined {
  const context = _referencesFor(root);
  return dynamic
    ? resolveLocalDynamicSchemaReference(ref, context, schema, referenceEvaluations.get(root)?.scopes ?? [context.rootUri])
    : resolveLocalSchemaReference(ref === '#/' ? '#' : ref, context, schema);
}

function _convertRef(
  ref: string,
  schema: Record<string, unknown>,
  root: Record<string, unknown>,
  dynamic = false,
): TSchema {
  const target = dynamic
    ? resolveLocalSchemaReference(ref, _referencesFor(root), schema)
    : _resolveRefTarget(ref, schema, root);
  if (target === undefined) throw new SchemaNotFoundError(ref);
  if (target === schema && !dynamic) throw new SchemaCircularRefError(ref);
  if (typeof target === 'boolean') return _convert(target, root);
  const anchor = dynamic ? localDynamicAnchorName(ref, target) : undefined;
  return Type.Unsafe({
    [Kind]: REF_KIND,
    apcoreRefTarget: target,
    apcoreRefRoot: root,
    ...(_referencesFor(root).hasDynamicReferences && {
      apcoreRefFrom: schema, apcoreRefName: ref, apcoreDynamicAnchor: anchor,
    }),
  });
}

/**
 * TypeBox kind routing `Value.Check` to a JSON-equality comparison, used for the
 * `enum` / `const` members `Type.Literal` cannot express.
 */
const JSON_CONST_KIND = 'apcore:JsonConst';

if (!TypeRegistry.Has(JSON_CONST_KIND)) {
  TypeRegistry.Set(
    JSON_CONST_KIND,
    (schema, value): boolean =>
      sortedKeysStringify((schema as { const: unknown }).const) === sortedKeysStringify(value),
  );
}

/**
 * Convert a single `enum` member or a `const` value.
 *
 * JSON Schema allows any JSON value there, but `Type.Literal` accepts only
 * scalars and compares with `===`, so an object or array member produced a node
 * that rejected even the exactly-equal value. Non-scalars therefore get a
 * `const` node whose checker compares canonical JSON. Scalars keep
 * `Type.Literal` for its better error messages.
 */
function _convertConstValue(value: unknown): TSchema {
  if (value === null) return Type.Null();
  const valueType = typeof value;
  if (valueType === 'string' || valueType === 'number' || valueType === 'boolean') {
    return Type.Literal(value as string | number | boolean);
  }
  return Type.Unsafe({ [Kind]: JSON_CONST_KIND, const: value });
}

// ---------------------------------------------------------------------------
// Applicator keywords (prefixItems, patternProperties, propertyNames,
// dependentRequired, dependentSchemas, if/then/else, unevaluated*)
// ---------------------------------------------------------------------------

/**
 * TypeBox kind routing `Value.Check` to the applicator evaluator. Same
 * mechanism as {@link JSON_CONST_KIND}: TypeBox has no node for these keywords,
 * so a custom kind carries the raw sub-schema and decides for itself.
 */
const APPLICATOR_KIND = 'apcore:Applicators';

/** @internal Resolve the schema keyword for a failed converted applicator. */
export function convertedApplicatorFailure(node: unknown, value: unknown): string | null {
  const applicator = node as TSchema & {
    apcoreSchema: Record<string, unknown>;
    apcoreRoot: Record<string, unknown>;
  };
  if (applicator[Kind] !== APPLICATOR_KIND) return null;
  const { apcoreSchema, apcoreRoot } = applicator;
  return applicatorFailure(
    apcoreSchema, value, _subSchemaChecker(apcoreRoot),
    {
      resolve: (reference, fromSchema, dynamic) => _resolveRefTarget(reference, fromSchema, apcoreRoot, dynamic),
      within: (fromSchema, evaluate) => _withReferenceScope(apcoreRoot, fromSchema, evaluate),
    },
  );
}

/**
 * Validate a value against a raw applicator sub-schema by routing it back
 * through the converter, so nested `type` / §6 / combinator keywords are decided
 * by TypeBox and there is only ever one validation engine. Conversion is cached
 * per raw schema object — keyed by root document as well, since the same
 * sub-schema resolves its `$ref`s against whichever document it came from —
 * because the evaluator re-checks the same sub-schema for every array element or
 * object property. {@link _checkRef} already provides exactly that cache.
 */
function _subSchemaChecker(
  root: Record<string, unknown>,
): (sub: Record<string, unknown>, value: unknown) => boolean {
  return (sub, value) => _checkRef(sub, root, value);
}

if (!TypeRegistry.Has(APPLICATOR_KIND)) {
  TypeRegistry.Set(APPLICATOR_KIND, (schema, value) =>
    convertedApplicatorFailure(schema, value) === null);
}

/**
 * Intersect the converted node with the applicator assertions the schema
 * carries, or return it unchanged when it carries none.
 *
 * The applicator node holds the whole raw schema rather than the matched
 * keywords alone: `unevaluatedItems` / `unevaluatedProperties` are defined
 * against the annotations *every* sibling applicator produced (§11), so slicing
 * the schema down would make them reject values the siblings had already
 * evaluated.
 */
function _withApplicators(
  node: TSchema,
  schema: Record<string, unknown>,
  root: Record<string, unknown>,
): TSchema {
  if (!hasApplicatorKeyword(schema)) return node;
  const multipleOf = schema['multipleOf'];
  // Preserve the numeric type for the standalone validator's opt-in coercion.
  const numeric = typeof multipleOf === 'number' && (node['type'] === 'number' || node['type'] === 'integer');
  return Type.Intersect([
    node,
    _applicatorNode(schema, root),
  ], numeric ? { type: node['type'] } : undefined);
}

function _applicatorNode(schema: Record<string, unknown>, root: Record<string, unknown>): TSchema {
  const multipleOf = schema['multipleOf'];
  return Type.Unsafe({
    [Kind]: APPLICATOR_KIND,
    apcoreSchema: schema,
    apcoreRoot: root,
    ...(multipleOf === undefined ? {} : { multipleOf }),
  });
}

/** The schema-valued slots TypeBox reads when checking native JSON types. */
const NATIVE_SCHEMA_CHILDREN: ReadonlyMap<string, readonly string[]> = new Map([
  ['Array', ['items', 'contains']],
  ['Import', ['$defs']],
  ['Intersect', ['allOf', 'unevaluatedProperties']],
  ['Not', ['not']],
  ['Object', ['properties', 'additionalProperties']],
  ['Record', ['patternProperties', 'additionalProperties']],
  ['Tuple', ['items']],
  ['Union', ['anyOf']],
]);

const NATIVE_SCHEMA_MAPS = new Set(['$defs', 'properties', 'patternProperties']);

const NATIVE_COMBINATORS: ReadonlyMap<string, string> = new Map([
  ['Intersect', 'allOf'], ['Union', 'anyOf'], ['Not', 'not'], ['Literal', 'const'],
]);

/** Apply JSON assertions at the native node that owns them, before selecting any branch. */
function _convertNativeArtifactNode(schema: TSchema, root: Record<string, unknown>): TSchema {
  const kind = schema[Kind];
  const node = { ...schema };
  for (const keyword of NATIVE_SCHEMA_CHILDREN.get(kind) ?? []) {
    node[keyword] = _mapNativeChildren(keyword, schema[keyword], (child) =>
      _convert(child, root), true);
  }

  const extra = Object.fromEntries(COMBINATOR_KEYWORDS
    .filter((keyword) => keyword in schema && keyword !== NATIVE_COMBINATORS.get(kind))
    .map((keyword) => [keyword, schema[keyword]]));
  const assertions = _combinatorMembers(extra, root);
  if (hasApplicatorKeyword(schema)) {
    // The exact JSON numeric/contains predicates supersede TypeBox's approximation.
    if (kind === 'Integer' || kind === 'Number') delete node['multipleOf'];
    if (kind === 'Array' && containsNeedsEvaluator(schema)) delete node['contains'];
    assertions.push(_applicatorNode(schema, root));
  }
  if (assertions.length === 0) return node;

  // Refs and property modifiers must apply to the complete, combined schema.
  delete node.$id;
  Reflect.deleteProperty(node, TransformKind);
  const wrapped = Type.Intersect([node, ...assertions], {
    $id: schema.$id,
    ...(typeof schema['type'] === 'string' ? { type: schema['type'] } : {}),
  });
  for (const symbol of [OptionalKind, ReadonlyKind, TransformKind]) {
    if (symbol in schema) Reflect.set(wrapped, symbol, Reflect.get(schema, symbol));
  }
  return _annotate(wrapped, schema);
}

/** @internal Apply our decimal predicate to native TypeBox numeric schemas. */
export function withExactTypeBoxMultipleOf(schema: TSchema): TSchema {
  return _normalizeNativeMultipleOf(schema, new WeakMap());
}

function _normalizeNativeMultipleOf(schema: TSchema, seen: WeakMap<TSchema, TSchema>): TSchema {
  if (sourceSchemas.has(schema)) return schema;
  const previous = seen.get(schema);
  if (previous !== undefined) return previous;

  const kind = schema[Kind];
  if ((kind === 'Integer' || kind === 'Number') && typeof schema['multipleOf'] === 'number') {
    // Keep the ID and transform on the outer node so refs resolve to the
    // complete assertion and decoding still runs the author's transform.
    const base = { ...schema };
    delete base['multipleOf'];
    delete base.$id;
    Reflect.deleteProperty(base, TransformKind);
    const constraint = { multipleOf: schema['multipleOf'] };
    const wrapped = Type.Intersect([base, _applicatorNode(constraint, constraint)], schema);
    seen.set(schema, wrapped);
    return wrapped;
  }

  const keywords = NATIVE_SCHEMA_CHILDREN.get(kind);
  if (keywords === undefined) return schema;
  const copy = { ...schema };
  seen.set(schema, copy);
  let changed = false;
  for (const keyword of keywords) {
    const child = _normalizeNativeChildren(keyword, schema[keyword], seen);
    if (child !== schema[keyword]) {
      copy[keyword] = child;
      changed = true;
    }
  }
  if (!changed) seen.set(schema, schema);
  return changed ? copy : schema;
}

function _normalizeNativeChildren(keyword: string, value: unknown, seen: WeakMap<TSchema, TSchema>): unknown {
  return _mapNativeChildren(keyword, value, (child) => _normalizeNativeMultipleOf(child as TSchema, seen));
}

function _mapNativeChildren(
  keyword: string,
  value: unknown,
  convert: (child: Record<string, unknown> | boolean) => TSchema,
  includeRaw = false,
): unknown {
  const walk = (child: unknown): unknown => {
    if (child !== null && typeof child === 'object' && (Kind in child || includeRaw)) {
      return convert(child as Record<string, unknown>);
    }
    return child;
  };
  if (Array.isArray(value)) {
    const children = value.map(walk);
    return children.some((child, index) => child !== value[index]) ? children : value;
  }
  if (NATIVE_SCHEMA_MAPS.has(keyword) && value !== null && typeof value === 'object') {
    let changed = false;
    const children = Object.entries(value).map(([name, schema]) => {
      const child = walk(schema);
      if (child !== schema) changed = true;
      return [name, child];
    });
    return changed ? Object.fromEntries(children) : value;
  }
  return walk(value);
}
