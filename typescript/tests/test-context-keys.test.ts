/**
 * Tests for built-in context key constants.
 */

import { describe, it, expect } from 'vitest';
import {


  METRICS_STARTS,
  REDACTED_OUTPUT,

  ContextKey as SubpathContextKey,
} from '../src/context-keys.js';
import { ContextKey } from '../src/context-key.js';

describe('Built-in context keys', () => {
  it('METRICS_STARTS has correct name', () => {
    expect(METRICS_STARTS.name).toBe('_apcore.mw.metrics.starts');
  });

  it('REDACTED_OUTPUT has correct name', () => {
    expect(REDACTED_OUTPUT.name).toBe('_apcore.executor.redacted_output');
  });

  it('all keys are ContextKey instances', () => {
    for (const key of [


      METRICS_STARTS,
      REDACTED_OUTPUT,

    ]) {
      expect(key).toBeInstanceOf(ContextKey);
    }
  });

  // C5 (cross-language sync): the README advertises the `apcore-js/context-keys`
  // subpath — mapped to this module — as an entry point for `ContextKey<T>`
  // itself, not only for the pre-built constants.
  it('re-exports the ContextKey class from the context-keys subpath module', () => {
    expect(SubpathContextKey).toBeDefined();
    expect(SubpathContextKey).toBe(ContextKey);
    const custom = new SubpathContextKey<number>('app.custom');
    expect(custom.name).toBe('app.custom');
  });
});
