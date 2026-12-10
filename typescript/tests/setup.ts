// Conformance-harness switch: Core production clients do not auto-register sys_modules.
(globalThis as { __APSTACK_TEST_SUPPORT__?: boolean }).__APSTACK_TEST_SUPPORT__ = true;
