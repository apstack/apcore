// Pure-memory perception trio (0.35 Core Contracts §2.7).

pub mod error_history;
pub mod threshold_alert;
pub mod usage;

pub use error_history::{
    compute_error_fingerprint, normalize_message, ErrorHistory, ErrorHistoryEntry,
    ErrorHistoryObserver,
};
pub use threshold_alert::{
    AlertEvent, AlertMetric, AlertState, AlertThreshold, ThresholdAlertObserver,
};
pub use usage::{ModuleUsageStats, UsageCollector, UsageObserver};
