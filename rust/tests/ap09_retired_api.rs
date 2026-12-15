//! AP-09 & AP-07 verification tests for APCore 0.35 Rust Core breaking refactor (§3.2).

use std::sync::{Arc, Mutex};

use apcore::perception::{
    AlertThreshold, ErrorHistory, ErrorHistoryObserver, ThresholdAlertObserver, UsageCollector,
    UsageObserver,
};
use apcore::{
    APCore, APCoreOptions, ApprovalHandler, ErrorCode, InMemoryApprovalHandler, ModuleError,
    OutcomeObserver,
};
use serde_json::{json, Value};

#[test]
fn ap07_core_errors_have_no_hardcoded_system_tool_names() {
    let not_found = ModuleError::module_not_found("billing.charge");
    let disabled = ModuleError::module_disabled("billing.charge");
    for err in [&not_found, &disabled] {
        let guidance = err.ai_guidance.as_deref().unwrap_or("");
        assert!(
            !guidance.contains("system."),
            "ai_guidance must not reference system.* tool names: {guidance}"
        );
    }
}

#[test]
fn ap09_crate_root_does_not_reexport_retired_symbols() {
    let lib_rs = include_str!("../src/lib.rs");
    for retired in [
        "AlwaysDenyHandler",
        "AutoApproveHandler",
        "CallbackApprovalHandler",
        "GovernedApprovalHandler",
        "InMemoryGovernedApprovalHandler",
        "NoopAuditSink",
        "MiddlewareManager",
        "BeforeMiddleware",
        "AfterMiddleware",
        "RetrySignal",
        "ExecutionStrategy",
        "PipelineEngine",
        "BuiltinExecute",
        "build_standard_strategy",
    ] {
        assert!(
            !lib_rs.contains(retired),
            "crate root lib.rs must not re-export retired symbol `{retired}`"
        );
    }
}

#[test]
fn ap09_unified_approval_handler_contract_is_exported() {
    let handler: Arc<dyn ApprovalHandler> = Arc::new(InMemoryApprovalHandler::new("approved"));
    let _opts = APCoreOptions {
        approval_handler: Some(handler),
        ..APCoreOptions::default()
    };
}

#[tokio::test]
async fn ap09_perception_observers_implement_outcome_observer_and_receive_step11_snapshot() {
    let mut client = APCore::local();
    client
        .module(
            "demo.ok",
            "ok module",
            json!({"type": "object"}),
            json!({"type": "object"}),
            None,
            vec![],
            None,
            None,
            vec![],
            None,
            |_inputs, _ctx| Box::pin(async move { Ok(json!({"ok": true})) }),
        )
        .expect("register ok");
    client
        .module(
            "demo.fail",
            "failing module",
            json!({"type": "object"}),
            json!({"type": "object"}),
            None,
            vec![],
            None,
            None,
            vec![],
            None,
            |_inputs, _ctx| {
                Box::pin(async move {
                    Err(ModuleError::new(
                        ErrorCode::ModuleExecuteError,
                        "boom 123456",
                    ))
                })
            },
        )
        .expect("register fail");

    let history = Arc::new(ErrorHistory::new(100, None));
    let usage = Arc::new(UsageCollector::new(60_000, None));
    let alerts: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
    let alerts_clone = Arc::clone(&alerts);

    let err_obs: Arc<dyn OutcomeObserver> =
        Arc::new(ErrorHistoryObserver::new(Arc::clone(&history)));
    let usage_obs: Arc<dyn OutcomeObserver> = Arc::new(UsageObserver::new(Arc::clone(&usage)));
    let alert_obs: Arc<dyn OutcomeObserver> = Arc::new(ThresholdAlertObserver::new(
        AlertThreshold {
            error_rate_threshold: Some(0.5),
            min_samples: 1,
            ..AlertThreshold::default()
        },
        10,
        None,
        Some(Arc::new(move |ev| {
            alerts_clone.lock().unwrap().push(ev.module_id);
        })),
    ));

    let id1 = client.add_outcome_observer(err_obs);
    let _id2 = client.add_outcome_observer(usage_obs);
    let _id3 = client.add_outcome_observer(alert_obs);

    let ok_res = client.call("demo.ok", json!({}), None, None).await;
    assert_eq!(ok_res.unwrap(), json!({"ok": true}));

    let fail_res = client.call("demo.fail", json!({}), None, None).await;
    assert!(fail_res.is_err());

    let entries = history.list_entries(Some("demo.fail"));
    assert_eq!(entries.len(), 1);
    assert_eq!(entries[0].error_code, "MODULE_EXECUTE_ERROR");

    let stats_ok = usage.get_stats("demo.ok");
    assert_eq!(stats_ok.call_count, 1);
    assert_eq!(stats_ok.error_count, 0);

    let stats_fail = usage.get_stats("demo.fail");
    assert_eq!(stats_fail.call_count, 1);
    assert_eq!(stats_fail.error_count, 1);

    assert_eq!(alerts.lock().unwrap().as_slice(), &["demo.fail"]);

    assert!(client.remove_outcome_observer(id1));
    assert!(!client.remove_outcome_observer(id1));
}

#[tokio::test]
async fn ap09_outcome_observer_panic_is_isolated() {
    #[derive(Debug)]
    struct PanickingObserver;
    impl OutcomeObserver for PanickingObserver {
        fn observe(&self, _redacted_outcome: &Value) {
            panic!("observer bug");
        }
    }

    let mut client = APCore::local();
    client
        .module(
            "demo.safe",
            "safe",
            json!({"type": "object"}),
            json!({"type": "object"}),
            None,
            vec![],
            None,
            None,
            vec![],
            None,
            |_inputs, _ctx| Box::pin(async move { Ok(json!({"v": 1})) }),
        )
        .unwrap();
    client.add_outcome_observer(Arc::new(PanickingObserver));
    let out = client
        .call("demo.safe", json!({}), None, None)
        .await
        .unwrap();
    assert_eq!(out, json!({"v": 1}));
}
