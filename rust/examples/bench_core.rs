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

use apcore::approval::InMemoryGovernedApprovalHandler;
use apcore::audit::{AuditAck, AuditRecord, AuditSink, NoopAuditSink};
use apcore::authorizer::AllowAllAuthorizer;
use apcore::context::Context;
use apcore::errors::ModuleError;
use apcore::executor::Executor;
use apcore::module::{ChunkStream, Module, ModuleAnnotations, StreamingModule};
use apcore::registry::registry::{ModuleDescriptor, Registry};
use apcore::{GovernedConfig, DEFAULT_MODULE_VERSION};
use async_trait::async_trait;
use futures_util::StreamExt;
use serde_json::{json, Value};

const STREAM_CHUNKS: usize = 32;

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

#[derive(Debug)]
struct ApprovalEchoModule;

#[async_trait]
impl Module for ApprovalEchoModule {
    fn input_schema(&self) -> Value {
        json!({"type": "object"})
    }
    fn output_schema(&self) -> Value {
        json!({"type": "object"})
    }
    fn description(&self) -> &'static str {
        "benchmark approval echo"
    }
    fn annotations(&self) -> ModuleAnnotations {
        ModuleAnnotations {
            requires_approval: true,
            ..ModuleAnnotations::default()
        }
    }
    async fn execute(&self, _inputs: Value, _ctx: &Context<Value>) -> Result<Value, ModuleError> {
        Ok(json!({}))
    }
}

#[derive(Debug)]
struct StreamEchoModule;

#[async_trait]
impl Module for StreamEchoModule {
    fn input_schema(&self) -> Value {
        json!({"type": "object"})
    }
    fn output_schema(&self) -> Value {
        json!({"type": "object"})
    }
    fn description(&self) -> &'static str {
        "benchmark stream echo"
    }
    fn annotations(&self) -> ModuleAnnotations {
        ModuleAnnotations {
            streaming: true,
            ..ModuleAnnotations::default()
        }
    }
    fn as_streaming(&self) -> Option<&dyn StreamingModule> {
        Some(self)
    }
    async fn execute(&self, _inputs: Value, _ctx: &Context<Value>) -> Result<Value, ModuleError> {
        Ok(json!({"count": STREAM_CHUNKS}))
    }
}

impl StreamingModule for StreamEchoModule {
    fn stream_typed(
        &self,
        _inputs: Value,
        _ctx: &Context<Value>,
    ) -> ChunkStream {
        let chunks: Vec<Result<Value, ModuleError>> = (0..STREAM_CHUNKS)
            .map(|index| Ok(json!({"index": index})))
            .collect();
        Box::pin(futures_util::stream::iter(chunks))
    }
}

#[derive(Debug)]
struct RejectingAuditSink;

#[async_trait]
impl AuditSink for RejectingAuditSink {
    async fn record(&self, entry: AuditRecord) -> Result<AuditAck, ModuleError> {
        Ok(AuditAck::rejected(entry.audit_id, "simulated audit rejection"))
    }
}

fn descriptor(module_id: &str, description: &str, annotations: ModuleAnnotations) -> ModuleDescriptor {
    ModuleDescriptor {
        module_id: module_id.to_string(),
        name: None,
        description: description.to_string(),
        documentation: None,
        input_schema: json!({"type": "object"}),
        output_schema: json!({"type": "object"}),
        version: DEFAULT_MODULE_VERSION.to_string(),
        tags: vec![],
        annotations: Some(annotations),
        examples: vec![],
        metadata: HashMap::new(),
        display: None,
        sunset_date: None,
        dependencies: vec![],
        enabled: true,
    }
}

#[derive(Debug, Clone)]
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

fn summarize(samples: &mut [u64]) -> Stats {
    samples.sort_unstable();
    let mean = samples.iter().sum::<u64>() as f64 / samples.len() as f64 / 1_000.0;
    Stats {
        mean_us: mean,
        p50_us: percentile(samples, 50.0),
        p95_us: percentile(samples, 95.0),
        p99_us: percentile(samples, 99.0),
        max_us: *samples.last().unwrap() as f64 / 1_000.0,
    }
}

async fn run(executor: &Executor, module_id: &str, iterations: usize, warmup: usize) -> Stats {
    for _ in 0..warmup {
        executor
            .call(module_id, json!({}), None, None)
            .await
            .expect("warmup call");
    }
    let mut samples = Vec::with_capacity(iterations);
    for _ in 0..iterations {
        let start = Instant::now();
        executor
            .call(module_id, json!({}), None, None)
            .await
            .expect("benchmark call");
        samples.push(start.elapsed().as_nanos() as u64);
    }
    summarize(&mut samples)
}

async fn run_audit_failure(executor: &Executor, iterations: usize, warmup: usize) -> Stats {
    for _ in 0..warmup {
        let _ = executor.call("bench.echo", json!({}), None, None).await;
    }
    let mut samples = Vec::with_capacity(iterations);
    for _ in 0..iterations {
        let start = Instant::now();
        let result = executor.call("bench.echo", json!({}), None, None).await;
        assert!(result.is_err(), "an unacknowledged audit sink must deny the call");
        samples.push(start.elapsed().as_nanos() as u64);
    }
    summarize(&mut samples)
}

async fn run_stream_slow(executor: &Executor, iterations: usize) -> (Stats, f64) {
    async fn consume(executor: &Executor) -> u64 {
        let started = Instant::now();
        let mut stream = executor.stream("bench.stream", json!({}), None, None);
        while let Some(chunk) = stream.next().await {
            chunk.expect("stream chunk");
            tokio::time::sleep(std::time::Duration::from_millis(1)).await;
        }
        started.elapsed().as_nanos() as u64
    }

    for _ in 0..iterations.min(10) {
        let _ = consume(executor).await;
    }
    let mut samples = Vec::with_capacity(iterations);
    let wall_start = Instant::now();
    for _ in 0..iterations {
        samples.push(consume(executor).await);
    }
    let wall_secs = wall_start.elapsed().as_secs_f64();
    let stats = summarize(&mut samples);
    let chunks_per_second = (iterations * STREAM_CHUNKS) as f64 / wall_secs;
    (stats, chunks_per_second)
}

async fn run_stream(
    executor: &Executor,
    iterations: usize,
    warmup: usize,
) -> (Stats, f64, f64, f64) {
    async fn consume(executor: &Executor) -> (u64, u64) {
        let started = Instant::now();
        let mut first_ns = 0;
        let mut chunks = 0;
        let mut stream = executor.stream("bench.stream", json!({}), None, None);
        while let Some(chunk) = stream.next().await {
            chunk.expect("stream chunk");
            if chunks == 0 {
                first_ns = started.elapsed().as_nanos() as u64;
            }
            chunks += 1;
        }
        (first_ns, started.elapsed().as_nanos() as u64)
    }

    for _ in 0..warmup {
        let _ = consume(executor).await;
    }
    let mut first = Vec::with_capacity(iterations);
    let mut totals = Vec::with_capacity(iterations);
    let wall_start = Instant::now();
    for _ in 0..iterations {
        let (first_ns, total_ns) = consume(executor).await;
        first.push(first_ns);
        totals.push(total_ns);
    }
    let wall_secs = wall_start.elapsed().as_secs_f64();
    let stats = summarize(&mut totals);
    first.sort_unstable();
    let first_p50 = percentile(&first, 50.0);
    let first_p95 = percentile(&first, 95.0);
    let chunks_per_second = (iterations * STREAM_CHUNKS) as f64 / wall_secs;
    (stats, first_p50, first_p95, chunks_per_second)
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
        .register("bench.echo", Box::new(EchoModule), descriptor("bench.echo", "benchmark echo", ModuleAnnotations::default()))
        .expect("register");
    registry
        .register(
            "bench.approval",
            Box::new(ApprovalEchoModule),
            descriptor(
                "bench.approval",
                "benchmark approval echo",
                ModuleAnnotations {
                    requires_approval: true,
                    ..ModuleAnnotations::default()
                },
            ),
        )
        .expect("register");
    registry
        .register(
            "bench.stream",
            Box::new(StreamEchoModule),
            descriptor(
                "bench.stream",
                "benchmark stream echo",
                ModuleAnnotations {
                    streaming: true,
                    ..ModuleAnnotations::default()
                },
            ),
        )
        .expect("register");

    let standard = Executor::new_default(Arc::clone(&registry));
    let mut governed_config = GovernedConfig::default();
    governed_config.authorizer = Some(Arc::new(AllowAllAuthorizer));
    governed_config.audit_sink = Some(Arc::new(NoopAuditSink));
    let governed = Executor::in_memory_governed(Arc::clone(&registry), governed_config);

    let mut approval_config = GovernedConfig::default();
    approval_config.authorizer = Some(Arc::new(AllowAllAuthorizer));
    approval_config.audit_sink = Some(Arc::new(NoopAuditSink));
    approval_config.approval_handler = Some(Arc::new(InMemoryGovernedApprovalHandler::new("approved")));
    let approval = Executor::in_memory_governed(Arc::clone(&registry), approval_config);

    let mut failure_config = GovernedConfig::default();
    failure_config.authorizer = Some(Arc::new(AllowAllAuthorizer));
    failure_config.audit_sink = Some(Arc::new(RejectingAuditSink));
    let audit_failure = Executor::in_memory_governed(Arc::clone(&registry), failure_config);

    let standard_stats = run(&standard, "bench.echo", iterations, warmup).await;
    let governed_stats = run(&governed, "bench.echo", iterations, warmup).await;
    let approval_stats = run(&approval, "bench.approval", iterations, warmup).await;
    let failure_stats = run_audit_failure(&audit_failure, iterations, warmup).await;
    let (stream_stats, first_p50, first_p95, chunks_per_second) =
        run_stream(&governed, iterations, warmup).await;
    let (slow_stream_stats, slow_chunks_per_second) =
        run_stream_slow(&governed, iterations.min(200).max(20)).await;

    for (name, stats) in [
        ("standard", standard_stats),
        ("governed", governed_stats),
        ("approval", approval_stats),
        ("audit_failure", failure_stats),
    ] {
        println!(
            "{name:13} p50={:.2}us p95={:.2}us p99={:.2}us max={:.2}us mean={:.2}us",
            stats.p50_us, stats.p95_us, stats.p99_us, stats.max_us, stats.mean_us
        );
    }
    println!(
        "stream        p50={:.2}us p95={:.2}us p99={:.2}us max={:.2}us mean={:.2}us \
         first_p50={:.2}us first_p95={:.2}us chunks/s={:.0}",
        stream_stats.p50_us,
        stream_stats.p95_us,
        stream_stats.p99_us,
        stream_stats.max_us,
        stream_stats.mean_us,
        first_p50,
        first_p95,
        chunks_per_second
    );
    println!(
        "stream_slow   p50={:.2}us p95={:.2}us p99={:.2}us max={:.2}us mean={:.2}us chunks/s={:.0}",
        slow_stream_stats.p50_us,
        slow_stream_stats.p95_us,
        slow_stream_stats.p99_us,
        slow_stream_stats.max_us,
        slow_stream_stats.mean_us,
        slow_chunks_per_second
    );
}
