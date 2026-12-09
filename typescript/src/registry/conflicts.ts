/**
 * ID conflict detection (Algorithm A03).
 *
 * Compatibility re-export: conflict checks now live in `./validation.js`.
 */

export {
  detectIdConflicts,
  type ConflictResult,
  type ConflictSeverity,
  type ConflictType,
} from './validation.js';
