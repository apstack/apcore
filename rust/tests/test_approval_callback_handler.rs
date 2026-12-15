//! `CallbackApprovalHandler` — async and fallible (apcore#104), and the
//! semantic constructors of `api-surface-conventions.md` §9.2 rule 4 (#103).
//!
//! Until spec v1.24.0 the Rust constructor took a synchronous, infallible
//! `Fn(&ApprovalRequest) -> ApprovalResult`, while apcore-python and
//! apcore-typescript both take an async callback that can fail. The failure
//! half was the worse divergence: a Rust author whose approval service was
//! down had to choose between panicking inside the approval gate and returning
//! a `"rejected"` result, which reads in the audit log exactly like a human
//! saying no.

#![allow(clippy::pedantic)]

use std::collections::HashMap;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;

use apcore::approval::{
    ApprovalBinding, ApprovalConsumeResult, ApprovalHandler, ApprovalRequest, ApprovalResult,
    ApprovalVerification, InMemoryApprovalHandler,
};
use apcore::context::{Context, Identity};
use apcore::errors::{ErrorCode, ModuleError};
use async_trait::async_trait;
use serde_json::json;

fn make_request(module_id: &str) -> ApprovalRequest {
    let identity = Identity::new(
        "alice".to_string(),
        "user".to_string(),
        vec!["operator".to_string()],
        HashMap::new(),
    );
    let mut request = ApprovalRequest::default();
    request.module_id = module_id.to_string();
    request.arguments = json!({ "record_id": "C-7" });
    request.context = Some(Context::new(identity));
    request
}

// ---------------------------------------------------------------------------
// 0.35 unified ApprovalHandler (CallbackApprovalHandler retired in §3.2)
// ---------------------------------------------------------------------------

#[derive(Debug)]
struct AsyncFailHandler;

#[async_trait]
impl ApprovalHandler for AsyncFailHandler {
    async fn request_approval(
        &self,
        _req: &ApprovalRequest,
    ) -> Result<ApprovalResult, ModuleError> {
        tokio::task::yield_now().await;
        Err(ModuleError::new(
            ErrorCode::GeneralInternalError,
            "approval service unreachable",
        ))
    }
    async fn verify_approval(
        &self,
        _: &str,
        _: &ApprovalBinding,
        _: i64,
    ) -> Result<ApprovalVerification, ModuleError> {
        Ok(ApprovalVerification {
            valid: false,
            status: "rejected".to_string(),
            reason: Some("unsupported".to_string()),
            approval_correlation_id: None,
        })
    }
    async fn consume_approval(
        &self,
        _: &str,
        _: &ApprovalBinding,
        _: i64,
    ) -> Result<ApprovalConsumeResult, ModuleError> {
        Ok(ApprovalConsumeResult {
            consumed: false,
            status: "rejected".to_string(),
            reason: Some("unsupported".to_string()),
            approval_correlation_id: None,
        })
    }
}

#[derive(Debug)]
struct CountingApproveHandler {
    calls: Arc<AtomicUsize>,
}

#[async_trait]
impl ApprovalHandler for CountingApproveHandler {
    async fn request_approval(&self, req: &ApprovalRequest) -> Result<ApprovalResult, ModuleError> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        if let Some(ctx) = &req.context {
            ctx.data.write().insert("seen".to_string(), json!(true));
        }
        Ok(ApprovalResult::approved(format!("slack:{}", req.module_id)))
    }
    async fn verify_approval(
        &self,
        _: &str,
        _: &ApprovalBinding,
        _: i64,
    ) -> Result<ApprovalVerification, ModuleError> {
        Ok(ApprovalVerification {
            valid: false,
            status: "rejected".to_string(),
            reason: Some("unsupported".to_string()),
            approval_correlation_id: None,
        })
    }
    async fn consume_approval(
        &self,
        _: &str,
        _: &ApprovalBinding,
        _: i64,
    ) -> Result<ApprovalConsumeResult, ModuleError> {
        Ok(ApprovalConsumeResult {
            consumed: false,
            status: "rejected".to_string(),
            reason: Some("unsupported".to_string()),
            approval_correlation_id: None,
        })
    }
}

#[tokio::test]
async fn approval_handler_can_report_failure_rather_than_rejection() {
    let handler = AsyncFailHandler;
    let err = handler
        .request_approval(&make_request("executor.crm.delete"))
        .await
        .expect_err("a failing decision must surface as Err, not as a rejection");
    assert_eq!(err.code, ErrorCode::GeneralInternalError);
    assert!(err.message.contains("approval service unreachable"));
}

#[tokio::test]
async fn approval_handler_coerces_to_trait_object_and_shares_context_data() {
    let calls = Arc::new(AtomicUsize::new(0));
    let handlers: Vec<Arc<dyn ApprovalHandler>> = vec![
        Arc::new(InMemoryApprovalHandler::new("approved")),
        Arc::new(CountingApproveHandler {
            calls: Arc::clone(&calls),
        }),
    ];

    let request = make_request("executor.crm.delete");
    let ctx = request.context.clone().expect("context present");
    ctx.data.write().insert("seen".to_string(), json!(false));

    for handler in &handlers {
        let result = handler.request_approval(&request).await.expect("resolves");
        assert_eq!(result.status, "approved");
    }
    assert_eq!(calls.load(Ordering::SeqCst), 1);
    assert_eq!(ctx.data.read().get("seen"), Some(&json!(true)));
}

// ---------------------------------------------------------------------------
// #103 — semantic constructors (api-surface-conventions.md §9.2 rule 4)
// ---------------------------------------------------------------------------

// [approval-result-constructors] A default-constructed `ApprovalResult` is
// structurally valid and semantically empty — `status` is `""`, which is not a
// decision. The constructors are what stop a caller producing one.
#[test]
fn approval_result_constructors_set_a_canonical_status() {
    assert_eq!(ApprovalResult::default().status, "");

    let approved = ApprovalResult::approved("slack_user");
    assert_eq!(approved.status, "approved");
    assert_eq!(approved.approved_by.as_deref(), Some("slack_user"));
    assert!(approved.reason.is_none());

    let rejected = ApprovalResult::rejected("out of budget");
    assert_eq!(rejected.status, "rejected");
    assert_eq!(rejected.reason.as_deref(), Some("out of budget"));
    assert!(rejected.approved_by.is_none());
}

// [change-constructor] `Change` has three required fields and no `Default`
// path that fills them; `#[non_exhaustive]` blocks a downstream struct
// literal, so the constructor is the only usable construction path from a
// foreign crate.
#[test]
fn change_and_preview_result_constructors_set_the_required_fields() {
    use apcore::{Change, PreviewResult};

    let mut change = Change::new("delete", "users.42", "Delete user 42");
    assert_eq!(change.action, "delete");
    assert_eq!(change.target, "users.42");
    assert_eq!(change.summary, "Delete user 42");
    assert!(change.before.is_none() && change.after.is_none());
    assert!(change.extra.is_empty());

    change.before = Some(json!({ "active": true }));

    let preview = PreviewResult::new(vec![change]);
    assert_eq!(preview.changes.len(), 1);
    assert_eq!(preview.changes[0].action, "delete");

    // Round-trips through the wire format the RFC defines.
    let wire = serde_json::to_value(&preview).expect("serializes");
    assert_eq!(wire["changes"][0]["summary"], "Delete user 42");
}
