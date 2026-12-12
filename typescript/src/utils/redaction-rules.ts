/**
 * In-memory data redaction rules.
 */

import { InvalidInputError } from '../errors.js';
import { matchGlob } from './pattern.js';

// `matchGlob` (Algorithm A25, PROTOCOL_SPEC 9.2.3) is the matcher for
// sensitive_keys glob entries; `matchPattern` (A08) is deliberately NOT used
// here — it matches module IDs and has no `?`.

/**
 * Default sensitive field patterns (Issue #45 §3 — canonical superset
 * promoted from #43 §5). Used when no `redaction.sensitive_keys`
 * (canonical) / `redaction.field_patterns` (legacy) is configured.
 * Wildcards follow apcore's `matchPattern` semantics (segment-aware globs).
 *
 * Aligned with apcore-python's authoritative list (Python is the canonical
 * superset because broader default redaction is safer than narrower).
 * `apiKey` is kept alongside `api_key` / `apikey` for camelCase parity
 * because TypeScript's `matchPattern` is case-sensitive.
 */
/**
 * Maximum recursion depth for nested redaction. Matches the spec's schema
 * validation depth limit (32) so the redactor can never run away on a
 * deeply-nested or cyclic structure.
 */
const MAX_REDACTION_DEPTH = 32;

export const DEFAULT_REDACTION_FIELD_PATTERNS: readonly string[] = [
  '_secret_*',
  'password',
  'passwd',
  'secret',
  'token',
  'api_key',
  'apikey',
  'apiKey',
  'access_key',
  'private_key',
  'authorization',
  'auth',
  'credential',
  'cookie',
  'session',
  'bearer',
];

// ---------------------------------------------------------------------------
// RedactionConfig
// ---------------------------------------------------------------------------

const PROTECTED_LOG_FIELDS = new Set([
  'trace_id',
  'caller_id',
  'target_id',
  'module_id',
  'span_id',
]);

/**
 * Normalize a field name for substring matching: lowercase + collapse
 * hyphens / spaces to underscores. Mirrors apcore-python's
 * `_normalize_key_for_match` so `X-API-Key` matches `api_key`.
 */
function _normalizeKeyForMatch(s: string): string {
  return s.toLowerCase().replace(/[- ]/g, '_');
}

/**
 * Compact normalization: lowercase with hyphen / underscore / space
 * stripped entirely. Mirrors apcore-python's `_compact_for_match` so
 * camelCase keys like `AccessKey` substring-match the `access_key` pattern
 * (D-54 canonical default expectation).
 */
function _compactKeyForMatch(s: string): string {
  return s.toLowerCase().replace(/[-_ ]/g, '');
}

// `_globToRegExp` was removed in v1.37.0. It translated a sensitive_keys entry
// into a RegExp and passed `[...]` through VERBATIM, so `[!p]` meant "`!` or
// `p`" instead of "not `p`": `[!p]assword` redacted `password` — the one field
// the other two SDKs deliberately exclude — and leaked `bassword`, which they
// catch. The meaning was inverted, not merely weakened (#117 section 1).
// PROTOCOL_SPEC 9.2.3 makes `[` a literal and 10.6.1 routes such an entry
// through the substring branch instead, so it is inert rather than backwards.
// Use `matchGlob` (Algorithm A25) from utils/pattern.

/**
 * Compile `obs.redaction.regex_patterns` once, reporting the entries that will not.
 *
 * PROTOCOL_SPEC §10.6.1 requirement 4: a pattern the engine cannot compile
 * **MUST NOT** be discarded in silence. It was — the original code substituted
 * `/(?!)/`, a regular expression that can never match, and said nothing, so an
 * operator-authored redaction rule that redacts nothing looked exactly like one
 * that works. On this surface that difference is credentials in plaintext
 * (#117 §2). JavaScript is the engine that rejects the inline `(?i)` flag,
 * which the other two accept, so this fires on portable-looking patterns rather
 * than only on malformed ones.
 *
 * Requirement 5 is why this is a batch function holding no module state.
 * Compilation belongs at the point the *configuration* is read, and the
 * de-duplication that keeps the diagnostic to one line **MUST NOT outlive that
 * configuration**. The `Set` this replaced was module-level and never cleared,
 * so the SECOND configuration carrying the same broken pattern was told
 * nothing: the reload case and the multi-tenant case, which are the two where
 * an operator most needs telling.
 *
 * Already-compiled patterns pass through, so nothing is recompiled per record.
 *
 * @returns The compiled patterns, and `[pattern, message]` for each rejected one.
 */
function compileValuePatterns(
  patterns: readonly (RegExp | string)[],
): { compiled: RegExp[]; invalid: [string, string][] } {
  const compiled: RegExp[] = [];
  const invalid: [string, string][] = [];
  const reported = new Set<string>();
  for (const pattern of patterns) {
    if (pattern instanceof RegExp) {
      compiled.push(pattern);
      continue;
    }
    if (!pattern) continue;
    try {
      compiled.push(new RegExp(pattern, 'i'));
    } catch (err) {
      invalid.push([pattern, String(err)]);
      if (!reported.has(pattern)) {
        reported.add(pattern);
        console.warn(
          `[apcore] obs.redaction.regex_patterns entry ${JSON.stringify(pattern)} does not ` +
            `compile and will redact nothing: ${String(err)}. Patterns should stay inside the ` +
            `portable subset (no lookaround, no backreferences, no inline (?i) flags) — see ` +
            `PROTOCOL_SPEC 9.2.3 requirement 6.`,
        );
      }
    }
  }
  return { compiled, invalid };
}

const DEFAULT_MAX_REGEX_SCAN_LENGTH = 65_536;

function isRegexScanLength(value: unknown): value is number {
  return typeof value === 'number' && Number.isSafeInteger(value) && value >= 0;
}

/**
 * Field and value rules for in-memory redaction.
 * Applied in addition to schema-level x-sensitive annotations.
 */
export class RedactionConfig {
  readonly fieldPatterns: readonly string[];

  /**
   * `regex_patterns`, compiled ONCE at construction (§10.6.1 requirement 5).
   *
   * String entries passed to the constructor are compiled here, so this is
   * always `RegExp[]` however the patterns arrived. Compiling per record was
   * the previous behaviour on the programmatic path, and it is what made the
   * requirement-4 diagnostic need a process-global set to stay quiet.
   */
  readonly valuePatterns: readonly RegExp[];

  /** `[pattern, engine message]` for every entry that did not compile. */
  readonly invalidValuePatterns: readonly (readonly [string, string])[];

  readonly replacement: string;
  readonly maxRegexScanLength: number;

  constructor(
    options: {
      fieldPatterns?: string[];
      valuePatterns?: (RegExp | string)[];
      replacement?: string;
      /** Maximum UTF-8 bytes passed to a regex. Longer strings are redacted wholesale. */
      maxRegexScanLength?: number;
    } = {},
  ) {
    this.fieldPatterns = options.fieldPatterns ?? [];
    const { compiled, invalid } = compileValuePatterns(options.valuePatterns ?? []);
    this.valuePatterns = compiled;
    this.invalidValuePatterns = invalid;
    this.replacement = options.replacement ?? '***REDACTED***';
    this.maxRegexScanLength = options.maxRegexScanLength ?? DEFAULT_MAX_REGEX_SCAN_LENGTH;
    if (!isRegexScanLength(this.maxRegexScanLength)) {
      throw new InvalidInputError('Maximum regex scan length must be a non-negative safe integer');
    }
  }

  /**
   * Default redaction config so callers that don't supply one still get the
   * standard sensitive-key redaction (`_secret_*`, password, token, …).
   * Mirrors apcore-python's `RedactionConfig.default()`.
   */
  static default(): RedactionConfig {
    return new RedactionConfig({ fieldPatterns: [...DEFAULT_REDACTION_FIELD_PATTERNS] });
  }

  /** Apply redaction rules to a flat object of field name → value. */
  apply(obj: Record<string, unknown>): Record<string, unknown> {
    const result: Record<string, unknown> = {};
    for (const [k, v] of Object.entries(obj)) {
      if (this._shouldRedact(k, v)) {
        result[k] = this.replacement;
      } else {
        result[k] = v;
      }
    }
    return result;
  }

  /**
   * Recursively redact a value: any key matching a sensitive-key pattern is
   * replaced; nested objects and arrays are descended (depth-bounded). Mirrors
   * apcore-python's `_redact_secrets_recursive`.
   */
  redact(value: unknown, depth: number = 0): unknown {
    if (typeof value === 'string' && this._valueMatches(value)) return this.replacement;
    return this._redactTree(value, depth, new Set());
  }

  private _redactTree(value: unknown, depth: number, parents: ReadonlySet<object>): unknown {
    if (value === null || typeof value !== 'object') return value;
    if (parents.has(value)) return '[Circular]';
    if (depth > MAX_REDACTION_DEPTH) return this.replacement;
    const ancestors = new Set(parents).add(value);
    if (Array.isArray(value)) {
      return value.map((item) =>
        // A string ELEMENT is matched against `regex_patterns` at its own
        // position. It used to be handed straight back to `redact`, which only
        // ever consults the value rule from inside `_shouldRedact` — and that
        // needs a field name an array element does not have. So a secret in a
        // list was returned in plaintext here while apcore-python
        // (`_redact_in_list`) and apcore-rust (`redact_inner(item, None)`)
        // both replaced it. Found by the fixture case added for §10.6.1
        // requirement 2, which is the requirement's other half: containers are
        // descended into, so declining to STRINGIFY a container must not turn
        // into skipping what is inside it.
        typeof item === 'string' && this._valueMatches(item)
          ? this.replacement
          : this._redactTree(item, depth + 1, ancestors),
      );
    }
    return Object.fromEntries(
      Object.entries(value).map(([key, item]) => {
        const redacted = this._shouldRedact(key, item);
        return [key, redacted ? this.replacement : this._redactTree(item, depth + 1, ancestors)];
      }),
    );
  }

  private _shouldRedact(fieldName: string, value: unknown): boolean {
    if (PROTECTED_LOG_FIELDS.has(fieldName)) return false;
    return this._matchesFieldName(fieldName) || (typeof value === 'string' && this._valueMatches(value));
  }

  private _matchesFieldName(fieldName: string): boolean {
    const lowerKey = fieldName.toLowerCase();
    const normKey = _normalizeKeyForMatch(fieldName);
    const compactKey = _compactKeyForMatch(fieldName);
    for (const pattern of this.fieldPatterns) {
      if (!pattern) continue;
      const lowerPat = pattern.toLowerCase();
      // PROTOCOL_SPEC 10.6.1: an entry containing `*` or `?` is a glob-dialect
      // pattern (A25, anchored to the whole name); anything else is a
      // substring. `[` is NOT a trigger — brackets are literals under A25
      // (9.2.3 requirement 4), and reading them as a character class is what
      // inverted `[!p]assword` here (#117). The case fold is applied to BOTH
      // sides, which is the half apcore-rust was missing.
      const isGlob = lowerPat.includes('*') || lowerPat.includes('?');
      if (isGlob) {
        if (matchGlob(lowerPat, lowerKey)) return true;
      } else {
        // Plain case-insensitive substring match with hyphen/space ↔ underscore
        // equivalence (apcore-python behavioral parity).
        const normPat = _normalizeKeyForMatch(pattern);
        if (normKey.includes(normPat)) return true;
        // Also try the compact (separator-stripped) form so that camelCase
        // keys like "AccessKey" match the "access_key" canonical pattern.
        const compactPat = _compactKeyForMatch(pattern);
        if (compactKey.includes(compactPat)) return true;
      }
    }

    return false;
  }

  /**
   * The `regex_patterns` rule, for a value already known to be a string.
   *
   * PROTOCOL_SPEC §10.6.1 requirement 2: the rule applies to STRING values
   * only, and a non-string value **MUST NOT** be converted to a string in
   * order to test it — the three host languages render one non-string value
   * three different ways, so a rule defined over the rendering is three rules.
   * apcore-python's log-emission path did convert, and answered
   * `***REDACTED***` for `amount: 42` where its own capture path answered `42`.
   *
   * Separate from `_shouldRedact` because it is reached from two places: a
   * named field, and an array ELEMENT, which has no name to check against
   * `sensitive_keys` but is still a value.
   *
   * §9.2.3 requirement 6a: an UNANCHORED, case-insensitive search. The
   * patterns are compiled at construction (§10.6.1 requirement 5), so this
   * costs no compile per record.
   */
  private _valueMatches(value: string): boolean {
    if (this.valuePatterns.length === 0) return false;
    if (exceedsUtf8ByteLength(value, this.maxRegexScanLength)) return true;
    for (const re of this.valuePatterns) {
      if (re.test(value)) return true;
    }
    return false;
  }
}

/** In-memory rules shared by execution capture and host logging. */
export type RedactionRules = Pick<RedactionConfig, 'apply' | 'redact' | 'replacement' | 'valuePatterns' | 'maxRegexScanLength'>;

export interface RedactionRuleOptions {
  sensitiveKeys?: readonly string[];
  regexPatterns?: readonly (RegExp | string)[];
  replacement?: string;
  maxRegexScanLength?: number;
}

/** Build redaction rules from values supplied by the caller. */
export function createRedactionRules(options: RedactionRuleOptions = {}): RedactionRules {
  return new RedactionConfig({
    fieldPatterns: [...(options.sensitiveKeys ?? DEFAULT_REDACTION_FIELD_PATTERNS)],
    valuePatterns: [...(options.regexPatterns ?? [])],
    replacement: options.replacement,
    maxRegexScanLength: options.maxRegexScanLength,
  });
}

function exceedsUtf8ByteLength(value: string, limit: number): boolean {
  // UTF-8 uses between one and three bytes per UTF-16 code unit, including
  // surrogate pairs and isolated surrogates represented as replacement characters.
  if (value.length > limit) return true;
  if (value.length * 3 <= limit) return false;
  let bytes = 0;
  for (const character of value) {
    const codePoint = character.codePointAt(0)!;
    bytes += codePoint < 0x80 ? 1 : codePoint < 0x800 ? 2 : codePoint < 0x10000 ? 3 : 4;
    if (bytes > limit) return true;
  }
  return false;
}
