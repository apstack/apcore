// APCore Protocol — ID conflict detection (Algorithm A03)
// Compatibility re-export: conflict checks now live in `crate::registry::validation`.

pub use crate::registry::validation::{
    detect_id_conflicts, ConflictResult, ConflictSeverity, ConflictType,
};
