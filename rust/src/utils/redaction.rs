// APCore Protocol — Configurable redaction rules
// Spec reference: observability.md §1.5 Configurable Redaction Rules

use regex::{Regex, RegexBuilder};
use serde_json::{Map, Value};

use crate::utils::helpers::match_glob;

/// Default replacement string for redacted values.
pub const DEFAULT_REPLACEMENT: &str = "***REDACTED***";

/// Field names that MUST NEVER be redacted (observability.md §1.5, D-54).
///
/// Correlation identifiers `trace_id`, `caller_id`, `target_id`, `module_id`,
/// and `span_id` MUST always appear in logs unmodified, regardless of any
/// `sensitive_keys` content.
pub const NEVER_REDACT_FIELDS: &[&str] =
    &["trace_id", "caller_id", "target_id", "module_id", "span_id"];

/// Default sensitive-key glob patterns applied when the operator has not
/// supplied `obs.redaction.sensitive_keys` in their Config (D-54, Issue #43 §5).
///
/// An operator-supplied list **replaces** this one; it does not merge
/// (`features/observability.md`, "Canonical default `sensitive_keys`": "the
/// override **replaces** the default; it does not merge"). Both peers were read
/// to confirm the claim rather than assumed: apcore-python passes
/// `_DEFAULT_OBS_REDACTION_SENSITIVE_KEYS` to `config.get` as the FALLBACK
/// argument only (`observability/context_logger.py`,
/// `RedactionConfig.from_config`), and apcore-typescript spreads
/// `DEFAULT_REDACTION_FIELD_PATTERNS` only when the configured value is not an
/// array (`observability/context-logger.ts`, `RedactionConfig.fromConfig`).
/// Neither merges the operator's entries into the defaults.
///
/// Includes snake_case, camelCase, and lowercase parity (`api_key` / `apiKey` /
/// `apikey`) so common framework conventions are covered out of the box.
pub const DEFAULT_SENSITIVE_KEYS: &[&str] = &[
    "_secret_*",
    "password",
    "passwd",
    "secret",
    "token",
    "api_key",
    "apikey",
    "apiKey",
    "access_key",
    "private_key",
    "authorization",
    "auth",
    "credential",
    "cookie",
    "session",
    "bearer",
];

pub(crate) const DEFAULT_MAX_REGEX_SCAN_LENGTH: usize = 65_536;
const MAX_PORTABLE_SCAN_LENGTH: u64 = (1 << 53) - 1;

/// Runtime-configurable redaction rules layered on top of schema-level
/// (`x-sensitive`) annotations.
#[derive(Debug, Clone)]
pub struct RedactionConfig {
    /// Glob-dialect entries (those containing `*` or `?`), LOWER-CASED.
    ///
    /// PROTOCOL_SPEC 10.6.1: they are matched with Algorithm A25 against the
    /// lower-cased field name, so the case fold applies to the pattern AND the
    /// name alike. Storing them folded is what makes that structural rather
    /// than a call-site convention: the previous code lowered only the name,
    /// so `"*Token*"` — or any capitalised spelling — was a perfectly valid
    /// pattern that matched nothing, redacting in Python and TypeScript and
    /// leaving PLAINTEXT here, with no warning (#117 section 1).
    field_patterns: Vec<String>,
    /// Plain substring patterns in normalized and separator-free forms.
    field_substrings: Vec<(String, String)>,
    value_patterns: Vec<Regex>,
    max_regex_scan_length: Option<usize>,
    replacement: String,
}

/// Normalize a key or pattern for cross-separator, case-insensitive substring
/// matching (D-54). Lower-cases the input, treats `-` / `_` / whitespace as
/// equivalent, and inserts an `_` at every `lowercase->uppercase` boundary so
/// camelCase keys like `AccessKey` match the `access_key` substring pattern.
#[must_use]
pub fn normalize_key_for_match(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 4);
    let mut prev_lower = false;
    for ch in s.chars() {
        if ch.is_ascii_uppercase() && prev_lower {
            out.push('_');
        }
        out.push(ch);
        prev_lower = ch.is_ascii_lowercase() || ch.is_ascii_digit();
    }
    out.to_lowercase()
        .replace('-', "_")
        .replace(char::is_whitespace, "_")
}

impl Default for RedactionConfig {
    fn default() -> Self {
        Self::new()
    }
}

impl RedactionConfig {
    /// Create an empty redaction config (no rules, default replacement).
    #[must_use]
    pub fn new() -> Self {
        Self {
            field_patterns: Vec::new(),
            field_substrings: Vec::new(),
            value_patterns: Vec::new(),
            max_regex_scan_length: None,
            replacement: DEFAULT_REPLACEMENT.to_string(),
        }
    }

    /// Construct a redaction config seeded with the canonical default
    /// `sensitive_keys` list (D-54). The 16-entry list is the spec-defined
    /// superset shipped by every SDK when no operator override is supplied.
    /// Operator overrides MUST replace this list, not merge.
    #[must_use]
    pub fn with_default_sensitive_keys() -> Self {
        let mut cfg = Self::new();
        for key in DEFAULT_SENSITIVE_KEYS {
            cfg.add_sensitive_key(key);
        }
        cfg
    }

    /// Construct a redaction config with the canonical default sensitive_keys
    /// list. Equivalent to [`Self::with_default_sensitive_keys`], and the
    /// counterpart of apcore-python's `RedactionConfig.default()` classmethod.
    ///
    /// Note the one-letter trap: the DERIVED [`Default`] impl
    /// (`RedactionConfig::default()`, no `s`) yields zero rules and an empty
    /// replacement string, not this policy.
    #[must_use]
    pub fn defaults() -> Self {
        Self::with_default_sensitive_keys()
    }

    /// Append one entry to the matcher (PROTOCOL_SPEC 10.6.1).
    ///
    /// An entry containing `*` or `?` is a glob-dialect pattern stored
    /// lower-cased and matched with A25; anything else is a substring stored
    /// pre-normalized. `[` is not a trigger and a pattern can never fail.
    fn add_sensitive_key(&mut self, key: &str) {
        if key.is_empty() {
            return;
        }
        // PROTOCOL_SPEC 10.6.1: `[` is NOT a trigger. Brackets are literals
        // under A25 (9.2.3 requirement 4), so `[!p]assword` carries no `*` and
        // no `?` and is an ordinary substring — inert, rather than read as a
        // negated character class the way `glob::Pattern` read it. There is
        // also nothing left to fail: A25 has no parse phase, so an entry can
        // no longer be silently dropped as an "invalid glob".
        if key.contains(['*', '?']) {
            self.field_patterns.push(key.to_lowercase());
        } else {
            let normalized = normalize_key_for_match(key);
            let compact = normalized.replace('_', "");
            self.field_substrings.push((normalized, compact));
        }
    }

    /// Builder entry point.
    #[must_use]
    pub fn builder() -> RedactionConfigBuilder {
        RedactionConfigBuilder::default()
    }

    /// Apply both field-name and value-pattern rules to a JSON value in place.
    /// Fields named in [`NEVER_REDACT_FIELDS`] are excluded.
    pub fn redact(&self, value: &mut Value) {
        self.redact_inner(value, /*field_name=*/ None);
    }

    fn redact_inner(&self, value: &mut Value, field_name: Option<&str>) {
        // Correlation identifiers are exempt from BOTH redaction rules, not
        // just the field-name one: observability.md ("Implementations MUST NOT
        // redact `trace_id`, `caller_id`, `module_id`, or `span_id`; these
        // correlation fields MUST appear unmodified in every log entry") states
        // the exemption unconditionally. apcore-typescript checks
        // `PROTECTED_LOG_FIELDS` at the top of `_shouldRedact` and
        // apcore-python does the same at the top of `_apply_redaction_config`,
        // i.e. before either the name rule or the value regex is evaluated.
        // Guarding only the name rule made a `trace_id` whose VALUE happened to
        // match a secret regex get redacted in Rust but not in Python/TS,
        // breaking trace correlation exactly where it matters most.
        let protected = field_name.is_some_and(|name| NEVER_REDACT_FIELDS.contains(&name));

        // Field-name rule applies based on the field this value is bound to.
        if let Some(name) = field_name {
            if !protected && !value.is_null() && self.field_matches(name) {
                *value = Value::String(self.replacement.clone());
                return;
            }
        }

        match value {
            Value::Object(map) => {
                self.redact_object(map);
            }
            Value::Array(arr) => {
                for item in arr.iter_mut() {
                    self.redact_inner(item, None);
                }
            }
            // Value rule. Containers below a protected key are still descended
            // into (matching TS, which recurses through `redact` after
            // `_shouldRedact` returns false) — only the protected field's own
            // scalar value is immune.
            Value::String(s) if !protected && self.value_matches(s) => {
                s.clone_from(&self.replacement);
            }
            _ => {}
        }
    }

    fn redact_object(&self, map: &mut Map<String, Value>) {
        // `iter_mut` hands out the key and its own value slot as independent
        // borrows, so the per-entry decision lives entirely in `redact_inner`
        // and the protected-field guard is encoded in exactly one place.
        for (key, slot) in map.iter_mut() {
            self.redact_inner(slot, Some(key.as_str()));
        }
    }

    /// Check whether a field name matches any sensitive-key entry.
    ///
    /// Glob entries are matched with Algorithm A25 against the lower-cased
    /// name, with the pattern lower-cased at construction so the fold applies
    /// to both sides (PROTOCOL_SPEC 10.6.1 clause 1). Bare substrings are
    /// evaluated against the normalized form (lower-cased, `-`/whitespace
    /// mapped to `_`, and an `_` inserted at every `lowercase->uppercase`
    /// boundary), or the separator-free form so `ACCESSKEY` matches `access_key`.
    #[must_use]
    pub fn field_matches(&self, name: &str) -> bool {
        // Both sides are folded: the patterns at construction, the name here.
        // Folding only the name is a silent bypass on a redaction surface —
        // see the field's own documentation.
        let lowered = name.to_lowercase();
        if self.field_patterns.iter().any(|p| match_glob(p, &lowered)) {
            return true;
        }
        if self.field_substrings.is_empty() {
            return false;
        }
        let normalized = normalize_key_for_match(name);
        let compact = normalized.replace('_', "");
        self.field_substrings
            .iter()
            .any(|(pattern, compact_pattern)| {
                normalized.contains(pattern)
                    || (!compact_pattern.is_empty() && compact.contains(compact_pattern))
            })
    }

    /// Check whether a string must be redacted by the regex rules.
    /// Strings over the scan limit are redacted in full without running a pattern.
    #[must_use]
    pub fn value_matches(&self, value: &str) -> bool {
        !self.value_patterns.is_empty()
            && (value.len()
                > self
                    .max_regex_scan_length
                    .unwrap_or(DEFAULT_MAX_REGEX_SCAN_LENGTH)
                || self.value_patterns.iter().any(|r| r.is_match(value)))
    }

    /// The configured replacement string.
    #[must_use]
    pub fn replacement(&self) -> &str {
        &self.replacement
    }

    /// Replace the value patterns, compiling them with the standard match flags.
    pub fn with_regex_patterns<I, S>(mut self, patterns: I) -> Result<Self, RedactionConfigError>
    where
        I: IntoIterator<Item = S>,
        S: Into<String>,
    {
        self.value_patterns = Self::builder()
            .value_patterns(patterns)
            .try_build()?
            .value_patterns;
        Ok(self)
    }
}

/// Builder for [`RedactionConfig`]. Returns errors for malformed patterns.
#[derive(Debug, Default)]
pub struct RedactionConfigBuilder {
    field_patterns: Vec<String>,
    sensitive_keys: Vec<String>,
    value_patterns: Vec<String>,
    max_regex_scan_length: Option<usize>,
    replacement: Option<String>,
}

#[derive(Debug, thiserror::Error)]
pub enum RedactionConfigError {
    // `InvalidFieldPattern` was removed in v1.37.0: PROTOCOL_SPEC 9.2.3
    // requirement 2 makes every string a valid A25 pattern, so a field pattern
    // has no failure mode left. The variant it replaced existed only because
    // `glob::Pattern` rejects `a[b` and `a**b`.
    #[error("invalid value regex '{pattern}': {source}")]
    InvalidValuePattern {
        pattern: String,
        #[source]
        source: regex::Error,
    },
    #[error("max_regex_scan_length must be a nonnegative safe integer")]
    InvalidScanLength,
}

impl RedactionConfigBuilder {
    #[must_use]
    pub fn field_patterns<I, S>(mut self, patterns: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: Into<String>,
    {
        self.field_patterns
            .extend(patterns.into_iter().map(Into::into));
        self
    }

    #[must_use]
    pub fn value_patterns<I, S>(mut self, patterns: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: Into<String>,
    {
        self.value_patterns
            .extend(patterns.into_iter().map(Into::into));
        self
    }

    /// Limit regex scanning to this many UTF-8 bytes per string.
    #[must_use]
    pub fn max_regex_scan_length(mut self, bytes: usize) -> Self {
        self.max_regex_scan_length = Some(bytes);
        self
    }

    /// Append `sensitive_keys` entries (D-54). Each entry is auto-detected:
    /// strings containing `*` or `?` are glob-dialect patterns (A25); bare
    /// strings become case-insensitive substring matchers (with separator +
    /// camelCase normalization). Operator-supplied lists MUST replace the
    /// canonical default — call [`RedactionConfig::with_default_sensitive_keys`]
    /// if you want both.
    #[must_use]
    pub fn sensitive_keys<I, S>(mut self, keys: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: Into<String>,
    {
        self.sensitive_keys.extend(keys.into_iter().map(Into::into));
        self
    }

    #[must_use]
    pub fn replacement(mut self, replacement: impl Into<String>) -> Self {
        self.replacement = Some(replacement.into());
        self
    }

    /// Compile the value regexes. Returns an error if any is malformed.
    ///
    /// Field patterns can no longer fail: PROTOCOL_SPEC 9.2.3 requirement 2
    /// makes every string a valid A25 pattern, so there is nothing left to
    /// reject. They are lower-cased here for the same reason
    /// [`RedactionConfig::add_sensitive_key`] does — the case fold has to
    /// reach the pattern, not only the field name.
    pub fn try_build(self) -> Result<RedactionConfig, RedactionConfigError> {
        if self.max_regex_scan_length.is_some_and(|length| {
            u64::try_from(length).map_or(true, |length| length > MAX_PORTABLE_SCAN_LENGTH)
        }) {
            return Err(RedactionConfigError::InvalidScanLength);
        }
        let field_patterns: Vec<String> = self
            .field_patterns
            .into_iter()
            .map(|p| p.to_lowercase())
            .collect();
        let value_patterns = self
            .value_patterns
            .into_iter()
            .map(|p| {
                // Case-insensitive, as `from_config` and the other two SDKs
                // compile `regex_patterns` — the same pattern must not redact
                // `SECRET-1` through one constructor and leak it through the other.
                RegexBuilder::new(&p)
                    .case_insensitive(true)
                    .build()
                    .map_err(|source| RedactionConfigError::InvalidValuePattern {
                        pattern: p,
                        source,
                    })
            })
            .collect::<Result<Vec<_>, _>>()?;
        let mut cfg = RedactionConfig {
            field_patterns,
            field_substrings: Vec::new(),
            value_patterns,
            max_regex_scan_length: self.max_regex_scan_length,
            replacement: self
                .replacement
                .unwrap_or_else(|| DEFAULT_REPLACEMENT.to_string()),
        };
        for key in self.sensitive_keys {
            cfg.add_sensitive_key(&key);
        }
        Ok(cfg)
    }

    /// Build, panicking on invalid patterns. Prefer [`Self::try_build`] when
    /// patterns come from external configuration.
    #[must_use]
    pub fn build(self) -> RedactionConfig {
        self.try_build().expect("invalid redaction pattern")
    }
}

#[cfg(test)]
mod regex_scan_limit_tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn limits_the_default_scan_to_65536_utf8_bytes() {
        let regex = RedactionConfig::builder()
            .value_patterns(["sensitive"])
            .build();
        let boundary = "\u{00e9}".repeat(32_768);
        let oversized = format!("{boundary}x");
        let mut value = json!({
            "within": boundary,
            "nested": [oversized],
            "trace_id": oversized,
        });
        regex.redact(&mut value);
        assert_eq!(value["within"], boundary);
        assert_eq!(value["nested"][0], regex.replacement());
        assert_eq!(value["trace_id"], oversized);
        let mut value = json!(oversized);
        RedactionConfig::new().redact(&mut value);
        assert_eq!(value, oversized);
    }

    #[test]
    fn reads_the_configured_scan_limit_and_uses_the_configured_replacement() {
        let rules = RedactionConfig::builder()
            .value_patterns(["sensitive"])
            .max_regex_scan_length(4)
            .replacement("[HIDDEN]")
            .build();
        let mut value = json!([
            "1234",
            "12345",
            "\u{00e9}\u{00e9}",
            "\u{00e9}\u{00e9}x",
            12345
        ]);
        rules.redact(&mut value);
        assert_eq!(
            value,
            json!(["1234", "[HIDDEN]", "\u{00e9}\u{00e9}", "[HIDDEN]", 12345])
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn field_glob_redacts_matching_field() {
        let cfg = RedactionConfig::builder()
            .field_patterns(["*password*"])
            .build();
        let mut payload = json!({
            "username": "alice",
            "user_password": "hunter2",
        });
        cfg.redact(&mut payload);
        assert_eq!(payload["username"], json!("alice"));
        assert_eq!(payload["user_password"], json!(DEFAULT_REPLACEMENT));
    }

    #[test]
    fn value_regex_redacts_matching_value() {
        let cfg = RedactionConfig::builder()
            .value_patterns([r"^Bearer .*"])
            .build();
        let mut payload = json!({
            "url": "https://api.example.com/data",
            "authorization": "Bearer abc123xyz",
        });
        cfg.redact(&mut payload);
        assert_eq!(payload["authorization"], json!(DEFAULT_REPLACEMENT));
        assert_eq!(payload["url"], json!("https://api.example.com/data"));
    }

    #[test]
    fn never_redact_fields_are_preserved() {
        let cfg = RedactionConfig::builder()
            .field_patterns(["*"]) // would otherwise match everything
            .build();
        let mut payload = json!({
            "trace_id": "trace-1",
            "caller_id": "api.gateway",
            "module_id": "executor.auth",
            "other_field": "secret",
        });
        cfg.redact(&mut payload);
        assert_eq!(payload["trace_id"], json!("trace-1"));
        assert_eq!(payload["caller_id"], json!("api.gateway"));
        assert_eq!(payload["module_id"], json!("executor.auth"));
        assert_eq!(payload["other_field"], json!(DEFAULT_REPLACEMENT));
    }

    #[test]
    fn invalid_regex_returns_error() {
        let result = RedactionConfig::builder()
            .value_patterns(["[invalid"])
            .try_build();
        assert!(result.is_err());
    }
}
