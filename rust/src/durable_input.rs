//! Opt-in preparation of fresh Core calls from host-owned input requests.

use std::fmt;

use serde::{Deserialize, Deserializer};
use serde_json::{json, Map, Value};

use crate::policy::{final_arguments_digest, PolicyEvaluationRequest, APPROVAL_TOKEN_KEY};
use crate::utils::helpers::{safe_json_u64, MAX_SAFE_JSON_INTEGER};
use crate::{Identity, ModuleError};

const REQUEST_ID_KEY: &str = "input_request_id";
const ANSWER_KEY: &str = "answer";
const INPUT_REQUIRED_CODE: &str = "INPUT_REQUIRED";
const INPUT_UNAVAILABLE_CODE: &str = "INPUT_RESUME_UNAVAILABLE";
const INPUT_REQUIRED_MESSAGE: &str = "Additional input is required";

/// Public response for a request that the host already persisted.
///
/// This response carries no UI prompt, business arguments, principal or
/// approval credential. Its request ID is a correlator.
#[derive(Debug, Clone, Eq, PartialEq, thiserror::Error)]
#[error("Additional input is required")]
pub struct InputRequiredError {
    request_id: String,
    expires_at_ms: u64,
}

impl InputRequiredError {
    /// Build the public error from the persisted request's ID and expiry.
    pub fn new(request_id: impl Into<String>, expires_at_ms: u64) -> Result<Self, ModuleError> {
        let request_id = request_id.into();
        if !valid_request_id(&request_id) || !valid_expiry(expires_at_ms) {
            return Err(ModuleError::invalid_input("Invalid input request metadata"));
        }
        Ok(Self {
            request_id,
            expires_at_ms,
        })
    }

    /// Opaque request correlator supplied by the host.
    #[must_use]
    pub fn request_id(&self) -> &str {
        &self.request_id
    }

    /// Expiration in UTC Unix milliseconds.
    #[must_use]
    pub fn expires_at_ms(&self) -> u64 {
        self.expires_at_ms
    }
}

impl From<InputRequiredError> for ModuleError {
    fn from(error: InputRequiredError) -> Self {
        Self::new_custom(INPUT_REQUIRED_CODE, INPUT_REQUIRED_MESSAGE)
            .expect("the durable input error code is reserved by this extension")
            .with_details(
                [
                    ("request_id".to_owned(), Value::String(error.request_id)),
                    ("expires_at_ms".to_owned(), json!(error.expires_at_ms)),
                ]
                .into(),
            )
            .with_retryable(false)
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct DirectOwner {
    issuer: String,
    #[serde(rename = "type")]
    identity_type: String,
    id: String,
}

impl DirectOwner {
    fn matches(&self, identity: &Identity) -> bool {
        !self.issuer.is_empty()
            && !self.identity_type.is_empty()
            && !self.id.is_empty()
            && identity.on_behalf_of().is_none()
            && identity.issuer() == Some(self.issuer.as_str())
            && identity.identity_type() == self.identity_type
            && identity.id() == self.id
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct InputRecord {
    request_id: String,
    #[serde(deserialize_with = "deserialize_expiry")]
    expires_at_ms: u64,
    module_id: String,
    module_version: String,
    caller_id: Option<String>,
    owner: DirectOwner,
    arguments: Map<String, Value>,
}

impl InputRecord {
    fn parse(value: &Value) -> Option<Self> {
        // The stored record is closed and requires an explicit caller_id,
        // whose value may be null. Serde would otherwise default a missing
        // Option field to None.
        value.as_object()?.get("caller_id")?;
        let record = Self::deserialize(value).ok()?;
        (valid_request_id(&record.request_id)
            && valid_expiry(record.expires_at_ms)
            && !record.module_id.is_empty()
            && !record.module_version.is_empty()
            && record
                .caller_id
                .as_ref()
                .is_none_or(|caller| !caller.is_empty())
            && [REQUEST_ID_KEY, ANSWER_KEY, APPROVAL_TOKEN_KEY]
                .iter()
                .all(|key| !record.arguments.contains_key(*key)))
        .then_some(record)
    }
}

fn valid_request_id(id: &str) -> bool {
    id.len() == 32
        && id
            .bytes()
            .all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f'))
}

fn deserialize_expiry<'de, D: Deserializer<'de>>(deserializer: D) -> Result<u64, D::Error> {
    let value = Value::deserialize(deserializer)?;
    safe_json_u64(&value).ok_or_else(|| serde::de::Error::custom("Invalid durable input expiry"))
}

fn valid_expiry(expires_at_ms: u64) -> bool {
    (1..=MAX_SAFE_JSON_INTEGER).contains(&expires_at_ms)
}

fn unavailable() -> ModuleError {
    ModuleError::new_custom(INPUT_UNAVAILABLE_CODE, "The input request is unavailable")
        .expect("the durable input error code is reserved by this extension")
        .with_retryable(false)
}

/// Detached arguments and binding for a fresh, ordinarily governed Core call.
///
/// The host composes [`Self::matches`] into its post-validation policy for the
/// target module and rechecks the live request in its effect transaction.
pub struct InputResume {
    module_id: String,
    module_version: String,
    caller_id: Option<String>,
    expires_at_ms: u64,
    owner: DirectOwner,
    arguments: Value,
    arguments_digest: String,
}

impl fmt::Debug for InputResume {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("InputResume")
            .finish_non_exhaustive()
    }
}

impl InputResume {
    /// ID of the module that the host should call afresh.
    #[must_use]
    pub fn module_id(&self) -> &str {
        &self.module_id
    }

    /// A detached argument copy. Add a fresh approval token, if needed, only
    /// to this copy before sending the normal call.
    #[must_use]
    pub fn arguments(&self) -> Value {
        self.arguments.clone()
    }

    /// Check the live final policy input and expiration without I/O.
    ///
    /// Current ACL and approval still determine what the direct actor may do.
    /// The comparison binds the actor's issuer, type and ID.
    #[must_use]
    pub fn matches(&self, policy_request: &PolicyEvaluationRequest, now_ms: i64) -> bool {
        u64::try_from(now_ms).is_ok_and(|now| now < self.expires_at_ms)
            && policy_request.module_id == self.module_id
            && policy_request.module_version.as_deref() == Some(self.module_version.as_str())
            && policy_request.caller_id == self.caller_id
            && policy_request
                .identity
                .as_ref()
                .is_some_and(|identity| self.owner.matches(identity))
            && final_arguments_digest(&policy_request.arguments)
                .is_ok_and(|digest| digest == self.arguments_digest)
    }
}

/// Prepare a fresh call from a host-owned persisted input record.
///
/// `Value::Null` represents a missing record. The identity must come from the
/// current trusted authentication, and `caller_id` must be the effective caller
/// the final policy will see. No credentials are restored from the record.
pub fn prepare_input_resume(
    record: &Value,
    answer: &Value,
    identity: &Identity,
    caller_id: Option<&str>,
    now_ms: i64,
) -> Result<InputResume, ModuleError> {
    let now_ms = u64::try_from(now_ms)
        .ok()
        .filter(|now| *now <= MAX_SAFE_JSON_INTEGER)
        .ok_or_else(|| ModuleError::invalid_input("Invalid input request clock"))?;
    final_arguments_digest(answer)
        .map_err(|_| ModuleError::invalid_input("Input answer is not canonical JSON"))?;
    let record = InputRecord::parse(record).ok_or_else(unavailable)?;
    if now_ms >= record.expires_at_ms
        || record.caller_id.as_deref() != caller_id
        || !record.owner.matches(identity)
    {
        return Err(unavailable());
    }
    let mut arguments = record.arguments;
    arguments.insert(REQUEST_ID_KEY.to_owned(), Value::String(record.request_id));
    arguments.insert(ANSWER_KEY.to_owned(), answer.clone());
    let arguments = Value::Object(arguments);
    // The answer already passed canonicalization, so any failure here was
    // introduced by the persisted business arguments.
    let arguments_digest = final_arguments_digest(&arguments).map_err(|_| unavailable())?;
    Ok(InputResume {
        module_id: record.module_id,
        module_version: record.module_version,
        caller_id: record.caller_id,
        expires_at_ms: record.expires_at_ms,
        owner: record.owner,
        arguments,
        arguments_digest,
    })
}
