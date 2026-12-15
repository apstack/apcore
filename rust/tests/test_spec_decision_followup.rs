//! Follow-up regressions for the sync findings that were escalated as
//! NEEDS-SPEC-DECISION and have now been decided in the spec repo (`apcore`).
//!
//! Authority:
//!   - T1: `docs/features/core-executor.md` §Pipeline Hardening + the peer
//!     implementations (`apcore-python/src/apcore/pipeline.py`,
//!     `apcore-typescript/src/pipeline.ts`) — `remove`/`replace`/`insert_*`
//!     raise the dedicated step error codes, not a generic invalid-input.
//!   - T2: no cross-field `global_timeout >= default_timeout` constraint
//!     exists in PROTOCOL_SPEC §9.3 or either peer; the per-module timeout is
//!     clamped by the remaining global deadline at runtime instead.
//!   - T3/T4: `Registry.describe` / `Registry.export_schema` envelopes must be
//!     identical across SDKs so a polyglot consumer reads the same document.
//!   - T5: PROTOCOL_SPEC §9.1 / §9.3 step 1 — only `version` and
//!     `project.name` are required, evaluated against the DECLARED document.
//!   - T6: protocol-spec §5.12.5 (D-139) — every automatic mode rejects
//!     targets lacking an inferable schema rather than registering a fallback.

#![allow(clippy::pedantic, clippy::all)]

use std::collections::HashMap;

use apcore::context::Context;
use apcore::errors::{ErrorCode, ModuleError};
use apcore::module::{Module, ModuleAnnotations};
use apcore::pipeline::{ExecutionStrategy, PipelineContext, Step, StepResult};
use apcore::registry::registry::{ModuleDescriptor, Registry};
use async_trait::async_trait;
use serde_json::{json, Value};

// ---------------------------------------------------------------------------
// Shared helpers
// ---------------------------------------------------------------------------

/// A step whose `removable` / `replaceable` flags are set per-instance.
struct FlagStep {
    name: String,
    removable: bool,
    replaceable: bool,
}

impl FlagStep {
    fn new(name: &str, removable: bool, replaceable: bool) -> Box<dyn Step> {
        Box::new(Self {
            name: name.to_string(),
            removable,
            replaceable,
        })
    }
}

#[async_trait]
impl Step for FlagStep {
    fn name(&self) -> &str {
        &self.name
    }
    fn description(&self) -> &str {
        "test step"
    }
    fn removable(&self) -> bool {
        self.removable
    }
    fn replaceable(&self) -> bool {
        self.replaceable
    }
    async fn execute(&self, _ctx: &mut PipelineContext) -> Result<StepResult, ModuleError> {
        Ok(StepResult::continue_step())
    }
}

fn strategy() -> ExecutionStrategy {
    ExecutionStrategy::new(
        "test",
        vec![
            FlagStep::new("free", true, true),
            FlagStep::new("fixed", false, false),
        ],
    )
    .expect("strategy builds")
}

// ---------------------------------------------------------------------------
// T1 — `remove` / `replace` / `insert_*` must emit the dedicated step codes
// ---------------------------------------------------------------------------

#[test]
fn t1_insert_after_missing_anchor_raises_step_not_found() {
    let mut s = strategy();
    let err = s
        .insert_after("nope", FlagStep::new("new", true, true))
        .expect_err("missing anchor must fail");
    assert_eq!(err.code, ErrorCode::StepNotFound);
}

#[test]
fn t1_insert_before_missing_anchor_raises_step_not_found() {
    let mut s = strategy();
    let err = s
        .insert_before("nope", FlagStep::new("new", true, true))
        .expect_err("missing anchor must fail");
    assert_eq!(err.code, ErrorCode::StepNotFound);
}

#[test]
fn t1_remove_missing_step_raises_step_not_found() {
    let mut s = strategy();
    let err = s.remove("nope").expect_err("missing step must fail");
    assert_eq!(err.code, ErrorCode::StepNotFound);
}

#[test]
fn t1_remove_non_removable_raises_step_not_removable() {
    let mut s = strategy();
    let err = s.remove("fixed").expect_err("fixed step is not removable");
    assert_eq!(err.code, ErrorCode::StepNotRemovable);
}

#[test]
fn t1_replace_missing_step_raises_step_not_found() {
    let mut s = strategy();
    let err = s
        .replace("nope", FlagStep::new("new", true, true))
        .expect_err("missing step must fail");
    assert_eq!(err.code, ErrorCode::StepNotFound);
}

#[test]
fn t1_replace_non_replaceable_raises_step_not_replaceable() {
    let mut s = strategy();
    let err = s
        .replace("fixed", FlagStep::new("fixed", true, true))
        .expect_err("fixed step is not replaceable");
    assert_eq!(err.code, ErrorCode::StepNotReplaceable);
}

/// The `configure_step` vs `replace` split on the MISSING-step code is shared
/// by all three SDKs and deliberate: `configure_step` reports
/// `PIPELINE_STEP_NOT_FOUND`, `replace` reports `STEP_NOT_FOUND`.
#[test]
fn t1_configure_step_missing_keeps_pipeline_step_not_found() {
    let mut s = strategy();
    let err = s
        .configure_step("nope", FlagStep::new("new", true, true))
        .expect_err("missing step must fail");
    assert_eq!(err.code, ErrorCode::PipelineStepNotFound);
}

#[test]
fn t1_configure_step_non_replaceable_raises_step_not_replaceable() {
    let mut s = strategy();
    let err = s
        .configure_step("fixed", FlagStep::new("fixed", true, true))
        .expect_err("fixed step is not replaceable");
    assert_eq!(err.code, ErrorCode::StepNotReplaceable);
}

// ---------------------------------------------------------------------------
// T7 — every duplicate-step-name rejection must emit `STEP_NAME_DUPLICATE`
//
// Same defect class as T1: `ErrorCode::StepNameDuplicate` and
// `ModuleError::step_name_duplicate()` were declared but never constructed,
// while apcore-python (`pipeline.py:218,259,271`) and apcore-typescript
// (`pipeline.ts:235,286,300,355`) raise `StepNameDuplicateError` at every one
// of these sites.
// ---------------------------------------------------------------------------

#[test]
fn t7_constructor_duplicate_step_name_raises_step_name_duplicate() {
    let err = ExecutionStrategy::new(
        "dup",
        vec![
            FlagStep::new("same", true, true),
            FlagStep::new("same", true, true),
        ],
    )
    .expect_err("two steps sharing a name must be rejected at construction");
    assert_eq!(err.code, ErrorCode::StepNameDuplicate);
}

#[test]
fn t7_insert_after_duplicate_step_name_raises_step_name_duplicate() {
    let mut s = strategy();
    let err = s
        .insert_after("free", FlagStep::new("fixed", true, true))
        .expect_err("inserting a step whose name already exists must be rejected");
    assert_eq!(err.code, ErrorCode::StepNameDuplicate);
}

#[test]
fn t7_insert_before_duplicate_step_name_raises_step_name_duplicate() {
    let mut s = strategy();
    let err = s
        .insert_before("free", FlagStep::new("fixed", true, true))
        .expect_err("inserting a step whose name already exists must be rejected");
    assert_eq!(err.code, ErrorCode::StepNameDuplicate);
}

/// The W12 collision guard: renaming a step onto a name held by a *different*
/// step is the same duplicate-name condition, and apcore-typescript raises
/// `StepNameDuplicateError` from `configureStep` for exactly this case.
#[test]
fn t7_replace_with_colliding_name_raises_step_name_duplicate() {
    let mut s = strategy();
    let err = s
        .replace("free", FlagStep::new("fixed", true, true))
        .expect_err("renaming onto an existing step name must be rejected");
    assert_eq!(err.code, ErrorCode::StepNameDuplicate);
    // The strategy must be untouched by a rejected replace.
    assert_eq!(
        s.step_names(),
        vec!["free".to_string(), "fixed".to_string()]
    );
}

#[test]
fn t7_configure_step_with_colliding_name_raises_step_name_duplicate() {
    let mut s = strategy();
    let err = s
        .configure_step("free", FlagStep::new("fixed", true, true))
        .expect_err("renaming onto an existing step name must be rejected");
    assert_eq!(err.code, ErrorCode::StepNameDuplicate);
}

/// The guard must not over-reject: replacing in place (same name) and renaming
/// to a genuinely fresh name both stay legal.
#[test]
fn t7_replace_in_place_and_rename_to_fresh_name_are_not_duplicates() {
    let mut s = strategy();
    s.replace("free", FlagStep::new("free", true, true))
        .expect("replacing in place is legal");
    s.replace("free", FlagStep::new("renamed", true, true))
        .expect("renaming to a fresh name is legal");
    assert_eq!(
        s.step_names(),
        vec!["renamed".to_string(), "fixed".to_string()]
    );
}

// ---------------------------------------------------------------------------
// T3 — `Registry::describe` returns the peer Markdown envelope
// ---------------------------------------------------------------------------

struct DescribedModule;

#[async_trait]
impl Module for DescribedModule {
    fn description(&self) -> &'static str {
        "Add two numbers"
    }
    fn input_schema(&self) -> Value {
        json!({ "type": "object" })
    }
    fn output_schema(&self) -> Value {
        json!({ "type": "object" })
    }
    async fn execute(&self, _inputs: Value, _ctx: &Context<Value>) -> Result<Value, ModuleError> {
        Ok(json!({}))
    }
}

/// A module that overrides `Module::describe()` with a plain human-readable
/// string. Rust has no `hasattr`, so a JSON *string* return is the detectable
/// analogue of the peers' optional `describe()` override.
struct OverrideDescribeModule;

#[async_trait]
impl Module for OverrideDescribeModule {
    fn description(&self) -> &'static str {
        "ignored"
    }
    fn input_schema(&self) -> Value {
        json!({ "type": "object" })
    }
    fn output_schema(&self) -> Value {
        json!({ "type": "object" })
    }
    fn describe(&self) -> Value {
        Value::String("CUSTOM DESCRIBE".to_string())
    }
    async fn execute(&self, _inputs: Value, _ctx: &Context<Value>) -> Result<Value, ModuleError> {
        Ok(json!({}))
    }
}

fn rich_descriptor(id: &str) -> ModuleDescriptor {
    ModuleDescriptor {
        module_id: id.to_string(),
        name: None,
        description: "Add two numbers".to_string(),
        documentation: Some("Long form docs.".to_string()),
        input_schema: json!({
            "type": "object",
            "properties": {
                "a": { "type": "number", "description": "First addend" },
                "b": { "type": "number", "description": "Second addend" }
            },
            "required": ["a"]
        }),
        output_schema: json!({ "type": "object" }),
        version: "1.0.0".to_string(),
        tags: vec!["math".to_string(), "arith".to_string()],
        annotations: Some(ModuleAnnotations::default()),
        examples: vec![],
        metadata: HashMap::new(),
        display: None,
        sunset_date: None,
        dependencies: vec![],
        enabled: true,
    }
}

#[test]
fn t3_describe_missing_module_raises_module_not_found() {
    let registry = Registry::new();
    let err = registry
        .describe("not.registered")
        .expect_err("missing module must error, never a sentinel string");
    assert_eq!(err.code, ErrorCode::ModuleNotFound);
}

#[test]
fn t3_describe_builds_peer_markdown_envelope() {
    let registry = Registry::new();
    registry
        .register_internal(
            "math.add",
            Box::new(DescribedModule),
            rich_descriptor("math.add"),
        )
        .expect("registration succeeds");

    let doc = registry.describe("math.add").expect("module is registered");
    assert!(doc.starts_with("# math.add"), "heading missing: {doc}");
    assert!(
        doc.contains("Add two numbers"),
        "description missing: {doc}"
    );
    assert!(
        doc.contains("**Tags:** math, arith"),
        "tags line missing: {doc}"
    );
    assert!(doc.contains("**Parameters:**"), "parameters missing: {doc}");
    assert!(
        doc.contains("- `a` (number) (required): First addend"),
        "required parameter row missing: {doc}"
    );
    assert!(
        doc.contains("- `b` (number): Second addend"),
        "optional parameter row missing: {doc}"
    );
    assert!(
        doc.contains("**Documentation:**\nLong form docs."),
        "documentation missing: {doc}"
    );
}

#[test]
fn t3_describe_honours_module_supplied_override() {
    let registry = Registry::new();
    registry
        .register_internal(
            "math.custom",
            Box::new(OverrideDescribeModule),
            rich_descriptor("math.custom"),
        )
        .expect("registration succeeds");

    let doc = registry
        .describe("math.custom")
        .expect("module is registered");
    assert_eq!(doc, "CUSTOM DESCRIBE");
}

// ---------------------------------------------------------------------------
// T4 — `Registry::export_schema(name, strict)` returns the aligned envelope
// ---------------------------------------------------------------------------

#[test]
fn t4_export_schema_returns_aligned_envelope() {
    let registry = Registry::new();
    registry
        .register_internal(
            "math.add",
            Box::new(DescribedModule),
            rich_descriptor("math.add"),
        )
        .expect("registration succeeds");

    let exported = registry
        .export_schema("math.add", false)
        .expect("registered module exports a schema");
    assert_eq!(exported["module_id"], json!("math.add"));
    assert_eq!(exported["description"], json!("Add two numbers"));
    assert!(
        exported.get("input_schema").is_some_and(|v| !v.is_null()),
        "polyglot consumers read result['input_schema']: {exported}"
    );
    assert!(
        exported.get("output_schema").is_some_and(|v| !v.is_null()),
        "polyglot consumers read result['output_schema']: {exported}"
    );
}

#[test]
fn t4_export_schema_strict_flag_applies_strict_transform() {
    let registry = Registry::new();
    registry
        .register_internal(
            "math.add",
            Box::new(DescribedModule),
            rich_descriptor("math.add"),
        )
        .expect("registration succeeds");

    let strict = registry
        .export_schema("math.add", true)
        .expect("registered module exports a schema");
    assert_eq!(
        strict["input_schema"]["additionalProperties"],
        json!(false),
        "strict mode must disallow additionalProperties: {strict}"
    );
}

#[test]
fn t4_export_schema_returns_none_for_unregistered_module() {
    let registry = Registry::new();
    assert!(registry.export_schema("not.registered", false).is_none());
}

// ---------------------------------------------------------------------------
