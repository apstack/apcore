//! Opt-in artifact reference metadata and authorized host storage reads.

use async_trait::async_trait;
use serde::{Deserialize, Deserializer, Serialize};
use serde_json::Value;

use crate::{Identity, ModuleError};

/// Largest artifact size that round-trips in all SDKs' JSON number APIs.
pub const MAX_ARTIFACT_BYTES: u64 = 9_007_199_254_740_991;
/// Default per-read budget in bytes.
pub const DEFAULT_ARTIFACT_READ_LIMIT: u64 = 8 * 1024 * 1024;

/// Wire-safe metadata for an immutable object in a host-selected store.
#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
pub struct ArtifactRef {
    /// Opaque identifier scoped to the store. It carries no authority.
    pub id: String,
    /// Canonical lowercase media type without parameters.
    pub media_type: String,
    /// Exact byte count of the artifact content.
    pub size_bytes: u64,
}

impl ArtifactRef {
    /// Construct and validate an artifact reference.
    pub fn new(
        id: impl Into<String>,
        media_type: impl Into<String>,
        size_bytes: u64,
    ) -> Result<Self, ModuleError> {
        let reference = Self {
            id: id.into(),
            media_type: media_type.into(),
            size_bytes,
        };
        reference.validate()?;
        Ok(reference)
    }

    /// Validate the metadata without consulting a store.
    pub fn validate(&self) -> Result<(), ModuleError> {
        if (1..=128).contains(&self.id.len())
            && self
                .id
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-'))
            && is_media_type(&self.media_type)
            && self.size_bytes <= MAX_ARTIFACT_BYTES
        {
            Ok(())
        } else {
            Err(ModuleError::invalid_input("Invalid artifact reference"))
        }
    }
}

impl<'de> Deserialize<'de> for ArtifactRef {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let raw = Value::deserialize(deserializer)?;
        let Some(fields) = raw.as_object().filter(|fields| fields.len() == 3) else {
            return Err(serde::de::Error::custom("Invalid artifact reference"));
        };
        let parts = || {
            Some((
                fields.get("id")?.as_str()?,
                fields.get("media_type")?.as_str()?,
                safe_byte_count(fields.get("size_bytes")?)?,
            ))
        };
        let (id, media_type, size_bytes) =
            parts().ok_or_else(|| serde::de::Error::custom("Invalid artifact reference"))?;
        Self::new(id, media_type, size_bytes)
            .map_err(|_| serde::de::Error::custom("Invalid artifact reference"))
    }
}

pub(crate) fn safe_byte_count(value: &Value) -> Option<u64> {
    if let Some(bytes) = value.as_u64() {
        return (bytes <= MAX_ARTIFACT_BYTES).then_some(bytes);
    }
    let bytes = value.as_f64()?;
    // JSON Schema treats integral JSON numbers as integers even with a decimal
    // point. Within the safe-number range the conversion is exact.
    if (0.0..=9_007_199_254_740_991.0).contains(&bytes) && bytes.fract() == 0.0 {
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        Some(bytes as u64)
    } else {
        None
    }
}

pub(crate) fn is_media_type(media_type: &str) -> bool {
    fn component(value: &str) -> bool {
        fn alphanumeric(byte: u8) -> bool {
            byte.is_ascii_lowercase() || byte.is_ascii_digit()
        }
        let mut bytes = value.bytes();
        value.len() <= 127
            && bytes.next().is_some_and(alphanumeric)
            && bytes.all(|byte| alphanumeric(byte) || b"!#$&^_.+-".contains(&byte))
    }

    media_type
        .split_once('/')
        .is_some_and(|(kind, subtype)| component(kind) && component(subtype))
}

/// Authorized bytes and the authoritative metadata returned by a host store.
#[derive(Clone, Eq, PartialEq)]
pub struct ArtifactContent {
    /// The metadata actually associated with the stored bytes.
    pub r#ref: ArtifactRef,
    /// A copy of the immutable content held by the store.
    pub content: Vec<u8>,
}

/// A trusted host's artifact read boundary.
#[async_trait]
pub trait ArtifactStore: Send + Sync {
    /// Read the current artifact under the caller's authority and byte budget.
    ///
    /// Implementations check authorization and expiry on each call and bound
    /// reads before materializing content. Missing, expired, unauthorized, and
    /// over-budget objects return `None`.
    async fn read(
        &self,
        id: &str,
        identity: &Identity,
        max_bytes: u64,
    ) -> Result<Option<ArtifactContent>, ModuleError>;
}

/// Check a reference, fetch bounded bytes, and verify the returned metadata.
///
/// The identity must come from trusted authentication. `None` uses the
/// default limit. A budget outside the safe-integer range is invalid.
pub async fn read_artifact(
    store: &dyn ArtifactStore,
    reference: &ArtifactRef,
    identity: &Identity,
    limit: Option<u64>,
) -> Result<Option<ArtifactContent>, ModuleError> {
    reference.validate()?;
    if identity.id().is_empty() {
        return Err(ModuleError::invalid_input(
            "Artifact reads require an authenticated identity",
        ));
    }
    let limit = limit.unwrap_or(DEFAULT_ARTIFACT_READ_LIMIT);
    if limit > MAX_ARTIFACT_BYTES {
        return Err(ModuleError::invalid_input("Invalid artifact read limit"));
    }
    if reference.size_bytes > limit {
        return Ok(None);
    }
    let content = store
        .read(&reference.id, identity, reference.size_bytes)
        .await?;
    Ok(content.filter(|stored| {
        &stored.r#ref == reference
            && u64::try_from(stored.content.len()) == Ok(reference.size_bytes)
    }))
}
