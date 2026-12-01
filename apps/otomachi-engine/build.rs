//! `otomachi-engine-gpu.exe` exports the two symbols that ask a hybrid PC's
//! driver to run it on the high-performance GPU (ADR-053).

fn main() {
    println!("cargo::rerun-if-changed=build.rs");
    if std::env::var("CARGO_CFG_TARGET_OS").is_ok_and(|os| os == "windows") {
        for symbol in [
            "NvOptimusEnablement",
            "AmdPowerXpressRequestHighPerformance",
        ] {
            println!("cargo::rustc-link-arg-bin=otomachi-engine-gpu=/EXPORT:{symbol},DATA");
        }
    }
}
