//! ACL audit records and delivery.

use serde::{Deserialize, Serialize};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

/// Audit log entry produced by ACL checks (PROTOCOL_SPEC §6.3.1).
///
/// Marked `#[non_exhaustive]` in the same change that added
/// [`Self::approval_required`] (spec v1.28.0): the field is a breaking
/// addition for downstream struct-literal construction either way, and the
/// attribute is what makes the *next* spec-driven field non-breaking. Build
/// one with `AuditEntry::default()` and mutate, per the migration note the
/// crate uses for every other spec-derived record (apcore#24).
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[non_exhaustive]
pub struct AuditEntry {
    pub timestamp: String,
    pub caller_id: String,
    pub target_id: String,
    pub decision: String,
    pub reason: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub matched_rule: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub matched_rule_index: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub identity_type: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub actor_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub subject_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub delegation_depth: Option<usize>,
    #[serde(default)]
    pub roles: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub call_depth: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub trace_id: Option<String>,
    /// Error message from a condition handler that panicked or returned an error
    /// during evaluation, if any. Cross-language parity with apcore-python
    /// AuditEntry.handler_error and apcore-typescript AuditEntry.handlerError
    /// (sync finding A-D-024).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub handler_error: Option<String>,
    /// Whether the **decision** required this call to be put to a human
    /// (PROTOCOL_SPEC §6.1.6, §6.3.1) — the final value, matching the
    /// [`AccessDecision`] emitted alongside it.
    ///
    /// Usually the matched rule's own requirement, but since spec v1.29.0 it
    /// may also be one raised by an unevaluable `allow` rule that did not
    /// itself match (§6.1.1 rule 5), including on the `default_effect: allow`
    /// path where `matched_rule_index` is `None`. `false` on any `deny`.
    ///
    /// A field **beside** `decision` rather than a third `decision` value:
    /// `decision` is a string downstream consumers parse, and a third value
    /// would break every existing parser (§6.9 row 7). `#[serde(default)]` so
    /// an audit record written before v1.28.0 still deserializes.
    #[serde(default)]
    pub approval_required: bool,
}

/// Type alias for the audit logger callback.
pub type AuditLoggerFn = dyn Fn(&AuditEntry) + Send + Sync;

// ---------------------------------------------------------------------------
// Audit delivery (PROTOCOL_SPEC §6.3.2, apcore#118 decision D-66)
// ---------------------------------------------------------------------------

/// The three settings of an ACL file's `audit:` block.
pub const AUDIT_FIELDS: [&str; 3] = ["enabled", "include_denied", "log_level"];

/// The stable name the default sink emits under (§10.3's event table).
pub const AUDIT_EVENT_NAME: &str = "apcore.acl.audit";

/// An ACL file's `audit:` block, as declared.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AuditConfig {
    pub enabled: bool,
    pub include_denied: bool,
    pub log_level: String,
}

impl Default for AuditConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            include_denied: true,
            log_level: "info".to_string(),
        }
    }
}

/// The ONE effective sink for an ACL, per §6.3.2 requirement 1.
///
/// Never two. A callback supplied through [`super::ACL::set_audit_logger`] or the
/// constructor receives every entry and is not narrowed, levelled or silenced
/// by the `audit:` block: an API argument beats configuration, and the
/// alternative lets a file silently truncate a compliance sink a developer
/// installed deliberately. The block configures the **default sink** and
/// nothing else.
///
/// A sink also owns its failure state. Requirement 5 suppresses diagnostics
/// after the first, scoped to one ACL instance **and one effective sink
/// configuration** — replacing the sink or reloading a configuration that
/// changes it builds a new `AuditSink`, so a new failure is never hidden behind
/// an old one.
pub(super) struct AuditSink {
    callback: Option<Arc<AuditLoggerFn>>,
    /// `None` means the document declared no `audit:` key. Requirement 2:
    /// DECLARATION activates the default sink, never the default value —
    /// `enabled` defaults to true, so reading the merged view would switch a
    /// log record per check on for every ACL file in existence.
    config: Option<AuditConfig>,
    failed: AtomicBool,
}

impl std::fmt::Debug for AuditSink {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AuditSink")
            .field("callback", &self.callback.as_ref().map(|_| "..."))
            .field("config", &self.config)
            .field("failed", &self.failed.load(Ordering::Relaxed))
            .finish()
    }
}

impl Clone for AuditSink {
    fn clone(&self) -> Self {
        // A clone is a NEW sink configuration for requirement 5's purposes: the
        // clone delivers independently, so carrying the original's failure flag
        // across would suppress the clone's first real failure.
        Self::new(self.callback.clone(), self.config.clone())
    }
}

impl AuditSink {
    pub(super) fn new(callback: Option<Arc<AuditLoggerFn>>, config: Option<AuditConfig>) -> Self {
        Self {
            callback,
            config,
            failed: AtomicBool::new(false),
        }
    }

    pub(super) fn is_active(&self) -> bool {
        if self.callback.is_some() {
            return true;
        }
        self.config.as_ref().is_some_and(|c| c.enabled)
    }

    /// Deliver one entry. NEVER propagates (§6.3.2 requirement 3).
    pub(super) fn deliver(&self, entry: &AuditEntry) {
        if let Some(ref callback) = self.callback {
            // Requirement 3, bounded to RECOVERABLE failures. `AuditLoggerFn` is
            // `Fn(&AuditEntry)` with no error channel, so an unwinding panic is
            // the only failure this can contain; a build with `panic = "abort"`
            // cannot be, and the specification says so rather than promising
            // what the language cannot deliver.
            //
            // The default panic hook still prints its own message before this
            // returns. That is the runtime's, not ours: requirement 5 governs
            // the diagnostic THIS sink emits.
            let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                callback(entry);
            }));
            if outcome.is_err() {
                self.report_failure();
            }
            return;
        }
        let Some(ref config) = self.config else {
            return;
        };
        if !config.enabled {
            return;
        }
        if entry.decision == "deny" && !config.include_denied {
            // Requirement 6 — the load-time notice for this is emitted once, at
            // load; withholding here is silent by design.
            return;
        }
        Self::emit_default(entry, config);
    }

    /// §6.3.2 requirement 2 — the default sink.
    ///
    /// All thirteen §6.3.1 fields go out as STRUCTURED data under their
    /// `snake_case` wire names, not interpolated into the message. Without
    /// that, one specification yields three different "structured records"
    /// across the SDKs and nothing downstream consumes all three.
    #[allow(clippy::cognitive_complexity)] // five level arms, one body each
    fn emit_default(entry: &AuditEntry, config: &AuditConfig) {
        macro_rules! emit {
            ($level:expr) => {
                tracing::event!(
                    $level,
                    timestamp = %entry.timestamp,
                    caller_id = %entry.caller_id,
                    target_id = %entry.target_id,
                    decision = %entry.decision,
                    reason = %entry.reason,
                    matched_rule = ?entry.matched_rule,
                    matched_rule_index = ?entry.matched_rule_index,
                    identity_type = ?entry.identity_type,
                    actor_id = ?entry.actor_id,
                    subject_id = ?entry.subject_id,
                    delegation_depth = ?entry.delegation_depth,
                    roles = ?entry.roles,
                    call_depth = ?entry.call_depth,
                    trace_id = ?entry.trace_id,
                    handler_error = ?entry.handler_error,
                    approval_required = entry.approval_required,
                    // The literal, because `tracing` requires one for the
                    // message. `audit_event_name_matches_the_constant` pins it
                    // against AUDIT_EVENT_NAME so the two cannot drift.
                    "apcore.acl.audit"
                )
            };
        }
        match config.log_level.as_str() {
            "trace" | "debug" => emit!(tracing::Level::DEBUG),
            "warn" => emit!(tracing::Level::WARN),
            "error" => emit!(tracing::Level::ERROR),
            _ => emit!(tracing::Level::INFO),
        }
    }

    fn report_failure(&self) {
        if self.failed.swap(true, Ordering::Relaxed) {
            return;
        }
        tracing::warn!(
            "ACL audit delivery failed (the callback panicked). The access decision is \
             unaffected (PROTOCOL_SPEC §6.3.2 requirement 3) — auditing is a side channel \
             and does not hold a veto over access. Further failures from this sink are not \
             reported; replacing the sink or reloading the ACL starts a new report."
        );
    }
}

/// §6.3.2 requirement 1 — name EVERY field the callback overrides.
///
/// Not only the most visible one: an operator who set `include_denied` and
/// `log_level` and hears about one of them has been told the smaller half of
/// what happened.
pub(super) fn warn_audit_block_overridden(
    callback: Option<&Arc<AuditLoggerFn>>,
    config: Option<&AuditConfig>,
) {
    if callback.is_none() || config.is_none() {
        return;
    }
    tracing::warn!(
        fields = %AUDIT_FIELDS
            .iter()
            .map(|f| format!("audit.{f}"))
            .collect::<Vec<_>>()
            .join(", "),
        "An audit logger was supplied to this ACL, so it is the effective sink and the ACL \
         file's 'audit:' block does not apply. The callback receives EVERY entry, allow and \
         deny alike. The listed declared settings have no effect (PROTOCOL_SPEC §6.3.2 \
         requirement 1)."
    );
}
