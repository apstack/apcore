import type { AccessDecision, AclProvider } from '../src/acl-provider.js';

/** A deterministic PDP double for tests that exercise the Core pipeline. */
export function testAccessProvider(
  access: AccessDecision['access'],
  approvalRequired = false,
): AclProvider {
  const decision = { access, approvalRequired, matchedRuleIndex: null, reason: 'test decision' };
  return {
    checkAccess: () => decision,
    evaluateVisibility: () => ({
      visible: access === 'allow',
      approvalRequired,
      approvalConditional: false,
    }),
  };
}
