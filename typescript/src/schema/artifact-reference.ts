/** Lower the artifact profile to JSON Schema assertions for validation only. */
import {
  ARTIFACT_ID_PATTERN, ARTIFACT_MEDIA_TYPE_PATTERN, isArtifactByteCount, isCanonicalArtifactMediaType,
} from '../artifact.js';
import { SchemaParseError } from '../errors.js';

type Schema = Record<string, unknown>;
const schemaMaps = ['$defs', 'definitions', 'properties', 'patternProperties', 'dependentSchemas', 'dependencies'];
const schemaLists = ['allOf', 'anyOf', 'oneOf', 'prefixItems', 'items'];
const schemaValues = [
  'additionalItems', 'additionalProperties', 'contains', 'contentSchema', 'else', 'if', 'items', 'not',
  'propertyNames', 'then', 'unevaluatedItems', 'unevaluatedProperties',
];
const draft202012 = 'https://json-schema.org/draft/2020-12/schema';
// TypeBox preserves the symbol through its native copies and optional wrappers.
export const CONVERTED_ARTIFACT_DOCUMENT = Symbol('apcore:ArtifactDocument');
const keywords = ['x-artifact-ref', 'x-media-types', 'x-max-bytes'];

function isSchema(value: unknown): value is Schema {
  return value !== null && typeof value === 'object' && !Array.isArray(value);
}

function referenceAssertion(node: Schema): Schema {
  if (Object.hasOwn(node, 'x-artifact-ref') && node['x-artifact-ref'] !== true) {
    throw new SchemaParseError('x-artifact-ref must be true');
  }
  const type = { type: 'string', pattern: ARTIFACT_MEDIA_TYPE_PATTERN } as Schema;
  if (Object.hasOwn(node, 'x-media-types')) {
    const mediaTypes = node['x-media-types'];
    if (!Array.isArray(mediaTypes) || mediaTypes.length === 0 || !Array.from(mediaTypes).every(isCanonicalArtifactMediaType) ||
      new Set(mediaTypes).size !== mediaTypes.length) {
      throw new SchemaParseError('x-media-types must contain unique canonical media types');
    }
    type['enum'] = mediaTypes;
  }
  const limit = Object.hasOwn(node, 'x-max-bytes') ? node['x-max-bytes'] : Number.MAX_SAFE_INTEGER;
  if (!isArtifactByteCount(limit)) throw new SchemaParseError('x-max-bytes must be a nonnegative safe integer');
  return {
    type: 'object',
    properties: {
      id: { type: 'string', pattern: ARTIFACT_ID_PATTERN },
      media_type: type,
      size_bytes: { type: 'integer', minimum: 0, maximum: limit },
    },
    required: ['id', 'media_type', 'size_bytes'],
    additionalProperties: false,
  };
}

/** @internal A copy-on-write transform that visits schema positions and leaves data-valued keywords alone. */
export function lowerArtifactReferences(schema: Schema, root = schema): { schema: Schema; root: Schema } {
  const visited = new WeakMap<Schema, Schema>();
  function walk(input: unknown): unknown {
    if (!isSchema(input)) return input;
    const value = input;
    if (Object.hasOwn(value, CONVERTED_ARTIFACT_DOCUMENT)) {
      throw new SchemaParseError('Compose artifact schema documents before converting them to TypeBox');
    }
    const known = visited.get(value);
    if (known !== undefined) return known;
    visited.set(value, value);
    let result = value;
    function assign(key: string, next: unknown): void {
      if (next === value[key]) return;
      if (result === value) result = { ...value };
      result[key] = next;
    }
    for (const key of schemaValues) assign(key, walk(value[key]));
    for (const key of schemaLists) {
      const list = value[key];
      if (!Array.isArray(list)) continue;
      const next = list.map(walk);
      if (next.some((child, index) => child !== list[index])) assign(key, next);
    }
    for (const key of schemaMaps) {
      const map = value[key];
      if (!isSchema(map)) continue;
      const entries = Object.entries(map);
      const next = entries.map(([name, child]) => [name, walk(child)]);
      if (next.some(([, child], index) => child !== entries[index][1])) assign(key, Object.fromEntries(next));
    }
    if (keywords.some((keyword) => Object.hasOwn(value, keyword))) {
      const assertion = referenceAssertion(value);
      const allOf = result['allOf'];
      if (allOf !== undefined && (!Array.isArray(allOf) || allOf.length === 0)) throw new SchemaParseError('allOf must contain schemas');
      assign('allOf', [...(allOf ?? []), assertion]);
      for (const keyword of keywords) delete result[keyword];
    }
    if (result !== value) assertDialect(value);
    visited.set(value, result);
    return result;
  }
  const document = walk(root) as Schema;
  const selected = walk(schema) as Schema;
  if (selected !== schema || document !== root) assertDialect(root);
  return { schema: selected, root: document };
}

function assertDialect(schema: Schema): void {
  const dialect = schema['$schema'];
  if (Object.hasOwn(schema, '$schema') && dialect !== draft202012 && dialect !== `${draft202012}#`) {
    throw new SchemaParseError('Artifact references require Draft 2020-12');
  }
}
