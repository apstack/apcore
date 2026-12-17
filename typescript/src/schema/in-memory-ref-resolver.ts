/**
 * Pure in-memory JSON Schema $ref resolver with zero filesystem I/O (0.35 Core).
 *
 * Portable across browsers, edge runtimes, and Node.js (zero node:* or YAML deps).
 */

import {
  SchemaCircularRefError,
  SchemaMaxDepthExceededError,
  SchemaNotFoundError,
} from '../errors.js';
import { deepCopy } from '../utils/index.js';

const ANNOTATION_KEYS = new Set([
  'title',
  'description',
  'default',
  'deprecated',
  'readOnly',
  'writeOnly',
  'examples',
  '$comment',
  'contentEncoding',
  'contentMediaType',
  'contentSchema',
]);
const CONTAINER_KEYS = new Set(['$schema', '$id', '$defs', 'definitions']);
// Draft 2020-12 §11: `unevaluated*` keywords must sit adjacent to `allOf` on the
// outer schema object so they observe annotations produced by the referenced schema.
const UNEVALUATED_KEYS = new Set(['unevaluatedProperties', 'unevaluatedItems']);

function combineObjectWithSiblings(
  target: Record<string, unknown>,
  resolvedSiblings: Record<string, unknown>,
): Record<string, unknown> {
  const hasAssertion = Object.keys(resolvedSiblings).some(
    (k) => !ANNOTATION_KEYS.has(k) && !CONTAINER_KEYS.has(k) && !k.startsWith('x-'),
  );
  if (!hasAssertion) {
    return { ...target, ...resolvedSiblings };
  }
  // Draft 2020-12 §8.2.3.1 & §11: keep container, annotation/extension, and `unevaluated*`
  // keywords on the outer object; only remaining assertion/applicator siblings form a second `allOf` branch.
  const combined: Record<string, unknown> = {};
  const otherSiblings: Record<string, unknown> = {};
  for (const [k, v] of Object.entries(resolvedSiblings)) {
    if (
      CONTAINER_KEYS.has(k) ||
      UNEVALUATED_KEYS.has(k) ||
      ANNOTATION_KEYS.has(k) ||
      k.startsWith('x-')
    ) {
      combined[k] = v;
    } else {
      otherSiblings[k] = v;
    }
  }
  combined['allOf'] = Object.keys(otherSiblings).length > 0 ? [target, otherSiblings] : [target];
  return combined;
}

function visitKey(docId: string, pointer: string): string {
  return JSON.stringify([docId, pointer]);
}

export class InMemoryRefResolver {
  private readonly _documents: Map<string, Record<string, unknown>> = new Map();
  private readonly _maxDepth: number;

  constructor(
    documents?: Readonly<Record<string, Record<string, unknown>>>,
    options?: { maxDepth?: number },
  ) {
    this._maxDepth = options?.maxDepth ?? 32;
    if (documents) {
      for (const [docId, doc] of Object.entries(documents)) {
        this._documents.set(docId, deepCopy(doc));
      }
    }
  }

  addDocument(docId: string, document: Record<string, unknown>): void {
    this._documents.set(docId, deepCopy(document));
  }

  resolve(schema: Record<string, unknown>): Record<string, unknown> | boolean {
    const root = deepCopy(schema);
    const rootDocId = typeof root['$id'] === 'string' && root['$id'] ? root['$id'] : '';
    const visited = new Set<string>([visitKey(rootDocId, '')]);
    if (rootDocId) visited.add(visitKey('', ''));
    return this._resolveNode(root, root, rootDocId, rootDocId, visited, 0) as Record<string, unknown> | boolean;
  }

  private _resolveNode(
    node: unknown,
    rootDoc: Record<string, unknown>,
    currentDocId: string,
    entryRootDocId: string,
    visited: Set<string>,
    depth: number,
  ): unknown {
    if (Array.isArray(node)) {
      for (let i = 0; i < node.length; i++) {
        const item = node[i];
        if (item !== null && typeof item === 'object' && !Array.isArray(item) && typeof (item as Record<string, unknown>)['$ref'] === 'string') {
          const rec = item as Record<string, unknown>;
          const refStr = rec['$ref'] as string;
          const siblings: Record<string, unknown> = {};
          for (const [k, v] of Object.entries(rec)) {
            if (k !== '$ref') siblings[k] = v;
          }
          node[i] = this._resolveRef(refStr, rootDoc, currentDocId, entryRootDocId, visited, depth, siblings, false);
        } else if (item !== null && typeof item === 'object') {
          this._resolveNode(item, rootDoc, currentDocId, entryRootDocId, visited, depth);
        }
      }
      return node;
    }
    if (node !== null && typeof node === 'object') {
      const rec = node as Record<string, unknown>;
      if (typeof rec['$ref'] === 'string') {
        const refStr = rec['$ref'];
        const siblings: Record<string, unknown> = {};
        for (const [k, v] of Object.entries(rec)) {
          if (k !== '$ref') siblings[k] = v;
        }
        return this._resolveRef(refStr, rootDoc, currentDocId, entryRootDocId, visited, depth, siblings, false);
      }
      for (const key of Object.keys(rec)) {
        const val = rec[key];
        if (val !== null && typeof val === 'object' && !Array.isArray(val) && typeof (val as Record<string, unknown>)['$ref'] === 'string') {
          const sub = val as Record<string, unknown>;
          const refStr = sub['$ref'] as string;
          const siblings: Record<string, unknown> = {};
          for (const [k, v] of Object.entries(sub)) {
            if (k !== '$ref') siblings[k] = v;
          }
          rec[key] = this._resolveRef(refStr, rootDoc, currentDocId, entryRootDocId, visited, depth, siblings, false);
        } else if (val !== null && typeof val === 'object') {
          this._resolveNode(val, rootDoc, currentDocId, entryRootDocId, visited, depth);
        }
      }
    }
    return node;
  }

  private _resolveRef(
    refString: string,
    rootDoc: Record<string, unknown>,
    currentDocId: string,
    entryRootDocId: string,
    visited: Set<string>,
    depth: number,
    siblings: Record<string, unknown>,
    fromRefChain: boolean,
  ): unknown {
    if (depth >= this._maxDepth) {
      throw new SchemaMaxDepthExceededError(
        `Maximum reference depth ${this._maxDepth} exceeded resolving: ${refString}`,
      );
    }

    const hashIdx = refString.indexOf('#');
    const docPart = hashIdx === -1 ? refString : refString.slice(0, hashIdx);
    const pointer = hashIdx === -1 ? '' : refString.slice(hashIdx + 1);

    let targetRoot: Record<string, unknown>;
    let targetDocId: string;
    if (!docPart) {
      targetRoot = rootDoc;
      targetDocId = currentDocId;
    } else if (this._documents.has(docPart)) {
      targetRoot = this._documents.get(docPart)!;
      targetDocId = docPart;
    } else if (rootDoc['$id'] === docPart) {
      targetRoot = rootDoc;
      targetDocId = docPart;
    } else {
      throw new SchemaNotFoundError(refString);
    }

    const hasSiblings = Object.keys(siblings).length > 0;
    const resolvedSiblings = hasSiblings
      ? (this._resolveNode(deepCopy(siblings), rootDoc, currentDocId, entryRootDocId, visited, depth) as Record<
          string,
          unknown
        >)
      : {};

    const key = visitKey(targetDocId, pointer);
    if (visited.has(key)) {
      // Direct alias cycles and recursive refs inside external documents cannot be
      // safely preserved as bare `#/...` pointers in the caller's root document.
      if (fromRefChain || targetDocId !== entryRootDocId) {
        throw new SchemaCircularRefError(refString);
      }
      return { $ref: pointer ? `#${pointer}` : '#', ...resolvedSiblings };
    }

    let target = deepCopy(this._navigatePointer(targetRoot, pointer, refString));
    const nextVisited = new Set(visited);
    nextVisited.add(key);

    if (target !== null && typeof target === 'object' && !Array.isArray(target) && typeof (target as Record<string, unknown>)['$ref'] === 'string') {
      const rec = target as Record<string, unknown>;
      const nestedRef = rec['$ref'] as string;
      const nestedSiblings: Record<string, unknown> = {};
      for (const [k, v] of Object.entries(rec)) {
        if (k !== '$ref') nestedSiblings[k] = v;
      }
      target = this._resolveRef(nestedRef, targetRoot, targetDocId, entryRootDocId, nextVisited, depth + 1, nestedSiblings, true);
    } else if (target !== null && typeof target === 'object') {
      this._resolveNode(target, targetRoot, targetDocId, entryRootDocId, nextVisited, depth + 1);
    }

    if (hasSiblings) {
      if (typeof target === 'boolean') {
        // Draft 2020-12: `allOf: [true, siblings]` is `siblings`; `allOf: [false, siblings]` is `false`.
        return target ? resolvedSiblings : false;
      }
      if (target !== null && typeof target === 'object' && !Array.isArray(target)) {
        return combineObjectWithSiblings(target as Record<string, unknown>, resolvedSiblings);
      }
    }
    return target;
  }

  private _navigatePointer(
    document: Record<string, unknown>,
    pointer: string,
    refString: string,
  ): unknown {
    if (!pointer) return document;
    let decoded: string;
    try {
      decoded = decodeURIComponent(pointer);
    } catch {
      throw new SchemaNotFoundError(refString);
    }
    const rawSegments = decoded.split('/');
    const segments = rawSegments[0] === '' ? rawSegments.slice(1) : rawSegments;
    let current: unknown = document;
    for (const rawSeg of segments) {
      const seg = rawSeg.replace(/~1/g, '/').replace(/~0/g, '~');
      if (Array.isArray(current) && /^(?:0|[1-9][0-9]*)$/.test(seg) && Object.hasOwn(current, seg)) {
        current = current[Number(seg)];
      } else if (current !== null && typeof current === 'object' && !Array.isArray(current) && Object.hasOwn(current, seg)) {
        current = (current as Record<string, unknown>)[seg];
      } else {
        throw new SchemaNotFoundError(`${refString} (segment '${seg}' not found)`);
      }
    }
    return current;
  }
}
