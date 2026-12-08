//! Registry discovery, deferred publication of discovered modules and extension roots.

use parking_lot::RwLock;
use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use super::{
    async_lifecycle, is_ephemeral_module_id, resume_reloaded_module, run_on_unload,
    validate_module_id, DiscoveredModule, Discoverer, ModuleDescriptor, Registry, RegistryCore,
    RESERVED_WORDS,
};
use crate::errors::ModuleError;
use crate::registry::conflicts::{detect_id_conflicts, ConflictSeverity};
use crate::registry::version::try_matches_version_hint;

/// RAII guard that restores a taken-out `Discoverer` back into the registry's
/// slot when dropped — including during panic unwind from `discover().await`.
///
/// Without this, a panic inside a custom `Discoverer::discover` future would
/// permanently lose the discoverer because the manual "put it back" block
/// below the `.await` would be unreachable.
///
/// If a concurrent `set_discoverer` swapped in a new instance during the
/// `.await`, that new one wins — the guard only restores when the slot is
/// still `None`.
struct DiscovererRestoreGuard<'a> {
    slot: &'a RwLock<Option<Arc<dyn Discoverer>>>,
    discoverer: Option<Arc<dyn Discoverer>>,
}

impl Drop for DiscovererRestoreGuard<'_> {
    fn drop(&mut self) {
        if let Some(d) = self.discoverer.take() {
            let mut slot = self.slot.write();
            if slot.is_none() {
                *slot = Some(d);
            }
        }
    }
}

impl Registry {
    /// Discover and register modules from a discoverer.
    ///
    /// Returns the count of entries that were actually registered —
    /// entries whose `name` fails `PROTOCOL_SPEC` §2.7 validation, whose
    /// `name` duplicates an already-discovered descriptor, or whose
    /// instance is rejected by the custom validator are skipped with a
    /// `tracing::warn!` and excluded from the count.
    ///
    /// Aligned with `apcore-python.Registry._discover_custom` and
    /// `apcore-typescript.Registry._discoverCustom` — same skip-and-warn
    /// semantics for malformed entries, and the same roots: the registry's
    /// [`extension_roots`](Self::extension_roots), which a filesystem
    /// discoverer such as [`DefaultDiscoverer`](crate::DefaultDiscoverer)
    /// scans and nothing else.
    #[allow(clippy::similar_names)] // `discoverer` (param) and `discovered` (result) are semantically distinct
    pub async fn discover(&self, discoverer: &dyn Discoverer) -> Result<usize, ModuleError> {
        if self.core.read().closed {
            return Err(Self::closed_error());
        }
        let roots = self.extension_roots.read().clone();
        let discovered = discoverer.discover(&roots).await?;
        Ok(self.register_discovered(discovered).await)
    }

    /// Re-run module discovery and update the registry.
    ///
    /// Equivalent to calling [`discover_internal`](Self::discover_internal).
    /// Returns the number of newly registered modules.
    pub async fn reload(&self) -> Result<usize, ModuleError> {
        self.discover_internal().await
    }

    /// Discover modules using the internally-set discoverer.
    ///
    /// Returns the number of newly registered modules.
    pub async fn discover_internal(&self) -> Result<usize, ModuleError> {
        if self.core.read().closed {
            return Err(Self::closed_error());
        }
        let discovered = self.run_discoverer().await?;
        Ok(self.register_discovered(discovered).await)
    }

    pub(crate) async fn discover_with_resume(
        self: &Arc<Self>,
        states: &HashMap<String, serde_json::Value>,
    ) -> Result<usize, ModuleError> {
        if self.core.read().closed {
            return Err(Self::closed_error());
        }
        let discovered = self.run_discoverer().await?;
        self.register_discovered_owned(discovered, states.clone())
            .await
    }

    /// Run the internally-set discoverer over the extension roots, without
    /// registering what it returns.
    pub(super) async fn run_discoverer(&self) -> Result<Vec<DiscoveredModule>, ModuleError> {
        // Run discovery outside of any lock, but we need to briefly check
        // that a discoverer is set. We can't hold the discoverer lock across
        // `.await`, so we invoke it through a short-lived critical section
        // instead — we need the discoverer to survive across the await, so
        // the call itself happens while we still hold a read lock but that
        // is a `parking_lot::RwLockReadGuard` which is `Send`. However, we
        // must NOT hold it across `.await`. Workaround: require the
        // discoverer's `discover()` future to be pollable independently.
        //
        // We achieve this by extracting nothing from the discoverer guard —
        // instead we do discovery on a separate dedicated path: the
        // discoverer must provide its own internal sync. In practice we
        // simply call discoverer.discover().await inside the block, but we
        // cannot hold a parking_lot guard across await.
        //
        // Since Box<dyn Discoverer> can't be moved out of the Option under
        // a read lock, we accept a subtle limitation: discovery and
        // set_discoverer are mutually exclusive in time. We hold the
        // discoverer write lock briefly, replace it with None, perform the
        // discovery, then put it back via an RAII guard so the discoverer
        // is restored even if `discover().await` panics during unwind.
        let discoverer_opt = self.discoverer.write().take();
        let guard = DiscovererRestoreGuard {
            slot: &self.discoverer,
            discoverer: discoverer_opt,
        };
        let Some(active_discoverer) = guard.discoverer.as_ref() else {
            return Err(ModuleError::new(
                crate::errors::ErrorCode::NoDiscovererConfigured,
                "No discoverer configured".to_string(),
            ));
        };

        let roots = self.extension_roots.read().clone();
        let discover_result = active_discoverer.discover(&roots).await;
        // Explicit drop restores the discoverer via Drop impl (also runs on
        // panic unwind from the .await above). `active_discoverer` borrow
        // ends here, so the drop is reachable.
        drop(guard);

        discover_result
    }

    /// Return true if a descriptor's schema fields have an acceptable shape (object or null).
    ///
    /// Custom discoverers may return non-object JSON for `input_schema` / `output_schema`
    /// (e.g., a string or number). Calling this before insertion prevents invalid values from
    /// flowing into `schema_cache` and later breaking `export_schema()`.
    pub(super) fn descriptor_schema_shape_is_valid(descriptor: &ModuleDescriptor) -> bool {
        let input_ok = descriptor.input_schema.is_object() || descriptor.input_schema.is_null();
        let output_ok = descriptor.output_schema.is_object() || descriptor.output_schema.is_null();
        input_ok && output_ok
    }

    pub(super) fn check_discovered_dependencies(
        core: &RegistryCore,
        module: &DiscoveredModule,
    ) -> Result<(), ModuleError> {
        for dependency in module
            .descriptor
            .dependencies
            .iter()
            .filter(|dep| !dep.optional)
        {
            let Some(provider) = core.descriptors.get(&dependency.module_id) else {
                return Err(ModuleError::new(
                    crate::errors::ErrorCode::ModuleLoadError,
                    format!(
                        "Required dependency '{}' did not load for '{}'",
                        dependency.module_id, module.name
                    ),
                ));
            };
            let constraint = &dependency.version_constraint;
            if !constraint.is_empty() && !try_matches_version_hint(&provider.version, constraint)? {
                return Err(ModuleError::dependency_version_mismatch(
                    &module.name,
                    &dependency.module_id,
                    constraint,
                    &provider.version,
                ));
            }
        }
        Ok(())
    }

    pub(super) fn notify_discovered_load_failed(&self, name: &str, error: &ModuleError) {
        let callbacks = self.load_failed_callbacks.read().clone();
        for callback in callbacks {
            callback(name, error);
        }
        self.emit_module_load_failed(name, error);
    }

    /// Shared discovery post-processing for `discover()` and `discover_internal()`.
    ///
    /// For each entry: validate the name per `PROTOCOL_SPEC` §2.7, reject
    /// duplicates, run the custom validator, invoke `on_load`, then register
    /// the instance. Returns the count of entries that successfully registered.
    /// Failed entries are logged at `warn`/`error` and skipped; one bad entry
    /// never aborts the batch.
    ///
    /// Uses the same **deferred-publish** pattern as `register_core` (Issue #65):
    /// a module is NOT visible in `core.modules` until its `on_load` succeeds.
    async fn register_discovered(&self, discovered: Vec<DiscoveredModule>) -> usize {
        let batch_ids = discovered.iter().map(|entry| entry.name.clone()).collect();
        self.register_discovered_batch(discovered, &batch_ids, &HashMap::new(), false)
            .await
    }

    #[allow(clippy::too_many_lines)] // sequential per-entry validation gates in a batch loop; splitting further requires passing state and reduces clarity
    pub(super) async fn register_discovered_batch(
        &self,
        discovered: impl IntoIterator<Item = DiscoveredModule>,
        batch_ids: &HashSet<String>,
        states: &HashMap<String, serde_json::Value>,
        async_hooks: bool,
    ) -> usize {
        let mut registered_count = 0usize;
        for dm in discovered {
            // 1. Validate module_id.
            if let Err(e) = validate_module_id(&dm.name, false) {
                tracing::warn!(
                    module_id = %dm.name,
                    error = %e.message,
                    "Discovered module rejected: invalid module_id"
                );
                continue;
            }

            // 1b. Reject the reserved `ephemeral.*` namespace.
            //
            // PROTOCOL_SPEC:424 names "Standard Registry.register() only" as
            // the registration mechanism for `ephemeral.*`. A Discoverer
            // reaching this sink would bypass `warn_if_missing_approval` and
            // the namespace's audit-provenance contract entirely. apcore-python
            // (`registry.py` `_register_discovered`) and apcore-typescript
            // (`registry.ts`) both reject here.
            if is_ephemeral_module_id(&dm.name) {
                tracing::warn!(
                    module_id = %dm.name,
                    "Discovered module rejected: the reserved ephemeral.* namespace \
                     may only be populated via Registry::register()"
                );
                continue;
            }

            // 2. Run custom validator (outside any lock).
            let validator_snapshot = self.validator.read().as_ref().map(Arc::clone);
            if let Some(validator) = validator_snapshot {
                let result = validator.validate(dm.module.as_ref(), Some(&dm.descriptor));
                if !result.valid {
                    tracing::warn!(
                        module_id = %dm.name,
                        errors = ?result.errors,
                        "Custom validator rejected discovered module"
                    );
                    continue;
                }
            }

            // 3. Validate descriptor schema shapes before insertion.
            if !Self::descriptor_schema_shape_is_valid(&dm.descriptor) {
                tracing::warn!(
                    module_id = %dm.name,
                    "Discovered module descriptor has non-object schema shape — skipping"
                );
                continue;
            }

            if dm.module.as_async_lifecycle().is_some() {
                let name = dm.name.clone();
                let result = if async_hooks {
                    self.load_discovered_with_hooks(dm, states.get(&name).cloned(), None)
                        .await
                } else {
                    Err(async_lifecycle::requires_async_registration(&name))
                };
                match result {
                    Ok(()) => registered_count += 1,
                    Err(error) => {
                        tracing::warn!(module_id = name, code = %error.wire_code(), "Discovered module could not load with async hooks");
                    }
                }
                continue;
            }

            // Reserve the ID against the same published state used for
            // conflict and dependency checks. Lock order is core before in_flight.
            let reservation = {
                let core = self.core.read();
                if core.closed {
                    break;
                }
                if core.check_reload_owner(&dm.name, None).is_err() {
                    continue;
                }
                let existing_ids: HashSet<String> = core.modules.keys().cloned().collect();
                match detect_id_conflicts(
                    &dm.name,
                    &existing_ids,
                    RESERVED_WORDS,
                    Some(&core.lowercase_map),
                ) {
                    Some(c) if c.severity == ConflictSeverity::Error => {
                        tracing::warn!(
                            module_id = %dm.name,
                            conflict = %c.message,
                            "Discovered module rejected: id conflict"
                        );
                        continue;
                    }
                    Some(c) => {
                        tracing::warn!(
                            module_id = %dm.name,
                            conflict = %c.message,
                            "Discovered module registered despite warning-level ID conflict"
                        );
                    }
                    None => {}
                }
                if let Err(error) = Self::check_discovered_dependencies(&core, &dm) {
                    drop(core);
                    self.notify_discovered_load_failed(&dm.name, &error);
                    continue;
                }
                let Some(reservation) = self.in_flight.reserve(&dm.name) else {
                    tracing::warn!(
                        module_id = %dm.name,
                        "Discovered module rejected: concurrent registration in progress"
                    );
                    continue;
                };
                for dep in &dm.descriptor.dependencies {
                    if dep.optional
                        && batch_ids.contains(&dep.module_id)
                        && !core.modules.contains_key(&dep.module_id)
                    {
                        tracing::warn!(module_id = %dm.name, dependency_id = %dep.module_id, "Optional dependency did not load");
                    }
                }
                reservation
            };

            // 6. Run on_load WITHOUT any lock held (module NOT yet in core.modules).
            match self.with_callback_scope(|| dm.module.on_load()) {
                Ok(()) => {
                    if let Some(state) = states.get(&dm.name) {
                        self.with_callback_scope(|| {
                            resume_reloaded_module(&dm.name, dm.module.as_ref(), state.clone());
                        });
                    }
                    // Commit: insert into visible maps, remove from in_flight.
                    let published = {
                        let mut core = self.core.write();
                        let published = if core.closed {
                            Err(Self::closed_error())
                        } else {
                            Self::check_discovered_dependencies(&core, &dm)
                        };
                        if published.is_ok() {
                            let schema = serde_json::json!({
                                "input": dm.descriptor.input_schema.clone(),
                                "output": dm.descriptor.output_schema.clone(),
                            });
                            core.schema_cache.insert(dm.name.clone(), schema);
                            core.lowercase_map
                                .insert(dm.name.to_lowercase(), dm.name.clone());
                            core.publish_active_module(
                                &dm.name,
                                Arc::clone(&dm.module),
                                dm.descriptor.clone(),
                            );
                            self.bump_slot_generation(&dm.name, &dm.descriptor.version);
                            core.sources.insert(dm.name.clone(), dm.source.clone());
                        }
                        published
                    };
                    if let Err(error) = published {
                        self.with_callback_scope(|| run_on_unload(&dm.name, dm.module.as_ref()));
                        drop(reservation);
                        self.notify_discovered_load_failed(&dm.name, &error);
                        continue;
                    }

                    drop(reservation);
                    self.notify_callbacks("register", &dm.name, dm.module.as_ref());
                    registered_count += 1;
                }
                Err(e) => {
                    tracing::error!(
                        module_id = %dm.name,
                        error = %e.message,
                        "Discovered module on_load failed; skipping registration"
                    );
                    drop(reservation);
                    // The same two signals `register_core` fires on this branch.
                    // Only the tracing line and the in_flight release were here,
                    // so an on_load failure on the DISCOVERY path was invisible
                    // to both `on_load_failed` callbacks and to subscribers of
                    // `apcore.registry.module_load_failed` — while the identical
                    // failure through the manual `register()` path notified both.
                    // registry-system.md names "discovery-driven paths
                    // (discover(), register_discovered, hot-reload, etc.)"
                    // explicitly (sync finding A-D-005).
                    self.notify_discovered_load_failed(&dm.name, &e);
                }
            }
        }

        registered_count
    }

    /// Set the discoverer.
    pub fn set_discoverer(&self, discoverer: Box<dyn Discoverer>) {
        self.set_discoverer_shared(Arc::from(discoverer));
    }

    /// Install an already-shared discoverer handle.
    ///
    /// The counterpart to [`Self::set_discoverer`] for callers that keep their
    /// own reference — [`ExtensionManager::apply`](crate::extensions::ExtensionManager::apply)
    /// retains its registrations (D-78), so it wires a clone rather than the
    /// only copy.
    pub fn set_discoverer_shared(&self, discoverer: Arc<dyn Discoverer>) {
        *self.discoverer.write() = Some(discoverer);
    }

    /// Set the extension roots passed to `Discoverer::discover()`.
    ///
    /// Aligned with `apcore-python.Registry` (`_extension_roots`) and
    /// `apcore-typescript.Registry` (`_extensionRoots`). Each string is a
    /// filesystem path (or logical namespace) the discoverer should search.
    pub fn set_extension_roots(&self, roots: Vec<String>) {
        *self.extension_roots.write() = roots;
    }

    /// Return a snapshot of the configured extension roots.
    pub fn extension_roots(&self) -> Vec<String> {
        self.extension_roots.read().clone()
    }

    /// Populate the extension roots from a [`Config`], unless they are already set.
    ///
    /// This is the config tier of the precedence apcore-python and
    /// apcore-typescript implement in their `Registry` constructors —
    /// **explicit > config > default**:
    ///
    /// 1. Roots already set by [`Self::set_extension_roots`] win and are left
    ///    alone. That is the explicit tier; an embedder who wired roots by hand
    ///    must never have them overwritten by a config file.
    /// 2. Otherwise `extensions.roots` (multi-root mode) is read, accepting both
    ///    element forms — a bare path string and a `{ root, namespace }` object.
    /// 3. Otherwise `extensions.root` is read, with `./extensions` as default.
    ///
    /// Configured paths are resolved against the project root (§9.2.2).
    ///
    /// Before this existed, `extension_roots` initialised empty and was written
    /// only by `set_extension_roots`, so a client built from a `Config` that set
    /// `extensions.root` handed an empty slice to the discoverer and
    /// `APCore::discover()` returned `Ok(0)` — a silent no-op indistinguishable
    /// from an empty directory.
    pub fn set_extension_roots_from_config(&self, config: &crate::config::Config) {
        if !self.extension_roots.read().is_empty() {
            return;
        }

        if let Some(serde_json::Value::Array(items)) = config.get("extensions.roots") {
            let roots: Vec<String> = items
                .iter()
                .filter_map(|item| match item {
                    serde_json::Value::String(s) => Some(s.as_str()),
                    serde_json::Value::Object(o) => {
                        o.get("root").and_then(serde_json::Value::as_str)
                    }
                    _ => None,
                })
                .filter(|root| !root.is_empty())
                .map(|root| config.resolve_path(root).to_string_lossy().into_owned())
                .collect();
            if !roots.is_empty() {
                *self.extension_roots.write() = roots;
                return;
            }
        }

        if let Some(root) = config.get_path("extensions.root") {
            *self.extension_roots.write() = vec![root.to_string_lossy().into_owned()];
        }
    }
}

#[cfg(test)]
mod extension_roots_from_config_tests {
    use super::Registry;
    use crate::config::Config;

    fn config_from(json: serde_json::Value) -> Config {
        serde_json::from_value(json).expect("config fixture must deserialize")
    }

    fn resolved_roots(config: &Config, names: &[&str]) -> Vec<String> {
        let root = config.project_root();
        names
            .iter()
            .map(|name| root.join(name).to_string_lossy().into_owned())
            .collect()
    }

    #[test]
    fn config_extensions_root_reaches_the_registry() {
        // The #39 case. Before `set_extension_roots_from_config` existed this
        // registry kept an empty root list and `discover()` returned Ok(0).
        let registry = Registry::new();
        assert_eq!(registry.extension_roots(), Vec::<String>::new());

        let config = config_from(serde_json::json!({
            "version": "1.0.0",
            "project": { "name": "demo" },
            "extensions": { "root": "./my-modules" }
        }));
        registry.set_extension_roots_from_config(&config);

        assert_eq!(
            registry.extension_roots(),
            resolved_roots(&config, &["./my-modules"])
        );
    }

    #[test]
    fn default_applies_when_config_declares_nothing() {
        // Consequence 2 of #39: the canonical `./extensions` default never
        // reached Rust, because an empty vec has no fallback. `Config::get`
        // resolves the default tier, so reading through it is enough.
        let registry = Registry::new();
        let config = config_from(serde_json::json!({
            "version": "1.0.0",
            "project": { "name": "demo" }
        }));
        registry.set_extension_roots_from_config(&config);

        assert_eq!(
            registry.extension_roots(),
            resolved_roots(&config, &["./extensions"])
        );
    }

    #[test]
    fn explicit_roots_are_never_overwritten_by_config() {
        // The explicit tier. An embedder who wired roots by hand must keep them.
        let registry = Registry::new();
        registry.set_extension_roots(vec!["./hand-wired".to_string()]);

        let config = config_from(serde_json::json!({
            "version": "1.0.0",
            "project": { "name": "demo" },
            "extensions": { "root": "./from-config" }
        }));
        registry.set_extension_roots_from_config(&config);

        assert_eq!(registry.extension_roots(), vec!["./hand-wired".to_string()]);
    }

    #[test]
    fn multi_root_mode_accepts_both_element_forms() {
        // `extensions.roots` elements are a bare string OR a {root, namespace}
        // object; an implementation that models only one form drops roots.
        let registry = Registry::new();
        let config = config_from(serde_json::json!({
            "version": "1.0.0",
            "project": { "name": "demo" },
            "extensions": { "roots": [
                "./extensions",
                { "root": "./plugins", "namespace": "plugins" }
            ]}
        }));
        registry.set_extension_roots_from_config(&config);

        assert_eq!(
            registry.extension_roots(),
            resolved_roots(&config, &["./extensions", "./plugins"])
        );
    }

    #[test]
    fn multi_root_takes_precedence_over_single_root() {
        let registry = Registry::new();
        let config = config_from(serde_json::json!({
            "version": "1.0.0",
            "project": { "name": "demo" },
            "extensions": { "roots": ["./a", "./b"] }
        }));
        registry.set_extension_roots_from_config(&config);

        assert_eq!(
            registry.extension_roots(),
            resolved_roots(&config, &["./a", "./b"])
        );
    }
}
