// APCore Protocol — Registry, Discoverer, ModuleValidator
// Spec reference: Module registration, discovery, validation, and descriptors

use parking_lot::{Mutex as ParkingLotMutex, RwLock};
use regex::Regex;
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::{
    atomic::{AtomicU64, Ordering},
    Arc, OnceLock, Weak,
};

use self::async_lifecycle::HookScope;
use crate::cancel::CancelToken;
use crate::errors::{ErrorCode, ModuleError};
use crate::lifecycle::{
    invalid_lifecycle_input, lifecycle_runtime, lifecycle_worker, DrainContext, DrainReasonKind,
    DrainTimeoutPolicy, LifecycleFailure, LifecycleHook, LifecycleKind, LifecycleOperation,
    LifecycleOutcome, LifecyclePhase, LifecycleStopReason, ShutdownOptions, UnregisterOptions,
    DEFAULT_CANCEL_GRACE_MS, DEFAULT_DRAIN_TIMEOUT_MS, LIFECYCLE_CALLBACK, REGISTRY_CALLBACK,
};
use crate::module::{
    Module, ModuleAnnotations, ModuleExample, ValidationErrorDetail, ValidationResult,
};
use crate::observer::{ObservationEvent, ObserverRegistry};
use crate::registry::metadata::parse_dependencies;
use crate::registry::types::DepInfo;
use crate::registry::validation::{detect_id_conflicts, ConflictSeverity, ConflictType};
use futures_util::FutureExt;
use serde_json::{json, Value};
use std::time::Duration;
use tokio::time::Instant;

#[path = "async_lifecycle.rs"]
mod async_lifecycle;

/// Join the `message` field of each validation error detail into a single
/// comma-separated string for human-readable error reporting.
fn join_validation_messages(errors: &[ValidationErrorDetail]) -> String {
    errors
        .iter()
        .map(|e| e.message.as_str())
        .collect::<Vec<_>>()
        .join(", ")
}

/// Cross-language compatible module descriptor.
///
/// Aligned with `apcore-python.ModuleDescriptor` and
/// `apcore-typescript.ModuleDescriptor`.  All fields match `PROTOCOL_SPEC`
/// section 5.2.  The `enabled` field is a Rust-specific runtime addition
/// used by `Registry::disable()` / `Registry::enable()` for module toggling.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ModuleDescriptor {
    /// Canonical module identifier (e.g. "math.add").
    pub module_id: String,
    /// Human-readable display name (optional).
    #[serde(default)]
    pub name: Option<String>,
    /// One-line description of what the module does.
    #[serde(default)]
    pub description: String,
    /// Long-form documentation (Markdown).
    #[serde(default)]
    pub documentation: Option<String>,
    /// JSON Schema for the module's input.
    pub input_schema: serde_json::Value,
    /// JSON Schema for the module's output.
    pub output_schema: serde_json::Value,
    /// Semantic version string.
    #[serde(default = "default_version")]
    pub version: String,
    /// Categorisation tags.
    #[serde(default)]
    pub tags: Vec<String>,
    /// Behavioural annotations (readonly, destructive, etc.).
    #[serde(default)]
    pub annotations: Option<ModuleAnnotations>,
    /// Example invocations.
    #[serde(default)]
    pub examples: Vec<ModuleExample>,
    /// Arbitrary metadata for display overlays, AI intent hints, and version hints.
    #[serde(default)]
    pub metadata: HashMap<String, serde_json::Value>,
    /// UI display metadata (optional). Mirrors `display` in Python/TypeScript SDKs.
    #[serde(default)]
    pub display: Option<serde_json::Value>,
    /// ISO 8601 date string (YYYY-MM-DD) after which this module is removed.
    #[serde(default)]
    pub sunset_date: Option<String>,
    /// Module dependencies.
    #[serde(default)]
    pub dependencies: Vec<DependencyInfo>,
    /// Runtime-only: whether the module is enabled (not in `PROTOCOL_SPEC`).
    #[serde(default = "default_enabled", skip_serializing)]
    pub enabled: bool,
}

fn default_version() -> String {
    DEFAULT_MODULE_VERSION.to_string()
}

fn default_enabled() -> bool {
    true
}

/// Dependency information for a module.
///
/// **Wire name (SYS-12):** the constraint is serialized as `version`, which is
/// how the metadata YAML input spells it ([`DepInfo::version`]) and how
/// apcore-python and apcore-typescript emit it from `system.manifest.module` /
/// `system.manifest.full`. The Rust field keeps the more explicit
/// `version_constraint` name; only the wire form is renamed, so a manifest
/// consumer reading `dependencies[].version` gets an answer on all three SDKs.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DependencyInfo {
    pub module_id: String,
    #[serde(rename = "version")]
    pub version_constraint: String,
    #[serde(default)]
    pub optional: bool,
}

impl From<DepInfo> for DependencyInfo {
    /// Lift a parsed metadata dependency into the descriptor's shape.
    ///
    /// The two types differ only in how "no version constraint" is spelled:
    /// [`DepInfo::version`] is `Option<String>` (the YAML/metadata form, where
    /// the key may simply be absent) while [`DependencyInfo::version_constraint`]
    /// is a plain `String`. The empty string is the descriptor's "unconstrained"
    /// value — `ReloadModule::topo_sort_modules` maps it straight back to
    /// `None`, so the round trip is lossless.
    fn from(dep: DepInfo) -> Self {
        Self {
            module_id: dep.module_id,
            version_constraint: dep.version.unwrap_or_default(),
            optional: dep.optional,
        }
    }
}

/// Read `metadata["dependencies"]` — the cross-language metadata shape, a list
/// of `{module_id, version?, optional?}` objects — into descriptor dependencies.
///
/// This is the canonical four-argument `register`'s only source of declared
/// dependencies: the [`Module`] trait exposes no `dependencies()` method, so
/// unlike `description()` / `tags()` / `annotations()` there is nothing to fall
/// back to in code. apcore-python (`merge_module_metadata`, code fallback via
/// `getattr(module, "dependencies", [])`) and apcore-typescript
/// (`mergeModuleMetadata`) accept exactly this shape through their own
/// `register(module_id, module, version?, metadata?)`.
///
/// A `dependencies` value that is not an array means "none declared" rather
/// than an error: nothing validates this key (no schema describes it), so a
/// scalar can arrive here from hand-written YAML or a hand-built metadata map.
pub(crate) fn dependencies_from_metadata(
    metadata: &HashMap<String, serde_json::Value>,
) -> Vec<DependencyInfo> {
    metadata
        .get("dependencies")
        .and_then(|v| v.as_array())
        .map(|arr| {
            parse_dependencies(arr)
                .into_iter()
                .map(DependencyInfo::from)
                .collect()
        })
        .unwrap_or_default()
}

/// Trait for validating module implementations.
pub trait ModuleValidator: Send + Sync {
    /// Validate a module against the protocol contract.
    ///
    /// `descriptor` is optional — pass `Some(&descriptor)` when a full
    /// `ModuleDescriptor` is available, or `None` for schema-free validation.
    /// Returning a non-empty `ValidationResult.errors` causes `register()` to
    /// reject the module.
    ///
    /// Aligned with `apcore-python.ModuleValidator.validate(module)` and
    /// `apcore-typescript.ModuleValidator.validate(module)`.
    fn validate(
        &self,
        module: &dyn Module,
        descriptor: Option<&ModuleDescriptor>,
    ) -> ValidationResult;
}

/// Type alias for the event callback closure.
pub type ModuleCallbackFn = dyn Fn(&str, &dyn Module) + Send + Sync;
type CallbackMap = HashMap<String, Vec<(u64, Arc<ModuleCallbackFn>)>>;

fn run_module_callbacks(
    event: &str,
    name: &str,
    module: &dyn Module,
    callbacks: Vec<Arc<ModuleCallbackFn>>,
) {
    for callback in callbacks {
        if std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| callback(name, module)))
            .is_err()
        {
            tracing::error!(module_id = name, event, "Registry callback panicked");
        }
    }
}

fn run_on_unload(name: &str, module: &dyn Module) -> bool {
    let completed =
        std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| module.on_unload())).is_ok();
    if !completed {
        tracing::error!(module_id = name, "Module on_unload panicked");
    }
    completed
}

/// Type alias for the on_load_failed callback closure (Issue #65).
type LoadFailedCallbackFn = dyn Fn(&str, &ModuleError) + Send + Sync;

/// Reserved words that cannot be used as the first segment of a module ID.
///
/// Aligned with the Python and TypeScript SDKs to ensure cross-language consistency.
pub const RESERVED_WORDS: &[&str] = &[
    "system", "internal", "core", "apcore", "plugin", "schema", "acl",
];

/// Namespace reserved for programmatically-registered modules synthesized at
/// runtime.
///
/// Per protocol-spec §2.5.1. IDs in this namespace MUST be registered through
/// [`Registry::register`] / [`Registry::register_module`] only; the filesystem
/// discoverer rejects matching IDs because the namespace has no
/// directory-rooted source of truth, and [`Registry::register_internal`]
/// rejects them so sys/internal modules cannot squat on the prefix.
///
/// The trailing dot is required so module IDs whose first segment merely
/// *starts with* `ephemeral` (e.g. `ephemerals`) are not falsely classified.
///
/// Cross-language alignment: matches `EPHEMERAL_NAMESPACE_PREFIX` in
/// apcore-python.
pub const EPHEMERAL_NAMESPACE_PREFIX: &str = "ephemeral.";

/// Return `true` when `module_id` belongs to the reserved `ephemeral.*`
/// namespace (either the bare segment `ephemeral` or any descendant).
///
/// Aligned with apcore-python's `_is_ephemeral`.
#[must_use]
pub fn is_ephemeral_module_id(module_id: &str) -> bool {
    module_id == "ephemeral" || module_id.starts_with(EPHEMERAL_NAMESPACE_PREFIX)
}

/// Return `true` if the descriptor's annotations declare `discoverable=true`
/// (or if no annotations / no descriptor are present — default-discoverable).
///
/// Aligned with apcore-python's `Registry._is_discoverable`.
fn descriptor_is_discoverable(descriptor: Option<&ModuleDescriptor>) -> bool {
    match descriptor {
        Some(desc) => desc.annotations.as_ref().is_none_or(|ann| ann.discoverable),
        None => true,
    }
}

/// Maximum allowed length for a module ID.
///
/// Per `PROTOCOL_SPEC` §2.7 EBNF constraint #1. 192 is filesystem-safe
/// (`192 + ".binding.yaml".len() = 205 < 255`-byte filename limit on
/// ext4/xfs/NTFS/APFS/btrfs) and accommodates Java/.NET deep-namespace
/// FQN-derived IDs. Bumped from 128 in spec 1.6.0-draft (2026-04-08).
///
/// Aligned with `apcore-python` and `apcore-typescript` `MAX_MODULE_ID_LENGTH`.
pub const MAX_MODULE_ID_LENGTH: usize = 192;

/// Default module version when a caller does not supply one.
///
/// Used by [`ModuleDescriptor`]'s serde default, by
/// [`Registry::register_module`]'s auto-built descriptor, and by
/// [`crate::client::APCore::module`]. Aligned with `apcore-python`'s default.
pub const DEFAULT_MODULE_VERSION: &str = "1.0.0";

/// Standard registry event names per `PROTOCOL_SPEC` §12.2.
///
/// All SDKs **MUST** export these event names as named constants so that
/// consumers do not hardcode the underlying string literals. Aligned with
/// `apcore-python.REGISTRY_EVENTS` and `apcore-typescript.REGISTRY_EVENTS`.
///
/// Usage: `registry.on(RegistryEvents::REGISTER, callback);` — or
/// `registry.on(registry_events::REGISTER, callback);` for the free-standing
/// constants below. The dotted `REGISTRY_EVENTS.REGISTER` spelling this
/// comment used to show is Python/TypeScript syntax and does not compile in
/// Rust: `REGISTER` is an associated const on [`RegistryEvents`], reachable
/// only through the type, never through a value of it.
pub mod registry_events {
    /// Fired after a module is successfully registered.
    pub const REGISTER: &str = "register";

    /// Fired before a module is removed from the registry.
    pub const UNREGISTER: &str = "unregister";

    /// Every event name this implementation can emit, and therefore the exact
    /// set [`Registry::on`](crate::registry::Registry::on) accepts (D-80).
    ///
    /// The spec's closed set is `register`, `unregister`, and a **conditional**
    /// `file_changed`. `file_changed` exists only for implementations whose
    /// `watch()` is notify-only; apcore-rust's `watch()` re-runs discovery and
    /// already emits `unregister`/`register` for the change, so per requirement
    /// 3 it MUST NOT additionally emit `file_changed` — and, by requirement 2
    /// read the other way, must not advertise a name it never fires.
    pub const ALL: [&str; 2] = [REGISTER, UNREGISTER];
}

/// Container for the standard registry event names.
///
/// Carries the same names `apcore-python` (dict) and `apcore-typescript`
/// (frozen object) group under `REGISTRY_EVENTS`, spelled the way Rust
/// reaches associated constants: `RegistryEvents::REGISTER` /
/// `RegistryEvents::UNREGISTER`, through the type rather than through a value.
pub struct RegistryEvents;

impl RegistryEvents {
    pub const REGISTER: &'static str = registry_events::REGISTER;
    pub const UNREGISTER: &'static str = registry_events::UNREGISTER;
    /// The closed set of names `Registry::on` accepts (D-80).
    pub const ALL: [&'static str; 2] = registry_events::ALL;
}

/// Singleton value of [`RegistryEvents`], kept so the name `REGISTRY_EVENTS`
/// resolves for readers coming from the Python and TypeScript SDKs. The event
/// names themselves are read off the type — `RegistryEvents::REGISTER` — not
/// off this value; `REGISTRY_EVENTS.REGISTER` is not valid Rust.
pub const REGISTRY_EVENTS: RegistryEvents = RegistryEvents;

/// Canonical regex source for the module ID pattern (`PROTOCOL_SPEC` §2.7).
///
/// Raw string form, matching `apcore-python` / `apcore-typescript`
/// `MODULE_ID_PATTERN`. Consumers needing a compiled pattern should call
/// [`module_id_pattern`] instead.
pub const MODULE_ID_PATTERN: &str = r"^[a-z][a-z0-9_]*(\.[a-z][a-z0-9_]*)*$";

/// Canonical EBNF pattern for module IDs per `PROTOCOL_SPEC` §2.7.
///
/// Equivalent regex of: `canonical_id = segment ("." segment)*` where
/// `segment = [a-z][a-z0-9_]*`. Aligned with `apcore-python` and
/// `apcore-typescript` `MODULE_ID_PATTERN`.
pub fn module_id_pattern() -> &'static Regex {
    static PATTERN: OnceLock<Regex> = OnceLock::new();
    PATTERN.get_or_init(|| Regex::new(MODULE_ID_PATTERN).unwrap())
}

/// Validate a module ID against `PROTOCOL_SPEC` §2.7 in canonical order:
/// 1. non-empty
/// 2. matches EBNF pattern
/// 3. length ≤ `MAX_MODULE_ID_LENGTH`
/// 4. (if `allow_reserved == false`) first segment is not a reserved word
///
/// Duplicate detection is the caller's responsibility (it requires registry
/// state). `register_internal` calls this with `allow_reserved=true` so sys
/// modules can use the `system.*` prefix; all other validations still apply.
///
/// Aligned with `apcore-python._validate_module_id` and
/// `apcore-typescript._validateModuleId`.
fn validate_module_id(name: &str, allow_reserved: bool) -> Result<(), ModuleError> {
    // 1. empty check
    if name.is_empty() {
        return Err(ModuleError::new(
            crate::errors::ErrorCode::InvalidModuleId,
            "module_id must be a non-empty string".to_string(),
        ));
    }

    // 2. EBNF pattern check
    if !module_id_pattern().is_match(name) {
        return Err(ModuleError::new(
            crate::errors::ErrorCode::InvalidModuleId,
            format!(
                "Invalid module ID: '{name}'. Must match pattern: ^[a-z][a-z0-9_]*(\\.[a-z][a-z0-9_]*)*$ (lowercase, digits, underscores, dots only; no hyphens)"
            ),
        ));
    }

    // 3. length check
    if name.len() > MAX_MODULE_ID_LENGTH {
        return Err(ModuleError::new(
            crate::errors::ErrorCode::InvalidModuleId,
            format!(
                "Module ID exceeds maximum length of {}: {}",
                MAX_MODULE_ID_LENGTH,
                name.len()
            ),
        ));
    }

    // 4. reserved word first-segment check (skipped for register_internal)
    if !allow_reserved {
        // INVARIANT: pattern check (step 2) guarantees at least one segment.
        let first_segment = name.split('.').next().unwrap();
        if RESERVED_WORDS.contains(&first_segment) {
            return Err(ModuleError::new(
                crate::errors::ErrorCode::InvalidModuleId,
                format!("Module ID contains reserved word: '{first_segment}'"),
            ));
        }
    }

    Ok(())
}

/// Internal shared state for `Registry`, protected by a single `RwLock`.
///
/// All mutating methods acquire `core.write()` for the duration of the
/// mutation and release before invoking any user callbacks.
struct RegistryCore {
    modules: HashMap<String, Arc<dyn Module>>,
    descriptors: HashMap<String, ModuleDescriptor>,
    output_generations: HashMap<String, Arc<()>>,
    descriptor_overrides: HashMap<(String, String), DescriptorOverrides>,
    /// Reference counts for safe hot-reload — prevents unloading while in use.
    ref_counts: HashMap<String, Arc<ModuleReferences>>,
    // The explicit acquire/release API identifies leases by name only. Retain
    // their original generations so release never decrements a replacement
    // executor lease after synchronous or forced removal.
    manual_leases: HashMap<String, VecDeque<Arc<ModuleReferences>>>,
    pending_removals: HashMap<String, Vec<Arc<ModuleReferences>>>,
    closed: bool,
    /// Modules marked for unload (draining active requests before removal).
    draining: HashSet<String>,
    reload_owners: HashMap<String, String>,
    /// Case-insensitive lookup: lowercase name -> canonical name.
    lowercase_map: HashMap<String, String>,
    /// Cached JSON schemas for registered modules.
    schema_cache: HashMap<String, serde_json::Value>,
    /// Every version of a module registered more than once through
    /// [`Registry::register_versioned`]. `modules` / `descriptors` hold the
    /// highest of them, which is what `get` returns (it takes no version hint,
    /// D-126).
    versions: HashMap<String, Vec<VersionEntry>>,
    /// `DiscoveredModule::source` of every module registered by discovery, so
    /// the file watcher can tell which module a changed or removed file is.
    sources: HashMap<String, String>,
}

/// Tracks one registration, so an old call cannot release a later registration.
#[derive(Default)]
struct ModuleReferences {
    state: ParkingLotMutex<ReferenceState>,
    drained: tokio::sync::Notify,
    completed: tokio::sync::Notify,
    async_runtime: Option<tokio::runtime::Handle>,
}

#[derive(Default)]
struct ReferenceState {
    count: usize,
    execution_tokens: HashMap<u64, CancelToken>,
    removal: Option<PendingRemoval>,
    completed: bool,
}

struct PendingRemoval {
    core: Weak<RwLock<RegistryCore>>,
    name: String,
    registration: RemovedRegistration,
    callbacks: Vec<Arc<ModuleCallbackFn>>,
    observers: ObserverRegistry,
    event: ObservationEvent,
}

impl ModuleReferences {
    fn release(self: &Arc<Self>, execution: Option<u64>) {
        {
            let mut state = self.state.lock();
            state.count = state.count.saturating_sub(1);
            if let Some(id) = execution {
                state.execution_tokens.remove(&id);
            }
        }
        self.finish_removal(false);
    }

    fn cancel_executions(&self) {
        let tokens: Vec<_> = self
            .state
            .lock()
            .execution_tokens
            .values()
            .cloned()
            .collect();
        for token in tokens {
            token.cancel_for_retirement();
        }
    }

    fn finish_removal(self: &Arc<Self>, force: bool) {
        let removal = {
            let mut state = self.state.lock();
            if state.count == 0 {
                self.drained.notify_waiters();
            } else if !force {
                return;
            }
            state.removal.take()
        };
        if let Some(removal) = removal {
            if let Some(runtime) = self.async_runtime.as_ref() {
                let references = Arc::clone(self);
                runtime.spawn(async move {
                    let scope = async_lifecycle::HookScope {
                        registry: removal.core.as_ptr() as usize,
                        operation: None,
                    };
                    if let Err(error) = scope.unload_registration(&removal.registration).await {
                        tracing::error!(module_id = removal.name, code = %error.wire_code(), "Module unload failed");
                    }
                    removal.finish(&references);
                });
                return;
            }
            REGISTRY_CALLBACK.sync_scope(removal.core.as_ptr() as usize, || {
                removal.registration.unload(&removal.name);
            });
            removal.finish(self);
        }
    }

    fn complete_removal(&self, core: &RwLock<RegistryCore>, name: &str) {
        self.state.lock().completed = true;
        self.completed.notify_waiters();
        let mut core = core.write();
        if let Some(removals) = core.pending_removals.get_mut(name) {
            removals.retain(|pending| !std::ptr::eq(pending.as_ref(), self));
            if removals.is_empty() {
                core.pending_removals.remove(name);
            }
        }
    }

    async fn wait_for_removal(self: &Arc<Self>, deadline: Option<tokio::time::Instant>) {
        let completed = self.completed.notified();
        tokio::pin!(completed);
        completed.as_mut().enable();
        if self.state.lock().completed {
            return;
        }
        if let Some(deadline) = deadline {
            if tokio::time::timeout_at(deadline, &mut completed)
                .await
                .is_ok()
            {
                return;
            }
            let references = Arc::clone(self);
            let _ =
                crate::internal_runtime::spawn_blocking(move || references.finish_removal(true))
                    .await;
            // An already-running cleanup hook must settle under its owner.
            if self.state.lock().completed {
                return;
            }
        }
        completed.await;
    }

    async fn wait_for_drain(&self, deadline: Option<tokio::time::Instant>) -> bool {
        loop {
            let drained = self.drained.notified();
            tokio::pin!(drained);
            drained.as_mut().enable();
            if self.state.lock().count == 0 {
                return true;
            }
            if let Some(deadline) = deadline {
                if tokio::time::Instant::now() >= deadline {
                    return self.state.lock().count == 0;
                }
                if tokio::time::timeout_at(deadline, drained).await.is_err() {
                    return self.state.lock().count == 0;
                }
            } else {
                drained.await;
            }
        }
    }
}

impl PendingRemoval {
    fn finish(self, references: &ModuleReferences) {
        REGISTRY_CALLBACK.sync_scope(self.core.as_ptr() as usize, || {
            run_module_callbacks(
                "unregister",
                &self.name,
                self.registration.primary.as_ref(),
                self.callbacks,
            );
            self.observers.notify(&self.event);
        });
        if let Some(core) = self.core.upgrade() {
            references.complete_removal(&core, &self.name);
        }
    }
}

/// Tracks registrations admitted before the registry closed, through their
/// publication or cleanup. Reserve while holding the registry core lock.
#[derive(Default)]
struct LoadingRegistrations {
    ids: ParkingLotMutex<HashSet<String>>,
    emptied: tokio::sync::Notify,
}

impl LoadingRegistrations {
    fn reserve<'a>(&'a self, name: &'a str) -> Option<LoadingRegistration<'a>> {
        if !self.ids.lock().insert(name.to_string()) {
            return None;
        }
        Some(LoadingRegistration {
            loading: self,
            name,
        })
    }

    async fn wait_until_empty(&self) {
        loop {
            let emptied = self.emptied.notified();
            tokio::pin!(emptied);
            emptied.as_mut().enable();
            if self.ids.lock().is_empty() {
                return;
            }
            emptied.await;
        }
    }
}

struct LoadingRegistration<'a> {
    loading: &'a LoadingRegistrations,
    name: &'a str,
}

impl Drop for LoadingRegistration<'_> {
    fn drop(&mut self) {
        let mut ids = self.loading.ids.lock();
        ids.remove(self.name);
        if ids.is_empty() {
            self.loading.emptied.notify_waiters();
        }
    }
}

/// Removes the draining marker if the unregister future is cancelled.
struct DrainGuard<'a> {
    core: &'a Arc<RwLock<RegistryCore>>,
    name: &'a str,
    references: Arc<ModuleReferences>,
}

impl DrainGuard<'_> {
    fn refers_to_current_registration(&self, core: &RegistryCore) -> bool {
        core.ref_counts
            .get(self.name)
            .is_some_and(|current| Arc::ptr_eq(current, &self.references))
    }

    fn detach(
        &self,
        slots: &ParkingLotMutex<SlotReloadState>,
    ) -> Option<(RemovedRegistration, RemovalCompletion)> {
        let mut core = self.core.write();
        if !self.refers_to_current_registration(&core) {
            return None;
        }
        let removed = core.remove_module(self.name)?;
        slots.lock().detach_registration(self.name);
        core.pending_removals
            .entry(self.name.to_owned())
            .or_default()
            .push(Arc::clone(&self.references));
        let completion = RemovalCompletion {
            core: Arc::clone(self.core),
            name: self.name.to_owned(),
            references: Arc::clone(&self.references),
            armed: true,
        };
        Some((removed, completion))
    }

    fn modules(&self) -> Vec<Arc<dyn Module>> {
        let core = self.core.read();
        let Some(primary) = core.modules.get(self.name) else {
            return Vec::new();
        };
        let mut modules = vec![Arc::clone(primary)];
        if let Some(versions) = core.versions.get(self.name) {
            modules.extend(
                versions
                    .iter()
                    .filter(|entry| !Arc::ptr_eq(&entry.module, primary))
                    .map(|entry| Arc::clone(&entry.module)),
            );
        }
        modules
    }
}

impl Drop for DrainGuard<'_> {
    fn drop(&mut self) {
        let mut core = self.core.write();
        if self.refers_to_current_registration(&core) {
            core.draining.remove(self.name);
            self.references.drained.notify_waiters();
        }
    }
}

// Keep a detached registration visible to host shutdown until its synchronous
// suspension, unload hooks and callbacks have completed.
struct RemovalCompletion {
    core: Arc<RwLock<RegistryCore>>,
    name: String,
    references: Arc<ModuleReferences>,
    armed: bool,
}

impl RemovalCompletion {
    fn disarm(mut self) {
        self.armed = false;
    }
}

impl Drop for RemovalCompletion {
    fn drop(&mut self) {
        if self.armed {
            self.references.complete_removal(&self.core, &self.name);
        }
    }
}

#[derive(Clone, Default)]
struct DescriptorOverrides {
    annotations: Option<ModuleAnnotations>,
    metadata: HashMap<String, serde_json::Value>,
    display: Option<serde_json::Value>,
}

impl DescriptorOverrides {
    fn declared(descriptor: &ModuleDescriptor) -> Self {
        Self {
            annotations: descriptor.annotations.clone(),
            metadata: descriptor.metadata.clone(),
            display: descriptor.display.clone(),
        }
    }

    fn apply(self, descriptor: &mut ModuleDescriptor) {
        if let Some(annotations) = self.annotations {
            descriptor.annotations = Some(annotations);
        }
        if let Some(display) = self.display {
            descriptor.display = Some(display);
        }
        if self.metadata.contains_key("dependencies") {
            descriptor.dependencies = dependencies_from_metadata(&self.metadata);
        }
        descriptor.metadata.extend(self.metadata);
    }
}

struct RegistrationOptions<'a> {
    descriptor_overrides: DescriptorOverrides,
    allow_reserved: bool,
    run_validator: bool,
    context: Option<&'a crate::Context<serde_json::Value>>,
    resume: Option<serde_json::Value>,
}

pub(crate) struct RemovedRegistration {
    pub(crate) primary: Arc<dyn Module>,
    older_versions: Vec<VersionEntry>,
}

impl RemovedRegistration {
    fn unload(&self, name: &str) -> bool {
        let mut succeeded = true;
        for module in std::iter::once(&self.primary)
            .chain(self.older_versions.iter().map(|entry| &entry.module))
        {
            succeeded = run_on_unload(name, module.as_ref()) && succeeded;
        }
        succeeded
    }
}

fn resume_reloaded_module(name: &str, module: &dyn Module, state: serde_json::Value) {
    if std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| module.on_resume(state))).is_err() {
        tracing::warn!(
            module_id = name,
            "Module on_resume panicked; reload still applied"
        );
    }
}

/// One registered version of a multi-version module.
struct VersionEntry {
    version: String,
    module: Arc<dyn Module>,
    descriptor: ModuleDescriptor,
}

impl RegistryCore {
    fn new() -> Self {
        Self {
            modules: HashMap::new(),
            descriptors: HashMap::new(),
            output_generations: HashMap::new(),
            descriptor_overrides: HashMap::new(),
            ref_counts: HashMap::new(),
            manual_leases: HashMap::new(),
            pending_removals: HashMap::new(),
            closed: false,
            draining: HashSet::new(),
            reload_owners: HashMap::new(),
            lowercase_map: HashMap::new(),
            schema_cache: HashMap::new(),
            versions: HashMap::new(),
            sources: HashMap::new(),
        }
    }

    fn check_reload_owner(
        &self,
        name: &str,
        requested_owner: Option<&str>,
    ) -> Result<(), ModuleError> {
        match (self.reload_owners.get(name), requested_owner) {
            (Some(owner), Some(requested)) if owner == requested => Ok(()),
            (None, None) => Ok(()),
            (Some(_), None) => Err(ModuleError::duplicate_module_id(name)),
            _ => Err(ModuleError::new(
                crate::errors::ErrorCode::ModuleReloadConflict,
                "The managed reload no longer owns this module ID",
            )),
        }
    }

    fn publish_active_module(
        &mut self,
        name: &str,
        module: Arc<dyn Module>,
        descriptor: ModuleDescriptor,
    ) {
        self.modules.insert(name.to_owned(), module);
        self.descriptors.insert(name.to_owned(), descriptor);
        self.output_generations
            .insert(name.to_owned(), Arc::new(()));
    }

    fn remove_module(&mut self, name: &str) -> Option<RemovedRegistration> {
        let primary = self.modules.remove(name)?;
        self.output_generations.remove(name);
        self.descriptor_overrides.retain(|(id, _), _| id != name);
        // INVARIANT: publication installs the module and its descriptor under the same lock.
        self.descriptors
            .remove(name)
            .expect("registered module has descriptor");
        self.lowercase_map.remove(&name.to_lowercase());
        self.schema_cache.remove(name);
        let mut older_versions = self.versions.remove(name).unwrap_or_default();
        older_versions.retain(|entry| !Arc::ptr_eq(&entry.module, &primary));
        self.sources.remove(name);
        self.draining.remove(name);
        if let Some(references) = self.ref_counts.remove(name) {
            references.drained.notify_waiters();
        }
        Some(RemovedRegistration {
            primary,
            older_versions,
        })
    }
}

/// Published output schema bound to one active module registration.
///
/// A detached declaration lets a host verify that a projection still belongs
/// to the registration it observed before execution. Core still decides call
/// access and validates outputs in the execution pipeline.
pub struct OutputDeclaration {
    registry: Weak<RwLock<RegistryCore>>,
    name: String,
    generation: Arc<()>,
    schema: serde_json::Value,
    streaming: bool,
}

impl OutputDeclaration {
    /// The registered output schema.
    #[must_use]
    pub fn schema(&self) -> &serde_json::Value {
        &self.schema
    }

    /// Whether the registration declares native streaming.
    #[must_use]
    pub fn is_streaming(&self) -> bool {
        self.streaming
            || self.registry.upgrade().is_some_and(|registry| {
                let module = self.current_module(&registry);
                module.is_some_and(|module| {
                    module.as_streaming().is_some() || module.annotations().streaming
                })
            })
    }

    /// Whether the declaration still belongs to the active, available module.
    #[must_use]
    pub fn is_current(&self) -> bool {
        let Some(registry) = self.registry.upgrade() else {
            return false;
        };
        self.current_module(&registry).is_some_and(|module| {
            // The executor validates Module::output_schema, including when an
            // explicitly registered descriptor supplies different metadata.
            // Host methods run outside the lock and may change the registry.
            module.output_schema() == self.schema && self.matches(&registry.read())
        })
    }

    fn current_module(&self, registry: &RwLock<RegistryCore>) -> Option<Arc<dyn Module>> {
        let core = registry.read();
        self.matches(&core)
            .then(|| Arc::clone(&core.modules[&self.name]))
    }

    fn matches(&self, core: &RegistryCore) -> bool {
        !core.closed
            && !core.draining.contains(&self.name)
            && core
                .descriptors
                .get(&self.name)
                .is_some_and(|descriptor| descriptor.enabled)
            && core
                .output_generations
                .get(&self.name)
                .is_some_and(|current| Arc::ptr_eq(current, &self.generation))
    }
}

/// Central registry of modules.
///
/// The `Registry` uses interior mutability via `parking_lot::RwLock` so that
/// a single `Arc<Registry>` may be cloned freely and shared across the
/// pipeline, sys modules, and user code. All methods take `&self`; callers
/// never need `Arc::get_mut` or an external `Mutex` wrapper.
///
/// Critical invariant: no Registry lock is ever held across an `.await`.
/// All methods are synchronous, callback invocations clone the callbacks
/// out of their lock before running them, and the drain-wait logic releases
/// the core lock before awaiting.
pub struct Registry {
    core: Arc<RwLock<RegistryCore>>,
    shutdown_operation: ParkingLotMutex<Option<RegistryShutdown>>,
    /// Event callbacks keyed by event name (e.g. "register", "unregister").
    ///
    /// Callbacks are stored as `(id, Arc)` so they can be cloned out of the lock
    /// before invocation — holding this lock while calling a callback would
    /// deadlock if the callback tried to register or unregister a module.
    callbacks: Arc<RwLock<CallbackMap>>,
    /// Monotonically increasing counter for callback handle IDs.
    callback_counter: AtomicU64,
    /// D-89: `(module_id, version)` pairs whose deprecation warning has already
    /// been emitted by THIS registry instance.
    deprecation_warned: ParkingLotMutex<HashSet<(String, String, String)>>,
    /// Optional validator for module validation.
    ///
    /// Stored as `Arc` (not `Box`) so the validator can be cloned out of the
    /// read lock before invocation. Holding a `parking_lot::RwLock` read
    /// guard across user-supplied `validate()` would deadlock if the
    /// validator re-entered `set_validator` (parking_lot's guards are not
    /// reentrant).
    validator: RwLock<Option<Arc<dyn ModuleValidator>>>,
    /// Tracks unpublished registrations and excludes concurrent registrations
    /// of the same ID, including while rejected loads are being cleaned up.
    in_flight: LoadingRegistrations,
    /// Issue #65: callbacks invoked when any module's on_load fails.
    load_failed_callbacks: RwLock<Vec<Arc<LoadFailedCallbackFn>>>,
    /// Namespace identifier used for 9-field approval bindings.
    #[allow(clippy::struct_field_names)]
    registry_namespace: String,
    /// 0.35 slot-qualified generation / reload / enable-disable state.
    slot_state: Arc<ParkingLotMutex<SlotReloadState>>,
    owned_reloads_drained: tokio::sync::Notify,
    /// Dependency-free Core observation callbacks (0.35 Core Decoupling).
    core_observers: crate::observer::ObserverRegistry,
}

/// Slot-qualified immutable registration handle (0.35 Core Contracts §2.3).
#[derive(Debug, Clone, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
pub struct GenerationHandle {
    pub module_id: String,
    pub version_slot: String,
    pub generation: u64,
}

/// Exclusive reload ownership token for a single `(module_id, version_slot)`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SlotReloadReservation {
    pub handle: GenerationHandle,
    pub reservation_id: String,
}

/// Keeps Registry shutdown pending until the reload owner and its cleanup tasks finish.
#[derive(Clone)]
#[must_use = "keep the owned reload alive through cleanup and retirement"]
pub struct OwnedReload(Arc<OwnedReloadInner>);

struct OwnedReloadInner {
    registry: Arc<Registry>,
    reservation: SlotReloadReservation,
}

impl OwnedReload {
    #[must_use]
    pub fn reservation(&self) -> &SlotReloadReservation {
        &self.0.reservation
    }

    /// Run callbacks within this Registry's lifecycle scope so they cannot wait
    /// on a shutdown that depends on their completion.
    pub async fn scope<F: std::future::Future>(&self, work: F) -> F::Output {
        REGISTRY_CALLBACK
            .scope(Arc::as_ptr(&self.0.registry.core) as usize, work)
            .await
    }
}

impl Drop for OwnedReloadInner {
    fn drop(&mut self) {
        self.registry
            .release_reload_reservation(&self.reservation, false);
        let mut slots = self.registry.slot_state.lock();
        slots.owned_reloads -= 1;
        if slots.owned_reloads == 0 {
            self.registry.owned_reloads_drained.notify_waiters();
        }
    }
}

#[derive(Debug, Default)]
struct SlotReloadState {
    generations: HashMap<(String, String), u64>,
    disabled: HashSet<(String, String)>,
    reservations: HashMap<(String, String), SlotReloadReservation>,
    owned_reloads: usize,
    closed_admissions: HashSet<(String, String)>,
    leases: HashMap<GenerationHandle, usize>,
    next_lease_id: u64,
    tokens: HashMap<GenerationHandle, HashMap<u64, crate::cancel::CancelToken>>,
    commit_tokens: HashMap<GenerationHandle, HashMap<u64, crate::cancel::CancelToken>>,
    drain_notifiers: HashMap<GenerationHandle, Arc<tokio::sync::Notify>>,
}

impl SlotReloadState {
    // Called while the registration is detached under the core write lock.
    // Existing handle-qualified leases keep their own state until release.
    fn detach_registration(&mut self, module_id: &str) {
        for ((module, _), generation) in &mut self.generations {
            if module == module_id {
                *generation += 1;
            }
        }
        self.disabled.retain(|(module, _)| module != module_id);
        self.closed_admissions
            .retain(|(module, _)| module != module_id);
        self.reservations
            .retain(|(module, _), _| module != module_id);
    }
}

/// RAII guard for an in-flight Step 8 admission commit (NOT an execution lease).
/// Guarantees `active_leases(handle)` stays 0 during approval consumption while
/// allowing `cancel_generation` to cancel a stalled consumption.
pub(crate) struct AdmissionCommitGuard {
    handle: GenerationHandle,
    state: Arc<ParkingLotMutex<SlotReloadState>>,
    commit_id: u64,
    has_token: bool,
}

impl Drop for AdmissionCommitGuard {
    fn drop(&mut self) {
        if self.has_token {
            let mut st = self.state.lock();
            if let Some(tokens) = st.commit_tokens.get_mut(&self.handle) {
                tokens.remove(&self.commit_id);
                if tokens.is_empty() {
                    st.commit_tokens.remove(&self.handle);
                }
            }
        }
    }
}

/// RAII execution lease pinned to a specific [`GenerationHandle`].
pub struct GenerationLease {
    handle: GenerationHandle,
    state: Arc<ParkingLotMutex<SlotReloadState>>,
    lease_id: u64,
    has_token: bool,
    module_refs: Option<(Arc<ModuleReferences>, Option<u64>)>,
}

impl std::fmt::Debug for GenerationLease {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("GenerationLease")
            .field("handle", &self.handle)
            .field("lease_id", &self.lease_id)
            .finish_non_exhaustive()
    }
}

impl GenerationLease {
    #[must_use]
    pub fn handle(&self) -> &GenerationHandle {
        &self.handle
    }
}

impl Drop for GenerationLease {
    fn drop(&mut self) {
        {
            let mut st = self.state.lock();
            if self.has_token {
                if let Some(tokens) = st.tokens.get_mut(&self.handle) {
                    tokens.remove(&self.lease_id);
                    if tokens.is_empty() {
                        st.tokens.remove(&self.handle);
                    }
                }
            }
            let next = st
                .leases
                .get(&self.handle)
                .copied()
                .unwrap_or(0)
                .saturating_sub(1);
            if next == 0 {
                st.leases.remove(&self.handle);
                if let Some(notify) = st.drain_notifiers.remove(&self.handle) {
                    notify.notify_waiters();
                }
            } else {
                st.leases.insert(self.handle.clone(), next);
            }
        }
        if let Some((refs, exec_id)) = self.module_refs.take() {
            refs.release(exec_id);
        }
    }
}

impl std::fmt::Debug for Registry {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let core = self.core.read();
        // Use try_lock for in_flight so Debug never deadlocks when called while
        // in_flight is already held by a concurrent register() call.
        let in_flight_snapshot: Vec<String> = self
            .in_flight
            .ids
            .try_lock()
            .map(|g| g.iter().cloned().collect())
            .unwrap_or_default();
        f.debug_struct("Registry")
            .field("modules", &core.modules.keys().collect::<Vec<_>>())
            .field("descriptors", &core.descriptors)
            .field("ref_count_ids", &core.ref_counts.keys().collect::<Vec<_>>())
            .field("draining", &core.draining)
            .field("in_flight", &in_flight_snapshot)
            .field(
                "callbacks_keys",
                &self.callbacks.read().keys().cloned().collect::<Vec<_>>(),
            )
            .field("lowercase_map", &core.lowercase_map)
            .field(
                "schema_cache_keys",
                &core.schema_cache.keys().collect::<Vec<_>>(),
            )
            .field(
                "validator",
                &self.validator.read().as_ref().map(|_| "<Validator>"),
            )
            .finish_non_exhaustive()
    }
}

impl Registry {
    /// Create a new empty registry.
    #[must_use]
    pub fn new() -> Self {
        Self {
            core: Arc::new(RwLock::new(RegistryCore::new())),
            shutdown_operation: ParkingLotMutex::new(None),
            callbacks: Arc::new(RwLock::new(HashMap::new())),
            callback_counter: AtomicU64::new(1),
            deprecation_warned: ParkingLotMutex::new(HashSet::new()),
            validator: RwLock::new(None),
            in_flight: LoadingRegistrations::default(),
            load_failed_callbacks: RwLock::new(Vec::new()),
            registry_namespace: format!("reg-{}", &uuid::Uuid::new_v4().simple().to_string()[..12]),
            slot_state: Arc::new(ParkingLotMutex::new(SlotReloadState::default())),
            owned_reloads_drained: tokio::sync::Notify::new(),
            core_observers: crate::observer::ObserverRegistry::new(),
        }
    }

    /// Return this registry's namespace identifier used in 9-field approval bindings.
    #[must_use]
    pub fn registry_namespace(&self) -> &str {
        &self.registry_namespace
    }

    /// Override the registry namespace identifier.
    #[must_use]
    pub fn with_namespace(mut self, namespace: impl Into<String>) -> Self {
        self.registry_namespace = namespace.into();
        self
    }

    fn closed_error() -> ModuleError {
        ModuleError::new(
            crate::errors::ErrorCode::GeneralInvalidInput,
            "Registry is shut down",
        )
    }

    /// Register a callback invoked when any module's on_load fails.
    ///
    /// The callback receives the module_id and the error from on_load.
    pub fn on_load_failed(&self, callback: Arc<LoadFailedCallbackFn>) {
        self.load_failed_callbacks.write().push(callback);
    }

    /// Report an on-load failure, also logging it when there are no observers.
    fn emit_module_load_failed(&self, module_id: &str, error: &ModuleError) {
        let error_type = format!("{:?}", error.code);
        if self.core_observers.count() == 0 {
            tracing::error!(
                %module_id,
                %error_type,
                error_message = %error.message,
                "apcore.registry.module_load_failed"
            );
        }
        self.core_observers.notify(
            &ObservationEvent::new(
                "registry.module_load_failed",
                Some(module_id.to_string()),
                serde_json::json!({
                    "module_id": module_id,
                    "callback_name": "on_load",
                    "error_type": error_type,
                    "error_message": error.message,
                    "timestamp": chrono::Utc::now().to_rfc3339(),
                }),
            )
            .with_severity("error"),
        );
    }

    /// Snapshot the callbacks for a given event name so they can be invoked
    /// without holding the callbacks lock.
    fn snapshot_callbacks(&self, event: &str) -> Vec<Arc<ModuleCallbackFn>> {
        Self::snapshot_callbacks_from(&self.callbacks, event)
    }

    fn snapshot_callbacks_from(
        callbacks: &RwLock<CallbackMap>,
        event: &str,
    ) -> Vec<Arc<ModuleCallbackFn>> {
        callbacks
            .read()
            .get(event)
            .map(|v| v.iter().map(|(_, cb)| cb.clone()).collect())
            .unwrap_or_default()
    }

    fn notify_registration(
        &self,
        name: &str,
        module: &dyn Module,
        context: Option<&crate::Context<serde_json::Value>>,
    ) {
        self.core_observers
            .notify(&Self::registration_observation("register", name, context));
        run_module_callbacks(
            "register",
            name,
            module,
            self.snapshot_callbacks("register"),
        );
    }

    /// Register a module with an explicit `ModuleDescriptor`.
    ///
    /// This is the **extended** registration form. Use it when you need to
    /// supply a pre-built descriptor (e.g. loaded from a config file or
    /// discovered from an external source). For the **spec-compliant** form
    /// (`register(module_id, module)` — two arguments, descriptor
    /// auto-generated from the module's schema methods), use
    /// [`register_module`](Self::register_module) instead.
    ///
    /// Validation order (`PROTOCOL_SPEC` §2.7, aligned with apcore-python /
    /// apcore-typescript): empty → pattern → length → reserved (per-segment)
    /// → duplicate.
    pub fn register(
        &self,
        name: &str,
        module: Box<dyn Module>,
        descriptor: ModuleDescriptor,
    ) -> Result<(), ModuleError> {
        self.register_with_context(name, module, descriptor, None)
    }

    /// Register a module with caller context for ephemeral audit events.
    pub fn register_with_context(
        &self,
        name: &str,
        module: Box<dyn Module>,
        descriptor: ModuleDescriptor,
        context: Option<&crate::Context<serde_json::Value>>,
    ) -> Result<(), ModuleError> {
        let overrides = DescriptorOverrides::declared(&descriptor);
        self.register_core_with_context(
            name,
            module.into(),
            descriptor,
            RegistrationOptions {
                descriptor_overrides: overrides,
                allow_reserved: false,
                run_validator: true,
                context,
                resume: None,
            },
        )
    }

    /// Register a module — **spec-compliant two-argument form**.
    ///
    /// Equivalent to `register(module_id, module)` in the Python and
    /// TypeScript SDKs. The `ModuleDescriptor` is auto-generated from the
    /// module's `input_schema()` / `output_schema()` / annotations.
    ///
    /// Aligned with `apcore-python.Registry.register(module_id, module)` and
    /// `apcore-typescript.Registry.register(moduleId, module)`.
    ///
    /// When you need a custom descriptor, use
    /// [`register`](Self::register) (the three-argument extended form).
    pub fn register_module(&self, name: &str, module: Box<dyn Module>) -> Result<(), ModuleError> {
        self.register_module_with_context(name, module, None)
    }

    /// Register a module with inferred descriptor and contextual audit metadata.
    pub fn register_module_with_context(
        &self,
        name: &str,
        module: Box<dyn Module>,
        context: Option<&crate::Context<serde_json::Value>>,
    ) -> Result<(), ModuleError> {
        let descriptor = Self::descriptor_from_module(name, module.as_ref());
        self.register_core_with_context(
            name,
            module.into(),
            descriptor,
            RegistrationOptions {
                descriptor_overrides: DescriptorOverrides::default(),
                allow_reserved: false,
                run_validator: true,
                context,
                resume: None,
            },
        )
    }

    fn descriptor_from_module(name: &str, module: &dyn Module) -> ModuleDescriptor {
        // Read the module's declarations ONCE: `metadata` also feeds
        // `dependencies` below, and `register_core` derives `sunset_date` from
        // `metadata["x-deprecation"]`.
        let metadata = module.metadata();
        ModuleDescriptor {
            module_id: name.to_string(),
            name: None,
            description: module.description().to_string(),
            // Sourced from the module rather than hardcoded to `None`: a
            // declaration the module carries (a `*.binding.yaml`
            // `documentation:` block reaches `FunctionModule.documentation`)
            // was otherwise discarded here. Matches apcore-python
            // (`registry/metadata.py`) and apcore-typescript
            // (`registry/metadata-pure.ts`).
            documentation: module.documentation().map(ToString::to_string),
            input_schema: module.input_schema(),
            output_schema: module.output_schema(),
            // Sourced from the module for the same reason as `documentation`
            // and `metadata`: D-97 gave `annotations` / `tags` /
            // `documentation` / `metadata` trait accessors and left `version`
            // and `examples` as `FunctionModule` fields no accessor reached, so
            // a `*.binding.yaml` `version:` was **validated** against
            // `validation.binding.version_require_semver` and then discarded —
            // the module registered as 1.0.0 and no version hint could find it.
            version: module
                .version()
                .filter(|v| !v.is_empty())
                .unwrap_or(DEFAULT_MODULE_VERSION)
                .to_string(),
            // A-D-017: populate tags from module.tags() like register_versioned,
            // instead of dropping them. Matches Python/TS register().
            tags: module.tags(),
            // Derive annotations from the module's `annotations()` trait method
            // instead of discarding them with `default()`. Matches Python
            // (`merge_module_metadata` reads `module.annotations`) and TS
            // (`register` merges the module's annotations), so declarations like
            // `requires_approval` survive the two-argument register path.
            annotations: Some(module.annotations()),
            // The second half of the same gap as `version` above: stored on the
            // module, reachable through no accessor, replaced with an empty Vec
            // here. Both peers merge the module's examples into the descriptor.
            examples: module.examples(),
            // Sourced from the module for the same reason as `documentation`
            // above: the binding loader computes a `display:` block into
            // `FunctionModule.metadata["apcore.display"]`, and an empty map
            // here overwrote it.
            metadata: metadata.clone(),
            display: None,
            // Derived from `metadata["x-deprecation"].sunset_date` by
            // `register_core`, which reads `descriptor.metadata` — now that the
            // module's metadata reaches the descriptor, that derivation has a
            // source on this path too.
            sunset_date: None,
            // Parsed from the module's own metadata, the same shape
            // `register_versioned` accepts (`{"dependencies": [{"module_id":
            // …}]}`). Empty when the module declares none.
            dependencies: dependencies_from_metadata(&metadata),
            enabled: true,
        }
    }

    /// Register a module with explicit version and metadata — the
    /// **canonical four-argument form** matching the spec layout
    /// `register(module_id, module, version?, metadata?)` declared in
    /// [`registry-system.md` §Contract.Registry.register]
    /// and implemented natively by apcore-python and apcore-typescript.
    ///
    /// This is the cross-language-symmetric path: pass `version=None,
    /// metadata=None` for default (latest, no metadata) and the result
    /// matches `register_module`. Pass a non-`None` version to opt into
    /// multi-version coexistence (the version is stored in the
    /// descriptor and surfaces through `get_definition().version`);
    /// pass non-`None` metadata to seed the descriptor's metadata map.
    ///
    /// A `dependencies` key inside `metadata` — the cross-language shape
    /// `[{"module_id": "…", "version": "…", "optional": false}]` that
    /// apcore-python and apcore-typescript accept here — is parsed into
    /// `descriptor.dependencies` and readable through
    /// [`get_definition`](Self::get_definition). That is the accessor
    /// `ReloadModule::topo_sort_modules` consults, so declaring an edge this
    /// way orders a `path_filter` reload.
    ///
    /// All other descriptor fields are auto-derived from the module —
    /// schemas from `input_schema()` / `output_schema()`, description
    /// from `description()`, tags from the new `tags()` trait method
    /// (D11-003), and annotations from `annotations()`.
    ///
    /// Sync alignment: D10-010.
    pub fn register_versioned(
        &self,
        name: &str,
        module: Box<dyn Module>,
        version: Option<&str>,
        metadata: Option<HashMap<String, serde_json::Value>>,
    ) -> Result<(), ModuleError> {
        let metadata = metadata.unwrap_or_default();
        let overrides = DescriptorOverrides {
            metadata: metadata.clone(),
            ..Default::default()
        };
        // `metadata["dependencies"]` was discarded here: the descriptor hard-coded
        // an empty list, so the same call that builds a working dependency graph
        // in apcore-python and apcore-typescript built an empty one in Rust and
        // `get_definition().dependencies` came back empty. Only the three-argument
        // descriptor form could declare an edge, and `ReloadModule::topo_sort_modules`
        // reads that accessor — so a `path_filter` reload of modules registered this
        // way sorted an empty graph and degenerated to alphabetical order.
        // The `metadata` ARGUMENT first, then the module's own declaration.
        // Parsing only the argument left a module that declares dependencies on
        // ITSELF — which is how apcore-python (`getattr(module,
        // "dependencies", [])`) and apcore-typescript read them — registered
        // with an empty graph, and `ReloadModule::topo_sort_modules` reads that
        // accessor, so a `path_filter` reload of such modules degenerated to
        // alphabetical order.
        let mut dependencies = dependencies_from_metadata(&metadata);
        if dependencies.is_empty() {
            dependencies = module.dependencies();
        }
        let descriptor = ModuleDescriptor {
            module_id: name.to_string(),
            name: None,
            description: module.description().to_string(),
            // The canonical four-argument form dropped the module's own
            // `documentation` / `version` / `examples` exactly as
            // `register_module` did before D-97 — and this is the path
            // registry-system.md names as the cross-language-symmetric one, so
            // the peers' `register(id, module, version?, metadata?)` carried
            // all three while this carried none.
            documentation: module.documentation().map(ToString::to_string),
            input_schema: module.input_schema(),
            output_schema: module.output_schema(),
            // Explicit argument > module declaration > default, matching
            // apcore-python's `meta.get("version") or code_version or "1.0.0"`
            // and apcore-typescript's `mergeModuleMetadata`.
            version: version
                .filter(|v| !v.is_empty())
                .or_else(|| module.version().filter(|v| !v.is_empty()))
                .unwrap_or(DEFAULT_MODULE_VERSION)
                .to_string(),
            tags: module.tags(),
            // Derive annotations from the module's `annotations()` trait method
            // (matches Python/TS register), so `requires_approval` and other
            // declarations are not silently dropped.
            annotations: Some(module.annotations()),
            examples: module.examples(),
            metadata,
            display: None,
            // Derived from `metadata["x-deprecation"].sunset_date` by
            // `register_core`, which also logs the deprecation warning.
            sunset_date: None,
            dependencies,
            enabled: true,
        };
        // Multi-version coexistence (§5.4), as apcore-python registers it: an
        // explicit version of an ID that is already registered is another
        // version, not a duplicate.
        if version.is_some_and(|v| !v.is_empty()) && self.has(name) {
            return self.add_version(name, &module.into(), descriptor, overrides, None);
        }
        self.register_core_with_context(
            name,
            module.into(),
            descriptor,
            RegistrationOptions {
                descriptor_overrides: overrides,
                allow_reserved: false,
                run_validator: true,
                context: None,
                resume: None,
            },
        )
    }

    /// Add another version of a registered module. The highest version is the
    /// one [`get`](Self::get) and [`get_definition`](Self::get_definition)
    /// return; registering the same version twice is a duplicate.
    fn add_version(
        &self,
        name: &str,
        module: &Arc<dyn Module>,
        descriptor: ModuleDescriptor,
        descriptor_overrides: DescriptorOverrides,
        reload_owner: Option<&str>,
    ) -> Result<(), ModuleError> {
        if module.as_async_lifecycle().is_some() {
            return Err(async_lifecycle::requires_async_registration(name));
        }
        let mut descriptor = descriptor;
        self.check_registration(name, module, &mut descriptor, false, true)?;
        let version = descriptor.version.clone();
        let duplicate = || {
            ModuleError::new(
                crate::errors::ErrorCode::DuplicateModuleId,
                format!("Module '{name}' version '{version}' is already registered"),
            )
        };
        let (references, reservation) = {
            let mut core = self.core.write();
            if core.closed {
                return Err(Self::closed_error());
            }
            core.check_reload_owner(name, reload_owner)?;
            let current = core
                .descriptors
                .get(name)
                .ok_or_else(|| ModuleError::module_not_found(name))?;
            if core.draining.contains(name)
                || current.version == version
                || core
                    .versions
                    .get(name)
                    .is_some_and(|entries| entries.iter().any(|entry| entry.version == version))
            {
                return Err(duplicate());
            }
            let reservation = self.in_flight.reserve(name).ok_or_else(duplicate)?;
            let references = Arc::clone(core.ref_counts.entry(name.to_string()).or_default());
            (references, reservation)
        };

        if let Err(e) = self.with_callback_scope(|| module.on_load()) {
            drop(reservation);
            self.emit_module_load_failed(name, &e);
            return Err(e);
        }

        {
            let mut core = self.core.write();
            let same_generation = core
                .ref_counts
                .get(name)
                .is_some_and(|current| Arc::ptr_eq(current, &references));
            if core.closed || !same_generation || core.draining.contains(name) {
                let error = if core.closed {
                    Self::closed_error()
                } else {
                    ModuleError::module_not_found(name)
                };
                drop(core);
                self.with_callback_scope(|| run_on_unload(name, module.as_ref()));
                drop(reservation);
                return Err(error);
            }
            let current = Arc::clone(&core.modules[name]);
            let current_descriptor = core.descriptors[name].clone();
            let entries = core.versions.entry(name.to_string()).or_insert_with(|| {
                vec![VersionEntry {
                    version: current_descriptor.version.clone(),
                    module: current,
                    descriptor: current_descriptor,
                }]
            });
            let published_version = version.clone();
            entries.push(VersionEntry {
                version,
                module: Arc::clone(module),
                descriptor,
            });
            let latest = entries
                .iter()
                .max_by_key(|e| crate::registry::version::parse_semver(&e.version))
                .map(|e| (Arc::clone(&e.module), e.descriptor.clone()));
            if let Some((latest_module, latest_descriptor)) = latest {
                core.schema_cache.insert(
                    name.to_string(),
                    serde_json::json!({
                        "input": latest_descriptor.input_schema,
                        "output": latest_descriptor.output_schema,
                    }),
                );
                core.publish_active_module(name, latest_module, latest_descriptor);
            }
            core.descriptor_overrides.insert(
                (name.to_owned(), published_version.clone()),
                descriptor_overrides,
            );
            self.bump_slot_generation(name, &published_version);
        }

        drop(reservation);
        self.notify_registration(name, module.as_ref(), None);
        Ok(())
    }

    /// Stop admitting calls to the module and remove its registration.
    ///
    /// Idle registrations are unloaded synchronously. If calls still hold
    /// execution leases, the last lease runs cleanup for the old registration.
    /// Use [`Self::safe_unregister`] for an awaitable, timed drain.
    ///
    /// Returns true when this call removed the registration and false if the
    /// ID was absent or an existing drain already owns it.
    pub fn unregister(&self, name: &str) -> Result<bool, ModuleError> {
        self.unregister_with_context(name, None)
    }

    /// Unregister with caller context for ephemeral audit events.
    pub fn unregister_with_context(
        &self,
        name: &str,
        context: Option<&crate::Context<serde_json::Value>>,
    ) -> Result<bool, ModuleError> {
        let callbacks = self.snapshot_callbacks("unregister");
        let event = Self::registration_observation("unregister", name, context);
        let references = {
            let mut core = self.core.write();
            // A coordinated drain owns the registration until its cleanup
            // begins. Another removal must not steal it before its snapshot.
            if core.closed
                || core.draining.contains(name)
                || core.reload_owners.contains_key(name)
                || self
                    .slot_state
                    .lock()
                    .reservations
                    .keys()
                    .any(|(m, _)| m == name)
            {
                return Ok(false);
            }
            let references = core.ref_counts.get(name).cloned().unwrap_or_default();
            let Some(registration) = core.remove_module(name) else {
                return Ok(false);
            };
            self.slot_state.lock().detach_registration(name);
            references.state.lock().removal = Some(PendingRemoval {
                core: Arc::downgrade(&self.core),
                name: name.to_string(),
                registration,
                callbacks,
                observers: self.core_observers.clone(),
                event,
            });
            core.pending_removals
                .entry(name.to_string())
                .or_default()
                .push(Arc::clone(&references));
            references
        };
        references.finish_removal(false);
        Ok(true)
    }

    fn notify_removal_callbacks(
        callbacks: &RwLock<CallbackMap>,
        observers: &ObserverRegistry,
        name: &str,
        module: &dyn Module,
    ) {
        run_module_callbacks(
            "unregister",
            name,
            module,
            Self::snapshot_callbacks_from(callbacks, "unregister"),
        );
        observers.notify(&Self::registration_observation("unregister", name, None));
    }

    fn with_callback_scope<T>(&self, callback: impl FnOnce() -> T) -> T {
        REGISTRY_CALLBACK.sync_scope(Arc::as_ptr(&self.core) as usize, callback)
    }

    /// Get a shared reference to a module by name.
    ///
    /// # Errors
    ///
    /// - `Err(ModuleError(code=ModuleNotFound))` if `name` is an empty string —
    ///   per `registry-system.md §Contract: Registry.get` Preconditions:
    ///   "module_id MUST NOT be an empty string. An empty module_id MUST be
    ///   rejected before any lock is acquired" (sync finding A-004).
    ///
    /// # Returns
    ///
    /// - `Ok(Some(module))` if the module is registered
    /// - `Ok(None)` if `name` is well-formed but the module is not registered
    pub fn get(&self, name: &str) -> Result<Option<Arc<dyn Module>>, ModuleError> {
        if name.is_empty() {
            return Err(ModuleError::new(
                crate::errors::ErrorCode::ModuleNotFound,
                "Module ID must not be empty",
            ));
        }
        Ok(self.core.read().modules.get(name).cloned())
    }

    /// Read the output schema and registration identity in one snapshot.
    ///
    /// Returns `None` for an unavailable module. This metadata accessor does
    /// not perform authorization or invoke host code. Verify the runtime
    /// schema with [`OutputDeclaration::is_current`] before use.
    #[must_use]
    pub fn capture_output_declaration(&self, name: &str) -> Option<OutputDeclaration> {
        let core = self.core.read();
        let descriptor = core.descriptors.get(name)?;
        let declaration = OutputDeclaration {
            registry: Arc::downgrade(&self.core),
            name: name.to_owned(),
            generation: Arc::clone(core.output_generations.get(name)?),
            schema: descriptor.output_schema.clone(),
            streaming: descriptor
                .annotations
                .as_ref()
                .is_some_and(|ann| ann.streaming),
        };
        declaration.matches(&core).then_some(declaration)
    }

    /// Read the governance annotation union without triggering descriptor access warnings.
    pub(crate) fn governance_annotations(&self, name: &str) -> Option<ModuleAnnotations> {
        let (module, declared) = {
            let core = self.core.read();
            let module = core.modules.get(name)?.clone();
            let declared = core
                .descriptors
                .get(name)
                .and_then(|descriptor| descriptor.annotations.clone());
            (module, declared)
        };
        ModuleAnnotations::governance_union(Some(&module.annotations()), declared.as_ref())
    }

    /// Read metadata for the active public registration in one locked snapshot.
    /// The caller performs authorization and invokes no host logic under this lock.
    pub(crate) fn with_discoverable_descriptor<T>(
        &self,
        name: &str,
        read: impl FnOnce(&ModuleDescriptor, &Arc<dyn Module>) -> T,
    ) -> Option<T> {
        let core = self.core.read();
        if core.closed || core.draining.contains(name) {
            return None;
        }
        let descriptor = core.descriptors.get(name)?;
        let module = core.modules.get(name)?;
        if !descriptor.enabled || !descriptor_is_discoverable(Some(descriptor)) {
            return None;
        }
        Some(read(descriptor, module))
    }

    /// Get the definition (descriptor) for a module by name.
    ///
    /// Returns a cloned `ModuleDescriptor` because the underlying storage
    /// is behind a lock — we cannot hand out borrowed references.
    ///
    /// # Errors
    ///
    /// Propagates [`Registry::get`]'s empty-id error: an empty `name` yields
    /// `Err(ModuleError(code=ModuleNotFound))`, matching apcore-python
    /// `Registry.get_definition` (which delegates to `get()` and lets the
    /// `ModuleNotFoundError` propagate) and apcore-typescript (sync finding
    /// A-D-001). A well-formed but unregistered `name` returns `Ok(None)`.
    pub fn get_definition(&self, name: &str) -> Result<Option<ModuleDescriptor>, ModuleError> {
        // Route through get() so the empty-id contract is surfaced uniformly.
        // Descriptors and modules are inserted/removed together (1:1), so a
        // present module always has a present descriptor.
        if self.get(name)?.is_none() {
            return Ok(None);
        }
        let descriptor = self.core.read().descriptors.get(name).cloned();
        // D-89 (spec v1.59.0): the READ is the emission point. Done outside the
        // core read lock — `log_deprecation_warning` calls into `tracing`, and a
        // subscriber is host code.
        if let Some(ref d) = descriptor {
            self.warn_if_deprecated(name, d);
        }
        Ok(descriptor)
    }

    /// List registered module names with optional filtering.
    ///
    /// - `tags`: if provided, only return modules whose descriptor annotations
    ///   contain ALL of the specified tags.
    /// - `prefix`: if provided, only return modules whose name starts with the prefix.
    /// - When both are `None`, returns all registered module names.
    ///
    /// Modules whose `ModuleAnnotations { discoverable: false, .. }` are
    /// excluded. Use [`Self::list_full`] with `include_hidden=true` when the
    /// full set is required (introspection, debug consoles).
    /// Return sorted list of unique registered module IDs, optionally filtered.
    ///
    /// # Arguments
    /// * `tags` - When supplied, only modules carrying *all* of the given tags are returned.
    /// * `prefix` - When supplied, only IDs starting with the prefix are returned.
    /// * `visibility` - Filter by module visibility. Supported: `["public", "hidden"]`.
    ///   Defaults to `["public"]` — protocol-spec §4.4 `discoverable`.
    ///
    /// Aligned with apcore-python `Registry.list(...)` (default
    /// `visibility=["public"]`).
    ///
    /// Returns owned `String` values because the storage is behind a lock.
    pub fn list(
        &self,
        tags: Option<&[&str]>,
        prefix: Option<&str>,
        visibility: Option<&[&str]>,
    ) -> Vec<String> {
        self.list_full(tags, prefix, visibility)
    }

    /// Same as [`Self::list`] but with explicit visibility control.
    ///
    /// Pass `visibility=Some(&["public", "hidden"])` to enumerate every registered
    /// module ID including those annotated `discoverable: false` (protocol-spec §2.5.1).
    /// Aligned with apcore-python `Registry.list(..., visibility=["public", "hidden"])`.
    pub fn list_full(
        &self,
        tags: Option<&[&str]>,
        prefix: Option<&str>,
        visibility: Option<&[&str]>,
    ) -> Vec<String> {
        let vis = visibility.unwrap_or(&["public"]);
        let show_public = vis.contains(&"public");
        let show_hidden = vis.contains(&"hidden");

        let candidates: Vec<_> = {
            let core = self.core.read();
            core.modules
                .iter()
                .filter_map(|(name, module)| {
                    let descriptor = core.descriptors.get(name);
                    let discoverable = descriptor_is_discoverable(descriptor);
                    let visible = if discoverable {
                        show_public
                    } else {
                        show_hidden
                    };
                    if !visible || prefix.is_some_and(|prefix| !name.starts_with(prefix)) {
                        return None;
                    }
                    let tag_sources = tags.map(|required| {
                        let declared = descriptor.map(|desc| desc.tags.clone()).unwrap_or_default();
                        (required, declared, Arc::clone(module))
                    });
                    Some((name.clone(), tag_sources))
                })
                .collect()
        };
        let mut result: Vec<_> = candidates
            .into_iter()
            .filter_map(|(name, tag_sources)| {
                // D11-003: union descriptor tags and instance tags outside the registry lock.
                let matches = tag_sources.is_none_or(|(required, declared, module)| {
                    let instance_tags = module.tags();
                    required.iter().all(|tag| {
                        declared
                            .iter()
                            .chain(&instance_tags)
                            .any(|item| item == tag)
                    })
                });
                matches.then_some(name)
            })
            .collect();
        // Spec: list() MUST return sorted, unique IDs for cross-language parity
        // with apcore-python and apcore-typescript (sync finding A-D-103).
        result.sort();
        result
    }

    /// Check if a module is registered.
    pub fn has(&self, name: &str) -> bool {
        self.core.read().modules.contains_key(name)
    }

    /// Register a sys/internal module that bypasses **only** the reserved
    /// word check. All other `PROTOCOL_SPEC` §2.7 validations (empty, EBNF
    /// pattern, length, duplicate) still apply.
    ///
    /// The intended use case is registering modules under reserved prefixes
    /// like `system.health` or `system.control.toggle_feature` supplied by Kit.
    /// Aligned with apcore-typescript
    /// `Registry.registerInternal`.
    ///
    /// Per protocol-spec §2.5.1, IDs in the
    /// reserved `ephemeral.*` namespace are rejected at this entry point.
    /// Agent-synthesized modules MUST go through [`Self::register`] /
    /// [`Self::register_module`] so the audit-emit / soft-warn pilot fires.
    pub fn register_internal(
        &self,
        name: &str,
        module: Box<dyn Module>,
        descriptor: ModuleDescriptor,
    ) -> Result<(), ModuleError> {
        if is_ephemeral_module_id(name) {
            return Err(ModuleError::new(
                crate::errors::ErrorCode::InvalidModuleId,
                format!(
                    "ephemeral.* module IDs must be registered via Registry::register(), \
                     not register_internal(). See protocol-spec §2.5.1 \
                     for rationale. (offending id: '{name}')"
                ),
            ));
        }
        self.register_core(name, module.into(), descriptor, true, false)
    }

    /// Soft-warn when an `ephemeral.*` module is registered without
    /// `requires_approval=true`.
    ///
    /// Per protocol-spec §2.5.1, agent-synthesized modules
    /// SHOULD declare `requires_approval: true` so a human gates execution.
    /// The registry only warns; it does not refuse the registration.
    ///
    /// The two sources are unioned (PROTOCOL_SPEC §7.4, D-96) because that is
    /// what the approval gate reads. Reading the descriptor alone — which this
    /// did, while apcore-python and apcore-typescript read the instance — made
    /// the same registration warn on one SDK and stay silent on another, and
    /// advised an author to set something they had already set on the module.
    fn warn_if_missing_approval(name: &str, module: &dyn Module, descriptor: &ModuleDescriptor) {
        let requires_approval = crate::module::ModuleAnnotations::governance_union(
            Some(&module.annotations()),
            descriptor.annotations.as_ref(),
        )
        .is_some_and(|a| a.requires_approval);
        if !requires_approval {
            tracing::warn!(
                module_id = %name,
                "ephemeral.* module registered without requires_approval=true. \
                 The apcore protocol-spec §2.5.1 recommends \
                 setting ModuleAnnotations {{ requires_approval: true, .. }} so \
                 agent-synthesized code does not run unattended."
            );
        }
    }

    /// Metadata key carrying a module's deprecation block.
    ///
    /// Cross-language shape (apcore-python `Registry.get_definition`,
    /// apcore-typescript `Registry.getDefinition`):
    /// `{"x-deprecation": {"deprecated_since": "…", "sunset_version": "…",
    /// "sunset_date": "…", "migration_guide": "…"}}`.
    const DEPRECATION_METADATA_KEY: &'static str = "x-deprecation";

    /// Log the deprecation warning for a module carrying `x-deprecation`.
    ///
    /// Wording mirrors apcore-python `Registry._log_deprecation_warning`,
    /// including the `"unknown"` fallbacks and the optional migration clause.
    fn log_deprecation_warning(
        name: &str,
        version: &str,
        deprecation: &serde_json::Map<String, serde_json::Value>,
    ) {
        let field = |key: &str| -> String {
            deprecation
                .get(key)
                .and_then(serde_json::Value::as_str)
                .unwrap_or("unknown")
                .to_string()
        };
        let mut message = format!(
            "Module '{}' v{} is deprecated (since {}, sunset in {}).",
            name,
            version,
            field("deprecated_since"),
            field("sunset_version")
        );
        if let Some(guide) = deprecation
            .get("migration_guide")
            .and_then(serde_json::Value::as_str)
            .filter(|g| !g.is_empty())
        {
            use std::fmt::Write as _;
            let _ = write!(message, " Migration: {guide}");
        }
        tracing::warn!(module_id = %name, "{}", message);
    }

    /// Derive `descriptor.sunset_date` from `metadata["x-deprecation"]`.
    ///
    /// `sunset_date` is DERIVED, not hand-set: apcore-python reads it out of the
    /// `x-deprecation` block in `get_definition`, while every Rust descriptor
    /// builder hard-coded `None` and `x-deprecation` appeared nowhere in this
    /// crate — so a deprecated module registered here reported no sunset date
    /// and logged no warning. Doing it in the shared registration core covers
    /// `register`, `register_module` and `register_versioned` at once. An
    /// explicit descriptor value wins, so a caller may still set it directly.
    ///
    /// This registration step DERIVES the field only. The warning itself is
    /// emitted from [`Self::get_definition`] — see [`Self::warn_if_deprecated`].
    fn apply_deprecation_metadata(descriptor: &mut ModuleDescriptor) {
        let Some(deprecation) = descriptor
            .metadata
            .get(Self::DEPRECATION_METADATA_KEY)
            .and_then(serde_json::Value::as_object)
        else {
            return;
        };
        if descriptor.sunset_date.is_none() {
            descriptor.sunset_date = deprecation
                .get("sunset_date")
                .and_then(serde_json::Value::as_str)
                .map(ToString::to_string);
        }
    }

    /// Emit the deprecation warning for `descriptor`, at most once per
    /// `(module_id, version, x-deprecation block)` per registry instance.
    ///
    /// # Where this fires (D-89, spec v1.59.0)
    ///
    /// The READ, not registration. This crate used to emit from the shared
    /// registration core and its reads never warned at all, which loses the
    /// notice outright for a host that registers before installing a
    /// `tracing` subscriber — `discover()` at startup is the ordinary case —
    /// because the dedupe entry is written whether or not anything was
    /// listening, so no later read can re-emit it. The accepted cost of the
    /// rule is stated rather than hidden: a module whose definition is never
    /// read is not warned about.
    ///
    /// # What a re-registration does (D-89, spec v1.59.0)
    ///
    /// The BLOCK is part of the key, and the key is never cleared on
    /// `unregister`. A re-registration carrying the same notice is silent; one
    /// carrying a changed or newly added notice warns. Clearing on unregister
    /// is the other wrong answer — `watch()` re-runs discovery as an
    /// unregister + re-register, so it re-warns for every deprecated module on
    /// every hot reload, which is the traffic-proportional spam D-89 exists to
    /// prevent.
    fn warn_if_deprecated(&self, name: &str, descriptor: &ModuleDescriptor) {
        let Some(deprecation) = descriptor
            .metadata
            .get(Self::DEPRECATION_METADATA_KEY)
            .and_then(serde_json::Value::as_object)
        else {
            return;
        };
        let notice = crate::schema::hardening::canonical_json(
            &descriptor.metadata[Self::DEPRECATION_METADATA_KEY],
        );
        let first_sighting = self.deprecation_warned.lock().insert((
            name.to_string(),
            descriptor.version.clone(),
            notice,
        ));
        if first_sighting {
            Self::log_deprecation_warning(name, &descriptor.version, deprecation);
        }
    }

    /// Re-publish a module instance the caller already holds (D-112).
    ///
    /// Every other registration entry point takes `Box<dyn Module>`, and
    /// `Registry::get` hands back an `Arc` — which cannot be turned back into a
    /// `Box`, because the Arc may be shared. Without this, restoring the
    /// previous instance after a failed reload requires a shared handle.
    ///
    /// Runs the full registration path, so the restored module's `on_load`
    /// re-runs — which D-112 rule 2 requires, since its `on_unload` already ran
    /// during the unregister and re-publishing without `on_load` yields a
    /// module that is visible but torn down.
    ///
    /// # Errors
    ///
    /// Propagates whatever the registration path reports, including a failing
    /// `on_load`. D-112 rule 3: if the restoring load also fails the module
    /// stays unavailable, because publishing a module whose load hook failed is
    /// the defect deferred publication exists to prevent.
    pub fn reinstate_internal(
        &self,
        name: &str,
        module: Arc<dyn Module>,
        descriptor: ModuleDescriptor,
    ) -> Result<(), ModuleError> {
        self.register_core(name, module, descriptor, true, false)
    }

    /// Validate a registration or replacement before any publication locks are held.
    fn check_registration(
        &self,
        name: &str,
        module: &Arc<dyn Module>,
        descriptor: &mut ModuleDescriptor,
        allow_reserved: bool,
        run_validator: bool,
    ) -> Result<(), ModuleError> {
        validate_module_id(name, allow_reserved)?;

        for (label, schema) in [
            ("input_schema", &descriptor.input_schema),
            ("output_schema", &descriptor.output_schema),
        ] {
            // The executor treats explicit null and {} as legacy, unconstrained schemas.
            if !crate::executor::has_schema(schema) {
                continue;
            }
            if !schema.is_object() {
                return Err(ModuleError::invalid_input(format!(
                    "Module '{name}' must declare a JSON object {label}"
                )));
            }
            crate::schema::validator::build_validator(schema).map_err(|err| {
                ModuleError::invalid_input(format!("Invalid {label} for '{name}': {err}"))
            })?;
        }

        Self::apply_deprecation_metadata(descriptor);

        // Ephemeral RFC pilot: emit a soft tracing::warn when an ephemeral.*
        // module lacks requires_approval=true. Does NOT fail the registration —
        // the audit-emit single-emit rule fires later via the sys_modules bridge.
        if is_ephemeral_module_id(name) {
            Self::warn_if_missing_approval(name, module.as_ref(), descriptor);
        }

        // Issue #62: if annotations declare streaming=true, the module MUST implement
        // StreamingModule (i.e. as_streaming() must return Some(_)).
        if let Some(ann) = descriptor.annotations.as_ref() {
            if ann.streaming && module.as_streaming().is_none() {
                return Err(ModuleError::streaming_interface_mismatch(
                    name,
                    "missing_marker: module declares streaming=true but does not implement StreamingModule",
                ));
            }
        }

        if run_validator {
            // Clone the validator Arc out of the lock so the user-supplied
            // `validate()` call happens without any Registry lock held.
            let validator_snapshot = self.validator.read().as_ref().map(Arc::clone);
            if let Some(validator) = validator_snapshot {
                let result = validator.validate(module.as_ref(), Some(descriptor));
                if !result.valid {
                    // A rejected module is invalid input to `register`, the
                    // code apcore-python and apcore-typescript raise; nothing
                    // failed to load.
                    return Err(ModuleError::new(
                        crate::errors::ErrorCode::GeneralInvalidInput,
                        format!(
                            "Module '{}' failed validation: {}",
                            name,
                            join_validation_messages(&result.errors)
                        ),
                    ));
                }
            }
        }
        Ok(())
    }

    #[allow(clippy::too_many_lines)] // one atomic register path: conflict detection, in_flight reservation, lock-free on_load, and the re-checked publish/rollback must stay together to preserve the lock-ordering and single-winner invariants
    fn register_core(
        &self,
        name: &str,
        module: Arc<dyn Module>,
        descriptor: ModuleDescriptor,
        allow_reserved: bool,
        run_validator: bool,
    ) -> Result<(), ModuleError> {
        let overrides = DescriptorOverrides::declared(&descriptor);
        self.register_core_with_context(
            name,
            module,
            descriptor,
            RegistrationOptions {
                descriptor_overrides: overrides,
                allow_reserved,
                run_validator,
                context: None,
                resume: None,
            },
        )
    }

    // Check the published state and reserve the ID under the same core
    // lock, always acquiring core before the loading registrations.
    // The reservation keeps shutdown waiting through any unpublished cleanup.
    #[allow(clippy::too_many_lines)] // publication and lifecycle cleanup preserve one atomic registration operation
    fn register_core_with_context(
        &self,
        name: &str,
        module: Arc<dyn Module>,
        descriptor: ModuleDescriptor,
        options: RegistrationOptions<'_>,
    ) -> Result<(), ModuleError> {
        let RegistrationOptions {
            descriptor_overrides,
            allow_reserved,
            run_validator,
            context,
            resume,
        } = options;
        let mut descriptor = descriptor;
        self.check_registration(
            name,
            &module,
            &mut descriptor,
            allow_reserved,
            run_validator,
        )?;

        if module.as_async_lifecycle().is_some() {
            return Err(async_lifecycle::requires_async_registration(name));
        }
        let reservation = self.reserve_registration(name, allow_reserved, None)?;

        let module_arc: Arc<dyn Module> = module;
        let module_clone = Arc::clone(&module_arc);

        // Issue #65: run on_load WITHOUT any lock held and WITHOUT the module
        // being visible in core.modules. Only after on_load succeeds do we
        // atomically publish the module (insert into core.modules) and remove
        // from in_flight.
        match self.with_callback_scope(|| module_clone.on_load()) {
            Ok(()) => {
                if let Some(state) = resume {
                    self.with_callback_scope(|| {
                        resume_reloaded_module(name, module_clone.as_ref(), state);
                    });
                }
                // Shutdown can close the registry while the lock-free hook runs.
                let published = {
                    let mut core = self.core.write();
                    if core.closed || core.modules.contains_key(name) {
                        false
                    } else {
                        let schema = serde_json::json!({
                            "input": descriptor.input_schema,
                            "output": descriptor.output_schema,
                        });
                        core.schema_cache.insert(name.to_string(), schema);
                        core.lowercase_map
                            .insert(name.to_lowercase(), name.to_string());
                        let published_version = descriptor.version.clone();
                        core.publish_active_module(name, Arc::clone(&module_arc), descriptor);
                        core.descriptor_overrides.insert(
                            (name.to_owned(), published_version.clone()),
                            descriptor_overrides,
                        );
                        self.bump_slot_generation(name, &published_version);
                        true
                    }
                };

                if !published {
                    // on_load succeeded but the registry closed or a competing registration won.
                    self.with_callback_scope(|| run_on_unload(name, module_clone.as_ref()));
                    let error = if self.core.read().closed {
                        Self::closed_error()
                    } else {
                        ModuleError::duplicate_module_id(name)
                    };
                    return Err(error);
                }

                drop(reservation);
                self.notify_registration(name, module_clone.as_ref(), context);
                Ok(())
            }
            Err(e) => {
                // Roll back: remove from in_flight; fire load_failed callbacks.
                drop(reservation);
                let cbs: Vec<Arc<LoadFailedCallbackFn>> = self
                    .load_failed_callbacks
                    .read()
                    .iter()
                    .map(Arc::clone)
                    .collect();
                for cb in cbs {
                    cb(name, &e);
                }
                // A-D-002: emit the normative registry event so subscribers
                // (not just bespoke callbacks) observe the load failure.
                self.emit_module_load_failed(name, &e);
                // Re-raise the original error unchanged.
                Err(e)
            }
        }
    }

    fn reserve_registration<'a>(
        &'a self,
        name: &'a str,
        allow_reserved: bool,
        reload_owner: Option<&str>,
    ) -> Result<LoadingRegistration<'a>, ModuleError> {
        let core = self.core.read();
        if core.closed {
            return Err(Self::closed_error());
        }
        core.check_reload_owner(name, reload_owner)?;
        // Full conflict detection (duplicate / reserved / case-collision).
        let reserved: &[&str] = if allow_reserved { &[] } else { RESERVED_WORDS };
        let existing_ids: HashSet<String> = core.modules.keys().cloned().collect();
        if let Some(conflict) =
            detect_id_conflicts(name, &existing_ids, reserved, Some(&core.lowercase_map))
        {
            match conflict.severity {
                ConflictSeverity::Error => {
                    // Use DuplicateModuleId for exact-duplicate conflicts so callers
                    // can distinguish "already registered" from other error types.
                    let error_code = if conflict.conflict_type == ConflictType::DuplicateId {
                        crate::errors::ErrorCode::DuplicateModuleId
                    } else {
                        crate::errors::ErrorCode::GeneralInvalidInput
                    };
                    return Err(ModuleError::new(error_code, conflict.message));
                }
                ConflictSeverity::Warning => {
                    tracing::warn!(
                        module_id = %name,
                        conflict = %conflict.message,
                        "Module registration proceeded despite warning-level ID conflict"
                    );
                }
            }
        }
        self.in_flight
            .reserve(name)
            .ok_or_else(|| ModuleError::duplicate_module_id(name))
    }

    fn registration_observation(
        event_type: &str,
        name: &str,
        context: Option<&crate::Context<serde_json::Value>>,
    ) -> ObservationEvent {
        let payload = if is_ephemeral_module_id(name) {
            // Attribute bags may contain credentials and are excluded from the snapshot.
            let identity = context
                .and_then(|context| context.identity.as_ref())
                .map_or(serde_json::Value::Null, |identity| {
                    serde_json::json!({
                        "id": identity.id(),
                        "type": identity.identity_type(),
                        "roles": identity.roles(),
                    })
                });
            serde_json::json!({
                "namespace_class": "ephemeral",
                "identity": identity,
                "caller_id": context.and_then(|context| context.caller_id.as_deref())
                    .unwrap_or(crate::acl_provider::EXTERNAL_CALLER),
            })
        } else {
            serde_json::json!({})
        };
        ObservationEvent::new(
            format!("registry.{event_type}"),
            Some(name.to_owned()),
            payload,
        )
    }

    /// Apply a closure to every registered module.
    ///
    /// The closure is invoked while holding a read lock on the core, so it
    /// MUST NOT recursively acquire any Registry lock.
    pub fn for_each_module(&self, mut f: impl FnMut(&str, &dyn Module)) {
        let core = self.core.read();
        for (name, module) in &core.modules {
            f(name.as_str(), module.as_ref());
        }
    }

    /// Human-readable, Markdown-formatted module description for AI/LLM use.
    ///
    /// Produces the same document as `apcore-python Registry.describe` and
    /// `apcore-typescript Registry.describe`, so a polyglot consumer reading a
    /// module description gets identical structure from every SDK:
    ///
    /// ```text
    /// # {module_id}
    ///
    /// {description}
    ///
    /// **Tags:** a, b
    ///
    /// **Parameters:**
    /// - `param` (type) (required): description
    ///
    /// **Documentation:**
    /// {documentation}
    /// ```
    ///
    /// # Module-supplied override
    ///
    /// The peers check for an optional `describe()` member on the module
    /// object and return it verbatim when present. Rust has no `hasattr`, and
    /// [`Module::describe`](crate::module::Module::describe) is a *provided*
    /// trait method whose default returns the structured
    /// `{description, input_schema, output_schema, annotations}` object of
    /// PROTOCOL_SPEC §5.6 — so "did the module override it?" cannot be asked
    /// directly. The detectable analogue is the return *shape*: a module that
    /// overrides `describe()` to return a JSON **string** is supplying its own
    /// human-readable document, and that string is returned unchanged. Any
    /// other shape (including the default object) falls through to the
    /// generated envelope below.
    ///
    /// # Errors
    ///
    /// [`ErrorCode::ModuleNotFound`](crate::errors::ErrorCode::ModuleNotFound)
    /// when `name` is not registered — never a `"Module not found"` sentinel
    /// string, matching the peers' `ModuleNotFoundError`.
    pub fn describe(&self, name: &str) -> Result<String, ModuleError> {
        let (module, descriptor) = {
            let core = self.core.read();
            let module = core
                .modules
                .get(name)
                .cloned()
                .ok_or_else(|| ModuleError::module_not_found(name))?;
            (module, core.descriptors.get(name).cloned())
        };
        if let serde_json::Value::String(text) = module.describe() {
            return Ok(text);
        }

        // Auto-generate from the descriptor. A registered module with no
        // descriptor is not reachable through the normal registration paths,
        // but mirror the peers' graceful fallback rather than erroring.
        let Some(descriptor) = descriptor else {
            return Ok(format!("Module: {name}\n\nNo description available."));
        };
        self.warn_if_deprecated(name, &descriptor);

        let mut lines: Vec<String> = vec![format!("# {}", descriptor.module_id)];
        if !descriptor.description.is_empty() {
            lines.push(format!("\n{}", descriptor.description));
        }
        if !descriptor.tags.is_empty() {
            lines.push(format!("\n**Tags:** {}", descriptor.tags.join(", ")));
        }
        if let Some(props) = descriptor
            .input_schema
            .get("properties")
            .and_then(serde_json::Value::as_object)
            .filter(|p| !p.is_empty())
        {
            lines.push("\n**Parameters:**".to_string());
            let required: Vec<&str> = descriptor
                .input_schema
                .get("required")
                .and_then(serde_json::Value::as_array)
                .map(|a| a.iter().filter_map(serde_json::Value::as_str).collect())
                .unwrap_or_default();
            for (param, schema) in props {
                let param_type = schema
                    .get("type")
                    .and_then(serde_json::Value::as_str)
                    .unwrap_or("any");
                let param_desc = schema
                    .get("description")
                    .and_then(serde_json::Value::as_str)
                    .unwrap_or("");
                let req_marker = if required.contains(&param.as_str()) {
                    " (required)"
                } else {
                    ""
                };
                lines.push(format!(
                    "- `{param}` ({param_type}){req_marker}: {param_desc}"
                ));
            }
        }
        if let Some(documentation) = descriptor.documentation.as_ref().filter(|d| !d.is_empty()) {
            lines.push(format!("\n**Documentation:**\n{documentation}"));
        }
        Ok(lines.join("\n"))
    }

    /// Drain and unregister a module. Returns false if absent or force-unloaded after the timeout.
    pub async fn safe_unregister(&self, name: &str, timeout_ms: u64) -> Result<bool, ModuleError> {
        let clock = lifecycle_worker()?;
        let Some((removed, clean, completion)) =
            self.detach_after_drain(name, timeout_ms, &clock).await
        else {
            return Ok(false);
        };
        if !clean
            && self
                .slot_state
                .lock()
                .leases
                .keys()
                .any(|h| h.module_id == name)
        {
            // Live governed generation leases are still executing; defer on_unload
            // until the last GenerationLease drops instead of force-unloading mid-call.
            let callbacks = self.snapshot_callbacks("unregister");
            let event = Self::registration_observation("unregister", name, None);
            let references = Arc::clone(&completion.references);
            references.state.lock().removal = Some(PendingRemoval {
                core: Arc::downgrade(&self.core),
                name: name.to_string(),
                registration: removed,
                callbacks,
                observers: self.core_observers.clone(),
                event,
            });
            // Keep pending_removals tracking active until PendingRemoval finishes on last lease drop.
            completion.disarm();
            references.finish_removal(false);
            return Ok(false);
        }
        self.finish_detached_removal(removed, completion, false, &clock)
            .await?;
        Ok(clean)
    }

    /// Register modules in input order, stopping at the first error.
    /// Earlier successful registrations remain available.
    pub fn register_many<I, S>(&self, modules: I) -> Result<(), ModuleError>
    where
        I: IntoIterator<Item = (S, Box<dyn Module>)>,
        S: AsRef<str>,
    {
        for (name, module) in modules {
            self.register_module(name.as_ref(), module)?;
        }
        Ok(())
    }

    /// Drain and unregister modules in input order, using the default timeout per ID.
    pub async fn unregister_many<I, S>(&self, module_ids: I) -> Result<Vec<bool>, ModuleError>
    where
        I: IntoIterator<Item = S>,
        S: AsRef<str>,
    {
        let mut removed = Vec::new();
        for name in module_ids {
            removed.push(self.safe_unregister(name.as_ref(), 5000).await?);
        }
        Ok(removed)
    }

    async fn detach_after_drain(
        &self,
        name: &str,
        timeout_ms: u64,
        clock: &tokio::runtime::Handle,
    ) -> Option<(RemovedRegistration, bool, RemovalCompletion)> {
        let references = {
            let mut core = self.core.write();
            if core.closed
                || !core.modules.contains_key(name)
                || core.reload_owners.contains_key(name)
                || self
                    .slot_state
                    .lock()
                    .reservations
                    .keys()
                    .any(|(m, _)| m == name)
            {
                return None;
            }
            if !core.draining.insert(name.to_string()) {
                return None;
            }
            Arc::clone(core.ref_counts.entry(name.to_string()).or_default())
        };
        let guard = DrainGuard {
            core: &self.core,
            name,
            references,
        };
        let deadline = tokio::time::Instant::now() + std::time::Duration::from_millis(timeout_ms);
        let timed_drain = {
            let _clock = clock.enter();
            tokio::time::timeout_at(deadline, guard.references.wait_for_drain(None))
        };
        let clean = timed_drain.await.is_ok() || guard.references.state.lock().count == 0;
        if !clean {
            tracing::warn!(
                module_id = name,
                timeout_ms,
                "Force-unloading module after timeout"
            );
        }
        let (removed, completion) = guard.detach(&self.slot_state)?;
        Some((removed, clean, completion))
    }

    /// Ref-counted module access with explicit reference tracking.
    ///
    /// Acquire a reference to a module, incrementing its ref count.
    ///
    /// Cross-language parity: matches `apcore-python.Registry.acquire()` and
    /// `apcore-typescript.Registry.acquire()` — both bump ref_counts so
    /// `safe_unregister()` can wait for in-flight calls to drain (sync
    /// finding A-D-009).
    ///
    /// Callers MUST call [`release`](Self::release) when done with the module
    /// or `safe_unregister()` will hang until its timeout elapses.
    ///
    /// # Errors
    ///
    /// - `Err(ModuleError(code=ModuleNotFound))` if the module is currently
    ///   draining (a `safe_unregister` is in progress) or not registered.
    pub fn acquire(&self, name: &str) -> Result<Arc<dyn Module>, ModuleError> {
        let mut core = self.core.write();
        let (module, references) = Self::acquire_with_count(&mut core, name)?;
        core.manual_leases
            .entry(name.to_string())
            .or_default()
            .push_back(references);
        Ok(module)
    }

    fn acquire_with_count(
        core: &mut RegistryCore,
        name: &str,
    ) -> Result<(Arc<dyn Module>, Arc<ModuleReferences>), ModuleError> {
        if core.closed || core.draining.contains(name) {
            return Err(ModuleError::new(
                crate::errors::ErrorCode::ModuleNotFound,
                format!("Module '{name}' is draining"),
            ));
        }
        let module = core
            .modules
            .get(name)
            .cloned()
            .ok_or_else(|| ModuleError::module_not_found(name))?;
        let references = Arc::clone(core.ref_counts.entry(name.to_string()).or_default());
        references.state.lock().count += 1;
        Ok((module, references))
    }

    /// Release a previously acquired module reference.
    ///
    /// Decrements the ref count; when it reaches zero, notifies any drain
    /// waiter (i.e. `safe_unregister`) that the module is unused.
    ///
    /// Cross-language parity with `apcore-python.Registry.release()` and
    /// `apcore-typescript.Registry.release()` (sync finding A-D-009).
    ///
    /// Calling `release()` on a name that was never acquired is a no-op —
    /// matches Python/TS forgiving semantics.
    pub fn release(&self, name: &str) {
        let references = {
            let mut core = self.core.write();
            let Some(leases) = core.manual_leases.get_mut(name) else {
                return;
            };
            let references = leases.pop_front();
            if leases.is_empty() {
                core.manual_leases.remove(name);
            }
            references
        };
        if let Some(references) = references {
            references.release(None);
        }
    }

    /// Check if a module is draining.
    pub fn is_draining(&self, name: &str) -> bool {
        self.core.read().draining.contains(name)
    }

    /// Event subscription.
    /// Register an event callback and return a handle ID for later removal.
    ///
    /// Returns a `u64` handle that can be passed to [`off`](Self::off) to
    /// remove the callback.
    ///
    /// The event set is CLOSED (D-80): only the names in
    /// [`registry_events::ALL`] are accepted. Accepting anything else and
    /// handing back a valid-looking handle turns a typo into a permanently
    /// silent subscription — the callback never fires and nothing says so.
    ///
    /// # Errors
    ///
    /// [`ErrorCode::GeneralInvalidInput`](crate::errors::ErrorCode::GeneralInvalidInput)
    /// when `event` is not one of [`registry_events::ALL`].
    pub fn on(&self, event: &str, callback: Box<ModuleCallbackFn>) -> Result<u64, ModuleError> {
        if !registry_events::ALL.contains(&event) {
            return Err(ModuleError::invalid_input(format!(
                "Unknown registry event: '{}'. Valid events: {}",
                event,
                registry_events::ALL.join(", ")
            ))
            .with_ai_guidance(format!(
                "'{}' is not a registry event. Subscribe to one of: {}.",
                event,
                registry_events::ALL.join(", ")
            )));
        }
        let id = self.callback_counter.fetch_add(1, Ordering::Relaxed);
        self.callbacks
            .write()
            .entry(event.to_string())
            .or_default()
            .push((id, Arc::from(callback)));
        Ok(id)
    }

    /// Remove a previously registered event callback by handle ID.
    ///
    /// Returns `true` if the callback was found and removed, `false` otherwise.
    ///
    /// D-80 requires `off` to reject an out-of-set event name too. Rust's `off`
    /// takes only the handle [`on`](Self::on) issued and no event name, so
    /// there is no name here to reject: an unknown name cannot reach this
    /// method because `on` refused to issue a handle for it. A miss stays a
    /// silent `false`, as before.
    pub fn off(&self, handle_id: u64) -> bool {
        let mut callbacks = self.callbacks.write();
        for entries in callbacks.values_mut() {
            if let Some(pos) = entries.iter().position(|(id, _)| *id == handle_id) {
                entries.remove(pos);
                return true;
            }
        }
        false
    }

    /// Set the validator.
    pub fn set_validator(&self, validator: Box<dyn ModuleValidator>) {
        self.set_validator_shared(validator.into());
    }

    /// Install an already-shared validator handle.
    ///
    /// The counterpart to [`Self::set_validator`] for callers that keep their
    /// own reference (D-78).
    pub fn set_validator_shared(&self, validator: Arc<dyn ModuleValidator>) {
        *self.validator.write() = Some(validator);
    }

    /// Return count of registered modules.
    pub fn count(&self) -> usize {
        self.core.read().modules.len()
    }

    /// Return all module IDs, sorted alphabetically.
    ///
    /// Modules annotated `discoverable: false` are excluded by default per
    /// protocol-spec §2.5.1. Use [`Self::module_ids_full`]
    /// to include hidden modules.
    pub fn module_ids(&self) -> Vec<String> {
        self.module_ids_full(false)
    }

    /// Return all module IDs sorted alphabetically, with explicit control
    /// over whether hidden (`discoverable: false`) modules are included.
    pub fn module_ids_full(&self, include_hidden: bool) -> Vec<String> {
        let core = self.core.read();
        let mut ids: Vec<String> = core
            .modules
            .keys()
            .filter(|name| {
                include_hidden || descriptor_is_discoverable(core.descriptors.get(name.as_str()))
            })
            .cloned()
            .collect();
        ids.sort();
        ids
    }

    /// Return a snapshot of all registered (`module_id`, module) pairs.
    ///
    /// Modules annotated `discoverable: false` are excluded by default per
    /// protocol-spec §2.5.1. Use [`Self::entries_full`] to
    /// include hidden modules.
    pub fn entries(&self) -> Vec<(String, Arc<dyn Module>)> {
        self.entries_full(false)
    }

    /// Return a snapshot of all registered (`module_id`, module) pairs with
    /// explicit control over whether hidden (`discoverable: false`) modules
    /// are included.
    pub fn entries_full(&self, include_hidden: bool) -> Vec<(String, Arc<dyn Module>)> {
        let core = self.core.read();
        core.modules
            .iter()
            .filter(|(k, _)| {
                include_hidden || descriptor_is_discoverable(core.descriptors.get(k.as_str()))
            })
            .map(|(k, v)| (k.clone(), Arc::clone(v)))
            .collect()
    }

    /// Export a module's schema in the cross-SDK envelope
    /// `{module_id, description, input_schema, output_schema}`.
    ///
    /// This is the canonical form, aligned with
    /// `apcore-python Registry.export_schema(module_id, strict=False)` and
    /// `apcore-typescript Registry.exportSchema(moduleId, strict=false)` — a
    /// polyglot consumer reading `result["input_schema"]` gets the same answer
    /// from every SDK. (Before 0.27 Rust returned the raw internal
    /// `{input, output}` cache entry, so that read silently yielded `null`.)
    ///
    /// Rust has no default arguments, so `strict` is an explicit parameter
    /// rather than a second method. When `strict=true`,
    /// [`to_strict_schema`](crate::schema::to_strict_schema) is applied to both
    /// schemas, producing a document that disallows `additionalProperties`,
    /// marks all properties required, and rewrites optional fields as nullable.
    ///
    /// Returns `None` if the module is not registered.
    pub fn export_schema(&self, name: &str, strict: bool) -> Option<serde_json::Value> {
        // An empty/unregistered name maps to None for this Option-returning API.
        let descriptor = self.get_definition(name).ok().flatten()?;
        let (input_schema, output_schema) = if strict {
            (
                crate::schema::to_strict_schema(&descriptor.input_schema),
                crate::schema::to_strict_schema(&descriptor.output_schema),
            )
        } else {
            (
                descriptor.input_schema.clone(),
                descriptor.output_schema.clone(),
            )
        };
        Some(serde_json::json!({
            "module_id": descriptor.module_id,
            "description": descriptor.description,
            "input_schema": input_schema,
            "output_schema": output_schema,
        }))
    }

    /// Mark a module as disabled in its descriptor and bump its slot generation.
    ///
    /// Disabled modules remain registered but callers should check `is_enabled()`
    /// before dispatching. Returns an error if the module is not found.
    pub fn disable(&self, name: &str) -> Result<(), ModuleError> {
        let _ = self.disable_slot(name, None)?;
        Ok(())
    }

    /// Mark a module as enabled in its descriptor and bump its slot generation.
    ///
    /// Returns an error if the module is not found.
    pub fn enable(&self, name: &str) -> Result<(), ModuleError> {
        let _ = self.enable_slot(name, None)?;
        Ok(())
    }

    /// Return whether a module is enabled (per its descriptor).
    ///
    /// Returns `None` if the module is not registered.
    pub fn is_enabled(&self, name: &str) -> Option<bool> {
        self.core.read().descriptors.get(name).map(|d| d.enabled)
    }

    // ----- 0.35 Slot-Qualified Generation & Reload Primitives -----

    fn resolve_slot_locked(
        core: &RegistryCore,
        module_id: &str,
        version_slot: Option<&str>,
    ) -> Result<(String, String), ModuleError> {
        let desc = core
            .descriptors
            .get(module_id)
            .ok_or_else(|| ModuleError::module_not_found(module_id))?;
        match version_slot {
            Some(slot) => {
                if let Some(entries) = core.versions.get(module_id) {
                    if entries.iter().any(|e| e.version == slot) {
                        return Ok((module_id.to_string(), slot.to_string()));
                    }
                }
                if desc.version == slot {
                    return Ok((module_id.to_string(), slot.to_string()));
                }
                let mut error = ModuleError::module_not_found(module_id);
                error.message = format!("Module '{module_id}' version slot '{slot}' not found");
                Err(error)
            }
            None => Ok((module_id.to_string(), desc.version.clone())),
        }
    }

    /// Return the module registered for `(module_id, version_slot)`.
    #[must_use]
    pub fn get_slot_module(
        &self,
        module_id: &str,
        version_slot: Option<&str>,
    ) -> Option<Arc<dyn Module>> {
        let core = self.core.read();
        if let Some(slot) = version_slot {
            if let Some(entries) = core.versions.get(module_id) {
                if let Some(found) = entries.iter().find(|e| e.version == slot) {
                    return Some(found.module.clone());
                }
            }
            return core
                .descriptors
                .get(module_id)
                .filter(|descriptor| descriptor.version == slot)
                .and_then(|_| core.modules.get(module_id).cloned());
        }
        core.modules.get(module_id).cloned()
    }

    /// Return the current slot-qualified [`GenerationHandle`].
    pub fn current_generation_handle(
        &self,
        module_id: &str,
        version_slot: Option<&str>,
    ) -> Result<GenerationHandle, ModuleError> {
        let core = self.core.read();
        let key = Self::resolve_slot_locked(&core, module_id, version_slot)?;
        drop(core);
        let mut st = self.slot_state.lock();
        let gen = *st.generations.entry(key.clone()).or_insert(1);
        Ok(GenerationHandle {
            module_id: key.0,
            version_slot: key.1,
            generation: gen,
        })
    }

    /// Return whether the given `(module_id, version_slot)` is enabled.
    pub fn is_slot_enabled(
        &self,
        module_id: &str,
        version_slot: Option<&str>,
    ) -> Result<bool, ModuleError> {
        let core = self.core.read();
        let key = Self::resolve_slot_locked(&core, module_id, version_slot)?;
        let desc_enabled = core.descriptors.get(&key.0).is_none_or(|d| d.enabled);
        let is_default_slot = core
            .descriptors
            .get(&key.0)
            .is_some_and(|d| d.version == key.1);
        drop(core);
        let st = self.slot_state.lock();
        if st.disabled.contains(&key) {
            return Ok(false);
        }
        Ok(if is_default_slot { desc_enabled } else { true })
    }

    /// Disable `(module_id, version_slot)` and monotonically increment its generation.
    pub fn disable_slot(
        &self,
        module_id: &str,
        version_slot: Option<&str>,
    ) -> Result<GenerationHandle, ModuleError> {
        let handle = {
            let mut core = self.core.write();
            let key = Self::resolve_slot_locked(&core, module_id, version_slot)?;
            if let Some(desc) = core.descriptors.get_mut(&key.0) {
                if desc.version == key.1 {
                    desc.enabled = false;
                }
            }
            if let Some(entries) = core.versions.get_mut(&key.0) {
                if let Some(entry) = entries.iter_mut().find(|e| e.version == key.1) {
                    entry.descriptor.enabled = false;
                }
            }
            let mut st = self.slot_state.lock();
            st.disabled.insert(key.clone());
            let next = *st.generations.entry(key.clone()).or_insert(1) + 1;
            st.generations.insert(key.clone(), next);
            GenerationHandle {
                module_id: key.0,
                version_slot: key.1,
                generation: next,
            }
        };
        self.core_observers
            .notify(&crate::observer::ObservationEvent::new(
                "registry.disabled",
                Some(handle.module_id.clone()),
                serde_json::json!({
                    "version_slot": handle.version_slot,
                    "generation": handle.generation,
                }),
            ));
        Ok(handle)
    }

    /// Enable `(module_id, version_slot)` and monotonically increment its generation.
    pub fn enable_slot(
        &self,
        module_id: &str,
        version_slot: Option<&str>,
    ) -> Result<GenerationHandle, ModuleError> {
        let handle = {
            let mut core = self.core.write();
            let key = Self::resolve_slot_locked(&core, module_id, version_slot)?;
            if let Some(desc) = core.descriptors.get_mut(&key.0) {
                if desc.version == key.1 {
                    desc.enabled = true;
                }
            }
            if let Some(entries) = core.versions.get_mut(&key.0) {
                if let Some(entry) = entries.iter_mut().find(|e| e.version == key.1) {
                    entry.descriptor.enabled = true;
                }
            }
            let mut st = self.slot_state.lock();
            st.disabled.remove(&key);
            let next = *st.generations.entry(key.clone()).or_insert(1) + 1;
            st.generations.insert(key.clone(), next);
            GenerationHandle {
                module_id: key.0,
                version_slot: key.1,
                generation: next,
            }
        };
        self.core_observers
            .notify(&crate::observer::ObservationEvent::new(
                "registry.enabled",
                Some(handle.module_id.clone()),
                serde_json::json!({
                    "version_slot": handle.version_slot,
                    "generation": handle.generation,
                }),
            ));
        Ok(handle)
    }

    /// Register a dependency-free Core observer for registry transitions.
    pub fn add_observer(&self, observer: crate::observer::Observer) -> u64 {
        self.core_observers.add(observer)
    }

    /// Remove a previously registered Core observer by handle ID.
    pub fn remove_observer(&self, id: u64) -> bool {
        self.core_observers.remove(id)
    }

    /// Atomically validate and replace a registered module slot without disk reload machinery.
    ///
    /// Preserves the slot's existing enabled/disabled state and monotonically increments
    /// `registration_generation`. On validation failure, aborts cleanly leaving the
    /// existing registration untouched.
    pub fn replace(
        &self,
        module_id: &str,
        new_module: impl Module + 'static,
        version_slot: Option<&str>,
    ) -> Result<GenerationHandle, ModuleError> {
        let reservation = self.begin_reload(module_id, version_slot)?;
        match self.commit_replace(reservation.clone(), Arc::new(new_module)) {
            Ok(handle) => Ok(handle),
            Err(err) => {
                self.abort_reload(reservation);
                Err(err)
            }
        }
    }

    fn reload_closed_error() -> ModuleError {
        ModuleError::new(
            crate::errors::ErrorCode::ModuleReloadConflict,
            "The module registry is shut down",
        )
    }

    /// Acquire exclusive reload ownership for `(module_id, version_slot)`.
    pub fn begin_reload(
        &self,
        module_id: &str,
        version_slot: Option<&str>,
    ) -> Result<SlotReloadReservation, ModuleError> {
        self.begin_slot_reload(module_id, version_slot, false)
    }

    /// Reserve a slot and keep shutdown pending through its cleanup.
    ///
    /// Clone the owner into detached cleanup tasks. The last drop releases
    /// an outstanding reservation without reopening admissions.
    pub fn own_reload(
        self: &Arc<Self>,
        module_id: &str,
        version_slot: Option<&str>,
    ) -> Result<OwnedReload, ModuleError> {
        let reservation = self.begin_slot_reload(module_id, version_slot, true)?;
        Ok(OwnedReload(Arc::new(OwnedReloadInner {
            registry: Arc::clone(self),
            reservation,
        })))
    }

    async fn wait_for_owned_reloads(&self) {
        loop {
            let drained = self.owned_reloads_drained.notified();
            tokio::pin!(drained);
            drained.as_mut().enable();
            if self.slot_state.lock().owned_reloads == 0 {
                return;
            }
            drained.await;
        }
    }

    fn begin_slot_reload(
        &self,
        module_id: &str,
        version_slot: Option<&str>,
        owned: bool,
    ) -> Result<SlotReloadReservation, ModuleError> {
        // Keep shutdown from closing the registry between the check and
        // reservation insertion. Take Core before slot state, as in commit_replace.
        let core = self.core.read();
        if core.closed {
            return Err(Self::reload_closed_error());
        }
        let key = Self::resolve_slot_locked(&core, module_id, version_slot)?;
        let mut st = self.slot_state.lock();
        if st.reservations.contains_key(&key) {
            return Err(ModuleError::new(
                crate::errors::ErrorCode::ModuleReloadConflict,
                format!(
                    "Reload already in progress for '{}' slot '{}'",
                    key.0, key.1
                ),
            ));
        }
        let gen = *st.generations.entry(key.clone()).or_insert(1);
        let handle = GenerationHandle {
            module_id: key.0.clone(),
            version_slot: key.1.clone(),
            generation: gen,
        };
        let reservation = SlotReloadReservation {
            handle,
            reservation_id: format!("rld-{}", &uuid::Uuid::new_v4().simple().to_string()[..12]),
        };
        st.reservations.insert(key, reservation.clone());
        if owned {
            st.owned_reloads += 1;
        }
        Ok(reservation)
    }

    /// Stop new admissions to the reserved slot while keeping active leases intact.
    pub fn close_admissions(&self, reservation: &SlotReloadReservation) -> Result<(), ModuleError> {
        let core = self.core.read();
        if core.closed {
            return Err(Self::reload_closed_error());
        }
        let handle = &reservation.handle;
        let key = (handle.module_id.clone(), handle.version_slot.clone());
        let mut st = self.slot_state.lock();
        let owns_slot = st.reservations.get(&key).is_some_and(|active| {
            active.reservation_id == reservation.reservation_id && active.handle == *handle
        });
        if !owns_slot || st.generations.get(&key) != Some(&handle.generation) {
            return Err(ModuleError::new(
                crate::errors::ErrorCode::ModuleReloadConflict,
                format!(
                    "Reload reservation no longer owns '{}' slot '{}'",
                    key.0, key.1
                ),
            ));
        }
        st.closed_admissions.insert(key);
        Ok(())
    }

    /// Return whether new admissions are open for `handle`.
    #[must_use]
    pub fn admissions_open(&self, handle: &GenerationHandle) -> bool {
        let core = self.core.read();
        if core.closed
            || core.draining.contains(&handle.module_id)
            || Self::resolve_slot_locked(&core, &handle.module_id, Some(&handle.version_slot))
                .is_err()
        {
            return false;
        }
        let key = (handle.module_id.clone(), handle.version_slot.clone());
        let st = self.slot_state.lock();
        !st.closed_admissions.contains(&key)
            && *st.generations.get(&key).unwrap_or(&1) == handle.generation
    }

    /// Return the count of active in-flight leases pinned to `handle`.
    #[must_use]
    pub fn active_leases(&self, handle: &GenerationHandle) -> usize {
        self.slot_state
            .lock()
            .leases
            .get(handle)
            .copied()
            .unwrap_or(0)
    }

    pub(super) fn bump_slot_generation(&self, module_id: &str, version_slot: &str) {
        let mut st = self.slot_state.lock();
        let key = (module_id.to_string(), version_slot.to_string());
        let next = st.generations.get(&key).copied().unwrap_or(0) + 1;
        st.generations.insert(key, next);
    }

    /// Atomically resolve `(module, descriptor, handle)` for a single slot under lock.
    pub fn resolve_slot_snapshot(
        &self,
        module_id: &str,
        version_slot: Option<&str>,
    ) -> Result<(Arc<dyn Module>, ModuleDescriptor, GenerationHandle), ModuleError> {
        let core = self.core.read();
        let key = Self::resolve_slot_locked(&core, module_id, version_slot)?;
        let (module, descriptor) = if let Some(entries) = core.versions.get(&key.0) {
            if let Some(entry) = entries.iter().find(|e| e.version == key.1) {
                (Arc::clone(&entry.module), entry.descriptor.clone())
            } else {
                let m = core
                    .modules
                    .get(&key.0)
                    .cloned()
                    .ok_or_else(|| ModuleError::module_not_found(module_id))?;
                let d = core
                    .descriptors
                    .get(&key.0)
                    .cloned()
                    .ok_or_else(|| ModuleError::module_not_found(module_id))?;
                (m, d)
            }
        } else {
            let m = core
                .modules
                .get(&key.0)
                .cloned()
                .ok_or_else(|| ModuleError::module_not_found(module_id))?;
            let d = core
                .descriptors
                .get(&key.0)
                .cloned()
                .ok_or_else(|| ModuleError::module_not_found(module_id))?;
            (m, d)
        };
        let mut st = self.slot_state.lock();
        let gen = *st.generations.entry(key.clone()).or_insert(1);
        let handle = GenerationHandle {
            module_id: key.0,
            version_slot: key.1,
            generation: gen,
        };
        Ok((module, descriptor, handle))
    }

    /// Register an in-flight Step 8 admission commit WITHOUT incrementing `active_leases(handle)`.
    pub(crate) fn begin_admission_commit(
        &self,
        handle: &GenerationHandle,
        cancel_token: Option<crate::cancel::CancelToken>,
    ) -> Result<AdmissionCommitGuard, ModuleError> {
        let key = (handle.module_id.clone(), handle.version_slot.clone());
        let core = self.core.read();
        if core.closed
            || core.draining.contains(&handle.module_id)
            || !core.modules.contains_key(&handle.module_id)
        {
            return Err(ModuleError::new(
                crate::errors::ErrorCode::ModuleReloadConflict,
                format!(
                    "Module '{}' is closing, draining, or not registered",
                    handle.module_id
                ),
            ));
        }
        let mut st = self.slot_state.lock();
        if st.disabled.contains(&key) {
            return Err(ModuleError::module_disabled(&handle.module_id));
        }
        if st.closed_admissions.contains(&key)
            || *st.generations.get(&key).unwrap_or(&1) != handle.generation
        {
            return Err(ModuleError::new(
                crate::errors::ErrorCode::ModuleReloadConflict,
                format!(
                    "Admissions closed or generation stale for '{}'",
                    handle.module_id
                ),
            ));
        }
        st.next_lease_id = st.next_lease_id.wrapping_add(1);
        let commit_id = st.next_lease_id;
        let has_token = if let Some(tok) = cancel_token {
            st.commit_tokens
                .entry(handle.clone())
                .or_default()
                .insert(commit_id, tok);
            true
        } else {
            false
        };
        Ok(AdmissionCommitGuard {
            handle: handle.clone(),
            state: self.slot_state.clone(),
            commit_id,
            has_token,
        })
    }

    /// Acquire a slot-qualified RAII lease pinned to `handle`, integrated with registry lifecycle ref-counting.
    pub fn acquire_generation_lease(
        &self,
        handle: &GenerationHandle,
        cancel_token: Option<crate::cancel::CancelToken>,
    ) -> Result<GenerationLease, ModuleError> {
        let key = (handle.module_id.clone(), handle.version_slot.clone());
        let mut core = self.core.write();
        if core.closed
            || core.draining.contains(&handle.module_id)
            || !core.modules.contains_key(&handle.module_id)
        {
            return Err(ModuleError::new(
                crate::errors::ErrorCode::ModuleReloadConflict,
                format!(
                    "Module '{}' is closing, draining, or not registered",
                    handle.module_id
                ),
            ));
        }
        let mut st = self.slot_state.lock();
        if st.disabled.contains(&key) {
            return Err(ModuleError::module_disabled(&handle.module_id));
        }
        if st.closed_admissions.contains(&key)
            || *st.generations.get(&key).unwrap_or(&1) != handle.generation
        {
            return Err(ModuleError::new(
                crate::errors::ErrorCode::ModuleReloadConflict,
                format!(
                    "Admissions closed or generation stale for '{}'",
                    handle.module_id
                ),
            ));
        }
        st.next_lease_id = st.next_lease_id.wrapping_add(1);
        let lease_id = st.next_lease_id;
        *st.leases.entry(handle.clone()).or_insert(0) += 1;
        let has_token = if let Some(tok) = cancel_token.clone() {
            st.tokens
                .entry(handle.clone())
                .or_default()
                .insert(lease_id, tok);
            true
        } else {
            false
        };
        let references = Arc::clone(core.ref_counts.entry(handle.module_id.clone()).or_default());
        let exec_id = cancel_token.as_ref().map(|_| lease_id | (1u64 << 63));
        {
            let mut ref_state = references.state.lock();
            ref_state.count += 1;
            if let (Some(id), Some(tok)) = (exec_id, cancel_token) {
                ref_state.execution_tokens.insert(id, tok);
            }
        }
        Ok(GenerationLease {
            handle: handle.clone(),
            state: self.slot_state.clone(),
            lease_id,
            has_token,
            module_refs: Some((references, exec_id)),
        })
    }

    /// Wait until `active_leases(handle) == 0` or `timeout_ms` elapses (uses injected Clock timer).
    pub async fn wait_for_drain(
        &self,
        handle: &GenerationHandle,
        timeout_ms: Option<i64>,
        clock: Option<Arc<dyn crate::clock::Clock>>,
    ) -> bool {
        let clk: Arc<dyn crate::clock::Clock> =
            clock.unwrap_or_else(|| Arc::new(crate::clock::SystemClock::new()));
        let deadline = timeout_ms.map(|ms| clk.monotonic_ms() + ms);
        loop {
            let notify = {
                let mut st = self.slot_state.lock();
                if st.leases.get(handle).copied().unwrap_or(0) == 0 {
                    return true;
                }
                st.drain_notifiers
                    .entry(handle.clone())
                    .or_insert_with(|| Arc::new(tokio::sync::Notify::new()))
                    .clone()
            };
            let notified = notify.notified();
            tokio::pin!(notified);
            notified.as_mut().enable();
            if self.active_leases(handle) == 0 {
                return true;
            }
            if let Some(dl) = deadline {
                if clk.monotonic_ms() >= dl {
                    return self.active_leases(handle) == 0;
                }
                tokio::select! {
                    biased;
                    () = notified => {}
                    () = clk.sleep_until_ms(dl) => {
                        return self.active_leases(handle) == 0;
                    }
                }
            } else {
                notified.await;
            }
        }
    }

    /// Cancel all in-flight invocation and admission-commit tokens pinned to `handle`.
    pub fn cancel_generation(
        &self,
        handle: &GenerationHandle,
        reason: crate::cancel::CancelReason,
    ) -> usize {
        let (tokens, commit_tokens): (Vec<_>, Vec<_>) = {
            let st = self.slot_state.lock();
            let lease_toks = st
                .tokens
                .get(handle)
                .map(|m| m.values().cloned().collect())
                .unwrap_or_default();
            let c_toks = st
                .commit_tokens
                .get(handle)
                .map(|m| m.values().cloned().collect())
                .unwrap_or_default();
            (lease_toks, c_toks)
        };
        let count = tokens.len();
        for tok in tokens {
            tok.cancel_with_reason(reason);
        }
        for tok in commit_tokens {
            tok.cancel_with_reason(reason);
        }
        count
    }

    /// Validate candidate module and atomically publish `new_module` + updated descriptor BEFORE reopening admissions.
    #[allow(clippy::needless_pass_by_value, clippy::too_many_lines)]
    pub fn commit_replace(
        &self,
        reservation: SlotReloadReservation,
        new_module: Arc<dyn Module>,
    ) -> Result<GenerationHandle, ModuleError> {
        let key = (
            reservation.handle.module_id.clone(),
            reservation.handle.version_slot.clone(),
        );
        // Descriptor getters and custom validators may re-enter this registry.
        // Validate the exact snapshot we will publish, then re-check ownership
        // and generation under both locks before changing any slot state.
        let mut new_descriptor = Self::descriptor_from_module(&key.0, new_module.as_ref());
        new_descriptor.version.clone_from(&key.1);
        let overrides = self.core.read().descriptor_overrides.get(&key).cloned();
        if let Some(overrides) = overrides {
            overrides.apply(&mut new_descriptor);
        }
        self.check_registration(&key.0, &new_module, &mut new_descriptor, true, true)?;

        let mut core = self.core.write();
        if core.closed {
            return Err(Self::reload_closed_error());
        }
        let mut st = self.slot_state.lock();
        let active = st.reservations.get(&key);
        if active.is_none_or(|r| r.reservation_id != reservation.reservation_id) {
            return Err(ModuleError::new(
                crate::errors::ErrorCode::ModuleReloadConflict,
                format!(
                    "Reservation '{}' no longer owns '{}' slot '{}'",
                    reservation.reservation_id, key.0, key.1
                ),
            ));
        }
        let cur = *st.generations.get(&key).unwrap_or(&1);
        if cur != reservation.handle.generation {
            return Err(ModuleError::new(
                crate::errors::ErrorCode::ModuleReloadConflict,
                format!(
                    "Generation mismatch for '{}' slot '{}': expected {}, got {cur}",
                    key.0, key.1, reservation.handle.generation
                ),
            ));
        }

        let existing_disabled = core
            .descriptors
            .get(&key.0)
            .is_some_and(|d| d.version == key.1 && !d.enabled)
            || core.versions.get(&key.0).is_some_and(|entries| {
                entries
                    .iter()
                    .any(|e| e.version == key.1 && !e.descriptor.enabled)
            });
        let slot_disabled = st.disabled.contains(&key) || existing_disabled;
        new_descriptor.enabled = !slot_disabled;

        if let Some(entries) = core.versions.get_mut(&key.0) {
            if let Some(entry) = entries.iter_mut().find(|e| e.version == key.1) {
                entry.module = Arc::clone(&new_module);
                entry.descriptor = new_descriptor.clone();
            }
        }
        if core
            .descriptors
            .get(&key.0)
            .is_some_and(|d| d.version == key.1)
        {
            core.schema_cache.insert(
                key.0.clone(),
                serde_json::json!({
                    "input": new_descriptor.input_schema,
                    "output": new_descriptor.output_schema,
                }),
            );
            core.publish_active_module(&key.0, new_module, new_descriptor);
        }

        let next = cur + 1;
        st.generations.insert(key.clone(), next);
        st.reservations.remove(&key);
        st.closed_admissions.remove(&key);
        drop(st);
        drop(core);

        let handle = GenerationHandle {
            module_id: key.0,
            version_slot: key.1,
            generation: next,
        };
        self.core_observers
            .notify(&crate::observer::ObservationEvent::new(
                "registry.replaced",
                Some(handle.module_id.clone()),
                serde_json::json!({
                    "version_slot": handle.version_slot,
                    "generation": handle.generation,
                }),
            ));

        Ok(handle)
    }

    /// Abort reload, release reservation, and re-open admissions on the original generation.
    #[allow(clippy::needless_pass_by_value)]
    pub fn abort_reload(&self, reservation: SlotReloadReservation) {
        self.release_reload_reservation(&reservation, true);
    }

    /// Release reload ownership while retaining closed admissions after failed readiness recovery.
    #[allow(clippy::needless_pass_by_value)]
    pub fn abort_reload_retaining_closed(&self, reservation: SlotReloadReservation) {
        self.release_reload_reservation(&reservation, false);
    }

    fn release_reload_reservation(
        &self,
        reservation: &SlotReloadReservation,
        reopen_admissions: bool,
    ) {
        let key = (
            reservation.handle.module_id.clone(),
            reservation.handle.version_slot.clone(),
        );
        let mut st = self.slot_state.lock();
        if st
            .reservations
            .get(&key)
            .is_some_and(|r| r.reservation_id == reservation.reservation_id)
        {
            st.reservations.remove(&key);
            if reopen_admissions {
                st.closed_admissions.remove(&key);
            } else if st.generations.get(&key).copied().unwrap_or(1)
                == reservation.handle.generation
            {
                st.closed_admissions.insert(key);
            }
        }
    }
}

impl Default for Registry {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
#[path = "registry_tests.rs"]
mod tests;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum DrainAction {
    ContinueWaiting,
    CancelThenForce(u32),
    LegacyForce,
}

impl DrainAction {
    pub(super) fn from_options(policy: Option<DrainTimeoutPolicy>, grace: Option<u32>) -> Self {
        match policy.unwrap_or_default() {
            DrainTimeoutPolicy::ContinueWaiting => Self::ContinueWaiting,
            DrainTimeoutPolicy::CancelThenForce => {
                Self::CancelThenForce(grace.unwrap_or(DEFAULT_CANCEL_GRACE_MS))
            }
        }
    }

    fn name(self) -> &'static str {
        match self {
            Self::ContinueWaiting => "continue_waiting",
            Self::CancelThenForce(_) => "cancel_then_force",
            Self::LegacyForce => "legacy_force",
        }
    }

    pub(super) fn conflicts_with(self, options: ShutdownOptions) -> bool {
        match options.on_drain_timeout {
            None => false,
            Some(DrainTimeoutPolicy::ContinueWaiting) => self != Self::ContinueWaiting,
            Some(DrainTimeoutPolicy::CancelThenForce) => match self {
                Self::CancelThenForce(grace) => {
                    options.cancel_grace_ms.is_some_and(|ms| ms != grace)
                }
                _ => true,
            },
        }
    }
}

#[derive(Clone, Copy)]
pub(super) struct DrainPlan {
    pub(super) timeout_ms: u32,
    pub(super) deadline: Instant,
    pub(super) reason: DrainReasonKind,
    pub(super) action: DrainAction,
}

pub(super) struct DrainResult {
    pub(super) hook_error: Option<ModuleError>,
    pub(super) force: bool,
}

impl RemovalResources {
    pub(super) async fn drain(
        &self,
        operation: &LifecycleOperation,
        index: usize,
        guard: &DrainGuard<'_>,
        plan: DrainPlan,
    ) -> DrainResult {
        operation.update(|report| report.modules[index].phase = LifecyclePhase::Draining);
        self.emit_module_event(
            operation,
            guard.name,
            "module_drain_started",
            "info",
            json!({
                "reason_kind": plan.reason, "drain_timeout_ms": plan.timeout_ms
            }),
        );
        let context = DrainContext {
            operation_id: operation.operation_id(),
            module_id: guard.name.to_owned(),
            reason_kind: plan.reason,
            cancel_token: CancelToken::new(),
            deadline: plan.deadline,
        };
        let modules = guard.modules();
        let hooks = self.run_drain_hooks(operation, index, &modules, &context);
        tokio::pin!(hooks);
        let (hook_error, grace_deadline) = tokio::select! {
            biased;
            result = &mut hooks => {
                let error = result.err();
                if guard.references.wait_for_drain(Some(plan.deadline)).await {
                    return DrainResult {
                        hook_error: error,
                        force: false,
                    };
                }
                (error, self.drain_timeout(operation, index, guard, plan))
            },
            () = async {
                if Instant::now() < plan.deadline {
                    tokio::time::sleep_until(plan.deadline).await;
                }
            } => {
                let grace = self.drain_timeout(operation, index, guard, plan);
                context.cancel_token.cancel();
                (hooks.await.err(), grace)
            }
        };
        let force = match plan.action {
            DrainAction::ContinueWaiting => {
                guard.references.wait_for_drain(None).await;
                false
            }
            DrainAction::LegacyForce => true,
            DrainAction::CancelThenForce(_) => {
                !guard.references.wait_for_drain(grace_deadline).await
            }
        };
        DrainResult { hook_error, force }
    }

    fn drain_timeout(
        &self,
        operation: &LifecycleOperation,
        index: usize,
        guard: &DrainGuard<'_>,
        plan: DrainPlan,
    ) -> Option<Instant> {
        operation.update(|report| report.modules[index].drain_timed_out = true);
        let active = guard.references.state.lock().count;
        self.emit_module_event(
            operation,
            guard.name,
            "module_drain_timed_out",
            "warn",
            json!({
                "reason_kind": plan.reason, "action": plan.action.name(), "active_count": active,
            }),
        );
        if let DrainAction::CancelThenForce(grace) = plan.action {
            guard.references.cancel_executions();
            Some(deadline_after(grace))
        } else {
            None
        }
    }

    pub(super) fn emit_module_event(
        &self,
        operation: &LifecycleOperation,
        name: &str,
        event: &str,
        severity: &str,
        mut data: Value,
    ) {
        data["operation_id"] = json!(operation.operation_id());
        self.observers.notify(
            &ObservationEvent::new(format!("registry.{event}"), Some(name.to_owned()), data)
                .with_severity(severity),
        );
    }

    async fn run_drain_hooks(
        &self,
        operation: &LifecycleOperation,
        index: usize,
        modules: &[Arc<dyn Module>],
        context: &DrainContext,
    ) -> Result<(), ModuleError> {
        let mut first = Ok(());
        for module in modules {
            let Some(drainable) = module.as_drainable() else {
                continue;
            };
            operation
                .update(|report| report.modules[index].active_hook = Some(LifecycleHook::OnDrain));
            let future = drainable.on_drain(context);
            let result = LIFECYCLE_CALLBACK
                .scope(
                    operation.operation_id(),
                    REGISTRY_CALLBACK.scope(
                        Arc::as_ptr(&self.core) as usize,
                        std::panic::AssertUnwindSafe(future).catch_unwind(),
                    ),
                )
                .await
                .unwrap_or_else(|_| Err(hook_panicked()));
            operation.update(|report| report.modules[index].active_hook = None);
            first = first.and(result);
        }
        first
    }
}

pub(super) fn hook_panicked() -> ModuleError {
    ModuleError::new(ErrorCode::GeneralInternalError, "Lifecycle hook panicked")
}

pub(super) struct RegistryShutdown {
    operation: LifecycleOperation,
    drain_timeout_ms: u32,
    action: DrainAction,
}

#[derive(Clone)]
struct RemovalResources {
    core: Arc<RwLock<RegistryCore>>,
    slot_state: Arc<ParkingLotMutex<SlotReloadState>>,
    callbacks: Arc<RwLock<CallbackMap>>,
    observers: ObserverRegistry,
}

struct BatchTarget {
    name: String,
    generation: Option<Arc<ModuleReferences>>,
}

enum ShutdownTarget {
    Registered(String, Arc<ModuleReferences>),
    Detached(String, Arc<ModuleReferences>),
}

impl ShutdownTarget {
    fn name(&self) -> &str {
        match self {
            Self::Registered(name, _) | Self::Detached(name, _) => name,
        }
    }
}

enum RemovalClaim<'a> {
    Deadline,
    Absent,
    Draining,
    Detached,
    Owned(DrainGuard<'a>),
}

impl Registry {
    fn removal_resources(&self) -> RemovalResources {
        RemovalResources {
            core: Arc::clone(&self.core),
            slot_state: Arc::clone(&self.slot_state),
            callbacks: Arc::clone(&self.callbacks),
            observers: self.core_observers.clone(),
        }
    }

    /// Start an ordered batch using the generation registered at each input position.
    /// The returned operation owns cleanup even when the caller leaves its wait.
    pub fn start_unregister_many<I, S>(
        &self,
        module_ids: I,
        options: Option<UnregisterOptions>,
    ) -> Result<LifecycleOperation, ModuleError>
    where
        I: IntoIterator<Item = S>,
        S: AsRef<str>,
    {
        let options = options.unwrap_or_default();
        options.validate()?;
        let ids = module_ids
            .into_iter()
            .map(|value| {
                let name = value.as_ref();
                validate_module_id(name, true)
                    .map_err(|error| invalid_lifecycle_input(error.message))?;
                Ok(name.to_owned())
            })
            .collect::<Result<Vec<_>, ModuleError>>()?;
        let runtime = (!ids.is_empty()).then(lifecycle_runtime).transpose()?;
        let resources = self.removal_resources();
        let deadline = options.operation_timeout_ms.map(deadline_after);
        let targets = resources.snapshot_batch(&ids)?;
        let operation = LifecycleOperation::new(LifecycleKind::UnregisterMany, ids, None);
        if let Some(runtime) = runtime {
            let owned = operation.clone();
            runtime.spawn(async move {
                resources
                    .run_batch(&owned, targets, options, deadline)
                    .await;
                owned.finish();
            });
        } else {
            operation.finish();
        }
        Ok(operation)
    }

    pub(crate) fn start_owned_shutdown(
        self: &Arc<Self>,
        options: ShutdownOptions,
        legacy_force: bool,
    ) -> Result<LifecycleOperation, ModuleError> {
        let mut shutdown = self.shutdown_operation.lock();
        if let Some(owner) = shutdown.as_ref() {
            if options
                .drain_timeout_ms
                .is_some_and(|ms| ms != owner.drain_timeout_ms)
                || owner.action.conflicts_with(options)
            {
                return Err(invalid_lifecycle_input(
                    "Conflicting Registry shutdown drain policy",
                ));
            }
            return Ok(owner.operation.clone());
        }

        let runtime = lifecycle_runtime()?;
        let resources = self.removal_resources();
        let targets = resources.close_and_snapshot();
        let operation = LifecycleOperation::new(
            LifecycleKind::Shutdown,
            targets.iter().map(|target| target.name().to_owned()),
            Some(Arc::as_ptr(&self.core) as usize),
        );
        let drain_timeout_ms = options.drain_timeout_ms.unwrap_or(DEFAULT_DRAIN_TIMEOUT_MS);
        let action = if legacy_force {
            DrainAction::LegacyForce
        } else {
            DrainAction::from_options(options.on_drain_timeout, options.cancel_grace_ms)
        };
        *shutdown = Some(RegistryShutdown {
            operation: operation.clone(),
            drain_timeout_ms,
            action,
        });
        let registry = Arc::clone(self);
        let owned = operation.clone();
        runtime.spawn(async move {
            registry.in_flight.wait_until_empty().await;
            registry.wait_for_owned_reloads().await;
            resources
                .run_shutdown(&owned, targets, drain_timeout_ms, action)
                .await;
            owned.finish();
        });
        Ok(operation)
    }
}

impl RemovalResources {
    fn snapshot_batch(&self, ids: &[String]) -> Result<Vec<BatchTarget>, ModuleError> {
        let mut core = self.core.write();
        if core.closed {
            return Err(Registry::closed_error());
        }
        Ok(ids
            .iter()
            .map(|name| BatchTarget {
                name: name.clone(),
                generation: if core.modules.contains_key(name) {
                    Some(Arc::clone(core.ref_counts.entry(name.clone()).or_default()))
                } else {
                    core.pending_removals
                        .get(name)
                        .and_then(|items| items.last())
                        .cloned()
                },
            })
            .collect())
    }

    fn close_and_snapshot(&self) -> Vec<ShutdownTarget> {
        let mut core = self.core.write();
        core.closed = true;
        let mut ids: Vec<_> = core.modules.keys().cloned().collect();
        ids.sort_unstable();
        let mut targets: Vec<_> = ids
            .into_iter()
            .map(|name| {
                let references = Arc::clone(core.ref_counts.entry(name.clone()).or_default());
                ShutdownTarget::Registered(name, references)
            })
            .collect();
        let mut detached: Vec<_> = core.pending_removals.iter().collect();
        detached.sort_unstable_by(|a, b| a.0.cmp(b.0));
        targets.extend(detached.into_iter().flat_map(|(name, references)| {
            references
                .iter()
                .map(|generation| ShutdownTarget::Detached(name.clone(), Arc::clone(generation)))
        }));
        targets
    }

    fn claim<'a>(
        &'a self,
        name: &'a str,
        generation: Option<&Arc<ModuleReferences>>,
        closing: bool,
        operation_deadline: Option<Instant>,
    ) -> RemovalClaim<'a> {
        let mut core = self.core.write();
        if operation_deadline.is_some_and(|deadline| Instant::now() >= deadline) {
            return RemovalClaim::Deadline;
        }
        let Some(generation) = generation else {
            return RemovalClaim::Absent;
        };
        if core
            .ref_counts
            .get(name)
            .is_some_and(|current| Arc::ptr_eq(current, generation))
        {
            if (!closing && core.closed)
                || core.reload_owners.contains_key(name)
                || !core.draining.insert(name.to_owned())
            {
                return RemovalClaim::Draining;
            }
            return RemovalClaim::Owned(DrainGuard {
                core: &self.core,
                name,
                references: Arc::clone(generation),
            });
        }
        if core.pending_removals.get(name).is_some_and(|pending| {
            pending
                .iter()
                .any(|current| Arc::ptr_eq(current, generation))
        }) {
            RemovalClaim::Detached
        } else {
            RemovalClaim::Absent
        }
    }

    async fn run_batch(
        &self,
        operation: &LifecycleOperation,
        targets: Vec<BatchTarget>,
        options: UnregisterOptions,
        deadline: Option<Instant>,
    ) {
        let drain_timeout_ms = options.drain_timeout_ms.unwrap_or(DEFAULT_DRAIN_TIMEOUT_MS);
        let action = DrainAction::from_options(options.on_drain_timeout, options.cancel_grace_ms);
        for (index, target) in targets.into_iter().enumerate() {
            match self.claim(&target.name, target.generation.as_ref(), false, deadline) {
                RemovalClaim::Deadline => {
                    operation.update(|report| {
                        report.stop_reason = Some(LifecycleStopReason::OperationDeadline);
                        for row in &mut report.modules[index..] {
                            row.finish(LifecycleOutcome::NotStarted);
                        }
                    });
                    break;
                }
                RemovalClaim::Absent => {
                    finish_module(operation, index, LifecycleOutcome::Absent);
                }
                RemovalClaim::Draining | RemovalClaim::Detached => {
                    finish_module(operation, index, LifecycleOutcome::AlreadyRemoving);
                }
                RemovalClaim::Owned(guard) => {
                    let drain_deadline = deadline.map_or_else(
                        || deadline_after(drain_timeout_ms),
                        |deadline| deadline.min(deadline_after(drain_timeout_ms)),
                    );
                    self.remove_owned(
                        operation,
                        index,
                        guard,
                        DrainPlan {
                            timeout_ms: drain_timeout_ms,
                            deadline: drain_deadline,
                            reason: DrainReasonKind::Unregister,
                            action,
                        },
                    )
                    .await;
                }
            }
        }
    }

    async fn run_shutdown(
        &self,
        operation: &LifecycleOperation,
        targets: Vec<ShutdownTarget>,
        drain_timeout_ms: u32,
        action: DrainAction,
    ) {
        let mut detached_deadline = None;
        for (index, target) in targets.into_iter().enumerate() {
            match target {
                ShutdownTarget::Registered(name, references) => {
                    self.join_or_remove(
                        operation,
                        index,
                        &name,
                        &references,
                        drain_timeout_ms,
                        action,
                    )
                    .await;
                }
                ShutdownTarget::Detached(_, references) => {
                    let deadline = (action == DrainAction::LegacyForce).then(|| {
                        *detached_deadline.get_or_insert_with(|| deadline_after(drain_timeout_ms))
                    });
                    join_detached(operation, index, &references, deadline).await;
                }
            }
        }
    }

    async fn join_or_remove(
        &self,
        operation: &LifecycleOperation,
        index: usize,
        name: &str,
        references: &Arc<ModuleReferences>,
        drain_timeout_ms: u32,
        action: DrainAction,
    ) {
        loop {
            let changed = references.drained.notified();
            tokio::pin!(changed);
            changed.as_mut().enable();
            match self.claim(name, Some(references), true, None) {
                RemovalClaim::Draining => {
                    operation
                        .update(|report| report.modules[index].phase = LifecyclePhase::Draining);
                    changed.await;
                }
                RemovalClaim::Detached => {
                    join_detached(operation, index, references, None).await;
                    return;
                }
                RemovalClaim::Owned(guard) => {
                    self.remove_owned(
                        operation,
                        index,
                        guard,
                        DrainPlan {
                            timeout_ms: drain_timeout_ms,
                            deadline: deadline_after(drain_timeout_ms),
                            reason: DrainReasonKind::Shutdown,
                            action,
                        },
                    )
                    .await;
                    return;
                }
                RemovalClaim::Absent | RemovalClaim::Deadline => {
                    let outcome = if references.state.lock().completed {
                        LifecycleOutcome::AlreadyRemoving
                    } else {
                        LifecycleOutcome::Absent
                    };
                    finish_module(operation, index, outcome);
                    return;
                }
            }
        }
    }

    async fn remove_owned(
        &self,
        operation: &LifecycleOperation,
        index: usize,
        guard: DrainGuard<'_>,
        plan: DrainPlan,
    ) {
        let drained = self.drain(operation, index, &guard, plan).await;
        let Some((removed, _completion)) = guard.detach(&self.slot_state) else {
            finish_module(operation, index, LifecycleOutcome::Absent);
            return;
        };
        let active_at_unload = guard.references.state.lock().count;
        let forced = drained.force && active_at_unload > 0;
        operation.update(|report| {
            let row = &mut report.modules[index];
            row.phase = LifecyclePhase::Unloading;
            row.active_hook = Some(LifecycleHook::OnUnload);
            if forced {
                row.active_at_unload = Some(active_at_unload);
                row.cleanup_pending = Some(true);
            }
        });
        let (_, removal) = self
            .unload_for_operation(operation, index, guard.name, removed)
            .await;
        operation.update(|report| {
            let row = &mut report.modules[index];
            if let Some(error) = &drained.hook_error {
                row.error = Some(LifecycleFailure {
                    code: error.wire_code().into_owned(),
                    phase: LifecyclePhase::Draining,
                });
            } else if let Err(error) = &removal {
                row.error = Some(LifecycleFailure {
                    code: error.wire_code().into_owned(),
                    phase: LifecyclePhase::Unloading,
                });
            }
            row.active_hook = None;
            row.finish(if row.error.is_some() {
                LifecycleOutcome::Failed
            } else if forced {
                LifecycleOutcome::ForcedRemoved
            } else {
                LifecycleOutcome::Removed
            });
        });
        if forced && plan.action != DrainAction::LegacyForce {
            guard.references.wait_for_drain(None).await;
            operation.update(|report| report.modules[index].cleanup_pending = Some(false));
        }
    }

    async fn unload_for_operation(
        &self,
        operation: &LifecycleOperation,
        index: usize,
        name: &str,
        removed: RemovedRegistration,
    ) -> (RemovedRegistration, Result<(), ModuleError>) {
        let scope = HookScope {
            registry: Arc::as_ptr(&self.core) as usize,
            operation: Some(operation.operation_id()),
        };
        let result = scope.unload_registration(&removed).await;
        operation.update(|report| report.modules[index].active_hook = None);
        let resources = self.clone();
        let name = name.to_owned();
        let primary = Arc::clone(&removed.primary);
        scope
            .run_callbacks(move || {
                Registry::notify_removal_callbacks(
                    &resources.callbacks,
                    &resources.observers,
                    &name,
                    primary.as_ref(),
                );
            })
            .await;
        (removed, result)
    }
}

fn deadline_after(ms: u32) -> Instant {
    Instant::now() + Duration::from_millis(u64::from(ms))
}

fn finish_module(operation: &LifecycleOperation, index: usize, outcome: LifecycleOutcome) {
    operation.update(|report| report.modules[index].finish(outcome));
}

async fn join_detached(
    operation: &LifecycleOperation,
    index: usize,
    references: &Arc<ModuleReferences>,
    deadline: Option<Instant>,
) {
    operation.update(|report| report.modules[index].phase = LifecyclePhase::Draining);
    references.wait_for_removal(deadline).await;
    finish_module(operation, index, LifecycleOutcome::AlreadyRemoving);
}
