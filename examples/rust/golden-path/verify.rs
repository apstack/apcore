use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use apcore::approval::{
    ApprovalBinding, ApprovalConsumeResult, ApprovalHandler, ApprovalRequest, ApprovalResult,
    ApprovalVerification, InMemoryApprovalHandler,
};
use apcore::audit::{AuditPhase, InMemoryAuditSink};
use apcore::authorizer::{
    AccessDecision, AuthorizationPhase, CallbackAuthorizer, DecisionVerdict, VisibilityDecision,
    VisibilityHint,
};
use apcore::entry::{compile_entry_scope, AuditDeclaration, BoundEntry, EntryAccessMode, EntrySpec};
use apcore::{APCore, GovernedClientOptions, ModuleError, ModulePack};
use apcore_kit::mcp::{async_serve, AsyncServeConfig, Authenticator, BackendSource, Identity};
use async_trait::async_trait;
use axum::body::{to_bytes, Body};
use axum::http::Request;
use axum::Router;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use tower::ServiceExt;

#[derive(Debug, Deserialize, JsonSchema, PartialEq, Serialize)]
struct Note {
    note_id: String,
    #[serde(default)]
    archived: bool,
}

/// Look up a note.
#[apcore::module(id = "notes.lookup", readonly = true)]
async fn lookup(note: Note) -> Result<Note, ModuleError> {
    Ok(note)
}

const NOTES: ModulePack = ModulePack::new(&[lookup::DECLARATION]);

#[derive(Debug)]
struct Review {
    arguments: Mutex<Vec<Value>>,
    handler: InMemoryApprovalHandler,
}

#[async_trait]
impl ApprovalHandler for Review {
    async fn request_approval(
        &self,
        request: &ApprovalRequest,
    ) -> Result<ApprovalResult, ModuleError> {
        self.arguments
            .lock()
            .unwrap()
            .push(request.arguments.clone());
        self.handler.request_approval(request).await
    }

    async fn verify_approval(
        &self,
        credential: &str,
        binding: &ApprovalBinding,
        now_ms: i64,
    ) -> Result<ApprovalVerification, ModuleError> {
        self.handler
            .verify_approval(credential, binding, now_ms)
            .await
    }

    async fn consume_approval(
        &self,
        credential: &str,
        binding: &ApprovalBinding,
        now_ms: i64,
    ) -> Result<ApprovalConsumeResult, ModuleError> {
        self.handler
            .consume_approval(credential, binding, now_ms)
            .await
    }
}

struct FixtureAuthenticator;

#[async_trait]
impl Authenticator for FixtureAuthenticator {
    async fn authenticate(&self, headers: &HashMap<String, String>) -> Option<Identity> {
        (headers.get("authorization").map(String::as_str) == Some("Bearer golden-path-fixture"))
            .then(|| {
                Identity::new(
                    "golden-path".into(),
                    "human".into(),
                    vec![],
                    Default::default(),
                )
            })
    }
}

async fn request(app: &Router, method: &str, params: Value) -> Value {
    let request = Request::post("/mcp")
        .header("content-type", "application/json")
        .header("mcp-protocol-version", "2025-06-18")
        .header("authorization", "Bearer golden-path-fixture")
        .body(Body::from(
            json!({
                "jsonrpc": "2.0", "id": 1, "method": method, "params": params
            })
            .to_string(),
        ))
        .unwrap();
    let response = app.clone().oneshot(request).await.unwrap();
    assert!(response.status().is_success());
    serde_json::from_slice(&to_bytes(response.into_body(), 65_536).await.unwrap()).unwrap()
}

#[tokio::test]
async fn typed_pack_and_mcp_use_the_same_governed_executor() {
    let review = Arc::new(Review {
        arguments: Mutex::new(Vec::new()),
        handler: InMemoryApprovalHandler::new("approved"),
    });
    let audit = Arc::new(InMemoryAuditSink::default());
    let mut options = GovernedClientOptions::default();
    options.governed_config.authorizer = Some(Arc::new(
        CallbackAuthorizer::new(|request| {
            let verdict = if request.phase == AuthorizationPhase::PreExecute {
                DecisionVerdict::AllowConditional
            } else if request
                .inputs
                .as_ref()
                .and_then(|inputs| inputs["note_id"].as_str())
                == Some("public")
            {
                DecisionVerdict::RequireApproval
            } else {
                DecisionVerdict::Deny
            };
            async move { Ok(AccessDecision::new(verdict)) }
        })
        .with_visibility(|_, _, _| Ok(VisibilityDecision::new(true, VisibilityHint::Conditional))),
    ));
    options.governed_config.approval_handler = Some(review.clone());
    options.governed_config.audit_sink = Some(audit.clone());
    let scope = compile_entry_scope(&EntrySpec {
        mode: EntryAccessMode::Authorized,
        remote: true,
        has_provider: true,
        has_identity_source: true,
        audit: AuditDeclaration::Required,
        sink_present: true,
        ..EntrySpec::default()
    })
    .unwrap();
    options.governed_config.entry_scope = Some(scope.clone());
    let core = APCore::in_memory_governed(options);
    NOTES.register(&core).unwrap();

    let available = Note {
        note_id: "public".into(),
        archived: false,
    };
    let expected = serde_json::to_value(&available).unwrap();
    assert_eq!(
        lookup::HANDLE
            .invoke(&core, available, None)
            .await
            .unwrap()
            .note_id,
        "public"
    );
    let private = Note {
        note_id: "private".into(),
        archived: false,
    };
    assert!(lookup::HANDLE.invoke(&core, private, None).await.is_err());

    let entry = BoundEntry::new(core.registry_arc(), core.executor_arc(), scope, HashMap::new());
    let app = async_serve(
        BackendSource::BoundEntry(Arc::new(entry)),
        AsyncServeConfig {
            authenticator: Some(Arc::new(FixtureAuthenticator)),
            require_auth: Some(true),
            ..Default::default()
        },
    )
    .await
    .unwrap();
    let initialized = request(
        &app,
        "initialize",
        json!({
            "protocolVersion": "2025-06-18",
            "capabilities": {},
            "clientInfo": {"name": "golden-path", "version": "1"},
        }),
    )
    .await;
    assert!(initialized.get("result").is_some(), "{initialized}");
    let listed = request(&app, "tools/list", json!({})).await;
    let tools = listed["result"]["tools"].as_array().unwrap();
    let tool = tools
        .iter()
        .find(|tool| tool["name"] == "notes.lookup")
        .unwrap();
    assert_eq!(tool["inputSchema"]["required"], json!(["note_id"]));
    let reply = request(
        &app,
        "tools/call",
        json!({
            "name": "notes.lookup", "arguments": {"note_id": "public"},
        }),
    )
    .await;
    assert_ne!(reply["result"]["isError"], true, "{reply}");
    let text = reply["result"]["content"][0]["text"].as_str().unwrap();
    assert_eq!(serde_json::from_str::<Value>(text).unwrap(), expected);
    for arguments in [json!({"note_id": "private"}), json!({})] {
        let denied = request(
            &app,
            "tools/call",
            json!({
                "name": "notes.lookup", "arguments": arguments,
            }),
        )
        .await;
        assert_eq!(denied["result"]["isError"], true, "{denied}");
    }
    assert_eq!(
        *review.arguments.lock().unwrap(),
        vec![expected.clone(), expected]
    );
    let records = audit.records();
    assert_eq!(
        records
            .iter()
            .filter(|record| record.phase == AuditPhase::Intent)
            .count(),
        2
    );
    assert_eq!(
        records
            .iter()
            .filter(|record| record.error_code.as_deref() == Some("ACL_DENIED"))
            .count(),
        2
    );
}
