/** Node test assembly for the pre-slim source-level integration suite. */
/** Filesystem capability for a Node discovery instance. */
import { randomUUID } from 'node:crypto';
import { realpathSync } from 'node:fs';
import * as path from 'node:path';
import { pathToFileURL } from 'node:url';
import { loadIdMap, loadMetadata } from './legacy-metadata.js';
import type { DiscoveredModule } from './discovery-types.js';

/** Filesystem services supplied by a discovery extension. */
export interface RegistryFilesystem {
  fs: {
    realpathSync: { native(path: string): string };
  };
  path: {
    isAbsolute(path: string): boolean;
    resolve(...paths: string[]): string;
  };
  entryPointSpecifier(filePath: string, reload: boolean): string;
  loadIdMap(idMapPath: string): Record<string, Record<string, unknown>>;
  loadMetadata(metaPath: string): Record<string, unknown>;
  scanExtensions(root: string, maxDepth?: number, followSymlinks?: boolean, ignorePatterns?: readonly string[]): DiscoveredModule[];
  scanMultiRoot(
    roots: Array<Record<string, unknown>>, maxDepth?: number, followSymlinks?: boolean, ignorePatterns?: readonly string[],
  ): DiscoveredModule[];
}
import { scanExtensions, scanMultiRoot } from './legacy-scanner.js';

export function createRegistryFilesystem(): RegistryFilesystem {
  const cacheNamespace = randomUUID();
  let reloadGeneration = 0;
  return {
    fs: {
      realpathSync,
    },
    path,
    entryPointSpecifier(filePath: string, reload: boolean): string {
      const url = pathToFileURL(filePath);
      if (reload) {
        url.searchParams.set('apcore-reload', `${cacheNamespace}-${++reloadGeneration}`);
      }
      return url.href;
    },
    loadIdMap,
    loadMetadata,
    scanExtensions,
    scanMultiRoot,
  };
}
