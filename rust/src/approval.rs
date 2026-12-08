// APCore Protocol — Approval workflow
// Spec reference: Approval requests, results, and handler trait

use async_trait::async_trait;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::future::Future;
use std::pin::Pin;

use crate::context::Context;
use crate::errors::ModuleError;
use crate::module::ModuleAnnotations;

/// Approval request sent before a sensitive operation.
/// Spec §7.3.1: required fields are `module_id`, `arguments`, `context`,
/// `annotations`, `caller_id`, `action`.
///
/// Marked `#[non_exhaustive]` (issue #24) so a future spec revision can add a
/// field without a major version bump. That works by **removing struct-literal
/// construction from every crate but this one** — `..Default::default()`
/// included, since it is itself a struct expression (`error[E0639]`). From a
/// downstream crate, start from `ApprovalRequest::default()` and assign the
/// fields you need; there is no builder for this type. See
/// `api-surface-conventions.md` §9.1.
///
/// In practice the SDK builds this and hands it to your
/// [`ApprovalHandler`]; you rarely construct one outside tests. `module_id`
/// defaults to an empty string and SHOULD be set explicitly.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[non_exhaustive]
pub struct ApprovalRequest {
    pub module_id: String,
    pub arguments: serde_json::Value,
    /// Version of the registration selected for final-scope approval.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub module_version: Option<String>,
    /// Digest of the validated inputs. Present only for final-scope approval.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub canonical_args_digest: Option<String>,
    /// The execution context (`trace_id`, identity, `call_chain`).
    /// Skipped during serialization as Context contains non-serializable runtime refs.
    #[serde(skip)]
    pub context: Option<Context<serde_json::Value>>,
    /// Module behavior annotations (`requires_approval` is guaranteed true).
    #[serde(default)]
    pub annotations: ModuleAnnotations,
    /// The invoking module's canonical ID, read straight off
    /// `context.caller_id` with no substitution — `None` for a top-level /
    /// external call, exactly as `Context::caller_id` is (§5.7), NOT the
    /// `"@external"` sentinel ACL evaluation substitutes internally.
    /// (Decision D-03, spec v1.32.0 §7.3.1.)
    #[serde(default)]
    pub caller_id: Option<String>,
    /// The target module's canonical ID being requested — a flat duplicate of
    /// `module_id`, not a separate free-text label, so a handler can read
    /// `request.action` without cross-referencing `request.module_id` under a
    /// second name. (Decision D-03, spec v1.32.0 §7.3.1.)
    #[serde(default)]
    pub action: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    #[serde(default)]
    pub tags: Vec<String>,
    /// Optional 9-field canonical binding populated in Governed Assembly Mode (0.35 Core Contracts §2.4).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub binding: Option<ApprovalBinding>,
}

impl ApprovalRequest {
    /// Authority to bind when issuing or consuming a durable approval.
    #[must_use]
    pub fn authority_key(&self) -> Option<String> {
        self.context.as_ref()?.identity.as_ref()?.authority_key()
    }
}

/// Outcome of an approval request.
///
/// Marked `#[non_exhaustive]` (issue #24) so a future spec revision can add a
/// field without a major version bump. That works by **removing struct-literal
/// construction from every crate but this one** — `..Default::default()`
/// included, since it is itself a struct expression (`error[E0639]`).
///
/// Prefer the semantic constructors, which set `status` to a canonical value
/// (`api-surface-conventions.md` §9.2 rule 4): [`ApprovalResult::approved`] and
/// [`ApprovalResult::rejected`]. `Default::default()` plus field assignment
/// still works for the `"timeout"` / `"pending"` statuses, but note that
/// `status` then defaults to the **empty string**, which is not a valid
/// decision — a default-constructed value is structurally valid and
/// semantically empty, which is what the constructors exist to prevent.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[non_exhaustive]
pub struct ApprovalResult {
    /// "approved", "rejected", "timeout", or "pending"
    pub status: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub approved_by: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub approval_id: Option<String>,
    /// An optional, non-secret identifier for approval telemetry.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub audit_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub metadata: Option<HashMap<String, serde_json::Value>>,
}

impl ApprovalResult {
    pub(crate) fn observable_id(&self, resume_credential: Option<&str>) -> Option<&str> {
        self.audit_id
            .as_deref()
            .filter(|id| Some(*id) != self.approval_id.as_deref() && Some(*id) != resume_credential)
    }

    /// An `"approved"` result attributed to `by`.
    ///
    /// ```
    /// use apcore::ApprovalResult;
    ///
    /// let result = ApprovalResult::approved("slack_user");
    /// assert_eq!(result.status, "approved");
    /// assert_eq!(result.approved_by.as_deref(), Some("slack_user"));
    /// ```
    #[must_use]
    pub fn approved(by: impl Into<String>) -> Self {
        Self {
            status: "approved".to_string(),
            approved_by: Some(by.into()),
            reason: None,
            approval_id: None,
            audit_id: None,
            metadata: None,
        }
    }

    /// A `"rejected"` result carrying the human-readable `reason`.
    ///
    /// ```
    /// use apcore::ApprovalResult;
    ///
    /// let result = ApprovalResult::rejected("out of budget");
    /// assert_eq!(result.status, "rejected");
    /// assert_eq!(result.reason.as_deref(), Some("out of budget"));
    /// ```
    #[must_use]
    pub fn rejected(reason: impl Into<String>) -> Self {
        Self {
            status: "rejected".to_string(),
            approved_by: None,
            reason: Some(reason.into()),
            approval_id: None,
            audit_id: None,
            metadata: None,
        }
    }
}

/// Trait for handling approval requests.
#[async_trait]
pub trait ApprovalHandler: Send + Sync + std::fmt::Debug {
    /// Request approval for an operation. Returns the result.
    async fn request_approval(
        &self,
        request: &ApprovalRequest,
    ) -> Result<ApprovalResult, ModuleError>;

    /// Check the current status of a pending approval by ID.
    async fn check_approval(&self, approval_id: &str) -> Result<ApprovalResult, ModuleError>;

    /// Whether this handler binds and atomically consumes final-scope credentials.
    /// Immediate approval decisions do not require this capability.
    fn supports_final_scope(&self) -> bool {
        false
    }

    /// Whether durable approvals are atomically bound to the current authority.
    /// An immediate decision does not require this capability.
    fn supports_authority_scope(&self) -> bool {
        false
    }

    /// Validate the current call's identity, target and arguments, then consume the approval.
    async fn check_approval_for_call(
        &self,
        _approval_id: &str,
        _request: &ApprovalRequest,
    ) -> Result<ApprovalResult, ModuleError> {
        Ok(ApprovalResult::rejected(
            "The approval handler does not support scoped resumption",
        ))
    }
}

/// An approval handler that automatically approves all requests.
#[derive(Debug, Clone)]
pub struct AutoApproveHandler;

#[async_trait]
impl ApprovalHandler for AutoApproveHandler {
    async fn request_approval(
        &self,
        _request: &ApprovalRequest,
    ) -> Result<ApprovalResult, ModuleError> {
        Ok(ApprovalResult::approved("auto"))
    }

    async fn check_approval(&self, _approval_id: &str) -> Result<ApprovalResult, ModuleError> {
        Ok(ApprovalResult::approved("auto"))
    }
}

/// The stored form both `CallbackApprovalHandler` constructors erase into.
///
/// Boxing the returned future keeps [`CallbackApprovalHandler`] **non-generic**,
/// so `Box::new(handler)` still coerces to `Box<dyn ApprovalHandler>` and the
/// type can be named in a struct field without a type parameter.
type BoxedApprovalCallback = Box<
    dyn Fn(
            ApprovalRequest,
        ) -> Pin<Box<dyn Future<Output = Result<ApprovalResult, ModuleError>> + Send>>
        + Send
        + Sync,
>;

/// An approval handler that delegates to a user-provided callback.
///
/// The callback is **asynchronous and fallible** — the semantics this name
/// already carries in apcore-python (`Callable[[ApprovalRequest],
/// Coroutine[…, ApprovalResult]]`) and apcore-typescript
/// (`(request) => Promise<ApprovalResult>`). See apcore#104: until spec
/// v1.24.0 the Rust constructor took a synchronous, infallible
/// `Fn(&ApprovalRequest) -> ApprovalResult`, which could express neither an
/// approval decision that performs I/O (a Slack round-trip) nor one that
/// fails. The failure case was the worse of the two: an author whose Slack API
/// was down had to choose between panicking inside the approval gate and
/// returning a `"rejected"` result, which reads in the audit log exactly like a
/// human saying no.
///
/// Use [`Self::new_sync`] for an in-process decision that performs no I/O. It
/// also returns a `Result`, because the silent-rejection hole is independent of
/// the async question.
///
/// `check_approval` returns `"rejected"` by default, since callback handlers
/// typically do not support Phase B async resume.
///
/// # Taking the request by value
///
/// The callback receives an owned [`ApprovalRequest`]. That clone does **not**
/// break the spec's promise that `Context.data` travels by reference:
/// `Context.data`, `cancel_token` and `executor` all sit behind an `Arc`, so
/// the clone shares them. What is deep-copied is `arguments`, `identity` and
/// `call_chain` — the read-only inputs to an approval decision. An approval
/// waits on a human, so one `serde_json::Value` clone against seconds-to-hours
/// of latency is not a cost worth designing around.
///
/// # Example
///
/// ```
/// use apcore::{ApprovalResult, CallbackApprovalHandler};
///
/// let handler = CallbackApprovalHandler::new(|req| async move {
///     // `await` a webhook, a queue, a database — anything.
///     Ok(ApprovalResult::approved(format!("callback:{}", req.module_id)))
/// });
/// ```
pub struct CallbackApprovalHandler {
    callback: BoxedApprovalCallback,
}

impl CallbackApprovalHandler {
    /// Build a handler from an **async, fallible** callback.
    ///
    /// This is an ordinary closure returning an `async move` block; no async
    /// closures (and so no raised MSRV) are involved. `Fut` is boxed on the way
    /// in so the handler type stays non-generic.
    ///
    /// An `Err` propagates out of the approval gate exactly as a raised
    /// exception does in apcore-python and a rejected promise in
    /// apcore-typescript — a failing approval decision is a first-class
    /// outcome, distinct from a rejection.
    ///
    /// ```
    /// use apcore::{ApprovalResult, CallbackApprovalHandler, ErrorCode, ModuleError};
    ///
    /// let handler = CallbackApprovalHandler::new(|_req| async move {
    ///     Err::<ApprovalResult, _>(ModuleError::new(
    ///         ErrorCode::GeneralInternalError,
    ///         "approval service unreachable",
    ///     ))
    /// });
    /// ```
    pub fn new<F, Fut>(callback: F) -> Self
    where
        F: Fn(ApprovalRequest) -> Fut + Send + Sync + 'static,
        Fut: Future<Output = Result<ApprovalResult, ModuleError>> + Send + 'static,
    {
        Self {
            callback: Box::new(move |request| Box::pin(callback(request))),
        }
    }

    /// Build a handler from a **synchronous, fallible** callback, for
    /// in-process decisions that perform no I/O.
    ///
    /// Returns a `Result` to match [`Self::new`]: a policy check that cannot
    /// reach its rule store must be able to say so rather than fabricate a
    /// rejection.
    ///
    /// ```
    /// use apcore::{ApprovalResult, CallbackApprovalHandler};
    ///
    /// let handler = CallbackApprovalHandler::new_sync(|req| {
    ///     Ok(if req.annotations.destructive {
    ///         ApprovalResult::rejected("destructive modules need a human")
    ///     } else {
    ///         ApprovalResult::approved("policy")
    ///     })
    /// });
    /// ```
    pub fn new_sync(
        callback: impl Fn(&ApprovalRequest) -> Result<ApprovalResult, ModuleError>
            + Send
            + Sync
            + 'static,
    ) -> Self {
        Self {
            callback: Box::new(move |request| {
                let result = callback(&request);
                Box::pin(std::future::ready(result))
            }),
        }
    }
}

impl std::fmt::Debug for CallbackApprovalHandler {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("CallbackApprovalHandler")
            .field("callback", &"<closure>")
            .finish()
    }
}

#[async_trait]
impl ApprovalHandler for CallbackApprovalHandler {
    async fn request_approval(
        &self,
        request: &ApprovalRequest,
    ) -> Result<ApprovalResult, ModuleError> {
        (self.callback)(request.clone()).await
    }

    async fn check_approval(&self, _approval_id: &str) -> Result<ApprovalResult, ModuleError> {
        Ok(ApprovalResult::rejected(
            "Phase B not supported by callback handler",
        ))
    }
}

/// An approval handler that automatically denies all requests.
#[derive(Debug, Clone)]
pub struct AlwaysDenyHandler;

#[async_trait]
impl ApprovalHandler for AlwaysDenyHandler {
    async fn request_approval(
        &self,
        _request: &ApprovalRequest,
    ) -> Result<ApprovalResult, ModuleError> {
        Ok(ApprovalResult::rejected("Always denied"))
    }

    async fn check_approval(&self, _approval_id: &str) -> Result<ApprovalResult, ModuleError> {
        Ok(ApprovalResult::rejected("Always denied"))
    }
}

/// 9-field canonical approval binding for single-use governed resume (0.35 Core Contracts §2.4).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ApprovalBinding {
    pub registry_namespace: String,
    pub resolved_module_id: String,
    pub module_version: String,
    pub version_slot: String,
    pub registration_generation: u64,
    pub caller_id: Option<String>,
    pub identity_projection: Option<String>,
    pub canonical_args_digest: String,
    pub digest_encoding_version: String,
}

impl ApprovalBinding {
    pub const DEFAULT_DIGEST_ENCODING_VERSION: &'static str = "apcore-canon-v1";
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ApprovalVerification {
    pub valid: bool,
    pub status: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub approval_correlation_id: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ApprovalConsumeResult {
    pub consumed: bool,
    pub status: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub approval_correlation_id: Option<String>,
}

/// Governed approval handler contract separating read-only Step 7 verify from atomic Step 8 consume.
#[async_trait]
pub trait GovernedApprovalHandler: Send + Sync + std::fmt::Debug {
    async fn request_approval(
        &self,
        request: &ApprovalRequest,
    ) -> Result<ApprovalResult, ModuleError>;

    async fn verify_approval(
        &self,
        credential: &str,
        binding: &ApprovalBinding,
        now_ms: i64,
    ) -> Result<ApprovalVerification, ModuleError>;

    async fn consume_approval(
        &self,
        credential: &str,
        binding: &ApprovalBinding,
        now_ms: i64,
    ) -> Result<ApprovalConsumeResult, ModuleError>;
}

#[derive(Debug, Clone)]
struct StoredGrant {
    binding: ApprovalBinding,
    status: String,
    expires_at_ms: Option<i64>,
    correlation_id: String,
    consumed: bool,
}

/// Pure-memory reference `GovernedApprovalHandler` with atomic single-use CAS semantics.
#[derive(Debug)]
pub struct InMemoryGovernedApprovalHandler {
    default_decision: String,
    grants: std::sync::Mutex<HashMap<String, StoredGrant>>,
    seq: std::sync::atomic::AtomicU64,
    last_issued_credential: std::sync::Mutex<Option<String>>,
}

impl Default for InMemoryGovernedApprovalHandler {
    fn default() -> Self {
        Self::new("rejected")
    }
}

impl InMemoryGovernedApprovalHandler {
    #[must_use]
    pub fn new(default_decision: impl Into<String>) -> Self {
        Self {
            default_decision: default_decision.into(),
            grants: std::sync::Mutex::new(HashMap::new()),
            seq: std::sync::atomic::AtomicU64::new(0),
            last_issued_credential: std::sync::Mutex::new(None),
        }
    }

    /// Return the most recently issued pending bearer credential (out-of-band resume channel).
    #[must_use]
    pub fn last_issued_credential(&self) -> Option<String> {
        self.last_issued_credential
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
    }

    pub fn issue_grant(
        &self,
        credential: impl Into<String>,
        binding: ApprovalBinding,
        status: impl Into<String>,
        expires_at_ms: Option<i64>,
        correlation_id: Option<String>,
    ) -> String {
        let seq = self.seq.fetch_add(1, std::sync::atomic::Ordering::SeqCst) + 1;
        let corr = correlation_id.unwrap_or_else(|| format!("corr-{seq}"));
        let mut guard = self
            .grants
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        guard.insert(
            credential.into(),
            StoredGrant {
                binding,
                status: status.into(),
                expires_at_ms,
                correlation_id: corr.clone(),
                consumed: false,
            },
        );
        corr
    }
}

#[async_trait]
impl GovernedApprovalHandler for InMemoryGovernedApprovalHandler {
    async fn request_approval(
        &self,
        request: &ApprovalRequest,
    ) -> Result<ApprovalResult, ModuleError> {
        let seq = self.seq.fetch_add(1, std::sync::atomic::Ordering::SeqCst) + 1;
        let corr = format!("corr-{seq}");
        let mut res = if self.default_decision == "approved" {
            ApprovalResult::approved("in-memory")
        } else {
            let mut r =
                ApprovalResult::rejected(format!("Default decision: {}", self.default_decision));
            r.status.clone_from(&self.default_decision);
            if self.default_decision == "pending" {
                let cred = format!("cred-{}", uuid::Uuid::new_v4().simple());
                *self
                    .last_issued_credential
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(cred.clone());
                if let Some(binding) = request.binding.clone() {
                    let mut guard = self
                        .grants
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner);
                    guard.insert(
                        cred,
                        StoredGrant {
                            binding,
                            status: "pending".to_string(),
                            expires_at_ms: None,
                            correlation_id: corr.clone(),
                            consumed: false,
                        },
                    );
                }
                // Never place the bearer credential in public approval_id.
                r.approval_id = None;
            }
            r
        };
        res.audit_id = Some(corr);
        Ok(res)
    }

    async fn verify_approval(
        &self,
        credential: &str,
        binding: &ApprovalBinding,
        now_ms: i64,
    ) -> Result<ApprovalVerification, ModuleError> {
        let guard = self
            .grants
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let Some(grant) = guard.get(credential) else {
            return Ok(ApprovalVerification {
                valid: false,
                status: "rejected".to_string(),
                reason: Some("Unknown approval credential".to_string()),
                approval_correlation_id: None,
            });
        };
        if grant.consumed {
            return Ok(ApprovalVerification {
                valid: false,
                status: "consumed".to_string(),
                reason: Some("Approval credential already consumed".to_string()),
                approval_correlation_id: Some(grant.correlation_id.clone()),
            });
        }
        if let Some(exp) = grant.expires_at_ms {
            if now_ms >= exp {
                return Ok(ApprovalVerification {
                    valid: false,
                    status: "expired".to_string(),
                    reason: Some("Approval credential expired".to_string()),
                    approval_correlation_id: Some(grant.correlation_id.clone()),
                });
            }
        }
        if grant.status != "approved" {
            return Ok(ApprovalVerification {
                valid: false,
                status: grant.status.clone(),
                reason: Some(format!("Approval status is {}", grant.status)),
                approval_correlation_id: Some(grant.correlation_id.clone()),
            });
        }
        if &grant.binding != binding {
            return Ok(ApprovalVerification {
                valid: false,
                status: "rejected".to_string(),
                reason: Some("Approval binding mismatch".to_string()),
                approval_correlation_id: Some(grant.correlation_id.clone()),
            });
        }
        Ok(ApprovalVerification {
            valid: true,
            status: "approved".to_string(),
            reason: None,
            approval_correlation_id: Some(grant.correlation_id.clone()),
        })
    }

    async fn consume_approval(
        &self,
        credential: &str,
        binding: &ApprovalBinding,
        now_ms: i64,
    ) -> Result<ApprovalConsumeResult, ModuleError> {
        let mut guard = self
            .grants
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let Some(grant) = guard.get_mut(credential) else {
            return Ok(ApprovalConsumeResult {
                consumed: false,
                status: "rejected".to_string(),
                reason: Some("Unknown approval credential".to_string()),
                approval_correlation_id: None,
            });
        };
        if grant.consumed {
            return Ok(ApprovalConsumeResult {
                consumed: false,
                status: "already_consumed".to_string(),
                reason: Some("Approval credential already consumed".to_string()),
                approval_correlation_id: Some(grant.correlation_id.clone()),
            });
        }
        if let Some(exp) = grant.expires_at_ms {
            if now_ms >= exp {
                return Ok(ApprovalConsumeResult {
                    consumed: false,
                    status: "expired".to_string(),
                    reason: Some("Approval credential expired".to_string()),
                    approval_correlation_id: Some(grant.correlation_id.clone()),
                });
            }
        }
        if grant.status != "approved" || &grant.binding != binding {
            return Ok(ApprovalConsumeResult {
                consumed: false,
                status: "rejected".to_string(),
                reason: Some("Approval binding mismatch or unapproved".to_string()),
                approval_correlation_id: Some(grant.correlation_id.clone()),
            });
        }
        grant.consumed = true;
        Ok(ApprovalConsumeResult {
            consumed: true,
            status: "consumed".to_string(),
            reason: None,
            approval_correlation_id: Some(grant.correlation_id.clone()),
        })
    }
}
