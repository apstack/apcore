import { execFileSync, spawnSync } from 'node:child_process';
import { createHash } from 'node:crypto';
import { appendFileSync, readFileSync } from 'node:fs';
import { setTimeout } from 'node:timers/promises';

const packageName = 'apcore-js';
const registry = `https://registry.npmjs.org/${packageName}`;
const stableVersion = /^(0|[1-9]\d*)\.(0|[1-9]\d*)\.(0|[1-9]\d*)$/;
const commitSha = /^[a-f0-9]{40}$/;

export function resolveRelease({ commit, manifest, onMain, requestedVersion }) {
  if (!commitSha.test(commit)) throw new Error('Expected a full Git commit SHA');
  if (!onMain) throw new Error('Release commit must be reachable from main');
  if (manifest.name !== packageName) throw new Error(`Expected package ${packageName}`);
  if (typeof manifest.version !== 'string' || !stableVersion.test(manifest.version)) {
    throw new Error('Expected a stable X.Y.Z release version');
  }
  if (requestedVersion !== undefined && requestedVersion !== manifest.version) {
    throw new Error(`Requested version ${requestedVersion} does not match package.json (${manifest.version})`);
  }
  return { commit, version: manifest.version, tag: `core/typescript/v${manifest.version}` };
}

async function getMetadata(selector, request) {
  const response = await request(`${registry}/${encodeURIComponent(selector)}`, {
    headers: { 'Cache-Control': 'no-cache' },
    signal: AbortSignal.timeout(15_000),
  });
  if (response.status === 404) return null;
  if (!response.ok) throw new Error(`npm registry returned HTTP ${response.status} for ${packageName}@${selector}`);
  return response.json();
}

function isOlder(candidate, latest) {
  const core = (version) => version.split(/[-+]/, 1)[0].split('.').map(BigInt);
  const current = core(latest);
  const proposed = core(candidate);
  const difference = proposed.findIndex((part, index) => part !== current[index]);
  return difference !== -1 && proposed[difference] < current[difference];
}

async function matchesPublishedPackage(version, integrity, request = fetch) {
  const published = await getMetadata(version, request);
  if (!published) return false;
  if (published.name !== packageName || published.version !== version || published.dist?.integrity !== integrity) {
    throw new Error(`Registry integrity mismatch for ${packageName}@${version}`);
  }
  return true;
}

export async function checkRegistry(version, integrity, request = fetch) {
  if (await matchesPublishedPackage(version, integrity, request)) return 'published';
  const latest = await getMetadata('latest', request);
  if (latest && isOlder(version, latest.version)) throw new Error(`${version} is older than npm latest (${latest.version})`);
  return 'missing';
}

function plan() {
  const { RELEASE_COMMIT: commit, RELEASE_VERSION, GITHUB_EVENT_NAME } = process.env;
  if (!commitSha.test(commit)) throw new Error('Expected a full Git commit SHA');
  const onMain = spawnSync('git', ['merge-base', '--is-ancestor', commit, 'refs/remotes/origin/main']).status === 0;
  if (!onMain) throw new Error('Release commit must be reachable from main');
  const manifest = JSON.parse(execFileSync('git', ['show', `${commit}:typescript/package.json`], { encoding: 'utf8' }));
  const requestedVersion = GITHUB_EVENT_NAME === 'workflow_dispatch' ? (RELEASE_VERSION ?? '') : undefined;
  const release = resolveRelease({ commit, manifest, onMain, requestedVersion });
  const tagRef = `refs/tags/${release.tag}`;
  if (spawnSync('git', ['show-ref', '--verify', '--quiet', tagRef]).status === 0) {
    const tagged = execFileSync('git', ['rev-parse', `${tagRef}^{commit}`], { encoding: 'utf8' }).trim();
    if (tagged !== commit) throw new Error(`Tag ${release.tag} points to ${tagged}, expected ${commit}`);
  }
  for (const [key, value] of Object.entries(release)) appendFileSync(process.env.GITHUB_OUTPUT, `${key}=${value}\n`);
}

function tarballIntegrity() {
  return `sha512-${createHash('sha512').update(readFileSync(process.env.TARBALL)).digest('base64')}`;
}

async function main(command) {
  if (command === 'plan') return plan();
  if (command === 'digest') return console.log(tarballIntegrity());
  const { RELEASE_VERSION: version, EXPECTED_INTEGRITY: integrity } = process.env;
  if (command === 'check') {
    if (tarballIntegrity() !== integrity) throw new Error('Downloaded Actions artifact failed integrity verification');
    return console.log(await checkRegistry(version, integrity));
  }
  if (command !== 'verify') throw new Error(`Unknown release command ${command}`);
  for (let attempt = 0; attempt < 21; attempt++) {
    if (await matchesPublishedPackage(version, integrity)) return;
    if (attempt < 20) await setTimeout(15_000);
  }
  throw new Error(`npm did not return ${packageName}@${version} within five minutes of publication`);
}

if (import.meta.main) await main(process.argv[2]);
