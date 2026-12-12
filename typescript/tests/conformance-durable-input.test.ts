import { readFileSync } from 'node:fs';
import { join } from 'node:path';
import { Type } from '@sinclair/typebox';
import { describe, expect, it, vi } from 'vitest';
import {
  Context, createAnnotations, Executor, Identity, InputRequiredError,
  prepareInputResume, Registry, type PolicyEvaluationRequest,
} from '../src/index.js';
import { InMemoryGovernedApprovalHandler } from '../src/approval.js';
import { InMemoryAuditSink } from '../src/audit.js';
import { CallbackAuthorizer } from '../src/authorizer.js';
import { findFixturesRoot } from './spec-repo.js';

interface IdentityFixture { id: string; type: string; roles?: string[]; issuer?: string }
interface Case {
  id: string;
  record: unknown;
  identity: IdentityFixture | null;
  caller_id: string | null;
  answer: unknown;
  now_ms: number;
  expected: 'ready' | 'unavailable' | 'invalid';
  arguments?: Record<string, unknown>;
}
const fixture = JSON.parse(readFileSync(join(findFixturesRoot(), 'durable_input.json'), 'utf8')) as { test_cases: Case[] };
const requestId = '9b0b9d7134364bd4a37e55a137f094c3';
const moduleId = 'delivery.confirm';
const version = '1.2.3';
const expiry = 2000;
const now = 1999;
const principal = (roles = ['dispatcher']) => new Identity('alice', 'user', roles, {}, { issuer: 'fixture' });
const durableRecord = () => ({
  request_id: requestId, expires_at_ms: expiry, module_id: moduleId, module_version: version,
  caller_id: null, owner: { issuer: 'fixture', type: 'user', id: 'alice' },
  arguments: { job: 'job-1', options: { priority: true, optionsVersion: 0 } },
});

function policyRequest(args: Record<string, unknown>): PolicyEvaluationRequest {
  return {
    moduleId, moduleVersion: version, callerId: null, identity: principal(), arguments: args,
    sensitiveFields: [], signal: new AbortController().signal,
  };
}

describe('durable_input.json', () => {
  for (const trial of fixture.test_cases) {
    it(trial.id, () => {
      const identity = trial.identity && new Identity(
        trial.identity.id, trial.identity.type, trial.identity.roles, {}, { issuer: trial.identity.issuer },
      );
      const prepare = () => prepareInputResume(trial.record, trial.answer, identity, trial.caller_id, trial.now_ms);
      if (trial.expected === 'ready') {
        const resume = prepare();
        expect(resume.moduleId).toBe(moduleId);
        expect(resume.arguments).toEqual(trial.arguments);
        const request = { ...policyRequest(resume.arguments), identity, callerId: trial.caller_id };
        expect(resume.matches(request, trial.now_ms)).toBe(true);
        expect(resume.matches(request, (trial.record as { expires_at_ms: number }).expires_at_ms)).toBe(false);
      } else {
        expect(prepare).toThrow(expect.objectContaining({
          code: trial.expected === 'unavailable' ? 'INPUT_RESUME_UNAVAILABLE' : 'GENERAL_INVALID_INPUT',
        }));
      }
    });
  }
});

describe('durable input bindings', () => {
  it('serializes the pending error with correlator and expiry only', () => {
    const error = new InputRequiredError(requestId, expiry);
    const wire = error.toJSON();
    expect(wire).toEqual({ code: 'INPUT_REQUIRED', message: 'Additional input is required',
      details: { request_id: requestId, expires_at_ms: expiry }, timestamp: expect.any(String), retryable: false });
    expect(Object.isFrozen(error.details)).toBe(true);
    expect(() => new InputRequiredError('secret-invalid-id', expiry)).toThrow(expect.objectContaining({ code: 'GENERAL_INVALID_INPUT' }));
    expect(() => new InputRequiredError(requestId, 0)).toThrow(expect.objectContaining({ code: 'GENERAL_INVALID_INPUT' }));
  });

  it('rejects an invalid answer before inspecting an unavailable record', () => {
    const unread = vi.fn(() => undefined);
    const record = Object.defineProperty({}, 'request_id', { get: unread, enumerable: true });
    expect(() => prepareInputResume(record, BigInt(10), principal(), null, now)).toThrow(
      expect.objectContaining({ code: 'GENERAL_INVALID_INPUT', details: {} }),
    );
    expect(unread).not.toHaveBeenCalled();
  });

  it('keeps detached arguments bound by exact canonical equality', () => {
    const record = durableRecord();
    const answer = { values: ['north', false] };
    const resume = prepareInputResume(record, answer, principal(), null, now);
    const pristine = resume.arguments;
    expect(JSON.stringify(resume)).not.toContain('job-1');
    record.arguments.options.priority = false;
    answer.values[0] = 'east';
    (resume.arguments.options as typeof record.arguments.options).priority = false;
    expect(resume.arguments).toEqual(pristine);
    const reordered = { answer: { values: ['north', false] }, job: 'job-1', input_request_id: requestId,
      options: { optionsVersion: 0, priority: true } };
    const request = policyRequest(reordered);
    expect(resume.matches(request, now)).toBe(true);
    expect(resume.matches({ ...request, arguments: { ...reordered, options: { ...reordered.options, optionsVersion: -0 } } }, now)).toBe(false);
    expect(resume.matches({ ...request, arguments: { ...reordered, _approval_token: 'approval' } }, now)).toBe(false);
    expect(resume.matches({ ...request, moduleId: 'other.module' }, now)).toBe(false);
    expect(resume.matches({ ...request, moduleVersion: '1.2.4' }, now)).toBe(false);
    expect(resume.matches({ ...request, moduleVersion: null }, now)).toBe(false);
    expect(resume.matches({ ...request, callerId: 'other.caller' }, now)).toBe(false);
    expect(resume.matches({ ...request, identity: null }, now)).toBe(false);
    expect(resume.matches(request, expiry)).toBe(false);
    expect(resume.matches(request, NaN)).toBe(false);
    const terminal = new AbortController();
    terminal.abort();
    expect(resume.matches({ ...request, signal: terminal.signal }, now)).toBe(false);
  });

  it('rejects delegated or fabricated principals and keeps rejected record data out of errors', () => {
    const actor = new Identity('alice', 'user', [], {}, { issuer: 'fixture', scopes: ['delivery.confirm'] });
    const subject = new Identity('other', 'user', [], {}, { issuer: 'fixture', scopes: ['delivery.confirm'] });
    const delegated = subject.delegate(actor, ['delivery.confirm']);
    const record = durableRecord();
    for (const identity of [delegated, null, { id: 'alice', type: 'user', issuer: 'fixture' } as Identity]) {
      expect(() => prepareInputResume(record, 'north', identity, null, now)).toThrow(
        expect.objectContaining({ code: 'INPUT_RESUME_UNAVAILABLE', details: {} }),
      );
    }
    const unread = vi.fn(() => record.owner);
    const computed = Object.defineProperty({ ...record }, 'owner', { get: unread, enumerable: true });
    expect(() => prepareInputResume(computed, 'north', actor, null, now)).toThrow(
      expect.objectContaining({ code: 'INPUT_RESUME_UNAVAILABLE', details: {} }),
    );
    expect(unread).not.toHaveBeenCalled();
    const resume = prepareInputResume(record, 'north', actor, null, now);
    expect(resume.matches({ ...policyRequest(resume.arguments), identity: delegated }, now)).toBe(false);
    expect(() => prepareInputResume(record, BigInt(10), principal(), null, now)).toThrow(
      expect.objectContaining({ code: 'GENERAL_INVALID_INPUT', details: {} }),
    );
  });
});

const inputSchema = Type.Object({
  job: Type.String(), options: Type.Object({ priority: Type.Boolean(), optionsVersion: Type.Integer() }),
  input_request_id: Type.String(), answer: Type.String({ minLength: 1 }),
}, { additionalProperties: false });
async function registered(requiresApproval = false) {
  const registry = new Registry();
  const execute = vi.fn((args: Record<string, unknown>) => ({ receipt: args['answer'] }));
  await registry.register(moduleId, { description: 'Confirm a delivery', inputSchema,
    outputSchema: Type.Object({ receipt: Type.String() }), annotations: createAnnotations({ requiresApproval }), execute }, version);
  return { registry, execute };
}

function authorizerFor(evaluate: (request: PolicyEvaluationRequest) => boolean): CallbackAuthorizer {
  return new CallbackAuthorizer((request) => {
    const identity = request.context.identity;
    if (request.phase === 'pre_execute') {
      const hasAccess = request.callerId === null && identity?.roles.includes('dispatcher');
      return { verdict: hasAccess ? 'allow_conditional' : 'deny' };
    }
    if (request.inputs === null) return { verdict: 'deny' };
    return { verdict: evaluate({
      moduleId: request.moduleId,
      moduleVersion: request.moduleVersion,
      callerId: request.callerId,
      identity,
      arguments: request.inputs,
      sensitiveFields: [],
      signal: request.context.signal,
    }) ? 'allow' : 'deny' };
  });
}

describe('durable input on the governed pipeline', () => {
  it('enforces authorization, schema, selected version, validated arguments and live expiry before the effect', async () => {
    const { registry, execute } = await registered();
    const actor = principal();
    let resume = prepareInputResume(durableRecord(), 'north', actor, null, now);
    let clock = now;
    const evaluate = vi.fn((request: PolicyEvaluationRequest) => resume.matches(request, clock));
    const options = {
      registry,
      governed: true,
      authorizer: authorizerFor(evaluate),
      auditSink: new InMemoryAuditSink(),
    };
    const executor = new Executor(options);
    expect((await executor.validate(moduleId, resume.arguments, Context.create(actor))).valid).toBe(true);
    expect(execute).not.toHaveBeenCalled();
    await expect(executor.call(moduleId, resume.arguments, Context.create(actor))).resolves.toEqual({ receipt: 'north' });
    await expect(executor.call(moduleId, resume.arguments, Context.create(principal([])))).rejects.toMatchObject({ code: 'ACL_DENIED' });
    expect(evaluate).toHaveBeenCalledTimes(2);
    const invalid = prepareInputResume(durableRecord(), [], actor, null, now);
    await expect(executor.call(moduleId, invalid.arguments, Context.create(actor))).rejects.toMatchObject({ code: 'SCHEMA_VALIDATION_ERROR' });
    await expect(executor.call(moduleId, { ...resume.arguments, answer: 'east' }, Context.create(actor))).rejects.toMatchObject({ code: 'ACL_DENIED' });
    resume = prepareInputResume({ ...durableRecord(), module_version: '1.4.0' }, 'north', actor, null, now);
    await expect(executor.call(moduleId, resume.arguments, Context.create(actor))).rejects.toMatchObject({ code: 'ACL_DENIED' });
    resume = prepareInputResume(durableRecord(), 'north', actor, null, now);
    clock = expiry;
    await expect(executor.call(moduleId, resume.arguments, Context.create(actor))).rejects.toMatchObject({ code: 'ACL_DENIED' });
    clock = now;
    const rewritten = new Executor({
      ...options,
      normalizers: [(_id, args) => ({ ...args, answer: 'east' })],
    });
    await expect(rewritten.call(moduleId, resume.arguments, Context.create(actor))).rejects.toMatchObject({ code: 'ACL_DENIED' });
    expect(evaluate.mock.lastCall?.[0].arguments['answer']).toBe('east');
    expect(execute).toHaveBeenCalledOnce();
  });

  it('requires a fresh scoped approval and never treats the input ID as a credential', async () => {
    const { registry, execute } = await registered(true);
    const actor = principal();
    let resume = prepareInputResume(durableRecord(), 'north', actor, null, now);
    const handler = new InMemoryGovernedApprovalHandler('pending');
    const requestApproval = vi.spyOn(handler, 'requestApproval');
    const verifyApproval = vi.spyOn(handler, 'verifyApproval');
    const executor = new Executor({
      registry,
      governed: true,
      authorizer: authorizerFor((request) => resume.matches(request, now)),
      auditSink: new InMemoryAuditSink(),
      governedApprovalHandler: handler,
    });
    await expect(executor.call(moduleId, resume.arguments, Context.create(actor))).rejects.toMatchObject({
      code: 'APPROVAL_PENDING',
      approvalId: null,
    });
    const token = handler.lastIssuedCredential;
    const binding = requestApproval.mock.lastCall?.[0].binding;
    if (token === null || binding === undefined) throw new Error('Expected a bound pending grant');
    handler.issueGrant(token, binding);
    await expect(executor.call(moduleId, { ...resume.arguments, _approval_token: requestId }, Context.create(actor))).rejects.toMatchObject({ code: 'APPROVAL_DENIED' });
    await expect(executor.call(moduleId, { ...resume.arguments, answer: 'east', _approval_token: token }, Context.create(actor))).rejects.toMatchObject({ code: 'ACL_DENIED' });
    expect(execute).not.toHaveBeenCalled();
    expect(verifyApproval).toHaveBeenCalledTimes(1);

    const approved = { ...resume.arguments, _approval_token: token };
    await expect(executor.call(moduleId, approved, Context.create(actor))).resolves.toEqual({ receipt: 'north' });
    await expect(executor.call(moduleId, approved, Context.create(actor))).rejects.toMatchObject({ code: 'APPROVAL_DENIED' });
    expect(resume.arguments).not.toHaveProperty('_approval_token');
    resume = prepareInputResume({ ...durableRecord(), request_id: 'a'.repeat(32) }, 'north', actor, null, now);
    await expect(executor.call(moduleId, { ...resume.arguments, _approval_token: token }, Context.create(actor))).rejects.toMatchObject({ code: 'APPROVAL_DENIED' });
    expect(requestApproval).toHaveBeenCalledOnce();
    expect(verifyApproval).toHaveBeenCalledTimes(4);
    expect(execute).toHaveBeenCalledOnce();
  });
});
