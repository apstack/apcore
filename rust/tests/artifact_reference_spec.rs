//! Core ArtifactRef conformance, invocation and trusted store reads.

use crate::governed_client;

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use apcore::executor::validate_against_schema;
use apcore::{
    read_artifact, ArtifactContent, ArtifactRef, ArtifactStore, Context, ErrorCode,
    ExecutorSettings, Identity, Module, ModuleError, Registry, SchemaValidator,
    DEFAULT_ARTIFACT_READ_LIMIT, MAX_ARTIFACT_BYTES,
};
use async_trait::async_trait;
use serde_json::{json, Value};

#[test]
fn shared_wire_cases_validate_through_both_entry_points() {
    let path = crate::conformance_env::find_fixtures_root().join("artifact_reference.json");
    let fixture: Value = serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap();
    let validator = SchemaValidator::new();
    for test in fixture["test_cases"].as_array().unwrap() {
        let name = test["id"].as_str().unwrap();
        let schema = &test["schema"];
        let output = &test["data"];
        let direct = validator.validate_detailed(output, schema);
        let invocation = validate_against_schema(output, schema, "Input");
        match test["expected"].as_str().unwrap() {
            "valid" => {
                assert!(direct.valid, "{name}: {:?}", direct.errors);
                assert!(invocation.is_ok(), "{name}: {invocation:?}");
            }
            "invalid_instance" => {
                assert!(!direct.valid, "{name}");
                assert_ne!(
                    direct.error_code,
                    Some(ErrorCode::SchemaParseError),
                    "{name}: {:?}",
                    direct.errors
                );
                assert_eq!(
                    invocation.unwrap_err().code,
                    ErrorCode::SchemaValidationError,
                    "{name}"
                );
            }
            "invalid_schema" => {
                assert!(!direct.valid, "{name}");
                assert_eq!(
                    direct.error_code,
                    Some(ErrorCode::SchemaParseError),
                    "{name}"
                );
                assert_eq!(
                    invocation.unwrap_err().code,
                    ErrorCode::SchemaParseError,
                    "{name}"
                );
            }
            unexpected => panic!("unexpected case outcome: {unexpected}"),
        }
    }
}

fn reference() -> ArtifactRef {
    ArtifactRef::new("report_0", "text/plain", 4).unwrap()
}

fn artifact_schema() -> Value {
    json!({
        "type": "object",
        "properties": {"payload": {"x-artifact-ref": true, "x-media-types": ["text/plain"], "x-max-bytes": 4}},
        "required": ["payload"]
    })
}

struct ArtifactModule {
    output: Value,
    entered: Arc<AtomicUsize>,
}

#[async_trait]
impl Module for ArtifactModule {
    fn input_schema(&self) -> Value {
        artifact_schema()
    }

    fn output_schema(&self) -> Value {
        artifact_schema()
    }

    fn description(&self) -> &'static str {
        "Artifact reference fixture"
    }

    async fn execute(&self, _inputs: Value, _ctx: &Context<Value>) -> Result<Value, ModuleError> {
        self.entered.fetch_add(1, Ordering::Relaxed);
        Ok(self.output.clone())
    }
}

#[tokio::test]
async fn pipeline_validates_input_and_output_and_exports_original_declarations() {
    let registry = Arc::new(Registry::new());
    let valid = json!({"payload": reference()});
    let entered = Arc::new(AtomicUsize::new(0));
    registry
        .register_module(
            "test.artifact",
            Box::new(ArtifactModule {
                output: valid.clone(),
                entered: entered.clone(),
            }),
        )
        .unwrap();

    let malformed_output = json!({"payload": {"id":"output-secret", "media_type": "application/json", "size_bytes":5}});
    registry
        .register_module(
            "test.invalid_artifact",
            Box::new(ArtifactModule {
                output: malformed_output,
                entered: entered.clone(),
            }),
        )
        .unwrap();
    assert_eq!(
        registry
            .get_definition("test.artifact")
            .unwrap()
            .unwrap()
            .output_schema,
        artifact_schema()
    );
    assert_eq!(
        registry.export_schema("test.artifact", false).unwrap()["output_schema"],
        artifact_schema()
    );
    let executor =
        governed_client::governed_executor_with_settings(registry, ExecutorSettings::default());

    let bad_input =
        json!({"payload": {"id":"input-secret", "media_type":"text/plain", "size_bytes":5}});
    let denied = executor
        .call("test.artifact", bad_input, None, None)
        .await
        .unwrap_err();
    assert_eq!(denied.code, ErrorCode::SchemaValidationError);
    assert!(!serde_json::to_string(&denied.to_dict())
        .unwrap()
        .contains("input-secret"));
    assert_eq!(entered.load(Ordering::Relaxed), 0);
    assert_eq!(
        executor
            .call("test.artifact", valid.clone(), None, None)
            .await
            .unwrap(),
        valid
    );

    let invalid_output = executor
        .call("test.invalid_artifact", valid, None, None)
        .await
        .unwrap_err();
    assert_eq!(invalid_output.code, ErrorCode::SchemaValidationError);
    assert!(!serde_json::to_string(&invalid_output.to_dict())
        .unwrap()
        .contains("output-secret"));
    assert_eq!(entered.load(Ordering::Relaxed), 2);
}

#[test]
fn reference_wire_decode_and_schema_errors_do_not_echo_artifact_values() {
    let valid = json!({"id": "report_0", "media_type": "text/plain", "size_bytes": 4});
    assert_eq!(
        serde_json::from_value::<ArtifactRef>(valid.clone()).unwrap(),
        reference()
    );
    assert_eq!(serde_json::to_value(reference()).unwrap(), valid);
    let invalid = json!({"id": "https://no-echo.test/private-data", "media_type": "text/plain", "size_bytes": 4, "credential-no-echo": "value-no-echo"});
    let schema = json!({"x-artifact-ref": true});
    let serde_error = serde_json::from_value::<ArtifactRef>(invalid.clone()).unwrap_err();
    let direct = SchemaValidator::new().validate_detailed(&invalid, &schema);
    let pipeline = validate_against_schema(&invalid, &schema, "Input").unwrap_err();
    assert!(!direct.valid);
    assert!(!serde_error.to_string().contains("no-echo"));
    assert!(!format!("{:?}", direct.errors).contains("no-echo"));
    assert!(!serde_json::to_string(&pipeline.to_dict())
        .unwrap()
        .contains("no-echo"));
}

#[test]
fn opted_in_format_warnings_preserve_location_without_values() {
    let schema = json!({
        "$defs": {"artifact": {"x-artifact-ref": true}},
        "$ref": "#/$defs/artifact",
        "properties": {"id": {"format": "uuid"}}
    });
    let input = serde_json::to_value(reference()).unwrap();
    let detailed = SchemaValidator::new().validate_detailed(&input, &schema);
    assert!(detailed.valid);
    assert_eq!(
        detailed.warnings,
        apcore::schema::format_warnings(&input, &schema)
    );
    assert_eq!(detailed.warnings.len(), 1);
    assert_eq!(detailed.warnings[0].path, "/id");
    assert_eq!(detailed.warnings[0].format, "uuid");
    assert_eq!(detailed.warnings[0].value, "[REDACTED]");

    let untagged = json!({
        "properties": {"id": {"format": "uuid"}},
        "examples": [{"x-artifact-ref": true}]
    });
    assert_eq!(
        apcore::schema::format_warnings(&input, &untagged)[0].value,
        "report_0"
    );
}

struct ReadStore {
    calls: Mutex<Vec<(String, Identity, u64)>>,
    result: Result<Option<ArtifactContent>, ModuleError>,
}

#[async_trait]
impl ArtifactStore for ReadStore {
    async fn read(
        &self,
        id: &str,
        identity: &Identity,
        max_bytes: u64,
    ) -> Result<Option<ArtifactContent>, ModuleError> {
        self.calls
            .lock()
            .unwrap()
            .push((id.to_owned(), identity.clone(), max_bytes));
        if identity.id() == "authorized" {
            self.result.clone()
        } else {
            Ok(None)
        }
    }
}

#[tokio::test]
async fn reads_verify_trusted_identity_limit_current_metadata_and_exact_byte_count() {
    let reference = reference();
    let principal = Identity::new(
        "authorized".to_owned(),
        "user".to_owned(),
        vec![],
        Default::default(),
    );
    let untrusted = Identity::new(
        "stranger".to_owned(),
        "user".to_owned(),
        vec![],
        Default::default(),
    );
    let store = ReadStore {
        calls: Mutex::default(),
        result: Ok(Some(ArtifactContent {
            r#ref: reference.clone(),
            content: b"data".to_vec(),
        })),
    };

    assert!(read_artifact(&store, &reference, &principal, Some(3))
        .await
        .unwrap()
        .is_none());
    let too_large = ArtifactRef {
        size_bytes: DEFAULT_ARTIFACT_READ_LIMIT + 1,
        ..reference.clone()
    };
    assert!(read_artifact(&store, &too_large, &principal, None)
        .await
        .unwrap()
        .is_none());
    let malformed = ArtifactRef {
        id: "not/a/path".to_owned(),
        ..reference.clone()
    };
    assert!(read_artifact(&store, &malformed, &principal, None)
        .await
        .is_err());
    assert!(
        read_artifact(&store, &reference, &principal, Some(MAX_ARTIFACT_BYTES + 1))
            .await
            .is_err()
    );
    let no_identity = Identity::new(String::new(), "user".to_owned(), vec![], Default::default());
    let Err(error) = read_artifact(&store, &reference, &no_identity, None).await else {
        panic!("expected an invalid identity error")
    };
    assert_eq!(error.code, ErrorCode::GeneralInvalidInput);
    assert!(store.calls.lock().unwrap().is_empty());

    assert!(read_artifact(&store, &reference, &untrusted, None)
        .await
        .unwrap()
        .is_none());
    let content = read_artifact(&store, &reference, &principal, None)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(content.content, b"data");
    assert_eq!(
        store.calls.lock().unwrap()[1],
        (reference.id.clone(), principal.clone(), 4)
    );

    for result in [
        None,
        Some(ArtifactContent {
            r#ref: ArtifactRef {
                media_type: "image/png".to_owned(),
                ..reference.clone()
            },
            content: b"data".to_vec(),
        }),
        Some(ArtifactContent {
            r#ref: reference.clone(),
            content: b"short".to_vec(),
        }),
    ] {
        let store = ReadStore {
            calls: Mutex::default(),
            result: Ok(result),
        };
        assert!(read_artifact(&store, &reference, &principal, Some(4))
            .await
            .unwrap()
            .is_none());
    }
    let error_store = ReadStore {
        calls: Mutex::default(),
        result: Err(ModuleError::new(
            ErrorCode::ModuleTimeout,
            "store unavailable",
        )),
    };
    let Err(error) = read_artifact(&error_store, &reference, &principal, None).await else {
        panic!("expected store error")
    };
    assert_eq!(error.code, ErrorCode::ModuleTimeout);
}
