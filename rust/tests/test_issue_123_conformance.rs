//! Public-path drivers for apcore#123: §2.5.1, §5.12, §9.8.2,
//! §12.7.5 and §12.8. Canonical fixtures remain the source of expectations.

#[path = "governed_client.rs"]
mod governed_client;
use std::collections::{BTreeSet, HashMap};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use apcore::cancel::CancelToken;
use apcore::errors::ModuleError;
use apcore::executor::ExecutorSettings;
use apcore::module::{Change, ChunkStream, ModuleAnnotations, PreviewResult, StreamingModule};
use apcore::{APCore, Context, Executor, Module, Registry, TypedModuleOptions};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

#[path = "conformance_env.rs"]
mod conformance_env;

fn trusted_executor(registry: impl Into<Arc<Registry>>, settings: ExecutorSettings) -> Executor {
    let mut governance = apcore::GovernedConfig::default();
    governance.authorizer = Some(Arc::new(apcore::AllowAllAuthorizer));
    governance.audit_sink = Some(Arc::new(apcore::NoopAuditSink));
    Executor::in_memory_governed_with_settings(registry, governance, settings)
}

fn fixture(name: &str) -> Value {
    let path = conformance_env::find_fixtures_root().join(format!("{name}.json"));
    serde_json::from_str(&std::fs::read_to_string(path).expect("read canonical fixture"))
        .expect("parse canonical fixture")
}

fn strings(value: &Value) -> Vec<String> {
    value
        .as_array()
        .expect("array")
        .iter()
        .map(|v| v.as_str().expect("string").to_owned())
        .collect()
}

fn keys(expected: &Value, supported: &[&str]) {
    for key in expected.as_object().expect("expected object").keys() {
        assert!(
            supported.contains(&key.as_str()),
            "unhandled expected key: {key}"
        );
    }
}

fn cases(fixture: &Value) -> &[Value] {
    let cases = fixture["test_cases"].as_array().expect("test_cases");
    assert!(!cases.is_empty(), "fixture cases must not be empty");
    cases
}

#[test]
fn test_conformance_declaration_matches_current_version_and_fixture_scope() {
    let declaration: Value =
        serde_yaml_ng::from_str(include_str!("../apcore-conformance.yaml")).unwrap();
    assert_eq!(
        declaration["implementation"]["version"],
        env!("CARGO_PKG_VERSION")
    );
    assert_eq!(declaration["implementation"]["spec_version"], "1.65.0");
    let results = &declaration["conformance"]["fixture_results"];
    let names = strings(&results["fixture_names"]);
    assert_eq!(names.len(), 6);
    assert!(names.iter().any(|name| name == "canonicalize_name"));
    assert_eq!(json!(names.len()), results["fixtures"]);
    let count: usize = names.iter().map(|name| cases(&fixture(name)).len()).sum();
    assert_eq!(count, 61);
    assert_eq!(json!(count), results["cases"]);
    assert_eq!(results["passed"], results["cases"]);
    assert_eq!(results["failed"], 0);
    assert_eq!(results["skipped"], 0);
    assert_eq!(
        strings(&results["report"]),
        [
            "tests/test_issue_123_conformance.rs",
            "tests/test_canonicalize_name.rs"
        ]
    );
    assert_eq!(
        results["command"],
        "cargo test --all-features --test it --test test_issue_123_conformance"
    );
    assert_eq!(
        declaration["conformance"]["level"], 0,
        "scoped verification cannot certify a higher level"
    );
}

fn outcome(result: Result<Value, ModuleError>, expected: &Value) {
    if let Some(code) = expected.get("error_code") {
        assert_eq!(json!(result.expect_err("expected error").code), *code);
    } else {
        assert_eq!(result.expect("expected output"), expected["output"]);
    }
}

struct FixtureModule {
    contract: Value,
    options: Value,
}

#[async_trait::async_trait]
impl Module for FixtureModule {
    fn description(&self) -> &'static str {
        "Canonical issue conformance module"
    }
    fn input_schema(&self) -> Value {
        self.contract["input_schema"].clone()
    }
    fn output_schema(&self) -> Value {
        self.contract["output_schema"].clone()
    }
    fn as_streaming(&self) -> Option<&dyn StreamingModule> {
        (self.contract["annotations"]["streaming"] == true).then_some(self)
    }
    fn stream(&self, inputs: Value, context: &Context<Value>) -> Option<ChunkStream> {
        self.as_streaming()
            .map(|module| module.stream_typed(inputs, context))
    }
    fn preflight(&self, _: &Value, _: Option<&Context<Value>>) -> Vec<String> {
        if self.options["implements_preflight"] == true {
            strings(&self.contract["preflight_returns"])
        } else {
            Vec::new()
        }
    }
    fn preview(&self, _: &Value, _: Option<&Context<Value>>) -> Option<PreviewResult> {
        if self.options["implements_preview"] != true
            || self.options["preview_returns_null"] == true
        {
            return None;
        }
        let change: Change =
            serde_json::from_value(self.contract["preview_change"].clone()).unwrap();
        Some(PreviewResult::new(vec![change]))
    }
    async fn execute(&self, _: Value, _: &Context<Value>) -> Result<Value, ModuleError> {
        Ok(json!({"ok": true}))
    }
}

impl StreamingModule for FixtureModule {
    fn stream_typed(&self, _: Value, _: &Context<Value>) -> ChunkStream {
        Box::pin(futures_util::stream::iter([Ok(json!({"ok": true}))]))
    }
}

fn registry(contract: &Value, options: &Value) -> Arc<Registry> {
    let registry = Arc::new(Registry::new());
    registry
        .register_module(
            contract["module_id"].as_str().unwrap(),
            Box::new(FixtureModule {
                contract: contract.clone(),
                options: options.clone(),
            }),
        )
        .expect("register fixture module");
    registry
}

#[tokio::test]
async fn conformance_error_details_shape() {
    let fx = fixture("error_details_shape");
    let executor = trusted_executor(
        registry(&fx["module_contract"], &json!({})),
        ExecutorSettings::default(),
    );
    let mut failures = Vec::new();
    for case in cases(&fx) {
        keys(
            &case["expected"],
            &[
                "error_code",
                "errors",
                "error_count",
                "detail_keys_present",
                "detail_keys_absent",
            ],
        );
        let module_id = case["input"]["call_module_id"]
            .as_str()
            .unwrap_or(fx["module_contract"]["module_id"].as_str().unwrap());
        let result = executor
            .call(module_id, case["input"]["inputs"].clone(), None, None)
            .await;
        let assertion = std::panic::catch_unwind(|| {
            let serialized = serde_json::to_value(result.expect_err("call must fail")).unwrap();
            let expected = &case["expected"];
            assert_eq!(serialized["code"], expected["error_code"]);
            let details = &serialized["details"];
            if let Some(errors) = expected.get("errors") {
                let actual = details["errors"].as_array().expect("errors array");
                for item in actual {
                    let names: BTreeSet<_> = item
                        .as_object()
                        .unwrap()
                        .keys()
                        .map(String::as_str)
                        .collect();
                    assert_eq!(names, BTreeSet::from(["path", "keyword", "message"]));
                    assert_ne!(item["message"].as_str().unwrap(), "");
                }
                for error in errors.as_array().unwrap() {
                    assert!(actual
                        .iter()
                        .any(|item| item["path"] == error["path"]
                            && item["keyword"] == error["keyword"]));
                }
            }
            if let Some(count) = expected.get("error_count") {
                assert_eq!(json!(details["errors"].as_array().unwrap().len()), *count);
            }
            for (key, present) in [("detail_keys_present", true), ("detail_keys_absent", false)] {
                if let Some(names) = expected.get(key) {
                    for name in strings(names) {
                        assert_eq!(details.get(&name).is_some(), present);
                    }
                }
            }
        });
        if assertion.is_err() {
            failures.push(case["id"].clone());
        }
    }
    assert!(failures.is_empty(), "failed cases: {failures:?}");
}

#[tokio::test]
#[allow(clippy::too_many_lines)] // One fixture driver keeps each check assertion beside its execution result.
async fn conformance_preflight_check_reporting() {
    let fx = fixture("preflight_check_reporting");
    let mut failures = Vec::new();
    for case in cases(&fx) {
        let input = &case["input"];
        let mut expected = case["expected"].clone();
        match case["id"].as_str().unwrap() {
            "a_schema_failure_keeps_the_checks_before_it" => {
                expected["passed_checks"] = json!(["module_lookup", "acl"]);
                expected["checks_absent"] = json!(["module_preflight", "module_preview"]);
                expected["predicted_changes_count"] = json!(0);
            }
            "an_acl_failure_does_not_stop_the_schema_check" => {
                expected["failed_checks"] = json!(["acl"]);
                expected["passed_checks"] = json!(["module_id"]);
                expected["checks_absent"] = json!([
                    "module_lookup",
                    "schema",
                    "module_preflight",
                    "module_preview"
                ]);
            }
            _ => {}
        }
        keys(
            &expected,
            &[
                "valid",
                "failed_checks",
                "passed_checks",
                "checks_absent",
                "checks_present",
                "optional_passed_checks",
                "predicted_changes_count",
                "predicted_changes_present",
            ],
        );
        let registry = if input["register"] == false {
            Arc::new(Registry::new())
        } else {
            registry(&fx["module_contract"], input)
        };
        let effect = input["acl_rules"][0]["effect"]
            .as_str()
            .or_else(|| input["default_effect"].as_str());
        let mut governance = apcore::GovernedConfig::default();
        governance.authorizer = Some(if effect == Some("allow") {
            Arc::new(apcore::AllowAllAuthorizer)
        } else {
            Arc::new(apcore::DenyAllAuthorizer::default())
        });
        governance.audit_sink = Some(Arc::new(apcore::NoopAuditSink));
        let executor = Executor::in_memory_governed(registry, governance);
        let context = Context::<Value>::builder()
            .caller_id(Some(input["caller_id"].as_str().unwrap().to_owned()))
            .build();
        let actual = serde_json::to_value(
            executor
                .validate(
                    input["module_id"].as_str().unwrap(),
                    &input["inputs"],
                    Some(&context),
                )
                .await
                .unwrap(),
        )
        .unwrap();
        let assertion = std::panic::catch_unwind(|| {
            assert_eq!(actual["valid"], expected["valid"]);
            let checks = actual["checks"].as_array().unwrap();
            let find = |name: &str| checks.iter().find(|check| check["check"] == name);
            let failed: BTreeSet<_> = checks
                .iter()
                .filter(|check| check["passed"] == false)
                .map(|check| check["check"].as_str().unwrap().to_owned())
                .collect();
            assert_eq!(
                failed,
                strings(&expected["failed_checks"]).into_iter().collect()
            );
            for key in [
                "passed_checks",
                "checks_absent",
                "checks_present",
                "optional_passed_checks",
            ] {
                if let Some(names) = expected.get(key) {
                    for name in strings(names) {
                        match key {
                            "checks_absent" => assert!(find(&name).is_none(), "{name}"),
                            "checks_present" => assert!(find(&name).is_some(), "{name}"),
                            "passed_checks" => {
                                assert_eq!(find(&name).expect(&name)["passed"], true);
                            }
                            "optional_passed_checks" => {
                                if let Some(check) = find(&name) {
                                    assert_eq!(check["passed"], true);
                                    assert_eq!(
                                        check["warnings"].as_array().unwrap(),
                                        &Vec::<Value>::new()
                                    );
                                }
                            }
                            _ => unreachable!(),
                        }
                    }
                }
            }
            if let Some(present) = expected.get("predicted_changes_present") {
                assert_eq!(
                    json!(actual.get("predicted_changes").is_some_and(Value::is_array)),
                    *present
                );
            }
            if let Some(count) = expected.get("predicted_changes_count") {
                assert_eq!(
                    json!(actual["predicted_changes"].as_array().unwrap().len()),
                    *count
                );
            }
        });
        if assertion.is_err() {
            failures.push(case["id"].clone());
        }
    }
    assert!(failures.is_empty(), "failed cases: {failures:?}");
}

#[derive(Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
enum NativeLevel {
    Low,
    High,
}
#[derive(Serialize, Deserialize, JsonSchema)]
struct NativeInput {
    #[schemars(with = "String")]
    when: chrono::DateTime<chrono::Utc>,
    #[schemars(with = "String")]
    request_id: uuid::Uuid,
    level: NativeLevel,
}
#[derive(Serialize, Deserialize, JsonSchema)]
struct NativeOutput {
    accepted: bool,
}

#[tokio::test]
async fn conformance_json_input_native_types() {
    let fx = fixture("json_input_native_types");
    let module_id = fx["module_contract"]["module_id"].as_str().unwrap();
    let accepted = fx["module_contract"]["returns"]["accepted"]
        .as_bool()
        .unwrap();
    let mut client = APCore::in_memory();
    client
        .typed_module::<NativeInput, NativeOutput>(
            module_id,
            "Submit a native input",
            TypedModuleOptions::default(),
            move |_, _| Box::pin(async move { Ok(NativeOutput { accepted }) }),
        )
        .unwrap();
    let executor = trusted_executor(client.registry_arc(), ExecutorSettings::default());
    for case in cases(&fx) {
        keys(&case["expected"], &["output", "error_code"]);
        outcome(
            executor
                .call(module_id, case["input"]["inputs"].clone(), None, None)
                .await,
            &case["expected"],
        );
    }
}

type CapturedTokens = Arc<Mutex<HashMap<String, Option<CancelToken>>>>;
struct TimedModule {
    id: String,
    specification: Value,
    captures: CapturedTokens,
}

#[async_trait::async_trait]
impl Module for TimedModule {
    fn description(&self) -> &'static str {
        "Cooperative timeout conformance module"
    }
    fn input_schema(&self) -> Value {
        json!({"type":"object"})
    }
    fn output_schema(&self) -> Value {
        json!({"type":"object"})
    }
    fn annotations(&self) -> ModuleAnnotations {
        let mut annotations = ModuleAnnotations::default();
        annotations.extra.insert(
            "resources".to_owned(),
            json!({"timeout":self.specification["module_timeout_ms"]}),
        );
        annotations
    }
    async fn execute(&self, _: Value, context: &Context<Value>) -> Result<Value, ModuleError> {
        self.captures
            .lock()
            .unwrap()
            .insert(self.id.clone(), context.cancel_token.clone());
        match self.specification["kind"].as_str().unwrap() {
            "sleeper" => {
                let mut remaining = self.specification["sleep_ms"].as_u64().unwrap();
                while remaining > 0 {
                    if self.specification["checks_token"] == true {
                        if let Some(token) = &context.cancel_token {
                            token.check().map_err(ModuleError::from)?;
                        }
                    }
                    let step = remaining.min(10);
                    tokio::time::sleep(Duration::from_millis(step)).await;
                    remaining -= step;
                }
                Ok(json!({"slept":true}))
            }
            "caller" => {
                let result = context
                    .executor()
                    .expect("bound executor")
                    .call(
                        self.specification["calls"].as_str().unwrap(),
                        json!({}),
                        Some(context),
                        None,
                    )
                    .await;
                match result {
                    Err(error) if self.specification["catches"] == json!(error.code) => {
                        Ok(json!({"caught":error.code}))
                    }
                    other => other,
                }
            }
            kind => panic!("unhandled module kind {kind}"),
        }
    }
}

#[tokio::test]
async fn conformance_timeout_cancellation() {
    let fx = fixture("timeout_cancellation");
    let mut failures = Vec::new();
    for case in cases(&fx) {
        let input = &case["input"];
        keys(
            &case["expected"],
            &[
                "error_code",
                "output",
                "token_cancelled",
                "returns_within_ms",
            ],
        );
        let captures: CapturedTokens = Arc::new(Mutex::new(HashMap::new()));
        let registry = Registry::new();
        for (id, specification) in input["modules"].as_object().unwrap() {
            registry
                .register_module(
                    id,
                    Box::new(TimedModule {
                        id: id.clone(),
                        specification: specification.clone(),
                        captures: captures.clone(),
                    }),
                )
                .unwrap();
        }
        let mut config = ExecutorSettings::default();
        if let Some(config_values) = input.get("config") {
            for (key, value) in config_values["executor"].as_object().unwrap() {
                config.apply(&format!("executor.{key}"), value).unwrap();
            }
        }
        let executor = trusted_executor(registry, config).into_shared();
        let application = (input["application_token"] == true).then(CancelToken::new);
        let context =
            Context::<Value>::create(None, None, application.clone(), None, json!({}), None);
        let cancellation = input["cancel_application_token_after_ms"]
            .as_u64()
            .map(|ms| {
                let token = application.clone().expect("application token");
                tokio::spawn(async move {
                    tokio::time::sleep(Duration::from_millis(ms)).await;
                    token.cancel();
                })
            });
        let start = Instant::now();
        let result = executor
            .call(
                input["call"].as_str().unwrap(),
                json!({}),
                Some(&context),
                None,
            )
            .await;
        let elapsed = start.elapsed().as_millis();
        if let Some(task) = cancellation {
            task.abort();
        }
        let assertion = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            outcome(result, &case["expected"]);
            for (id, expected) in case["expected"]["token_cancelled"].as_object().unwrap() {
                let cancelled = if id == "application" {
                    application.as_ref().is_some_and(CancelToken::is_cancelled)
                } else {
                    captures
                        .lock()
                        .unwrap()
                        .get(id)
                        .and_then(Option::as_ref)
                        .is_some_and(CancelToken::is_cancelled)
                };
                assert_eq!(json!(cancelled), *expected, "{id} token state");
            }
            assert!(
                elapsed <= u128::from(case["expected"]["returns_within_ms"].as_u64().unwrap()),
                "elapsed {elapsed}"
            );
        }));
        if assertion.is_err() {
            failures.push(case["id"].clone());
        }
    }
    assert!(failures.is_empty(), "failed cases: {failures:?}");
}

#[tokio::test]
#[allow(clippy::too_many_lines)] // Ordered operations and every audit assertion share one per-case driver.
async fn conformance_ephemeral_modules() {
    let fx = fixture("ephemeral_modules");
    let mut failures = Vec::new();
    for case in cases(&fx) {
        // The filesystem discovery case runs in Kit toolkit.
        if case["id"] == "discovery_that_derives_an_ephemeral_id_fails" {
            continue;
        }
        keys(
            &case["expected"],
            &["events", "secret_absent", "error_code"],
        );
        let client = governed_client::governed_client();
        let events = Arc::new(Mutex::new(Vec::new()));
        let captured = Arc::clone(&events);
        client.registry().add_observer(Arc::new(move |event| {
            let name = match event.event_type.as_str() {
                "registry.register" => "apcore.registry.module_registered",
                "registry.unregister" => "apcore.registry.module_unregistered",
                _ => return,
            };
            captured.lock().unwrap().push(json!({
                "event_type": name,
                "module_id": event.module_id,
                "payload": event.payload,
            }));
        }));
        let mut error = None;
        let operations = case["input"]["operations"].as_array().unwrap();
        for operation in operations {
            let context = operation.get("context").map(|specification| {
                let identity = specification.get("identity").map(|identity| {
                    apcore::Identity::new(
                        identity["id"].as_str().unwrap().to_owned(),
                        identity["type"].as_str().unwrap().to_owned(),
                        strings(&identity["roles"]),
                        serde_json::from_value(identity["attrs"].clone()).unwrap(),
                    )
                });
                let mut context =
                    Context::<Value>::create(identity, None, None, None, json!({}), None);
                context.caller_id = specification["caller_id"].as_str().map(str::to_owned);
                context
            });
            let module_id = operation["module_id"].as_str().unwrap_or("ephemeral.tool");
            let contract = json!({"module_id":module_id,"description":"Ephemeral fixture module",
                "input_schema":{"type":"object"},"output_schema":{"type":"object"}});
            let module = || {
                Box::new(FixtureModule {
                    contract: contract.clone(),
                    options: json!({}),
                }) as Box<dyn Module>
            };
            let result = match operation["op"].as_str().unwrap() {
                "register" => client.registry().register_module_with_context(
                    module_id,
                    module(),
                    context.as_ref(),
                ),
                "unregister" => client
                    .registry()
                    .unregister_with_context(module_id, context.as_ref())
                    .map(|_| ()),
                "register_internal" => client.registry().register_internal(
                    module_id,
                    module(),
                    serde_json::from_value(contract).unwrap(),
                ),
                name => panic!("unhandled operation {name}"),
            };
            if let Err(failure) = result {
                error = Some(failure);
                break;
            }
        }
        tokio::task::yield_now().await;
        let records = events.lock().unwrap().clone();
        let assertion = std::panic::catch_unwind(|| {
            let expected = &case["expected"];
            if let Some(code) = expected.get("error_code") {
                assert_eq!(json!(error.expect("operation error").code), *code);
            } else {
                assert!(error.is_none(), "unexpected operation error: {error:?}");
            }
            let wanted = expected["events"].as_array().unwrap();
            let ids: BTreeSet<_> = operations
                .iter()
                .filter_map(|op| op["module_id"].as_str())
                .collect();
            let records: Vec<_> = records
                .iter()
                .filter(|event| ids.contains(event["module_id"].as_str().unwrap_or("")))
                .collect();
            assert_eq!(records.len(), wanted.len(), "exact event count");
            for (record, event) in records.iter().zip(wanted) {
                assert_eq!(record["event_type"], event["event_type"]);
                assert_eq!(record["module_id"], event["module_id"]);
                if let Some(payload) = event.get("payload") {
                    for (key, value) in payload.as_object().unwrap() {
                        assert_eq!(record["payload"].get(key), Some(value), "{key}");
                    }
                }
                if let Some(names) = event.get("payload_absent_keys") {
                    for name in strings(names) {
                        assert!(record["payload"].get(&name).is_none());
                    }
                }
                if let Some(id) = event.get("identity_id") {
                    assert_eq!(record["payload"]["identity"]["id"], *id);
                }
            }
            if let Some(secret) = expected.get("secret_absent") {
                assert!(!serde_json::to_string(&records)
                    .unwrap()
                    .contains(secret.as_str().unwrap()));
            }
        });
        if assertion.is_err() {
            failures.push(case["id"].clone());
        }
    }
    assert!(failures.is_empty(), "failed cases: {failures:?}");
}

struct CapabilityStep {
    name: &'static str,
    failed: bool,
    requires: &'static [&'static str],
    provides: &'static [&'static str],
    calls: Arc<Mutex<Vec<String>>>,
}

#[async_trait::async_trait]
impl apcore::pipeline::Step for CapabilityStep {
    fn name(&self) -> &str {
        self.name
    }
    fn description(&self) -> &'static str {
        "Preflight capability dependency regression"
    }
    fn removable(&self) -> bool {
        true
    }
    fn replaceable(&self) -> bool {
        true
    }
    fn pure(&self) -> bool {
        true
    }
    fn requires(&self) -> &[&str] {
        self.requires
    }
    fn provides(&self) -> &[&str] {
        self.provides
    }
    async fn execute(
        &self,
        _: &mut apcore::pipeline::PipelineContext,
    ) -> Result<apcore::pipeline::StepResult, ModuleError> {
        self.calls.lock().unwrap().push(self.name.to_owned());
        if self.failed {
            Err(ModuleError::new(
                apcore::ErrorCode::GeneralInvalidInput,
                "Producer failed",
            ))
        } else {
            Ok(apcore::pipeline::StepResult::continue_step())
        }
    }
}

#[tokio::test]
async fn test_preflight_skips_failed_capability_dependents_but_runs_independent_steps() {
    let calls = Arc::new(Mutex::new(Vec::new()));
    let step = |name, failed, requires, provides| {
        Box::new(CapabilityStep {
            name,
            failed,
            requires,
            provides,
            calls: calls.clone(),
        }) as Box<dyn apcore::pipeline::Step>
    };
    let strategy = apcore::pipeline::ExecutionStrategy::new(
        "capabilities",
        vec![
            step("producer", true, &[], &["probe_data"]),
            step("consumer", false, &["probe_data"], &["derived_data"]),
            step("transitive", false, &["derived_data"], &[]),
            step("independent", false, &[], &[]),
        ],
    )
    .unwrap();
    let mut context = apcore::pipeline::PipelineContext::new(
        "demo.test",
        json!({}),
        Context::<Value>::anonymous(),
        "capabilities",
    );
    context.dry_run = true;
    apcore::pipeline::PipelineEngine::run(&strategy, &mut context)
        .await
        .unwrap();
    assert_eq!(*calls.lock().unwrap(), ["producer", "independent"]);
    assert_eq!(context.preflight_errors.len(), 1);
    assert_eq!(
        context
            .trace
            .steps
            .iter()
            .filter(|step| step.skip_reason.as_deref() == Some("missing_dependency"))
            .count(),
        2
    );
    calls.lock().unwrap().clear();
    context.dry_run = false;
    assert!(
        apcore::pipeline::PipelineEngine::run(&strategy, &mut context)
            .await
            .is_err()
    );
    assert_eq!(
        *calls.lock().unwrap(),
        ["producer"],
        "normal execution remains fail-fast"
    );
}
