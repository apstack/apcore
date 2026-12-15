//! Minimal ACL provider contract used by the Core pipeline.
//!
//! Host-owned authorizers can supply call and visibility decisions through this
//! adapter for the legacy pipeline. The official rule engine lives in Kit.

use std::sync::Arc;

use crate::context::Context;
use serde::{Deserialize, Serialize};

/// Provider used by the built-in ACL step and capability discovery.
#[async_trait::async_trait]
pub trait AclProvider: Send + Sync + std::fmt::Debug {
    /// Structured access decision for one call.
    fn check_access(
        &self,
        caller_id: Option<&str>,
        target_id: &str,
        context: Option<&Context<serde_json::Value>>,
        inputs: Option<&serde_json::Value>,
    ) -> AccessDecision;

    /// Async access decision used by the live pipeline.
    ///
    /// The default calls the synchronous method. A provider that supports
    /// async conditions overrides this.
    async fn check_access_async(
        &self,
        caller_id: Option<&str>,
        target_id: &str,
        context: Option<&Context<serde_json::Value>>,
        inputs: Option<&serde_json::Value>,
    ) -> AccessDecision {
        self.check_access(caller_id, target_id, context, inputs)
    }

    /// Downcast hook for host tooling that needs the concrete rule engine.
    fn as_any(&self) -> &dyn std::any::Any;

    /// Visibility proof used by discovery and preflight.
    fn evaluate_visibility(
        &self,
        caller_id: Option<&str>,
        target_id: &str,
        context: Option<&Context<serde_json::Value>>,
    ) -> Option<crate::capability::AccessHint>;
}

/// Shared provider handle.
pub type SharedAclProvider = Arc<dyn AclProvider>;

/// The canonical caller identifier for external invocations.
pub const EXTERNAL_CALLER: &str = "@external";

/// The JSON type of one argument, as carried by a [`GovernanceProjection`].
///
/// A type name, never a value — see the type-level note on
/// [`GovernanceProjection`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum JsonType {
    /// `null`
    Null,
    /// `true` / `false`
    Boolean,
    /// Any JSON number, integral or not.
    Number,
    /// A JSON string.
    String,
    /// A JSON array.
    Array,
    /// A JSON object.
    Object,
}

impl JsonType {
    /// The canonical lowercase name, matching `ExecutionPolicy`'s call-site
    /// shape vocabulary (§7.9.6 rule 3) and JSON Schema's `type` keyword.
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Null => "null",
            Self::Boolean => "boolean",
            Self::Number => "number",
            Self::String => "string",
            Self::Array => "array",
            Self::Object => "object",
        }
    }

    fn of(value: &serde_json::Value) -> Self {
        match value {
            serde_json::Value::Null => Self::Null,
            serde_json::Value::Bool(_) => Self::Boolean,
            serde_json::Value::Number(_) => Self::Number,
            serde_json::Value::String(_) => Self::String,
            serde_json::Value::Array(_) => Self::Array,
            serde_json::Value::Object(_) => Self::Object,
        }
    }
}

/// The **governance projection** of a call's arguments — the only view of them
/// the ACL ever sees (PROTOCOL_SPEC §6.1.8).
///
/// It carries the argument **key set** and each key's JSON type, and it
/// **cannot carry a value**: there is no field for one. A projection that
/// structurally cannot hold a value cannot leak one, whatever a future
/// predicate does with it — which is the whole reason the type exists rather
/// than a `&serde_json::Value` being passed down.
///
/// # Why not `context.redacted_inputs`
///
/// §6.1.8 rule 3 is a MUST NOT, for two independent reasons. Its documented
/// contract is safe *logging*, not "input to a security decision", and one
/// field serving both will eventually break one of them in a change made for
/// the other. And it is not even safe here: redaction is driven by
/// `x-sensitive` markers in the module's input schema, so a module with no
/// input schema gets no field redaction at all and `redacted_inputs` is a raw
/// copy of the arguments.
///
/// # `_approval_token` is not an argument
///
/// The framework-owned Phase B resume token (§7.4) is excluded, on the same
/// grounds §7.9.6 rule 5 excludes it from policy resolution: it is a
/// protocol-level key, not caller input. Excluding it also keeps Step 4's
/// verdict identical across the approval suspend/resume boundary, which §7.4
/// re-enters from Step 1 with the token present in `arguments`.
///
/// # It cannot be forged
///
/// §6.1.8 rule 3: the projection **MUST** be computed by the framework and
/// **MUST NOT** be accepted from caller-supplied input. A caller that could
/// supply its own would satisfy `has_none_of` for a call whose arguments say
/// otherwise, turning the condition into a caller-controlled switch.
///
/// apcore-rust satisfies this **structurally**, not with a runtime check.
/// This type derives no serde traits, so there is no way to build one from a
/// wire payload at all; it is carried on `PipelineContext`, which is
/// framework-internal and never deserialized; and [`Context`] — the object
/// that *is* deserialized from the wire — does not carry it, which is one of
/// the reasons the projection did not go there. `projection_forgery_tests`
/// below pins all three, so a later change that adds `Deserialize` or moves
/// the field onto `Context` fails a test rather than opening the hole quietly.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct GovernanceProjection {
    /// Key -> JSON type. `BTreeMap` so iteration order is the document order a
    /// diagnostic reader expects, and identical across runs.
    keys: std::collections::BTreeMap<String, JsonType>,
}

impl GovernanceProjection {
    /// Project a call's arguments (PROTOCOL_SPEC §6.1.8 rule 2).
    ///
    /// Top-level keys only: §6.1.7's three predicates are defined over the
    /// call's argument keys, and descending into nested objects would widen
    /// the projection without widening what can be asked of it.
    ///
    /// Arguments that are not a JSON object project to the empty key set — the
    /// ACL check is Step 4 and input validation is Step 7, so the value here is
    /// whatever the caller passed and may be a scalar, an array, or `null`.
    #[must_use]
    pub fn from_arguments(arguments: &serde_json::Value) -> Self {
        let keys = arguments
            .as_object()
            .map_or_else(std::collections::BTreeMap::new, |obj| {
                obj.iter()
                    .filter(|(key, _)| key.as_str() != crate::policy::APPROVAL_TOKEN_KEY)
                    .map(|(key, value)| (key.clone(), JsonType::of(value)))
                    .collect()
            });
        Self { keys }
    }

    /// Whether the call carried an argument named `key`.
    #[must_use]
    pub fn contains_key(&self, key: &str) -> bool {
        self.keys.contains_key(key)
    }

    /// Projection as a JSON object whose keys are the argument names.
    ///
    /// Values are deliberately `null`: the projection contract exposes the
    /// key set, never the caller's values.
    #[must_use]
    pub fn to_value(&self) -> serde_json::Value {
        serde_json::Value::Object(
            self.keys
                .keys()
                .map(|key| (key.clone(), serde_json::Value::Null))
                .collect(),
        )
    }

    /// The projected key set, in ascending lexicographic order.
    pub fn keys(&self) -> impl Iterator<Item = &str> {
        self.keys.keys().map(String::as_str)
    }

    /// The JSON type of one argument, or `None` when the call did not carry it.
    #[must_use]
    pub fn type_of(&self, key: &str) -> Option<JsonType> {
        self.keys.get(key).copied()
    }

    /// Number of projected keys.
    #[must_use]
    pub fn len(&self) -> usize {
        self.keys.len()
    }

    /// Whether the call carried no arguments at all.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.keys.is_empty()
    }
}

/// The structured result reported by a host access provider (PROTOCOL_SPEC §6.8.1).
///
/// A boolean authorization check can carry authorization but not the
/// second axis of §6.1.6. This type carries both, and is what the Executor
/// consults — the boolean entry points are kept for existing callers and
/// **fail closed** on an approval requirement.
///
/// Marked `#[non_exhaustive]`: it is a spec-derived record that a future
/// revision may widen, and the attribute is the mechanism by which that stays
/// non-breaking. Build one with [`AccessDecision::new`]; the fields are public
/// to read.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct AccessDecision {
    /// `"allow"` or `"deny"` — the authorization result.
    pub access: String,
    /// Whether **this call** must be put to a human before it runs.
    ///
    /// Only ever `true` alongside `access == "allow"`: "denied and needs
    /// approval" is not a state that means anything (§6.1.6).
    ///
    /// The requirement does not have to come from the rule
    /// [`Self::matched_rule_index`] names. An `allow` rule carrying
    /// `approval: required` whose conditions turned out UNEVALUABLE does not
    /// grant, but leaves its requirement **pending**, and whatever grants next
    /// inherits it (§6.1.1 rule 5, spec v1.29.0) — including
    /// `default_effect: allow`, where `matched_rule_index` is `None`.
    pub approval_required: bool,
    /// Index of the rule that decided, in definition order, or `None` when the
    /// decision came from `default_effect` or from an empty rule list.
    ///
    /// It names the rule that decided **`access`**, which since spec v1.29.0
    /// need not be the rule the approval requirement came from: `None`
    /// alongside `approval_required: true` is a legal combination (§6.9 row 2).
    pub matched_rule_index: Option<usize>,
    /// Which branch of §6.3 produced the decision: `"rule_match"`,
    /// `"default_effect"` or `"no_rules"`.
    pub reason: String,
}

impl AccessDecision {
    /// Build a decision. Provided because `#[non_exhaustive]` removes
    /// struct-literal construction for downstream crates
    /// (`api-surface-conventions.md` §9.2 rule 2).
    #[must_use]
    pub fn new(
        access: impl Into<String>,
        approval_required: bool,
        matched_rule_index: Option<usize>,
        reason: impl Into<String>,
    ) -> Self {
        Self {
            access: access.into(),
            approval_required,
            matched_rule_index,
            reason: reason.into(),
        }
    }

    /// Whether the ACL authorized the call, **ignoring** the approval
    /// requirement.
    ///
    /// This is the authorization axis alone. A caller that is not the approval
    /// gate must separately enforce the approval requirement.
    #[must_use]
    pub fn is_allowed(&self) -> bool {
        self.access == "allow"
    }
}
