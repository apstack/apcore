//! Branch 4 (0.35 Core Decoupling + Perception) verification suite.
//!
//! Runs inside `core_profile` so every test executes under BOTH
//! `--no-default-features` and `--all-features`.

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex};

use apcore::registry::ModuleDescriptor;
use apcore::{
    detect_id_conflicts, official_layer_reserved_codes, APCore, AllowAllAuthorizer, ConflictType,
    Context, ErrorCode, ErrorCodeRegistry, GovernedClientOptions, GovernedConfig,
    InMemoryApprovalHandler, InMemoryAuditSink, InMemoryRefResolver, Module, ModuleAnnotations,
    ModuleError, ObservationEvent, ObserverRegistry, OFFICIAL_LAYER_IDS,
};
use async_trait::async_trait;
use serde_json::{json, Value};

#[tokio::test]
async fn default_clients_are_governed_without_implicit_authority() {
    // 0.35 PG-01: local single-principal clients (new / default / in_memory / local)
    // run with local_zero_config=true and audit_disabled=true (no implicit ACL or AuditSink).
    let local_clients = [
        APCore::new(),
        APCore::default(),
        APCore::in_memory(),
        APCore::local(),
    ];
    for client in local_clients {
        let governance = client
            .executor()
            .governed_config()
            .expect("governed default");
        assert!(governance.authorizer.is_none());
        assert!(governance.audit_sink.is_none());
        assert!(governance.local_zero_config);
        assert!(governance.audit_disabled);
        client
            .register("demo.echo", Box::new(EchoModule::new("default")))
            .unwrap();
        let out = client
            .call("demo.echo", json!({}), None, None)
            .await
            .expect("local zero-config client allows local calls");
        assert_eq!(out["tag"], "default");
    }

    // Explicit governed constructors fail closed without an explicit authorizer.
    // (from_options with no authorizer/sink mirrors the Python/TypeScript
    // clients and defaults to local zero-config, audited below.)
    let options_client = APCore::from_options(apcore::APCoreOptions::default());
    let options_governance = options_client
        .executor()
        .governed_config()
        .expect("governed default");
    assert!(options_governance.local_zero_config);
    assert!(options_governance.audit_disabled);

    let governed_clients = [APCore::in_memory_governed(GovernedClientOptions::default())];
    for client in governed_clients {
        let governance = client
            .executor()
            .governed_config()
            .expect("governed default");
        assert!(governance.authorizer.is_none());
        assert!(governance.audit_sink.is_none());
        assert!(!governance.local_zero_config);
        client
            .register("demo.echo", Box::new(EchoModule::new("default")))
            .unwrap();
        assert_eq!(
            client
                .call("demo.echo", json!({}), None, None)
                .await
                .unwrap_err()
                .code,
            ErrorCode::ACLDenied
        );
    }
}

struct EchoModule {
    tag: &'static str,
    input_schema: Value,
    output_schema: Value,
}

impl EchoModule {
    fn new(tag: &'static str) -> Self {
        Self {
            tag,
            input_schema: json!({"type": "object", "properties": {"x": {"type": "integer"}}}),
            output_schema: json!({"type": "object", "properties": {"tag": {"type": "string"}, "x": {"type": "integer"}}}),
        }
    }

    fn descriptor(module_id: &str) -> ModuleDescriptor {
        ModuleDescriptor {
            module_id: module_id.to_string(),
            name: None,
            description: "Echo test module".to_string(),
            documentation: None,
            input_schema: json!({"type": "object", "properties": {"x": {"type": "integer"}}}),
            output_schema: json!({"type": "object", "properties": {"tag": {"type": "string"}, "x": {"type": "integer"}}}),
            version: "1.0.0".to_string(),
            tags: vec![],
            annotations: Some(ModuleAnnotations::default()),
            examples: vec![],
            metadata: HashMap::new(),
            display: None,
            sunset_date: None,
            dependencies: vec![],
            enabled: true,
        }
    }
}

#[async_trait]
impl Module for EchoModule {
    fn description(&self) -> &'static str {
        "Echo test module"
    }

    fn input_schema(&self) -> Value {
        self.input_schema.clone()
    }

    fn output_schema(&self) -> Value {
        self.output_schema.clone()
    }

    async fn execute(
        &self,
        inputs: Value,
        _context: &Context<Value>,
    ) -> Result<Value, ModuleError> {
        Ok(json!({
            "tag": self.tag,
            "x": inputs.get("x").cloned().unwrap_or(json!(0)),
        }))
    }
}

#[test]
fn official_layer_error_code_seam_and_reservations() {
    assert!(OFFICIAL_LAYER_IDS.contains(&"config"));
    assert!(OFFICIAL_LAYER_IDS.contains(&"runtime"));
    assert!(OFFICIAL_LAYER_IDS.contains(&"ops"));
    assert!(OFFICIAL_LAYER_IDS.contains(&"toolkit"));
    assert!(OFFICIAL_LAYER_IDS.contains(&"packs"));
    assert!(OFFICIAL_LAYER_IDS.contains(&"mcp"));
    assert!(OFFICIAL_LAYER_IDS.contains(&"a2a"));
    assert!(OFFICIAL_LAYER_IDS.contains(&"cli"));

    let (mut reg, auth) = ErrorCodeRegistry::with_authority();
    let (_other_reg, other_auth) = ErrorCodeRegistry::with_authority();

    // Unknown layer rejected by host authority.
    assert!(auth.issue("third-party").is_err());

    let packs_token = auth.issue("packs").expect("packs token");
    let config_token = auth.issue("config").expect("config token");
    let foreign_packs_token = other_auth.issue("packs").expect("foreign packs token");

    let reserved_packs = official_layer_reserved_codes("packs").expect("packs codes");
    assert_eq!(reserved_packs.len(), 24);
    assert!(reserved_packs.contains(&"PACK_NOT_FOUND"));
    assert!(reserved_packs.contains(&"PACK_DIGEST_MISMATCH"));
    assert!(reserved_packs.contains(&"PACK_UNSAFE_PATH"));

    let reserved_config = official_layer_reserved_codes("config").expect("config codes");
    assert!(reserved_config.contains(&"CONFIG_KEY_RESTRICTED"));
    assert!(reserved_config.contains(&"CONFIG_INVALID"));

    // Unauthenticated module registration MUST reject all reserved official-layer codes.
    for code in [
        "PACK_NOT_FOUND",
        "PACK_DIGEST_MISMATCH",
        "CONFIG_KEY_RESTRICTED",
    ] {
        let codes: HashSet<String> = [code.to_string()].into_iter().collect();
        let err = reg
            .register("user.mod", &codes)
            .expect_err("reserved official code must be rejected");
        assert_eq!(err.code, ErrorCode::ErrorCodeCollision);
    }

    // Wrong token for layer is rejected.
    let packs_codes: HashSet<String> = ["PACK_NOT_FOUND".to_string(), "PACK_REVOKED".to_string()]
        .into_iter()
        .collect();
    let wrong_tok = reg
        .register_official_layer(&config_token, "packs", &packs_codes, None)
        .expect_err("mismatched token must fail");
    assert_eq!(wrong_tok.code, ErrorCode::ErrorCodeCollision);

    // Token minted by another registry's authority MUST be rejected.
    let foreign_err = reg
        .register_official_layer(&foreign_packs_token, "packs", &packs_codes, None)
        .expect_err("foreign authority token must fail");
    assert_eq!(foreign_err.code, ErrorCode::ErrorCodeCollision);

    // Code not reserved for that layer is rejected.
    let non_reserved: HashSet<String> = ["MYAPP_RANDOM".to_string()].into_iter().collect();
    let bad_code = reg
        .register_official_layer(&packs_token, "packs", &non_reserved, None)
        .expect_err("non-reserved code must fail");
    assert_eq!(bad_code.code, ErrorCode::ErrorCodeCollision);

    // Authorized registration with recovery metadata succeeds and is idempotent.
    let mut meta = HashMap::new();
    meta.insert(
        "PACK_NOT_FOUND".to_string(),
        json!({"retryable": false, "user_fixable": true}),
    );
    meta.insert(
        "PACK_REVOKED".to_string(),
        json!({"retryable": false, "user_fixable": false}),
    );
    reg.register_official_layer(&packs_token, "packs", &packs_codes, Some(&meta))
        .expect("authorized registration succeeds");
    assert!(reg.all_codes().contains("PACK_NOT_FOUND"));
    assert_eq!(
        reg.recovery_metadata("PACK_NOT_FOUND"),
        Some(&json!({"retryable": false, "user_fixable": true}))
    );

    // Idempotent re-registration with identical metadata succeeds.
    reg.register_official_layer(&packs_token, "packs", &packs_codes, Some(&meta))
        .expect("idempotent registration succeeds");

    // Conflicting metadata is rejected.
    let mut conflicting = HashMap::new();
    conflicting.insert(
        "PACK_NOT_FOUND".to_string(),
        json!({"retryable": true, "user_fixable": true}),
    );
    let conflict_err = reg
        .register_official_layer(&packs_token, "packs", &packs_codes, Some(&conflicting))
        .expect_err("conflicting metadata must fail");
    assert_eq!(conflict_err.code, ErrorCode::ErrorCodeCollision);

    // Normal third-party error codes remain allowed.
    let custom: HashSet<String> = ["BILLING_OVERDRAFT".to_string()].into_iter().collect();
    reg.register("billing.charge", &custom)
        .expect("custom code allowed");
}

#[test]
fn validation_conflict_fold_and_redaction_relocation() {
    let existing: HashSet<String> = ["math.add".to_string()].into_iter().collect();

    let conflict =
        detect_id_conflicts("math.add", &existing, &[], None).expect("duplicate detected");
    assert_eq!(conflict.conflict_type, ConflictType::DuplicateId);

    // Redaction lives in Core utils::redaction (and compatibility re-export in observability::redaction).
    let cfg = apcore::RedactionConfig::default();
    let cfg_via_utils = apcore::utils::redaction::RedactionConfig::default();
    assert_eq!(cfg.replacement(), cfg_via_utils.replacement());
}

#[test]
fn in_memory_ref_resolver_resolves_local_and_document_refs() {
    let mut docs = HashMap::new();
    docs.insert(
        "common.json".to_string(),
        json!({
            "$defs": {
                "Id": {"type": "string", "minLength": 1}
            }
        }),
    );
    let resolver = InMemoryRefResolver::new(docs, 16);

    let schema = json!({
        "$defs": {
            "LocalCount": {"type": "integer", "minimum": 0}
        },
        "type": "object",
        "properties": {
            "id": {"$ref": "common.json#/$defs/Id", "description": "entity id"},
            "count": {"$ref": "#/$defs/LocalCount"}
        }
    });

    let expanded = resolver.resolve(&schema).expect("in-memory ref resolution");
    assert_eq!(expanded["properties"]["id"]["type"], json!("string"));
    assert_eq!(
        expanded["properties"]["id"]["description"],
        json!("entity id")
    );
    assert_eq!(expanded["properties"]["count"]["type"], json!("integer"));

    // Circular ref is rejected cleanly.
    let circular = json!({
        "$defs": {
            "Node": {"$ref": "#/$defs/Node"}
        },
        "$ref": "#/$defs/Node"
    });
    let err = resolver
        .resolve(&circular)
        .expect_err("circular ref must fail");
    assert_eq!(err.code, ErrorCode::SchemaCircularRef);

    // Unknown external ref is rejected without touching the filesystem.
    let missing = json!({"$ref": "does_not_exist.json#/$defs/X"});
    let err = resolver
        .resolve(&missing)
        .expect_err("missing ref must fail");
    assert_eq!(err.code, ErrorCode::SchemaNotFound);
}

#[test]
fn in_memory_ref_resolver_preserves_siblings_and_rejects_external_recursion() {
    // Cross-document same local pointer MUST NOT trigger false cycle detection.
    let mut cross_docs = HashMap::new();
    cross_docs.insert(
        "doc1.json".to_string(),
        json!({
            "$defs": {
                "Item": {"type": "object", "properties": {"next": {"$ref": "doc2.json#/$defs/Item"}}}
            }
        }),
    );
    cross_docs.insert(
        "doc2.json".to_string(),
        json!({
            "$defs": {
                "Item": {"$ref": "#/$defs/Leaf"},
                "Leaf": {"type": "string"}
            }
        }),
    );
    let cross_resolver = InMemoryRefResolver::new(cross_docs, 16);
    let cross_expanded = cross_resolver
        .resolve(&json!({"$ref": "doc1.json#/$defs/Item"}))
        .expect("cross-document same local pointer resolves");
    assert_eq!(
        cross_expanded,
        json!({"type": "object", "properties": {"next": {"type": "string"}}})
    );

    // Root $ref resolving to boolean schema false MUST return boolean directly,
    // and boolean `true` with sibling assertions preserves siblings per Draft 2020-12.
    let bool_expanded = cross_resolver
        .resolve(&json!({"$defs": {"Never": false}, "$ref": "#/$defs/Never"}))
        .expect("boolean schema ref resolves");
    assert_eq!(bool_expanded, json!(false));

    let sib_true = cross_resolver
        .resolve(&json!({"$defs": {"Any": true}, "$ref": "#/$defs/Any", "type": "string"}))
        .expect("true ref with siblings preserves siblings");
    assert_eq!(sib_true, json!({"$defs": {"Any": true}, "type": "string"}));

    let sib_false = cross_resolver
        .resolve(&json!({"$defs": {"Never": false}, "$ref": "#/$defs/Never", "type": "string"}))
        .expect("false ref with siblings stays false");
    assert_eq!(sib_false, json!(false));

    // Colliding sibling assertions MUST NOT overwrite referenced assertions (Draft 2020-12 §8.2.3.1).
    let sib_collision = cross_resolver
        .resolve(
            &json!({"$defs": {"Min10": {"minimum": 10}}, "$ref": "#/$defs/Min10", "minimum": 0}),
        )
        .expect("colliding sibling assertions preserved via allOf");
    assert_eq!(
        sib_collision,
        json!({"$defs": {"Min10": {"minimum": 10}}, "allOf": [{"minimum": 10}, {"minimum": 0}]})
    );

    // Draft 2020-12 §11: unevaluatedProperties / unevaluatedItems and annotations stay adjacent to allOf.
    let uneval_props = cross_resolver
        .resolve(&json!({
            "$defs": {"HasA": {"type": "object", "properties": {"a": {"type": "integer"}}}},
            "$ref": "#/$defs/HasA",
            "title": "Example",
            "unevaluatedProperties": false
        }))
        .expect("unevaluatedProperties preserved on outer object");
    assert_eq!(uneval_props["title"], json!("Example"));
    assert_eq!(uneval_props["unevaluatedProperties"], json!(false));
    assert_eq!(
        uneval_props["allOf"],
        json!([{"type": "object", "properties": {"a": {"type": "integer"}}}])
    );

    let uneval_items = cross_resolver
        .resolve(&json!({
            "$defs": {"Tuple1": {"type": "array", "prefixItems": [{"type": "integer"}]}},
            "$ref": "#/$defs/Tuple1",
            "unevaluatedItems": false
        }))
        .expect("unevaluatedItems preserved on outer object");
    assert_eq!(uneval_items["unevaluatedItems"], json!(false));
    assert_eq!(
        uneval_items["allOf"],
        json!([{"type": "array", "prefixItems": [{"type": "integer"}]}])
    );

    // External recursive schema cannot silently rebind `#` to caller's root.
    let mut ext_docs = HashMap::new();
    ext_docs.insert(
        "tree.json".to_string(),
        json!({
            "$defs": {
                "Node": {"type": "object", "properties": {"child": {"$ref": "#/$defs/Node"}}}
            }
        }),
    );
    let ext_resolver = InMemoryRefResolver::new(ext_docs, 16);
    let ext_err = ext_resolver
        .resolve(&json!({"$ref": "tree.json#/$defs/Node"}))
        .expect_err("external recursive ref must raise SchemaCircularRef");
    assert_eq!(ext_err.code, ErrorCode::SchemaCircularRef);
}

#[tokio::test]
async fn pure_memory_governed_client_observers_and_atomic_replace() {
    let audit = Arc::new(InMemoryAuditSink::new(true, None));
    let approval = Arc::new(InMemoryApprovalHandler::new("approved"));
    let mut governed = GovernedConfig::default();
    governed.authorizer = Some(Arc::new(AllowAllAuthorizer));
    governed.audit_sink = Some(audit.clone());
    governed.approval_handler = Some(approval);

    let client = APCore::in_memory_governed(GovernedClientOptions {
        registry: None,
        governed_config: governed,
    });

    let reg_events: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
    let reg_events_cb = Arc::clone(&reg_events);
    let reg_obs_id = client
        .registry()
        .add_observer(Arc::new(move |ev: &ObservationEvent| {
            reg_events_cb.lock().unwrap().push(ev.event_type.clone());
        }));

    let exec_events: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
    let exec_events_cb = Arc::clone(&exec_events);
    let exec_obs_id = client
        .executor()
        .add_observer(Arc::new(move |ev: &ObservationEvent| {
            exec_events_cb.lock().unwrap().push(ev.event_type.clone());
        }));

    client
        .registry()
        .register(
            "demo.echo",
            Box::new(EchoModule::new("v1")),
            EchoModule::descriptor("demo.echo"),
        )
        .expect("register v1");

    let out1 = client
        .call("demo.echo", json!({"x": 7}), None, None)
        .await
        .expect("call v1");
    assert_eq!(out1, json!({"tag": "v1", "x": 7}));

    // Atomic in-memory replace updates implementation and bumps generation.
    let gen_after_replace = client
        .registry()
        .replace("demo.echo", EchoModule::new("v2"), None)
        .expect("replace v2");
    assert!(gen_after_replace.generation >= 2);

    let out2 = client
        .call("demo.echo", json!({"x": 8}), None, None)
        .await
        .expect("call v2");
    assert_eq!(out2, json!({"tag": "v2", "x": 8}));

    let disabled = client
        .registry()
        .disable_slot("demo.echo", None)
        .expect("disable");
    assert!(disabled.generation > gen_after_replace.generation);

    let disabled_err = client
        .call("demo.echo", json!({"x": 9}), None, None)
        .await
        .expect_err("disabled module must fail");
    assert_eq!(disabled_err.code, ErrorCode::ModuleDisabled);

    let enabled = client
        .registry()
        .enable_slot("demo.echo", None)
        .expect("enable");
    assert!(enabled.generation > disabled.generation);

    let out3 = client
        .call("demo.echo", json!({"x": 10}), None, None)
        .await
        .expect("call after re-enable");
    assert_eq!(out3, json!({"tag": "v2", "x": 10}));

    assert!(client
        .registry()
        .unregister("demo.echo")
        .expect("unregister"));

    // Observers received lifecycle and execution events without EventEmitter / observability.
    let recorded_reg = reg_events.lock().unwrap().clone();
    assert!(recorded_reg.contains(&"registry.register".to_string()));
    assert!(recorded_reg.contains(&"registry.replaced".to_string()));
    assert!(recorded_reg.contains(&"registry.disabled".to_string()));
    assert!(recorded_reg.contains(&"registry.enabled".to_string()));
    assert!(recorded_reg.contains(&"registry.unregister".to_string()));

    let recorded_exec = exec_events.lock().unwrap().clone();
    assert!(
        recorded_exec.contains(&"executor.call_completed".to_string()),
        "expected executor.call_completed event, got {recorded_exec:?}"
    );
    assert!(
        recorded_exec.contains(&"executor.call_failed".to_string()),
        "expected executor.call_failed event, got {recorded_exec:?}"
    );

    assert!(client.registry().remove_observer(reg_obs_id));
    assert!(client.executor().remove_observer(exec_obs_id));
    assert!(!audit.records().is_empty());
}

#[tokio::test]
async fn shutdown_does_not_wait_for_an_unowned_reload_reservation() {
    let client = APCore::new();
    let module_id = "demo.echo";
    client
        .register(module_id, Box::new(EchoModule::new("installed")))
        .unwrap();
    let reservation = client.registry().begin_reload(module_id, None).unwrap();
    let shutdown = client.start_shutdown(None).unwrap();
    let report = tokio::time::timeout(std::time::Duration::from_secs(1), shutdown.wait(None))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(report.status, apcore::LifecycleStatus::Completed);
    client.registry().abort_reload(reservation);
}

#[tokio::test]
async fn shutdown_rejects_new_slot_reload_reservations() {
    let client = APCore::new();
    let registry = client.registry();
    let module_id = "demo.echo";
    client
        .register(module_id, Box::new(EchoModule::new("installed")))
        .unwrap();
    let previous = registry.current_generation_handle(module_id, None).unwrap();

    let lease = registry.acquire_generation_lease(&previous, None).unwrap();
    let reservation = registry.begin_reload(module_id, None).unwrap();
    let operation = client.start_shutdown(None).unwrap();
    let error = registry.begin_reload(module_id, None).unwrap_err();
    assert_eq!(error.code, ErrorCode::ModuleReloadConflict);
    assert_eq!(
        registry.close_admissions(&reservation).unwrap_err().code,
        ErrorCode::ModuleReloadConflict
    );
    assert!(!registry.admissions_open(&previous));
    assert_eq!(
        registry.current_generation_handle(module_id, None).unwrap(),
        previous
    );
    drop(lease);
    operation.wait(None).await.unwrap();
}

#[tokio::test]
async fn shutdown_rejects_late_slot_replacement_without_publication() {
    struct ClosingCandidate(Arc<APCore>);

    #[async_trait]
    impl Module for ClosingCandidate {
        fn input_schema(&self) -> Value {
            self.0.start_shutdown(None).unwrap();
            json!({"type": "object"})
        }

        fn output_schema(&self) -> Value {
            json!({"type": "object"})
        }

        fn description(&self) -> &'static str {
            "Candidate that starts shutdown during validation"
        }

        async fn execute(&self, _: Value, _: &Context<Value>) -> Result<Value, ModuleError> {
            unreachable!("a rejected candidate cannot be invoked")
        }
    }

    let client = Arc::new(APCore::new());
    let registry = client.registry();
    let module_id = "demo.echo";
    client
        .register(module_id, Box::new(EchoModule::new("installed")))
        .unwrap();
    let (original, _, previous) = registry.resolve_slot_snapshot(module_id, None).unwrap();
    let lease = registry.acquire_generation_lease(&previous, None).unwrap();
    let reservation = registry.begin_reload(module_id, None).unwrap();
    registry.close_admissions(&reservation).unwrap();
    let published = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let observer_published = Arc::clone(&published);
    registry.add_observer(Arc::new(move |event: &ObservationEvent| {
        if event.event_type == "registry.replaced" {
            observer_published.store(true, std::sync::atomic::Ordering::Relaxed);
        }
    }));

    let error = registry
        .commit_replace(
            reservation.clone(),
            Arc::new(ClosingCandidate(Arc::clone(&client))),
        )
        .unwrap_err();
    assert_eq!(error.code, ErrorCode::ModuleReloadConflict);
    let (active, _, current) = registry.resolve_slot_snapshot(module_id, None).unwrap();
    assert!(Arc::ptr_eq(&active, &original));
    assert_eq!(current, previous);
    assert!(!published.load(std::sync::atomic::Ordering::Relaxed));

    registry.abort_reload(reservation);
    assert!(!registry.admissions_open(&previous));
    drop(lease);
    client
        .start_shutdown(None)
        .unwrap()
        .wait(None)
        .await
        .unwrap();
}

#[test]
fn observer_remove_drops_outside_lock_without_deadlock() {
    struct ReentrantDrop(ObserverRegistry);
    impl Drop for ReentrantDrop {
        fn drop(&mut self) {
            let _ = self.0.count();
        }
    }

    let obs_reg = ObserverRegistry::new();
    let guard = ReentrantDrop(obs_reg.clone());
    let handle = obs_reg.add(Arc::new(move |_| {
        let _ = &guard;
    }));
    assert!(obs_reg.remove(handle));
}
