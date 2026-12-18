//! Benchmarks for the logging hot path: the sensitive-field check and a full redacted event.
//!
//! Run with `cargo bench -p loreforge-core`.

use std::hint::black_box;
use std::io;

use criterion::{Criterion, criterion_group, criterion_main};
use loreforge_core::telemetry::{is_sensitive_field, subscriber};
use tracing_subscriber::EnvFilter;

fn bench_is_sensitive_field(c: &mut Criterion) {
    let mut group = c.benchmark_group("is_sensitive_field");
    group.bench_function("benign", |b| {
        b.iter(|| is_sensitive_field(black_box("series_index")));
    });
    group.bench_function("sensitive", |b| {
        b.iter(|| is_sensitive_field(black_box("smtp_password")));
    });
    group.finish();
}

fn bench_redacted_event(c: &mut Criterion) {
    // `set_default` installs the subscriber for this thread until the guard is dropped.
    let _guard = tracing::subscriber::set_default(subscriber(EnvFilter::new("info"), io::sink));
    c.bench_function("redacted_event", |b| {
        b.iter(|| {
            tracing::info!(
                title = black_box("Dune"),
                password = black_box("hunter2"),
                "book imported"
            );
        });
    });
}

criterion_group!(benches, bench_is_sensitive_field, bench_redacted_event);
criterion_main!(benches);
