import assert from 'node:assert/strict';
import { test } from 'node:test';
import { checkRegistry, releaseOutputs, resolveRelease } from './apcore-js-release.mjs';

const commit = 'a'.repeat(40);
const manifest = { name: 'apcore-js', version: '0.2.8' };
const integrity = 'sha512-example';

test('manual release derives its version and tag from the selected commit manifest', () => {
  assert.deepEqual(resolveRelease({ commit, manifest, onMain: true }), {
    commit, version: '0.2.8', tag: 'core/typescript/v0.2.8',
  });
});

test('release candidates use the next npm dist-tag, including rc.0', () => {
  const version = '0.35.0-rc.0';
  const release = resolveRelease({ commit, manifest: { ...manifest, version }, onMain: true });
  assert.equal(release.tag, `core/typescript/v${version}`);
  assert.equal(releaseOutputs(release).dist_tag, 'next');
  assert.equal(releaseOutputs({ ...release, version: '0.35.0' }).dist_tag, 'latest');
});

test('release validation rejects wrong refs, packages, and versions', () => {
  const release = { commit, manifest, onMain: true };
  assert.throws(() => resolveRelease({ ...release, commit: 'main' }), /full Git commit SHA/);
  assert.throws(() => resolveRelease({ ...release, onMain: false }), /reachable from main/);
  assert.throws(() => resolveRelease({ ...release, manifest: { ...manifest, name: 'other' } }), /apcore-js/);
  assert.throws(() => resolveRelease({ ...release, manifest: { ...manifest, version: '0.2.8-rc.01' } }), /version/);
});

test('a version whose tag already exists is skipped instead of republished', () => {
  const release = { commit, version: '0.2.8', tag: 'core/typescript/v0.2.8' };
  assert.deepEqual(releaseOutputs({ ...release, tagged: undefined }), { ...release, dist_tag: 'latest', skip: 'false' });
  const earlier = 'b'.repeat(40);
  for (const tagged of [commit, earlier]) {
    const outputs = releaseOutputs({ ...release, tagged });
    assert.equal(outputs.skip, 'true');
    assert.match(outputs.reason, new RegExp(`already released from ${tagged}`));
  }
});

test('an existing version is reusable only when the uploaded bytes match', async () => {
  const request = async () => Response.json({ ...manifest, dist: { integrity } });
  assert.equal(await checkRegistry('0.2.8', integrity, request), 'published');
  await assert.rejects(checkRegistry('0.2.8', 'sha512-other', request), /integrity mismatch/);
});

test('registry errors are not mistaken for permission to publish', async () => {
  const notFound = async () => new Response(null, { status: 404 });
  const unavailable = async () => new Response(null, { status: 503 });
  assert.equal(await checkRegistry('0.2.8', integrity, notFound), 'missing');
  await assert.rejects(checkRegistry('0.2.8', integrity, unavailable), /HTTP 503/);
});

test('publishing an older version cannot move npm latest backward', async () => {
  const request = async (url) => url.endsWith('/latest')
    ? Response.json({ name: 'apcore-js', version: '0.2.9' })
    : new Response(null, { status: 404 });
  await assert.rejects(checkRegistry('0.2.8', integrity, request), /older than npm latest/);
});
