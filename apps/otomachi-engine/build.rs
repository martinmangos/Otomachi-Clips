//! With the benchmark-only feature, the executable exports the two symbols that
//! ask a hybrid laptop's driver to run it on the high-performance GPU
//! (ADR-045). The app is never built with it.

fn main() {
    println!("cargo::rerun-if-changed=build.rs");
    if std::env::var_os("CARGO_FEATURE_BENCH_HIGH_PERFORMANCE_GPU").is_some() {
        for symbol in [
            "NvOptimusEnablement",
            "AmdPowerXpressRequestHighPerformance",
        ] {
            println!("cargo::rustc-link-arg-bins=/EXPORT:{symbol},DATA");
        }
    }
}
