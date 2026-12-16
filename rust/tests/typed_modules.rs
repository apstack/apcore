#![allow(clippy::result_large_err)]

#[path = "governed_client.rs"]
mod governed_client;

use std::io::{self, Write};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use apcore::{
    APCore, AllowAllAuthorizer, ApprovalBinding, ApprovalConsumeResult, ApprovalHandler,
    ApprovalRequest, ApprovalResult, ApprovalVerification, AuthorizationDecision,
    AuthorizationPhase, CallbackAuthorizer, Context, ErrorCode, Executor, GovernedConfig,
    InMemoryAuditSink, ModuleError, ModulePack, Registry, TypedHandle,
};
use async_trait::async_trait;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use tracing::field::{Field, Visit};
use tracing_subscriber::{layer::Context as SubscriberContext, prelude::*};

const SCHEMA_DIALECT: &str = "https://json-schema.org/draft/2020-12/schema";
static STARTS: AtomicUsize = AtomicUsize::new(0);

#[derive(Clone, Default)]
struct DiagnosticLog(Arc<Mutex<Vec<u8>>>);

impl Write for DiagnosticLog {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        self.0.lock().unwrap().write(bytes)
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

const PRIVATE_VALUE: &str = "private-serde-payload";

#[derive(Clone, Default)]
struct NativeDiagnostics(Arc<Mutex<Vec<String>>>);

impl<S: tracing::Subscriber> tracing_subscriber::Layer<S> for NativeDiagnostics {
    fn on_event(&self, event: &tracing::Event<'_>, _: SubscriberContext<'_, S>) {
        let mut diagnostics = self.0.lock().unwrap();
        let mut visitor = DiagnosticVisitor(&mut diagnostics);
        event.record(&mut visitor);
    }
}

struct DiagnosticVisitor<'a>(&'a mut Vec<String>);

impl Visit for DiagnosticVisitor<'_> {
    fn record_debug(&mut self, _: &Field, _: &dyn std::fmt::Debug) {}

    fn record_error(&mut self, _: &Field, value: &(dyn std::error::Error + 'static)) {
        if let Some(diagnostic) = value.downcast_ref::<apcore::TypedModuleSerdeDiagnostic>() {
            assert!(value.source().is_none());
            assert!(!format!("{diagnostic:?}").contains(PRIVATE_VALUE));
            self.0.push(diagnostic.serde_error().to_string());
        }
    }
}

struct RejectInputEncoding;

impl Serialize for RejectInputEncoding {
    fn serialize<S: serde::Serializer>(&self, _: S) -> Result<S::Ok, S::Error> {
        Err(serde::ser::Error::custom(PRIVATE_VALUE))
    }
}

#[derive(Debug)]
struct RejectOutputDecoding;

impl<'de> Deserialize<'de> for RejectOutputDecoding {
    fn deserialize<D: serde::Deserializer<'de>>(_: D) -> Result<Self, D::Error> {
        Err(serde::de::Error::custom(PRIVATE_VALUE))
    }
}

#[tokio::test(flavor = "current_thread")]
async fn reports_serde_failures_locally_without_serializing_their_messages() {
    let log = DiagnosticLog::default();
    let writer = log.clone();
    let native = NativeDiagnostics::default();
    let formatting = tracing_subscriber::fmt::layer()
        .with_ansi(false)
        .without_time()
        .with_writer(move || writer.clone());
    let subscriber = tracing_subscriber::registry()
        .with(native.clone())
        .with(formatting);
    let _guard = tracing::subscriber::set_default(subscriber);

    let client = governed_client::governed_client();
    sibling::echo::DECLARATION.register(&client).unwrap();
    let encode_error = TypedHandle::<RejectInputEncoding, Value>::new("demo.echo")
        .invoke(&client, RejectInputEncoding, None)
        .await
        .unwrap_err();
    let decode_error = TypedHandle::<TypedOutput, RejectOutputDecoding>::new("demo.echo")
        .invoke(
            &client,
            TypedOutput {
                label: "hello".into(),
                limit: 3,
            },
            None,
        )
        .await
        .unwrap_err();

    assert_eq!(encode_error.code, ErrorCode::GeneralInvalidInput);
    assert_eq!(decode_error.code, ErrorCode::SchemaValidationError);
    assert_eq!(decode_error.user_fixable, Some(false));
    for error in [encode_error, decode_error] {
        let wire = serde_json::to_value(error).unwrap();
        assert!(wire.get("cause").is_none());
        assert!(!wire.to_string().contains(PRIVATE_VALUE));
    }
    let captured = log.0.lock().unwrap();
    let diagnostics = String::from_utf8_lossy(&captured);
    assert!(diagnostics.contains("operation=\"encode_handle_input\""));
    assert!(diagnostics.contains("operation=\"decode_handle_output\""));
    assert!(diagnostics.contains("(Data)"));
    assert!(diagnostics.contains("category=Data"));
    assert!(!diagnostics.contains("line=0"));
    assert!(!diagnostics.contains("column=0"));
    assert!(!diagnostics.contains(PRIVATE_VALUE));
    assert_eq!(*native.0.lock().unwrap(), [PRIVATE_VALUE, PRIVATE_VALUE]);
}

#[derive(Serialize, Deserialize, JsonSchema)]
struct InvalidDefault {
    #[serde(default)]
    #[schemars(range(min = 1))]
    count: u32,
}

/// Echo the count.
#[apcore::module(id = "demo.invalid_default", readonly = true)]
async fn echo_count(input: self::InvalidDefault) -> Result<self::InvalidDefault, ModuleError> {
    Ok(input)
}

#[tokio::test]
async fn revalidates_inputs_changed_by_a_serde_default() {
    let client = governed_client::governed_client();
    echo_count::DECLARATION.register(&client).unwrap();
    let invalid = client
        .call("demo.invalid_default", json!({}), None, None)
        .await
        .unwrap_err();
    assert_eq!(invalid.code, ErrorCode::SchemaValidationError);
    assert_eq!(invalid.details["errors"][0]["keyword"], "minimum");
    assert_eq!(
        client
            .call("demo.invalid_default", json!({"count": 1}), None, None)
            .await
            .unwrap(),
        json!({"count": 1})
    );
}

#[derive(Serialize, Deserialize, JsonSchema)]
struct DefaultedInput {
    #[serde(default)]
    archived: bool,
}

/// Echo the normalized input.
#[apcore::module(id = "demo.defaulted", readonly = true)]
async fn echo_default(input: self::DefaultedInput) -> Result<self::DefaultedInput, ModuleError> {
    Ok(input)
}

#[tokio::test]
async fn governed_authorization_reviews_the_validated_serde_representation() {
    use apcore::audit::InMemoryAuditSink;
    use apcore::authorizer::{AuthorizationPhase, CallbackAuthorizer};
    use apcore::GovernedClientOptions;

    let mut options = GovernedClientOptions::default();
    options.governed_config.audit_sink = Some(Arc::new(InMemoryAuditSink::default()));
    options.governed_config.authorizer = Some(Arc::new(CallbackAuthorizer::new(|request| {
        if request.phase == AuthorizationPhase::PostValidation {
            assert_eq!(request.inputs, Some(json!({"archived": false})));
        }
        async { Ok(AuthorizationDecision::allow()) }
    })));
    let client = APCore::in_memory_governed(options);
    echo_default::DECLARATION.register(&client).unwrap();
    echo_count::DECLARATION.register(&client).unwrap();

    assert_eq!(
        client
            .call("demo.defaulted", json!({}), None, None)
            .await
            .unwrap(),
        json!({"archived": false})
    );
    for (id, input) in [
        ("demo.defaulted", json!({"archived": "bad"})),
        ("demo.invalid_default", json!({})),
    ] {
        let error = client.call(id, input, None, None).await.unwrap_err();
        assert_eq!(error.code, ErrorCode::SchemaValidationError);
    }
}

#[derive(Debug, Serialize, Deserialize, JsonSchema)]
struct TypedInput {
    name: String,
    #[serde(default = "default_limit")]
    limit: u8,
    selection: Selection,
}

fn default_limit() -> u8 {
    3
}

#[derive(Debug, Serialize, Deserialize, JsonSchema)]
struct Selection {
    position: (u32, String),
}

#[derive(Debug, Serialize, Deserialize, JsonSchema, PartialEq, Eq)]
struct TypedOutput {
    label: String,
    limit: u8,
}

/// Return a typed label
/// and its defaulted limit.
///
/// The execution context supplies the current module ID.
#[apcore::module(id = "demo.typed", requires_approval = true)]
async fn declared(
    input: self::TypedInput,
    context: &Context<Value>,
) -> Result<self::TypedOutput, ModuleError> {
    STARTS.fetch_add(1, Ordering::Relaxed);
    let current = context.call_chain.last().unwrap();
    Ok(TypedOutput {
        label: format!("{}:{current}", input.name),
        limit: input.limit,
    })
}

mod sibling {
    #[apcore::module(id = "demo.echo", description = "Echo a typed label", readonly = true)]
    pub(super) async fn echo(
        input: super::TypedOutput,
    ) -> Result<super::TypedOutput, apcore::ModuleError> {
        Ok(input)
    }
}

const PACK: ModulePack = ModulePack::new(&[declared::DECLARATION, sibling::echo::DECLARATION]);

fn raw_input() -> Value {
    json!({"name": "label", "selection": {"position": [2, "here"]}})
}

#[derive(Debug, Default)]
struct Gate {
    policy: Mutex<Vec<Value>>,
    approvals: Mutex<Vec<ApprovalRequest>>,
}

#[async_trait]
impl ApprovalHandler for Gate {
    async fn request_approval(
        &self,
        request: &ApprovalRequest,
    ) -> Result<ApprovalResult, ModuleError> {
        self.approvals.lock().unwrap().push(request.clone());
        Ok(ApprovalResult::approved("reviewer"))
    }

    async fn verify_approval(
        &self,
        _: &str,
        _: &ApprovalBinding,
        _: i64,
    ) -> Result<ApprovalVerification, ModuleError> {
        panic!("an immediate grant must not verify a token");
    }

    async fn consume_approval(
        &self,
        _: &str,
        _: &ApprovalBinding,
        _: i64,
    ) -> Result<ApprovalConsumeResult, ModuleError> {
        panic!("an immediate grant must not consume a token");
    }
}

fn client_with_gate(gate: Arc<Gate>, hosted: bool) -> APCore {
    let mut governance = GovernedConfig::default();
    governance.audit_sink = Some(Arc::new(InMemoryAuditSink::default()));
    governance.authorizer = Some(if hosted {
        let gate = gate.clone();
        Arc::new(CallbackAuthorizer::new(move |request| {
            let arguments = match request.phase {
                AuthorizationPhase::PreExecute | AuthorizationPhase::Visibility => None,
                AuthorizationPhase::PostValidation => request.inputs.clone(),
            }
            .filter(|_| request.module_id == "demo.typed");
            let gate = gate.clone();
            async move {
                if let Some(arguments) = arguments {
                    let rejected = arguments["name"] == "denied";
                    gate.policy.lock().unwrap().push(arguments);
                    if rejected {
                        return Ok(AuthorizationDecision::deny("invalid name"));
                    }
                }
                Ok(AuthorizationDecision::allow())
            }
        }))
    } else {
        Arc::new(AllowAllAuthorizer)
    });
    governance.approval_handler = Some(gate);
    let executor = Executor::in_memory_governed(Registry::new(), governance);
    let client = APCore::with_executor(executor);
    PACK.register(&client).unwrap();
    client
}

#[tokio::test]
async fn registration_preserves_descriptor_and_builtin_call_guards() {
    let client = governed_client::governed_client();
    let typed = || serde_json::from_value::<TypedInput>(raw_input()).unwrap();
    assert!(
        !declared::HANDLE
            .validate(&client, typed(), None)
            .await
            .unwrap()
            .valid
    );
    assert_eq!(declared::HANDLE.module_id(), "demo.typed");
    assert_eq!(declared::DECLARATION.module_id(), "demo.typed");
    let err = declared::HANDLE
        .invoke(&client, typed(), None)
        .await
        .unwrap_err();
    assert_eq!(err.code, ErrorCode::ModuleNotFound);

    PACK.register(&client).unwrap();
    assert!(
        declared::HANDLE
            .validate(&client, typed(), None)
            .await
            .unwrap()
            .valid
    );
    assert!(declared::HANDLE
        .preview(&client, typed(), None)
        .await
        .unwrap()
        .changes
        .is_empty());
    let descriptor = client
        .registry()
        .get_definition("demo.typed")
        .unwrap()
        .unwrap();
    assert_eq!(
        descriptor.description,
        "Return a typed label and its defaulted limit."
    );
    assert!(descriptor
        .documentation
        .unwrap()
        .contains("execution context"));
    assert!(descriptor.annotations.unwrap().requires_approval);
    assert_eq!(descriptor.input_schema["$schema"], SCHEMA_DIALECT);
    assert_eq!(descriptor.output_schema["$schema"], SCHEMA_DIALECT);
    assert!(jsonschema::draft202012::meta::is_valid(
        &descriptor.input_schema
    ));
    assert!(jsonschema::draft202012::meta::is_valid(
        &descriptor.output_schema
    ));
    assert_eq!(
        descriptor.input_schema["properties"]["selection"]["$ref"],
        "#/$defs/Selection"
    );
    let tuple = &descriptor.input_schema["$defs"]["Selection"]["properties"]["position"];
    assert_eq!(tuple["prefixItems"][0]["type"], "integer");
    assert_eq!(tuple["prefixItems"][1]["type"], "string");
    assert_eq!(client.list_modules(None, None), ["demo.echo", "demo.typed"]);

    let err = declared::HANDLE
        .invoke(&client, typed(), None)
        .await
        .unwrap_err();
    assert_eq!(err.code, ErrorCode::ApprovalDenied);
    let denied = APCore::with_executor(Executor::new_default(Registry::new()));
    declared::DECLARATION.register(&denied).unwrap();
    let err = declared::HANDLE
        .invoke(&denied, typed(), None)
        .await
        .unwrap_err();
    assert_eq!(err.code, ErrorCode::ACLDenied);
}

fn malformed_input() -> Value {
    let mut invalid = raw_input();
    invalid["selection"]["position"][1] = json!(2);
    invalid
}

#[tokio::test]
async fn input_validation_precedes_approval() {
    let gate = Arc::new(Gate::default());
    let client = client_with_gate(gate.clone(), false);
    let invalid = malformed_input();
    let err = client
        .call("demo.typed", invalid.clone(), None, None)
        .await
        .unwrap_err();
    assert_eq!(err.code, ErrorCode::SchemaValidationError);
    assert!(gate.approvals.lock().unwrap().is_empty());
}

#[tokio::test]
async fn normalizes_typed_input_before_hosted_policy_and_final_approval() {
    let input = raw_input();
    let typed = || serde_json::from_value::<TypedInput>(input.clone()).unwrap();
    let gate = Arc::new(Gate::default());
    let client = client_with_gate(gate.clone(), true);
    let err = client
        .call("demo.typed", malformed_input(), None, None)
        .await
        .unwrap_err();
    assert_eq!(err.code, ErrorCode::SchemaValidationError);
    assert!(gate.policy.lock().unwrap().is_empty());
    assert!(gate.approvals.lock().unwrap().is_empty());

    let mut rejected = typed();
    rejected.name = "denied".to_owned();
    let err = declared::HANDLE
        .invoke(&client, rejected, None)
        .await
        .unwrap_err();
    assert_eq!(err.code, ErrorCode::ACLDenied);
    assert!(gate.approvals.lock().unwrap().is_empty());
    assert_eq!(STARTS.load(Ordering::Relaxed), 0);

    assert_eq!(
        client
            .call("demo.typed", input.clone(), None, None)
            .await
            .unwrap(),
        json!({"label": "label:demo.typed", "limit": 3})
    );
    let output = declared::HANDLE
        .invoke(&client, typed(), None)
        .await
        .unwrap();
    assert_eq!(output.limit, 3);
    assert_eq!(output.label, "label:demo.typed");
    assert_eq!(STARTS.load(Ordering::Relaxed), 2);
    {
        let observations = gate.policy.lock().unwrap();
        let approvals = gate.approvals.lock().unwrap();
        let mut expected = input;
        expected["limit"] = json!(3);
        assert_eq!(observations.len(), 3);
        assert_eq!(approvals.len(), 2);
        assert_eq!(observations[1], expected);
        assert_eq!(observations[2], expected);
        assert_eq!(approvals[0].arguments, expected);
        assert_eq!(approvals[1].arguments, expected);
        assert!(approvals[0].canonical_args_digest.is_some());
        assert_eq!(
            approvals[0].canonical_args_digest,
            approvals[1].canonical_args_digest
        );
    }
    let echoed = sibling::echo::HANDLE
        .invoke(&client, output, None)
        .await
        .unwrap();
    assert_eq!(echoed.label, "label:demo.typed");
}
