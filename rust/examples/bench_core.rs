//! Governed Core call benchmark (Rust).
//!
//! Run from `apcore/rust`:
//!
//!     cargo run --release --example bench_core -- 20000
//!
//! The module body is intentionally trivial; the measurement is the PEP/schema/
//! audit pipeline around it, not business work.

use std::collections::HashMap;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use apcore::approval::InMemoryApprovalHandler;
use apcore::audit::{AuditAck, AuditRecord, AuditSink, InMemoryAuditSink};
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
struct StreamEchoModule {
    produced: Arc<AtomicUsize>,
}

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
    fn stream_typed(&self, _inputs: Value, _ctx: &Context<Value>) -> ChunkStream {
        let produced = Arc::clone(&self.produced);
        let chunks = (0..STREAM_CHUNKS).map(move |index| {
            produced.fetch_add(1, Ordering::Relaxed);
            Ok(json!({"index": index}))
        });
        Box::pin(futures_util::stream::iter(chunks))
    }
}

#[derive(Debug)]
struct RejectingAuditSink;

#[async_trait]
impl AuditSink for RejectingAuditSink {
    async fn record(&self, entry: AuditRecord) -> Result<AuditAck, ModuleError> {
        Ok(AuditAck::rejected(
            entry.audit_id,
            "simulated audit rejection",
        ))
    }
}

fn descriptor(
    module_id: &str,
    description: &str,
    annotations: ModuleAnnotations,
) -> ModuleDescriptor {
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
    mean: f64,
    p50: f64,
    p95: f64,
    p99: f64,
    max: f64,
}

fn percentile(sorted: &[Duration], percent: usize) -> f64 {
    let last = sorted.len() - 1;
    let index = (last / 100) * percent + ((last % 100) * percent + 50) / 100;
    sorted[index].as_secs_f64() * 1_000_000.0
}

#[allow(clippy::cast_precision_loss)]
fn summarize(samples: &mut [Duration]) -> Stats {
    samples.sort_unstable();
    let mean =
        samples.iter().map(Duration::as_secs_f64).sum::<f64>() / samples.len() as f64 * 1_000_000.0;
    Stats {
        mean,
        p50: percentile(samples, 50),
        p95: percentile(samples, 95),
        p99: percentile(samples, 99),
        max: samples.last().unwrap().as_secs_f64() * 1_000_000.0,
    }
}

#[allow(clippy::cast_precision_loss)]
fn stream_rate(iterations: usize, wall_secs: f64) -> f64 {
    (iterations as f64 * STREAM_CHUNKS as f64) / wall_secs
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
        samples.push(start.elapsed());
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
        assert!(
            result.is_err(),
            "an unacknowledged audit sink must deny the call"
        );
        samples.push(start.elapsed());
    }
    summarize(&mut samples)
}

async fn run_stream_slow(
    executor: &Executor,
    produced: &AtomicUsize,
    iterations: usize,
) -> (Stats, f64, usize) {
    async fn consume(executor: &Executor, produced: &AtomicUsize) -> (Duration, usize) {
        let started = Instant::now();
        let produced_at_start = produced.load(Ordering::Relaxed);
        let mut consumed = 0;
        let mut peak = 0;
        let mut stream = executor.stream("bench.stream", json!({}), None, None);
        while let Some(chunk) = stream.next().await {
            chunk.expect("stream chunk");
            consumed += 1;
            tokio::time::sleep(std::time::Duration::from_millis(1)).await;
            peak = peak.max(
                produced
                    .load(Ordering::Relaxed)
                    .saturating_sub(produced_at_start + consumed),
            );
        }
        assert_eq!(consumed, STREAM_CHUNKS);
        (started.elapsed(), peak)
    }

    for _ in 0..iterations.min(10) {
        let _ = consume(executor, produced).await;
    }
    let mut samples = Vec::with_capacity(iterations);
    let mut peak = 0;
    let wall_start = Instant::now();
    for _ in 0..iterations {
        let (elapsed, run_peak) = consume(executor, produced).await;
        samples.push(elapsed);
        peak = peak.max(run_peak);
    }
    let wall_secs = wall_start.elapsed().as_secs_f64();
    let stats = summarize(&mut samples);
    let chunks_per_second = stream_rate(iterations, wall_secs);
    (stats, chunks_per_second, peak)
}

async fn run_stream(
    executor: &Executor,
    iterations: usize,
    warmup: usize,
) -> (Stats, f64, f64, f64) {
    async fn consume(executor: &Executor) -> (Duration, Duration) {
        let started = Instant::now();
        let mut first_elapsed = Duration::ZERO;
        let mut chunks = 0;
        let mut stream = executor.stream("bench.stream", json!({}), None, None);
        while let Some(chunk) = stream.next().await {
            chunk.expect("stream chunk");
            if chunks == 0 {
                first_elapsed = started.elapsed();
            }
            chunks += 1;
        }
        (first_elapsed, started.elapsed())
    }

    for _ in 0..warmup {
        let _ = consume(executor).await;
    }
    let mut first = Vec::with_capacity(iterations);
    let mut totals = Vec::with_capacity(iterations);
    let wall_start = Instant::now();
    for _ in 0..iterations {
        let (first_elapsed, total_elapsed) = consume(executor).await;
        first.push(first_elapsed);
        totals.push(total_elapsed);
    }
    let wall_secs = wall_start.elapsed().as_secs_f64();
    let stats = summarize(&mut totals);
    first.sort_unstable();
    let first_p50 = percentile(&first, 50);
    let first_p95 = percentile(&first, 95);
    let chunks_per_second = stream_rate(iterations, wall_secs);
    (stats, first_p50, first_p95, chunks_per_second)
}

#[tokio::main]
async fn main() {
    let iterations = std::env::args()
        .nth(1)
        .and_then(|value| value.parse().ok())
        .filter(|&count| count > 0)
        .unwrap_or(20_000usize);
    let warmup = 2_000usize;

    let registry = Arc::new(Registry::new());
    registry
        .register(
            "bench.echo",
            Box::new(EchoModule),
            descriptor("bench.echo", "benchmark echo", ModuleAnnotations::default()),
        )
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
    let produced = Arc::new(AtomicUsize::new(0));
    registry
        .register(
            "bench.stream",
            Box::new(StreamEchoModule {
                produced: Arc::clone(&produced),
            }),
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

    let mut governed_config = GovernedConfig::default();
    governed_config.authorizer = Some(Arc::new(AllowAllAuthorizer));
    governed_config.audit_sink = Some(Arc::new(InMemoryAuditSink::default()));
    let governed = Executor::in_memory_governed(Arc::clone(&registry), governed_config);

    let mut approval_config = GovernedConfig::default();
    approval_config.authorizer = Some(Arc::new(AllowAllAuthorizer));
    approval_config.audit_sink = Some(Arc::new(InMemoryAuditSink::default()));
    approval_config.approval_handler =
        Some(Arc::new(InMemoryApprovalHandler::new("approved")));
    let approval = Executor::in_memory_governed(Arc::clone(&registry), approval_config);

    let mut failure_config = GovernedConfig::default();
    failure_config.authorizer = Some(Arc::new(AllowAllAuthorizer));
    failure_config.audit_sink = Some(Arc::new(RejectingAuditSink));
    let audit_failure = Executor::in_memory_governed(Arc::clone(&registry), failure_config);

    let governed_stats = run(&governed, "bench.echo", iterations, warmup).await;
    let approval_stats = run(&approval, "bench.approval", iterations, warmup).await;
    let failure_stats = run_audit_failure(&audit_failure, iterations, warmup).await;
    let (stream_stats, first_p50, first_p95, chunks_per_second) =
        run_stream(&governed, iterations, warmup).await;
    let (slow_stream_stats, slow_chunks_per_second, peak_unconsumed) =
        run_stream_slow(&governed, &produced, iterations.clamp(20, 200)).await;

    for (name, stats) in [
        ("governed", governed_stats),
        ("approval", approval_stats),
        ("audit_failure", failure_stats),
    ] {
        println!(
            "{name:13} p50={:.2}us p95={:.2}us p99={:.2}us max={:.2}us mean={:.2}us",
            stats.p50, stats.p95, stats.p99, stats.max, stats.mean
        );
    }
    println!(
        "stream        p50={:.2}us p95={:.2}us p99={:.2}us max={:.2}us mean={:.2}us \
         first_p50={:.2}us first_p95={:.2}us chunks/s={:.0}",
        stream_stats.p50,
        stream_stats.p95,
        stream_stats.p99,
        stream_stats.max,
        stream_stats.mean,
        first_p50,
        first_p95,
        chunks_per_second
    );
    println!(
        "stream_slow   p50={:.2}us p95={:.2}us p99={:.2}us max={:.2}us mean={:.2}us chunks/s={:.0} peak_unconsumed_chunks={peak_unconsumed}",
        slow_stream_stats.p50,
        slow_stream_stats.p95,
        slow_stream_stats.p99,
        slow_stream_stats.max,
        slow_stream_stats.mean,
        slow_chunks_per_second
    );
}
