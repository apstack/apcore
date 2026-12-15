/**
 * Every governance reader sees the same two sources (PROTOCOL_SPEC §7.4, D-96).
 *
 * D-96 settled that the approval gate fires on the UNION of the governance
 * sources, and recorded that it was "unobservable in implementations whose
 * descriptors are derived from the module (apcore-python, apcore-typescript),
 * which is why the union costs them nothing."
 *
 * **That was wrong, and this file is the proof.** These descriptors are not
 * derived — `mergeModuleMetadata` folds a `*_meta.yaml` / `metadata`
 * declaration into them with YAML > code precedence, so an operator has a
 * second place to declare governance that the module instance never carries.
 * Every governance reader here read the instance alone, so a metadata source
 * declaring `requires_approval: true` reached `getDefinition()` and the
 * manifest, and reached **no gate**: the module executed with an approval
 * handler configured and the handler never consulted.
 *
 * Why a union rather than `mergeAnnotations`' YAML > code precedence: the merge
 * lets the weaker declaration win in *both* directions. A metadata `false`
 * would cancel a module that asks to be gated, and a metadata `true` reached
 * only the descriptor. Both are fail-OPEN, and on an approval gate the
 * direction is the whole argument. The controls at the bottom pin both.
 */

import { AllowAllAuthorizer as LocalTestAuthorizer } from '../src/authorizer.js';
import { NoopAuditSink as LocalTestAuditSink } from '../src/audit.js';
import { describe, it, expect, vi } from 'vitest';
import { InMemoryGovernedApprovalHandler } from '../src/approval.js';
import { Registry } from '../src/registry/registry.js';
import { Executor } from '../src/executor.js';

const MODULE_ID = 'executor.probe.governance';

/** Declares no governance in code. The operator declares it in metadata. */
const plainModule = {
  inputSchema: { type: 'object' },
  outputSchema: { type: 'object' },
  description: 'declares nothing in code',
  execute: async () => ({ ran: true }),
};

/** Declares the requirement in code, so metadata must not be able to cancel it. */
const declaringModule = {
  ...plainModule,
  description: 'declares requiresApproval in code',
  annotations: { requiresApproval: true },
};

function countingHandler() {
  const handler = new InMemoryGovernedApprovalHandler('approved');
  const requestApproval = vi.spyOn(handler, 'requestApproval');
  return { handler, requestApproval };
}

function executorOver(registry: Registry, handler?: InMemoryGovernedApprovalHandler): Executor {
  return new Executor({
    registry,
    authorizer: new LocalTestAuthorizer(),
    auditSink: new LocalTestAuditSink(),
    governedApprovalHandler: handler,
  });
}

describe('metadata-declared governance is enforced (D-96)', () => {
  it('the gate fires on a metadata-declared requirement', async () => {
    const registry = new Registry();
    registry.register(MODULE_ID, plainModule, undefined, {
      annotations: { requires_approval: true },
    });
    const h = countingHandler();

    await executorOver(registry, h.handler).call(MODULE_ID, {});

    // The bypass: before this fix the module executed with a handler
    // configured and the handler was never consulted.
    expect(h.requestApproval).toHaveBeenCalledOnce();
  });

  it('the request carries the metadata-declared destructive flag', async () => {
    const registry = new Registry();
    registry.register(MODULE_ID, plainModule, undefined, {
      annotations: { requires_approval: true, destructive: true },
    });
    const h = countingHandler();

    await executorOver(registry, h.handler).call(MODULE_ID, {});

    // A handler routing by risk takes the low-risk path when told
    // destructive=false for a call the operator marked high-risk.
    expect(h.requestApproval).toHaveBeenCalledExactlyOnceWith(expect.objectContaining({
      annotations: expect.objectContaining({ destructive: true }),
    }));
  });

  it('preflight reports a metadata-declared requirement', async () => {
    const registry = new Registry();
    registry.register(MODULE_ID, plainModule, undefined, {
      annotations: { requires_approval: true },
    });

    const report = await executorOver(registry).validate(MODULE_ID, {});

    // §7.9.5: reporting false sends the caller into a gate it was told
    // would not fire.
    expect((report as any).requiresApproval).toBe(true);
  });

  it('governanceState reads a metadata-declared requirement', () => {
    const registry = new Registry();
    registry.registerInternal('system.control.probe', plainModule);
    // The merged slot is the operator's door; reach it the way the registry
    // itself records it.
    (registry as any)._moduleMeta.get('system.control.probe')['annotations'] = {
      requiresApproval: true,
    };

    // A serve-time adapter may refuse to start over this flag.
    expect(executorOver(registry).governanceState().allControlModulesRequireApproval).toBe(true);
  });


});

describe('the union is a union', () => {
  it('a metadata false does not cancel a code-declared requirement', async () => {
    const registry = new Registry();
    registry.register(MODULE_ID, declaringModule, undefined, {
      annotations: { requires_approval: false },
    });
    const h = countingHandler();

    await executorOver(registry, h.handler).call(MODULE_ID, {});

    expect(h.requestApproval).toHaveBeenCalledOnce();
  });

  it('no gate when neither source declares one', async () => {
    // The control — without it a hardcoded `true` would pass every test above.
    const registry = new Registry();
    registry.register(MODULE_ID, plainModule);
    const h = countingHandler();

    await executorOver(registry, h.handler).call(MODULE_ID, {});

    expect(h.requestApproval).not.toHaveBeenCalled();
    expect((await executorOver(registry).validate(MODULE_ID, {}) as any).requiresApproval).toBe(false);
  });
});
