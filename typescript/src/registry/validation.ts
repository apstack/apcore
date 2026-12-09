/**
 * Module validation and ID conflict detection for the registry system.
 *
 * In TypeScript, modules use TypeBox TSchema (which are plain objects) instead of
 * Pydantic BaseModel classes. Duck-type checks validate that the module has
 * inputSchema, outputSchema, description, and execute.
 */

/** The type of conflict detected. */
export type ConflictType = 'duplicate_id' | 'reserved_word' | 'case_collision';

/** The severity of a conflict. */
export type ConflictSeverity = 'error' | 'warning';

/** Result of an ID conflict check. */
export interface ConflictResult {
  readonly type: ConflictType;
  readonly severity: ConflictSeverity;
  readonly message: string;
}

/**
 * Check if a new module ID conflicts with existing IDs or reserved words (Algorithm A03).
 */
export function detectIdConflicts(
  newId: string,
  existingIds: ReadonlySet<string>,
  reservedWords: ReadonlySet<string>,
  lowercaseMap?: ReadonlyMap<string, string>,
): ConflictResult | null {
  if (existingIds.has(newId)) {
    return {
      type: 'duplicate_id',
      severity: 'error',
      message: `Module ID '${newId}' is already registered`,
    };
  }

  const firstSegment = newId.split('.')[0];
  if (reservedWords.has(firstSegment)) {
    return {
      type: 'reserved_word',
      severity: 'error',
      message: `Module ID '${newId}' contains reserved word '${firstSegment}'`,
    };
  }

  const normalizedNew = newId.toLowerCase();
  if (lowercaseMap != null) {
    const existing = lowercaseMap.get(normalizedNew);
    if (existing != null && existing !== newId) {
      return {
        type: 'case_collision',
        severity: 'warning',
        message: `Module ID '${newId}' has a case collision with existing '${existing}'`,
      };
    }
  } else {
    for (const existingId of existingIds) {
      if (existingId.toLowerCase() === normalizedNew && existingId !== newId) {
        return {
          type: 'case_collision',
          severity: 'warning',
          message: `Module ID '${newId}' has a case collision with existing '${existingId}'`,
        };
      }
    }
  }

  return null;
}

export function validateModule(
  moduleOrClass: unknown,
  { requireMetadata = true, allowStaticSchemas = true } = {},
): string[] {
  if (moduleOrClass === null || (typeof moduleOrClass !== 'object' && typeof moduleOrClass !== 'function')) {
    return ['Module must be an object'];
  }
  const errors: string[] = [];
  const obj = moduleOrClass as Record<string, unknown>;
  const moduleConstructor = allowStaticSchemas
    ? obj.constructor as unknown as Record<string, unknown>
    : undefined;

  // Check inputSchema
  const inputSchema = obj['inputSchema'] ?? moduleConstructor?.['inputSchema'];
  if ((inputSchema == null && requireMetadata) ||
      (inputSchema != null && (typeof inputSchema !== 'object' || Array.isArray(inputSchema)))) {
    errors.push('Missing or invalid inputSchema: must be a TSchema object');
  }

  // Check outputSchema
  const outputSchema = obj['outputSchema'] ?? moduleConstructor?.['outputSchema'];
  if ((outputSchema == null && requireMetadata) ||
      (outputSchema != null && (typeof outputSchema !== 'object' || Array.isArray(outputSchema)))) {
    errors.push('Missing or invalid outputSchema: must be a TSchema object');
  }

  // Check description
  const description = obj['description'];
  if ((description == null && requireMetadata) ||
      (description != null && (typeof description !== 'string' || description.length === 0))) {
    errors.push('Missing or empty description');
  }

  // Check execute
  const execute = obj['execute'];
  if (execute == null || typeof execute !== 'function') {
    errors.push('Missing execute method');
  }

  return errors;
}
