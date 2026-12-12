//! Consolidated integration-test binary (apcore#dev-ergonomics).
//!
//! Cargo would otherwise compile every top-level tests/*.rs into its OWN
//! binary (each re-monomorphizing apcore + linking 277 deps, ~20s each).
//! With autotests=false in Cargo.toml, this single aggregator is the
//! integration-test binary for all files that do NOT touch process-global
//! state. One codegen, one link, shared monomorphization.
//!
//! EXCLUDED (kept as separate [[test]] binaries in Cargo.toml so each runs
//! in its own process — they register into the process-global ExecutorSettings
//! namespace registry / mutate env, which cross-pollutes under one binary):
//!   config_bus, config_bus_spec, config_discovery, conformance_test
//!
//! To add a new test file: drop tests/<name>.rs and add a line below
//! (unless it touches global ExecutorSettings/env state — then add a [[test]] entry).

#![allow(clippy::pedantic, clippy::all)] // per-module allows live in each file

mod access_provider;
#[path = "apcore_client_spec.rs"]
mod apcore_client_spec;
#[path = "approval_system_spec.rs"]
mod approval_system_spec;
#[path = "artifact_reference_spec.rs"]
mod artifact_reference_spec;
#[path = "call_chain_guard_spec.rs"]
mod call_chain_guard_spec;
#[path = "cancellation_spec.rs"]
mod cancellation_spec;
#[path = "conformance_env.rs"]
mod conformance_env;
#[path = "conformance_high_drift.rs"]
mod conformance_high_drift;
#[path = "context_object_spec.rs"]
mod context_object_spec;
#[path = "context_serialization_test.rs"]
mod context_serialization_test;
#[path = "core_executor_spec.rs"]
mod core_executor_spec;
#[path = "decorator_bindings_spec.rs"]
mod decorator_bindings_spec;
#[path = "deep_chain_v150_spec.rs"]
mod deep_chain_v150_spec;
#[path = "error_formatter_registry.rs"]
mod error_formatter_registry;
#[path = "error_system_spec.rs"]
mod error_system_spec;
#[path = "identity_immutable_test.rs"]
mod identity_immutable_test;
#[path = "identity_system_spec.rs"]
mod identity_system_spec;
#[path = "integration_test.rs"]
mod integration_test;
#[path = "middleware_system_spec.rs"]
mod middleware_system_spec;
#[path = "module_interface_spec.rs"]
mod module_interface_spec;
#[path = "policy_governance.rs"]
mod policy_governance;
#[path = "registry_system_spec.rs"]
mod registry_system_spec;
#[path = "schema_system_spec.rs"]
mod schema_system_spec;
#[path = "streaming_spec.rs"]
mod streaming_spec;
#[path = "test_approval.rs"]
mod test_approval;
#[path = "test_approval_callback_handler.rs"]
mod test_approval_callback_handler;
#[path = "test_approval_decision_event.rs"]
mod test_approval_decision_event;
#[path = "test_approval_gate_decides_from_live_module.rs"]
mod test_approval_gate_decides_from_live_module;
#[path = "test_canonicalize_name.rs"]
mod test_canonicalize_name;
#[path = "test_module_output_normalization.rs"]
mod test_module_output_normalization;

#[path = "test_approval_request_caller_id_action.rs"]
mod test_approval_request_caller_id_action;
#[path = "test_approval_request_fields_conformance.rs"]
mod test_approval_request_fields_conformance;
#[path = "test_approval_request_live_module_metadata.rs"]
mod test_approval_request_live_module_metadata;
#[path = "test_binding_declarations_survive_registration.rs"]
mod test_binding_declarations_survive_registration;
#[path = "test_builtin_steps.rs"]
mod test_builtin_steps;
#[path = "test_call_chain_guard.rs"]
mod test_call_chain_guard;
#[path = "test_cancel.rs"]
mod test_cancel;
#[path = "test_chunk_shape.rs"]
mod test_chunk_shape;
#[path = "test_client.rs"]
mod test_client;
#[path = "test_context.rs"]
mod test_context;
#[path = "test_context_key.rs"]
mod test_context_key;
#[path = "test_context_key_promotion.rs"]
mod test_context_key_promotion;
#[path = "test_context_keys.rs"]
mod test_context_keys;
#[path = "test_crate_root_exports.rs"]
mod test_crate_root_exports;
#[path = "test_decorator.rs"]
mod test_decorator;
#[path = "test_error_serialization_conformance.rs"]
mod test_error_serialization_conformance;
#[path = "test_errors.rs"]
mod test_errors;
#[path = "test_executor.rs"]
mod test_executor;
#[path = "test_executor_hardening.rs"]
mod test_executor_hardening;
#[path = "test_executor_trace_cancellation_conformance.rs"]
mod test_executor_trace_cancellation_conformance;
#[path = "test_id_conflict_reserved_words_conformance.rs"]
mod test_id_conflict_reserved_words_conformance;
#[path = "test_inject_inbound_flags.rs"]
mod test_inject_inbound_flags;
#[path = "test_inject_malformed_parent_id.rs"]
mod test_inject_malformed_parent_id;
#[path = "test_middleware.rs"]
mod test_middleware;
#[path = "test_middleware_duplicate_detection.rs"]
mod test_middleware_duplicate_detection;
#[path = "test_middleware_hardening_conformance.rs"]
mod test_middleware_hardening_conformance;
mod test_middleware_identity_removal;
#[path = "test_middleware_on_error_single_site.rs"]
mod test_middleware_on_error_single_site;
#[path = "test_module.rs"]
mod test_module;
#[path = "test_module_lifecycle_conformance.rs"]
mod test_module_lifecycle_conformance;
#[path = "test_observability_hardening_conformance.rs"]
mod test_observability_hardening_conformance;
#[path = "test_pipeline_failfast.rs"]
mod test_pipeline_failfast;
#[path = "test_pipeline_hardening_conformance.rs"]
mod test_pipeline_hardening_conformance;
#[path = "test_pipeline_step_middleware.rs"]
mod test_pipeline_step_middleware;
#[path = "test_pipeline_step_middleware_conformance.rs"]
mod test_pipeline_step_middleware_conformance;
#[path = "test_pipeline_tasks.rs"]
mod test_pipeline_tasks;
#[path = "test_pipeline_types.rs"]
mod test_pipeline_types;
#[path = "test_policy_call_site.rs"]
mod test_policy_call_site;
#[path = "test_preflight_disclosure_conformance.rs"]
mod test_preflight_disclosure_conformance;
#[path = "test_redaction_config_conformance.rs"]
mod test_redaction_config_conformance;
#[path = "test_redaction_default_keys.rs"]
mod test_redaction_default_keys;
#[path = "test_redaction_regex_value_types.rs"]
mod test_redaction_regex_value_types;
#[path = "test_ref_sibling_keys_preserved.rs"]
mod test_ref_sibling_keys_preserved;
#[path = "test_register_module_annotations.rs"]
mod test_register_module_annotations;
#[path = "test_registry.rs"]
mod test_registry;
#[path = "test_registry_load_ordering.rs"]
mod test_registry_load_ordering;
#[path = "test_registration_dependencies.rs"]
mod test_registration_dependencies;
#[path = "test_retry_signal.rs"]
mod test_retry_signal;
#[path = "test_schema_export_envelope_conformance.rs"]
mod test_schema_export_envelope_conformance;
#[path = "test_schema_exporter.rs"]
mod test_schema_exporter;
#[path = "test_schema_hardening_conformance.rs"]
mod test_schema_hardening_conformance;
#[path = "test_schema_keyword_parity_conformance.rs"]
mod test_schema_keyword_parity_conformance;
#[path = "test_schema_resolver.rs"]
mod test_schema_resolver;
#[path = "test_schema_strict_conversion_conformance.rs"]
mod test_schema_strict_conversion_conformance;
#[path = "test_schema_validator.rs"]
mod test_schema_validator;
#[path = "test_serde_wire_format.rs"]
mod test_serde_wire_format;
#[path = "test_single_sdk_defects.rs"]
mod test_single_sdk_defects;
#[path = "test_spec_decision_followup.rs"]
mod test_spec_decision_followup;
#[path = "test_stream_chunk_reject.rs"]
mod test_stream_chunk_reject;
#[path = "test_stream_completion.rs"]
mod test_stream_completion;
#[path = "test_stream_phase1_on_error.rs"]
mod test_stream_phase1_on_error;
#[path = "test_streaming_interface.rs"]
mod test_streaming_interface;
#[path = "test_suspend_resume.rs"]
mod test_suspend_resume;
#[path = "test_sync_parity_critical.rs"]
mod test_sync_parity_critical;
#[path = "test_trace_context.rs"]
mod test_trace_context;
#[path = "test_trace_context_conformance.rs"]
mod test_trace_context_conformance;
#[path = "test_true_streaming.rs"]
mod test_true_streaming;
#[path = "test_unified_registry.rs"]
mod test_unified_registry;


#[path = "test_governance_state.rs"]
mod test_governance_state;

#[path = "test_governance_state_conformance.rs"]
mod test_governance_state_conformance;

#[path = "test_v0_21_preview_and_ephemeral.rs"]
mod test_v0_21_preview_and_ephemeral;



#[path = "test_global_deadline_lifetime.rs"]
mod test_global_deadline_lifetime;

#[path = "test_deprecation_warning_cadence.rs"]
mod test_deprecation_warning_cadence;

#[path = "test_registry_describe_d77.rs"]
mod test_registry_describe_d77;



#[path = "test_gate_provider_binding.rs"]
mod test_gate_provider_binding;

#[path = "test_gate_provider_binding_conformance.rs"]
mod test_gate_provider_binding_conformance;

#[path = "test_gate_step_configure.rs"]
mod test_gate_step_configure;


#[path = "test_logging_middleware_redaction.rs"]
mod test_logging_middleware_redaction;
