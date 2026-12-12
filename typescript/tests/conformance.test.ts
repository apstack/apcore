/**
 * Cross-language conformance tests driven by canonical JSON fixtures.
 *
 * Fixture source: apcore/conformance/fixtures/*.json (single source of truth).
 *
 * Fixture discovery order:
 *   1. CONFORMANCE_SPEC_REPO env var (explicit override)
 *   2. Sibling ../apcore/ directory (standard workspace layout & CI)
 */

import { AllowAllAuthorizer as LocalTestAuthorizer } from '../src/authorizer.js';
import { NoopAuditSink as LocalTestAuditSink } from '../src/audit.js';
import { describe, it, expect, beforeEach, vi } from 'vitest';
import * as fs from 'node:fs';
import * as path from 'node:path';
import * as yaml from 'js-yaml';
import { normalizeToCanonicalId } from '../src/utils/normalize.js';
import { matchPattern, matchGlob, calculateSpecificity } from '../src/utils/pattern.js';
import {
  ExecutionStrategy,
  PipelineEngine,
  PipelineStepError,
  PipelineStepNotFoundError,
} from '../src/pipeline.js';
import type { Step, StepResult, PipelineContext, PipelineState } from '../src/pipeline.js';
import { AllowAllAuthorizer, CallbackAuthorizer } from '../src/authorizer.js';
import { InMemoryAuditSink } from '../src/audit.js';
import { Context, createIdentity } from '../src/context.js';
import { negotiateVersion } from '../src/version.js';
import { ErrorCodeRegistry } from '../src/error-code-registry.js';
import { ErrorCodes } from '../src/errors.js';
import { guardCallChain } from '../src/utils/call-chain.js';
import {
  // CallDepthExceededError / CallFrequencyExceededError stay: the call_chain
  // positive cases probe the limit boundary with them. CircularCallError is
  // gone with CALL_CHAIN_ERROR_MAP — `CIRCULAR_CALL` is now asserted as a wire
  // code through the SDK's own registry, not as a class (apcore#93).
  CallDepthExceededError,
  CallFrequencyExceededError,
  ApprovalDeniedError,
  ApprovalError,
  ApprovalPendingError,
  ApprovalTimeoutError,
  ContextBindingError,
} from '../src/errors.js';
import { CancelToken } from '../src/cancel.js';
import { jsonSchemaToTypeBox, contentHashAsync } from '../src/schema/loader-pure.js';
import { InMemoryRefResolver } from '../src/schema/in-memory-ref-resolver.js';
import { SchemaValidator } from '../src/schema/validator.js';
import type { TSchema } from '@sinclair/typebox';
import { deepMergeChunk } from '../src/executor.js';
import { APCore as CoreProfile, Registry as CoreRegistry } from '../src/core.js';
import { ExecutionPolicy, PolicyRule } from '../src/policy.js';
import {
  createAnnotations,
  annotationsToJSON,
  annotationsFromJSON,
} from '../src/module.js';
import { BuiltinApprovalGate, buildStandardStrategy } from '../src/builtin-steps.js';
import { AutoApproveHandler, InMemoryGovernedApprovalHandler, type ApprovalResult } from '../src/approval.js';
import { parseDependencies } from '../src/registry/metadata-pure.js';
import { ModuleIdConflictError } from '../src/errors.js';
import {
  CircuitBreakerWrapper,
  resolveSubscriberType,
  CircuitState,
  FileSubscriber,
  StdoutSubscriber,
  FilterSubscriber,
} from './legacy-events/index.js';
import type { EventSubscriber } from './legacy-events/index.js';
import { ModuleReloadConflictError } from '../src/errors.js';
import { EventEmitter } from './legacy-events/index.js';
import {
  MiddlewareManager,
  isAsyncHandler,
} from '../src/middleware/index.js';
import { Executor } from '../src/executor.js';
import { Registry } from '../src/registry/registry.js';
import { APCore } from './fixtures/node-host.js';
import { FunctionModule } from '../src/decorator.js';
import { Type } from '@sinclair/typebox';
import { ModuleError } from '../src/errors.js';
import { ErrorHistory, computeErrorFingerprint as computeFingerprint, normalizeErrorMessage as normalizeMessage } from '../src/perception/error-history.js';
import { RedactionConfig } from '../src/utils/redaction-rules.js';
import { DEFAULT_REDACTION_FIELD_PATTERNS } from '../src/utils/redaction-rules.js';
import { TraceContext } from '../src/trace-context.js';
import { findFixturesRoot, findSchemasRoot } from './spec-repo.js';

// ---------------------------------------------------------------------------
// Fixture discovery
// ---------------------------------------------------------------------------

const FIXTURES_ROOT = findFixturesRoot();

const SCHEMAS_ROOT = findSchemasRoot();

function loadFixture(name: string): any {
  const fullPath = path.join(FIXTURES_ROOT, `${name}.json`);
  return JSON.parse(fs.readFileSync(fullPath, 'utf-8'));
}

function loadSchema(name: string): Record<string, unknown> {
  const fullPath = path.join(SCHEMAS_ROOT, `${name}.schema.json`);
  return JSON.parse(fs.readFileSync(fullPath, 'utf-8'));
}

// ---------------------------------------------------------------------------
// Wire-code assertions (apcore#92)
// ---------------------------------------------------------------------------
//
// A fixture's `expected_error` / `error_code` is a WIRE CODE, not a class name.
// Asserting the class (`toThrow(ErrorCodeCollisionError)`) is green whatever the
// fixture says — mutating the declared code left every suite green on all three
// SDKs — and it is unwritable in apcore-rust, which has no error classes at all,
// only `ErrorCode` variants. So the declared value must reach `error.code`.
//
// The membership set below is the SDK's OWN canonical registry, deliberately not
// a driver-local translation table: apcore-typescript#34 item 2 is the record of
// what a private map in this file costs — it papered over four config fields the
// SDK could not actually read.

/** Wire codes this SDK recognises, read off the SDK's own registry. */
const SDK_WIRE_CODES: ReadonlySet<string> = new Set<string>(Object.values(ErrorCodes));

/**
 * Fixture expectations that are deliberately NOT wire codes.
 *
 * `version_negotiation`'s `invalid_version_error` documents its own value
 * inline: "language-specific: ValueError in Python, Error in TS, ParseError in
 * Rust". apcore has no `PARSE_ERROR` code, so the discriminating assertion is
 * the inverse of a wire-code check — a native Error that is *not* a ModuleError.
 * Anything else unrecognised is a hard failure, never a skipped branch.
 *
 * `call_chain`'s `INVALID_LIMIT` used to be listed here for the same reason, and
 * is NOT any more. Spec v1.49.0 decision D-84 closed divergence T-B-005: all
 * three SDKs now raise the typed error with `GENERAL_INVALID_INPUT`, because a
 * builtin `ValueError` / bare `Error` is catchable by no cross-language caller
 * and carries no code from the registry. The fixture now spells that wire code
 * directly, so no alias is needed — exempting it instead would have kept
 * asserting the very defect D-84 fixed.
 */
const NON_WIRE_EXPECTATIONS: ReadonlySet<string> = new Set(['PARSE_ERROR']);

/** Run `fn`, returning what it threw, or `null` when it completed. */
function captureThrow(fn: () => unknown): unknown {
  try {
    fn();
    return null;
  } catch (e) {
    return e;
  }
}

/**
 * Assert that `thrown` is the failure the fixture declared, by wire code.
 *
 * An expectation this driver does not recognise is a hard failure naming the
 * case and the unknown value — the `pipeline_failfast_config` "teach the driver,
 * do not skip it" pattern. A skipped branch turns a wrong fixture value into a
 * passing test and makes the driver's literal, not the fixture, the contract.
 */
function assertWireCode(caseId: string, expectedError: unknown, thrown: unknown): void {
  if (typeof expectedError !== 'string') {
    throw new Error(
      `conformance driver: case '${caseId}' declares a non-string error expectation ` +
        `${JSON.stringify(expectedError)}. Teach the driver, do not skip it.`,
    );
  }
  if (!(thrown instanceof Error)) {
    throw new Error(
      `conformance driver: case '${caseId}' expects ${expectedError} to be raised, ` +
        `but nothing was thrown (got ${JSON.stringify(thrown)}).`,
    );
  }
  if (NON_WIRE_EXPECTATIONS.has(expectedError)) {
    expect(thrown).not.toBeInstanceOf(ModuleError);
    return;
  }
  if (!SDK_WIRE_CODES.has(expectedError)) {
    throw new Error(
      `conformance driver: case '${caseId}' declares error expectation ` +
        `'${expectedError}', which is neither a member of the SDK's ErrorCodes ` +
        `registry nor a documented non-wire expectation ` +
        `(${[...NON_WIRE_EXPECTATIONS].join(', ')}). Teach the driver, do not skip it.`,
    );
  }
  expect(thrown).toBeInstanceOf(ModuleError);
  expect((thrown as ModuleError).code).toBe(expectedError);
}

/** Structural equality, for expectations the fixture states as a boolean. */
function deepEq(a: unknown, b: unknown): boolean {
  return JSON.stringify(a) === JSON.stringify(b);
}

/**
 * Top-level keys of a fixture case that state an expectation, for diagnostics.
 *
 * The `expected` prefix is the whole rule. A bare top-level `error_code` is an
 * INPUT — in `error_codes.json` it is the code being registered — and naming it
 * as an expectation is what let six cases read as covered when they were not.
 */
function expectationKeys(tc: Record<string, unknown>): string[] {
  return Object.keys(tc)
    .filter((k) => k === 'expected' || k.startsWith('expected_'))
    .sort();
}

describe('apcore Conformance Suite (TypeScript)', () => {
  // --- 1. ID Normalization (A02) ---
  const normalizeFixture = loadFixture('normalize_id');
  describe('ID Normalization (Algorithm A02)', () => {
    normalizeFixture.test_cases.forEach((tc: any) => {
      it(tc.id, () => {
        if (tc.expected_error) {
          expect(() => normalizeToCanonicalId(tc.local_id, tc.language))
            .toThrow(`Normalized ID '${tc.expected_normalized}'`);
          return;
        }
        expect(normalizeToCanonicalId(tc.local_id, tc.language)).toBe(tc.expected);
      });
    });
  });

  // --- 2. Pattern Matching (A09) ---
  const patternFixture = loadFixture('pattern_matching');
  describe('Module-ID Pattern Matching (Algorithm A08)', () => {
    patternFixture.test_cases.forEach((tc: any) => {
      it(tc.id, () => {
        expect(matchPattern(tc.pattern, tc.value)).toBe(tc.expected);
      });
    });
  });

  // --- 2b. Glob Matching (A25) — PROTOCOL_SPEC 9.2.3 (#116, #117) ---
  //
  // The matcher for every glob-dialect pattern-valued value EXCEPT module-ID
  // matching: `bindings.pattern`, `obs.redaction.sensitive_keys` glob entries,
  // event patterns, and `path_filter`. Kept in its own fixture rather than
  // folded into `pattern_matching` on purpose — 9.2.3 requirement 5 states why
  // the two algorithms are separate, and one shared fixture would hide it.
  const globFixture = loadFixture('glob_matching');
  describe('Glob Matching (Algorithm A25)', () => {
    globFixture.test_cases.forEach((tc: any) => {
      it(tc.id, () => {
        expect(matchGlob(tc.pattern, tc.value)).toBe(tc.expected);
      });
    });

    // 9.2.3 requirement 2: every string is a valid pattern, so there is no
    // parse phase. Pinned separately because the failure it guards is a THROW,
    // not a wrong boolean — `glob::Pattern` rejects `a[b` and `a**b`.
    it('never throws, whatever the pattern', () => {
      for (const pattern of ['a[b', 'a**b', '[!', '{a,b}', '\\', '***', '[]', '?']) {
        for (const value of ['', 'a', 'a[b', 'executor.email.send']) {
          expect(() => matchGlob(pattern, value)).not.toThrow();
        }
      }
    });
  });

  // --- 5. Version Negotiation (A14) ---
  const versionFixture = loadFixture('version_negotiation');
  describe('Version Negotiation (Algorithm A14)', () => {
    versionFixture.test_cases.forEach((tc: any) => {
      it(tc.id, () => {
        // apcore#92: this branched on `tc.expected_error` being truthy and then
        // asserted `.toThrow()` with no argument — "something threw", the
        // weakest assertion available, satisfied by any error at all and by
        // every wrong wire code. The declared value now reaches `error.code`.
        if (tc.expected_error !== undefined) {
          assertWireCode(tc.id, tc.expected_error, captureThrow(() => negotiateVersion(tc.declared, tc.sdk)));
        } else {
          expect(negotiateVersion(tc.declared, tc.sdk)).toBe(tc.expected);
        }
      });
    });
  });

  // --- 6. Call Chain Safety (A20) ---
  const callChainFixture = loadFixture('call_chain');
  describe('Call Chain Safety (Algorithm A20)', () => {
    /** Invoke the guard with this case's limits, overriding any of them. */
    const callGuard = (
      tc: any,
      chain: readonly string[],
      overrides: { maxCallDepth?: number; maxModuleRepeat?: number } = {},
    ): void =>
      guardCallChain(
        tc.module_id,
        chain,
        overrides.maxCallDepth ?? tc.max_call_depth,
        overrides.maxModuleRepeat ?? tc.max_module_repeat,
      );

    callChainFixture.test_cases.forEach((tc: any) => {
      it(tc.id, () => {
        // apcore#93: the negative half dispatched through a driver-local
        // `CALL_CHAIN_ERROR_MAP` and asserted the CLASS, so a fixture value the
        // map did not know became `toThrow(undefined)` — "something threw",
        // satisfied by every wrong code. The declared value now reaches
        // `error.code` through the SDK's own registry (apcore-typescript#34
        // item 2: a private translation table in this file is what let four
        // unreadable config fields look covered).
        if (tc.expected_error !== undefined) {
          assertWireCode(tc.id, tc.expected_error, captureThrow(() => callGuard(tc, tc.call_chain)));
          return;
        }
        if (tc.expected !== 'ok') {
          throw new Error(
            `conformance driver: case '${tc.id}' states an expectation the driver does ` +
              `not recognise (${JSON.stringify(expectationKeys(tc))} => ` +
              `${JSON.stringify(tc.expected)}). Teach the driver, do not skip it.`,
          );
        }

        // Positive case. apcore#93: the whole assertion was `.not.toThrow()`,
        // which a `guardCallChain` that returned immediately also satisfies —
        // the fixture's own `driver_contract.positive_cases_need_a_post_condition`
        // names this shape. Assert what is observably true after a guard that
        // ACCEPTED the chain.
        const chain = [...tc.call_chain];
        expect(callGuard(tc, chain)).toBeUndefined();
        expect(chain).toEqual(tc.call_chain); // MUST NOT mutate the caller's chain

        // Boundary probe: the guard accepted this chain because it is WITHIN the
        // limits, not because it inspects nothing. Re-run with the one limit the
        // chain sits under tightened by one and require the matching rejection.
        // Skipped where the chain cannot be pushed over a LEGAL limit
        // (empty_chain, single_element — max_* < 1 is itself invalid input).
        const depth = chain.length;
        if (depth >= 2) {
          expect(() => callGuard(tc, chain, { maxCallDepth: depth - 1 })).toThrow(
            CallDepthExceededError,
          );
        }
        const repeats = chain.filter((id: string) => id === tc.module_id).length;
        if (repeats >= 2) {
          expect(() => callGuard(tc, chain, { maxModuleRepeat: repeats - 1 })).toThrow(
            CallFrequencyExceededError,
          );
        }
      });
    });
  });

  // --- 7. Error Code Collision (A17) ---
  const errorCodeFixture = loadFixture('error_codes');
  describe('Error Code Collision (Algorithm A17)', () => {
    errorCodeFixture.test_cases.forEach((tc: any) => {
      it(tc.id, () => {
        const registry = new ErrorCodeRegistry();
        // Codes this case registers, read off the fixture so the post-condition
        // below stays fixture-driven rather than a hardcoded literal.
        const registeredCodes: string[] = [];
        const owned = new Map<string, string[]>();

        const run = () => {
          const doRegister = (moduleId: string, code: string) => {
            registry.register(moduleId, new Set([code]));
            registeredCodes.push(code);
            owned.set(moduleId, [...(owned.get(moduleId) ?? []), code]);
          };
          if (tc.action === 'register') {
            doRegister(tc.module_id, tc.error_code);
          } else if (tc.action === 'register_sequence') {
            for (const step of tc.steps) doRegister(step.module_id, step.error_code);
          } else if (tc.action === 'register_unregister_register') {
            for (const step of tc.steps) {
              if (step.action === 'register') {
                doRegister(step.module_id, step.error_code);
              } else if (step.action === 'unregister') {
                const released = owned.get(step.module_id) ?? [];
                registry.unregister(step.module_id);
                owned.delete(step.module_id);
                // Observable post-condition on the unregister itself: the
                // released codes must actually leave the registry, otherwise
                // "unregister allows reuse" is proven by the reuse alone and an
                // unregister() that did nothing would still look correct.
                for (const code of released) {
                  expect(registry.allCodes.has(code)).toBe(false);
                }
              } else {
                throw new Error(
                  `conformance driver: case '${tc.id}' has a step action ` +
                    `${JSON.stringify(step.action)} the driver does not recognise. ` +
                    `Teach the driver, do not skip it.`,
                );
              }
            }
          } else {
            throw new Error(
              `conformance driver: case '${tc.id}' has action ${JSON.stringify(tc.action)} ` +
                `the driver does not recognise. Teach the driver, do not skip it.`,
            );
          }
        };

        // apcore#92: the old driver branched on `expected_error` being PRESENT
        // and then asserted the class `ErrorCodeCollisionError` — never the wire
        // code the fixture declares — while every `expected: "ok"` case asserted
        // nothing at all and was satisfied by a register() that did nothing.
        if (tc.expected_error !== undefined) {
          assertWireCode(tc.id, tc.expected_error, captureThrow(run));
        } else if (tc.expected === 'ok') {
          run();
          // Observable post-condition: an accepted registration is queryable.
          expect(registeredCodes.length).toBeGreaterThan(0);
          for (const code of registeredCodes) {
            expect(registry.allCodes.has(code)).toBe(true);
          }
        } else {
          throw new Error(
            `conformance driver: case '${tc.id}' states an expectation the driver does ` +
              `not recognise (${JSON.stringify(expectationKeys(tc))} => ` +
              `${JSON.stringify(tc.expected)}). Teach the driver, do not skip it.`,
          );
        }
      });
    });
  });

  // --- 9. Context Serialization ---
  const ctxSerFixture = loadFixture('context_serialization');
  describe('Context Serialization', () => {
    const standardCases = ctxSerFixture.test_cases.filter((tc: any) => !tc.sub_cases);
    const subCaseEntries = ctxSerFixture.test_cases.filter((tc: any) => tc.sub_cases);

    standardCases.forEach((tc: any) => {
      it(tc.id, () => {
        const input = tc.input;
        const expected = tc.expected;

        if (tc.id === 'deserialization_round_trip') {
          const ctx = Context.deserialize(input as Record<string, unknown>);
          expect(ctx.traceId).toBe(expected.trace_id);
          expect(ctx.callerId).toBe(expected.caller_id);
          expect(ctx.callChain).toEqual(expected.call_chain);
          if (expected.identity_id != null) {
            expect(ctx.identity).not.toBeNull();
            expect(ctx.identity!.id).toBe(expected.identity_id);
            expect(ctx.identity!.type).toBe(expected.identity_type);
          }
          expect(expected.data_contains in ctx.data).toBe(true);
          return;
        }

        if (tc.id === 'unknown_context_version_warns_but_proceeds') {
          const ctx = Context.deserialize(input as Record<string, unknown>);
          expect(expected.should_succeed).toBe(true);
          expect(ctx.traceId).toBe(expected.trace_id);
          return;
        }

        // Build context from fixture input and serialize
        const identity = input.identity
          ? createIdentity(
              input.identity.id,
              input.identity.type ?? 'user',
              input.identity.roles ?? [],
              input.identity.attrs ?? {},
            )
          : null;

        const ctx = new Context(
          input.trace_id ?? '',
          input.caller_id ?? null,
          input.call_chain ?? [],
          null,
          identity,
          input.redacted_inputs ?? null,
          input.data ?? {},
        );

        const result = ctx.serialize();

        if (tc.id === 'redacted_inputs_serialized') {
          expect(result.trace_id).toBe(expected.trace_id);
          expect(result.redacted_inputs).toEqual(expected.redacted_inputs);
          return;
        }

        expect(result._context_version).toBe(expected._context_version);
        expect(result.trace_id).toBe(expected.trace_id);
        expect(result.caller_id).toBe(expected.caller_id);
        expect(result.call_chain).toEqual(expected.call_chain);
        expect(result.identity).toEqual(expected.identity);
        expect(result.data).toEqual(expected.data);
      });
    });

    // Identity type sub-cases
    if (subCaseEntries.length > 0) {
      const subCases = subCaseEntries[0].sub_cases;
      subCases.forEach((sub: any) => {
        it(`identity_type_${sub.expected_type}`, () => {
          const idData = sub.input_identity;
          const identity = createIdentity(
            idData.id,
            idData.type,
            idData.roles ?? [],
            idData.attrs ?? {},
          );
          const ctx = new Context('test-trace', null, [], null, identity);
          const serialized = ctx.serialize();
          expect((serialized.identity as any).type).toBe(sub.expected_type);

          const restored = Context.deserialize(serialized as Record<string, unknown>);
          expect(restored.identity).not.toBeNull();
          expect(restored.identity!.type).toBe(sub.expected_type);
        });
      });
    }
  });

  // --- 10. Schema Validation (S4.15) ---
  const schemaValFixture = loadFixture('schema_validation');
  describe('Schema Validation', () => {
    // apcore#93: this block used to lose 11 of its 16 cases at once.
    //
    //   * `try { expect(result.valid).toBe(expectedValid) } catch { if
    //     (expectedValid) throw }` — a catch-all that SWALLOWS the assertion
    //     itself. Every `expected_valid: true` case became unfalsifiable the
    //     moment the expectation was flipped, because the flipped value routed
    //     the failure into the silent arm. Only the five negative cases could
    //     ever go red.
    //   * `if (typeof input !== 'object') return` quietly dropped
    //     `empty_schema_accepts_string`, whose whole point is a non-object input.
    //   * two ids were quarantined in an XFAIL set. Both quarantines are gone:
    //     `empty_schema_accepts_string` was stale (an empty schema converts to
    //     `{}` and accepts a string today), and `wrong_type_string_for_integer`
    //     was a real gap in `SchemaValidator(true)`, now closed by the
    //     pydantic-lax `coerceValue` pre-pass that apcore-python and apcore-rust
    //     already shipped.
    //
    // A conversion failure is now a test failure, never a silent "treat as
    // invalid".
    schemaValFixture.test_cases.forEach((tc: any) => {
      it(tc.id, () => {
        const typeboxSchema = jsonSchemaToTypeBox(tc.schema);
        const input = tc.input;

        /** Validate in one mode and assert the fixture's declared verdict. */
        const assertVerdict = (coerce: boolean, expectedValid: boolean, key: string): void => {
          const result = new SchemaValidator(coerce).validate(input, typeboxSchema);
          expect(
            result.valid,
            `[schema_validation :: ${tc.id}] validate(coerceTypes=${coerce}).valid = ` +
              `${result.valid}, fixture ${key} = ${expectedValid}; ` +
              `errors=${JSON.stringify(result.errors)}`,
          ).toBe(expectedValid);

          // A declared failure path must be the path actually reported,
          // otherwise "invalid" is proven by any unrelated rejection.
          if (!expectedValid && tc.expected_error_path !== undefined) {
            const wanted = String(tc.expected_error_path);
            const paths = result.errors.map((e: any) => e.path);
            expect(
              paths.includes(wanted),
              `[schema_validation :: ${tc.id}] expected an error at ${wanted}, got ${JSON.stringify(paths)}`,
            ).toBe(true);
          }
        };

        if ('expected_valid' in tc) {
          // Coercion must not change the verdict for a case that declares a
          // single one: `coerceValue` only rewrites strings toward a declared
          // numeric/boolean target, so both modes agree here by construction.
          assertVerdict(false, tc.expected_valid, 'expected_valid');
          assertVerdict(true, tc.expected_valid, 'expected_valid');
          return;
        }

        if ('expected_valid_strict' in tc) {
          // Both halves reach an assertion, each against a validator built in
          // the matching mode. Selecting on one key and asserting the other is
          // how the strict expectation became decoration (the apcore#92 shape).
          // The coercing mode is the opt-in LIBRARY-level knob; the
          // module-invocation boundary never coerces (TYPE_MAPPING §17.3) and is
          // covered by schema_keyword_parity.json.
          assertVerdict(false, tc.expected_valid_strict, 'expected_valid_strict');
          assertVerdict(true, tc.expected_valid_coerce, 'expected_valid_coerce');

          if (tc.expected_coerced_value !== undefined) {
            // The coerced VALUE, not just the verdict: a validator that accepted
            // the input without converting it would pass the check above.
            const coerced = new SchemaValidator(true).validateInput(input, typeboxSchema);
            const field = Object.keys(tc.input)[0];
            expect(coerced[field]).toBe(tc.expected_coerced_value);
          }
          return;
        }

        throw new Error(
          `conformance driver: case '${tc.id}' states an expectation the driver does ` +
            `not recognise (${JSON.stringify(expectationKeys(tc))}). ` +
            `Teach the driver, do not skip it.`,
        );
      });
    });
  });

  // --- 12. Stream Aggregation (deep merge) ---
  const streamAggFixture = loadFixture('stream_aggregation');
  describe('Stream Aggregation Conformance', () => {
    streamAggFixture.test_cases.forEach((tc: any) => {
      it(tc.id, () => {
        if (tc.chunks.length === 0) {
          expect(tc.expected).toBeNull();
          return;
        }
        const accumulated: Record<string, unknown> = {};
        for (const chunk of tc.chunks) {
          deepMergeChunk(accumulated, chunk);
        }
        expect(accumulated).toEqual(tc.expected);
      });
    });
  });

  // --- identity_system ---
  const identityFixture = loadFixture('identity_system');
  describe('Identity System', () => {
    identityFixture.test_cases.forEach((tc: any) => {
      it(tc.id, () => {
        const identity = createIdentity(
          tc.input_id,
          tc.input_type ?? 'user',
          tc.input_roles ?? [],
          tc.input_attrs ?? {},
        );
        let asserted = 0;
        if (tc.expected_type !== undefined) {
          expect(identity.type).toBe(tc.expected_type);
          asserted += 1;
        }
        if (tc.expected_roles !== undefined) {
          expect(identity.roles).toEqual(tc.expected_roles);
          asserted += 1;
        }
        if (tc.expected_attrs !== undefined) {
          expect(identity.attrs).toEqual(tc.expected_attrs);
          asserted += 1;
        }
        if (tc.expected !== undefined) {
          // apcore#92: `expected` used to be the prose string
          // "child.identity === parent.identity" — a sentence in a value slot,
          // which no driver can assert, so this branch was keyed on the case id
          // and compared the child's identity against the case INPUT. The
          // fixture value was decoration. It is now four fields; assert each.
          const parent = new Context('trace', null, [], null, identity);
          const child = parent.child(tc.child_module_id);
          expect(child.identity?.id).toBe(tc.expected.child_identity_id);
          expect(child.identity?.type).toBe(tc.expected.child_identity_type);
          expect(child.identity?.roles).toEqual(tc.expected.child_identity_roles);
          expect(child.identity === parent.identity).toBe(tc.expected.child_identity_equals_parent);
          asserted += 4;
        }
        if (asserted === 0) {
          throw new Error(
            `conformance driver: case '${tc.id}' states expectations the driver does not ` +
              `read (${JSON.stringify(expectationKeys(tc))}). Teach the driver, do not skip it.`,
          );
        }
      });
    });
  });

  // --- annotations_extra_round_trip ---
  const annotationsFixture = loadFixture('annotations_extra_round_trip');
  /**
   * Pilot-tolerant comparator for the v0.21.0 `discoverable` rollout.
   *
   * Per the ephemeral-namespace rollout (protocol-spec §2.5.1), the canonical
   * `annotations_extra_round_trip.json` fixture MUST NOT be updated to
   * require `discoverable` until ALL three SDKs have shipped support.
   * During the rollout window, SDKs that have shipped the field strip it
   * from the actual serialized output before equality comparison so the
   * conformance suite stays green. apcore-python PR #26 implements the
   * same pattern; once the synchronized fixture update lands, this
   * helper can be removed.
   */
  const stripDiscoverableForPilot = (
    actual: Record<string, unknown>,
    expected: Record<string, unknown>,
  ): Record<string, unknown> => {
    if ('discoverable' in actual && !('discoverable' in expected)) {
      const { discoverable: _omit, ...rest } = actual;
      return rest;
    }
    return actual;
  };
  describe('Annotations Extra Round-trip', () => {
    annotationsFixture.test_cases.forEach((tc: any) => {
      it(tc.id, () => {
        // D-115: the malformed-value cases assert that the REST survives, which
        // `expected_deserialized_extra` alone cannot say — an SDK that rejected
        // the whole descriptor never reaches the assertion, and one that dropped
        // everything would satisfy it.
        if (tc.expected_survivors) {
          const warn = vi.spyOn(console, 'warn').mockImplementation(() => {});
          const ann = annotationsFromJSON(tc.input_serialized) as unknown as Record<
            string,
            unknown
          >;
          const warned = warn.mock.calls.length > 0;
          warn.mockRestore();
          expect(ann['extra']).toEqual(tc.expected_deserialized_extra);
          for (const [wireKey, want] of Object.entries(tc.expected_survivors)) {
            const field = wireKey === 'cache_ttl' ? 'cacheTtl' : wireKey;
            expect(ann[field]).toEqual(want);
          }
          if (tc.expected_warning === false) expect(warned).toBe(false);
          return;
        }
        if (tc.id === 'deserialize_legacy_flattened_form' || tc.id === 'nested_takes_precedence_over_flattened') {
          // Deserialize from wire format (may include legacy flattened keys)
          const ann = annotationsFromJSON(tc.input_serialized);
          expect(ann.extra).toEqual(tc.expected_deserialized_extra);
          if (tc.expected_reserialized) {
            const reserialized = annotationsToJSON(ann);
            expect(stripDiscoverableForPilot(reserialized, tc.expected_reserialized))
              .toEqual(tc.expected_reserialized);
          }
          return;
        }

        if (tc.id === 'producer_must_not_emit_both_forms') {
          const ann = createAnnotations({
            readonly: tc.input.readonly,
            destructive: tc.input.destructive,
            idempotent: tc.input.idempotent,
            requiresApproval: tc.input.requires_approval,
            openWorld: tc.input.open_world,
            streaming: tc.input.streaming,
            cacheable: tc.input.cacheable,
            cacheTtl: tc.input.cache_ttl,
            cacheKeyFields: tc.input.cache_key_fields,
            paginated: tc.input.paginated,
            paginationStyle: tc.input.pagination_style,
            discoverable: tc.input.discoverable,
            extra: tc.input.extra ?? {},
          });
          const serialized = annotationsToJSON(ann);
          for (const forbiddenKey of tc.forbidden_root_keys) {
            expect(Object.keys(serialized)).not.toContain(forbiddenKey);
          }
          return;
        }

        // Standard round-trip cases
        const ann = createAnnotations({
          readonly: tc.input.readonly,
          destructive: tc.input.destructive,
          idempotent: tc.input.idempotent,
          requiresApproval: tc.input.requires_approval,
          openWorld: tc.input.open_world,
          streaming: tc.input.streaming,
          cacheable: tc.input.cacheable,
          cacheTtl: tc.input.cache_ttl,
          cacheKeyFields: tc.input.cache_key_fields,
          paginated: tc.input.paginated,
          paginationStyle: tc.input.pagination_style,
          discoverable: tc.input.discoverable,
          extra: tc.input.extra ?? {},
        });
        const serialized = annotationsToJSON(ann);
        expect(stripDiscoverableForPilot(serialized, tc.expected_serialized))
          .toEqual(tc.expected_serialized);

        // Deserialize back and check extra
        const restored = annotationsFromJSON(serialized as Record<string, unknown>);
        expect(restored.extra).toEqual(tc.expected_deserialized_extra);
      });
    });
  });

  // --- approval_gate ---
  //
  // Not asserted here: the fixture's HTTP-status expectation (403 for
  // APPROVAL_DENIED, 202 for APPROVAL_PENDING). apcore-typescript exposes no
  // code-to-HTTP mapping — neither does apcore-python or apcore-rust — because
  // the mapping lives in the transport adapters (express-apcore, fastapi-apcore)
  // rather than in the SDK. There is nothing on the thrown error to observe, and
  // restating the number from the fixture would assert nothing. The wire code,
  // which IS the SDK's contract, is asserted below.
  /**
   * Resolve a case's declared approval requirement.
   *
   * Two shapes. The original cases carry a single `module_requires_approval`
   * boolean, which each SDK was free to satisfy from whichever governance
   * source it preferred — and that is exactly how an approval bypass survived
   * this fixture: apcore-rust decided gate firing from the registry DESCRIPTOR
   * while its test module left `annotations()` at the default, so all three
   * SDKs passed the same case off two different sources of truth (D-96).
   *
   * The newer cases state `governance_sources` with the module and descriptor
   * declarations SEPARATELY. apcore-typescript derives the descriptor from the
   * module, so the two are not independently settable here; per D-96 the gate
   * fires on the UNION of the sources an implementation has, and the union of
   * what this SDK can express is `module || descriptor`. That reaches the same
   * expected outcome, which is why the union costs this SDK nothing.
   */
  function declaredRequiresApproval(tc: any): boolean {
    const sources = tc.governance_sources;
    if (sources === undefined || sources === null) {
      return Boolean(tc.module_requires_approval);
    }
    return Boolean(sources.module) || Boolean(sources.descriptor);
  }

  describe('Approval Gate', () => {
    const approvalFixture = loadFixture('approval_gate');

    approvalFixture.test_cases.forEach((tc: any) => {
      it(tc.id, async () => {
        if (tc.resume?.scoped_handler) {
          const registry = new Registry();
          const moduleId = 'test.module';
          const execute = vi.fn((args: Record<string, unknown>) => args);
          await registry.register(moduleId, {
            inputSchema: { type: 'object' },
            outputSchema: { type: 'object' },
            description: 'Approval resume fixture',
            annotations: createAnnotations({ requiresApproval: declaredRequiresApproval(tc) }),
            execute,
          });
          const approval = new InMemoryGovernedApprovalHandler('pending');
          const request = vi.spyOn(approval, 'requestApproval');
          const verify = vi.spyOn(approval, 'verifyApproval');
          const executor = new Executor({
            registry,
            authorizer: new AllowAllAuthorizer(),
            auditSink: new InMemoryAuditSink(),
            governedApprovalHandler: approval,
          });
          await expect(executor.call(moduleId, tc.resume.arguments)).rejects.toMatchObject({ code: 'APPROVAL_PENDING' });
          const binding = request.mock.lastCall?.[0].binding;
          expect(binding).toBeDefined();
          approval.issueGrant(tc.resume.credential, binding!);
          const output = await executor.call(moduleId, { ...tc.resume.arguments, _approval_token: tc.resume.credential });
          expect(tc.expected.outcome).toBe('proceed');
          expect(output).toEqual(tc.expected.resume_arguments);
          expect(execute.mock.lastCall?.[0]).toEqual(tc.expected.resume_arguments);
          expect(verify).toHaveBeenCalledWith(tc.resume.credential, binding, expect.any(Number));
          expect(verify.mock.calls.length > 0).toBe(tc.expected.gate_invoked);
          return;
        }

        // Build a mock handler whenever the fixture says one is configured.
        // (It used to be built only when `approval_result` was also present,
        // which made `skip_when_approval_not_required` — handler configured,
        // module does not declare requires_approval — run with no handler at
        // all, i.e. it tested the wrong skip branch.)
        let handler: any = null;
        let handlerCalls = 0;
        if (tc.approval_handler_configured) {
          const raw = tc.approval_result ?? { status: 'approved' };
          const result: ApprovalResult = {
            status: raw.status,
            approvedBy: raw.approved_by ?? null,
            reason: raw.reason ?? null,
            approvalId: raw.approval_id ?? null,
            metadata: raw.metadata ?? null,
          };
          handler = {
            requestApproval: async () => {
              handlerCalls += 1;
              return result;
            },
            checkApproval: async () => {
              handlerCalls += 1;
              return result;
            },
          };
        }

        const policy = tc.execution_policy ? ExecutionPolicy.fromObject(tc.execution_policy) : null;
        const gate = new BuiltinApprovalGate(handler, policy);

        const mod: Record<string, unknown> = {
          annotations: {
            requiresApproval: declaredRequiresApproval(tc),
          },
          description: null,
          tags: [],
        };

        const ctx = Context.create();
        const pipeCtx: any = {
          moduleId: 'test.module',
          module: mod,
          inputs: tc.resume ? { ...tc.resume.arguments, _approval_token: tc.resume.credential } : {},
          context: ctx,
        };

        if (tc.expected.outcome === 'proceed') {
          const result = await gate.execute(pipeCtx);
          expect(result.action).toBe('continue');
        } else {
          // error expected
          let thrown: Error | null = null;
          try {
            await gate.execute(pipeCtx);
          } catch (e) {
            thrown = e as Error;
          }
          expect(thrown).not.toBeNull();
          // The wire code is the cross-language contract; the class name is
          // per-SDK (apcore-rust has ErrorCode variants, not classes).
          expect((thrown as ModuleError).code).toBe(tc.expected.error_code);
          if (tc.expected.error_code === 'APPROVAL_DENIED') {
            expect(thrown).toBeInstanceOf(ApprovalDeniedError);
          } else if (tc.expected.error_code === 'APPROVAL_PENDING') {
            expect(thrown).toBeInstanceOf(ApprovalPendingError);
            expect((thrown as ApprovalPendingError).approvalId).toBe(tc.expected.approval_id);
          } else if (tc.expected.error_code === 'APPROVAL_TIMEOUT') {
            expect(thrown).toBeInstanceOf(ApprovalTimeoutError);
          }
          if ('result' in tc.expected) {
            const result = (thrown as ApprovalError).result as Record<string, unknown>;
            const fields = Object.fromEntries(Object.entries(tc.expected.result).map(([key]) => [
              key, result[key === 'approval_id' ? 'approvalId' : key],
            ]));
            expect(fields).toEqual(tc.expected.result);
          }
        }
        // Whether the gate actually consulted the handler — the discriminator
        // for both skip cases, which otherwise look identical to "proceed".
        expect(handlerCalls > 0).toBe(tc.expected.gate_invoked);
      });
    });
  });

  // --- core_profile_governance ---
  describe('Core profile governance', () => {
    const governanceFixture = loadFixture('core_profile_governance');
    const moduleId = 'governance.review';

    for (const { id, input, expected, governed_expected } of governanceFixture.test_cases) {
      it(id, async () => {
        const source = input.approval_source;
        const authorizer = source === 'acl'
          ? new CallbackAuthorizer(() => ({ verdict: 'require_approval' }))
          : new AllowAllAuthorizer();
        const auditSink = new InMemoryAuditSink();
        const want = governed_expected ?? expected;
        const rules = source === 'policy_rule'
          ? [new PolicyRule(moduleId, { requiresApproval: true })]
          : [];
        const policy = input.execution_policy
          ? ExecutionPolicy.fromObject(input.execution_policy)
          : rules.length ? new ExecutionPolicy(rules) : undefined;
        const client = input.client === 'injected_executor'
          ? new CoreProfile({ executor: new Executor({ registry: new CoreRegistry(), governed: true, authorizer, auditSink, policy }) })
          : new CoreProfile({ authorizer, auditSink, policy });
        let executions = 0;
        await client.register(moduleId, {
          description: 'Review a pending change',
          annotations: createAnnotations({
            requiresApproval: source === 'annotation',
            destructive: source === 'destructive',
          }),
          inputSchema: { type: 'object' },
          outputSchema: { type: 'object' },
          execute: () => {
            executions += 1;
            return {};
          },
        });

        const preflight = await client.validate(moduleId, {});
        expect(preflight.requiresApproval).toBe(want.requires_approval);
        if (want.error_code === null) {
          await expect(client.call(moduleId, {})).resolves.toEqual({});
        } else {
          await expect(client.call(moduleId, {})).rejects.toMatchObject({ code: want.error_code });
          await expect(client.stream(moduleId, {}).next()).rejects.toMatchObject({
            code: want.error_code,
          });
        }
        expect(executions).toBe(want.executions);
      });
    }
  });


  // --- Core Schema Structure Conformance ---
  describe('Core Schema Structure Conformance', () => {
    it('module-schema schema has required fields', () => {
      const s = loadSchema('module-schema') as any;
      for (const key of ['module_id', 'description', 'input_schema', 'output_schema']) {
        expect(s.required).toContain(key);
      }
    });
  });

  // --------------------------------------------------------------------------
  // Context.create trace_parent handling (PROTOCOL_SPEC §10.5)
  // --------------------------------------------------------------------------
  describe('Context.create trace_parent', () => {
    const fixture = loadFixture('context_trace_parent');

    fixture.test_cases.forEach((tc: any) => {
      it(tc.id, () => {
        const incoming: string | null = tc.input.trace_parent_trace_id;
        const expected = tc.expected;

        // Spy on console.warn to capture the WARN log.
        const warnSpy = vi.spyOn(console, 'warn').mockImplementation(() => {});

        const traceParent =
          incoming === null
            ? null
            : {
                version: '00',
                traceId: incoming,
                parentId: '0000000000000001',
                traceFlags: '01',
              };

        const ctx = Context.create(null, traceParent as any);

        // trace_id must always be valid 32-char lowercase hex
        expect(ctx.traceId).toMatch(/^[0-9a-f]{32}$/);
        expect(ctx.traceId).not.toBe('0'.repeat(32));
        expect(ctx.traceId).not.toBe('f'.repeat(32));

        if (expected.regenerated) {
          expect(ctx.traceId).not.toBe(incoming);
        } else {
          expect(ctx.traceId).toBe(expected.trace_id);
        }

        const warnSeen = warnSpy.mock.calls.some((call) =>
          String(call[0]).includes('Invalid trace_id format'),
        );
        expect(warnSeen).toBe(expected.warn_logged);

        warnSpy.mockRestore();
      });
    });
  });

  // --------------------------------------------------------------------------
  // Schema System Hardening (Issue #44, §4.15)
  // --------------------------------------------------------------------------

  // --- SH-1 / SH-2 share the module-invocation path ---
  //
  // Exercise the Core reference resolution and schema conversion stages.
  const moduleSchema = (schema: Record<string, unknown>): TSchema => {
    const resolved = new InMemoryRefResolver().resolve(schema);
    return jsonSchemaToTypeBox(typeof resolved === 'boolean' ? resolved ? {} : { not: {} } : resolved);
  };

  // --- SH-1. Union type: anyOf/oneOf/allOf exhaustive evaluation ---
  describe('Schema Hardening: Union Type Evaluation', () => {
    const fixture = loadFixture('schema_hardening_union');

    fixture.test_cases.forEach((tc: any) => {
      it(tc.id, () => {
        const validator = new SchemaValidator(false);
        const result = validator.validate(tc.input, moduleSchema(tc.schema));
        expect(result.valid).toBe(tc.expected.valid);
        if (tc.expected.error_code !== null) {
          expect(result.errorCode).toBe(tc.expected.error_code);
        }
      });
    });
  });

  // --- SH-2. Recursive schema: TreeNode self-referencing $ref ---
  describe('Schema Hardening: Recursive Schema', () => {
    const fixture = loadFixture('schema_hardening_recursive');
    const typeboxSchema = moduleSchema(fixture.schema);

    fixture.test_cases.forEach((tc: any) => {
      it(tc.id, () => {
        const validator = new SchemaValidator(false);
        const result = validator.validate(tc.input, typeboxSchema);
        expect(result.valid).toBe(tc.expected.valid);
      });
    });
  });

  // --- SH-3. Constraints: min/max, minLength/maxLength, pattern, not ---
  describe('Schema Hardening: Constraint Enforcement', () => {
    const fixture = loadFixture('schema_hardening_constraints');

    fixture.test_cases.forEach((tc: any) => {
      it(tc.id, () => {
        const typeboxSchema = jsonSchemaToTypeBox(tc.schema);
        const validator = new SchemaValidator(false);
        const result = validator.validate(tc.input, typeboxSchema);
        expect(result.valid).toBe(tc.expected.valid);
      });
    });
  });

  // --- SH-4. Semantic format mapping: warn on invalid format, pass structurally ---
  describe('Schema Hardening: Semantic Format Mapping', () => {
    const fixture = loadFixture('schema_hardening_formats');

    fixture.test_cases.forEach((tc: any) => {
      it(tc.id, () => {
        const warnSpy = vi.spyOn(console, 'warn').mockImplementation(() => {});
        const typeboxSchema = jsonSchemaToTypeBox(tc.schema);
        const validator = new SchemaValidator(false);
        const result = validator.validate(tc.input, typeboxSchema);
        const warnLogged = warnSpy.mock.calls.length > 0;
        warnSpy.mockRestore();
        expect(result.valid).toBe(tc.expected.valid);
        expect(warnLogged).toBe(tc.expected.warn_logged);
      });
    });
  });

  // --- SH-5. Content-addressable cache: SHA-256 of canonical JSON ---
  describe('Schema Hardening: Content Hash Cache', () => {
    const fixture = loadFixture('schema_hardening_cache');

    fixture.test_cases.forEach((tc: any) => {
      it(tc.id, async () => {
        const hash1 = await contentHashAsync(tc.schemas[0]);
        const hash2 = await contentHashAsync(tc.schemas[1]);
        expect(hash1 === hash2).toBe(tc.expected.same_hash);
      });
    });
  });

  // ---------------------------------------------------------------------------
  // Pipeline Hardening (Issue #33)
  // ---------------------------------------------------------------------------

  function makeHardeningStep(
    name: string,
    opts: {
      ignoreErrors?: boolean;
      throws?: boolean;
    } = {},
  ): Step {
    return {
      name,
      description: `Step ${name}`,
      removable: true,
      replaceable: true,
      ignoreErrors: opts.ignoreErrors,
      execute: async (): Promise<StepResult> => {
        if (opts.throws) throw new Error(`Step ${name} failed`);
        return { action: 'continue' };
      },
    };
  }

  function makeHardeningContext(moduleId = 'test.module'): PipelineContext {
    return {
      moduleId,
      inputs: {},
      context: new Context('trace-id', null, []),
    };
  }

  const pipelineHardeningFixture = loadFixture('pipeline_hardening');

  describe('Pipeline Hardening (Issue #33)', () => {
    // 1. fail_fast_on_step_error
    it('fail_fast_on_step_error', async () => {
      const tc = pipelineHardeningFixture.test_cases.find((t: any) => t.id === 'fail_fast_on_step_error');
      expect(tc).toBeDefined();

      const { step: failingStepName, raises, ignore_errors } = tc.input;
      const stepNames: string[] = tc.expected.steps_executed;

      const steps = stepNames.map((n: string) =>
        makeHardeningStep(n, {
          throws: n === failingStepName && raises === true,
          ignoreErrors: n === failingStepName ? ignore_errors : undefined,
        }),
      );
      const strategy = new ExecutionStrategy('default', steps);
      const engine = new PipelineEngine();
      const ctx = makeHardeningContext();

      let thrown: unknown = null;
      try {
        await engine.run(strategy, ctx);
      } catch (e) {
        thrown = e;
      }

      expect(thrown).not.toBeNull();
      expect(thrown).toBeInstanceOf(PipelineStepError);
      const err = thrown as PipelineStepError;
      expect(err.code).toBe(tc.expected.error_code);
      expect(tc.expected.stopped).toBe(true);

      const executedNames = err.pipelineTrace!.steps
        .filter((s: any) => !s.skipped)
        .map((s: any) => s.name);
      expect(executedNames).toEqual(stepNames);
    });

    // 2. continue_on_ignored_error
    it('continue_on_ignored_error', async () => {
      const tc = pipelineHardeningFixture.test_cases.find((t: any) => t.id === 'continue_on_ignored_error');
      expect(tc).toBeDefined();

      const strategy = new ExecutionStrategy('default', [
        makeHardeningStep('before'),
        makeHardeningStep(tc.input.step, { throws: true, ignoreErrors: tc.input.ignore_errors }),
        makeHardeningStep('after'),
      ]);
      const engine = new PipelineEngine();
      const ctx = makeHardeningContext();

      const [, trace] = await engine.run(strategy, ctx);
      expect(trace.success).toBe(true);
      expect(tc.expected.stopped).toBe(false);
      expect(tc.expected.continued).toBe(true);
    });

    // 3. replace_semantic_no_duplicate
    it('replace_semantic_no_duplicate', async () => {
      const tc = pipelineHardeningFixture.test_cases.find((t: any) => t.id === 'replace_semantic_no_duplicate');
      expect(tc).toBeDefined();

      const strategy = new ExecutionStrategy('default', [
        makeHardeningStep(tc.input.configure_step),
      ]);

      // Call configureStep the number of times specified in the fixture
      for (let i = 0; i < tc.input.times; i++) {
        strategy.configureStep(tc.input.configure_step, makeHardeningStep(tc.input.configure_step));
      }

      const count = strategy.steps.filter((s) => s.name === tc.input.configure_step).length;
      expect(count).toBe(tc.expected.step_count_for_name);
    });

    // 4. run_until_stops_early
    it('run_until_stops_early', async () => {
      const tc = pipelineHardeningFixture.test_cases.find((t: any) => t.id === 'run_until_stops_early');
      expect(tc).toBeDefined();

      const stopAfter: string = tc.input.run_until_after;
      const strategy = new ExecutionStrategy('default', [
        makeHardeningStep('context_creation'),
        makeHardeningStep('module_lookup'),
        makeHardeningStep('execute'),
        makeHardeningStep('return_result'),
      ]);
      const engine = new PipelineEngine();
      const ctx = makeHardeningContext();
      ctx.runUntil = (state: PipelineState) => state.stepName === stopAfter;

      const [, trace] = await engine.run(strategy, ctx);
      expect(trace.success).toBe(true);

      const executedSteps = trace.steps.filter((s) => !s.skipped);
      const lastExecuted = executedSteps[executedSteps.length - 1];
      expect(lastExecuted.name).toBe(tc.expected.last_step_executed);
      // `expect(tc.expected.steps_after_skipped).toBe(true)` used to stand here:
      // it compared the fixture to itself and could not fail on SDK behaviour.
      // The observation is the trace — steps after the run_until stop point must
      // not appear in it at all.
      const allNames = trace.steps.map((s) => s.name);
      if (tc.expected['steps_after_skipped']) {
        expect(allNames).not.toContain('execute');
        expect(allNames).not.toContain('return_result');
      }
    });

    // 5. step_lookup_is_not_linear
    it('step_lookup_is_not_linear', () => {
      const tc = pipelineHardeningFixture.test_cases.find((t: any) => t.id === 'step_lookup_is_not_linear');
      expect(tc).toBeDefined();
      expect(tc.expected.lookup_complexity).toBe('O(1)');

      const stepCount: number = tc.input.step_count;
      const steps = Array.from({ length: stepCount }, (_, i) =>
        makeHardeningStep(`step_${i}`),
      );
      const strategy = new ExecutionStrategy('default', steps);

      // Verify findStepIndex provides O(1) lookup (Map-backed)
      expect(typeof strategy.findStepIndex).toBe('function');
      for (let i = 0; i < stepCount; i++) {
        expect(strategy.findStepIndex(`step_${i}`)).toBe(i);
      }
      expect(strategy.findStepIndex('nonexistent')).toBeUndefined();
    });

    for (const tc of pipelineHardeningFixture.test_cases.filter((c: any) => c.input.custom_step)) {
      it(tc.id, async () => {
        const registry = new Registry();
        const moduleId = 'fixture.module';
        registry.register(moduleId, new FunctionModule({
          execute: () => ({}), moduleId,
          inputSchema: Type.Object({}), outputSchema: Type.Object({}),
          description: 'Step timeout fixture module',
        }));
        const strategy = buildStandardStrategy({
          registry, settings: null, acl: null, approvalHandler: null,
          middlewareManager: new MiddlewareManager(),
        });
        const custom = tc.input.custom_step;
        let completed = false;
        strategy.insertAfter(custom.after, {
          name: custom.name, description: 'Fixture-driven timed step',
          removable: true, replaceable: true, timeoutMs: tc.input.timeout_ms,
          execute: async (): Promise<StepResult> => {
            await new Promise((resolve) => setTimeout(resolve, custom.sleep_ms));
            completed = true;
            return { action: 'continue' };
          },
        });
        const result = new PipelineEngine().run(strategy, { moduleId, inputs: {}, context: Context.create() });
        if ('call_error_code' in tc.expected) {
          await expect(result).rejects.toMatchObject({
            cause: expect.objectContaining({ code: tc.expected.call_error_code }),
          });
          expect(completed).toBe(false);
        } else if ('call_succeeds' in tc.expected) {
          const [output] = await result;
          expect(output).toEqual({});
          expect(completed).toBe(tc.expected.call_succeeds);
        } else {
          throw new Error(`Unhandled timeout expectation in ${tc.id}`);
        }
      });
    }

  });

  // ---------------------------------------------------------------------------
  // Middleware Architecture Hardening (Issue #42)
  // ---------------------------------------------------------------------------

  const middlewareLifecycleFixture = loadFixture('middleware_lifecycle');

  describe('Core middleware lifecycle', () => {
    // --- 9. async_detection_coroutine_function ---
    it('async_detection_coroutine_function', () => {
      const tc = middlewareLifecycleFixture.test_cases.find(
        (t: any) => t.id === 'async_detection_coroutine_function',
      );
      expect(tc).toBeDefined();
      expect(tc.expected.is_async).toBe(true);

      // TypeScript equivalent: handler.constructor.name === 'AsyncFunction'
      async function asyncFn() {
        return 'result';
      }
      function syncFn() {
        return 'result';
      }

      expect(isAsyncHandler(asyncFn)).toBe(true); // async function detected correctly
      expect(isAsyncHandler(syncFn)).toBe(false); // sync function correctly not async

      // Confirm that calling asyncFn() instanceof Promise is NOT a valid detection
      // method (per spec §1.5): it invokes the function side-effectfully
      expect(asyncFn instanceof Promise).toBe(tc.expected.incorrect_method_result.result_on_uncalled_function);
    });

    // --- 10-11. D-114 — `remove` clears the duplicate-identity entry ---
    //
    // This SDK is the authority for the decision and already conformed; the
    // cases exist so it cannot regress silently, which is what the coverage map
    // is for. The registry records the FIRST registration so a later duplicate
    // can be traced back to it, and a stale entry corrupts that record in both
    // directions.
    it('remove_clears_the_duplicate_identity_entry', () => {
      const tc = middlewareLifecycleFixture.test_cases.find(
        (t: any) => t.id === 'remove_clears_the_duplicate_identity_entry',
      );
      const executor: any = new Executor({ registry: new Registry(), authorizer: new LocalTestAuthorizer(), auditSink: new LocalTestAuditSink() });
      const mw = { name: tc.input.middleware_name, before: async () => null };

      executor.use(mw);
      // Only the steps AFTER the first `use` are observed: the first
      // registration never warns, and counting it would make both cases 1.
      const warn = vi.spyOn(console, 'warn').mockImplementation(() => {});
      for (const step of (tc.input.sequence as string[]).slice(1)) {
        if (step === 'use') executor.use(mw);
        else if (step === 'remove') executor.remove(mw);
        else throw new Error(`unknown step ${step}`);
      }
      const duplicates = warn.mock.calls.filter((c) =>
        String(c[0]).toLowerCase().includes('duplicate'),
      ).length;
      warn.mockRestore();

      expect(duplicates).toBe(tc.expected.duplicate_warnings);
    });

    it('use_twice_still_warns_about_the_duplicate', () => {
      // The control. Without it an SDK that simply stopped warning passes, and
      // the decision is about CLEARING the entry, not dropping the warning.
      const tc = middlewareLifecycleFixture.test_cases.find(
        (t: any) => t.id === 'use_twice_still_warns_about_the_duplicate',
      );
      const executor: any = new Executor({ registry: new Registry(), authorizer: new LocalTestAuthorizer(), auditSink: new LocalTestAuditSink() });
      const mw = { name: tc.input.middleware_name, before: async () => null };

      executor.use(mw);
      const warn = vi.spyOn(console, 'warn').mockImplementation(() => {});
      for (const step of (tc.input.sequence as string[]).slice(1)) {
        if (step === 'use') executor.use(mw);
        else if (step === 'remove') executor.remove(mw);
        else throw new Error(`unknown step ${step}`);
      }
      const duplicates = warn.mock.calls.filter((c) =>
        String(c[0]).toLowerCase().includes('duplicate'),
      ).length;
      warn.mockRestore();

      expect(duplicates).toBe(tc.expected.duplicate_warnings);
    });
  });

  // ---------------------------------------------------------------------------
  // Observability Hardening (Issue #43)
  // ---------------------------------------------------------------------------

  const perceptionFixture = loadFixture('perception_pure_memory');
  const patternRedactionFixture = loadFixture('schema_redaction');

  describe('Error history and redaction', () => {
    // --- 4. error_history_evicts_oldest_first ---
    it("error_history_evicts_oldest_first", () => {
      const tc = perceptionFixture.test_cases.find(
        (t: any) => t.id === "error_history_evicts_oldest_first",
      );
      expect(tc).toBeDefined();


      const history = new ErrorHistory({ maxEntries: tc.input.max_total_entries });

      // Record existing entries with controlled timestamps
      for (const entry of tc.input.existing_entries) {
        history.record(entry.code, entry.module_id, `Error ${entry.code}`);
      }

      // Record new entry
      const newEntry = tc.input.new_entry;
      history.record(newEntry.code, newEntry.module_id, `Error ${newEntry.code}`);

      const all = history.listEntries();
      const codes = all.map((e) => e.errorCode);

      expect(codes).not.toContain(tc.expected.evicted_entry_code);
      for (const code of tc.expected.remaining_entry_codes) {
        expect(codes).toContain(code);
      }
      expect(all.length).toBe(tc.expected.total_entries);
    });

    // --- 5. error_fingerprint_dedup_same_error ---
    it("error_fingerprint_dedup_same_error", () => {
      const tc = perceptionFixture.test_cases.find(
        (t: any) => t.id === "error_fingerprint_dedup_same_error",
      );
      expect(tc).toBeDefined();

      const history = new ErrorHistory();
      for (const record of tc.input.records) {
        history.record(record.code, record.module_id, record.message);
      }

      const all = history.listEntries();
      expect(all.length).toBe(tc.expected.total_entries);
      expect(all[0].count).toBe(tc.expected.entry_count);
    });

    // --- 6. error_fingerprint_normalization ---
    it("error_fingerprint_normalization", () => {
      const tc = perceptionFixture.test_cases.find(
        (t: any) => t.id === "error_fingerprint_normalization",
      );
      expect(tc).toBeDefined();

      const messages: string[] = tc.input.messages;
      const normalized = messages.map((m: string) => normalizeMessage(m));

      for (let i = 0; i < normalized.length; i++) {
        expect(normalized[i]).toBe(tc.expected.normalized_messages[i]);
      }

      const fps = messages.map((m: string) =>
        computeFingerprint(tc.input.code, tc.input.module_id, m),
      );
      expect(fps[0] === fps[1]).toBe(tc.expected.fingerprints_equal);
    });

    // --- 7. fingerprint_different_errors_no_collision ---
    it("fingerprint_different_errors_no_collision", () => {
      const tc = perceptionFixture.test_cases.find(
        (t: any) => t.id === "fingerprint_different_errors_no_collision",
      );
      expect(tc).toBeDefined();

      const fps = (tc.input.entries as any[]).map((e: any) =>
        computeFingerprint(e.code, e.module_id, e.message),
      );
      expect(fps[0] === fps[1]).toBe(tc.expected.fingerprints_equal);
    });

    // --- 8. redaction_field_pattern_match ---
    it("redaction_field_pattern_match", () => {
      const tc = patternRedactionFixture.test_cases.find(
        (t: any) => t.id === "redaction_field_pattern_match",
      );
      expect(tc).toBeDefined();

      const cfg = tc.input.redaction_config;
      const redactionConfig = new RedactionConfig({
        fieldPatterns: cfg.field_patterns,
        valuePatterns: cfg.value_patterns.map((p: string) => new RegExp(p)),
        replacement: cfg.replacement,
      });

      const redacted = redactionConfig.redact(tc.input.log_entry) as Record<string, unknown>;
      expect(redacted.inputs).toEqual(tc.expected.logged_inputs);

      // Verify protected fields are present (not redacted from log metadata)
      expect(redacted.trace_id === tc.input.log_entry.trace_id).toBe(tc.expected.trace_id_present);
      expect(redacted.caller_id === tc.input.log_entry.caller_id).toBe(tc.expected.caller_id_present);
      expect(redacted.module_id === tc.input.log_entry.module_id).toBe(tc.expected.module_id_present);
    });

    // --- 9. redaction_value_pattern_match ---
    it("redaction_value_pattern_match", () => {
      const tc = patternRedactionFixture.test_cases.find(
        (t: any) => t.id === "redaction_value_pattern_match",
      );
      expect(tc).toBeDefined();

      const cfg = tc.input.redaction_config;
      const redactionConfig = new RedactionConfig({
        fieldPatterns: cfg.field_patterns,
        valuePatterns: cfg.value_patterns.map((p: string) => new RegExp(p)),
        replacement: cfg.replacement,
      });

      const redacted = redactionConfig.redact(tc.input.log_entry) as Record<string, unknown>;
      expect(redacted.inputs).toEqual(tc.expected.logged_inputs);

      expect(redacted.trace_id === tc.input.log_entry.trace_id).toBe(tc.expected.trace_id_present);
      expect(redacted.caller_id === tc.input.log_entry.caller_id).toBe(tc.expected.caller_id_present);
      expect(redacted.module_id === tc.input.log_entry.module_id).toBe(tc.expected.module_id_present);
    });

  });

  // ---------------------------------------------------------------------------
  // sensitive_keys_default — D-54 canonical RedactionConfig defaults
  // ---------------------------------------------------------------------------
  const sensitiveKeysFixture = loadFixture('sensitive_keys_default');
  describe('Sensitive Keys Default (D-54)', () => {
    function buildConfig(tc: any): RedactionConfig {
      if (tc.construction === 'override') {
        return new RedactionConfig({
          fieldPatterns: [...(tc.override_sensitive_keys as string[])],
        });
      }
      // default: use the canonical default list directly
      return new RedactionConfig({
        fieldPatterns: [...DEFAULT_REDACTION_FIELD_PATTERNS],
      });
    }

    sensitiveKeysFixture.test_cases.forEach((tc: any) => {
      it(tc.id, () => {
        if (tc.id === 'default_list_is_canonical_16_entries') {
          // Assert the canonical default list (length + order) matches the
          // fixture exactly.
          expect([...DEFAULT_REDACTION_FIELD_PATTERNS]).toEqual(tc.expected.sensitive_keys);
          expect(DEFAULT_REDACTION_FIELD_PATTERNS.length).toBe(tc.expected.length);
          return;
        }
        const rc = buildConfig(tc);
        const result = rc.apply(tc.input as Record<string, unknown>);
        for (const [key, expectedVal] of Object.entries(tc.expected as Record<string, unknown>)) {
          expect(result[key]).toEqual(expectedVal);
        }
      });
    });
  });

  // ---------------------------------------------------------------------------
  // error_fingerprinting — fingerprint dedup with normalization
  // ---------------------------------------------------------------------------
  const errorFingerprintFixture = loadFixture('error_fingerprinting');
  describe('Error Fingerprinting', () => {
    errorFingerprintFixture.test_cases.forEach((tc: any) => {
      it(tc.id, () => {
        const history = new ErrorHistory();
        const fingerprints = new Set<string>();

        for (const errSpec of tc.errors as any[]) {
          const message = errSpec.top_frame
            ? `${errSpec.message} [@${errSpec.top_frame}]`
            : errSpec.message;
          const entry = history.record(errSpec.error_code, errSpec.caller_id, message);
          fingerprints.add(entry.fingerprint);
        }

        const all = history.listEntries();
        if (tc.expected.entry_count !== undefined) {
          expect(all.length).toBe(tc.expected.entry_count);
        }
        if (tc.expected.fingerprints_distinct !== undefined) {
          expect(fingerprints.size).toBe(tc.expected.fingerprints_distinct);
        }
        if (tc.expected.first_entry_count !== undefined) {
          // For dedup cases, the surviving entry's count MUST equal the
          // number of recorded errors.
          expect(all[0].count).toBe(tc.expected.first_entry_count);
        }
      });
    });
  });

  // ---------------------------------------------------------------------------
  // trace_context — W3C TraceContext alignment
  // ---------------------------------------------------------------------------
  const traceContextFixture = loadFixture('trace_context');
  describe('Trace Context (W3C, Issue #35)', () => {
    traceContextFixture.test_cases.forEach((tc: any) => {
      it(tc.id, async () => {
        // Build the headers map. Some cases use `tracestate_entry_count`
        // to request the harness synthesize N entries (vendorXX=opaqueXX).
        const headers: Record<string, string> = {};
        for (const [k, v] of Object.entries(tc.input.headers as Record<string, unknown>)) {
          if (k === 'tracestate_entry_count') {
            const n = Number(v);
            const entries: string[] = [];
            for (let i = 0; i < n; i++) {
              const idx = String(i).padStart(2, '0');
              entries.push(`vendor${idx}=opaque${idx}`);
            }
            headers['tracestate'] = entries.join(',');
          } else {
            headers[k] = String(v);
          }
        }

        if (tc.id === 'parent_id_override_rejected_malformed') {
          // Inject with a malformed parent_id MUST throw an INVALID_PARENT_ID error.
          const tp = TraceContext.extract(headers);
          expect(tp).not.toBeNull();
          const ctx = new Context(tp!.traceId, null, [], null, null);
          expect(() => TraceContext.inject(ctx, tc.input.inject_parent_id as string)).toThrow();
          try {
            TraceContext.inject(ctx, tc.input.inject_parent_id as string);
          } catch (err: any) {
            expect(err.code).toBe(tc.expected.error.code);
          }
          return;
        }

        const tp = TraceContext.extract(headers);
        if (tc.expected.extract_succeeded === true) {
          expect(tp).not.toBeNull();
        }
        if (tp === null) {
          throw new Error(`extract returned null for ${tc.id}; headers=${JSON.stringify(headers)}`);
        }

        if (tc.expected.trace_id !== undefined) {
          expect(tp.traceId).toBe(tc.expected.trace_id);
        }
        if (tc.expected.parent_id !== undefined) {
          expect(tp.parentId).toBe(tc.expected.parent_id);
        }
        if (tc.expected.trace_flags !== undefined) {
          expect(tp.traceFlags).toBe(tc.expected.trace_flags);
        }
        if (tc.expected.tracestate_entries !== undefined) {
          const got = tp.tracestate.map((p) => [p[0], p[1]]);
          expect(got).toEqual(tc.expected.tracestate_entries);
        }
        if (tc.expected.tracestate_retained_count !== undefined) {
          expect(tp.tracestate.length).toBe(tc.expected.tracestate_retained_count);
        }
        if (tc.expected.tracestate_first_key !== undefined) {
          expect(tp.tracestate[0][0]).toBe(tc.expected.tracestate_first_key);
        }
        if (tc.expected.tracestate_last_key !== undefined) {
          expect(tp.tracestate[tp.tracestate.length - 1][0]).toBe(tc.expected.tracestate_last_key);
        }
        if (tc.expected.tracestate_dropped_count !== undefined) {
          // Compute dropped from input vs retained. For the malformed case
          // (3 declared, 2 retained, 1 dropped) and the cap case (35 vs 32).
          const tsRaw = headers['tracestate'] ?? '';
          const declared = tsRaw.length === 0 ? 0 : tsRaw.split(',').length;
          const retained = tp.tracestate.length;
          const dropped = declared - retained;
          expect(dropped).toBe(tc.expected.tracestate_dropped_count);
        }

        if (tc.expected.injected_traceparent !== undefined || tc.expected.parent_id_in_output !== undefined || tc.expected.injected_trace_flags !== undefined || tc.expected.reinjected_tracestate !== undefined || tc.expected.extracted_trace_flags !== undefined) {
          // Build a Context that carries the inbound TraceParent so inject()
          // round-trips traceFlags and tracestate.
          const ctx = new Context(tp.traceId, null, [], null, null);
          ctx.data['_apcore.trace.inbound'] = tp;

          const overrideParent = tc.input.inject_parent_id as string | undefined;
          const out = TraceContext.inject(ctx, overrideParent);

          if (tc.expected.extracted_trace_flags !== undefined) {
            expect(tp.traceFlags).toBe(tc.expected.extracted_trace_flags);
          }
          if (tc.expected.injected_trace_flags !== undefined) {
            const parts = out['traceparent'].split('-');
            expect(parts[3]).toBe(tc.expected.injected_trace_flags);
          }
          if (tc.expected.injected_traceparent !== undefined) {
            expect(out['traceparent']).toBe(tc.expected.injected_traceparent);
          }
          if (tc.expected.parent_id_in_output !== undefined) {
            const parts = out['traceparent'].split('-');
            expect(parts[2]).toBe(tc.expected.parent_id_in_output);
          }
          if (tc.expected.reinjected_tracestate !== undefined) {
            expect(out['tracestate']).toBe(tc.expected.reinjected_tracestate);
          }
        }
      });
    });
  });

  // --------------------------------------------------------------------------
  // Context.create unified signature (apcore Issue #66 / v0.22.0)
  //
  // Drives the canonical context_create.json fixture against the TS SDK.
  // Verifies the v0.22.0 normative input list (identity, trace_parent,
  // cancel_token, data, services, global_deadline) and the Executor-binding
  // contract.
  // --------------------------------------------------------------------------
  describe('Context.create unified signature (Issue #66)', () => {
    const fixture = loadFixture('context_create');
    // Shared CancelToken instances keyed by the fixture handle so the
    // "matches_input" expectation can be checked cross-case.
    const tokens: Record<string, CancelToken> = {};

    function getToken(handle: string): CancelToken {
      if (!(handle in tokens)) tokens[handle] = new CancelToken();
      return tokens[handle];
    }

    // The v0.22.0 normative caller-input list. Pinned here so the
    // "X is not a parameter" checks below cannot pass vacuously: if
    // createParamNames() ever fails to parse the signature it returns
    // something that does not equal this list, and the case goes red
    // instead of silently finding no `executor` parameter in an empty array.
    const NORMATIVE_CREATE_PARAMS = [
      'identity',
      'traceParent',
      'cancelToken',
      'data',
      'services',
      'globalDeadline',
    ];

    /**
     * Parameter names declared by `Context.create`, read off the function
     * source at runtime.
     *
     * `executor_is_not_a_parameter`, `caller_id_is_not_a_parameter` and
     * `no_separate_tracestate_parameter` are *signature* contracts — the
     * fixture's wording is "MUST NOT be a public Context.create() parameter".
     * Passing a value positionally and watching where it lands only describes
     * what slot 1 happens to do today; reading the parameter list is what goes
     * red the moment someone re-adds the slot.
     */
    function createParamNames(): string[] {
      const src = Context.create.toString();
      const open = src.indexOf('(');
      let depth = 0;
      let close = -1;
      for (let i = open; i < src.length; i++) {
        if (src[i] === '(') depth += 1;
        else if (src[i] === ')') {
          depth -= 1;
          if (depth === 0) {
            close = i;
            break;
          }
        }
      }
      if (open === -1 || close === -1) return [];
      return src
        .slice(open + 1, close)
        .split(',')
        .map((p) => p.split('=')[0].trim())
        .filter((p) => p.length > 0);
    }

    /**
     * Executor over every module id the fixture calls, recording the
     * `context.executor` each invocation observes. The recording is what makes
     * `executor_bound_on_first_call` / `executor_identity_stable` assertable:
     * TypeScript's Context is copy-on-write, so the caller-held reference never
     * observes the binding (the fixture calls this out as conforming) and the
     * module's view is the only place the bound executor is visible.
     */
    function makeEchoExecutor(): {
      executor: Executor;
      executorsSeen: () => unknown[];
    } {
      const registry = new Registry();
      const seen: unknown[] = [];
      for (const moduleId of ['test.echo', 'test.target', 'local.target', 'local.slow']) {
        registry.register(
          moduleId,
          new FunctionModule({
            execute: (inputs, context) => {
              seen.push(context.executor);
              return { ok: true, echoed: inputs };
            },
            moduleId,
            inputSchema: Type.Object({}, { additionalProperties: true }),
            outputSchema: Type.Object({}, { additionalProperties: true }),
            description: 'Echo with executor capture',
          }),
        );
      }
      return { executor: new Executor({ registry, authorizer: new LocalTestAuthorizer(), auditSink: new LocalTestAuditSink() }), executorsSeen: () => [...seen] };
    }

    fixture.test_cases.forEach((tc: any) => {
      it(tc.id, async () => {
        const expected = tc['expected'] ?? {};
        switch (tc.id) {
          case 'create_minimal_all_defaults': {
            const ctx = Context.create();
            expect(ctx.traceId).toMatch(new RegExp(expected['trace_id_pattern']));
            expect(ctx.identity).toBe(expected['identity']);
            expect(ctx.executor).toBe(expected['executor']);
            expect(ctx.cancelToken).toBe(expected['cancel_token']);
            expect(ctx.services).toBe(expected['services']);
            expect(ctx.globalDeadline).toBe(expected['global_deadline']);
            expect(ctx.callerId).toBe(expected['caller_id']);
            expect(ctx.callChain).toEqual(expected['call_chain']);
            expect(Object.keys(ctx.data).length === 0).toBe(expected['data_empty']);
            break;
          }
          case 'create_with_identity_only': {
            const id = createIdentity(
              tc.input.identity.id,
              tc.input.identity.type,
              tc.input.identity.roles,
            );
            const ctx = Context.create(id);
            expect(ctx.traceId).toMatch(new RegExp(expected['trace_id_pattern']));
            expect(ctx.identity?.id).toBe(expected['identity_id']);
            expect(ctx.executor).toBe(expected['executor']);
            expect(ctx.cancelToken).toBe(expected['cancel_token']);
            break;
          }
          case 'create_with_cancel_token': {
            const token = getToken(tc.input.cancel_token_handle);
            const ctx = Context.create(undefined, undefined, token);
            expect(ctx.cancelToken !== null).toBe(expected['cancel_token_bound']);
            expect(ctx.cancelToken === token).toBe(expected['cancel_token_matches_input']);
            expect(ctx.executor).toBe(expected['executor_at_create_time']);
            break;
          }
          case 'create_with_global_deadline': {
            const ctx = Context.create(
              undefined, undefined, undefined, undefined, undefined,
              tc.input.global_deadline as number,
            );
            expect(ctx.globalDeadline).toBe(expected['global_deadline']);
            expect(ctx.executor).toBe(expected['executor']);
            break;
          }
          case 'create_rejects_executor_input': {
            const params = createParamNames();
            expect(params).toEqual(NORMATIVE_CREATE_PARAMS);
            // apcore#92: this was `if (expected[...]) { assert }` — a gate on the
            // expectation's truthiness, so a fixture saying the opposite simply
            // skipped the assertion and the case passed. The value is asserted.
            expect(params.filter((p) => /executor/i.test(p)).length === 0).toBe(
              expected['executor_is_not_a_parameter'],
            );
            // Belt and braces: an Executor-shaped object pushed into the only
            // object-typed leading slot lands on `identity`, never on
            // `executor`, so "pass executor at construction" stays impossible
            // through the public API.
            const fakeExecutor = { name: 'fake' };
            const ctx = Context.create(fakeExecutor as any);
            expect(ctx.executor).toBeNull();
            break;
          }
          case 'create_rejects_caller_id_input': {
            const params = createParamNames();
            expect(params).toEqual(NORMATIVE_CREATE_PARAMS);
            // apcore#92: same truthiness gate as above; the value now asserts.
            expect(params.filter((p) => /caller/i.test(p)).length === 0).toBe(
              expected['caller_id_is_not_a_parameter'],
            );
            const ctx = Context.create();
            expect(ctx.callerId).toBe(expected['caller_id_after_create']);
            break;
          }
          case 'executor_binds_on_first_call_local': {
            const { executor, executorsSeen } = makeEchoExecutor();
            const ctx = Context.create();
            expect(ctx.executor).toBe(expected['executor_at_create_time']);

            let bindingError: unknown = null;
            let completed = false;
            try {
              await executor.call(tc.input.call_module, {}, ctx);
              completed = true;
            } catch (e) {
              bindingError = e;
            }
            // Binding first, then completion: a binding that starts refusing a
            // fresh Context trips `raised_binding_error`, while a call that dies
            // for any other reason trips `call_succeeded`. Asserting completion
            // first would have collapsed both regressions onto one expectation.
            expect(bindingError instanceof ContextBindingError).toBe(
              expected['raised_binding_error'],
            );
            expect(completed).toBe(expected['call_succeeded']);
            // The binding actually happened: the module saw the executor.
            expect(executorsSeen()).toEqual([executor]);
            break;
          }
          case 'executor_binds_idempotent_same_instance': {
            const { executor, executorsSeen } = makeEchoExecutor();
            const ctx = Context.create();
            const calls = tc.input.calls as string[];

            let raised: unknown = null;
            for (const mid of calls) {
              try {
                await executor.call(mid, {}, ctx);
              } catch (e) {
                raised = e;
                break;
              }
            }
            const seen = executorsSeen();
            // Reusing one Context across N calls on the same Executor is a
            // no-op from the 2nd call on: every call runs and none raises.
            // apcore#92: each expectation is asserted against its own observable
            // rather than gating a block on its truthiness, so a fixture that
            // said the opposite would go red instead of skipping the checks.
            // Still three separate assertions, so a rebind that starts throwing
            // is attributed to `rebind_noop` and not to `raised_error`.
            expect(seen.length === calls.length && raised === null).toBe(expected['rebind_noop']);
            expect(raised !== null).toBe(expected['raised_error']);
            if (tc.input.same_executor) {
              expect(new Set(seen).size === 1 && seen[0] === executor).toBe(
                expected['executor_identity_stable'],
              );
            }
            break;
          }
          case 'executor_rejects_cross_executor_rebind': {
            const { executor: a } = makeEchoExecutor();
            const { executor: b } = makeEchoExecutor();
            // Bind to A using the internal helper, then try B.
            //
            // apcore#92 / spec v1.11.0: this case used to carry
            // `expected_one_of: [raise, silent_accept]`. A driver cannot assert
            // an alternation, so this branch hardcoded "raise" and named the
            // alternation only in a comment — the fixture value never reached an
            // assertion. The SHOULD is now a MUST and the fixture states one
            // behaviour, `{raises: true, error_code: CONTEXT_BINDING_ERROR}`,
            // which is what is read here. The wire code, not the class:
            // `ContextBindingError` is a name apcore-rust does not have.
            const ctx = Context.create()._withExecutor(a);
            const thrown = captureThrow(() => ctx._withExecutor(b));
            expect(thrown !== null).toBe(expected['raises']);
            assertWireCode(tc.id, expected['error_code'], thrown);
            break;
          }
          case 'child_propagates_executor': {
            const { executor: a } = makeEchoExecutor();
            const root = tc.input.bind_executor
              ? Context.create()._withExecutor(a)
              : Context.create();
            // The parent is given a non-empty call_chain on purpose:
            // "caller_id from the parent's chain tip" is only distinguishable
            // from "caller_id copied from the parent" when the two differ.
            const parent = root.child('orchestrator.main');
            const child = parent.child(tc.input.create_child_module_id);

            expect(child.executor === parent.executor).toBe(
              expected['child_executor_matches_parent'],
            );
            // apcore#92: both of these gated their assertions on the
            // expectation's truthiness; the values now reach an assertion.
            expect(
              child.callerId === parent.callChain[parent.callChain.length - 1] &&
                child.callerId !== parent.callerId,
            ).toBe(expected['child_caller_id_from_parent_chain_tip']);
            expect(
              deepEq(child.callChain, [...parent.callChain, tc.input.create_child_module_id]),
            ).toBe(expected['child_call_chain_appends_target']);
            break;
          }
          case 'child_propagates_cancel_token': {
            const token = getToken(tc.input.create_with_cancel_token);
            const parent = Context.create(undefined, undefined, token);
            const child = parent.child(tc.input.create_child_module_id);
            expect(child.cancelToken !== null).toBe(expected['child_cancel_token_bound']);
            expect(child.cancelToken === parent.cancelToken).toBe(
              expected['child_cancel_token_matches_parent'],
            );
            break;
          }
          case 'deserialize_then_call_binds_local_executor': {
            const restored = Context.fromJSON({ ...tc.input.serialized_context });
            // §5.7 invariants: stripped fields are null after deserialize.
            expect(restored.executor).toBe(expected['executor_after_deserialize']);
            expect(restored.cancelToken).toBe(expected['cancel_token_after_deserialize']);
            expect(restored.services).toBe(expected['services_after_deserialize']);
            expect(restored.globalDeadline).toBe(expected['global_deadline_after_deserialize']);
            expect(restored.callerId).toBe(expected['caller_id_preserved']);

            const { executor, executorsSeen } = makeEchoExecutor();
            await executor.call(tc.input.call_module, {}, restored);
            // The receiving node's Executor bound itself to the arriving
            // Context under the same rule as a locally created one. apcore#92:
            // asserted against the value, not gated on its truthiness.
            const boundSeen = executorsSeen();
            expect(boundSeen.length === 1 && boundSeen[0] === executor).toBe(
              expected['executor_bound_on_first_call'],
            );
            break;
          }
          case 'distributed_cancel_token_post_deserialize_null': {
            // Serialize a Context that DOES hold a token: the invariant is that
            // a token cannot ride across a process boundary, so the outbound
            // wire form must not carry it in the first place. Round-tripping a
            // hand-written payload with no token in it asserts nothing.
            const withToken = Context.create(undefined, undefined, new CancelToken());
            const wire = withToken.toJSON();
            // apcore#92: asserted against the value, not gated on its truthiness.
            expect(
              Object.keys(wire).filter((k) => /cancel|token/i.test(k)).length === 0 &&
                !JSON.stringify(wire).includes('CancelToken'),
            ).toBe(expected['no_in_context_token_rides_across_processes']);
            const restored = Context.fromJSON(wire);
            expect(restored.cancelToken).toBe(expected['cancel_token_after_deserialize']);
            break;
          }
          case 'distributed_global_deadline_post_deserialize_null': {
            // Same shape: serialize a Context that HAS a global_deadline and
            // assert the field never reaches the wire, so a remote deadline
            // cannot ride in on it.
            const withDeadline = Context.create(
              undefined, undefined, undefined, undefined, undefined, 1234567890.5,
            );
            const wire = withDeadline.toJSON();
            // apcore#92: asserted against the value, not gated on its truthiness.
            expect(
              Object.keys(wire).filter((k) => /deadline/i.test(k)).length === 0 &&
                !JSON.stringify(wire).includes('1234567890.5'),
            ).toBe(expected['no_remote_deadline_rides_via_global_deadline_field']);
            const restored = Context.fromJSON(wire);
            expect(restored.globalDeadline).toBe(expected['global_deadline_after_deserialize']);
            break;
          }
          case 'tracestate_carried_inside_traceparent': {
            const tp = {
              version: '00',
              traceId: tc.input.trace_parent.trace_id,
              parentId: tc.input.trace_parent.parent_id,
              traceFlags: tc.input.trace_parent.trace_flags,
              tracestate: tc.input.trace_parent.tracestate,
            };
            const ctx = Context.create(null, tp as any);
            expect(ctx.traceId).toBe(expected['trace_id']);
            // Tracestate is preserved via the two scalar keys (cross-language
            // parity: `_apcore.trace.flags` + `_apcore.trace.state`).
            // apcore#92: asserted against the value, not gated on its truthiness.
            expect(deepEq(ctx.data['_apcore.trace.state'], tp.tracestate)).toBe(
              expected['tracestate_preserved'],
            );
            const params = createParamNames();
            expect(params).toEqual(NORMATIVE_CREATE_PARAMS);
            expect(params.filter((p) => /trace_?state/i.test(p)).length === 0).toBe(
              expected['no_separate_tracestate_parameter'],
            );
            break;
          }
          default:
            throw new Error(`unhandled fixture case: ${tc.id}`);
        }
      });
    });
  });
});
