/** Host-owned artifact metadata and bounded reads. */
import { InvalidInputError } from './errors.js';
import { Identity } from './identity.js';

/** @internal The ASCII opaque identifier shared by the parser and schema profile. */
export const ARTIFACT_ID_PATTERN = '^[A-Za-z0-9_-]{1,128}$(?![\\s\\S])';
/** @internal RFC 6838 restricted-name alphabet in normalized lowercase. */
export const ARTIFACT_MEDIA_TYPE_PATTERN = '^[a-z0-9][a-z0-9!#$&^_.+\\-]{0,126}/[a-z0-9][a-z0-9!#$&^_.+\\-]{0,126}$(?![\\s\\S])';
const opaqueId = new RegExp(ARTIFACT_ID_PATTERN);
const mediaType = new RegExp(ARTIFACT_MEDIA_TYPE_PATTERN);
const DEFAULT_READ_LIMIT = 8_388_608;
const byteLength = Object.getOwnPropertyDescriptor(Object.getPrototypeOf(Uint8Array.prototype), 'byteLength')!.get!;

/** An opaque JSON reference scoped to the host's selected artifact store. */
export interface ArtifactRef {
  readonly id: string;
  readonly media_type: string;
  readonly size_bytes: number;
}

export interface ArtifactContent {
  readonly ref: ArtifactRef;
  readonly content: Uint8Array;
}

/** Authorize each read for the current identity and enforce the limit before allocating bytes. */
export interface ArtifactStore {
  read(id: string, identity: Identity, maxBytes: number): Promise<ArtifactContent | null>;
}

/** @internal */
export function isCanonicalArtifactMediaType(value: unknown): value is string {
  return typeof value === 'string' && mediaType.test(value);
}

/** @internal */
export function isArtifactByteCount(value: unknown): value is number {
  return typeof value === 'number' && Number.isSafeInteger(value) && value >= 0;
}

/** Parse and detach a closed reference without revealing its contents in diagnostics. */
export function parseArtifactRef(value: unknown): ArtifactRef {
  try {
    const parsed = artifactReference(value);
    if (parsed !== null) return parsed;
  } catch {
    // Reflecting a hostile object must not disclose contents in the diagnostic.
  }
  throw new InvalidInputError('Invalid artifact reference');
}

function artifactReference(value: unknown): ArtifactRef | null {
  if (value === null || typeof value !== 'object' || Array.isArray(value)) return null;
  const prototype = Object.getPrototypeOf(value);
  if (prototype !== Object.prototype && prototype !== null) return null;
  const descriptors = Object.getOwnPropertyDescriptors(value);
  if (Reflect.ownKeys(descriptors).length !== 3) return null;
  const id = ownValue(descriptors['id']);
  const media = ownValue(descriptors['media_type']);
  const size = ownValue(descriptors['size_bytes']);
  if (typeof id !== 'string' || !opaqueId.test(id) || !isCanonicalArtifactMediaType(media) || !isArtifactByteCount(size)) {
    return null;
  }
  return Object.freeze({ id, media_type: media, size_bytes: size === 0 ? 0 : size });
}

function ownValue(descriptor: PropertyDescriptor | undefined): unknown {
  return descriptor?.enumerable && Object.hasOwn(descriptor, 'value') ? descriptor.value : undefined;
}

/** Read authorized bytes for a reference using an identity supplied by the trusted host. */
export async function readArtifact(
  store: ArtifactStore,
  reference: ArtifactRef,
  identity: Identity,
  maxBytes = DEFAULT_READ_LIMIT,
): Promise<ArtifactContent | null> {
  const ref = parseArtifactRef(reference);
  if (!isArtifactByteCount(maxBytes)) throw new InvalidInputError('Invalid artifact read limit');
  if (!(identity instanceof Identity) || typeof identity.id !== 'string' || identity.id.length === 0) {
    throw new InvalidInputError('Artifact reads require a trusted identity');
  }
  if (ref.size_bytes > maxBytes) return null;
  const result = await store.read(ref.id, identity, Math.min(maxBytes, ref.size_bytes));
  if (result == null) return null;
  try {
    const stored = artifactReference(result.ref);
    const content = result.content;
    if (!stored || stored.id !== ref.id || stored.media_type !== ref.media_type || stored.size_bytes !== ref.size_bytes ||
      !(content instanceof Uint8Array) || byteLength.call(content) !== ref.size_bytes) return null;
    const snapshot = new Uint8Array(ref.size_bytes);
    snapshot.set(content);
    return { ref: stored, content: snapshot };
  } catch {
    return null;
  }
}
