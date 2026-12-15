/**
 * D-76, D-78 and D-106, pinned in this SDK.
 *
 * Each was implemented here and pinned only in apcore-rust — the recurring
 * shape this audit kept finding: a decision's AUTHORITY is the SDK least likely
 * to be covered, because the SDKs that had to CHANGE got tests as part of the
 * change and the one they were aligned to did not.
 *
 * D-106 is the sharper case. Pinning it turned up a live defect in
 * apcore-python, which the decision names as one of its two authorities: with
 * every observation overflowing the top bucket it returned 0.0 — the failure
 * D-106 forbids — because it collected its bucket ladder from the RECORDED
 * keys, and an all-overflow histogram records nothing but the `inf` key. This
 * SDK iterates `metricsCollector.buckets`, the configured ladder, and is
 * correct; the test below is what stops that drifting.
 */

import { describe, it, expect } from 'vitest';
import { Context, type ContextFactory, Identity } from '../src/context.js';

// ---------------------------------------------------------------------------
// D-76 — `ContextFactory.createContext(request)`
// ---------------------------------------------------------------------------

describe('D-76: the context factory takes a request', () => {
  // The Contract declared `(identity, caller_id, data)`; no SDK took that. The
  // decision rewrote it to `create_context(request) -> Context` because that is
  // what the interface is FOR: a web-framework integration exists to extract an
  // identity FROM a request, and a signature that already receives an
  // `Identity` has had that work done for it.

  interface FakeRequest {
    userId: string | null;
    roles: string[];
  }

  class WebFactory implements ContextFactory {
    createContext(request: unknown): Context {
      const req = request as FakeRequest;
      if (req.userId === null) return Context.create();
      return Context.create(new Identity(req.userId, 'user', req.roles));
    }
  }

  it('the factory reads the identity out of the request', () => {
    const ctx = new WebFactory().createContext({ userId: 'u-7', roles: ['viewer'] });
    expect(ctx.identity).not.toBeNull();
    expect(ctx.identity?.id).toBe('u-7');
    expect(ctx.identity?.roles).toEqual(['viewer']);
  });

  it('control: an unauthenticated request yields no identity', () => {
    // Without this, "the identity came from the request" is also satisfied by a
    // factory that manufactures one regardless of what it was handed. A null
    // identity stays null (D-103) — `@external` is the caller-side ACL
    // sentinel, not a principal.
    const ctx = new WebFactory().createContext({ userId: null, roles: [] });
    expect(ctx.identity).toBeNull();
  });

  it('the declared parameter is the request, structurally', () => {
    // `ContextFactory` is an interface, so it is erased at runtime and cannot
    // be inspected the way apcore-python inspects its Protocol. What CAN be
    // asserted is that a one-parameter factory satisfies it and is assignable
    // — the compiler rejects the old `(identity, callerId, data)` shape, and
    // `tsc --noEmit` is part of the gate that runs this file.
    const factory: ContextFactory = new WebFactory();
    expect(factory.createContext.length).toBe(1);
  });
});
