//! Core governed-vs-standard call benchmark (Rust).
//!
//! Run from `apcore/rust`:
//!
//!     cargo run --release --example bench_core -- 20000
//!
//! The module body is intentionally trivial; the measurement is the PEP/schema/
//! audit pipeline around it, not business work.

use std::collections::HashMap;
use std::sync::Arc;
use std::time::Instant;

use apcore::audit::NoopAuditSink;
use apcore::authorizer::AllowAllAuthorizer;
use apcore::context::Context;
use apcore::errors::ModuleError;
use apcore::executor::Executor;
use apcore::module::{Module, ModuleAnnotations};
use apcore::registry::registry::{ModuleDescriptor, Registry};
use apcore::{GovernedConfig, DEFAULT_MODULE_VERSION};
use async_trait::async_trait;
use serde_json::{json, Value};

#[derive(Debug)]
struct EchoModule;

#[async_trait]
impl Module for EchoModule {
    fn input_schema(&self) -> Value {
        json!({"type": "object"})
    }
    fn output_schema(&self) -> Value {
        json!({"type": "object"})
    }
    fn description(&self) -> &'static str {
        "benchmark echo"
    }
    async fn execute(&self, _inputs: Value, _ctx: &Context<Value>) -> Result<Value, ModuleError> {
        Ok(json!({}))
    }
}

fn descriptor() -> ModuleDescriptor {
    ModuleDescriptor {
        module_id: "bench.echo".to_string(),
        name: None,
        description: "benchmark echo".to_string(),
        documentation: None,
        input_schema: json!({"type": "object"}),
        output_schema: json!({"type": "object"}),
        version: DEFAULT_MODULE_VERSION.to_string(),
        tags: vec![],
        annotations: Some(ModuleAnnotations::default()),
        examples: vec![],
        metadata: HashMap::new(),
        display: None,
        sunset_date: None,
        dependencies: vec![],
        enabled: true,
    }
}

#[derive(Debug)]
struct Stats {
    mean_us: f64,
    p50_us: f64,
    p95_us: f64,
    p99_us: f64,
    max_us: f64,
}

fn percentile(sorted: &[u64], p: f64) -> f64 {
    if sorted.is_empty() {
        return 0.0;
    }
    let index = ((p / 100.0) * (sorted.len() - 1) as f64).round() as usize;
    sorted[index.min(sorted.len() - 1)] as f64 / 1_000.0
}

async fn run(executor: &Executor, iterations: usize, warmup: usize) -> Stats {
    for _ in 0..warmup {
        executor
            .call("bench.echo", json!({}), None, None)
            .await
            .expect("warmup call");
    }
    let mut samples = Vec::with_capacity(iterations);
    for _ in 0..iterations {
        let start = Instant::now();
        executor
            .call("bench.echo", json!({}), None, None)
            .await
            .expect("benchmark call");
        samples.push(start.elapsed().as_nanos() as u64);
    }
    samples.sort_unstable();
    let mean = samples.iter().sum::<u64>() as f64 / samples.len() as f64 / 1_000.0;
    Stats {
        mean_us: mean,
        p50_us: percentile(&samples, 50.0),
        p95_us: percentile(&samples, 95.0),
        p99_us: percentile(&samples, 99.0),
        max_us: *samples.last().unwrap() as f64 / 1_000.0,
    }
}

#[tokio::main]
async fn main() {
    let iterations = std::env::args()
        .nth(1)
        .and_then(|value| value.parse().ok())
        .unwrap_or(20_000usize);
    let warmup = 2_000usize;

    let registry = Arc::new(Registry::new());
    registry
        .register("bench.echo", Box::new(EchoModule), descriptor())
        .expect("register");

    let standard = Executor::new_default(Arc::clone(&registry));
    let mut governed_config = GovernedConfig::default();
    governed_config.authorizer = Some(Arc::new(AllowAllAuthorizer));
    governed_config.audit_sink = Some(Arc::new(NoopAuditSink));
    let governed = Executor::in_memory_governed(Arc::clone(&registry), governed_config);

    let standard_stats = run(&standard, iterations, warmup).await;
    let governed_stats = run(&governed, iterations, warmup).await;
    println!(
        "standard  p50={:.2}us p95={:.2}us p99={:.2}us max={:.2}us mean={:.2}us",
        standard_stats.p50_us,
        standard_stats.p95_us,
        standard_stats.p99_us,
        standard_stats.max_us,
        standard_stats.mean_us
    );
    println!(
        "governed  p50={:.2}us p95={:.2}us p99={:.2}us max={:.2}us mean={:.2}us",
        governed_stats.p50_us,
        governed_stats.p95_us,
        governed_stats.p99_us,
        governed_stats.max_us,
        governed_stats.mean_us
    );
}
