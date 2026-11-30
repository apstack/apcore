//! Opt-in durable input contract at preparation and actual Core policy entry.

use std::sync::atomic::{AtomicI64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use apcore::{
    prepare_input_resume, ApprovalHandler, ApprovalRequest, ApprovalResult, Config, Context,
    ErrorCode, Executor, Identity, InputRequiredError, InputResume, Module, ModuleError,
    PolicyEffect, PolicyEvaluationRequest, PolicyEvaluator, PolicyVerdict, Registry, ACL,
};
use async_trait::async_trait;
use serde_json::{json, Value};

const REQUEST_ID: &str = "9b0b9d7134364bd4a37e55a137f094c3";
const MODULE_ID: &str = "delivery.confirm";
const VERSION: &str = "1.2.3";
const EXPIRES_AT: u64 = 2000;
const CREDENTIAL: &str = "fixture-approval-credential";

#[test]
fn public_required_error_exposes_only_request_metadata() {
    let public = InputRequiredError::new(REQUEST_ID, EXPIRES_AT).unwrap();
    assert_eq!(public.expires_at_ms(), EXPIRES_AT);
    assert_eq!(public.request_id(), REQUEST_ID);
    assert_eq!(public.to_string(), "Additional input is required");
    let wire = ModuleError::from(public).to_dict();
    assert_eq!(wire["code"], "INPUT_REQUIRED");
    assert_eq!(wire["message"], "Additional input is required");
    assert_eq!(wire["retryable"], false);
    assert_eq!(
        wire["details"],
        json!({"request_id": REQUEST_ID, "expires_at_ms": EXPIRES_AT})
    );
    assert!(InputRequiredError::new("private-metadata", EXPIRES_AT).is_err());
    assert!(InputRequiredError::new(REQUEST_ID, 0).is_err());
}

#[test]
fn shared_cases_prepare_and_compare_detached_arguments() {
    let path = crate::conformance_env::find_fixtures_root().join("durable_input.json");
    let fixture: Value = serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap();
    for test in fixture["test_cases"].as_array().unwrap() {
        let name = test["id"].as_str().unwrap();
        let record = &test["record"];
        let identity: Identity = serde_json::from_value(test["identity"].clone()).unwrap();
        let caller = test["caller_id"].as_str();
        let now = test["now_ms"].as_i64().unwrap();
        let result = prepare_input_resume(record, &test["answer"], &identity, caller, now);
        match test["expected"].as_str().unwrap() {
            "ready" => {
                let resume = result.unwrap_or_else(|error| panic!("{name}: {error}"));
                assert_eq!(
                    resume.module_id(),
                    record["module_id"].as_str().unwrap(),
                    "{name}"
                );
                assert_eq!(resume.arguments(), test["arguments"], "{name}");
                let mut altered = resume.arguments();
                altered["answer"] = json!("replacement");
                assert_ne!(resume.arguments(), altered);
                let request = PolicyEvaluationRequest {
                    module_id: resume.module_id().to_owned(),
                    module_version: record["module_version"].as_str().map(str::to_owned),
                    caller_id: caller.map(str::to_owned),
                    identity: Some(identity.clone()),
                    arguments: resume.arguments(),
                    sensitive_fields: vec![],
                };
                assert!(resume.matches(&request, now), "{name}");
                for mismatch in [
                    PolicyEvaluationRequest {
                        arguments: altered,
                        ..request.clone()
                    },
                    PolicyEvaluationRequest {
                        module_version: Some("different".into()),
                        ..request.clone()
                    },
                    PolicyEvaluationRequest {
                        module_version: None,
                        ..request.clone()
                    },
                    PolicyEvaluationRequest {
                        module_id: "different.module".into(),
                        ..request.clone()
                    },
                    PolicyEvaluationRequest {
                        identity: None,
                        ..request.clone()
                    },
                    PolicyEvaluationRequest {
                        caller_id: Some("different.caller".into()),
                        ..request.clone()
                    },
                ] {
                    assert!(!resume.matches(&mismatch, now), "{name}");
                }
                // Ready fixture deadlines are safe integers, even when the JSON
                // decoder stores the exponent representation as a float.
                #[allow(clippy::cast_possible_truncation)]
                let deadline_ms = record["expires_at_ms"].as_f64().unwrap() as i64;
                assert!(!resume.matches(&request, deadline_ms), "{name}");
                assert!(!resume.matches(&request, -1), "{name}");
            }
            "unavailable" => {
                let error = result.unwrap_err();
                assert_eq!(error.wire_code(), "INPUT_RESUME_UNAVAILABLE", "{name}");
                assert!(error.to_dict().get("details").is_none(), "{name}");
            }
            "invalid" => assert_eq!(
                result.unwrap_err().code,
                ErrorCode::GeneralInvalidInput,
                "{name}"
            ),
            other => panic!("unknown expectation {other}"),
        }
    }
}

fn persisted_record() -> Value {
    json!({
        "request_id": REQUEST_ID, "expires_at_ms": EXPIRES_AT,
        "module_id": MODULE_ID, "module_version": VERSION, "caller_id": null,
        "owner": {"issuer": "fixture", "type": "user", "id": "alice"},
        "arguments": {"job": "job-1"}
    })
}

fn identity(scopes: &[&str]) -> Identity {
    Identity::new(
        "alice".into(),
        "user".into(),
        vec!["dispatcher".into()],
        Default::default(),
    )
    .with_authority(
        Some(scopes.iter().map(|s| (*s).to_owned()).collect()),
        Some("fixture".into()),
    )
    .unwrap()
}

#[test]
fn preparation_rejects_delegation_missing_caller_and_unsafe_stored_arguments() {
    let actor = identity(&["dispatch"]);
    let delegate = actor
        .delegate(actor.clone(), vec!["dispatch".into()])
        .unwrap();
    let inaccessible =
        prepare_input_resume(&persisted_record(), &Value::Null, &delegate, None, 200);
    assert_eq!(
        inaccessible.unwrap_err().wire_code(),
        "INPUT_RESUME_UNAVAILABLE"
    );

    let mut bad_record = persisted_record();
    bad_record.as_object_mut().unwrap().remove("caller_id");
    let inaccessible = prepare_input_resume(&bad_record, &Value::Null, &actor, None, 200);
    assert_eq!(
        inaccessible.unwrap_err().wire_code(),
        "INPUT_RESUME_UNAVAILABLE"
    );

    let mut bad_record = persisted_record();
    bad_record["arguments"]["unsafe"] = json!(9_007_199_254_740_992_i64);
    let inaccessible = prepare_input_resume(&bad_record, &Value::Null, &actor, None, 200);
    assert_eq!(
        inaccessible.unwrap_err().wire_code(),
        "INPUT_RESUME_UNAVAILABLE"
    );
}

struct ProtectedModule(AtomicUsize);

#[async_trait]
impl Module for ProtectedModule {
    fn input_schema(&self) -> Value {
        json!({
            "type":"object",
            "properties":{"input_request_id":{"type":"string"},"answer":{"type":"string"},"job":{"type":"string"}},
            "required":["input_request_id","answer","job"],"additionalProperties":false
        })
    }

    fn output_schema(&self) -> Value {
        json!({"type":"object"})
    }

    fn description(&self) -> &'static str {
        "Protected input fixture"
    }

    fn version(&self) -> Option<&str> {
        Some(VERSION)
    }

    async fn execute(&self, args: Value, _: &Context<Value>) -> Result<Value, ModuleError> {
        Ok(json!({"calls": self.0.fetch_add(1, Ordering::Relaxed) + 1, "received": args}))
    }
}

struct Guard {
    resume: InputResume,
    now: AtomicI64,
}

#[async_trait]
impl PolicyEvaluator for Guard {
    async fn evaluate(
        &self,
        request: &PolicyEvaluationRequest,
    ) -> Result<PolicyVerdict, ModuleError> {
        let decision = if self
            .resume
            .matches(request, self.now.load(Ordering::Relaxed))
        {
            PolicyEffect::RequireApproval
        } else {
            PolicyEffect::Deny
        };
        Ok(PolicyVerdict {
            decision,
            rule_id: None,
        })
    }
}

fn approval_scope(request: &ApprovalRequest) -> Value {
    json!([
        request.authority_key(),
        request.module_id,
        request.module_version,
        request.caller_id,
        request.canonical_args_digest,
    ])
}

#[derive(Debug, Default)]
struct Approver {
    pending: Mutex<Option<Value>>,
    checks: AtomicUsize,
}

#[async_trait]
impl ApprovalHandler for Approver {
    fn supports_final_scope(&self) -> bool {
        true
    }

    fn supports_authority_scope(&self) -> bool {
        true
    }

    async fn request_approval(
        &self,
        request: &ApprovalRequest,
    ) -> Result<ApprovalResult, ModuleError> {
        *self.pending.lock().unwrap() = Some(approval_scope(request));
        let mut result = ApprovalResult::default();
        result.status = "pending".into();
        result.approval_id = Some(CREDENTIAL.into());
        Ok(result)
    }

    async fn check_approval(&self, _: &str) -> Result<ApprovalResult, ModuleError> {
        panic!("unscoped approval status must not authorize execution")
    }

    async fn check_approval_for_call(
        &self,
        token: &str,
        request: &ApprovalRequest,
    ) -> Result<ApprovalResult, ModuleError> {
        self.checks.fetch_add(1, Ordering::Relaxed);
        let mut pending = self.pending.lock().unwrap();
        if token != CREDENTIAL || pending.as_ref() != Some(&approval_scope(request)) {
            return Ok(ApprovalResult::rejected("scope did not match"));
        }
        pending.take();
        Ok(ApprovalResult::approved("reviewer"))
    }
}

#[tokio::test]
async fn real_pipeline_rechecks_current_acl_validation_policy_and_scoped_approval() {
    let actor = identity(&["dispatch"]);
    let context = Context::new(actor.clone());
    let record = persisted_record();
    let resume = prepare_input_resume(&record, &json!("north"), &actor, None, 1000).unwrap();
    let inputs = resume.arguments();
    let guard = Arc::new(Guard {
        resume,
        now: AtomicI64::new(1000),
    });
    let approver = Arc::new(Approver::default());
    let registry = Registry::new();
    registry
        .register_module(MODULE_ID, Box::new(ProtectedModule(AtomicUsize::new(0))))
        .unwrap();
    let mut executor = Executor::new(registry, Config::default());
    executor.set_acl(ACL::new(
        serde_json::from_value(json!([{
            "effect": "allow", "callers": ["@external"], "targets": [MODULE_ID],
            "conditions": {"scopes": ["dispatch"]}
        }]))
        .unwrap(),
        "deny",
        None,
    ));
    executor.set_policy_evaluator(Some(guard.clone())).unwrap();
    executor.set_approval_handler_shared(approver.clone());

    let preflight = executor
        .validate(MODULE_ID, &inputs, Some(&context))
        .await
        .unwrap();
    assert!(preflight.requires_approval, "{preflight:?}");
    assert!(approver.pending.lock().unwrap().is_none());
    let mut invalid = inputs.clone();
    invalid["answer"] = json!(7);
    let error = executor
        .call(MODULE_ID, invalid, Some(&context), None)
        .await
        .unwrap_err();
    assert_eq!(error.code, ErrorCode::SchemaValidationError);

    let reduced = identity(&[]);
    assert!(prepare_input_resume(&record, &json!("north"), &reduced, None, 1000).is_ok());
    let reduced = Context::new(reduced);
    let denied = executor
        .call(MODULE_ID, inputs.clone(), Some(&reduced), None)
        .await
        .unwrap_err();
    assert_eq!(denied.code, ErrorCode::ACLDenied);

    let pending = executor
        .call(MODULE_ID, inputs.clone(), Some(&context), None)
        .await
        .unwrap_err();
    assert_eq!(pending.code, ErrorCode::ApprovalPending);
    assert_eq!(pending.details["approval_id"], CREDENTIAL);
    let mut changed = inputs.clone();
    changed["answer"] = json!("south");
    changed["_approval_token"] = pending.details["approval_id"].clone();
    let denied = executor
        .call(MODULE_ID, changed, Some(&context), None)
        .await
        .unwrap_err();
    assert_eq!(denied.code, ErrorCode::PolicyDenied);
    assert_eq!(approver.checks.load(Ordering::Relaxed), 0);

    let mut mismatched_token = inputs.clone();
    mismatched_token["_approval_token"] = json!(REQUEST_ID);
    let denied = executor
        .call(MODULE_ID, mismatched_token, Some(&context), None)
        .await
        .unwrap_err();
    assert_eq!(denied.code, ErrorCode::ApprovalDenied);
    let mut approved = inputs.clone();
    approved["_approval_token"] = pending.details["approval_id"].clone();
    let output = executor
        .call(MODULE_ID, approved.clone(), Some(&context), None)
        .await
        .unwrap();
    assert_eq!(output, json!({"calls": 1, "received": inputs}));
    assert_eq!(approver.checks.load(Ordering::Relaxed), 2);
    let denied = executor
        .call(MODULE_ID, approved, Some(&context), None)
        .await
        .unwrap_err();
    assert_eq!(denied.code, ErrorCode::ApprovalDenied);

    guard
        .now
        .store(i64::try_from(EXPIRES_AT).unwrap(), Ordering::Relaxed);
    let expired = executor
        .call(MODULE_ID, inputs, Some(&context), None)
        .await
        .unwrap_err();
    assert_eq!(expired.code, ErrorCode::PolicyDenied);
}
