//! Manual benchmark for provider catalog hydration.
//!
//! Runs the same four adapters the host assembles, discovers them cold against the installed
//! CLIs, then times a second registry that hydrates the persisted catalog instead of probing.
//! No timing threshold is asserted: a slow or missing CLI is reported as measured, not as a
//! failure.

use std::sync::Arc;
use std::time::Instant;

use braid_adapters::antigravity::AntigravityAdapter;
use braid_adapters::claude_cli::ClaudeCliAdapter;
use braid_adapters::codex::CodexAdapter;
use braid_adapters::opencode::OpenCodeAdapter;
use braid_adapters::registry::AdapterRegistry;
use braid_core::ports::{ProviderAdapter, ProviderRegistry};
use braid_protocol::host::ProviderSummary;

fn adapters() -> Vec<Arc<dyn ProviderAdapter>> {
    vec![
        Arc::new(CodexAdapter::new()),
        Arc::new(ClaudeCliAdapter::new()),
        Arc::new(OpenCodeAdapter::new()),
        Arc::new(AntigravityAdapter::new()),
    ]
}

fn print_rows(label: &str, summaries: &[ProviderSummary]) {
    println!("{label}: {} providers", summaries.len());
    for summary in summaries {
        println!(
            "  {:<12} {:>4} model rows",
            summary.provider_id,
            summary.models.len()
        );
    }
}

#[tokio::main]
async fn main() {
    let cache_dir = tempfile::tempdir().expect("temp dir");
    let cache_path = cache_dir.path().join("provider_catalog.json");

    let cold_registry =
        AdapterRegistry::with_providers(adapters()).with_catalog_cache(cache_path.clone());
    let cold_start = Instant::now();
    let cold = cold_registry.discover().await;
    let cold_elapsed = cold_start.elapsed();
    print_rows("cold discovery", &cold);
    println!(
        "cold discovery took {:.3} ms",
        cold_elapsed.as_secs_f64() * 1e3
    );

    let warm_start = Instant::now();
    let warm_registry = AdapterRegistry::with_providers(adapters()).with_catalog_cache(cache_path);
    let warm = warm_registry.summaries();
    let warm_elapsed = warm_start.elapsed();
    print_rows("hydrated construction", &warm);
    println!(
        "hydrated construction took {:.3} ms",
        warm_elapsed.as_secs_f64() * 1e3
    );
    println!(
        "hydrated_from_cache: {}",
        warm_registry.hydrated_from_cache()
    );

    let speedup = cold_elapsed.as_secs_f64() / warm_elapsed.as_secs_f64().max(f64::EPSILON);
    println!("speedup: {speedup:.1}x");
}
