/**
 * Package integrity tests.
 *
 * Verifies that the npm package is correctly configured for publishing:
 * - Entry points (main, types, exports) reference files that exist after build
 * - The "files" field restricts what gets published
 * - The "prepublishOnly" script ensures build runs before publish
 * - The VERSION constant matches package.json version
 */

import { describe, it, expect } from 'vitest';
import { existsSync } from 'node:fs';
import { resolve, join } from 'node:path';
import { readFileSync } from 'node:fs';

const ROOT = resolve(import.meta.dirname, '..');
const pkg = JSON.parse(readFileSync(join(ROOT, 'package.json'), 'utf-8'));

// Use a variable so TypeScript doesn't statically resolve the dist path during `tsc --noEmit`.
const DIST_ENTRY = resolve(ROOT, 'dist', 'index.js');

// The dist entry re-exports ~234 symbols across many modules. A cold import takes ~1.5s in
// isolation, but under full-suite parallelism (100+ test files) the first import can easily
// exceed the default 5s timeout. Give these tests headroom.
const IMPORT_TIMEOUT_MS = 30_000;

describe('package.json publishing config', () => {
  it('has "files" field that includes dist', () => {
    expect(pkg.files).toBeDefined();
    expect(pkg.files).toContain('dist');
  });

  it('"files" does not include source or dev directories', () => {
    const forbidden = ['src', 'tests', 'planning', 'coverage', '.claude', '.github'];
    for (const dir of forbidden) {
      expect(pkg.files, `files should not include "${dir}"`).not.toContain(dir);
    }
  });

  it('builds before creating a tarball, including locally packed candidates', () => {
    expect(pkg.scripts.prepack).toBeDefined();
    expect(pkg.scripts.prepack).toContain('build');
  });

  it('leaves the compiler and filesystem discovery entries to Kit', () => {
    for (const entry of ['compiler', 'discovery']) {
      expect(Object.hasOwn(pkg.exports, `./${entry}`)).toBe(false);
      expect(existsSync(resolve(ROOT, 'dist', `${entry}.js`))).toBe(false);
      expect(existsSync(resolve(ROOT, 'dist', `${entry}.d.ts`))).toBe(false);
    }
  });
});

describe('dist entry points exist', () => {
  it('main entry (./dist/index.js) exists', () => {
    const mainPath = resolve(ROOT, pkg.main);
    expect(existsSync(mainPath), `${pkg.main} should exist`).toBe(true);
  });

  it('types entry (./dist/index.d.ts) exists', () => {
    const typesPath = resolve(ROOT, pkg.types);
    expect(existsSync(typesPath), `${pkg.types} should exist`).toBe(true);
  });

  it('exports the same portable root for Node and browser', async () => {
    const rootEntry = pkg.exports['.'];
    expect(pkg.sideEffects).toBe(false);
    expect(rootEntry.default).toBe(pkg.main);
    expect(rootEntry.types).toBe(pkg.types);
    expect(pkg.browser).toBe(rootEntry.default);
    const root = await import(resolve(ROOT, rootEntry.default));
    const core = await import(resolve(ROOT, pkg.exports['./core'].default));
    expect(Object.keys(root)).toEqual(Object.keys(core));
    expect(root.APCore).toBe(core.APCore);
    expect(root.Registry).toBe(core.Registry);
    expect(root.AllowAllAuthorizer).toBe(core.AllowAllAuthorizer);
    expect(root).not.toHaveProperty('ACL');
    expect(root).not.toHaveProperty('detectOpenAiStrictIncompatibilities');
    expect(root).not.toHaveProperty('assertOpenAiStrictCompatible');
    expect(root).not.toHaveProperty('buildStrategyFromConfig');
    expect(root).not.toHaveProperty('registerStepType');
    expect(root.Registry.prototype).not.toHaveProperty('watch');
    expect(root.Registry.prototype).not.toHaveProperty('unwatch');
    expect(root.Registry.prototype).not.toHaveProperty('discover');
    expect(root.Registry.prototype).not.toHaveProperty('discoverMultiClass');
    expect(root).not.toHaveProperty('resolveDependencies');
    for (const name of ['CircuitBreakerMiddleware', 'CircuitBreakerState', 'CTX_CIRCUIT_STATE',
      'RetryMiddleware', 'RetryHintMiddleware', 'LoggingMiddleware', 'RETRY_COUNT_BASE']) {
      expect(root).not.toHaveProperty(name);
    }
  }, IMPORT_TIMEOUT_MS);

  it('ships exactly the portable Core exports and their declarations', () => {
    expect(Object.keys(pkg.exports).sort()).toEqual([
      '.',
      './context-keys',
      './contract',
      './core',
      './experimental',
      './perception',
      './runtime',
    ]);
    expect(pkg.peerDependencies).toBeUndefined();
    for (const [subpath, entry] of Object.entries(pkg.exports) as [string, { types: string; default: string }][]) {
      expect(existsSync(resolve(ROOT, entry.types)), subpath).toBe(true);
      expect(existsSync(resolve(ROOT, entry.default)), subpath).toBe(true);
    }
    for (const file of ['full.js', 'node-api.js', 'lifecycle-node.js', 'config.js', 'config-defaults.js', 'config-key-surface.js', 'bindings.js', 'pipeline-config.js', 'registry/node-filesystem.js', 'registry/scanner.js', 'registry/entry-point.js',
      'registry/dependencies.js', 'registry/multi-class.js', 'registry/metadata.js', 'utils/filesystem-path.js',
      'schema/loader.js', 'schema/ref-resolver.js', 'schema/openai-strict.js', 'observability/error-history.js',
      'middleware/platform-notify.js', 'observability/tracing.js', 'observability/tracing-config.js',
      'observability/batch-span-processor.js', 'middleware/circuit-breaker.js', 'middleware/logging.js', 'middleware/retry.js',
      'async-task.js', 'async-task.d.ts', 'observability/context-logger.js', 'observability/context-logger.d.ts']) {
      expect(existsSync(resolve(ROOT, 'dist', file)), file).toBe(false);
    }
  });

  it('leaves the dedicated Config entry to Kit', () => {
    expect(Object.hasOwn(pkg.exports, './config')).toBe(false);
    expect(existsSync(resolve(ROOT, 'dist/config-entry.js'))).toBe(false);
  });

  it('exposes observation without a bundled event sink', async () => {
    expect(Object.hasOwn(pkg.exports, './events')).toBe(false);
    expect(existsSync(resolve(ROOT, 'dist/events'))).toBe(false);
    expect(existsSync(resolve(ROOT, 'dist/legacy-event-sink.js'))).toBe(false);
    const core = await import(DIST_ENTRY);
    for (const name of ['EventEmitter', 'WebhookSubscriber', 'CircuitBreakerWrapper']) {
      expect(core).not.toHaveProperty(name);
    }
  }, IMPORT_TIMEOUT_MS);

  it('leaves Prometheus exposition to Kit', async () => {
    expect(Object.hasOwn(pkg.exports, './observability')).toBe(false);
    expect(existsSync(resolve(ROOT, 'dist/observability'))).toBe(false);
    const core = await import(DIST_ENTRY);
    expect(core).not.toHaveProperty('renderPrometheusMetrics');
  }, IMPORT_TIMEOUT_MS);

  it('top-level "browser" field points at the browser build', () => {
    expect(existsSync(resolve(ROOT, pkg.browser)), `${pkg.browser} should exist`).toBe(true);
  });
});

describe('dist exports are loadable', () => {
  it('can import the package entry point', async () => {
    const mod = await import(DIST_ENTRY);
    expect(mod).toBeDefined();
    expect(typeof mod).toBe('object');
  }, IMPORT_TIMEOUT_MS);

  it('exports key symbols', async () => {
    const mod = await import(DIST_ENTRY);
    // Core classes/functions that consumers depend on
    expect(mod.Registry).toBeDefined();
    expect(mod.Executor).toBeDefined();
    expect(mod.Context).toBeDefined();
    expect(mod).not.toHaveProperty('Config');
    expect(mod.AllowAllAuthorizer).toBeTypeOf('function');
    expect(mod).not.toHaveProperty('ACL');
    expect(mod.CancelToken).toBeDefined();
    expect(mod).not.toHaveProperty('MiddlewareManager');
    expect(mod).not.toHaveProperty('Middleware');
    expect(mod).not.toHaveProperty('ExecutionStrategy');
    expect(mod).not.toHaveProperty('PipelineEngine');
    expect(mod).not.toHaveProperty('AutoApproveHandler');
    expect(mod).not.toHaveProperty('NoopAuditSink');
    expect(mod).not.toHaveProperty('ExtensionManager');
    expect(mod).not.toHaveProperty('AsyncTaskManager');
    expect(mod).not.toHaveProperty('BindingLoader');
    expect(mod).not.toHaveProperty('SchemaLoader');
    expect(mod.SchemaValidator).toBeDefined();
    expect(mod).not.toHaveProperty('TracingMiddleware');
    expect(mod).not.toHaveProperty('MetricsCollector');
    expect(mod).not.toHaveProperty('ContextLogger');
    expect(mod).not.toHaveProperty('ObsLoggingMiddleware');
    expect(mod.Context.prototype).not.toHaveProperty('logger');
    expect(mod.TraceContext).toBeDefined();
    // Error classes
    expect(mod.ModuleError).toBeDefined();
    expect(mod.ErrorCodes).toBeDefined();
  }, IMPORT_TIMEOUT_MS);
});

describe('VERSION constant', () => {
  it('matches package.json version', async () => {
    const mod = await import(DIST_ENTRY);
    expect(mod.VERSION).toBe(pkg.version);
  }, IMPORT_TIMEOUT_MS);
});
