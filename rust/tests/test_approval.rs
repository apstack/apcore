//! Tests for approval handler protocol — ApprovalRequest, ApprovalResult,
//! AutoApproveHandler, and AlwaysDenyHandler.

use serde_json::json;

use apcore::approval::{
    ApprovalBinding, ApprovalHandler, ApprovalRequest, ApprovalResult, InMemoryApprovalHandler,
};

// ---------------------------------------------------------------------------
// ApprovalRequest construction and serialization
// ---------------------------------------------------------------------------

#[test]
fn test_approval_request_minimal() {
    let mut req = ApprovalRequest::default();
    req.module_id = "executor.email.send".to_string();
    req.arguments = json!({"to": "user@example.com"});
    assert_eq!(req.module_id, "executor.email.send");
    assert!(req.description.is_none());
    assert!(req.tags.is_empty());
}

#[test]
fn test_approval_request_with_description_and_tags() {
    let mut req = ApprovalRequest::default();
    req.module_id = "executor.fs.delete".to_string();
    req.arguments = json!({"path": "/tmp/data"});
    req.description = Some("Delete temporary data".to_string());
    req.tags = vec!["destructive".to_string(), "filesystem".to_string()];
    assert_eq!(req.description.as_deref(), Some("Delete temporary data"));
    assert_eq!(req.tags.len(), 2);
}

#[test]
fn test_approval_request_serialization_roundtrip() {
    let mut req = ApprovalRequest::default();
    req.module_id = "mod.a".to_string();
    req.arguments = json!({"x": 1});
    req.description = Some("test".to_string());
    req.tags = vec!["tag1".to_string()];
    let json_str = serde_json::to_string(&req).expect("serialize");
    let restored: ApprovalRequest = serde_json::from_str(&json_str).expect("deserialize");
    assert_eq!(restored.module_id, "mod.a");
    assert_eq!(restored.description.as_deref(), Some("test"));
    assert_eq!(restored.tags, vec!["tag1"]);
    // context is skipped during serialization, so it should be None.
    assert!(restored.context.is_none());
}

// ---------------------------------------------------------------------------
// ApprovalResult construction and serialization
// ---------------------------------------------------------------------------

#[test]
fn test_approval_result_approved() {
    let mut result = ApprovalResult::default();
    result.status = "approved".to_string();
    result.approved_by = Some("admin".to_string());
    result.approval_id = Some("apr-123".to_string());
    assert_eq!(result.status, "approved");
    assert_eq!(result.approved_by.as_deref(), Some("admin"));
    assert_eq!(result.approval_id.as_deref(), Some("apr-123"));
}

#[test]
fn test_approval_result_rejected() {
    let mut result = ApprovalResult::default();
    result.status = "rejected".to_string();
    result.reason = Some("Policy violation".to_string());
    assert_eq!(result.status, "rejected");
    assert_eq!(result.reason.as_deref(), Some("Policy violation"));
}

#[test]
fn test_approval_result_serialization_omits_none() {
    let mut result = ApprovalResult::default();
    result.status = "approved".to_string();
    let v = serde_json::to_value(&result).expect("serialize");
    assert!(v.get("approved_by").is_none());
    assert!(v.get("reason").is_none());
    assert!(v.get("approval_id").is_none());
    assert!(v.get("metadata").is_none());
}

// ---------------------------------------------------------------------------
// InMemoryApprovalHandler (0.35 unified handler replacing AutoApprove / AlwaysDeny)
// ---------------------------------------------------------------------------

#[tokio::test]
async fn test_auto_approve_handler_request_approval() {
    let handler = InMemoryApprovalHandler::new("approved");
    let mut req = ApprovalRequest::default();
    req.module_id = "test.mod".to_string();
    req.arguments = json!({});
    let result = handler
        .request_approval(&req)
        .await
        .expect("should succeed");
    assert_eq!(result.status, "approved");
    assert_eq!(result.approved_by.as_deref(), Some("in-memory"));
}

#[tokio::test]
async fn test_auto_approve_handler_verify_and_consume_approval() {
    let handler = InMemoryApprovalHandler::new("approved");
    let binding = ApprovalBinding {
        registry_namespace: "ns".to_string(),
        resolved_module_id: "test.mod".to_string(),
        module_version: "1.0.0".to_string(),
        version_slot: "default".to_string(),
        registration_generation: 1,
        caller_id: None,
        identity_projection: None,
        canonical_args_digest: "d".to_string(),
        digest_encoding_version: ApprovalBinding::DEFAULT_DIGEST_ENCODING_VERSION.to_string(),
        scope: Some(
            apcore::ApprovalScope::try_new(
                "default",
                "default",
                apcore::AuthorityScope::default(),
                "test-policy",
                0,
            )
            .unwrap(),
        ),
    };
    handler.issue_grant("tok-1", binding.clone(), "approved", None, None);
    let verified = handler
        .verify_approval("tok-1", &binding, 0)
        .await
        .expect("should succeed");
    assert!(verified.valid);
    assert_eq!(verified.status, "approved");
    let consumed = handler
        .consume_approval("tok-1", &binding, 0)
        .await
        .expect("should succeed");
    assert!(consumed.consumed);
}

#[tokio::test]
async fn test_always_deny_handler_request_approval() {
    let handler = InMemoryApprovalHandler::new("rejected");
    let mut req = ApprovalRequest::default();
    req.module_id = "test.mod".to_string();
    req.arguments = json!({});
    let result = handler
        .request_approval(&req)
        .await
        .expect("should succeed");
    assert_eq!(result.status, "rejected");
    assert!(result.approved_by.is_none());
    assert!(result.reason.is_some());
}

#[tokio::test]
async fn test_always_deny_handler_verify_unknown_credential() {
    let handler = InMemoryApprovalHandler::new("rejected");
    let binding = ApprovalBinding {
        registry_namespace: "ns".to_string(),
        resolved_module_id: "test.mod".to_string(),
        module_version: "1.0.0".to_string(),
        version_slot: "default".to_string(),
        registration_generation: 1,
        caller_id: None,
        identity_projection: None,
        canonical_args_digest: "d".to_string(),
        digest_encoding_version: ApprovalBinding::DEFAULT_DIGEST_ENCODING_VERSION.to_string(),
        scope: None,
    };
    let result = handler
        .verify_approval("any-id", &binding, 0)
        .await
        .expect("should succeed");
    assert!(!result.valid);
    assert_eq!(result.status, "rejected");
}

// ---------------------------------------------------------------------------
// Trait object usage — handlers behind dyn ApprovalHandler
// ---------------------------------------------------------------------------

#[tokio::test]
async fn test_handler_as_trait_object() {
    let handlers: Vec<Box<dyn ApprovalHandler>> = vec![
        Box::new(InMemoryApprovalHandler::new("approved")),
        Box::new(InMemoryApprovalHandler::new("rejected")),
    ];

    let mut req = ApprovalRequest::default();
    req.module_id = "test.mod".to_string();
    req.arguments = json!({});

    let approve_result = handlers[0].request_approval(&req).await.unwrap();
    assert_eq!(approve_result.status, "approved");

    let deny_result = handlers[1].request_approval(&req).await.unwrap();
    assert_eq!(deny_result.status, "rejected");
}
