// APCore Protocol — Registry module
// Spec reference: Module registry, discovery, and validation

#[allow(clippy::module_inception)]
pub mod registry;

pub mod metadata;
pub mod types;
pub mod validation;
pub mod version;

pub use metadata::{merge_module_metadata, parse_dependencies};
pub use registry::{
    module_id_pattern, registry_events, DependencyInfo,
    GenerationHandle, GenerationLease, ModuleDescriptor, ModuleValidator, OwnedReload, Registry,
    RegistryEvents, SlotReloadReservation, DEFAULT_MODULE_VERSION, MAX_MODULE_ID_LENGTH,
    MODULE_ID_PATTERN, REGISTRY_EVENTS, RESERVED_WORDS,
};
pub use types::DepInfo;
pub use validation::{
    detect_id_conflicts, validate_descriptor, ConflictResult, ConflictSeverity, ConflictType,
};
pub use version::{
    matches_version_hint, parse_semver, select_best_version, try_matches_version_hint,
    try_select_best_version, VersionedStore,
};
