// APCore 0.35 Runtime Assembly Surface (`apcore::runtime`).

pub use crate::approval::InMemoryApprovalHandler;
pub use crate::approval_scope::ScopedApprovalStore;
pub use crate::audit::InMemoryAuditSink;
pub use crate::authorizer::{
    safe_check_visibility, AllowAllAuthorizer, CallbackAuthorizer, DenyAllAuthorizer,
    StaticAllowlistAuthorizer,
};
pub use crate::client::{APCore, APCoreOptions, GovernedClientOptions};
pub use crate::clock::{FakeClock, SystemClock};
pub use crate::entry::{
    compile_bound_entry, compile_entry_scope, evaluate_assembly_matrix_case,
    project_safe_outcome_for_model, AclRootState, AuditDeclaration, BoundEntry,
    EffectiveAccessSource, EffectiveAuditMode, EntryAccessMode, EntryScope, EntrySpec,
    ImplicitAclState, PublicCatalogueState, PublicEntryAuthorizer, PublicOpenWorldGrant,
    ScopedAuthorizer,
};
pub use crate::executor::{Executor, ExecutorSettings, GovernanceState};
pub use crate::governed::{GovernedConfig, InvocationSnapshot};
pub use crate::lifecycle::{
    DrainAbortedContext, DrainContext, LifecycleFailure, LifecycleHook, LifecycleModuleReport,
    LifecycleOperation, LifecycleReport, ModuleReloader, ReloadOptions, ShutdownOptions,
    UnregisterOptions,
};
pub use crate::outcome::resolve_invocation_outcome;
pub use crate::policy::{ExecutionPolicy, PolicyRule};
pub use crate::registry::{GenerationHandle, Registry, SlotReloadReservation};

pub use crate::registry::SlotReloadReservation as ReloadReservation;
