//! A reproducible Direct3D 11 workload for capture benchmarks. It draws a real
//! window with a frame marker, an adjustable GPU load and optional CPU load, and
//! measures its own frame times and GPU times. It is not a game: it
//! characterises how capture interferes with a renderer.
// Direct3D 11, DXGI and Win32 are only reachable through FFI; every `unsafe`
// block carries a `// SAFETY:` justification (enforced by lint).
#![cfg_attr(
    windows,
    allow(unsafe_code, reason = "Direct3D 11, DXGI and Win32 are COM based")
)]

#[cfg(windows)]
mod args;
#[cfg(windows)]
mod clicks;
#[cfg(windows)]
mod passes;
#[cfg(windows)]
mod player;
#[cfg(windows)]
mod reference;
#[cfg(windows)]
mod render;
#[cfg(windows)]
mod resources;
#[cfg(windows)]
mod run;
#[cfg(windows)]
mod timing;
#[cfg(windows)]
mod window;

#[cfg(windows)]
fn main() -> std::process::ExitCode {
    let mut input = std::env::args().skip(1).peekable();
    if input.peek().is_some_and(|a| a == "--help" || a == "-h") {
        println!("{}", args::HELP);
        return std::process::ExitCode::SUCCESS;
    }
    let result = args::parse(input).and_then(|a| match a.reference.clone() {
        Some(list) => reference::write(&a, &list),
        None => run::run(a).map_err(|e| e.to_string()),
    });
    match result {
        Ok(()) => std::process::ExitCode::SUCCESS,
        Err(message) => {
            eprintln!("gpu-workload: {message}");
            std::process::ExitCode::FAILURE
        }
    }
}

#[cfg(not(windows))]
fn main() {
    eprintln!("gpu-workload needs Windows");
}
