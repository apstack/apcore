use std::collections::HashMap;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;

use apcore::acl_provider::AccessDecision;
use apcore::{
    AccessHint, AclProvider, AllowAllAuthorizer, CapabilityQuery,
    CapabilitySearchProvider, Context, Executor, GovernedConfig, Identity, Module,
    ModuleAnnotations, ModuleError, PolicyEvaluationRequest, PolicyEvaluator, PolicyVerdict,
    Registry,
};
use async_trait::async_trait;
use serde_json::{json, Value};

use super::conformance_env;

use super::access_provider::TestAccessProvider;

#[derive(Debug)]
struct DiscoveryAccess {
    case_id: String,
    access_checks: Arc<AtomicUsize>,
}

impl AclProvider for DiscoveryAccess {
    fn as_any(&self) -> &dyn std::any::Any {
        self
    }

    fn check_access(
        &self,
        caller: Option<&str>,
        _target: &str,
        _context: Option<&Context<Value>>,
        _inputs: Option<&Value>,
    ) -> AccessDecision {
        self.access_checks.fetch_add(1, Ordering::Relaxed);
        let access = if self.case_id == "required_context" && caller == Some("worker.reader") {
            "allow"
        } else {
            "deny"
        };
        AccessDecision::new(access, false, None, "fixture decision")
    }

    fn evaluate_visibility(
        &self,
        caller: Option<&str>,
        target: &str,
        frame: Option<&Context<Value>>,
    ) -> Option<AccessHint> {
        let case_id = self.case_id.as_str();
        let visible = match target {
            "demo.echo" => match case_id {
                "unauthorized_role_omits_both_levels"
                | "possible_deny_prevents_disclosure"
                | "argument_only_grant_has_no_authorized_fallback"
                | "module_requires_approval" => false,
                "prospective_nested_context_depth" | "required_context" => {
                    caller == Some("worker.reader")
                        && frame.is_some_and(|ctx| ctx.call_chain.len() == 2)
                }
                "authenticated_role_grant" => frame
                    .and_then(|ctx| ctx.identity.as_ref())
                    .is_some_and(|identity| identity.roles().iter().any(|role| role == "reader")),
                _ => true,
            },
            "demo.review" => matches!(
                case_id,
                "module_requires_approval"
                    | "hide_definite_approval_from_summaries"
                    | "lexical_tag_filter_only_changes_summary"
            ),
            "demo.included" | "demo.skipped" if case_id == "required_context" => {
                caller == Some("worker.reader")
            }
            "demo.hidden" => true,
            _ => false,
        };
        visible.then_some(
            if case_id == "possible_approval_does_not_prevent_proven_visibility" {
                AccessHint::Conditional
            } else {
                AccessHint::Allowed
            },
        )
    }
}

struct DiscoveryModule {
    annotations: ModuleAnnotations,
    description: String,
    tags: Vec<String>,
}

#[async_trait]
impl Module for DiscoveryModule {
    fn description(&self) -> &str {
        &self.description
    }

    fn tags(&self) -> Vec<String> {
        self.tags.clone()
    }

    fn annotations(&self) -> ModuleAnnotations {
        self.annotations.clone()
    }

    fn input_schema(&self) -> Value {
        schema()
    }

    fn output_schema(&self) -> Value {
        schema()
    }

    async fn execute(&self, _: Value, _: &Context<Value>) -> Result<Value, ModuleError> {
        panic!("discovery must not execute a module")
    }
}

fn schema() -> Value {
    json!({"type":"object", "properties":{"message":{"type":"string"}}})
}

struct NeverEvaluate;

#[async_trait]
impl PolicyEvaluator for NeverEvaluate {
    async fn evaluate(&self, _: &PolicyEvaluationRequest) -> Result<PolicyVerdict, ModuleError> {
        panic!("discovery must not call the policy evaluator")
    }
}

fn reader(id: &str, roles: Vec<String>) -> Context<Value> {
    Context::new(Identity::new(
        id.into(),
        "user".into(),
        roles,
        HashMap::new(),
    ))
}

fn register(executor: &Executor, fixture: &Value) {
    let module_id = fixture["module_id"].as_str().unwrap();
    let module = Box::new(DiscoveryModule {
        annotations: ModuleAnnotations {
            discoverable: fixture["discoverable"].as_bool().unwrap_or(true),
            readonly: fixture["readonly"].as_bool().unwrap_or(false),
            requires_approval: fixture["requires_approval"].as_bool().unwrap_or(false),
            ..Default::default()
        },
        description: fixture["description"].as_str().unwrap_or("A tool").into(),
        tags: serde_json::from_value(fixture.get("tags").cloned().unwrap_or(json!([]))).unwrap(),
    });
    executor
        .registry()
        .register_module(module_id, module)
        .unwrap();
}

#[test]
fn test_capability_discovery_conformance() {
    let fixture_path = conformance_env::find_fixtures_root().join("capability_discovery.json");
    let fixture: Value = serde_json::from_slice(&std::fs::read(fixture_path).unwrap()).unwrap();
    for case in fixture["test_cases"].as_array().unwrap() {
        let case_id = case["id"].as_str().unwrap();
        let input = &case["input"];
        let expected = &case["expected"];
        let audit = Arc::new(AtomicUsize::new(0));
        let mut executor = Executor::new_default(Registry::new());
        executor.set_acl(DiscoveryAccess {
            case_id: case_id.to_owned(),
            access_checks: Arc::clone(&audit),
        });
        for module in fixture["driver_contract"]["modules"].as_array().unwrap() {
            register(&executor, module);
        }
        if input["policy_evaluator"].as_bool() == Some(true) {
            executor
                .set_policy_evaluator(Some(Arc::new(NeverEvaluate)))
                .unwrap();
        }
        let mut context = reader(
            "test-user",
            serde_json::from_value(input.get("roles").cloned().unwrap_or(json!([]))).unwrap(),
        );
        if let Some(caller_id) = input["caller_id"].as_str() {
            context.call_chain.push(caller_id.to_owned());
        }
        let options =
            serde_json::from_value(input.get("options").cloned().unwrap_or(json!({}))).unwrap();
        let page = executor.list_callable(Some(&context), options).unwrap();
        let items: Vec<Value> = page
            .items
            .iter()
            .map(|item| {
                assert_eq!(item.version, "1.0.0", "{case_id}");
                let encoded = serde_json::to_value(item).unwrap();
                assert!(encoded.get("input_schema").is_none(), "{case_id}");
                assert!(encoded.get("output_schema").is_none(), "{case_id}");
                json!({"module_id": item.module_id, "access_hint": item.access_hint})
            })
            .collect();
        assert_eq!(json!(items), expected["items"], "{case_id}");
        let definitions = executor.get_callable_definitions(
            &[
                "demo.hidden",
                "demo.echo",
                "demo.review",
                "demo.unknown",
                "demo.echo",
            ],
            Some(&context),
        );
        let names: Vec<_> = definitions
            .iter()
            .map(|definition| {
                assert_eq!(definition.version, "1.0.0", "{case_id}");
                assert_eq!(definition.input_schema, schema(), "{case_id}");
                assert_eq!(definition.output_schema, schema(), "{case_id}");
                &definition.module_id
            })
            .collect();
        let expected_names = expected.get("definitions").cloned().unwrap_or_else(|| {
            json!(items
                .iter()
                .map(|item| &item["module_id"])
                .collect::<Vec<_>>())
        });
        assert_eq!(json!(names), expected_names, "{case_id}");
        assert_eq!(
            json!(audit.load(Ordering::Relaxed)),
            expected["audit_entries"],
            "{case_id}"
        );
    }
}

struct BroadProvider;

impl CapabilitySearchProvider for BroadProvider {
    fn search(&self, _: Option<&str>, visible_ids: &[String]) -> Vec<String> {
        assert_eq!(visible_ids, &["demo.a", "demo.b"]);
        vec![
            "demo.hidden".into(),
            "demo.disabled".into(),
            "demo.b".into(),
            "demo.b".into(),
            "demo.a".into(),
        ]
    }
}

#[test]
fn test_capability_cursor_is_bound_and_rechecks_current_registrations() {
    let executor = Executor::new_default(Registry::new());
    for id in ["demo.a", "demo.b", "demo.disabled"] {
        register(&executor, &json!({"module_id": id}));
    }
    register(
        &executor,
        &json!({"module_id": "demo.hidden", "discoverable": false}),
    );
    executor.registry().disable("demo.disabled").unwrap();
    executor.set_capability_search_provider(Some(Arc::new(BroadProvider)));
    let owner = reader("owner", vec!["reader".into()]);
    let options = CapabilityQuery {
        limit: 1,
        ..Default::default()
    };
    let first = executor
        .list_callable(Some(&owner), options.clone())
        .unwrap();
    assert_eq!(first.items[0].module_id, "demo.b");
    let second = CapabilityQuery {
        cursor: first.next_cursor,
        ..options
    };
    assert!(executor
        .list_callable(
            Some(&reader("intruder", vec!["reader".into()])),
            second.clone()
        )
        .is_err());
    assert!(executor
        .list_callable(
            Some(&reader("owner", vec!["writer".into()])),
            second.clone()
        )
        .is_err());
    executor.registry().disable("demo.a").unwrap();
    let resumed = executor
        .list_callable(Some(&owner), second.clone())
        .unwrap();
    assert_eq!(resumed.items, []);
    executor.set_capability_search_provider(None);
    assert!(executor.list_callable(Some(&owner), second).is_err());
}

#[test]
fn test_scoped_capability_cursor_rejects_new_subject_or_effective_scope() {
    let mut governed = GovernedConfig::default();
    governed.authorizer = Some(Arc::new(AllowAllAuthorizer));
    let executor = Executor::in_memory_governed(Registry::new(), governed);
    for id in ["demo.a", "demo.b"] {
        register(&executor, &json!({"module_id": id}));
    }
    let delegated = |subject, scopes| {
        let root = reader(subject, vec!["eligible".into()])
            .identity
            .unwrap()
            .with_authority(Some(vec!["read".into(), "write".into()]), None)
            .unwrap();
        let actor = reader("shared-actor", vec![]).identity.unwrap();
        Context::new(root.delegate(actor, scopes).unwrap())
    };
    let owner = delegated("subject", vec!["read".into(), "write".into()]);
    let query = CapabilityQuery {
        limit: 1,
        ..Default::default()
    };
    let first = executor.list_callable(Some(&owner), query.clone()).unwrap();
    assert_eq!(first.items[0].module_id, "demo.a");
    assert!(first.next_cursor.is_some());
    let next = CapabilityQuery {
        cursor: first.next_cursor,
        ..query
    };
    for other in [
        delegated("different-subject", vec!["read".into(), "write".into()]),
        delegated("subject", vec!["read".into()]),
    ] {
        assert!(executor.list_callable(Some(&other), next.clone()).is_err());
    }
    let equivalent = delegated(
        "subject",
        vec!["write".into(), "read".into(), "read".into()],
    );
    let last = executor.list_callable(Some(&equivalent), next).unwrap();
    assert_eq!(last.items[0].module_id, "demo.b");
}

#[test]
fn test_capability_descriptors_check_current_version_and_same_version_replacement() {
    let executor = Executor::new_default(Registry::new());
    register(
        &executor,
        &json!({"module_id": "demo.replace", "description": "old metadata"}),
    );
    let old = executor
        .get_callable_descriptor("demo.replace", Some("1.0.0"), None)
        .unwrap();
    assert_eq!(old.description, "old metadata");
    assert!(executor
        .get_callable_descriptor("demo.replace", Some("2.0.0"), None)
        .is_none());
    executor.registry().unregister("demo.replace").unwrap();
    register(
        &executor,
        &json!({"module_id": "demo.replace", "description": "live replacement"}),
    );
    let live = executor
        .get_callable_descriptor("demo.replace", Some("1.0.0"), None)
        .unwrap();
    assert_eq!(live.description, "live replacement");
    assert_eq!(old.description, "old metadata");
}

#[test]
fn test_capability_discovery_fails_closed_without_the_stock_gate() {
    let mut strategy = apcore::builtin_steps::build_standard_strategy();
    strategy.remove("acl_check").unwrap();
    let executor = Executor::with_strategy_default(Registry::new(), strategy);
    register(&executor, &json!({"module_id": "demo.private"}));
    let page = executor
        .list_callable(None, CapabilityQuery::default())
        .unwrap();
    assert_eq!(page.items, []);
    assert!(executor
        .get_callable_descriptor("demo.private", None, None)
        .is_none());
}

#[test]
fn test_scoped_discovery_requires_acl_before_dispatch() {
    use apcore::builtin_steps::{
        BuiltinACLCheck, BuiltinContextCreation, BuiltinExecute, BuiltinModuleLookup,
    };
    let strategy = apcore::ExecutionStrategy::new(
        "late-acl",
        vec![
            Box::new(BuiltinContextCreation),
            Box::new(BuiltinModuleLookup::default()),
            Box::new(BuiltinExecute),
            Box::new(BuiltinACLCheck),
        ],
    )
    .unwrap();
    let mut executor = Executor::with_strategy_default(Registry::new(), strategy);
    executor.set_acl(TestAccessProvider::new("allow", false));
    register(&executor, &json!({"module_id": "demo.private"}));
    let identity = Identity::new("reader".into(), "user".into(), vec![], HashMap::new())
        .with_authority(Some(vec!["read".into()]), None)
        .unwrap();
    let requester = Context::new(identity);
    assert!(executor
        .get_callable_descriptor("demo.private", None, Some(&requester))
        .is_none());
}

#[tokio::test]
async fn test_capability_visibility_requires_context_creation_for_the_target() {
    let mut strategy = apcore::build_standard_strategy();
    strategy.apply_step_overrides(
        "context_creation",
        apcore::pipeline::StepOverrides {
            match_modules: Some(vec!["demo.included".into()]),
            ..Default::default()
        },
    ).unwrap();
    let mut executor = Executor::with_strategy_default(Registry::new(), strategy);
    executor.set_acl(DiscoveryAccess {
        case_id: "required_context".to_owned(),
        access_checks: Arc::new(AtomicUsize::new(0)),
    });
    for module_id in ["demo.included", "demo.skipped"] {
        register(&executor, &json!({"module_id": module_id}));
    }
    let mut parent = reader("requester", vec![]);
    parent.call_chain.push("worker.reader".into());
    let denied = executor
        .call("demo.skipped", json!({}), Some(&parent), None)
        .await
        .unwrap_err();
    assert_eq!(denied.code, apcore::ErrorCode::ACLDenied);

    let page = executor
        .list_callable(Some(&parent), CapabilityQuery::default())
        .unwrap();
    assert_eq!(page.items.len(), 1);
    assert_eq!(page.items[0].module_id, "demo.included");
    assert!(executor
        .get_callable_descriptor("demo.skipped", None, Some(&parent))
        .is_none());
}

#[test]
fn test_capability_hint_tracks_the_legacy_unguarded_approval_profile() {
    let mut executor = Executor::new_default(Registry::new());
    executor.set_acl(TestAccessProvider::new("allow", true));
    executor.set_policy(Some(apcore::ExecutionPolicy::default().with_strict(false)));
    register(
        &executor,
        &json!({"module_id": "demo.approve", "requires_approval": true}),
    );

    let page = executor
        .list_callable(None, CapabilityQuery::default())
        .unwrap();
    assert_eq!(page.items[0].access_hint, apcore::AccessHint::Allowed);

    executor
        .set_policy_evaluator(Some(Arc::new(NeverEvaluate)))
        .unwrap();
    let page = executor
        .list_callable(None, CapabilityQuery::default())
        .unwrap();
    assert_eq!(
        page.items[0].access_hint,
        apcore::AccessHint::RequiresApproval
    );
}
